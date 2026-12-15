//! Simulation-only parts for test benches: independent sources, an ammeter and a transmission
//! line.
//!
//! They have no KiCad information, so a circuit containing them cannot be exported to KiCad.
//! Put them in a test bench circuit that instantiates the circuit under test as a subcircuit.

use crate::{
    parts::Part,
    spice::{SpiceElement, SpicePartInfo, spice_number},
};
use std::fmt::Write;

/// Whether an [`IndependentSource`] is a voltage or a current source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// A voltage source (SPICE `V`); its values are in volts.
    Voltage,
    /// A current source (SPICE `I`); its values are in amperes.
    Current,
}

/// A time-dependent waveform for transient analysis.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Waveform {
    /// `SIN(offset amplitude frequency delay damping phase)`; phase in degrees.
    Sin {
        /// The value the wave oscillates around.
        offset: f64,
        /// The peak deviation from `offset`.
        amplitude: f64,
        /// The frequency in hertz.
        frequency: f64,
        /// The time in seconds at which the wave starts.
        delay: f64,
        /// The damping factor in 1/s: the amplitude decays as `exp(-damping * (t - delay))`.
        damping: f64,
        /// The phase in degrees.
        phase: f64,
    },
    /// `PULSE(initial pulsed delay rise fall width period)`.
    Pulse {
        /// The value before `delay`.
        initial: f64,
        /// The value at the top of the pulse.
        pulsed: f64,
        /// The time in seconds of the first edge.
        delay: f64,
        /// The rise time in seconds (from `initial` to `pulsed`).
        rise: f64,
        /// The fall time in seconds (from `pulsed` back to `initial`).
        fall: f64,
        /// The time in seconds the value stays at `pulsed`.
        width: f64,
        /// The repetition period in seconds.
        period: f64,
    },
    /// Piecewise linear: `(time, value)` pairs in strictly increasing time (at least one).
    ///
    /// A point in the middle of a flat stretch (with the same value as both neighbors) does not
    /// change the waveform and is left out of the netlist: ngspice makes every point a breakpoint,
    /// where it shortens its time step. To limit the time step, use
    /// [`Tran::with_max_step`](crate::spice::analysis::Tran::with_max_step) rather than points.
    Pwl(Vec<(f64, f64)>),
}

impl Waveform {
    /// A sine wave without delay, damping or phase.
    pub fn sin(offset: f64, amplitude: f64, frequency: f64) -> Self {
        Waveform::Sin {
            offset,
            amplitude,
            frequency,
            delay: 0.0,
            damping: 0.0,
            phase: 0.0,
        }
    }

    /// The keyword of the waveform in SPICE.
    fn keyword(&self) -> &'static str {
        match self {
            Waveform::Sin { .. } => "SIN",
            Waveform::Pulse { .. } => "PULSE",
            Waveform::Pwl(_) => "PWL",
        }
    }

    /// The numbers of the waveform, in the order SPICE takes them.
    fn numbers(&self) -> Vec<f64> {
        match self {
            Waveform::Sin {
                offset,
                amplitude,
                frequency,
                delay,
                damping,
                phase,
            } => vec![*offset, *amplitude, *frequency, *delay, *damping, *phase],
            Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall,
                width,
                period,
            } => vec![*initial, *pulsed, *delay, *rise, *fall, *width, *period],
            Waveform::Pwl(points) => without_flat_points(points)
                .flat_map(|(t, v)| [t, v])
                .collect(),
        }
    }

    /// A piecewise linear waveform through `points` (e.g. the result of a simulation), with
    /// fewer points: it stays within `tolerance` of the line through the given points.
    ///
    /// Points at the same time are merged into the last of them, as ngspice writes a time twice
    /// at a breakpoint. Then points are dropped as long as the value of the waveform at each
    /// given point differs from it by at most `tolerance` (Ramer–Douglas–Peucker with the vertical
    /// distance); the first and the last points are kept. A `tolerance` of 0 drops only points on
    /// a straight line.
    ///
    /// # Panics
    /// If there is no point, a time decreases, a number is not finite, or `tolerance` is negative
    /// or not finite.
    #[track_caller]
    pub fn pwl_simplified(points: impl IntoIterator<Item = (f64, f64)>, tolerance: f64) -> Self {
        assert!(
            tolerance.is_finite() && tolerance >= 0.0,
            "the tolerance of a PWL waveform must be finite and not negative: {tolerance}"
        );
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (t, v) in points {
            assert!(
                t.is_finite() && v.is_finite(),
                "the points of a PWL waveform must be finite: ({t}, {v})"
            );
            match merged.last_mut() {
                Some(last) if last.0 == t => *last = (t, v),
                Some(last) => {
                    assert!(
                        last.0 < t,
                        "the times of a PWL waveform must not decrease: {} then {t}",
                        last.0
                    );
                    merged.push((t, v));
                }
                None => merged.push((t, v)),
            }
        }
        assert!(!merged.is_empty(), "a PWL waveform needs a point");
        Waveform::Pwl(simplify(&merged, tolerance))
    }

    /// Checks that the waveform can be written as a valid SPICE source.
    ///
    /// # Panics
    /// If a number is not finite, or the points of `Pwl` are none or not in increasing time.
    #[track_caller]
    fn validate(&self) {
        if let Waveform::Pwl(points) = self {
            assert!(!points.is_empty(), "a PWL waveform needs a point");
            assert!(
                points.windows(2).all(|pair| pair[0].0 < pair[1].0),
                "the times of a PWL waveform must increase: {points:?}"
            );
        }
        assert!(
            self.numbers().iter().all(|v| v.is_finite()),
            "the numbers of a waveform must be finite: {self:?}"
        );
    }

    pub(crate) fn to_spice(&self) -> String {
        let numbers: Vec<String> = self.numbers().into_iter().map(spice_number).collect();
        format!("{}( {} )", self.keyword(), numbers.join(" "))
    }
}

