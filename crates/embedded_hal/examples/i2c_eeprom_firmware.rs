//! A firmware keeping a setting in an I2C EEPROM, written as async tasks and run with
//! [`AsyncFirmware`]: [`firmware`] depends only on `core` and the `embedded-hal(-async)` traits.
//! At power-on it reads the output level from the EEPROM and drives an RC-filtered PWM with it;
//! each press of a button raises the level and saves it, polling the EEPROM for its acknowledge
//! until its write cycle ends. The EEPROM is a model of the test
//! ([`I2cChip`](cuprite_wire_embedded_hal::I2cChip)) whose memory outlives the firmware, so the
//! second transient analysis (a second power-on) starts from the level saved in the first.
//!
//! What the simulation adds over a host test of the storage code (e.g. with `embedded-hal-mock`)
//! is the time: the transfers at the bus clock and the write cycle, against the circuit.
//!
//! ```text
//! button --> mcu: button   mcu: pwm --[R 1k]--+-- OUT     eeprom (I2C, no pins in the circuit)
//!                                           [C 100n]
//! ```
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --features async --example
//! i2c_eeprom_firmware`, test with `cargo test -p cuprite_wire_embedded_hal --features async
//! --example i2c_eeprom_firmware` (both need the ngspice shared library).

use std::{cell::RefCell, rc::Rc};

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        analysis::Tran,
        cosim::{CosimDevice, DeviceIo, DeviceModels, peripherals::reached},
        digital::{
            DigitalDriver, DigitalSequence, InputCharacteristics, Level, OutputCharacteristics,
        },
    },
};
use cuprite_wire_embedded_hal::{AsyncFirmware, Board, I2cChip};
use embedded_hal::i2c::{ErrorKind, NoAcknowledgeSource, Operation};

/// The firmware, as in the firmware crate (`#![no_std]` there).
mod firmware {
    use core::sync::atomic::{AtomicU32, Ordering};

    use embedded_hal::pwm::SetDutyCycle;
    use embedded_hal_async::{delay::DelayNs, digital::Wait, i2c::I2c};

    /// The EEPROM's address on the bus.
    pub const EEPROM: u8 = 0x50;
    /// The address of the setting in the EEPROM.
    const SETTING: u8 = 0x10;
    /// An erased byte: no setting saved.
    const ERASED: u8 = 0xff;
    /// The level without a saved setting, in 1/256 of the supply.
    const DEFAULT: u8 = 64;

    /// The acknowledge polls of the last save (a `static` in the firmware crate).
    pub static POLLS: AtomicU32 = AtomicU32::new(0);

    /// The firmware's main: drives the PWM at the saved level, and raises it by a quarter at each
    /// press of the button (back to 0 after the top), saving it.
    pub async fn run(
        mut eeprom: impl I2c,
        mut pwm: impl SetDutyCycle,
        mut button: impl Wait,
        mut delay: impl DelayNs,
    ) {
        let mut saved = [0];
        eeprom
            .write_read(EEPROM, &[SETTING], &mut saved)
            .await
            .unwrap();
        let mut level = if saved[0] == ERASED {
            DEFAULT
        } else {
            saved[0]
        };
        pwm.set_duty_cycle_fraction(level.into(), 256).unwrap();
        loop {
            button.wait_for_falling_edge().await.unwrap();
            level = level.wrapping_add(64);
            pwm.set_duty_cycle_fraction(level.into(), 256).unwrap();
            save(&mut eeprom, &mut delay, level).await;
        }
    }

    /// Writes the setting, then polls the EEPROM until it acknowledges its address again, at the
    /// end of its write cycle, waiting 100 us between the polls.
    async fn save(eeprom: &mut impl I2c, delay: &mut impl DelayNs, level: u8) {
        eeprom.write(EEPROM, &[SETTING, level]).await.unwrap();
        POLLS.store(0, Ordering::Relaxed);
        while eeprom.write(EEPROM, &[]).await.is_err() {
            POLLS.fetch_add(1, Ordering::Relaxed);
            delay.delay_us(100).await;
        }
    }
}

/// The memory of an EEPROM, shared with the test to look at it.
type Memory = Rc<RefCell<[u8; 256]>>;

/// A 2-kbit EEPROM (as a 24C02): 256 bytes, erased to 0xff, written in pages of 8 bytes with a
/// write cycle of 5 ms, during which it does not acknowledge its address. A write sets the word
/// address with its first byte; a read goes on from the word address.
struct Eeprom {
    memory: Memory,
    /// The word address.
    pointer: u8,
    /// The end of the write cycle.
    busy_until: f64,
}

impl Eeprom {
    const PAGE: u8 = 8;
    const WRITE_CYCLE: f64 = 5e-3;

    fn new(memory: Memory) -> Self {
        Eeprom {
            memory,
            pointer: 0,
            busy_until: 0.0,
        }
    }
}

