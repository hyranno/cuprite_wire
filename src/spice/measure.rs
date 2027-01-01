//! Measurements of a waveform: the crossings of a level, the extremes, the average and RMS value,
//! rise and fall times, delays, step responses and the period of a periodic signal, as the `meas`
//! command of ngspice computes them, in Rust from the values of a [`SweepResult`].
//!
//! ```no_run
//! # use cuprite_wire::spice::{SpiceNetlist, analysis::Tran, measure::{Levels, Threshold}};
//! # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
//! let deck = netlist.deck();
//! let out = deck.voltage("/OUT")?;
//! let tran = Tran::new(1e-6, 5e-3).probe(&out);
//! let result = deck.analysis(&tran).run()?.result(&tran)?;
//! // The step comes at 1 ms: measure what follows it.
//! let step = result.signal(&out)?.window(1e-3..)?;
//! let rise = step.rise_time(Levels::TEN_NINETY).ok_or("no rising edge")?;
//! let overshoot = step.overshoot(2.6).ok_or("no step")?;
//! let settled = step.settling_time(2.6, 0.01).ok_or("not settled")?;
//! let crosses = step.first_crossing(Threshold::rising(2.55));
//! # Ok(()) }
//! ```
//!
//! A [`Signal`] is the waveform between its points, linear from one to the next: every
//! measurement interpolates or integrates on those lines, so it does not depend on how many points
//! the simulator chose (a transient analysis takes steps of its own between the requested ones).
//! A measurement that has nothing to measure (no crossing of the level, a single edge for a
//! period) is `None`; a signal or a window that cannot be measured at all is an error when it is
//! made.
//!
//! A [`FrequencyResponse`] measures an AC analysis the same way: the gain in decibels and the
//! phase are linear between the frequencies on a logarithmic scale, as a Bode plot draws them.
//! Get one from [`AcResult::response`], [`AcResult::transfer`] or [`AcResult::loop_gain`], or from
//! transient analyses with [`Signal::phasor`].
//!
//! [`SweepResult`]: crate::spice::analysis::SweepResult
//! [`AcResult::response`]: crate::spice::analysis::AcResult::response
//! [`AcResult::transfer`]: crate::spice::analysis::AcResult::transfer
//! [`AcResult::loop_gain`]: crate::spice::analysis::AcResult::loop_gain

use std::ops::{Bound, RangeBounds};

use crate::spice::{SimulationError, analysis::Complex, simulation};

mod frequency;

pub use frequency::{
    Band, FrequencyResponse, Gain, GainMargin, ModulusMargin, PhaseMargin, Reference,
};

/// The direction in which a signal crosses a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    /// From below the level to above it.
    Rising,
    /// From above the level to below it.
    Falling,
    /// Either way.
    Either,
}

impl Edge {
    fn matches(self, rising: bool) -> bool {
        match self {
            Edge::Rising => rising,
            Edge::Falling => !rising,
            Edge::Either => true,
        }
    }
}

/// A level and the direction of the crossings of it to look for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Threshold {
    /// The level, in the unit of the signal.
    pub level: f64,
    /// The direction of the crossings.
    pub edge: Edge,
}

impl Threshold {
    /// The crossings of `level` from below to above.
    pub fn rising(level: f64) -> Self {
        Threshold {
            level,
            edge: Edge::Rising,
        }
    }

    /// The crossings of `level` from above to below.
    pub fn falling(level: f64) -> Self {
        Threshold {
            level,
            edge: Edge::Falling,
        }
    }

    /// The crossings of `level` either way.
    pub fn either(level: f64) -> Self {
        Threshold {
            level,
            edge: Edge::Either,
        }
    }
}

/// The two levels between which [`Signal::rise_time`] and [`Signal::fall_time`] measure an edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Levels {
    /// Fractions of the range of the signal, from its minimum (0) to its maximum (1). An overshoot
    /// widens the range, so a step that overshoots is measured against its peak: give
    /// [`Levels::Absolute`] levels of the step's ends for such a signal.
    Fractions {
        /// The lower fraction.
        low: f64,
        /// The higher fraction.
        high: f64,
    },
    /// Levels in the unit of the signal.
    Absolute {
        /// The lower level.
        low: f64,
        /// The higher level.
        high: f64,
    },
}

impl Levels {
    /// From 10 % to 90 % of the range of the signal.
    pub const TEN_NINETY: Levels = Levels::Fractions {
        low: 0.1,
        high: 0.9,
    };

    /// Fractions of the range of the signal.
    ///
    /// # Panics
    /// Unless `0 < low < high < 1`: a fraction of 0 or 1 is the minimum or the maximum itself,
    /// which the signal touches without crossing it.
    #[track_caller]
    pub fn fractions(low: f64, high: f64) -> Self {
        assert!(
            0.0 < low && low < high && high < 1.0,
            "the fractions must be 0 < low < high < 1, not {low} and {high}"
        );
        Levels::Fractions { low, high }
    }

    /// Levels in the unit of the signal.
    ///
    /// # Panics
    /// Unless both are finite and `low < high`.
    #[track_caller]
    pub fn absolute(low: f64, high: f64) -> Self {
        assert!(
            low.is_finite() && high.is_finite() && low < high,
            "the levels must be finite and low < high, not {low} and {high}"
        );
        Levels::Absolute { low, high }
    }

    /// The levels for `signal`.
    fn resolve(self, signal: &Signal) -> (f64, f64) {
        match self {
            Levels::Fractions { low, high } => {
                let (min, max) = (signal.min().value, signal.max().value);
                (min + low * (max - min), min + high * (max - min))
            }
            Levels::Absolute { low, high } => (low, high),
        }
    }
}

/// A point of a signal: the lowest or the highest value and where it is on the scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extremum {
    /// The point on the scale (the time, or the swept value).
    pub at: f64,
    /// The value.
    pub value: f64,
}

/// A waveform to measure: values over an increasing scale (the time of a `Tran`, the swept value
/// of a `Dc`), linear between the points. Get one from [`SweepResult::signal`], and the part of
/// it to measure with [`Signal::window`].
///
/// [`SweepResult::signal`]: crate::spice::analysis::SweepResult::signal
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    scale: Vec<f64>,
    values: Vec<f64>,
}

fn invalid(reason: impl std::fmt::Display) -> SimulationError {
    SimulationError::Analysis(format!("the signal: {reason}"))
}

