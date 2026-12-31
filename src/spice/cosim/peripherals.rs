//! Models of common peripherals of microcontrollers, to build a
//! [`DeviceModel`](super::DeviceModel) with. Each is driven from [`DeviceModel::step`] with the
//! [`DeviceIo`] of the device.
//!
//! [`DeviceModel::step`]: super::DeviceModel::step

use super::{DeviceIo, DrivenPinRef, LevelPinRef, PinRef};
use crate::spice::digital::Level;

/// Whether `time` has reached `target`, allowing for the rounding of breakpoints by ngspice: the
/// point asked for with [`DeviceIo::wake_at`] may come a little before the time asked for. Use it
/// to check a deadline of a model of your own.
///
/// What it allows for, a billionth of the time, is 2 ns from 2 s on: where a wait may be as short,
/// use [`wait_over`].
pub fn reached(time: f64, target: f64) -> bool {
    time >= target - rounding(target)
}

/// Whether a wait from `start` to `end` is over at `time`: as [`reached`] for `end`, but never more
/// than a thousandth of the wait early, so that a short wait late in a run takes its time.
/// [`Periodic`] and [`Pwm`] check their times with it.
pub fn wait_over(time: f64, start: f64, end: f64) -> bool {
    // However short the wait, the sum of a time and a duration is rounded.
    let least = 4.0 * f64::EPSILON * end.abs();
    let early = ((end - start) * 1e-3).max(least);
    time >= end - early.min(rounding(end))
}

/// How early a breakpoint at `time` may come.
fn rounding(time: f64) -> f64 {
    time.abs() * 1e-9 + 1e-15
}

/// A task run every `period` from `start` (a timer interrupt, the loop of a control algorithm).
///
/// ```
/// # use cuprite_wire::spice::cosim::{DeviceIo, DeviceModel, peripherals::Periodic};
/// struct Blink { tick: Periodic, on: bool }
///
/// impl DeviceModel for Blink {
///     fn step(&mut self, io: &mut DeviceIo<'_>) {
///         if self.tick.due(io) {
///             self.on = !self.on;
///             io.set("led", self.on.into());
///         }
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Periodic {
    period: f64,
    start: f64,
    /// The index of the next run, whose time is computed from it rather than accumulated, so
    /// that the error does not grow with the number of runs.
    next: u64,
    scheduled: bool,
}

impl Periodic {
    /// # Panics
    /// If `period` is not positive or `start` is negative.
    #[track_caller]
    pub fn new(period: f64, start: f64) -> Self {
        assert!(
            period.is_finite() && period > 0.0,
            "the period must be positive: {period}"
        );
        assert!(
            start.is_finite() && start >= 0.0,
            "the start must not be negative: {start}"
        );
        Periodic {
            period,
            start,
            next: 0,
            scheduled: false,
        }
    }

    /// The period in seconds.
    pub fn period(&self) -> f64 {
        self.period
    }

    /// The time of the run `index`.
    fn run_time(&self, index: u64) -> f64 {
        self.start + index as f64 * self.period
    }

    /// Whether the next run is due at `time`.
    fn next_due(&self, time: f64) -> bool {
        let run = self.run_time(self.next);
        wait_over(time, run - self.period, run)
    }

    /// Whether the task is due at the current time; call it at every step. Asks for a time point
    /// at the next run, at `start + n * period` for the `n`-th run (computed, not accumulated, so
    /// that it does not drift over many runs). Runs missed (when the time points are further apart
    /// than the period) are dropped. At the first point of a transient analysis, the timer starts
    /// over.
    pub fn due(&mut self, io: &mut DeviceIo<'_>) -> bool {
        if io.is_first_point() {
            self.next = 0;
            self.scheduled = false;
        }
        let time = io.time();
        let due = self.next_due(time);
        if due {
            while self.next_due(time) {
                self.next += 1;
            }
            self.scheduled = false;
        }
        if !self.scheduled {
            io.wake_at(self.run_time(self.next));
            self.scheduled = true;
        }
        due
    }
}

/// An ADC converting the voltage of a pin to `bits` bits, full scale at `reference` volts
/// (`code = floor(voltage / reference * 2^bits)`, clamped). It samples when it is read.
#[derive(Debug, Clone, PartialEq)]
pub struct Adc {
    pin: String,
    bits: u32,
    reference: f64,
}

