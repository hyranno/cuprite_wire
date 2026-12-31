//! Tolerances of parts and the variation of their values, for corner and Monte Carlo analyses.
//!
//! A part is given a [`Tolerance`] with
//! [`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance) (its value, e.g. the
//! resistance) or [`PartExt::with_param_tolerance`](crate::parts::PartExt::with_param_tolerance) (a
//! named parameter). [`SpiceNetlist::tolerances`](crate::spice::SpiceNetlist::tolerances) lists
//! them, and [`SpiceNetlist::vary`](crate::spice::SpiceNetlist::vary) makes the netlist with the
//! values changed by the [`Adjustment`]s of a [`Variation`]: each sample of a corner or Monte Carlo
//! analysis is a plain netlist, which can be run, and written and run again with `ngspice -b`.
//!
//! To simulate another value than the one of the circuit, which is no question of tolerances,
//! [`SpiceNetlist::with_changed`](crate::spice::SpiceNetlist::with_changed) sets it.
//!
//! Values that move together, such as the resistors of a network, are given to
//! [`SpiceNetlist::with_matching`](crate::spice::SpiceNetlist::with_matching).
//!
//! [`Samples`] makes the samples (the corners, one value at a time, Monte Carlo draws, at several
//! temperatures) and runs them in parallel with [`Samples::run`], giving [`SampleResults`] to
//! find the worst sample and the [`Stats`] of a result. With too many tolerances for all the corners,
//! [`SampleResults::worst_corners`] finds the ones to run from the samples with one value changed,
//! and [`Samples::run_with_worst_corners`] runs both.
//! [`SampleResults::limits`] compares several metrics with their limits, in a [`LimitReport`].
//!
//! See the guide [Verifying a Circuit in Tests](https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md).

use std::fmt;

use crate::spice::spice_number;

mod change;
mod limits;
mod matching;
mod run;
mod samples;
mod worst;

pub use change::ChangeError;
pub use limits::{Draws, LimitCheck, LimitItem, LimitReport};
pub(crate) use matching::{Matching, Variable};
pub use matching::{MatchingError, PartValueRef};
pub use run::{SampleError, SampleResults, Stats};
pub use samples::{MAX_CORNERS, Sample, Samples};
pub use worst::Sensitivity;

/// How far a value may be from its nominal value, in percent of it or as an absolute difference,
/// and how it is distributed in that range.
///
/// ```
/// use cuprite_wire::spice::variation::{Adjustment, Distribution, Tolerance};
///
/// let resistor = Tolerance::percent(1.0); // ±1 %
/// assert_eq!((resistor.low(), resistor.high()), (Adjustment::Factor(0.99), Adjustment::Factor(1.01)));
/// // An electrolytic capacitor, -20 % / +80 %, normally distributed with the range 3 σ wide on each side.
/// let electrolytic = Tolerance::range(-20.0, 80.0).with_distribution(Distribution::gaussian(3.0));
/// assert_eq!(electrolytic.to_string(), "-20 % / +80 % (gaussian, 3 σ)");
/// // The offset voltage of an op-amp, 0 V nominally: ±5 mV.
/// let offset = Tolerance::absolute(-5e-3, 5e-3);
/// assert_eq!(offset.high(), Adjustment::Offset(5e-3));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerance {
    /// In percent, or in the unit of the value if `absolute`.
    low: f64,
    high: f64,
    absolute: bool,
    distribution: Distribution,
}

// The numbers are checked to be finite.
impl Eq for Tolerance {}

impl Tolerance {
    /// A tolerance of ±`percent` %, uniformly distributed.
    ///
    /// # Panics
    /// If `percent` is negative, not finite, or 100 or more.
    #[track_caller]
    pub fn percent(percent: f64) -> Self {
        Self::range(-percent, percent)
    }