/// The ends of `range`, which must not be empty nor reach out of `first` to `last`, the ends of
/// the `whole` (e.g. "signal"). `describe` names the range from its ends in the error.
pub(super) fn range_within(
    range: &impl RangeBounds<f64>,
    first: f64,
    last: f64,
    whole: &str,
    describe: impl Fn(f64, f64) -> String,
) -> Result<(f64, f64), SimulationError> {
    let bound = |bound: Bound<&f64>, unbounded: f64| match bound {
        Bound::Included(x) | Bound::Excluded(x) => *x,
        Bound::Unbounded => unbounded,
    };
    let end = |x: f64| simulation::within_rounding(x, first, last);
    let from = end(bound(range.start_bound(), first));
    let to = end(bound(range.end_bound(), last));
    // Written so that a NaN end fails too.
    let problem = if !(first <= from && to <= last) {
        format!("it reaches out of the {whole}")
    } else if from >= to {
        "it is empty".to_string()
    } else {
        return Ok((from, to));
    };
    Err(SimulationError::Analysis(format!(
        "{}: {problem}",
        describe(from, to)
    )))
}

impl Signal {
    /// The signal of `values` at the points of `scale`.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the two differ in length, have fewer than 2 points, have a
    /// value that is not finite, or the scale decreases (a `Dc` sweep with a negative step: sweep
    /// up instead) or does not increase from its first point to its last. Points at the same
    /// place on the scale (a step of the waveform) are kept.
    pub fn new(scale: Vec<f64>, values: Vec<f64>) -> Result<Self, SimulationError> {
        if scale.len() != values.len() {
            return Err(invalid(format_args!(
                "{} points on the scale but {} values",
                scale.len(),
                values.len()
            )));
        }
        if scale.len() < 2 {
            return Err(invalid(format_args!(
                "{} points, fewer than 2",
                scale.len()
            )));
        }
        if let Some(x) = scale.iter().chain(&values).find(|x| !x.is_finite()) {
            return Err(invalid(format_args!("a value is {x}")));
        }
        if let Some(w) = scale.windows(2).find(|w| w[1] < w[0]) {
            return Err(invalid(format_args!(
                "the scale decreases from {} to {} (a `Dc` sweep must step up to be measured)",
                w[0], w[1]
            )));
        }
        if scale[0] == scale[scale.len() - 1] {
            return Err(invalid(format_args!(
                "the scale does not increase from {}",
                scale[0]
            )));
        }
        Ok(Signal { scale, values })
    }

    /// The points on the scale.
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    /// The values at the points of [`Self::scale`].
    pub fn values(&self) -> &[f64] {
        &self.values
    }

    /// The first point on the scale.
    pub fn start(&self) -> f64 {
        self.scale[0]
    }

    /// The last point on the scale.
    pub fn end(&self) -> f64 {
        self.scale[self.scale.len() - 1]
    }

    /// The value at `x` on the scale, interpolated linearly (`None` outside the signal, by more than
    /// a rounding error).
    pub fn value_at(&self, x: f64) -> Option<f64> {
        simulation::interpolate(&self.scale, &self.values, x)
    }

    /// The part of the signal within `range` on the scale, e.g. `1e-3..2e-3`, `1e-3..` or
    /// `..=2e-3` (whether an end is included makes no difference): its ends are interpolated
    /// unless they are points of the signal.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the range reaches out of the signal, is empty (its start
    /// not before its end) or has an end that is NaN.
    pub fn window(&self, range: impl RangeBounds<f64>) -> Result<Signal, SimulationError> {
        let (start, end) = (self.start(), self.end());
        let (from, to) = range_within(&range, start, end, "signal", |from, to| {
            format!("the window {from} to {to} of the signal from {start} to {end}")
        })?;
        let first = self.scale.partition_point(|&x| x < from);
        let last = self.scale.partition_point(|&x| x <= to);
        let mut scale = Vec::with_capacity(last - first + 2);
        let mut values = Vec::with_capacity(last - first + 2);
        if self.scale[first] > from {
            scale.push(from);
            values.push(self.interpolate_in(first - 1, from));
        }
        scale.extend_from_slice(&self.scale[first..last]);
        values.extend_from_slice(&self.values[first..last]);
        if self.scale[last - 1] < to {
            scale.push(to);
            values.push(self.interpolate_in(last - 1, to));
        }
        Ok(Signal { scale, values })
    }

    /// The signal with `f` of each value, at the same points of the scale.
    ///
    /// ```
    /// # use cuprite_wire::spice::measure::Signal;
    /// // The current into a supply that is charged for a part of the time: what it delivers on average.
    /// let current = Signal::new(vec![0.0, 1.0, 1.0, 2.0], vec![-3.0, -3.0, 1.0, 1.0])?;
    /// let delivered = current.map(|i| (-i).max(0.0));
    /// assert_eq!(delivered.average(), 1.5);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// The result is a straight line between the points too, where `f` of the signal may not be: with
    /// `max(0.0)`, the line that crosses 0 between two points does not bend there, and a square is too
    /// high between the points. Make the steps of the analysis small enough
    /// ([`Tran::with_max_step`](crate::spice::analysis::Tran::with_max_step)).
    ///
    /// # Panics
    /// If `f` returns a value that is not finite.
    #[must_use]
    #[track_caller]
    pub fn map(&self, mut f: impl FnMut(f64) -> f64) -> Signal {
        let mut values = Vec::with_capacity(self.values.len());
        // A loop, as a panic in a closure would not be reported at the caller.
        for (&x, &value) in self.scale.iter().zip(&self.values) {
            let mapped = f(value);
            assert!(
                mapped.is_finite(),
                "the function of a signal must return finite values, not {mapped} for {value} (at {x})"
            );
            values.push(mapped);
        }
        Signal {
            scale: self.scale.clone(),
            values,
        }
    }

    /// The value at `x` on the segment from the point `i` to the next.
    fn interpolate_in(&self, i: usize, x: f64) -> f64 {
        let (x0, x1, y0, y1) = (
            self.scale[i],
            self.scale[i + 1],
            self.values[i],
            self.values[i + 1],
        );
        y0 + (y1 - y0) * (x - x0) / (x1 - x0)
    }

