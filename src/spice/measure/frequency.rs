//! Measurements of a frequency response: [`FrequencyResponse`].

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use super::{Extremum, Signal, Threshold};
use crate::spice::{
    SimulationError,
    analysis::{Complex, continuous_phase},
    simulation::within_rounding,
};

/// The gain and the phase at a frequency.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gain {
    /// The magnitude in decibels, `20 log10 |H|`.
    pub db: f64,
    /// The continuous phase in radians (see [`FrequencyResponse::phase`]).
    pub phase: f64,
}

impl Gain {
    /// The phase in degrees.
    pub fn phase_degrees(self) -> f64 {
        self.phase.to_degrees()
    }
}

/// The gain from which [`FrequencyResponse::band`] measures a drop, and the frequency the band
/// is around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reference {
    /// The gain at the lowest frequency, for a low-pass response: the band ends at its high
    /// edge.
    Lowest,
    /// The gain at the highest frequency, for a high-pass response: the band starts at its low
    /// edge.
    Highest,
    /// The [peak](FrequencyResponse::peak), for a band-pass response or a resonance.
    Peak,
    /// A gain in decibels, e.g. the nominal gain of the passband, around the peak.
    Db(f64),
}

/// The frequencies around a reference where the gain stays above a level: see
/// [`FrequencyResponse::band`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Band {
    /// The frequency the band is around: the lowest or the highest frequency, or the peak.
    pub center: f64,
    /// The level in decibels: the reference gain minus the drop.
    pub level: f64,
    /// Where the gain rises through the level below `center`; `None` if it does not (it stays
    /// above the level down to the lowest frequency).
    pub low: Option<f64>,
    /// Where the gain falls through the level above `center`; `None` if it does not (it stays
    /// above the level up to the highest frequency).
    pub high: Option<f64>,
}

impl Band {
    /// `high - low`, if both edges are there.
    pub fn width(&self) -> Option<f64> {
        Some(self.high? - self.low?)
    }

    /// The quality factor `center / width` of a resonance (with [`Reference::Peak`] and a drop of
    /// 3 dB), if both edges are there.
    pub fn q(&self) -> Option<f64> {
        Some(self.center / self.width()?)
    }
}

/// The phase margin of a loop gain: see [`FrequencyResponse::phase_margin`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PhaseMargin {
    /// The frequency where the gain crosses 0 dB.
    pub frequency: f64,
    /// How far the phase there is from ±180°, in degrees: negative if the loop gain has gone around
    /// -1, so that the closed loop is unstable.
    pub degrees: f64,
}

/// The gain margin of a loop gain: see [`FrequencyResponse::gain_margin`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GainMargin {
    /// The frequency where the phase crosses ±180°.
    pub frequency: f64,
    /// The gain there below 0 dB, in decibels (negative if the gain is above 0 dB).
    pub db: f64,
}

/// The modulus margin of a loop gain: see [`FrequencyResponse::modulus_margin`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ModulusMargin {
    /// The frequency where the loop gain is closest to -1.
    pub frequency: f64,
    /// The distance from -1 there, `|1 + T|`: 1 without any loop gain, 0 for a loop that
    /// oscillates.
    pub distance: f64,
    /// Whether `frequency` is the lowest or the highest frequency of the response: the loop gain
    /// may come closer to -1 beyond it, unless `distance` is about 1 because the gain has faded
    /// away.
    pub at_end: bool,
}

/// A frequency response to measure, as a Bode plot shows it: the gain in decibels and the
/// continuous phase, each linear between the frequencies of the analysis on a logarithmic
/// frequency scale. Get one from [`AcResult::response`], [`AcResult::transfer`] or
/// [`AcResult::loop_gain`].
///
/// [`AcResult::response`]: crate::spice::analysis::AcResult::response
/// [`AcResult::transfer`]: crate::spice::analysis::AcResult::transfer
/// [`AcResult::loop_gain`]: crate::spice::analysis::AcResult::loop_gain
#[derive(Debug, Clone, PartialEq)]
pub struct FrequencyResponse {
    frequency: Vec<f64>,
    /// The gain in decibels over `log10` of the frequency.
    db: Signal,
    /// The continuous phase in radians over `log10` of the frequency.
    phase: Signal,
}

fn invalid(reason: impl std::fmt::Display) -> SimulationError {
    SimulationError::Analysis(format!("the frequency response: {reason}"))
}

/// A hint for `values` that are all 0, or all NaN (the ratio of two such responses): the AC
/// analysis had nothing to drive the circuit.
fn ac_hint(values: &[Complex]) -> &'static str {
    let undriven = |v: &Complex| v.norm() == 0.0 || (v.re.is_nan() && v.im.is_nan());
    if values.iter().all(undriven) {
        " (as at every frequency: does the deck have a source with an AC value, \
         IndependentSource::with_ac?)"
    } else {
        ""
    }
}