impl I2cChip for Eeprom {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            // Power-on: the time starts over. (A write cycle cut short is kept whole here.)
            self.busy_until = 0.0;
        }
    }

    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        if !reached(io.time(), self.busy_until) {
            return Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address));
        }
        let mut memory = self.memory.borrow_mut();
        let (mut addressed, mut written) = (false, false);
        for operation in operations {
            match operation {
                Operation::Write(bytes) => {
                    for &byte in bytes.iter() {
                        if !addressed {
                            self.pointer = byte;
                            addressed = true;
                        } else {
                            memory[usize::from(self.pointer)] = byte;
                            // Within the page.
                            let page = self.pointer & !(Self::PAGE - 1);
                            self.pointer = page | (self.pointer.wrapping_add(1) & (Self::PAGE - 1));
                            written = true;
                        }
                    }
                }
                Operation::Read(bytes) => {
                    for byte in bytes.iter_mut() {
                        *byte = memory[usize::from(self.pointer)];
                        self.pointer = self.pointer.wrapping_add(1);
                    }
                }
            }
        }
        if written {
            self.busy_until = io.time() + Self::WRITE_CYCLE;
        }
        Ok(())
    }
}

/// What a run gives: the voltage of `OUT` at the times asked, in each of the two transient
/// analyses, the acknowledge polls of the last save and the EEPROM's memory.
struct Run {
    out: [Vec<f64>; 2],
    polls: u32,
    memory: [u8; 256],
}

/// Runs two transient analyses of `stop` seconds (two power-ons), the button pressed at 1 ms in
/// each; returns the voltage of `OUT` at `times`.
fn run(stop: f64, times: &[f64]) -> Result<Run, Box<dyn std::error::Error>> {
    let mut bench = CircuitBuilder::new();
    let button = DigitalSequence::new(Level::High)
        .at(1e-3, Level::Low)
        .at(1.2e-3, Level::High);
    let driver =
        bench.instantiate_part(DigitalDriver::new(OutputCharacteristics::cmos(3.3), button));
    let mcu = bench.instantiate_part(
        CosimDevice::new("mcu")
            .input("button", InputCharacteristics::cmos(3.3))
            .output("pwm", OutputCharacteristics::cmos(3.3)),
    );
    let eeprom = bench.instantiate_part(CosimDevice::new("eeprom"));
    let r = bench.instantiate_part(Resistor0603::new("1k"));
    let c = bench.instantiate_part(Capacitor0603::new("100n"));
    bench.connect(driver[DigitalDriver::OUT], mcu["button"]);
    bench.connect(mcu["pwm"], r["1"]);
    bench.connect(r["2"], c["1"]);
    bench.label(c["1"], NetLabel::local("OUT"));
    for gnd in [
        driver[DigitalDriver::GND],
        mcu[CosimDevice::GND],
        eeprom[CosimDevice::GND],
        c["2"],
    ] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench.build(&()).to_netlist()?.to_spice()?.deck();
    let out = deck.voltage("/OUT")?;
    let [first, second] = [(); 2].map(|()| Tran::new(1e-6, stop).probe(&out));
    let deck = deck.analysis(&first).analysis(&second);

    let memory: Memory = Rc::new(RefCell::new([0xff; 256]));
    let board = Board::new();
    // 400 kHz (fast mode).
    let i2c =
        board
            .i2c_bus(400e3)
            .with_chip("eeprom", firmware::EEPROM, Eeprom::new(memory.clone()));
    let (pwm, button, delay) = (
        board.pwm("pwm", 10e-6, 256),
        board.input_pin("button"),
        board.delay(),
    );
    // The closure makes the future again in each transient analysis (at each power-on): it hands
    // it clones of the pins.
    let mut mcu = AsyncFirmware::new(&board, || {
        firmware::run(i2c.clone(), pwm.clone(), button.clone(), delay.clone())
    });
    let simulation =
        deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))?;
    let out = [&first, &second].map(|tran| -> Result<Vec<f64>, Box<dyn std::error::Error>> {
        let result = simulation.result(tran)?;
        times
            .iter()
            .map(|&time| {
                result
                    .interpolate(&out, time)?
                    .ok_or("out of the run".into())
            })
            .collect()
    });
    let [first, second] = out;
    let memory = *memory.borrow();
    Ok(Run {
        out: [first?, second?],
        polls: firmware::POLLS.load(std::sync::atomic::Ordering::Relaxed),
        memory,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let times = [0.9e-3, 2e-3];
    let run = run(8e-3, &times)?;
    for (power_on, out) in run.out.iter().enumerate() {
        for (time, value) in times.iter().zip(out) {
            println!(
                "power-on {}: OUT at {:.1} ms: {value:.3} V",
                power_on + 1,
                time * 1e3
            );
        }
    }
    println!(
        "saved: {:#04x}, polls of the last save: {}",
        run.memory[0x10], run.polls
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first power-on starts at the default level (64/256 of 3.3 V) and the press raises it to
    /// 128; the second starts at the saved 128 and raises it to 192. Each save polls through the
    /// 5 ms write cycle every 122.5 us: the wait of 100 us and the address byte at 400 kHz.
    #[test]
    fn test_keeps_the_setting() {
        let run = run(8e-3, &[0.9e-3, 2e-3]).unwrap();
        let expected = [[64.0, 128.0], [128.0, 192.0]];
        for (out, expected) in run.out.iter().zip(expected) {
            for (value, level) in out.iter().zip(expected) {
                let volts = 3.3 * level / 256.0;
                assert!((value - volts).abs() < 0.1, "{value} V, not {volts} V");
            }
        }
        assert_eq!(run.memory[0x10], 192);
        assert!((40..=42).contains(&run.polls), "{}", run.polls);
    }
}