    /// A tolerance from `low` % to `high` % (e.g. `-20.0`, `80.0`), uniformly distributed.
    ///
    /// # Panics
    /// If the range does not contain 0, is not finite, or `low` is -100 or less (the value would
    /// be zero or negative).
    #[track_caller]
    pub fn range(low: f64, high: f64) -> Self {
        assert!(
            low.is_finite() && high.is_finite() && low <= 0.0 && high >= 0.0 && low > -100.0,
            "a tolerance must contain 0 % and be above -100 %: {low} % to {high} %"
        );
        Tolerance {
            low,
            high,
            absolute: false,
            distribution: Distribution::Uniform,
        }
    }

    /// A tolerance from `low` to `high` added to the nominal value, in its unit, uniformly
    /// distributed: for a value that is 0 nominally, such as an offset voltage (`-5e-3`, `5e-3`)
    /// or a temperature coefficient (`-100e-6`, `100e-6`), where a percentage has no effect.
    ///
    /// On the value of an `R`, `C` or `L` element, the range must not reach 0 or a value of the
    /// other sign, which is checked when the SPICE netlist is made.
    ///
    /// # Panics
    /// If the range does not contain 0 or is not finite.
    #[track_caller]
    pub fn absolute(low: f64, high: f64) -> Self {
        assert!(
            low.is_finite() && high.is_finite() && low <= 0.0 && high >= 0.0,
            "an absolute tolerance is the difference from the nominal value and must contain 0: \
             {low} to {high}"
        );
        Tolerance {
            low,
            high,
            absolute: true,
            distribution: Distribution::Uniform,
        }
    }

    /// The tolerance with values distributed as `distribution`.
    #[must_use]
    pub fn with_distribution(mut self, distribution: Distribution) -> Self {
        self.distribution = distribution;
        self
    }

    /// The change of the value to the lower end of the range: the factor `1 + low / 100` of a
    /// tolerance in percent, the offset `low` of an absolute one.
    pub fn low(&self) -> Adjustment {
        self.end(self.low)
    }

    /// The change of the value to the upper end of the range: the factor `1 + high / 100` of a
    /// tolerance in percent, the offset `high` of an absolute one.
    pub fn high(&self) -> Adjustment {
        self.end(self.high)
    }

    fn end(&self, end: f64) -> Adjustment {
        if self.absolute {
            Adjustment::Offset(end)
        } else {
            Adjustment::Factor(1.0 + end / 100.0)
        }
    }

    /// Whether both are in percent, or both absolute.
    pub(crate) fn is_same_kind(&self, other: &Tolerance) -> bool {
        self.absolute == other.absolute
    }

    /// The width of the range, in percent or in the unit of the value.
    pub(crate) fn width(&self) -> f64 {
        self.high - self.low
    }

    /// How the values are distributed in the range.
    pub fn distribution(&self) -> Distribution {
        self.distribution
    }
}

impl fmt::Display for Tolerance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = |n: f64| {
            if self.absolute {
                spice_number(n)
            } else {
                format!("{n} %")
            }
        };
        if self.low == -self.high {
            write!(f, "±{}", number(self.high))?;
        } else {
            write!(f, "{} / +{}", number(self.low), number(self.high))?;
        }
        match self.distribution {
            Distribution::Uniform => Ok(()),
            Distribution::Gaussian { sigmas } => write!(f, " (gaussian, {sigmas} σ)"),
        }
    }
}

/// How the values of a [`Tolerance`] are distributed in its range, for Monte Carlo analyses.
/// Corners take the ends of the range whatever the distribution is.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Distribution {
    /// Every value of the range equally likely (the default).
    Uniform,
    /// A normal distribution centred on the middle of the range, with each half of the range
    /// `sigmas` standard deviations wide, cut at the ends of the range. Make it with
    /// [`Distribution::gaussian`], which checks the number.
    #[non_exhaustive]
    Gaussian {
        /// The half-width of the range in standard deviations, e.g. 3.
        sigmas: f64,
    },
}

// The number is checked to be finite.
impl Eq for Distribution {}

impl Distribution {
    /// A normal distribution with each half of the range `sigmas` standard deviations wide.
    ///
    /// # Panics
    /// If `sigmas` is not positive and finite.
    #[track_caller]
    pub fn gaussian(sigmas: f64) -> Self {
        assert!(
            sigmas.is_finite() && sigmas > 0.0,
            "the number of standard deviations must be positive: {sigmas}"
        );
        Distribution::Gaussian { sigmas }
    }
}