impl Adc {
    /// # Panics
    /// If `bits` is not in 1..=31 or `reference` is not positive.
    #[track_caller]
    pub fn new(pin: impl PinRef + Into<String>, bits: u32, reference: f64) -> Self {
        check_converter(bits, reference);
        Adc {
            pin: pin.into(),
            bits,
            reference,
        }
    }

    /// The name of the pin converted.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// The resolution of the codes.
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// The full-scale voltage in volts.
    pub fn reference(&self) -> f64 {
        self.reference
    }

    /// The largest code.
    pub fn max_code(&self) -> u32 {
        max_code(self.bits)
    }

    /// Converts the voltage of the pin now.
    #[track_caller]
    pub fn read(&self, io: &DeviceIo<'_>) -> u32 {
        let scaled = io.voltage(&self.pin) / self.reference * f64::from(1u32 << self.bits);
        scaled.floor().clamp(0.0, f64::from(self.max_code())) as u32
    }

    /// The voltage a code stands for (the bottom of its step).
    pub fn voltage_of(&self, code: u32) -> f64 {
        code_voltage(code, self.bits, self.reference)
    }
}

/// A DAC driving an output pin with the voltage of a code of `bits` bits, full scale at
/// `reference` volts (`voltage = code * reference / 2^bits`): the counterpart of [`Adc`].
///
/// The voltage changes as [`DeviceIo::set_voltage`] changes it, at the rate of the edges of the
/// pin, behind its output resistance: give the pin
/// [`OutputCharacteristics`](crate::spice::digital::OutputCharacteristics) for the settling and the
/// output buffer of the DAC. The pin stays as the device starts it until a code is written.
#[derive(Debug, Clone, PartialEq)]
pub struct Dac {
    pin: String,
    bits: u32,
    reference: f64,
}

impl Dac {
    /// # Panics
    /// If `bits` is not in 1..=31 or `reference` is not positive.
    #[track_caller]
    pub fn new(pin: impl DrivenPinRef + Into<String>, bits: u32, reference: f64) -> Self {
        check_converter(bits, reference);
        Dac {
            pin: pin.into(),
            bits,
            reference,
        }
    }

    /// The name of the pin driven.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// The resolution of the codes.
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// The full-scale voltage in volts (one step above the voltage of the largest code).
    pub fn reference(&self) -> f64 {
        self.reference
    }

    /// The largest code.
    pub fn max_code(&self) -> u32 {
        max_code(self.bits)
    }

    /// The voltage of a code.
    pub fn voltage_of(&self, code: u32) -> f64 {
        code_voltage(code, self.bits, self.reference)
    }

    /// Checks that the pin can be driven to the voltage of every code. [`Dac::write`] checks it
    /// too; call it at the first point of the analysis to find the mistake before a code is
    /// written.
    ///
    /// # Panics
    /// If the device has no such pin, the pin is neither an output nor a control, or the voltages
    /// of the codes are not all between the levels of the output.
    #[track_caller]
    pub fn check(&self, io: &DeviceIo<'_>) {
        let Some((low, high)) = io.drive_range(&self.pin) else {
            return;
        };
        let top = self.voltage_of(self.max_code());
        assert!(
            low <= 0.0 && top <= high,
            "the DAC on the pin {:?} gives 0 V to {top} V (the reference is {} V), but the pin \
             is driven between {low} V and {high} V",
            self.pin,
            self.reference
        );
    }

    /// Drives the pin to the voltage of `code` from now on.
    ///
    /// # Panics
    /// If `code` is larger than [`Dac::max_code`], or as [`Dac::check`].
    #[track_caller]
    pub fn write(&self, io: &mut DeviceIo<'_>, code: u32) {
        assert!(
            code <= self.max_code(),
            "the code {code} does not fit in the {} bits of the DAC on the pin {:?}",
            self.bits,
            self.pin
        );
        self.check(io);
        io.set_voltage(&self.pin, self.voltage_of(code));
    }
}

/// Checks the parameters of a converter.
#[track_caller]
fn check_converter(bits: u32, reference: f64) {
    assert!(
        (1..=31).contains(&bits),
        "the resolution must be 1 to 31 bits: {bits}"
    );
    assert!(
        reference.is_finite() && reference > 0.0,
        "the reference voltage must be positive: {reference}"
    );
}

