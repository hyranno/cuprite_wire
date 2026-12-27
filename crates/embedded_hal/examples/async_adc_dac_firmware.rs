//! The firmware of `spi_adc_dac_firmware` written as async tasks, run with [`AsyncFirmware`]:
//! [`firmware`] depends only on `core`, the `embedded-hal-async` traits and `embassy-futures`, as
//! it would in an embassy firmware crate. One task waits for the ADC's DRDY to fall, reads the
//! conversion and writes it to the DAC, the SPI transactions taking their time at the clock of the
//! bus; another blinks a heartbeat LED with a delay. They are joined into the firmware's future.
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --features async --example
//! async_adc_dac_firmware`, test with `cargo test -p cuprite_wire_embedded_hal --features async
//! --example async_adc_dac_firmware` (both need the ngspice shared library).

/// The chips and the circuit, shared with `spi_adc_dac_firmware`.
#[path = "common/spi_adc_dac.rs"]
mod spi_adc_dac;

use cuprite_wire_embedded_hal::AsyncFirmware;
use spi_adc_dac::{Bench, Chips, Mcu};

/// The firmware, as in the firmware crate (`#![no_std]` there).
mod firmware {
    use core::sync::atomic::{AtomicU32, Ordering};

    use embassy_futures::join::join;
    use embedded_hal::digital::StatefulOutputPin;
    use embedded_hal_async::{
        delay::DelayNs,
        digital::Wait,
        spi::{Operation, SpiDevice},
    };

    use super::spi_adc_dac::protocol::{READ_DATA, START, WRITE_UPDATE};

    /// What the firmware counts, for the test (a `static` in the firmware crate).
    #[derive(Default)]
    pub struct Counters {
        /// The conversions copied.
        pub samples: AtomicU32,
        /// The blinks of the LED.
        pub blinks: AtomicU32,
    }

    impl Counters {
        /// Starts over, at power-on.
        pub fn reset(&self) {
            self.samples.store(0, Ordering::Relaxed);
            self.blinks.store(0, Ordering::Relaxed);
        }

        /// (samples, blinks).
        pub fn load(&self) -> (u32, u32) {
            (
                self.samples.load(Ordering::Relaxed),
                self.blinks.load(Ordering::Relaxed),
            )
        }
    }

    /// The firmware's main: the follower and the heartbeat, joined.
    pub async fn run(
        adc: impl SpiDevice,
        dac: impl SpiDevice,
        drdy: impl Wait,
        led: impl StatefulOutputPin,
        delay: impl DelayNs,
        counters: &Counters,
    ) {
        join(
            follow(adc, dac, drdy, &counters.samples),
            heartbeat(led, delay, &counters.blinks),
        )
        .await;
    }

    /// Starts the conversions of a 24-bit ADC, then copies each of them to a 16-bit DAC as DRDY
    /// signals it.
    async fn follow(
        mut adc: impl SpiDevice,
        mut dac: impl SpiDevice,
        mut drdy: impl Wait,
        samples: &AtomicU32,
    ) {
        adc.write(&[START]).await.unwrap();
        loop {
            drdy.wait_for_falling_edge().await.unwrap();
            let mut data = [0; 3];
            adc.transaction(&mut [Operation::Write(&[READ_DATA]), Operation::Read(&mut data)])
                .await
                .unwrap();
            let code = u32::from_be_bytes([0, data[0], data[1], data[2]]);
            let [high, low] = ((code >> 8) as u16).to_be_bytes();
            dac.write(&[WRITE_UPDATE, high, low]).await.unwrap();
            samples.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Toggles the LED every 25 us.
    async fn heartbeat(
        mut led: impl StatefulOutputPin,
        mut delay: impl DelayNs,
        blinks: &AtomicU32,
    ) {
        loop {
            delay.delay_us(25).await;
            led.toggle().unwrap();
            blinks.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Runs `bench` for `stop` seconds; returns the counts of the firmware and the voltage of `OUT`
/// at `times`.
fn run(
    bench: Bench,
    stop: f64,
    times: &[f64],
) -> Result<(firmware::Counters, Vec<f64>), Box<dyn std::error::Error>> {
    let Chips {
        board,
        adc,
        dac,
        drdy,
    } = Chips::new();
    let led = board.output_pin(Mcu::LED);
    let delay = board.delay();
    let counters = firmware::Counters::default();
    // The closure makes the future again in each transient analysis: it hands it clones of the
    // pins.
    let mut mcu = AsyncFirmware::new(&board, || {
        counters.reset();
        firmware::run(
            adc.clone(),
            dac.clone(),
            drdy.clone(),
            led.clone(),
            delay.clone(),
            &counters,
        )
    });
    let values = bench(stop, times, &board, &mut mcu)?;
    drop(mcu);
    Ok((counters, values))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let times = [15e-6, 25e-6, 35e-6, 45e-6, 55e-6];
    let (counters, values) = run(spi_adc_dac::run, 60e-6, &times)?;
    for (time, value) in times.iter().zip(values) {
        println!("OUT at {:2.0} us: {value:.4} V", time * 1e6);
    }
    let (samples, blinks) = counters.load();
    println!("samples: {samples}, blinks: {blinks}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ADC starts at 1 us, at the end of the START command (8 bits at 8 MHz), and converts at
    /// 11, 21, ... us. DRDY falls at each conversion; the firmware reads it (4 bytes, 4 us) and
    /// writes the DAC (3 bytes, 3 us), so `OUT` changes 7 us after each conversion, to the average
    /// of the ramp over its period.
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
        let times = [17e-6, 19e-6, 29e-6, 39e-6, 49e-6, 59e-6];
        let (counters, values) = run(bench, 60e-6, &times).unwrap();
        let (samples, blinks) = counters.load();
        assert_eq!(samples, 5);
        // The LED toggles at 25 and 50 us.
        assert_eq!(blinks, 2);
        // Before the first update, at 18 us.
        assert!(values[0].abs() < 1e-3, "{}", values[0]);
        for (k, value) in values.iter().enumerate().skip(1) {
            // The conversion at 10k + 1 us averages the ramp over 10(k-1) + 1 .. 10k + 1 us.
            let expected = 2.0 * (10.0 * k as f64 - 4.0) / 100.0;
            assert!(
                (value - expected).abs() < 1e-3,
                "{k}: {value} V, not {expected} V"
            );
        }
    }
}