/// Which value of a part a tolerance is on, or
/// [`SpiceNetlist::with_changed`](crate::spice::SpiceNetlist::with_changed) sets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Parameter {
    /// The value of the part: the first argument of an `R`, `C` or `L` element, or the DC value
    /// of a `V` or `I` element.
    Value,
    /// A parameter `name=value` in the arguments of the elements (e.g. `tc1`, or a parameter of
    /// a subcircuit). Names are matched case-insensitively, as SPICE does.
    Named(String),
}

impl Parameter {
    /// Whether `self` and `other` name the same value (names case-insensitively).
    pub(crate) fn matches(&self, other: &Parameter) -> bool {
        match (self, other) {
            (Parameter::Value, Parameter::Value) => true,
            (Parameter::Named(a), Parameter::Named(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

impl fmt::Display for Parameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Parameter::Value => write!(f, "value"),
            Parameter::Named(name) => write!(f, "{name}"),
        }
    }
}

/// Sets the tolerance of `parameter` in `tolerances`: replaces the one of the same parameter, or
/// appends it.
pub(crate) fn set_tolerance(
    tolerances: &mut Vec<(Parameter, Tolerance)>,
    parameter: Parameter,
    tolerance: Tolerance,
) {
    match tolerances.iter_mut().find(|(p, _)| p.matches(&parameter)) {
        Some(entry) => *entry = (parameter, tolerance),
        None => tolerances.push((parameter, tolerance)),
    }
}

/// A value with a tolerance in a [`SpiceNetlist`](crate::spice::SpiceNetlist), listed by
/// [`SpiceNetlist::tolerances`](crate::spice::SpiceNetlist::tolerances).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Toleranced {
    /// The instance path of the part
    /// ([`Component::instance_path`](crate::netlist::Component::instance_path)), e.g. `/amp/r1`.
    pub instance: String,
    /// The value the tolerance is on.
    pub parameter: Parameter,
    /// The tolerance.
    pub tolerance: Tolerance,
}

/// How a value differs from its nominal value in a [`Variation`]. A number converts to a factor.
///
/// Its [`Display`](fmt::Display) is `×1.01` for a factor and `+0.005` for an offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adjustment {
    /// The nominal value is multiplied by the number, which is positive.
    Factor(f64),
    /// The number, in the unit of the value, is added to the nominal value.
    Offset(f64),
}

impl Adjustment {
    /// The value `nominal` becomes.
    pub fn apply(self, nominal: f64) -> f64 {
        match self {
            Adjustment::Factor(factor) => nominal * factor,
            Adjustment::Offset(offset) => nominal + offset,
        }
    }

    /// Whether it changes no value: a factor of 1 or an offset of 0.
    pub fn is_nominal(self) -> bool {
        matches!(self, Adjustment::Factor(1.0) | Adjustment::Offset(0.0))
    }

    /// Both adjustments, which are of the same kind: factors are multiplied, offsets added.
    pub(crate) fn and(self, other: Self) -> Self {
        match (self, other) {
            (Adjustment::Factor(a), Adjustment::Factor(b)) => Adjustment::Factor(a * b),
            (Adjustment::Offset(a), Adjustment::Offset(b)) => Adjustment::Offset(a + b),
            _ => unreachable!("a tolerance and its matching are of the same kind"),
        }
    }

    /// The adjustment of the same kind at `fraction` of the way from `self` to `other`.
    fn towards(self, other: Self, fraction: f64) -> Self {
        let between = |low: f64, high: f64| low + (high - low) * fraction;
        match (self, other) {
            (Adjustment::Offset(low), Adjustment::Offset(high)) => {
                Adjustment::Offset(between(low, high))
            }
            (Adjustment::Factor(low), Adjustment::Factor(high)) => {
                Adjustment::Factor(between(low, high))
            }
            _ => unreachable!("both ends of a tolerance are of the same kind"),
        }
    }
}

