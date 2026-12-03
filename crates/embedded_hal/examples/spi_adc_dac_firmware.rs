//! A firmware that reads a delta-sigma ADC and writes a DAC on an SPI bus: [`firmware`] depends
//! only on `core` and the `embedded-hal` traits, as it would in the firmware crate, and the chips
//! are models of the test ([`SpiChip`]) with pins of their own in the circuit.
//!
//! ```text
//! ramp --> adc: ain   drdy --> mcu: drdy
//!          dac: out --> OUT
//! ```
//!
//! The ADC averages its input over each conversion period, as a delta-sigma converter does
//! (approximated from the voltages at the accepted points), and signals new data with its DRDY
//! output. The firmware starts the conversions when it initializes, then polls DRDY and copies
//! each conversion to the DAC.
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --example spi_adc_dac_firmware`, test with
//! `cargo test -p cuprite_wire_embedded_hal --example spi_adc_dac_firmware` (both need the ngspice
//! shared library).

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        IndependentSource, Waveform,
        analysis::Tran,
        cosim::{CosimDevice, DeviceIo, DeviceModels, peripherals::Periodic},
        digital::{InputCharacteristics, Level, OutputCharacteristics, Pull},
    },
};
use cuprite_wire_embedded_hal::{Board, Firmware, InputPinHandle, SpiChip, SpiDeviceHandle};
use embedded_hal::spi::Operation;

/// The commands and the codes shared by the firmware and the chips, as in their data sheets.
mod protocol {
    /// ADC: start continuous conversions.
    pub const START: u8 = 0x08;
    /// ADC: read the last conversion (3 bytes, big endian).
    pub const READ_DATA: u8 = 0x10;
    /// DAC: write the code (2 bytes, big endian) and update the output.
    pub const WRITE_UPDATE: u8 = 0x30;
    /// The reference of both chips: the full scale, in volts.
    pub const REFERENCE: f64 = 2.5;
}

/// The firmware, as in the firmware crate (`#![no_std]` there).
mod firmware {
    use embedded_hal::{
        digital::InputPin,
        spi::{Operation, SpiDevice},
    };

    use super::protocol::{READ_DATA, START, WRITE_UPDATE};

    /// Copies each conversion of a 24-bit ADC to a 16-bit DAC; `step` polls the ADC's DRDY.
    pub struct Follower<A, D, R> {
        adc: A,
        dac: D,
        drdy: R,
        /// The number of conversions copied.
        pub samples: u32,
    }

    impl<A: SpiDevice, D: SpiDevice, R: InputPin> Follower<A, D, R> {
        /// Initializes the firmware: starts the conversions of the ADC.
        pub fn new(mut adc: A, dac: D, drdy: R) -> Self {
            adc.write(&[START]).unwrap();
            Follower {
                adc,
                dac,
                drdy,
                samples: 0,
            }
        }

        pub fn step(&mut self) {
            if self.drdy.is_high().unwrap() {
                return;
            }
            let mut data = [0; 3];
            self.adc
                .transaction(&mut [Operation::Write(&[READ_DATA]), Operation::Read(&mut data)])
                .unwrap();
            let code = u32::from_be_bytes([0, data[0], data[1], data[2]]);
            let [high, low] = ((code >> 8) as u16).to_be_bytes();
            self.dac.write(&[WRITE_UPDATE, high, low]).unwrap();
            self.samples += 1;
        }
    }
}

/// A 24-bit delta-sigma ADC (device `adc`: input `ain`, open-drain `drdy`). Once started, it
/// converts the average of `ain` over each `period`, drives DRDY low when the data is ready and
/// releases it when the data is read (the MCU's pull-up holds it high, from power-on).
struct DeltaSigmaAdc {
    period: f64,
    /// The conversions, once started.
    timer: Option<Periodic>,
    /// The integral of `ain` over the current conversion, and the last (time, voltage).
    integral: f64,
    last: (f64, f64),
    /// The last conversion.
    code: u32,
}

impl DeltaSigmaAdc {
    fn new(period: f64) -> Self {
        DeltaSigmaAdc {
            period,
            timer: None,
            integral: 0.0,
            last: (0.0, 0.0),
            code: 0,
        }
    }
}

impl SpiChip for DeltaSigmaAdc {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            // Power-on in each transient analysis: stopped, DRDY released.
            self.timer = None;
        }
        let Some(timer) = &mut self.timer else {
            return;
        };
        // The trapezoid between the accepted points.
        let (time, volts) = (io.time(), io.voltage("ain"));
        self.integral += (self.last.1 + volts) / 2.0 * (time - self.last.0);
        self.last = (time, volts);
        if timer.due(io) {
            let average = self.integral / self.period;
            let full_scale = f64::from(1 << 24);
            let code = (average / protocol::REFERENCE * full_scale).floor();
            self.code = code.clamp(0.0, full_scale - 1.0) as u32;
            self.integral = 0.0;
            io.set("drdy", Level::Low);
        }
    }

    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        match operations {
            [Operation::Write([protocol::START])] => {
                let now = io.time();
                let mut timer = Periodic::new(self.period, now + self.period);
                // Asks for the time point of the first conversion.
                timer.due(io);
                self.timer = Some(timer);
                self.integral = 0.0;
                self.last = (now, io.voltage("ain"));
            }
            [
                Operation::Write([protocol::READ_DATA]),
                Operation::Read(data),
            ] => {
                data.copy_from_slice(&self.code.to_be_bytes()[1..]);
                io.set("drdy", Level::HiZ);
            }
            _ => panic!("unknown ADC command: {operations:?}"),
        }
    }
}