    /// The segments: the width on the scale and the values at both ends.
    fn segments(&self) -> impl Iterator<Item = (f64, f64, f64)> + '_ {
        self.scale
            .windows(2)
            .zip(self.values.windows(2))
            .map(|(x, y)| (x[1] - x[0], y[0], y[1]))
    }

    /// The lowest value (the first, if it occurs more than once).
    pub fn min(&self) -> Extremum {
        self.extremum(|value, best| value < best)
    }

    /// The highest value (the first, if it occurs more than once).
    pub fn max(&self) -> Extremum {
        self.extremum(|value, best| value > best)
    }

    fn extremum(&self, better: impl Fn(f64, f64) -> bool) -> Extremum {
        let mut best = 0;
        for (i, &value) in self.values.iter().enumerate() {
            if better(value, self.values[best]) {
                best = i;
            }
        }
        Extremum {
            at: self.scale[best],
            value: self.values[best],
        }
    }

    /// The highest value minus the lowest.
    pub fn peak_to_peak(&self) -> f64 {
        self.max().value - self.min().value
    }

    /// The integral over the scale, e.g. the charge of a current over time (exact for the lines
    /// between the points, the trapezoidal rule).
    pub fn integral(&self) -> f64 {
        self.segments().map(|(h, y0, y1)| h * (y0 + y1) / 2.0).sum()
    }

    /// The average value over the scale: the [integral](Self::integral) divided by the length of
    /// the signal.
    pub fn average(&self) -> f64 {
        self.integral() / (self.end() - self.start())
    }

    /// The root mean square value over the scale (exact for the lines between the points).
    pub fn rms(&self) -> f64 {
        let squares: f64 = self
            .segments()
            .map(|(h, y0, y1)| h * (y0 * y0 + y0 * y1 + y1 * y1) / 3.0)
            .sum();
        (squares / (self.end() - self.start())).sqrt()
    }

    /// The points on the scale where the signal crosses the level of `threshold` in its
    /// direction, in order, interpolated linearly.
    ///
    /// A crossing goes from one side of the level to the other: touching the level and turning
    /// back is not one, nor is starting or ending at it. Where the signal stays at the level for
    /// some points before going on to the other side, the crossing is the first of them.
    pub fn crossings(&self, threshold: Threshold) -> Vec<f64> {
        let level = threshold.level;
        let mut crossings = Vec::new();
        // The last point off the level, and whether it is above.
        let mut previous: Option<(usize, bool)> = None;
        for (i, &y) in self.values.iter().enumerate() {
            if y == level {
                continue;
            }
            let above = y > level;
            if let Some((j, was_above)) = previous
                && was_above != above
                && threshold.edge.matches(above)
            {
                crossings.push(if i == j + 1 {
                    let (x0, x1, y0) = (self.scale[j], self.scale[i], self.values[j]);
                    x0 + (x1 - x0) * (level - y0) / (y - y0)
                } else {
                    self.scale[j + 1]
                });
            }
            previous = Some((i, above));
        }
        crossings
    }

    /// The first crossing of `threshold` (see [`Self::crossings`]).
    pub fn first_crossing(&self, threshold: Threshold) -> Option<f64> {
        self.crossings(threshold).first().copied()
    }

    /// The last crossing of `threshold` (see [`Self::crossings`]).
    pub fn last_crossing(&self, threshold: Threshold) -> Option<f64> {
        self.crossings(threshold).last().copied()
    }

    /// The time of the first rising edge between `levels`: from the last rising crossing of the
    /// low level before the first rising crossing of the high level, to that crossing. `None` if
    /// the signal does not rise through both.
    pub fn rise_time(&self, levels: Levels) -> Option<f64> {
        let (low, high) = levels.resolve(self);
        let end = self.first_crossing(Threshold::rising(high))?;
        let start = self
            .crossings(Threshold::rising(low))
            .into_iter()
            .rfind(|&x| x <= end)?;
        Some(end - start)
    }

    /// The time of the first falling edge between `levels`: from the last falling crossing of the
    /// high level before the first falling crossing of the low level, to that crossing. `None` if
    /// the signal does not fall through both.
    pub fn fall_time(&self, levels: Levels) -> Option<f64> {
        let (low, high) = levels.resolve(self);
        let end = self.first_crossing(Threshold::falling(low))?;
        let start = self
            .crossings(Threshold::falling(high))
            .into_iter()
            .rfind(|&x| x <= end)?;
        Some(end - start)
    }

    /// The delay from the first crossing of `threshold` by this signal to the first crossing of
    /// `target_threshold` by `target` at or after it, e.g. from the input of a gate to its output.
    /// `None` if either crossing is missing.
    pub fn delay(
        &self,
        threshold: Threshold,
        target: &Signal,
        target_threshold: Threshold,
    ) -> Option<f64> {
        let start = self.first_crossing(threshold)?;
        let end = target
            .crossings(target_threshold)
            .into_iter()
            .find(|&x| x >= start)?;
        Some(end - start)
    }

    /// The last value.
    pub fn final_value(&self) -> f64 {
        self.values[self.values.len() - 1]
    }

    /// How far a step from the first value of the signal to `final_value` goes beyond it, as a
    /// fraction of the step (0.05 for 5 %): above it for a rising step, below it for a falling
    /// one. 0 if it does not go beyond; `None` if the first value is `final_value`.
    ///
    /// # Panics
    /// If `final_value` is not finite.
    #[track_caller]
    pub fn overshoot(&self, final_value: f64) -> Option<f64> {
        check_final_value(final_value);
        let step = final_value - self.values[0];
        if step == 0.0 {
            return None;
        }
        let peak = if step > 0.0 { self.max() } else { self.min() };
        Some(((peak.value - final_value) / step).max(0.0))
    }

    /// The time from the start of the signal until it stays within `band` of `final_value`
    /// (`|value - final_value| <= band`), interpolated where it last enters the band: 0 if it is
    /// within from the start, `None` if it is out of the band at its end.
    ///
    /// # Panics
    /// If `final_value` is not finite, or `band` is negative or not finite.
    #[track_caller]
    pub fn settling_time(&self, final_value: f64, band: f64) -> Option<f64> {
        check_final_value(final_value);
        assert!(
            band.is_finite() && band >= 0.0,
            "the band must be finite and not negative, not {band}"
        );
        let outside = |y: f64| (y - final_value).abs() > band;
        let Some(last_out) = self.values.iter().rposition(|&y| outside(y)) else {
            return Some(0.0);
        };
        if last_out == self.values.len() - 1 {
            return None;
        }
        let y = self.values[last_out];
        let edge = final_value + band.copysign(y - final_value);
        let at = self.interpolate_x(last_out, edge);
        Some(at - self.start())
    }

    /// Where the segment from the point `i` to the next reaches the value `y`, which is between
    /// the values at its ends.
    fn interpolate_x(&self, i: usize, y: f64) -> f64 {
        let (x0, x1, y0, y1) = (
            self.scale[i],
            self.scale[i + 1],
            self.values[i],
            self.values[i + 1],
        );
        if y1 == y0 {
            x0
        } else {
            x0 + (x1 - x0) * (y - y0) / (y1 - y0)
        }
    }

    /// The period of a periodic signal: the average time between its rising crossings of
    /// `level`, from the first to the last. `None` with fewer than 2 such crossings. The
    /// crossings themselves ([`Self::crossings`]) show how much the periods vary.
    pub fn period(&self, level: f64) -> Option<f64> {
        let crossings = self.crossings(Threshold::rising(level));
        let (first, last) = (crossings.first()?, crossings.last()?);
        (crossings.len() >= 2).then(|| (last - first) / (crossings.len() - 1) as f64)
    }

    /// The frequency of a periodic signal, the inverse of [`Self::period`].
    pub fn frequency(&self, level: f64) -> Option<f64> {
        self.period(level).map(|period| 1.0 / period)
    }

    /// The fraction of the time a periodic signal is above `level`, over whole periods: from its
    /// first rising crossing of `level` to its last. `None` with fewer than 2 such crossings.
    pub fn duty_cycle(&self, level: f64) -> Option<f64> {
        let crossings = self.crossings(Threshold::rising(level));
        let (&first, &last) = (crossings.first()?, crossings.last()?);
        if crossings.len() < 2 {
            return None;
        }
        let periods = self.window(first..last).ok()?;
        let above: f64 = periods
            .segments()
            .map(|(h, y0, y1)| match (y0 > level, y1 > level) {
                (true, true) => h,
                (false, false) => 0.0,
                // The part on the side of the end above the level.
                (true, false) => h * (y0 - level) / (y0 - y1),
                (false, true) => h * (y1 - level) / (y1 - y0),
            })
            .sum();
        Some(above / (last - first))
    }

    /// The complex amplitude of the sine of `frequency` in the signal, its Fourier coefficient:
    /// the sine is `A cos(2π frequency t + φ)` for a phasor of magnitude `A` (the peak value, not
    /// RMS) and phase `φ`, with `t` the scale of the signal (so a `SIN` source without a delay
    /// has a phase of -90°). The ratio of the phasors of two signals is the transfer function at
    /// the frequency, as an AC analysis gives it, also for a circuit that has no operating point
    /// to linearize at, such as a switching converter.
    ///
    /// The magnitudes at multiples of a frequency are the harmonics, but only if the signal is
    /// whole periods of the fundamental: otherwise the fundamental does not cancel out (see below)
    /// and looks like a distortion of several percent. [`Self::thd`] takes care of it.
    ///
    /// It is integrated over the last whole periods of the signal (as many as it has), after
    /// taking out the average and the straight line between the values at their two ends, a slow
    /// drift. Other frequencies in the signal cancel out if the periods measured are also whole
    /// periods of theirs: choose `frequency` so that a switching frequency is a multiple of it,
    /// and end the signal between the edges of a switching waveform, not on one. Start it after
    /// the start-up with [`Self::window`].
    ///
    /// The integral is exact for the lines between the points, which cut the peaks of a sine:
    /// the amplitude is 3 % low with 10 points per period, 0.1 % with 50 (both signals of a ratio
    /// alike, at the same points).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the signal is shorter than a period of `frequency`.
    ///
    /// # Panics
    /// If `frequency` is not finite and above 0.
    #[track_caller]
    pub fn phasor(&self, frequency: f64) -> Result<Complex, SimulationError> {
        check_frequency(frequency);
        Ok(self.whole_periods(frequency)?.fourier(frequency))
    }

    /// The last whole periods of `frequency` in the signal, as many as it has.
    fn whole_periods(&self, frequency: f64) -> Result<Signal, SimulationError> {
        // The ends of the signal may miss the last period by a rounding error.
        let periods = ((self.end() - self.start()) * frequency + 1e-6).floor();
        if periods < 1.0 {
            return Err(invalid(format_args!(
                "it is {} long from {} to {}, shorter than a period of {frequency} Hz",
                self.end() - self.start(),
                self.start(),
                self.end()
            )));
        }
        self.window(self.start().max(self.end() - periods / frequency)..)
    }

    /// The Fourier coefficient of `frequency` over the whole signal, which is whole periods of it,
    /// without the average and the straight line between the ends.
    fn fourier(&self, frequency: f64) -> Complex {
        let (start, end) = (self.start(), self.end());
        // Every component with whole periods between the ends has the same value at both. (The
        // averages of the first and the last period would differ by a component slower than
        // `frequency`.)
        let slope = (self.final_value() - self.values[0]) / (end - start);
        let (middle, average) = ((start + end) / 2.0, self.average());
        let omega = std::f64::consts::TAU * frequency;
        let mut sum = Complex { re: 0.0, im: 0.0 };
        for (x, y) in self.scale.windows(2).zip(self.values.windows(2)) {
            let detrended = |i: usize| y[i] - average - slope * (x[i] - middle);
            sum = sum + fourier_of_line(omega, [x[0], x[1]], [detrended(0), detrended(1)]);
        }
        let scale = 2.0 / (end - start);
        Complex {
            re: sum.re * scale,
            im: sum.im * scale,
        }
    }

    /// The total harmonic distortion of a sine of the frequency `fundamental`: the root of the sum
    /// of the squares of the harmonics from the 2nd to the one of the order `harmonics`, as a
    /// fraction of the fundamental (0.01 for 1 %).
    ///
    /// It is measured over the last whole periods of the fundamental in the signal, like
    /// [`Self::phasor`], so the signal need not end at a whole period. Start it after the start-up
    /// with [`Self::window`], as what still settles counts as distortion. Noise and frequencies
    /// that are not harmonics do not count.
    ///
    /// The simulation only has the distortion that its models have: that of a linear model is 0,
    /// whatever the part does. See [`doc/verification.md`] section 1.2, also for how small a
    /// distortion can be measured.
    ///
    /// [`doc/verification.md`]: https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the signal is shorter than a period of `fundamental`, has no
    /// sine of that frequency, or has points further apart than 1/10 of a period of the highest
    /// harmonic, which would be measured too low (by 3 % at 10 points per period):
    /// give the analysis a smaller step ([`Tran::with_max_step`]) or take fewer harmonics.
    ///
    /// # Panics
    /// If `fundamental` is not finite and above 0, or `harmonics` is below 2.
    ///
    /// [`Tran::with_max_step`]: crate::spice::analysis::Tran::with_max_step
    #[track_caller]
    pub fn thd(&self, fundamental: f64, harmonics: u32) -> Result<f64, SimulationError> {
        check_frequency(fundamental);
        assert!(
            harmonics >= 2,
            "the highest harmonic must be the 2nd or above, not {harmonics}"
        );
        let whole = self.whole_periods(fundamental)?;
        let max_step = 1.0 / (POINTS_PER_PERIOD * f64::from(harmonics) * fundamental);
        // The steps of a simulator limited to `max_step` may be longer by a rounding error.
        let too_long = |x: &&[f64]| x[1] - x[0] > max_step * (1.0 + 1e-6);
        if let Some(x) = whole.scale.windows(2).find(too_long) {
            return Err(invalid(format_args!(
                "its points at {} and {} are {} apart: the harmonic {harmonics} of {fundamental} Hz \
                 needs steps of {max_step} or less",
                x[0],
                x[1],
                x[1] - x[0],
            )));
        }
        let amplitude = whole.fourier(fundamental).norm();
        let largest = whole.max().value.abs().max(whole.min().value.abs());
        // The rounding errors of a constant signal leave an amplitude above 0.
        if amplitude <= 1e-9 * largest {
            return Err(invalid(format_args!(
                "it has no sine of {fundamental} Hz from {} to {}",
                whole.start(),
                whole.end()
            )));
        }
        let squares: f64 = (2..=harmonics)
            .map(|n| whole.fourier(f64::from(n) * fundamental).norm().powi(2))
            .sum();
        Ok(squares.sqrt() / amplitude)
    }
}