impl From<f64> for Adjustment {
    fn from(factor: f64) -> Self {
        Adjustment::Factor(factor)
    }
}

impl fmt::Display for Adjustment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Adjustment::Factor(factor) => write!(f, "×{factor}"),
            Adjustment::Offset(offset) => {
                let sign = if offset.is_sign_negative() { "-" } else { "+" };
                let magnitude = offset.abs();
                if magnitude.is_finite() {
                    write!(f, "{sign}{}", spice_number(magnitude))
                } else {
                    write!(f, "{sign}{magnitude}")
                }
            }
        }
    }
}

/// The [`Adjustment`]s of the values with a tolerance in
/// [`SpiceNetlist::vary`](crate::spice::SpiceNetlist::vary), keyed by the instance path of the part
/// and the [`Parameter`]. A value without one keeps its nominal value.
///
/// ```
/// use cuprite_wire::spice::variation::{Adjustment, Parameter, Variation};
///
/// let vos = Parameter::Named("vos".into());
/// let corner = Variation::new()
///     .with("/r1", Parameter::Value, 1.01) // a factor
///     .with("/amp", vos.clone(), Adjustment::Offset(5e-3));
/// assert_eq!(corner.get("/r1", &Parameter::Value), Some(Adjustment::Factor(1.01)));
/// assert_eq!(corner.get("/amp", &vos), Some(Adjustment::Offset(5e-3)));
/// assert_eq!(corner.get("/r3", &Parameter::Value), None);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Variation {
    adjustments: Vec<(String, Parameter, Adjustment)>,
}

impl Variation {
    /// No adjustments: every value nominal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the adjustment of `parameter` of the part at the instance path `instance`, replacing
    /// one set before: a factor (a number) or an [`Adjustment::Offset`]. One outside the
    /// tolerance is allowed.
    ///
    /// # Panics
    /// If a factor is not positive and finite, or an offset not finite.
    #[track_caller]
    #[must_use]
    pub fn with(
        mut self,
        instance: impl Into<String>,
        parameter: Parameter,
        adjustment: impl Into<Adjustment>,
    ) -> Self {
        self.set(instance, parameter, adjustment);
        self
    }

    /// Sets the adjustment of `parameter` of the part at the instance path `instance`, as
    /// [`Variation::with`] does.
    ///
    /// # Panics
    /// If a factor is not positive and finite, or an offset not finite.
    #[track_caller]
    pub fn set(
        &mut self,
        instance: impl Into<String>,
        parameter: Parameter,
        adjustment: impl Into<Adjustment>,
    ) {
        let adjustment = adjustment.into();
        match adjustment {
            Adjustment::Factor(factor) => assert!(
                factor.is_finite() && factor > 0.0,
                "a factor must be positive and finite: {factor}"
            ),
            Adjustment::Offset(offset) => {
                assert!(offset.is_finite(), "an offset must be finite: {offset}");
            }
        }
        let instance = instance.into();
        match self
            .adjustments
            .iter_mut()
            .find(|(i, p, _)| *i == instance && p.matches(&parameter))
        {
            Some(entry) => entry.2 = adjustment,
            None => self.adjustments.push((instance, parameter, adjustment)),
        }
    }

    /// Adds the effect of `adjustment` to that of the one set before, which is of the same kind.
    fn compose(&mut self, instance: &str, parameter: &Parameter, adjustment: Adjustment) {
        let composed = match (self.get(instance, parameter), adjustment) {
            (None, new) => new,
            (Some(before), new) => before.and(new),
        };
        self.set(instance, parameter.clone(), composed);
    }

    /// The adjustment of `parameter` of the part at `instance`, `None` if none is set (the value
    /// is nominal).
    pub fn get(&self, instance: &str, parameter: &Parameter) -> Option<Adjustment> {
        self.adjustments
            .iter()
            .find(|(i, p, _)| i == instance && p.matches(parameter))
            .map(|&(_, _, adjustment)| adjustment)
    }