impl FrequencyResponse {
    /// The response of `values` at the frequencies `frequency` in hertz.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the two differ in length, have fewer than 2 points, a
    /// frequency is not above 0 (it is measured on a logarithmic scale: start an `Ac::linear`
    /// analysis above 0) or not finite, the frequencies decrease or do not increase from the
    /// first to the last, or a value is 0 (no gain in decibels) or not finite.
    pub fn new(frequency: Vec<f64>, values: Vec<Complex>) -> Result<Self, SimulationError> {
        if frequency.len() != values.len() {
            return Err(invalid(format_args!(
                "{} frequencies but {} values",
                frequency.len(),
                values.len()
            )));
        }
        if frequency.len() < 2 {
            return Err(invalid(format_args!(
                "{} frequencies, fewer than 2",
                frequency.len()
            )));
        }
        if let Some(f) = frequency.iter().find(|f| !(f.is_finite() && **f > 0.0)) {
            return Err(invalid(format_args!(
                "a frequency is {f}, not above 0 (start the analysis above 0)"
            )));
        }
        if let Some(v) = values
            .iter()
            .find(|v| !(v.re.is_finite() && v.im.is_finite()))
        {
            return Err(invalid(format_args!(
                "a value is {v:?}{}",
                ac_hint(&values)
            )));
        }
        if let Some(i) = values.iter().position(|v| v.norm() == 0.0) {
            return Err(invalid(format_args!(
                "the value at {} Hz is 0, with no gain in decibels{}",
                frequency[i],
                ac_hint(&values)
            )));
        }
        let scale: Vec<f64> = frequency.iter().map(|f| f.log10()).collect();
        let signal = |values: Vec<f64>| {
            Signal::new(scale.clone(), values).map_err(|error| match error {
                SimulationError::Analysis(reason) => invalid(
                    reason
                        .replace("the signal: ", "")
                        .replace("the scale", "the frequency"),
                ),
                error => error,
            })
        };
        let db = signal(values.iter().map(|v| v.db()).collect())?;
        let phase = signal(continuous_phase(&values))?;
        Ok(FrequencyResponse {
            frequency,
            db,
            phase,
        })
    }

    /// The frequencies in hertz.
    pub fn frequency(&self) -> &[f64] {
        &self.frequency
    }

    /// The gain in decibels at [`Self::frequency`].
    pub fn db(&self) -> &[f64] {
        self.db.values()
    }

    /// The phase in radians at [`Self::frequency`], continuous as
    /// [`AcResult::continuous_phase`]: from -π to π at the lowest frequency, then without jumps
    /// of 2π.
    ///
    /// [`AcResult::continuous_phase`]: crate::spice::analysis::AcResult::continuous_phase
    pub fn phase(&self) -> &[f64] {
        self.phase.values()
    }

    /// The frequency at `log` on the logarithmic scale. At a point of the response it is the
    /// frequency given, which `10^log` may miss by a rounding error, even out of the response.
    fn hertz(&self, log: f64) -> f64 {
        match self.db.scale().binary_search_by(|x| x.total_cmp(&log)) {
            Ok(i) => self.frequency[i],
            Err(_) => 10f64.powf(log),
        }
    }

    /// The gain and the phase at `frequency`, interpolated linearly on the logarithmic frequency
    /// scale (`None` outside the frequencies of the response).
    pub fn gain_at(&self, frequency: f64) -> Option<Gain> {
        let last = self.frequency.len() - 1;
        let x = within_rounding(frequency, self.frequency[0], self.frequency[last]).log10();
        Some(Gain {
            db: self.db.value_at(x)?,
            phase: self.phase.value_at(x)?,
        })
    }

    /// The highest gain: `at` is the frequency and `value` the gain in decibels. Between the
    /// lowest and the highest frequency, a parabola through the highest point and its two
    /// neighbors (in decibels over the logarithmic frequency) refines it a little, since a
    /// resonance peaks between the frequencies of the analysis. A sharp resonance still needs
    /// enough points: about 10 Q points per decade to measure its peak within 0.1 dB.
    pub fn peak(&self) -> Extremum {
        let peak = self.log_peak();
        Extremum {
            at: self.hertz(peak.at),
            value: peak.value,
        }
    }

    /// [`Self::peak`] with `at` on the logarithmic frequency scale.
    fn log_peak(&self) -> Extremum {
        let (x, y) = (self.db.scale(), self.db.values());
        let point = self.db.max();
        let i = x.partition_point(|&x| x < point.at);
        let refined = (0 < i && i + 1 < x.len())
            .then(|| vertex([x[i - 1], x[i], x[i + 1]], [y[i - 1], y[i], y[i + 1]]))
            .flatten();
        let (at, value) = refined.unwrap_or((point.at, point.value));
        Extremum { at, value }
    }

    /// The frequencies where the gain crosses the level of `threshold` (in decibels) in its
    /// direction, in order: [`Signal::crossings`] on the logarithmic frequency scale.
    pub fn db_crossings(&self, threshold: Threshold) -> Vec<f64> {
        self.db
            .crossings(threshold)
            .into_iter()
            .map(|x| self.hertz(x))
            .collect()
    }

    /// The band around `reference` where the gain stays above the reference gain minus `drop_db`
    /// decibels (3 for the -3 dB bandwidth): its edges are the nearest crossings of that level
    /// on either side of the reference frequency. `None` if the gain at the reference frequency
    /// is below the level ([`Reference::Db`] above the peak).
    ///
    /// # Panics
    /// If `drop_db` is not finite and above 0, or the gain of [`Reference::Db`] is not finite.
    #[track_caller]
    pub fn band(&self, reference: Reference, drop_db: f64) -> Option<Band> {
        assert!(
            drop_db.is_finite() && drop_db > 0.0,
            "the drop must be finite and above 0, not {drop_db}"
        );
        let (scale, db) = (self.db.scale(), self.db.values());
        let n = scale.len();
        let (center, reference_db) = match reference {
            Reference::Lowest => (scale[0], db[0]),
            Reference::Highest => (scale[n - 1], db[n - 1]),
            Reference::Peak => {
                let peak = self.log_peak();
                (peak.at, peak.value)
            }
            Reference::Db(gain) => {
                assert!(gain.is_finite(), "the reference gain must be finite");
                (self.log_peak().at, gain)
            }
        };
        let level = reference_db - drop_db;
        if self.db.value_at(center)? < level {
            return None;
        }
        let low = self
            .db
            .crossings(Threshold::rising(level))
            .into_iter()
            .rfind(|&x| x <= center);
        let high = self
            .db
            .crossings(Threshold::falling(level))
            .into_iter()
            .find(|&x| x >= center);
        Some(Band {
            center: self.hertz(center),
            level,
            low: low.map(|x| self.hertz(x)),
            high: high.map(|x| self.hertz(x)),
        })
    }