/// A 16-bit DAC (device `dac`: output `out`).
struct Dac;

impl SpiChip for Dac {
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        let [Operation::Write([protocol::WRITE_UPDATE, high, low])] = operations else {
            panic!("unknown DAC command: {operations:?}");
        };
        let code = u16::from_be_bytes([*high, *low]);
        io.set_voltage("out", f64::from(code) / 65536.0 * protocol::REFERENCE);
    }
}

type Follower = firmware::Follower<SpiDeviceHandle, SpiDeviceHandle, InputPinHandle>;

/// Runs the bench for `stop` seconds, `ain` ramping from 0 V to 2 V over 100 us and the ADC
/// converting every 10 us; returns the firmware and the voltage of `OUT` at `times`.
fn run(stop: f64, times: &[f64]) -> Result<(Follower, Vec<f64>), Box<dyn std::error::Error>> {
    let mut bench = CircuitBuilder::new();
    let (input, output) = (
        InputCharacteristics::cmos(3.3),
        OutputCharacteristics::cmos(3.3),
    );
    // DRDY is open drain (a bidirectional pin starts released), pulled up by the MCU's pin.
    let pulled_up = input.clone().with_pull(Pull::up(3.3, 50e3));
    let mcu = bench.instantiate_part(CosimDevice::new("mcu").input("drdy", pulled_up));
    let adc = bench.instantiate_part(
        CosimDevice::new("adc")
            .input("ain", input.clone())
            .bidirectional("drdy", output.clone(), input.clone()),
    );
    let dac = bench.instantiate_part(CosimDevice::new("dac").output("out", output));
    let ramp = bench.instantiate_part(
        IndependentSource::voltage(0.0)
            .with_waveform(Waveform::Pwl(vec![(0.0, 0.0), (100e-6, 2.0)])),
    );
    bench.connect(ramp[IndependentSource::P], adc["ain"]);
    bench.connect(adc["drdy"], mcu["drdy"]);
    bench.label(dac["out"], NetLabel::local("OUT"));
    for gnd in [
        mcu[CosimDevice::GND],
        adc[CosimDevice::GND],
        dac[CosimDevice::GND],
        ramp[IndependentSource::N],
    ] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench.build(&()).to_netlist()?.to_spice()?.deck();
    let out = deck.voltage("/OUT")?;
    let tran = Tran::new(1e-6, stop).probe(&out);
    let deck = deck.analysis(&tran);

    let board = Board::new();
    let adc = board.spi_device("adc", DeltaSigmaAdc::new(10e-6));
    let dac = board.spi_device("dac", Dac);
    let drdy = board.input_pin("drdy");
    let mut mcu = Firmware::new(
        &board,
        1e-6,
        move || firmware::Follower::new(adc, dac, drdy),
        firmware::Follower::step,
    );
    let simulation =
        deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))?;
    let result = simulation.result(&tran)?;
    let values = times
        .iter()
        .map(|&time| {
            result
                .interpolate(&out, time)?
                .ok_or("out of the run".into())
        })
        .collect::<Result<_, Box<dyn std::error::Error>>>()?;
    let follower = mcu.into_task().ok_or("the firmware did not start")?;
    Ok((follower, values))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let times = [5e-6, 15e-6, 25e-6, 35e-6, 45e-6, 55e-6];
    let (follower, values) = run(60e-6, &times)?;
    for (time, value) in times.iter().zip(values) {
        println!("OUT at {:2.0} us: {value:.4} V", time * 1e6);
    }
    println!("samples: {}", follower.samples);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `OUT` is 0 V until the first conversion; then each conversion, read when DRDY falls, is the
    /// average of the ramp over its period, the ramp at the middle of the period.
    #[test]
    fn test_follows_conversions() {
        let times = [5e-6, 15e-6, 25e-6, 35e-6, 45e-6, 55e-6];
        let (follower, values) = run(60e-6, &times).unwrap();
        assert_eq!(follower.samples, 5);
        assert!(values[0].abs() < 1e-3, "{}", values[0]);
        for (k, value) in values.iter().enumerate().skip(1) {
            // The conversion at 10k us averages the ramp over 10(k-1) .. 10k us.
            let expected = 2.0 * (10.0 * k as f64 - 5.0) / 100.0;
            assert!(
                (value - expected).abs() < 1e-3,
                "{k}: {value} V, not {expected} V"
            );
        }
    }
}
