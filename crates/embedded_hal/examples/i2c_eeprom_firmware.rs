//! A firmware keeping a setting in an I2C EEPROM, written as async tasks and run with
//! [`AsyncFirmware`]: [`firmware`] depends only on `core` and the `embedded-hal(-async)` traits.
//! At power-on it reads the output level from the EEPROM and drives an RC-filtered PWM with it;
//! each press of a button raises the level and saves it, polling the EEPROM for its acknowledge
//! until its write cycle ends. The EEPROM is a model of the test
//! ([`I2cChip`](cuprite_wire_embedded_hal::I2cChip)) whose memory outlives the firmware, so the
//! second transient analysis (a second power-on) starts from the level saved in the first.
//!
//! The circuit is not needed to test the storage itself: a test loses the power at many moments of
//! a save, running the same firmware and EEPROM without ngspice ([`DeviceBench`]), and checks that
//! the next power-on never takes a half-written byte for a level.
//!
//! ```text
//! button --> mcu: button   mcu: pwm --[R 1k]--+-- OUT     eeprom (I2C, no pins in the circuit)
//!                                           [C 100n]
//! ```
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --features async --example
//! i2c_eeprom_firmware`, test with `cargo test -p cuprite_wire_embedded_hal --features async
//! --example i2c_eeprom_firmware` (both need the ngspice shared library).
//!
//! [`DeviceBench`]: cuprite_wire::spice::cosim::DeviceBench

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        analysis::Tran,
        cosim::{
            CosimDevice, DeviceIo, DeviceModel, DeviceModels, DevicePins, TypedDevice,
            peripherals::reached,
        },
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
    /// The address of the setting in the EEPROM: the level, then its complement.
    pub const SETTING: u8 = 0x10;
    /// The level without a valid setting, in 1/256 of the supply.
    pub const DEFAULT: u8 = 64;

    /// The firmware's main: drives the PWM at the saved level, and raises it by a quarter at each
    /// press of the button (back to 0 after the top), saving it. Counts in `polls` the acknowledge
    /// polls of the last save, for the test (a `static` in the firmware crate).
    pub async fn run(
        mut eeprom: impl I2c,
        mut pwm: impl SetDutyCycle,
        mut button: impl Wait,
        mut delay: impl DelayNs,
        polls: &AtomicU32,
    ) {
        let mut saved = [0; 2];
        eeprom
            .write_read(EEPROM, &[SETTING], &mut saved)
            .await
            .unwrap();
        // Neither an erased EEPROM nor a write cut short by a power loss has the complement.
        let mut level = match saved {
            [level, check] if check == !level => level,
            _ => DEFAULT,
        };
        pwm.set_duty_cycle_fraction(level.into(), 256).unwrap();
        loop {
            button.wait_for_falling_edge().await.unwrap();
            level = level.wrapping_add(64);
            pwm.set_duty_cycle_fraction(level.into(), 256).unwrap();
            save(&mut eeprom, &mut delay, level, polls).await;
        }
    }

    /// Writes the setting, then polls the EEPROM until it acknowledges its address again, at the
    /// end of its write cycle, waiting 100 us between the polls.
    async fn save(eeprom: &mut impl I2c, delay: &mut impl DelayNs, level: u8, polls: &AtomicU32) {
        eeprom
            .write(EEPROM, &[SETTING, level, !level])
            .await
            .unwrap();
        polls.store(0, Ordering::Relaxed);
        while eeprom.write(EEPROM, &[]).await.is_err() {
            polls.fetch_add(1, Ordering::Relaxed);
            delay.delay_us(100).await;
        }
    }
}

/// A 2-kbit EEPROM (as a 24C02): 256 bytes, erased to 0xff, written in pages of 8 bytes with a
/// write cycle of 5 ms, during which it does not acknowledge its address. A write sets the word
/// address with its first byte; a read goes on from the word address. If the power is lost during
/// the write cycle, the bytes are left half programmed.
struct Eeprom {
    memory: [u8; 256],
    /// The word address.
    pointer: u8,
    /// The write cycle going on: its end, and the addresses of the bytes written.
    cycle: Option<(f64, Vec<u8>)>,
}

impl Eeprom {
    const PAGE: u8 = 8;
    const WRITE_CYCLE: f64 = 5e-3;

    fn new(memory: [u8; 256]) -> Self {
        Eeprom {
            memory,
            pointer: 0,
            cycle: None,
        }
    }
}

impl I2cChip for Eeprom {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            // Power-on. A write cycle was cut short if it is still going on: programming clears
            // the bits of an erased byte, and here it had not reached the lower ones.
            for address in self.cycle.take().into_iter().flat_map(|(_, bytes)| bytes) {
                self.memory[usize::from(address)] |= 0x0f;
            }
        }
        self.cycle.take_if(|(end, _)| reached(io.time(), *end));
    }

    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        if self.cycle.is_some() {
            return Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address));
        }
        let (mut addressed, mut written) = (false, Vec::new());
        for operation in operations {
            match operation {
                Operation::Write(bytes) => {
                    for &byte in bytes.iter() {
                        if !addressed {
                            self.pointer = byte;
                            addressed = true;
                        } else {
                            self.memory[usize::from(self.pointer)] = byte;
                            written.push(self.pointer);
                            // Within the page.
                            let page = self.pointer & !(Self::PAGE - 1);
                            self.pointer = page | (self.pointer.wrapping_add(1) & (Self::PAGE - 1));
                        }
                    }
                }
                Operation::Read(bytes) => {
                    for byte in bytes.iter_mut() {
                        *byte = self.memory[usize::from(self.pointer)];
                        self.pointer = self.pointer.wrapping_add(1);
                    }
                }
            }
        }
        if !written.is_empty() {
            self.cycle = Some((io.time() + Self::WRITE_CYCLE, written));
        }
        Ok(())
    }
}