/// The points of a PWL waveform without those in the middle of a flat stretch.
fn without_flat_points(points: &[(f64, f64)]) -> impl Iterator<Item = (f64, f64)> + '_ {
    points.iter().enumerate().filter_map(move |(i, &point)| {
        let flat = i > 0
            && points
                .get(i + 1)
                .is_some_and(|next| points[i - 1].1 == point.1 && next.1 == point.1);
        (!flat).then_some(point)
    })
}

/// Ramer–Douglas–Peucker on `points` (in increasing time) with the vertical distance.
fn simplify(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    let last = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[last] = true;
    let mut stack = vec![(0, last)];
    while let Some((first, end)) = stack.pop() {
        let (t0, v0) = points[first];
        let (t1, v1) = points[end];
        let farthest = (first + 1..end)
            .map(|i| {
                let (t, v) = points[i];
                (i, (v - (v0 + (v1 - v0) * (t - t0) / (t1 - t0))).abs())
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, error)) = farthest
            && error > tolerance
        {
            keep[i] = true;
            stack.push((first, i));
            stack.push((i, end));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(&point, keep)| keep.then_some(point))
        .collect()
}

/// An independent voltage or current source with pins `p` and `n`.
///
/// A voltage source drives `p` to `dc` volts above `n`. A current source drives `dc` amperes
/// from `p` through the source to `n` (so into the circuit at `n`), as in SPICE.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IndependentSource {
    /// Whether the source drives a voltage or a current.
    pub kind: SourceKind,
    /// The DC value (volts or amperes, by `kind`), used by the operating point and DC analyses
    /// and by a transient analysis without `waveform`.
    pub dc: f64,
    /// Magnitude for AC (small-signal) analysis.
    pub ac: Option<f64>,
    /// The waveform for transient analysis, in the unit of `kind`.
    pub waveform: Option<Waveform>,
}

impl IndependentSource {
    /// The positive pin.
    pub const P: &'static str = "p";
    /// The negative pin.
    pub const N: &'static str = "n";

    /// # Panics
    /// If `dc` is not finite.
    #[track_caller]
    pub fn voltage(dc: f64) -> Self {
        let source = IndependentSource {
            kind: SourceKind::Voltage,
            dc,
            ac: None,
            waveform: None,
        };
        source.validate();
        source
    }

    /// # Panics
    /// If `dc` is not finite.
    #[track_caller]
    pub fn current(dc: f64) -> Self {
        IndependentSource {
            kind: SourceKind::Current,
            ..IndependentSource::voltage(dc)
        }
    }

    /// # Panics
    /// If `magnitude` is not finite.
    #[track_caller]
    pub fn with_ac(mut self, magnitude: f64) -> Self {
        self.ac = Some(magnitude);
        self.validate();
        self
    }

    /// # Panics
    /// As [`Waveform`]'s numbers are not finite, or the points of `Pwl` are none or not in
    /// increasing time.
    #[track_caller]
    pub fn with_waveform(mut self, waveform: Waveform) -> Self {
        self.waveform = Some(waveform);
        self.validate();
        self
    }

    /// Checks the values, also when the netlist is written (the fields are public).
    #[track_caller]
    fn validate(&self) {
        assert!(
            self.dc.is_finite() && self.ac.is_none_or(f64::is_finite),
            "the values of a source must be finite: DC {}, AC {:?}",
            self.dc,
            self.ac
        );
        if let Some(waveform) = &self.waveform {
            waveform.validate();
        }
    }

    fn device(&self) -> char {
        match self.kind {
            SourceKind::Voltage => 'V',
            SourceKind::Current => 'I',
        }
    }