/// The fewest points per period of the highest harmonic that [`Signal::thd`] accepts.
const POINTS_PER_PERIOD: f64 = 10.0;

/// Panics if `frequency` is not one that a signal can have.
#[track_caller]
fn check_frequency(frequency: f64) {
    assert!(
        frequency.is_finite() && frequency > 0.0,
        "the frequency must be finite and above 0, not {frequency}"
    );
}

/// The integral of `y(t) exp(-j omega t)` over the line from `y[0]` at `t[0]` to `y[1]` at `t[1]`.
///
/// In the form around the middle of the line, which keeps its precision for lines much shorter
/// than a period (the edges of a switching waveform).
fn fourier_of_line(omega: f64, t: [f64; 2], y: [f64; 2]) -> Complex {
    let width = t[1] - t[0];
    let half_angle = omega * width / 2.0;
    let (sin, cos) = half_angle.sin_cos();
    // The integrals over u from -1 to 1 of cos(a u) / 2 and u sin(a u) / 2, with a = half_angle.
    let (even, odd) = if half_angle < 1e-2 {
        let square = half_angle * half_angle;
        (
            1.0 - square / 6.0 + square * square / 120.0,
            half_angle * (1.0 / 3.0 - square / 30.0 + square * square / 840.0),
        )
    } else {
        (
            sin / half_angle,
            (sin - half_angle * cos) / (half_angle * half_angle),
        )
    };
    let line = Complex {
        re: width * even * (y[0] + y[1]) / 2.0,
        im: -width * odd * (y[1] - y[0]) / 2.0,
    };
    let (sin, cos) = (omega * (t[0] + t[1]) / 2.0).sin_cos();
    line * Complex { re: cos, im: -sin }
}