/// The pins of the microcontroller.
#[derive(DevicePins)]
struct Mcu {
    button: InputCharacteristics,
    pwm: OutputCharacteristics,
}

/// The devices of the microcontroller and the EEPROM.
fn devices() -> (TypedDevice<McuNodes>, CosimDevice) {
    let mcu = Mcu {
        button: InputCharacteristics::cmos(3.3),
        pwm: OutputCharacteristics::cmos(3.3),
    };
    (mcu.device("mcu"), CosimDevice::new("eeprom"))
}

/// Calls `run` with the firmware (the model of `mcu`) and its board, with `eeprom` on the bus (shared
/// with the caller, to look at it); returns what `run` does, and the acknowledge polls of the last
/// save.
fn with_firmware<R>(
    eeprom: &Rc<RefCell<Eeprom>>,
    run: impl FnOnce(&Board, &mut dyn DeviceModel) -> R,
) -> (R, u32) {
    let board = Board::new();
    // 400 kHz (fast mode).
    let i2c = board
        .i2c_bus(400e3)
        .with_chip("eeprom", firmware::EEPROM, eeprom.clone());
    let (pwm, button, delay) = (
        board.pwm(Mcu::PWM, 10e-6, 256),
        board.input_pin(Mcu::BUTTON),
        board.delay(),
    );
    let polls = AtomicU32::new(0);
    // The closure makes the future again in each transient analysis (at each power-on): it hands
    // it clones of the pins.
    let mut mcu = AsyncFirmware::new(&board, || {
        firmware::run(
            i2c.clone(),
            pwm.clone(),
            button.clone(),
            delay.clone(),
            &polls,
        )
    });
    let result = run(&board, &mut mcu);
    (result, polls.load(Ordering::Relaxed))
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
    let (mcu, eeprom) = devices();
    let (mcu, eeprom) = (bench.instantiate_part(mcu), bench.instantiate_part(eeprom));
    let r = bench.instantiate_part(Resistor0603::new("1k"));
    let c = bench.instantiate_part(Capacitor0603::new("100n"));
    bench.connect(driver.out, mcu.button);
    bench.connect(mcu.pwm, r.p1);
    bench.connect(r.p2, c.p1);
    for gnd in [driver.gnd, mcu.gnd, eeprom[CosimDevice::GND], c.p2] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench.build(&()).to_netlist()?.to_spice()?.deck();
    let out = deck.voltage(c.p1)?;
    let [first, second] = [(); 2].map(|()| Tran::new(1e-6, stop).probe(&out));
    let deck = deck.analysis(&first).analysis(&second);

    let eeprom = Rc::new(RefCell::new(Eeprom::new([0xff; 256])));
    let (simulation, polls) = with_firmware(&eeprom, |board, mcu| {
        deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), mcu))
    });
    let simulation = simulation?;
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
    let memory = eeprom.borrow().memory;
    Ok(Run {
        out: [first?, second?],
        polls,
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
        run.memory[usize::from(firmware::SETTING)],
        run.polls
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cuprite_wire::spice::cosim::DeviceBench;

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
        assert_eq!(run.memory[0x10..0x12], [192, !192]);
        assert!((40..=42).contains(&run.polls), "{}", run.polls);
    }

    /// The power is lost at some moment from before the press at 1 ms to after the write cycle
    /// (6.1 ms), and comes back: the firmware starts at the old level, the new one or, if the
    /// write was cut short, the default one, but at no other. No circuit, so it takes a second or
    /// so for both power-ons at all the moments.
    #[test]
    fn test_power_loss_while_saving() {
        const OLD: u8 = 128;
        const NEW: u8 = 192;
        let bench = {
            let (mcu, eeprom) = devices();
            DeviceBench::new([mcu.into(), eeprom])
        };
        let mut seen = BTreeSet::new();
        for k in 0..160 {
            let lost_at = 0.9e-3 + f64::from(k) * 37e-6;
            let mut memory = [0xff; 256];
            memory[0x10..0x12].copy_from_slice(&[OLD, !OLD]);
            let eeprom = Rc::new(RefCell::new(Eeprom::new(memory)));
            let (restarted, _) = with_firmware(&eeprom, |board, mcu| {
                let [_, restarted] = [lost_at, 0.5e-3].map(|stop| {
                    let models =
                        DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut *mcu);
                    bench.run(stop, models, |io| {
                        io.wake_at(1e-3);
                        io.wake_at(1.2e-3);
                        let pressed = (1e-3..1.2e-3).contains(&io.time());
                        io.set_voltage("mcu", Mcu::BUTTON, if pressed { 0.0 } else { 3.3 });
                    })
                });
                restarted.unwrap()
            });
            // Whole periods of the PWM, after the firmware has read the setting.
            let pwm = restarted.signal("mcu", Mcu::PWM);
            let duty = pwm.window(0.2e-3..0.4e-3).unwrap().average() / 3.3;
            let level = (duty * 256.0).round() as u8;
            assert!(
                [OLD, NEW, firmware::DEFAULT].contains(&level),
                "the power lost at {lost_at} s: the level {level}"
            );
            seen.insert(level);
        }
        assert_eq!(seen, BTreeSet::from([OLD, NEW, firmware::DEFAULT]));
    }
}