    /// The phase margin of this response as a loop gain `T` (see [`AcResult::loop_gain`]): how far
    /// the phase is from ±180° where the gain crosses 0 dB. If it crosses more than once, the
    /// smallest margin of the crossings. `None` if the gain does not cross 0 dB.
    ///
    /// The margin is negative if `T` has gone around -1 before the crossing, that is, if the phase
    /// crossed ±180° with a gain above 0 dB and did not come back. A phase that crosses ±180° with a
    /// gain below 0 dB, or that starts at another multiple of 360° (a loop coupled by capacitors),
    /// does no harm. This assumes that `T` itself is stable, as without its feedback. Start the
    /// analysis where the loop is simple, below its poles and zeros (but for integrators and coupling
    /// capacitors): the slope of the gain there tells the turn of the phase at a gain above 0 dB.
    ///
    /// If the sign of `T` is wrong (positive feedback at the lowest frequency, with a gain above 0
    /// dB), the margin is negative.
    ///
    /// [`AcResult::loop_gain`]: crate::spice::analysis::AcResult::loop_gain
    pub fn phase_margin(&self) -> Option<PhaseMargin> {
        let crossings = self.phase_crossings();
        self.db
            .crossings(Threshold::either(0.0))
            .into_iter()
            .filter_map(|x| {
                // The turns of the phase while the gain is below 0 dB are not around -1.
                let harmless: f64 = crossings
                    .iter()
                    .take_while(|crossing| crossing.at < x)
                    .filter(|crossing| crossing.db < 0.0)
                    .map(|crossing| if crossing.rising { TAU } else { -TAU })
                    .sum();
                let phase = self.phase.value_at(x)? - harmless;
                let margin = self
                    .first_turns()
                    .map(|turn| PI - (phase + turn).abs())
                    .fold(f64::INFINITY, f64::min);
                Some(PhaseMargin {
                    frequency: self.hertz(x),
                    degrees: margin.to_degrees(),
                })
            })
            .min_by(|a, b| a.degrees.total_cmp(&b.degrees))
    }

    /// What to add to [`Self::phase`], which starts between -π and π, for the phase of a loop gain
    /// counted from a `T` that has not gone around -1.
    ///
    /// If `|T|` starts below 1, it has not: 0. Otherwise the phase of a simple loop follows from the
    /// slope of its gain, 90° for each 20 dB per decade: two integrators start at -180°, which the
    /// first value may have as +179.9°. If that decides between two turns no better than by chance
    /// (the sign of `T` is wrong), both are given.
    fn first_turns(&self) -> impl Iterator<Item = f64> {
        /// How far from the slope a turn is taken as possible: 180° and some room.
        const REACH: f64 = PI * 7.0 / 6.0;
        let (x, db) = (self.db.scale(), self.db.values());
        let start = self.phase.values()[0];
        // The frequencies may repeat, but not up to the last one.
        let next = x.iter().position(|&x1| x1 > x[0]).unwrap_or(0);
        let expected = (db[0] > 0.0 && next > 0)
            .then(|| (db[next] - db[0]) / (x[next] - x[0]) / 20.0 * FRAC_PI_2);
        let turns = expected.map(|expected| {
            let nearest = ((expected - start) / TAU).round();
            [-1.0, 0.0, 1.0]
                .map(|turn| (nearest + turn) * TAU)
                .into_iter()
                .filter(move |turn| (start + turn - expected).abs() <= REACH)
        });
        let below = expected.is_none().then_some(0.0);
        turns.into_iter().flatten().chain(below)
    }

    /// Where the phase crosses ±180° or another odd multiple of 180°, in order.
    fn phase_crossings(&self) -> Vec<PhaseCrossing> {
        let (low, high) = (self.phase.min().value, self.phase.max().value);
        let level = |turns: f64| PI + turns * TAU;
        let first = ((low - PI) / TAU).ceil();
        let mut crossings: Vec<PhaseCrossing> = (0..)
            .map(|i| level(first + f64::from(i)))
            .take_while(|&level| level <= high)
            .flat_map(|level| {
                [
                    (true, Threshold::rising(level)),
                    (false, Threshold::falling(level)),
                ]
            })
            .flat_map(|(rising, threshold)| {
                let crossings = self.phase.crossings(threshold).into_iter();
                crossings.filter_map(move |at| {
                    Some(PhaseCrossing {
                        at,
                        rising,
                        db: self.db.value_at(at)?,
                    })
                })
            })
            .collect();
        crossings.sort_by(|a, b| a.at.total_cmp(&b.at));
        crossings
    }

    /// The gain margin of this response as a loop gain `T` (see [`AcResult::loop_gain`]): how
    /// far the gain is below 0 dB where the phase crosses ±180° (or turns further, at ±540°, ...).
    /// If it crosses more than once, the smallest margin of the crossings: negative also for a
    /// stable loop that a lower gain makes unstable. `None` if the phase does not cross ±180°, as for
    /// a loop with one or two poles.
    ///
    /// [`AcResult::loop_gain`]: crate::spice::analysis::AcResult::loop_gain
    pub fn gain_margin(&self) -> Option<GainMargin> {
        self.phase_crossings()
            .into_iter()
            .map(|crossing| GainMargin {
                frequency: self.hertz(crossing.at),
                db: -crossing.db,
            })
            .min_by(|a, b| a.db.total_cmp(&b.db))
    }

