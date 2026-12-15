//! A firmware that reads a delta-sigma ADC and writes a DAC on an SPI bus, as a periodic task:
//! [`firmware`] depends only on `core` and the `embedded-hal` traits, as it would in the firmware
//! crate, and the chips are models of the test ([`SpiChip`](cuprite_wire_embedded_hal::SpiChip))
//! with pins of their own in the circuit (the bench is shared with `async_adc_dac_firmware`).
//!
//! The firmware starts the conversions when it initializes, then polls DRDY and copies each
//! conversion to the DAC. The test runs it also without the circuit
//! ([`DeviceBench`](cuprite_wire::spice::cosim::DeviceBench)), with the same result.
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --example spi_adc_dac_firmware`, test with
//! `cargo test -p cuprite_wire_embedded_hal --example spi_adc_dac_firmware` (both need the ngspice
//! shared library).

/// The chips and the circuit, shared with `async_adc_dac_firmware`.
#[path = "common/spi_adc_dac.rs"]
mod spi_adc_dac;

use cuprite_wire_embedded_hal::{Firmware, InputPinHandle, SpiDeviceHandle};
use spi_adc_dac::{Bench, Chips};

/// The firmware, as in the firmware crate (`#![no_std]` there).
mod firmware {
    use embedded_hal::{
        digital::InputPin,
        spi::{Operation, SpiDevice},
    };

    use super::spi_adc_dac::protocol::{READ_DATA, START, WRITE_UPDATE};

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

type Follower = firmware::Follower<SpiDeviceHandle, SpiDeviceHandle, InputPinHandle>;

/// Runs `bench` for `stop` seconds; returns the firmware and the voltage of `OUT` at `times`.
fn run(
    bench: Bench,
    stop: f64,
    times: &[f64],
) -> Result<(Follower, Vec<f64>), Box<dyn std::error::Error>> {
    let Chips {
        board,
        adc,
        dac,
        drdy,
    } = Chips::new();
    let mut mcu = Firmware::new(
        &board,
        1e-6,
        move || firmware::Follower::new(adc, dac, drdy),
        firmware::Follower::step,
    );
    let values = bench(stop, times, &board, &mut mcu)?;
    let follower = mcu.into_task().ok_or("the firmware did not start")?;
    Ok((follower, values))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let times = [5e-6, 15e-6, 25e-6, 35e-6, 45e-6, 55e-6];
    let (follower, values) = run(spi_adc_dac::run, 60e-6, &times)?;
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
        check(spi_adc_dac::run);
    }

    /// The same without the circuit.
    #[test]
    fn test_follows_conversions_without_circuit() {
        check(spi_adc_dac::run_without_circuit);
    }

    fn check(bench: Bench) {
        let times = [5e-6, 15e-6, 25e-6, 35e-6, 45e-6, 55e-6];
        let (follower, values) = run(bench, 60e-6, &times).unwrap();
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