    fn args(&self) -> String {
        self.validate();
        let mut args = format!("DC {}", spice_number(self.dc));
        if let Some(ac) = self.ac {
            let _ = write!(args, " AC {}", spice_number(ac));
        }
        if let Some(waveform) = &self.waveform {
            args.push(' ');
            args.push_str(&waveform.to_spice());
        }
        args
    }
}

impl Part for IndependentSource {
    fn ref_prefix(&self) -> String {
        self.device().to_string()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::P.into(), Self::N.into()]
    }
    fn value(&self) -> String {
        self.args()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(SpiceElement::new(
            self.device(),
            [Self::P, Self::N],
            self.args(),
        )))
    }
}

/// A 0 V source for measuring a current, with pins `p` and `n`. The current flowing into `p`
/// and out of `n` is the vector `i(VM<n>)` (references are `VM1`, `VM2`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ammeter;

impl Ammeter {
    /// The pin the measured current flows into.
    pub const P: &'static str = "p";
    /// The pin the measured current flows out of.
    pub const N: &'static str = "n";
}

impl Part for Ammeter {
    fn ref_prefix(&self) -> String {
        "VM".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::P.into(), Self::N.into()]
    }
    fn value(&self) -> String {
        "DC 0".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(SpiceElement::new(
            'V',
            [Self::P, Self::N],
            "DC 0",
        )))
    }
}

/// A lossless transmission line (SPICE `T`) with ports `p1`-`n1` and `p2`-`n2`, of characteristic
/// impedance `z0` ohms and delay `td` seconds, as KiCad's `Simulation_SPICE:TLINE`.
///
/// Connect `n1` and `n2` to the reference (ground) of the line. A wave entering a port arrives at
/// the other `td` later and is reflected there unless the port is terminated with `z0`. A trace on
/// an FR-4 board delays a signal by roughly 6 to 7 ps per millimetre.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TransmissionLine {
    /// The characteristic impedance in ohms.
    pub z0: f64,
    /// The delay from one port to the other in seconds.
    pub td: f64,
}

impl TransmissionLine {
    /// The positive pin of port 1.
    pub const P1: &'static str = "p1";
    /// The reference pin of port 1.
    pub const N1: &'static str = "n1";
    /// The positive pin of port 2.
    pub const P2: &'static str = "p2";
    /// The reference pin of port 2.
    pub const N2: &'static str = "n2";

    /// # Panics
    /// If `z0` or `td` is not a positive finite number.
    #[track_caller]
    pub fn new(z0: f64, td: f64) -> Self {
        let line = TransmissionLine { z0, td };
        line.validate();
        line
    }

    /// Checks the values, also when the netlist is written (the fields are public).
    #[track_caller]
    fn validate(&self) {
        assert!(
            [self.z0, self.td].iter().all(|v| v.is_finite() && *v > 0.0),
            "the impedance and the delay of a transmission line must be positive: Z0 {}, TD {}",
            self.z0,
            self.td
        );
    }

    fn args(&self) -> String {
        self.validate();
        format!("Z0={} TD={}", spice_number(self.z0), spice_number(self.td))
    }
}

impl Part for TransmissionLine {
    fn ref_prefix(&self) -> String {
        "T".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        [Self::P1, Self::N1, Self::P2, Self::N2]
            .map(String::from)
            .into()
    }
    fn value(&self) -> String {
        self.args()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(SpiceElement::new(
            'T',
            [Self::P1, Self::N1, Self::P2, Self::N2],
            self.args(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "the values of a source must be finite")]
    fn test_source_infinite() {
        IndependentSource::voltage(0.0).with_ac(f64::INFINITY);
    }

    #[test]
    #[should_panic(expected = "the times of a PWL waveform must increase")]
    fn test_pwl_not_increasing() {
        IndependentSource::voltage(0.0)
            .with_waveform(Waveform::Pwl(vec![(1e-6, 0.0), (1e-6, 1.0)]));
    }

    #[test]
    #[should_panic(expected = "the numbers of a waveform must be finite")]
    fn test_waveform_nan() {
        IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 1.0, f64::NAN));
    }

    /// The fields are public: they are checked again when the netlist is written.
    #[test]
    #[should_panic(expected = "the values of a source must be finite")]
    fn test_source_field_changed() {
        let mut source = IndependentSource::voltage(0.0);
        source.dc = f64::NAN;
        source.spice();
    }