/// The largest code of `bits` bits.
fn max_code(bits: u32) -> u32 {
    (1 << bits) - 1
}

/// The voltage of a code of a converter.
fn code_voltage(code: u32, bits: u32, reference: f64) -> f64 {
    f64::from(code) * reference / f64::from(1u32 << bits)
}

/// A PWM output: `High` for `duty * period` at the start of each period, then `Low`.
/// A new duty takes effect at the next period, as with the buffered compare registers of timers:
/// [`Pwm::update`] takes the duty when it starts a period. At a time point where a period starts,
/// a duty set before `update` is called takes effect in that period, so call `update` before the
/// code setting the duty (a timer interrupt at the start of the period runs after the start).
#[derive(Debug, Clone, PartialEq)]
pub struct Pwm {
    pin: String,
    timer: Periodic,
    duty: f64,
    /// The start and the end of the high time of the current period, until it ends.
    high: Option<(f64, f64)>,
}

impl Pwm {
    /// Starts at `start` with a duty of 0.
    ///
    /// # Panics
    /// As [`Periodic::new`].
    #[track_caller]
    pub fn new(pin: impl LevelPinRef + Into<String>, period: f64, start: f64) -> Self {
        Pwm {
            pin: pin.into(),
            timer: Periodic::new(period, start),
            duty: 0.0,
            high: None,
        }
    }

    /// The pin driven.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// The duty set last, in 0..=1 (it may not have taken effect yet).
    pub fn duty(&self) -> f64 {
        self.duty
    }

    /// Sets the duty for the next periods, clamped to 0..=1.
    ///
    /// # Panics
    /// If `duty` is NaN.
    #[track_caller]
    pub fn set_duty(&mut self, duty: f64) {
        assert!(!duty.is_nan(), "the duty of a PWM must be a number");
        self.duty = duty.clamp(0.0, 1.0);
    }