    /// The modulus margin (vector margin) of this response as a loop gain `T` (see
    /// [`AcResult::loop_gain`]): the smallest distance `|1 + T|` of `T` from -1. Its inverse is
    /// the highest `|1 / (1 + T)|`, how much the loop amplifies a disturbance at worst. Unlike the
    /// phase and gain margins, which look at one frequency each, it also finds a resonance that
    /// brings `T` close to -1 between their frequencies.
    ///
    /// It is a distance, so it does not tell whether the loop is stable: an unstable loop passes
    /// -1 on the other side. Check [`Self::phase_margin`] as well.
    ///
    /// [`AcResult::loop_gain`]: crate::spice::analysis::AcResult::loop_gain
    pub fn modulus_margin(&self) -> ModulusMargin {
        let last = self.db.scale().len() - 1;
        let point = |i: usize| {
            let distance = distance_from_minus_one(self.db.values()[i], self.phase.values()[i]);
            (self.db.scale()[i], distance, i == 0 || i == last)
        };
        let between = (0..last).flat_map(|i| {
            let ends = |points: &[f64]| [points[i], points[i + 1]];
            let [x0, x1] = ends(self.db.scale());
            closest_approaches(ends(self.db.values()), ends(self.phase.values()))
                .into_iter()
                .map(move |(u, distance)| (x0 + (x1 - x0) * u, distance, false))
        });
        let (at, distance, at_end) = (1..=last)
            .map(point)
            .chain(between)
            .fold(point(0), |best, x| if x.1 < best.1 { x } else { best });
        ModulusMargin {
            frequency: self.hertz(at),
            distance,
            at_end,
        }
    }
}

/// Where the phase of a loop gain crosses an odd multiple of 180°.
struct PhaseCrossing {
    /// The place on the logarithmic frequency scale.
    at: f64,
    /// Whether the phase rises.
    rising: bool,
    /// The gain there in decibels.
    db: f64,
}

/// `|1 + T|` of the `T` with a gain of `db` and a phase of `phase` radians.
fn distance_from_minus_one(db: f64, phase: f64) -> f64 {
    let r = 10f64.powf(db / 20.0);
    (1.0 + r * phase.cos()).hypot(r * phase.sin())
}