    #[test]
    fn test_source_args() {
        let source = IndependentSource::voltage(0.0)
            .with_ac(1.0)
            .with_waveform(Waveform::sin(0.0, 1.0, 1e3));
        assert_eq!(source.value(), "DC 0 AC 1 SIN( 0 1 1000 0 0 0 )");
        let pulse = Waveform::Pulse {
            initial: 0.0,
            pulsed: 3.3,
            delay: 1e-6,
            rise: 1e-9,
            fall: 1e-9,
            width: 5e-6,
            period: 10e-6,
        };
        assert_eq!(
            IndependentSource::current(0.0).with_waveform(pulse).value(),
            "DC 0 PULSE( 0 3.3 1e-6 1e-9 1e-9 5e-6 1e-5 )"
        );
        let pwl = Waveform::Pwl(vec![(0.0, 0.0), (1e-3, 1.0)]);
        assert_eq!(
            IndependentSource::voltage(0.0).with_waveform(pwl).value(),
            "DC 0 PWL( 0 0 0.001 1 )"
        );
        assert_eq!(IndependentSource::current(1e-3).ref_prefix(), "I");
    }

    #[test]
    fn test_pwl_flat_points_left_out() {
        let pwl = Waveform::Pwl(vec![
            (0.0, 0.0),
            (1.0, 0.0),
            (2.0, 0.0),
            (3.0, 1.0),
            (4.0, 1.0),
            (5.0, 1.0),
            (6.0, 1.0),
        ]);
        assert_eq!(pwl.to_spice(), "PWL( 0 0 2 0 3 1 6 1 )");
        assert_eq!(Waveform::Pwl(vec![(0.0, 1.0)]).to_spice(), "PWL( 0 1 )");
    }

    #[test]
    fn test_pwl_simplified() {
        // A duplicated time (as ngspice writes at a breakpoint) keeps the last value.
        let points = [
            (0.0, 0.0),
            (1.0, 1.0),
            (1.0, 1.05),
            (2.0, 2.0),
            (3.0, 2.1),
            (4.0, 2.0),
        ];
        assert_eq!(
            Waveform::pwl_simplified(points, 0.2),
            Waveform::Pwl(vec![(0.0, 0.0), (2.0, 2.0), (4.0, 2.0)])
        );
        assert_eq!(
            Waveform::pwl_simplified(points, 0.0),
            Waveform::Pwl(vec![
                (0.0, 0.0),
                (1.0, 1.05),
                (2.0, 2.0),
                (3.0, 2.1),
                (4.0, 2.0)
            ])
        );
        // Points on a straight line are dropped even with no tolerance.
        let line = (0..=10).map(|i| (f64::from(i), 3.0 * f64::from(i)));
        assert_eq!(
            Waveform::pwl_simplified(line, 0.0),
            Waveform::Pwl(vec![(0.0, 0.0), (10.0, 30.0)])
        );
        assert_eq!(
            Waveform::pwl_simplified([(1.0, 2.0), (1.0, 3.0)], 0.0),
            Waveform::Pwl(vec![(1.0, 3.0)])
        );
    }

    /// Every given point is within the tolerance of the simplified waveform.
    #[test]
    fn test_pwl_simplified_error() {
        let points: Vec<(f64, f64)> = (0..2000)
            .map(|i| {
                let t = f64::from(i) * 1e-6;
                (t, (t * 3e3).sin() + 0.3 * (t * 2.1e4).sin())
            })
            .collect();
        let tolerance = 1e-3;
        let Waveform::Pwl(simplified) = Waveform::pwl_simplified(points.clone(), tolerance) else {
            unreachable!()
        };
        assert!(simplified.len() < points.len() / 4, "{}", simplified.len());
        assert_eq!(simplified.first(), points.first());
        assert_eq!(simplified.last(), points.last());
        for &(t, v) in &points {
            let j = simplified.partition_point(|&(ts, _)| ts < t);
            let value = if simplified[j].0 == t {
                simplified[j].1
            } else {
                let ((t0, v0), (t1, v1)) = (simplified[j - 1], simplified[j]);
                v0 + (v1 - v0) * (t - t0) / (t1 - t0)
            };
            assert!((value - v).abs() <= tolerance, "{t}: {value} vs {v}");
        }
    }

    #[test]
    #[should_panic(expected = "the times of a PWL waveform must not decrease")]
    fn test_pwl_simplified_decreasing() {
        Waveform::pwl_simplified([(1.0, 0.0), (0.0, 0.0)], 0.0);
    }

    #[test]
    #[should_panic(expected = "a PWL waveform needs a point")]
    fn test_pwl_simplified_empty() {
        Waveform::pwl_simplified([], 0.0);
    }

    #[test]
    fn test_transmission_line() {
        let line = TransmissionLine::new(50.0, 1e-9);
        assert_eq!(line.value(), "Z0=50 TD=1e-9");
        assert_eq!(line.pin_ids(), ["p1", "n1", "p2", "n2"]);
    }

    #[test]
    #[should_panic(
        expected = "the impedance and the delay of a transmission line must be positive"
    )]
    fn test_transmission_line_zero_delay() {
        TransmissionLine::new(50.0, 0.0);
    }
}