    /// Drives the pin, and starts a period with the duty set last when one is due; call it at
    /// every step, before the duty is set.
    #[track_caller]
    pub fn update(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.high = None;
        }
        let time = io.time();
        if let Some((rise, fall)) = self.high
            && wait_over(time, rise, fall)
        {
            io.set(&self.pin, Level::Low);
            self.high = None;
        }
        if self.timer.due(io) {
            let high = self.duty * self.timer.period();
            if high <= 0.0 {
                io.set(&self.pin, Level::Low);
                self.high = None;
            } else {
                io.set(&self.pin, Level::High);
                self.high = (self.duty < 1.0).then_some((time, time + high));
                if let Some((_, fall)) = self.high {
                    io.wake_at(fall);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spice::{
        cosim::{CosimPin, DeviceWarnings, PinState},
        digital::{InputCharacteristics, OutputCharacteristics},
    };

    fn pins() -> Vec<PinState> {
        [("adc", false), ("pwm", true)]
            .into_iter()
            .map(|(name, output)| {
                PinState::new(CosimPin {
                    name: name.into(),
                    output: output.then(|| OutputCharacteristics::cmos(3.3)),
                    input: (!output).then(|| InputCharacteristics::cmos(3.3)),
                    control: None,
                    supply: None,
                })
            })
            .collect()
    }

    #[test]
    fn test_adc() {
        let adc = Adc::new("adc", 10, 2.048);
        let mut pins = pins();
        let mut wakes = Vec::new();
        for (voltage, code) in [
            (-0.1, 0),
            (1.0, 500),
            (1.0019, 500),
            (1.002, 501),
            (3.0, 1023),
        ] {
            pins[0].voltage = voltage;
            let io = DeviceIo {
                time: 0.0,
                first: false,
                pins: &mut pins,
                wakes: &mut wakes,
                warnings: &mut DeviceWarnings::default(),
                peers: &mut [],
            };
            assert_eq!(adc.read(&io), code, "{voltage} V");
        }
        assert_eq!(adc.voltage_of(500), 1.0);
    }

    /// Runs `step` with the pins of a device (`pwm` is an output of 0 V to 3.3 V); what it asked of
    /// `pwm`.
    fn step_with(step: impl FnOnce(&mut DeviceIo<'_>)) -> Option<super::super::Drive> {
        let mut pins = pins();
        step(&mut DeviceIo {
            time: 0.0,
            first: true,
            pins: &mut pins,
            wakes: &mut Vec::new(),
            warnings: &mut DeviceWarnings::default(),
            peers: &mut [],
        });
        pins[1].request
    }

    #[test]
    fn test_dac() {
        use super::super::Drive::Voltage;
        let dac = Dac::new("pwm", 12, 2.048);
        assert_eq!(dac.max_code(), 4095);
        for (code, voltage) in [(0, 0.0), (2000, 1.0), (4095, 2.0475)] {
            assert_eq!(
                step_with(|io| dac.write(io, code)),
                Some(Voltage(voltage)),
                "{code}"
            );
        }
        // The largest code is a step below the reference, which may be the high level.
        step_with(|io| Dac::new("pwm", 12, 3.3).check(io));
    }

    #[test]
    #[should_panic(expected = "the code 4096 does not fit in the 12 bits of the DAC")]
    fn test_dac_rejects_large_code() {
        step_with(|io| Dac::new("pwm", 12, 2.048).write(io, 4096));
    }

    /// The range is checked whatever the code written first.
    #[test]
    #[should_panic(expected = "the pin is driven between 0 V and 3.3 V")]
    fn test_dac_rejects_reference_above_pin() {
        step_with(|io| Dac::new("pwm", 12, 5.0).write(io, 0));
    }

    #[test]
    #[should_panic(expected = "the pin \"adc\" is not an output")]
    fn test_dac_on_input() {
        step_with(|io| Dac::new("adc", 12, 2.048).check(io));
    }

    #[test]
    #[should_panic(expected = "the duty of a PWM must be a number")]
    fn test_pwm_rejects_nan_duty() {
        Pwm::new("pwm", 1.0, 0.0).set_duty(f64::NAN);
    }

    /// Late in a run, a billionth of the time is longer than a short wait.
    #[test]
    fn test_short_waits_late() {
        let start = 100.0;
        let end = start + 20e-9;
        assert!(reached(start, end) && !wait_over(start, start, end));
        assert!(!wait_over(start + 19e-9, start, end));
        assert!(wait_over(end, start, end));
        // The rounding of a breakpoint.
        assert!(wait_over(end.next_down(), start, end));
        assert!(wait_over(start, start, start));
        // A long wait ends as with `reached`.
        assert!(wait_over(start - 0.9e-7, 0.0, start) && !wait_over(start - 1.1e-7, 0.0, start));

        let (mut pins, mut wakes) = (pins(), Vec::new());
        let mut pwm = Pwm::new("pwm", 1e-6, 0.0);
        pwm.set_duty(0.02);
        let mut run = |time: f64| {
            wakes.clear();
            pwm.update(&mut DeviceIo {
                time,
                first: false,
                pins: &mut pins,
                wakes: &mut wakes,
                warnings: &mut DeviceWarnings::default(),
                peers: &mut [],
            });
            pins[1].request.take()
        };
        use super::super::Drive::Level as L;
        assert_eq!(run(start), Some(L(Level::High)));
        // The end of the edge.
        assert_eq!(run(start + 2e-9), None);
        assert_eq!(run(end), Some(L(Level::Low)));
        assert_eq!(run(start + 0.9e-6), None);
        assert_eq!(run(start + 1e-6), Some(L(Level::High)));
    }

    #[test]
    fn test_periodic_and_pwm() {
        let mut pins = pins();
        let mut wakes = Vec::new();
        let mut timer = Periodic::new(1.0, 0.5);
        let mut pwm = Pwm::new("pwm", 1.0, 0.0);
        pwm.set_duty(0.25);
        let mut run = |time: f64| {
            wakes.clear();
            let mut io = DeviceIo {
                time,
                first: time == 0.0,
                pins: &mut pins,
                wakes: &mut wakes,
                warnings: &mut DeviceWarnings::default(),
                peers: &mut [],
            };
            let due = timer.due(&mut io);
            pwm.update(&mut io);
            (due, pins[1].request.take(), wakes.clone())
        };
        use super::super::Drive::Level as L;
        assert_eq!(
            run(0.0),
            (false, Some(L(Level::High)), vec![0.5, 1.0, 0.25])
        );
        assert_eq!(run(0.25), (false, Some(L(Level::Low)), vec![]));
        assert_eq!(run(0.5), (true, None, vec![1.5]));
        // Missed runs are dropped.
        assert_eq!(run(2.7), (true, Some(L(Level::High)), vec![3.5, 3.0, 2.95]));
    }
}