    /// The adjustments set, in the order they were first set.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Parameter, Adjustment)> {
        self.adjustments
            .iter()
            .map(|(instance, parameter, adjustment)| (instance.as_str(), parameter, *adjustment))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        error::CircuitErrorKind,
        naming::NetLabel,
        parts::{Overridden, PartExt},
        spice::{IndependentSource, Ngspice, SpiceElement, SpicePartInfo, analysis::Op},
        test_parts::{Capacitor, Resistor, spice_netlist},
    };

    /// A divider of `top` and `bottom` from a source of 10 V (`/vin`) to `GND`, with `/MID`.
    fn divider(top: Resistor, bottom: Overridden) -> CircuitBuilder {
        let mut circuit = CircuitBuilder::new();
        let source = IndependentSource::voltage(10.0).with_ac(1.0);
        let v =
            circuit.instantiate_part(Named("vin", source.with_tolerance(Tolerance::percent(5.0))));
        let top =
            circuit.instantiate_part(Named("top", top.with_tolerance(Tolerance::percent(1.0))));
        let bottom = circuit.instantiate_part(Named("bottom", bottom));
        circuit.connect(v[IndependentSource::P], top["1"]);
        circuit.connect(top["2"], bottom["1"]);
        circuit.label(bottom["1"], NetLabel::local("MID"));
        circuit.label(bottom["2"], NetLabel::global("GND"));
        circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
        circuit
    }

    fn element_line<'a>(text: &'a str, name: &str) -> &'a str {
        text.lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} in {text}"))
    }

    #[test]
    fn test_vary() {
        let bottom = Resistor("3k")
            .with_spice_params([("tc1", "0.004")])
            .with_param_tolerance("TC1", Tolerance::percent(50.0))
            .with_tolerance(Tolerance::range(-20.0, 80.0));
        let netlist = spice_netlist(&divider(Resistor("1k"), bottom));
        let listed: Vec<_> = netlist
            .tolerances()
            .map(|t| format!("{} {} {}", t.instance, t.parameter, t.tolerance))
            .collect();
        assert_eq!(
            listed,
            [
                "/bottom TC1 ±50 %",
                "/bottom value -20 % / +80 %",
                "/top value ±1 %",
                "/vin value ±5 %",
            ]
        );

        // No factors: the same netlist.
        assert_eq!(netlist.vary(&Variation::new()), netlist);
        let varied = netlist.vary(
            &Variation::new()
                .with("/top", Parameter::Value, 1.01)
                .with("/bottom", Parameter::Named("tc1".into()), 1.5)
                .with("/bottom", Parameter::Value, 0.8)
                .with("/vin", Parameter::Value, 0.95),
        );
        let text = varied.to_string();
        assert_eq!(element_line(&text, "R1"), "R1 Net-_R1-Pad1_ /MID 1010");
        assert_eq!(element_line(&text, "R2"), "R2 /MID 0 2400 tc1=0.006");
        assert_eq!(element_line(&text, "V1"), "V1 Net-_R1-Pad1_ 0 DC 9.5 AC 1");
        // Only the elements change.
        let original = netlist.to_string();
        assert_eq!(
            text.lines().filter(|line| !original.contains(line)).count(),
            3,
            "{text}"
        );
    }

    #[test]
    fn test_vary_every_element() {
        // Each element of a part gets the factor; a source without `DC` has the value first.
        let part = Resistor("1k").with_spice(SpicePartInfo::elements([
            SpiceElement::new('R', ["1", "2"], "1k").with_suffix("A"),
            SpiceElement::new('V', ["1", "2"], "2.5").with_suffix("B"),
        ]));
        let mut circuit = CircuitBuilder::new();
        let r = circuit.instantiate_part(Named("r", part.with_tolerance(Tolerance::percent(10.0))));
        circuit.label(r["1"], NetLabel::local("A"));
        circuit.label(r["2"], NetLabel::global("GND"));
        let netlist = spice_netlist(&circuit);
        let text = netlist
            .vary(&Variation::new().with("/r", Parameter::Value, 1.1))
            .to_string();
        assert!(text.contains("R1A /A 0 1100\n"), "{text}");
        assert!(text.contains("VR1B /A 0 2.75\n"), "{text}");
    }

    #[test]
    fn test_invalid_tolerances() {
        let mut circuit = CircuitBuilder::new();
        let parts = [
            // Not a device with a value.
            Resistor("1k")
                .with_spice(SpicePartInfo::element(SpiceElement::new(
                    'X',
                    ["1", "2"],
                    "SUB R=1k",
                )))
                .with_tolerance(Tolerance::percent(1.0)),
            // No such parameter.
            Resistor("1k").with_param_tolerance("tc1", Tolerance::percent(1.0)),
            // An expression.
            Resistor("1k")
                .with_spice_params([("tc1", "{2*k}")])
                .with_param_tolerance("tc1", Tolerance::percent(1.0)),
            Resistor("{r}").with_tolerance(Tolerance::percent(1.0)),
            // ngspice uses the parameter, not the first value.
            Resistor("1k")
                .with_spice_params([("R", "2k")])
                .with_tolerance(Tolerance::percent(1.0)),
            // Zero times a factor is zero.
            Resistor("1k")
                .with_spice_params([("tc1", "0")])
                .with_param_tolerance("tc1", Tolerance::percent(1.0)),
            // A resistance of 0 or less.
            Resistor("1k").with_tolerance(Tolerance::absolute(-1e3, 1e3)),
            Resistor("1k")
                .with_spice_params([("r", "2k")])
                .with_param_tolerance("r", Tolerance::absolute(-3e3, 0.0)),
            Resistor("0").with_tolerance(Tolerance::absolute(-1.0, 1.0)),
        ];
        for part in parts {
            let r = circuit.instantiate_part(part);
            circuit.connect(r["1"], r["2"]);
            circuit.label(r["2"], NetLabel::global("GND"));
        }
        let errors = circuit
            .build(&())
            .to_netlist()
            .unwrap()
            .to_spice()
            .unwrap_err();
        let messages: Vec<String> = errors.errors.iter().map(|e| e.kind.to_string()).collect();
        assert_eq!(
            messages,
            [
                "R1: a tolerance on the value needs an R, C, L, V or I element, not X (give the \
                 tolerance of a named parameter)",
                "R2: the element has no parameter \"tc1\" to vary (set it with \
                 `PartExt::with_spice_params`)",
                "R3: the tc1 \"{2*k}\" is not a number, so it cannot be varied",
                "R4: the value \"{r}\" is not a number, so it cannot be varied",
                "R5: the parameter \"R\" gives the value that ngspice uses, so a tolerance on the \
                 first value has no effect (use `with_param_tolerance(\"R\", ...)`)",
                "R6: the tc1 is 0, which stays 0 when multiplied by a factor, so the tolerance has \
                 no effect (give the range of the value with `Tolerance::absolute`)",
                "R7: the value is 1000 and would become 0 with -1000: the value of an R, C or L \
                 element must not reach 0 or change its sign",
                "R8: the r is 2000 and would become -1000 with -3000: the value of an R, C or L \
                 element must not reach 0 or change its sign",
                "R9: the value is 0 and would become -1 with -1: the value of an R, C or L element \
                 must not reach 0 or change its sign",
            ]
        );
        assert!(
            errors
                .errors
                .iter()
                .all(|e| matches!(e.kind, CircuitErrorKind::InvalidTolerance { .. }))
        );
    }

    #[test]
    #[should_panic(
        expected = "the value of /top has no tolerance; the values with one are: [/c value, /r value] \
                    (to simulate another value, use `SpiceNetlist::with_changed`)"
    )]
    fn test_vary_without_tolerance() {
        let mut circuit = CircuitBuilder::new();
        let r = circuit.instantiate_part(Named(
            "r",
            Resistor("1k").with_tolerance(Tolerance::percent(1.0)),
        ));
        let c = circuit.instantiate_part(Named(
            "c",
            Capacitor("1n").with_tolerance(Tolerance::percent(5.0)),
        ));
        circuit.connect(r["2"], c["1"]);
        circuit.label(r["1"], NetLabel::global("GND"));
        circuit.label(c["2"], NetLabel::global("GND"));
        let _ = spice_netlist(&circuit).vary(&Variation::new().with("/top", Parameter::Value, 1.1));
    }

    #[test]
    fn test_vary_simulated() {
        let netlist = spice_netlist(&divider(Resistor("1k"), Resistor("3k").into_overridden()));
        let corner = Variation::new().with("/top", Parameter::Value, 1.01).with(
            "/vin",
            Parameter::Value,
            1.05,
        );
        let deck = netlist.vary(&corner).deck();
        let mid = deck.voltage("/MID").unwrap();
        let op = Op::new().probes([mid.clone()]);
        let sim = Ngspice::default().run(&deck.analysis(&op)).unwrap();
        let v = sim.result(&op).unwrap().get(&mid).unwrap();
        let expected = 10.5 * 3e3 / (1.01e3 + 3e3);
        assert!((v - expected).abs() < 1e-6, "{v} vs {expected}");
    }

    #[test]
    fn test_tolerance() {
        let t = Tolerance::range(-20.0, 80.0);
        assert_eq!(
            (t.low(), t.high()),
            (Adjustment::Factor(0.8), Adjustment::Factor(1.8))
        );
        assert_eq!(t.distribution(), Distribution::Uniform);
        assert_eq!(t.to_string(), "-20 % / +80 %");
        assert_eq!(Tolerance::percent(0.5).to_string(), "±0.5 %");
        assert_eq!(Tolerance::percent(0.0).to_string(), "±0 %");
        let t = Tolerance::absolute(-5e-3, 5e-3);
        assert_eq!(
            (t.low(), t.high()),
            (Adjustment::Offset(-5e-3), Adjustment::Offset(5e-3))
        );
        assert_eq!(t.to_string(), "±0.005");
        assert_eq!(Tolerance::absolute(0.0, 1e-12).to_string(), "0 / +1e-12");
    }

    #[test]
    #[should_panic(expected = "must contain 0: 0.001 to 0.002")]
    fn test_absolute_not_around_nominal() {
        let _ = Tolerance::absolute(1e-3, 2e-3);
    }

    #[test]
    #[should_panic(expected = "a tolerance must contain 0 %")]
    fn test_tolerance_not_around_nominal() {
        let _ = Tolerance::range(5.0, 10.0);
    }

    #[test]
    #[should_panic(expected = "above -100 %")]
    fn test_tolerance_to_zero() {
        let _ = Tolerance::percent(100.0);
    }

    #[test]
    #[should_panic(expected = "must be positive: NaN")]
    fn test_gaussian_nan() {
        let _ = Distribution::gaussian(f64::NAN);
    }

    #[test]
    fn test_variation() {
        let mut v = Variation::new().with("/r1", Parameter::Named("TC1".into()), 2.0);
        v.set("/r1", Parameter::Named("tc1".into()), 3.0);
        v.set("/r1", Parameter::Value, 0.5);
        assert_eq!(
            v.get("/r1", &Parameter::Named("Tc1".into())),
            Some(Adjustment::Factor(3.0))
        );
        assert_eq!(
            v.get("/r1", &Parameter::Value),
            Some(Adjustment::Factor(0.5))
        );
        assert_eq!(v.get("/r2", &Parameter::Value), None);
        assert_eq!(v.iter().count(), 2);
    }

    #[test]
    #[should_panic(expected = "a factor must be positive and finite: 0")]
    fn test_variation_zero() {
        let _ = Variation::new().with("/r1", Parameter::Value, 0.0);
    }

    #[test]
    #[should_panic(expected = "an offset must be finite: inf")]
    fn test_variation_infinite_offset() {
        let _ = Variation::new().with("/r1", Parameter::Value, Adjustment::Offset(f64::INFINITY));
    }

    /// A divider with a temperature coefficient of 0 ± 100 ppm/K on `/bottom`.
    fn divider_with_drift() -> CircuitBuilder {
        let bottom = Resistor("1k")
            .with_spice_params([("tc1", "0")])
            .with_param_tolerance("tc1", Tolerance::absolute(-100e-6, 100e-6));
        divider(Resistor("1k"), bottom)
    }

    #[test]
    fn test_vary_offset_simulated() {
        let netlist = spice_netlist(&divider_with_drift());
        let tc1 = Parameter::Named("tc1".into());
        let corner = Variation::new()
            .with("/bottom", tc1, Adjustment::Offset(100e-6))
            .with("/top", Parameter::Value, Adjustment::Offset(5.0));
        let deck = netlist.vary(&corner).deck().temperature(127.0);
        let mid = deck.voltage("/MID").unwrap();
        let op = Op::new().probe(&mid);
        let sim = Ngspice::default().run(&deck.analysis(&op)).unwrap();
        let v = sim.result(&op).unwrap().get(&mid).unwrap();
        // 100 K above the nominal temperature of 27 °C.
        let expected = 10.0 * 1010.0 / (1005.0 + 1010.0);
        assert!((v - expected).abs() < 1e-6, "{v} vs {expected}");
    }

    #[test]
    #[should_panic(expected = "the tc1 of /bottom is 0, which stays 0 when multiplied by a factor")]
    fn test_vary_factor_on_zero() {
        let tc1 = Parameter::Named("tc1".into());
        let _ =
            spice_netlist(&divider_with_drift()).vary(&Variation::new().with("/bottom", tc1, 1.1));
    }

    #[test]
    #[should_panic(
        expected = "the value of /top is 1000 and would become -1000 with -2000: the value of an R"
    )]
    fn test_vary_to_negative_resistance() {
        let offset = Adjustment::Offset(-2e3);
        let _ = spice_netlist(&divider_with_drift()).vary(&Variation::new().with(
            "/top",
            Parameter::Value,
            offset,
        ));
    }

    /// A value of 0 takes an absolute tolerance: a source, and a capacitance from 0 up.
    #[test]
    fn test_vary_zero_value() {
        let mut circuit = CircuitBuilder::new();
        let source = IndependentSource::voltage(0.0);
        let v = circuit.instantiate_part(Named(
            "v",
            source.with_tolerance(Tolerance::absolute(-5e-3, 5e-3)),
        ));
        let c = circuit.instantiate_part(Named(
            "c",
            Capacitor("0").with_tolerance(Tolerance::absolute(0.0, 10e-12)),
        ));
        circuit.connect(v[IndependentSource::P], c["1"]);
        circuit.label(c["1"], NetLabel::global("A"));
        circuit.label(c["2"], NetLabel::global("GND"));
        circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
        let varied = spice_netlist(&circuit).vary(
            &Variation::new()
                .with("/v", Parameter::Value, Adjustment::Offset(-5e-3))
                .with("/c", Parameter::Value, Adjustment::Offset(10e-12)),
        );
        let text = varied.to_string();
        assert_eq!(element_line(&text, "V1"), "V1 A 0 DC -0.005");
        assert_eq!(element_line(&text, "C1"), "C1 A 0 1e-11");
    }

    /// The tolerance on the parameter that gives the value varies what is simulated.
    #[test]
    fn test_vary_value_parameter() {
        let bottom = Resistor("1k")
            .with_spice_params([("r", "3k")])
            .with_param_tolerance("r", Tolerance::percent(10.0));
        let netlist = spice_netlist(&divider(Resistor("1k"), bottom));
        let corner = Variation::new().with("/bottom", Parameter::Named("r".into()), 1.1);
        let deck = netlist.vary(&corner).deck();
        let mid = deck.voltage("/MID").unwrap();
        let op = Op::new().probe(&mid);
        let sim = Ngspice::default().run(&deck.analysis(&op)).unwrap();
        let v = sim.result(&op).unwrap().get(&mid).unwrap();
        let expected = 10.0 * 3.3e3 / 4.3e3;
        assert!((v - expected).abs() < 1e-6, "{v} vs {expected}");
    }
}
