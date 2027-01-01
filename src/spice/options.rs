//! Simulator settings of a deck: `.options` and the transient operating point (`optran`).
//!
//! ```no_run
//! # use cuprite_wire::spice::{SpiceNetlist, options::{Method, Optran, SimOptions}};
//! # fn f(netlist: SpiceNetlist) {
//! let deck = netlist
//!     .deck()
//!     .temperature(125.0)
//!     .options(SimOptions::new().method(Method::Gear).reltol(1e-4))
//!     .optran(Optran::new(100e-9, 100e-6).ramp(50e-6));
//! # }
//! ```

use std::fmt;

use crate::spice::{part::set_named, spice_number};

/// The integration method of transient analyses (`.options method=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// The trapezoidal rule, the default of ngspice.
    Trap,
    /// The Gear method, more damped: it often passes where `trap` rings or stops with
    /// `Timestep too small`.
    Gear,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Method::Trap => "trap",
            Method::Gear => "gear",
        }
    }
}

/// Simulator options, written as one `.options` line by
/// [`SpiceDeck::options`](crate::spice::SpiceDeck::options).
///
/// Each setter replaces an earlier value of the same option. Options without a setter go through
/// [`SimOptions::other`] and [`SimOptions::flag`]. Not to be confused with
/// [`SpiceOptions`](crate::spice::SpiceOptions), which controls how a netlist is converted to
/// SPICE.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimOptions {
    /// The options in order, with their values (`None` for a flag).
    options: Vec<(String, Option<String>)>,
}

impl SimOptions {
    /// No options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The integration method of transient analyses (`method=`).
    #[must_use]
    pub fn method(self, method: Method) -> Self {
        self.set("method", Some(method.name().to_string()))
    }

    /// The relative tolerance of the convergence (`reltol=`, 0.001 by default).
    ///
    /// # Panics
    /// If `value` is not finite.
    #[must_use]
    #[track_caller]
    pub fn reltol(self, value: f64) -> Self {
        self.number("reltol", value)
    }

    /// The absolute tolerance of currents in amperes (`abstol=`, 1 pA by default).
    ///
    /// The default is for integrated circuits. In a circuit of amperes, the rounding of the voltages
    /// across a milliohm is already more: take about a millionth of the currents, e.g. `1e-6`.
    ///
    /// # Panics
    /// If `value` is not finite.
    #[must_use]
    #[track_caller]
    pub fn abstol(self, value: f64) -> Self {
        self.number("abstol", value)
    }

    /// The absolute tolerance of voltages in volts (`vntol=`, 1 µV by default).
    ///
    /// # Panics
    /// If `value` is not finite.
    #[must_use]
    #[track_caller]
    pub fn vntol(self, value: f64) -> Self {
        self.number("vntol", value)
    }

    /// The factor by which the error of a time step may be above the tolerances (`trtol=`, 7 by
    /// default): a larger value lets transient analyses take longer, less accurate steps.
    ///
    /// In a circuit with XSPICE devices (`A` elements: digital parts, the `VSWITCH` of a PSpice model),
    /// ngspice takes 1 instead of any larger value. A run where this happens has a warning in
    /// [`Simulation::warnings`](crate::spice::Simulation::warnings); the command `set xtrtol=20`
    /// ([`SpiceDeck::control`](crate::spice::SpiceDeck::control), before the analyses) sets the
    /// value there, a whole number.
    ///
    /// # Panics
    /// If `value` is not finite and positive.
    #[must_use]
    #[track_caller]
    pub fn trtol(self, value: f64) -> Self {
        assert!(
            value.is_finite() && value > 0.0,
            "trtol must be finite and positive: {value}"
        );
        self.number("trtol", value)
    }

    /// The minimum conductance across the junctions in siemens (`gmin=`, 1e-12 by default).
    ///
    /// # Panics
    /// If `value` is not finite.
    #[must_use]
    #[track_caller]
    pub fn gmin(self, value: f64) -> Self {
        self.number("gmin", value)
    }

    /// The iteration limit of the DC operating point (`itl1=`, 100 by default).
    #[must_use]
    pub fn itl1(self, iterations: u32) -> Self {
        self.set("itl1", Some(iterations.to_string()))
    }

    /// The iteration limit of a time point of a transient analysis (`itl4=`, 10 by default).
    #[must_use]
    pub fn itl4(self, iterations: u32) -> Self {
        self.set("itl4", Some(iterations.to_string()))
    }

    /// A resistor of `ohms` from every node to the ground (`rshunt=`), which gives floating nodes
    /// a DC path.
    ///
    /// # Panics
    /// If `ohms` is not finite.
    #[must_use]
    #[track_caller]
    pub fn rshunt(self, ohms: f64) -> Self {
        self.number("rshunt", ohms)
    }

    /// Any option with a value, `<key>=<value>`, e.g. `other("gminsteps", "0")`.
    ///
    /// # Panics
    /// If `key` is not a single word or `value` is empty or has spaces (which would split the
    /// line), or if `key` is `ngbehavior` or `ramptime`, which do not do in `.options` what they
    /// seem to.
    #[must_use]
    #[track_caller]
    pub fn other(self, key: &str, value: impl Into<String>) -> Self {
        let value = value.into();
        assert!(
            is_word(&value),
            "the value of the option {key} must be one word: {value:?}"
        );
        self.set(key, Some(value))
    }

    /// Any option without a value, e.g. `flag("klu")` or `flag("noopiter")`.
    ///
    /// # Panics
    /// If `key` is not a single word, or is `ngbehavior` or `ramptime` (see [`SimOptions::other`]).
    #[must_use]
    #[track_caller]
    pub fn flag(self, key: &str) -> Self {
        self.set(key, None)
    }