/// Panics if `final_value` is not finite: every comparison with a NaN fails, which would look like
/// a perfect step.
#[track_caller]
fn check_final_value(final_value: f64) {
    assert!(
        final_value.is_finite(),
        "the final value must be finite, not {final_value}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(points: &[(f64, f64)]) -> Signal {
        let (scale, values) = points.iter().copied().unzip();
        Signal::new(scale, values).unwrap()
    }

    fn assert_close(what: &str, actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{what}: {actual}, expected {expected}"
        );
    }

    /// The first-order step response 1 - exp(-t/tau), sampled unevenly, with tau = 1 (the lines
    /// between the points are within 1e-5 of it on the edge).
    fn rc_step() -> Signal {
        let mut t: f64 = 0.0;
        let mut points = Vec::new();
        while t < 10.0 {
            points.push((t, 1.0 - (-t).exp()));
            t += 0.001 + t * 0.002;
        }
        points.push((10.0, 1.0 - (-10.0f64).exp()));
        signal(&points)
    }

    #[test]
    fn test_invalid_signals() {
        let error = |scale: Vec<f64>, values: Vec<f64>| {
            let Err(SimulationError::Analysis(reason)) = Signal::new(scale, values) else {
                panic!("not an error");
            };
            reason
        };
        assert!(error(vec![0.0, 1.0], vec![0.0]).contains("2 points on the scale but 1"));
        assert!(error(vec![0.0], vec![0.0]).contains("fewer than 2"));
        assert!(error(vec![0.0, 1.0], vec![0.0, f64::NAN]).contains("NaN"));
        assert!(error(vec![1.0, 0.5, 2.0], vec![0.0; 3]).contains("decreases from 1 to 0.5"));
        assert!(error(vec![1.0, 1.0], vec![0.0; 2]).contains("does not increase"));
        // Points at the same place are a step.
        let step = signal(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (2.0, 1.0)]);
        assert_eq!(step.average(), 0.5);
        assert_eq!(step.crossings(Threshold::rising(0.5)), [1.0]);
    }

    #[test]
    fn test_window() {
        let ramp = signal(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)]);
        let w = ramp.window(0.5..2.0).unwrap();
        assert_eq!(w.scale(), [0.5, 1.0, 2.0]);
        assert_eq!(w.values(), [0.5, 1.0, 2.0]);
        let w = ramp.window(1.5..=2.5).unwrap();
        assert_eq!(w.scale(), [1.5, 2.0, 2.5]);
        assert_eq!(w.values(), [1.5, 2.0, 2.5]);
        assert_eq!(ramp.window(..).unwrap(), ramp);
        assert_eq!(ramp.window(1.0..).unwrap().scale(), [1.0, 2.0, 3.0]);
        // Within one segment.
        let w = ramp.window(1.25..1.75).unwrap();
        assert_eq!(w.scale(), [1.25, 1.75]);
        assert_eq!(w.average(), 1.5);
        for range in [-0.1..1.0, 1.0..3.1, 2.0..2.0, 2.0..1.0, f64::NAN..1.0] {
            assert!(
                matches!(
                    ramp.window(range.clone()),
                    Err(SimulationError::Analysis(_))
                ),
                "{range:?}"
            );
        }
        // An analysis may end just before its stop time, by the rounding errors of its steps.
        let end = 4e-3f64.next_down();
        let short = signal(&[(0.0, 0.0), (1e-3, 1.0), (end, 2.0)]);
        assert_eq!(short.window(1e-3..4e-3).unwrap().end(), end);
        assert_eq!(short.value_at(4e-3), Some(2.0));
        assert_eq!(short.value_at(4.000_1e-3), None);
        let message = |range| ramp.window(range).unwrap_err().to_string();
        assert!(message(1.0..4.0).ends_with(
            "the window 1 to 4 of the signal from 0 to 3: it reaches out of the signal"
        ));
        assert!(
            message(2.0..1.0).ends_with("the window 2 to 1 of the signal from 0 to 3: it is empty")
        );
    }

    #[test]
    fn test_statistics() {
        // A triangle from 0 up to 2 and down to -2 and back to 0, period 4.
        let triangle = signal(&[(0.0, 0.0), (1.0, 2.0), (3.0, -2.0), (4.0, 0.0)]);
        assert_eq!(
            triangle.max(),
            Extremum {
                at: 1.0,
                value: 2.0
            }
        );
        assert_eq!(
            triangle.min(),
            Extremum {
                at: 3.0,
                value: -2.0
            }
        );
        assert_eq!(triangle.peak_to_peak(), 4.0);
        assert_close("integral", triangle.integral(), 0.0, 1e-15);
        assert_close("average", triangle.average(), 0.0, 1e-15);
        // The RMS of a triangle wave is its amplitude / sqrt(3).
        assert_close("rms", triangle.rms(), 2.0 / 3f64.sqrt(), 1e-15);
        assert_close(
            "average",
            triangle.window(0.0..2.0).unwrap().average(),
            1.0,
            1e-15,
        );
        assert_eq!(triangle.value_at(2.0), Some(0.0));
        assert_eq!(triangle.value_at(4.5), None);
    }

    /// A sine wave sampled at uneven steps: RMS, frequency and duty cycle do not depend on the
    /// points.
    #[test]
    fn test_map() {
        let current = Signal::new(vec![0.0, 1.0, 1.0, 4.0], vec![2.0, 2.0, -1.0, -1.0]).unwrap();
        let positive = current.map(|i| i.max(0.0));
        assert_eq!(positive.scale(), current.scale());
        assert_eq!(positive.values(), [2.0, 2.0, 0.0, 0.0]);
        assert_eq!(positive.average(), 0.5);
    }

    #[test]
    #[should_panic(expected = "must return finite values, not NaN for -1 (at 2)")]
    fn test_map_to_nan() {
        let signal = Signal::new(vec![0.0, 2.0], vec![1.0, -1.0]).unwrap();
        let _ = signal.map(f64::sqrt);
    }

    #[test]
    fn test_sine() {
        let f = 50.0;
        let mut points = Vec::new();
        let mut t = 0.0;
        let mut i = 0;
        while t < 0.1 {
            points.push((t, 1.0 + 2.0 * (std::f64::consts::TAU * f * t).sin()));
            t += if i % 3 == 0 { 7e-6 } else { 23e-6 };
            i += 1;
        }
        let sine = signal(&points);
        let cycles = sine.window(0.0..0.08).unwrap();
        assert_close("average", cycles.average(), 1.0, 1e-5);
        assert_close("rms", cycles.rms(), 3f64.sqrt(), 1e-5);
        assert_close("period", sine.period(1.0).unwrap(), 0.02, 1e-9);
        assert_close("frequency", sine.frequency(1.0).unwrap(), f, 1e-5);
        assert_close("duty cycle", sine.duty_cycle(1.0).unwrap(), 0.5, 1e-6);
        // Above 2: from 1/12 to 5/12 of a period.
        assert_close("duty cycle", sine.duty_cycle(2.0).unwrap(), 1.0 / 3.0, 1e-6);
        // It starts at the level, which is not a crossing, and ends before the fifth period does.
        assert_eq!(sine.crossings(Threshold::rising(1.0)).len(), 4);
        assert_eq!(sine.crossings(Threshold::falling(1.0)).len(), 5);
        assert_eq!(sine.crossings(Threshold::either(1.0)).len(), 9);
        // Above the peak, no crossings.
        assert_eq!(sine.period(3.5), None);
        assert_eq!(sine.duty_cycle(3.5), None);
        // A single period has a single rising crossing.
        assert_eq!(sine.window(0.0..0.03).unwrap().period(1.0), None);
    }

    /// Touching the level is not a crossing; staying at it before going on is one, at its start.
    #[test]
    fn test_crossings_at_the_level() {
        let s = signal(&[
            (0.0, 0.0),
            (1.0, 1.0),
            (2.0, 0.0),
            (3.0, 1.0),
            (4.0, 1.0),
            (5.0, 2.0),
            (6.0, 1.0),
        ]);
        assert_eq!(s.crossings(Threshold::rising(1.0)), [3.0]);
        assert_eq!(s.crossings(Threshold::falling(1.0)), Vec::<f64>::new());
        assert_eq!(s.crossings(Threshold::either(0.5)), [0.5, 1.5, 2.5]);
        assert_eq!(s.first_crossing(Threshold::either(0.5)), Some(0.5));
        assert_eq!(s.last_crossing(Threshold::either(0.5)), Some(2.5));
        assert_eq!(s.first_crossing(Threshold::rising(5.0)), None);
    }

    /// 10-90 % of a first-order step is ln 9 tau, 20-80 % is ln 4 tau.
    #[test]
    fn test_rise_and_fall_time() {
        let rise = rc_step();
        // The range is 0 to 1 - exp(-10), not quite 1.
        let range = 1.0 - (-10.0f64).exp();
        assert_close(
            "10-90 %",
            rise.rise_time(Levels::TEN_NINETY).unwrap(),
            ((1.0 - 0.1 * range) / (1.0 - 0.9 * range)).ln(),
            1e-5,
        );
        assert_close(
            "20-80 %",
            rise.rise_time(Levels::absolute(0.2, 0.8)).unwrap(),
            4f64.ln(),
            1e-5,
        );
        assert_eq!(rise.fall_time(Levels::TEN_NINETY), None);
        let fall = Signal::new(
            rise.scale().to_vec(),
            rise.values().iter().map(|v| 5.0 - 5.0 * v).collect(),
        )
        .unwrap();
        assert_close(
            "fall",
            fall.fall_time(Levels::absolute(0.5, 4.5)).unwrap(),
            9f64.ln(),
            1e-5,
        );
        assert_eq!(fall.rise_time(Levels::TEN_NINETY), None);
        // A glitch through the low level before the edge: the edge starts at its last crossing.
        let glitch = signal(&[
            (0.0, 0.0),
            (1.0, 0.3),
            (2.0, 0.0),
            (3.0, 0.0),
            (4.0, 1.0),
            (5.0, 1.0),
        ]);
        assert_close(
            "glitch",
            glitch.rise_time(Levels::TEN_NINETY).unwrap(),
            0.8,
            1e-12,
        );
    }

    #[test]
    #[should_panic(expected = "0 < low < high < 1")]
    fn test_fractions_panic() {
        let _ = Levels::fractions(0.0, 0.9);
    }

    #[test]
    fn test_delay() {
        let input = signal(&[(0.0, 0.0), (1.0, 0.0), (1.1, 3.3), (5.0, 3.3)]);
        let output = signal(&[(0.0, 5.0), (1.5, 5.0), (1.7, 0.0), (5.0, 0.0)]);
        let delay = input
            .delay(Threshold::rising(1.65), &output, Threshold::falling(2.5))
            .unwrap();
        assert_close("delay", delay, 1.6 - 1.05, 1e-12);
        assert_eq!(
            input.delay(Threshold::falling(1.65), &output, Threshold::falling(2.5)),
            None
        );
        // The crossing of the target before the trigger does not count.
        assert_eq!(
            output.delay(Threshold::falling(2.5), &input, Threshold::rising(1.65)),
            None
        );
    }

    /// A step from 1 to 2 that overshoots to 2.2 and rings down.
    #[test]
    fn test_step_response() {
        let step = signal(&[
            (0.0, 1.0),
            (1.0, 2.2),
            (2.0, 1.9),
            (3.0, 2.05),
            (4.0, 1.99),
            (5.0, 2.0),
        ]);
        assert_close("overshoot", step.overshoot(2.0).unwrap(), 0.2, 1e-12);
        assert_eq!(step.final_value(), 2.0);
        // It last leaves the band of 0.02 between 3 and 4, at 2.02.
        assert_close(
            "settling",
            step.settling_time(2.0, 0.02).unwrap(),
            3.0 + 0.03 / 0.06,
            1e-12,
        );
        assert_close(
            "settling from 1",
            step.window(1.0..)
                .unwrap()
                .settling_time(2.0, 0.02)
                .unwrap(),
            2.5,
            1e-12,
        );
        assert_eq!(step.settling_time(2.0, 1.5), Some(0.0));
        assert_eq!(step.settling_time(2.1, 0.02), None);
        assert_eq!(step.overshoot(1.0), None);
        assert_eq!(step.overshoot(3.0), Some(0.0));
        // A falling step from 2.2 to 1.9 that undershoots to 1.9 below 1.95.
        let falling = step.window(1.0..2.5).unwrap();
        assert_close(
            "undershoot",
            falling.overshoot(1.95).unwrap(),
            0.05 / 0.25,
            1e-12,
        );
    }

    #[test]
    #[should_panic(expected = "the final value must be finite, not NaN")]
    fn test_overshoot_of_nan() {
        let _ = signal(&[(0.0, 0.0), (1.0, 5.0), (2.0, 1.0)]).overshoot(f64::NAN);
    }

    #[test]
    #[should_panic(expected = "the final value must be finite, not NaN")]
    fn test_settling_time_to_nan() {
        let _ = signal(&[(0.0, 0.0), (1.0, 5.0), (2.0, 1.0)]).settling_time(f64::NAN, 0.1);
    }

    /// `f` sampled at `points` uneven steps from `start` to `end`.
    fn sampled(start: f64, end: f64, points: u32, f: impl Fn(f64) -> f64) -> Signal {
        let n = f64::from(points);
        let t = |i: u32| {
            let u = f64::from(i) / n;
            start + (end - start) * (u + 0.1 / n * (u * 40.0).sin().abs())
        };
        let mut scale: Vec<f64> = (0..=points).map(t).collect();
        scale[points as usize] = end;
        let values = scale.iter().map(|&t| f(t)).collect();
        Signal::new(scale, values).unwrap()
    }

    /// A cosine of 0.5 at 0.7 rad with an offset, a drift and harmonics, over 3.3 periods.
    #[test]
    fn test_phasor() {
        let w = std::f64::consts::TAU * 1e3;
        let check = |signal: &Signal, tolerance: f64| {
            let phasor = signal.phasor(1e3).unwrap();
            assert_close("magnitude", phasor.norm(), 0.5, tolerance);
            assert_close("phase", phasor.phase(), 0.7, tolerance);
        };
        let sine = |t: f64| 0.5 * (w * t + 0.7).cos();
        check(&sampled(0.0, 3.3e-3, 20_000, sine), 1e-6);
        let all =
            |t: f64| 100.0 + 300.0 * t + sine(t) + 2.0 * (3.0 * w * t).sin() + (20.0 * w * t).cos();
        let signal = sampled(2e-3, 5.3e-3, 20_000, all);
        check(&signal, 1e-4);
        // The harmonics, and a frequency that is not in the signal.
        assert_close("3rd", signal.phasor(3e3).unwrap().norm(), 2.0, 1e-4);
        assert_close(
            "3rd",
            signal.phasor(3e3).unwrap().phase_degrees(),
            -90.0,
            0.01,
        );
        assert_close("none", signal.phasor(2e3).unwrap().norm(), 0.0, 1e-4);
        // A single period, and whole periods that rounding errors cut short.
        check(&signal.window(3e-3..4e-3).unwrap(), 1e-4);
        check(&signal.window(2.1e-3..5.1e-3).unwrap(), 1e-4);
        // 10 points per period cut the peaks by sinc^2(1/10), the phase stays.
        let coarse: Vec<f64> = (0..=40).map(|i| f64::from(i) * 1e-4).collect();
        let values = coarse.iter().map(|&t| sine(t)).collect();
        let phasor = Signal::new(coarse, values).unwrap().phasor(1e3).unwrap();
        let tenth = std::f64::consts::PI / 10.0;
        assert_close(
            "coarse",
            phasor.norm(),
            0.5 * (tenth.sin() / tenth).powi(2),
            1e-9,
        );
        assert_close("coarse phase", phasor.phase(), 0.7, 1e-9);
    }

    /// A square wave with edges much shorter than its period, down to none: its harmonics are 4 / (n pi).
    #[test]
    fn test_phasor_of_a_square_wave() {
        for edge in [1e-9, 1e-15, 0.0] {
            let mut points = vec![(0.0, 1.0)];
            for i in 0..5 {
                let t = f64::from(i) * 1e-3;
                points.extend([(t + 0.5e-3, 1.0), (t + 0.5e-3 + edge, -1.0)]);
                points.extend([(t + 1e-3 - edge, -1.0), (t + 1e-3, 1.0)]);
            }
            let signal = signal(&points);
            for n in [1.0, 3.0] {
                let phasor = signal.phasor(n * 1e3).unwrap();
                let expected = 4.0 / (n * std::f64::consts::PI);
                assert_close("magnitude", phasor.norm(), expected, 1e-5);
                assert_close("phase", phasor.phase_degrees(), -90.0, 1e-3);
            }
            assert_close("even", signal.phasor(2e3).unwrap().norm(), 0.0, 1e-5);
        }
    }

    /// A sine with harmonics of 3 % and 4 % is 5 % distorted, however many periods the signal has.
    #[test]
    fn test_thd() {
        let w = std::f64::consts::TAU * 1e3;
        let sine = |t: f64| 2.5 + 10.0 * t + 0.5 * (w * t + 0.7).sin();
        let distorted = |t: f64| sine(t) + 0.015 * (2.0 * w * t).sin() + 0.02 * (5.0 * w * t).cos();
        for end in [1e-3, 3e-3, 3.3e-3, 3.6e-3, 10.6e-3] {
            let pure = sampled(0.0, end, 20_000, sine);
            assert_close("pure", pure.thd(1e3, 10).unwrap(), 0.0, 1e-5);
            let signal = sampled(0.0, end, 20_000, distorted);
            assert_close("distorted", signal.thd(1e3, 5).unwrap(), 0.05, 1e-5);
            // Only the harmonics up to the given one count.
            assert_close("2nd", signal.thd(1e3, 4).unwrap(), 0.03, 1e-5);
        }
        // The phasors of the same signal have the fundamental in the harmonics.
        let pure = sampled(0.0, 3.6e-3, 20_000, sine);
        assert!(pure.phasor(2e3).unwrap().norm() > 0.01 * 0.5);
    }

    /// The harmonics of a square wave are 1 / n of the fundamental, the even ones 0.
    #[test]
    fn test_thd_of_a_square_wave() {
        let square = |t: f64| if (t % 1.0) < 0.5 { 1.0 } else { -1.0 };
        let signal = sampled(0.25, 3.75, 100_000, square);
        let expected = |harmonics: u32| {
            let odd = (3..=harmonics).step_by(2);
            odd.map(|n| f64::from(n).powi(-2)).sum::<f64>().sqrt()
        };
        for harmonics in [2, 3, 9, 50] {
            let thd = signal.thd(1.0, harmonics).unwrap();
            assert_close("square", thd, expected(harmonics), 1e-3);
        }
    }

    /// The fewest points accepted measure the highest harmonic 3 % low; fewer are an error.
    #[test]
    fn test_thd_needs_points() {
        let w = std::f64::consts::TAU;
        let signal = |points: u32| {
            let scale: Vec<f64> = (0..=2 * points)
                .map(|i| f64::from(i) / f64::from(points))
                .collect();
            let y = |&t: &f64| (w * t).sin() + 0.1 * (5.0 * w * t).sin();
            let values = scale.iter().map(y).collect();
            Signal::new(scale, values).unwrap()
        };
        assert_close("50", signal(50).thd(1.0, 5).unwrap(), 0.0969, 1e-4);
        let reason = signal(49).thd(1.0, 5).unwrap_err().to_string();
        assert!(
            reason.contains("the harmonic 5 of 1 Hz needs steps of 0.02 or less"),
            "{reason}"
        );
        assert!(signal(49).thd(1.0, 4).is_ok());
    }

    #[test]
    fn test_thd_without_a_fundamental() {
        let reason = |f: &dyn Fn(f64) -> f64, end: f64| {
            let signal = sampled(0.0, end, 10_000, f);
            signal.thd(1.0, 5).unwrap_err().to_string()
        };
        let none = "it has no sine of 1 Hz from 0 to 3";
        assert!(reason(&|_| 0.0, 3.0).contains(none));
        assert!(reason(&|_| 2.1, 3.0).contains(none));
        let short = reason(&|t| t.sin(), 0.9);
        assert!(short.contains("shorter than a period of 1 Hz"), "{short}");
    }

    #[test]
    #[should_panic(expected = "the highest harmonic must be the 2nd or above, not 1")]
    fn test_thd_of_the_fundamental() {
        let _ = signal(&[(0.0, 0.0), (1.0, 5.0)]).thd(1.0, 1);
    }

    /// The closed form and the series of the integral meet, and agree with a sum of small steps.
    #[test]
    fn test_fourier_of_line() {
        let (t, y) = ([0.3, 0.5], [2.0, -1.0]);
        for omega in [1e-3, 0.0999, 0.1001, 1.0, 50.0] {
            let n = 200_000;
            let h = (t[1] - t[0]) / f64::from(n);
            let mut sum = Complex { re: 0.0, im: 0.0 };
            for i in 0..n {
                let u = (f64::from(i) + 0.5) / f64::from(n);
                let angle = omega * (t[0] + (t[1] - t[0]) * u);
                let value = y[0] + (y[1] - y[0]) * u;
                sum.re += h * value * angle.cos();
                sum.im -= h * value * angle.sin();
            }
            let integral = fourier_of_line(omega, t, y);
            assert_close("re", integral.re, sum.re, 1e-9);
            assert_close("im", integral.im, sum.im, 1e-9);
        }
    }

    #[test]
    fn test_phasor_of_a_short_signal() {
        let signal = signal(&[(1.0, 0.0), (1.9, 1.0)]);
        let Err(SimulationError::Analysis(reason)) = signal.phasor(1.0) else {
            panic!("less than a period is measured");
        };
        assert!(reason.contains("shorter than a period of 1 Hz"), "{reason}");
    }

    #[test]
    #[should_panic(expected = "the frequency must be finite and above 0, not 0")]
    fn test_phasor_at_0() {
        let _ = signal(&[(0.0, 0.0), (1.0, 5.0)]).phasor(0.0);
    }
}