/// The minima of `|1 + T|` inside a segment where the gain goes linearly from `db[0]` to `db[1]`
/// and the phase from `phase[0]` to `phase[1]`: how far along the segment (0 to 1), and the
/// distance.
fn closest_approaches(db: [f64; 2], phase: [f64; 2]) -> Vec<(f64, f64)> {
    /// The phase turns by at most π in a segment, so the slope changes its sign a few times.
    const PARTS: u32 = 32;
    let at = |ends: [f64; 2], u: f64| ends[0] + (ends[1] - ends[0]) * u;
    // Of |1 + T|^2 = 1 + 2 r cos(phase) + r^2, with r = exp(growth u + ...): the derivative
    // divided by 2 r, which is not 0.
    let growth = (db[1] - db[0]) * std::f64::consts::LN_10 / 20.0;
    let turn = phase[1] - phase[0];
    let slope = |u: f64| {
        let (r, phase) = (10f64.powf(at(db, u) / 20.0), at(phase, u));
        growth * (phase.cos() + r) - turn * phase.sin()
    };
    (0..PARTS)
        .filter_map(|i| {
            let (mut low, mut high) = (
                f64::from(i) / f64::from(PARTS),
                f64::from(i + 1) / f64::from(PARTS),
            );
            if !(slope(low) < 0.0 && slope(high) >= 0.0) {
                return None;
            }
            for _ in 0..50 {
                let middle = (low + high) / 2.0;
                if slope(middle) < 0.0 {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            Some((high, distance_from_minus_one(at(db, high), at(phase, high))))
        })
        .collect()
}

/// The vertex of the parabola through 3 points, if it opens downward (the highest point).
fn vertex(x: [f64; 3], y: [f64; 3]) -> Option<(f64, f64)> {
    let (d0, d2) = (x[1] - x[0], x[2] - x[1]);
    // The slopes on both sides and the curvature.
    let (s0, s2) = ((y[1] - y[0]) / d0, (y[2] - y[1]) / d2);
    let a = (s2 - s0) / (d0 + d2);
    if a >= 0.0 || a.is_nan() {
        return None;
    }
    // The slope at x[1] of the parabola y = y1 + b (x - x1) + a (x - x1)^2.
    let b = s0 + a * d0;
    let dx = -b / (2.0 * a);
    Some((x[1] + dx, y[1] + b * dx + a * dx * dx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(what: &str, actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{what}: {actual}, expected {expected}"
        );
    }

    /// `points` frequencies per decade from `start` to `stop`, as `Ac::decade`.
    fn decade(points: u32, start: f64, stop: f64) -> Vec<f64> {
        let decades = (stop / start).log10();
        let n = (decades * f64::from(points)).round() as i32;
        (0..=n)
            .map(|i| start * 10f64.powf(f64::from(i) / f64::from(points)))
            .collect()
    }

    fn response(frequency: Vec<f64>, h: impl Fn(Complex) -> Complex) -> FrequencyResponse {
        let values = frequency
            .iter()
            .map(|&f| {
                h(Complex {
                    re: 0.0,
                    im: TAU * f,
                })
            })
            .collect();
        FrequencyResponse::new(frequency, values).unwrap()
    }

    fn inv(a: Complex) -> Complex {
        Complex { re: 1.0, im: 0.0 } / a
    }

    /// 1 + s / p.
    fn pole(s: Complex, p: f64) -> Complex {
        Complex {
            re: 1.0 + s.re / p,
            im: s.im / p,
        }
    }

    #[test]
    fn test_invalid_responses() {
        let one = Complex { re: 1.0, im: 0.0 };
        let error = |frequency: Vec<f64>, values: Vec<Complex>| {
            let Err(SimulationError::Analysis(reason)) = FrequencyResponse::new(frequency, values)
            else {
                panic!("not an error");
            };
            reason
        };
        assert!(error(vec![1.0, 2.0], vec![one]).contains("2 frequencies but 1"));
        assert!(error(vec![1.0], vec![one]).contains("fewer than 2"));
        assert!(error(vec![0.0, 1.0], vec![one; 2]).contains("is 0, not above 0"));
        assert!(error(vec![2.0, 1.0], vec![one; 2]).contains("the frequency decreases"));
        let zero = Complex { re: 0.0, im: 0.0 };
        assert!(error(vec![1.0, 2.0], vec![one, zero]).contains("at 2 Hz is 0"));
        let nan = Complex {
            re: f64::NAN,
            im: 0.0,
        };
        assert!(error(vec![1.0, 2.0], vec![one, nan]).contains("NaN"));
    }

    /// A first-order low-pass at 1 kHz: -3.01 dB and -45° at the pole, the bandwidth.
    #[test]
    fn test_low_pass() {
        let h = response(decade(10, 10.0, 1e6), |s| inv(pole(s, TAU * 1e3)));
        let gain = h.gain_at(1e3).unwrap();
        // 1 kHz is a point of the analysis.
        assert_close("db", gain.db, -10.0 * 2f64.log10(), 1e-9);
        assert_close("phase", gain.phase_degrees(), -45.0, 1e-9);
        // Between the points the error of the lines is small.
        let gain = h.gain_at(1.5e3).unwrap();
        assert_close("db", gain.db, -10.0 * (1.0 + 1.5f64.powi(2)).log10(), 0.02);
        assert_eq!(h.gain_at(5.0), None);
        for (end, at) in [(0, 10f64.next_down()), (50, 1e6 * (1.0 + 1e-12))] {
            assert_eq!(h.gain_at(at).map(|gain| gain.db), Some(h.db()[end]));
        }
        let band = h.band(Reference::Lowest, 3.0).unwrap();
        assert_eq!(band.low, None);
        assert_eq!(band.center, 10.0);
        assert_close("cutoff", band.high.unwrap(), 1e3 * 0.9977, 2.0);
        assert_eq!(band.width(), None);
        // A high-pass: 1 - the low-pass.
        let high = response(decade(10, 10.0, 1e6), |s| {
            Complex {
                re: 0.0,
                im: s.im / (TAU * 1e3),
            } / pole(s, TAU * 1e3)
        });
        let band = high.band(Reference::Highest, 3.0).unwrap();
        assert_close("cutoff", band.low.unwrap(), 1e3 / 0.9977, 2.0);
        assert_eq!(band.high, None);
        // Above the gain everywhere: no band.
        assert_eq!(h.band(Reference::Db(10.0), 3.0), None);
        assert_eq!(h.db_crossings(Threshold::falling(-20.0)).len(), 1);
    }

    /// A series RLC band-pass with Q = 5 at 10 kHz: the refined peak and the -3 dB band.
    #[test]
    fn test_resonance() {
        let (f0, q) = (10e3, 5.0);
        let w0 = TAU * f0;
        // H = (s w0 / Q) / (s^2 + s w0 / Q + w0^2), 0 dB at f0.
        let h = response(decade(100, 100.0, 1e6), |s| {
            let numerator = Complex {
                re: 0.0,
                im: s.im * w0 / q,
            };
            let denominator = Complex {
                re: w0 * w0 - s.im * s.im,
                im: s.im * w0 / q,
            };
            numerator / denominator
        });
        let peak = h.peak();
        assert_close("peak", peak.at, f0, f0 * 1e-9);
        assert_close("peak", peak.value, 0.0, 1e-9);
        let band = h.band(Reference::Peak, 3.0103).unwrap();
        // The edges of the -3 dB band are f0 (sqrt(1 + 1/(4Q^2)) -+ 1/(2Q)).
        let root = (1.0 + 1.0 / (4.0 * q * q)).sqrt();
        assert_close("low", band.low.unwrap(), f0 * (root - 0.5 / q), 15.0);
        assert_close("high", band.high.unwrap(), f0 * (root + 0.5 / q), 15.0);
        assert_close("q", band.q().unwrap(), q, 0.02);
    }

    /// A peak between the frequencies of the analysis is refined by the parabola.
    #[test]
    fn test_peak_between_points() {
        let (f0, q) = (12.3e3, 5.0);
        let w0 = TAU * f0;
        let h = response(decade(50, 100.0, 1e6), |s| {
            Complex {
                re: w0 * w0,
                im: 0.0,
            } / Complex {
                re: w0 * w0 - s.im * s.im,
                im: s.im * w0 / q,
            }
        });
        // The peak of a second-order low-pass: f0 sqrt(1 - 1/(2Q^2)), Q / sqrt(1 - 1/(4Q^2)).
        let peak = h.peak();
        let at = f0 * (1.0 - 0.5 / (q * q)).sqrt();
        let value = 20.0 * (q / (1.0 - 0.25 / (q * q)).sqrt()).log10();
        let point = h.db().iter().copied().fold(f64::MIN, f64::max);
        assert!(value - point > 0.06, "{point}");
        assert_close("peak", peak.value, value, 0.03);
        assert_close("peak", peak.at, at, at * 0.005);
        // A peak at an end is not refined.
        let low = response(decade(10, 10.0, 1e3), |s| inv(pole(s, TAU * 1e3)));
        assert_eq!(
            low.peak(),
            Extremum {
                at: 10.0,
                value: low.db()[0]
            }
        );
    }

    /// T = A / ((1 + s/p1)(1 + s/p2)(1 + s/p3)): the margins against the values solved for.
    #[test]
    fn test_margins() {
        let (a, p) = (1e3, TAU * 1e3);
        // Three equal poles: the phase is -180° at sqrt(3) p, where |T| = A / 8.
        let t = response(decade(50, 1.0, 1e7), |s| {
            Complex { re: a, im: 0.0 } / (pole(s, p) * pole(s, p) * pole(s, p))
        });
        let gm = t.gain_margin().unwrap();
        assert_close("gm frequency", gm.frequency, 3f64.sqrt() * 1e3, 1.0);
        assert_close("gm", gm.db, -20.0 * (a / 8.0).log10(), 0.01);
        // |T| = 1 where (1 + (f/1k)^2)^(3/2) = A: f = 1k sqrt(A^(2/3) - 1).
        let pm = t.phase_margin().unwrap();
        let crossover = (a.powf(2.0 / 3.0) - 1.0).sqrt();
        assert_close("pm frequency", pm.frequency, crossover * 1e3, 10.0);
        assert_close(
            "pm",
            pm.degrees,
            180.0 - 3.0 * crossover.atan().to_degrees(),
            0.05,
        );
        assert!(pm.degrees < 0.0, "unstable: {}", pm.degrees);
        // Two poles: no gain margin; a phase margin of 180 - 90 - atan(fc / p2).
        let t = response(decade(50, 1.0, 1e7), |s| {
            Complex { re: 1e5, im: 0.0 } / (pole(s, TAU * 10.0) * pole(s, TAU * 1e6))
        });
        assert_eq!(t.gain_margin(), None);
        let pm = t.phase_margin().unwrap();
        let phase = t.gain_at(pm.frequency).unwrap().phase;
        assert_close("pm", pm.degrees, 180.0 + phase.to_degrees(), 1e-9);
        assert_close("pm", pm.degrees, 51.8, 0.1);
        // A gain that never reaches 0 dB.
        let low = response(decade(10, 10.0, 1e3), |s| inv(pole(s, PI)));
        assert_eq!(low.phase_margin(), None);
    }

    fn real(re: f64) -> Complex {
        Complex { re, im: 0.0 }
    }

    /// A loop coupled by capacitors has the margin at the crossover of the loop without them, though
    /// its phase starts 90° higher for each.
    #[test]
    fn test_margins_of_ac_coupled_loops() {
        let p = TAU * 1e4;
        let dc_coupled = |s: Complex| real(30.0) / (pole(s, p) * pole(s, 8.0 * p));
        let expected = response(decade(50, 0.01, 1e7), dc_coupled);
        let expected = expected.phase_margin().unwrap();
        assert!((20.0..60.0).contains(&expected.degrees), "{expected:?}");
        for couplings in 1..=4 {
            let t = |s: Complex| {
                let high_pass = s / real(TAU) / pole(s, TAU);
                (0..couplings).fold(dc_coupled(s), |t, _| t * high_pass)
            };
            let whole = response(decade(50, 0.01, 1e7), t);
            let pm = whole.phase_margin().unwrap();
            let what = format!("{couplings} couplings: {pm:?}");
            match couplings {
                1 => assert_close(&what, pm.degrees, expected.degrees, 0.1),
                // The crossover below the couplings has a smaller margin.
                2 => assert!(
                    pm.frequency < 1.0 && (0.0..30.0).contains(&pm.degrees),
                    "{what}"
                ),
                // Unstable at low frequencies.
                _ => assert!(pm.degrees < 0.0, "{what}"),
            }
            // From a gain above 0 dB, on the slope of the couplings: only the upper crossover.
            if couplings <= 2 {
                let upper = response(decade(50, 0.7, 1e7), t);
                assert!(upper.db()[0] > 0.0);
                let pm = upper.phase_margin().unwrap();
                assert_close(&what, pm.degrees, expected.degrees, 0.1);
            }
        }
    }

    /// Loops with integrators start at -90° for each, and their zeros bring the phase back.
    #[test]
    fn test_margins_of_integrators() {
        let w = TAU * 1e3;
        for integrators in 1..=3 {
            for pole_before_zero in [false, true] {
                // K / s^n with n - 1 zeros a decade below the crossover at about 1 kHz, and a pole a
                // decade above it. Optionally a lag at low frequencies, which puts the start just
                // below -180° for two integrators.
                let t = |s: Complex| {
                    let zeros =
                        (1..integrators).fold(real(1.0), |t, _| t * (pole(s, 0.1 * w) * real(0.1)));
                    let x = s / real(w);
                    let t = (0..integrators).fold(zeros / pole(s, 10.0 * w), |t, _| t / x);
                    if pole_before_zero {
                        t * pole(s, 0.02 * w) / pole(s, 0.019 * w)
                    } else {
                        t
                    }
                };
                for start in [0.1, 10.0] {
                    let t = response(decade(50, start, 1e7), t);
                    let pm = t.phase_margin().unwrap();
                    let at = pm.frequency / 1e3;
                    let expected = 90.0
                        - f64::from(integrators - 1) * (0.1 / at).atan().to_degrees()
                        - (at / 10.0).atan().to_degrees();
                    let what = format!("{integrators} integrators from {start} Hz");
                    assert_close(&what, pm.degrees, expected, 0.2);
                }
            }
        }
    }

    /// The sign of the margins is that of the stability: three equal poles oscillate at A = 8.
    #[test]
    fn test_margins_of_unstable_loops() {
        let p = TAU * 1e3;
        for a in [1.5, 4.0, 7.9, 8.1, 20.0, 1e3, 1e5] {
            let loop_gain = |s: Complex| real(a) / (pole(s, p) * pole(s, p) * pole(s, p));
            let t = response(decade(100, 1.0, 1e7), loop_gain);
            let (pm, gm) = (t.phase_margin().unwrap(), t.gain_margin().unwrap());
            assert_eq!(pm.degrees > 0.0, a < 8.0, "{a}: {pm:?}");
            assert_eq!(gm.db > 0.0, a < 8.0, "{a}: {gm:?}");
            // Near the limit, every margin is near 0.
            if (a - 8.0f64).abs() < 0.2 {
                assert!(pm.degrees.abs() < 1.0 && gm.db.abs() < 0.2);
                assert!(t.modulus_margin().distance < 0.02);
            }
            // Coupled by a capacitor, it is as unstable.
            let coupled = response(decade(100, 1e-4, 1e7), |s| {
                loop_gain(s) * (s / real(0.1)) / pole(s, 0.1)
            });
            let coupled = coupled.phase_margin().unwrap();
            assert!(coupled.degrees <= pm.degrees + 0.1, "{a}: {coupled:?}");
            assert_eq!(coupled.degrees > 0.0, a < 8.0, "{a}: {coupled:?}");
        }
    }

    /// The arguments of `loop_gain` swapped (1 / T), and the wrong sign (-T).
    #[test]
    fn test_margins_of_wrong_loop_gains() {
        let p = TAU * 1e3;
        let loop_gain = |s: Complex| real(5.0) / (pole(s, p) * pole(s, p) * pole(s, p));
        let frequency = || decade(50, 1.0, 1e6);
        let t = response(frequency(), loop_gain);
        let inverse = response(frequency(), |s| real(1.0) / loop_gain(s));
        // The distance from ±180° is the same, not the 180° and more of 180° plus the phase.
        assert_close(
            "pm",
            inverse.phase_margin().unwrap().degrees,
            t.phase_margin().unwrap().degrees,
            1e-6,
        );
        let (gm, inverse_gm) = (t.gain_margin().unwrap(), inverse.gain_margin().unwrap());
        assert_close("gm", inverse_gm.db, -gm.db, 1e-6);

        // Positive feedback with a gain above 1 at DC latches.
        for a in [5.0, 100.0] {
            for rest in [real(1.0), Complex { re: 1.0, im: 1e-9 }] {
                let t = response(frequency(), |s| real(-a) * rest / pole(s, p));
                let pm = t.phase_margin().unwrap();
                assert!(pm.degrees < 0.0, "{pm:?}");
            }
        }
    }

    /// Gains in dB and phases in degrees, at 1, 10, 100, ... Hz.
    fn points(points: &[(f64, f64)]) -> FrequencyResponse {
        let frequency = (0..points.len() as i32).map(|i| 10f64.powi(i)).collect();
        let values = points.iter().map(|(db, degrees)| {
            let (r, phase) = (10f64.powf(db / 20.0), degrees.to_radians());
            Complex {
                re: r * phase.cos(),
                im: r * phase.sin(),
            }
        });
        FrequencyResponse::new(frequency, values.collect()).unwrap()
    }

    /// Only a phase that crosses -180° with a gain above 0 dB goes around -1.
    #[test]
    fn test_margins_around_minus_one() {
        // A resonance above 0 dB after the delay of the loop has turned the phase below 0 dB.
        let t = points(&[
            (20.0, -90.0),
            (-20.0, -130.0),
            (-20.0, -250.0),
            (-20.0, -350.0),
            (10.0, -380.0),
            (-30.0, -440.0),
        ]);
        let pm = t.phase_margin().unwrap();
        assert_close("pm", pm.degrees, 70.0, 1e-6);
        // Above 0 dB on the way down to -250°, and no way back.
        let t = points(&[(20.0, -90.0), (10.0, -220.0), (-20.0, -250.0)]);
        assert_close("pm", t.phase_margin().unwrap().degrees, -50.0, 1e-6);
        // Conditionally stable: down to -220° and back, above 0 dB.
        let t = points(&[
            (60.0, -90.0),
            (40.0, -220.0),
            (20.0, -140.0),
            (-20.0, -120.0),
        ]);
        assert_close("pm", t.phase_margin().unwrap().degrees, 50.0, 1e-6);
        assert!(t.gain_margin().unwrap().db < -20.0);
        // A phase turning up past +180°, of a loop above 0 dB at its low end.
        let t = points(&[(20.0, -10.0), (25.0, 100.0), (10.0, 220.0), (-10.0, 220.0)]);
        assert_close("pm", t.phase_margin().unwrap().degrees, -40.0, 1e-6);
    }

    /// The distance of T from -1 against the minimum solved for, or found on a dense grid.
    #[test]
    fn test_modulus_margin() {
        // T = 1 / (z (1 + z)) with z = s/p: with y = |z|^2, |1 + T|^2 = (y^2 - y + 1) / (y^2 + y),
        // whose derivative is 0 where 2 y^2 - 2 y - 1 = 0.
        let p = TAU * 1e3;
        let loop_gain = |s: Complex| Complex { re: p, im: 0.0 } / (s * pole(s, p));
        let y: f64 = (1.0 + 3f64.sqrt()) / 2.0;
        let distance = ((y * y - y + 1.0) / (y * y + y)).sqrt();
        let m = response(decade(50, 10.0, 1e6), loop_gain).modulus_margin();
        assert_close("frequency", m.frequency, y.sqrt() * 1e3, 5.0);
        assert_close("distance", m.distance, distance, 1e-4);
        assert!(!m.at_end);
        // Coarse points do not miss it by much, and it is never above the points.
        let coarse = response(decade(5, 10.0, 1e6), loop_gain).modulus_margin();
        assert_close("coarse", coarse.distance, distance, 0.01);

        // The analysis stops before the minimum.
        let m = response(decade(50, 10.0, 1e3), loop_gain).modulus_margin();
        assert!(m.at_end && m.distance > distance, "{m:?}");
        assert_close("end", m.frequency, 1e3, 1e-9);
        // A single pole only fades away.
        let m = response(decade(50, 10.0, 1e6), |s| Complex { re: p, im: 0.0 } / s);
        let m = m.modulus_margin();
        assert!(m.at_end, "{m:?}");
        assert_close("faded", m.distance, 1.0, 1e-6);
    }

    /// A resonance beyond the crossover, with the loop gain below 0 dB: the phase margin is 81°
    /// and the gain margin 5 dB, but T comes closer to -1 between their frequencies.
    #[test]
    fn test_modulus_margin_of_a_resonance() {
        let (w0, q) = (TAU * 10e3, 21.0);
        let one = Complex { re: 1.0, im: 0.0 };
        // An integrator crossing 0 dB at 900 Hz and a pole with a lag of 60° at the resonance of
        // 10 kHz, where |T| = 0.09 cos(60°) Q = 0.945: T draws about a circle of that diameter.
        let loop_gain = |s: Complex| {
            let x = Complex {
                re: 0.0,
                im: s.im / w0,
            };
            let damping = Complex {
                re: 0.0,
                im: x.im / q,
            };
            let integrator = Complex {
                re: TAU * 900.0,
                im: 0.0,
            } / s;
            integrator / pole(s, w0 / 3f64.sqrt()) / (one + x * x + damping)
        };
        let t = response(decade(400, 10.0, 1e6), loop_gain);
        assert_close("pm", t.phase_margin().unwrap().degrees, 81.0, 0.5);
        assert_close("gm", t.gain_margin().unwrap().db, 5.3, 0.1);
        // Of the loop gain itself, every 0.1 Hz.
        let (at, distance) = (80_000..120_000)
            .map(|i| {
                let f = f64::from(i) / 10.0;
                let t = loop_gain(Complex {
                    re: 0.0,
                    im: TAU * f,
                });
                (f, (one + t).norm())
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(distance < 0.36, "{distance}");
        let m = t.modulus_margin();
        // The lines between 400 points per decade are this close to the resonance.
        assert_close("distance", m.distance, distance, 2e-3);
        assert_close("frequency", m.frequency, at, 20.0);
    }

    /// The minima inside one segment, against a dense grid over it.
    #[test]
    fn test_closest_approaches() {
        for (db, phase) in [
            ([6.0, -6.0], [-PI * 0.8, -PI * 1.3]),
            ([0.5, -40.0], [-PI + 0.3, -PI - 0.1]),
            ([-3.0, 3.0], [0.1, -PI + 0.05]),
            ([1.0, 1.0], [2.0, 4.0]),
            ([-1.0, 2.0], [PI, PI]),
        ] {
            let grid = (0..=100_000)
                .map(|i| {
                    let u = f64::from(i) / 1e5;
                    distance_from_minus_one(
                        db[0] + (db[1] - db[0]) * u,
                        phase[0] + (phase[1] - phase[0]) * u,
                    )
                })
                .fold(f64::MAX, f64::min);
            let ends = [0, 1].map(|i| distance_from_minus_one(db[i], phase[i]));
            let found = closest_approaches(db, phase)
                .into_iter()
                .map(|(_, distance)| distance)
                .chain(ends)
                .fold(f64::MAX, f64::min);
            assert_close("minimum", found, grid, 2e-5);
            assert!(found <= grid + 1e-12);
        }
    }

    /// `10^log10(f)` is not always `f`: a peak at an end of the response is still in it.
    #[test]
    fn test_peak_at_an_end() {
        // Rounded down at the lowest frequency, and up at the highest.
        let rounded = |f: &f64, up: bool| {
            let back = 10f64.powf(f.log10());
            if up { back > *f } else { back < *f }
        };
        let candidates = || (1..1000).map(|i| f64::from(i) * 1.37);
        let lowest = candidates().find(|f| rounded(f, false)).unwrap();
        let h = response(vec![lowest, 2e4, 1e5], |s| inv(pole(s, TAU * 1e4)));
        for reference in [Reference::Peak, Reference::Db(0.0), Reference::Lowest] {
            let band = h.band(reference, 3.0).unwrap();
            assert_eq!(band.center, lowest);
            assert!(band.high.is_some());
        }
        assert!(h.gain_at(h.peak().at).is_some());

        let highest = candidates().find(|f| rounded(f, true)).unwrap();
        let h = response(vec![1e-3, 1e-2, highest], |s| s);
        for reference in [Reference::Peak, Reference::Highest] {
            let band = h.band(reference, 3.0).unwrap();
            assert_eq!(band.center, highest);
            assert!(band.low.is_some());
        }
        assert!(h.gain_at(h.peak().at).is_some());
    }
}