    /// Whether there are no options.
    pub fn is_empty(&self) -> bool {
        self.options.is_empty()
    }

    #[track_caller]
    fn number(self, key: &str, value: f64) -> Self {
        self.set(key, Some(spice_number(value)))
    }

    #[track_caller]
    fn set(mut self, key: &str, value: Option<String>) -> Self {
        assert!(
            is_word(key) && !key.contains('='),
            "an option name must be one word: {key:?}"
        );
        if let Some((_, instead)) = INEFFECTIVE
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
        {
            panic!("{instead}");
        }
        set_named(&mut self.options, key, value);
        self
    }
}

/// Options that ngspice accepts without doing what they seem to, with what to use instead.
const INEFFECTIVE: [(&str, &str); 2] = [
    (
        "ngbehavior",
        "`.options ngbehavior=` has no effect in ngspice: the compatibility mode is set by the \
         dialect of the models (`ModelSource`, or `dialect:` of the macros)",
    ),
    (
        "ramptime",
        "`.options ramptime=` does not ramp the sources in ngspice: use `SpiceDeck::optran` with \
         `Optran::ramp`, or a waveform that ramps (for the XSPICE code models that read the \
         option, write the line with `SpiceDeck::directive`)",
    ),
];

fn is_word(s: &str) -> bool {
    !s.is_empty() && !s.contains(char::is_whitespace)
}

impl fmt::Display for SimOptions {
    /// The `.options` line, or nothing without options.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return Ok(());
        }
        f.write_str(".options")?;
        for (key, value) in &self.options {
            match value {
                Some(value) => write!(f, " {key}={value}")?,
                None => write!(f, " {key}")?,
            }
        }
        Ok(())
    }
}

/// The operating point by a transient analysis (`optran`), set with
/// [`SpiceDeck::optran`](crate::spice::SpiceDeck::optran): ngspice runs a transient analysis
/// from 0 to the stop time and takes its last point as the operating point, of `op` and of the
/// start of `tran`, `dc` and `ac`. With a [ramp](Optran::ramp), the independent sources rise from
/// 0 like a power-up.
///
/// The operating point is where the transient analysis ends, not a DC solution: choose a stop
/// time after the circuit settles (capacitors charged, oscillators started), or the analyses
/// start from a state still moving.
///
/// By default ngspice tries this only after the Newton iteration, gmin stepping and source
/// stepping fail, with a step of 100 ns, a stop time of 10 µs and no ramp; an `Optran` skips
/// those steps and goes to the transient analysis directly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Optran {
    step: f64,
    stop: f64,
    ramp: f64,
}

impl Optran {
    /// A transient analysis of `step` and `stop` seconds without a ramp. ngspice warns of a step
    /// above a fiftieth of the stop time.
    ///
    /// # Panics
    /// If `step` or `stop` is not finite and positive, or `step` is above `stop`.
    #[track_caller]
    pub fn new(step: f64, stop: f64) -> Self {
        assert!(
            step.is_finite() && step > 0.0 && stop.is_finite() && step <= stop,
            "the step and the stop time of optran must be finite and positive, the step not \
             above the stop time: {step}, {stop}"
        );
        Optran {
            step,
            stop,
            ramp: 0.0,
        }
    }

    /// Raises the independent sources from 0 to their values in `seconds` (a raised cosine), then
    /// holds them until the stop time.
    ///
    /// # Panics
    /// If `seconds` is not finite, is negative, or is above the stop time.
    #[must_use]
    #[track_caller]
    pub fn ramp(mut self, seconds: f64) -> Self {
        assert!(
            (0.0..=self.stop).contains(&seconds),
            "the ramp time of optran must be from 0 to the stop time {}: {seconds}",
            self.stop
        );
        self.ramp = seconds;
        self
    }

    /// The front-end command, `optran 0 0 0 <step> <stop> <ramp>`.
    pub(crate) fn command(&self) -> String {
        format!(
            "optran 0 0 0 {} {} {}",
            spice_number(self.step),
            spice_number(self.stop),
            spice_number(self.ramp)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sim_options() {
        assert_eq!(SimOptions::new().to_string(), "");
        let options = SimOptions::new()
            .method(Method::Gear)
            .reltol(1e-4)
            .itl4(50)
            .flag("klu")
            .trtol(20.0)
            .other("gminsteps", "0")
            .method(Method::Trap);
        assert_eq!(
            options.to_string(),
            ".options method=trap reltol=1e-4 itl4=50 klu trtol=20 gminsteps=0"
        );
    }

    #[test]
    #[should_panic(expected = "must be one word")]
    fn test_option_value_with_space() {
        let _ = SimOptions::new().other("gminsteps", "1 2");
    }

    #[test]
    #[should_panic(expected = "trtol must be finite and positive")]
    fn test_trtol_of_zero() {
        let _ = SimOptions::new().trtol(0.0);
    }

    #[test]
    #[should_panic(expected = "dialect of the models")]
    fn test_ngbehavior_option() {
        let _ = SimOptions::new().other("NgBehavior", "ps");
    }

    #[test]
    #[should_panic(expected = "Optran::ramp")]
    fn test_ramptime_option() {
        let _ = SimOptions::new().other("ramptime", "1m");
    }

    #[test]
    fn test_optran() {
        assert_eq!(
            Optran::new(100e-9, 10e-6).ramp(5e-6).command(),
            "optran 0 0 0 1e-7 1e-5 5e-6"
        );
        assert_eq!(
            Optran::new(1e-6, 1e-3).command(),
            "optran 0 0 0 1e-6 0.001 0"
        );
    }

    #[test]
    #[should_panic(expected = "ramp time")]
    fn test_optran_ramp_after_stop() {
        let _ = Optran::new(1e-6, 1e-3).ramp(2e-3);
    }
}
