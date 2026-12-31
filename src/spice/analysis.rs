//! Typed analyses and probes: write `op`, `tran`, `dc`, `ac` and `noise` with the vectors to
//! record, and read their results without writing file or column names.
//!
//! ```no_run
//! # use cuprite_wire::spice::{SpiceNetlist, analysis::{Ac, Tran}};
//! # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
//! let deck = netlist.deck();
//! let out = deck.voltage("/OUT")?;
//! let tran = Tran::new(10e-6, 2e-3).probe(&out);
//! let ac = Ac::decade(20, 1.0, 100e3).probe(&out);
//! let sim = deck.analysis(&tran).analysis(&ac).run()?;
//! let v: &[f64] = sim.result(&tran)?.get(&out)?;
//! let gain = sim.result(&ac)?.get(&out)?[0].db();
//! # Ok(()) }
//! ```

use std::{
    fmt::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
};

mod complex;
mod net;
mod noise;
mod part;
mod probe;
mod result;

pub use complex::Complex;
pub(crate) use complex::continuous_phase;
pub use net::{AnyNet, NetRef};
pub use noise::{
    Noise, NoiseByPart, NoiseByPartResult, NoiseContribution, NoiseDensityContribution, NoiseResult,
};
pub(crate) use part::sealed::{Given, Sealed as GivenPart};
pub use part::{PartRef, SourceRef, VoltageSourceRef};
pub use probe::{Probe, ProbeError, Source};
pub(crate) use result::SweepScale;
pub use result::{AcResult, OpResult, SweepResult};

#[cfg(doc)]
use crate::spice::SpiceDeck;
use crate::spice::{Simulation, Table, spice_number};

/// A new identity of an analysis, which [`SpiceDeck::analysis`] records with its output file.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

mod sealed {
    use std::fmt::Write;

    use crate::spice::{Simulation, Table, analysis::Probe};

    pub trait Sealed {
        /// Changes whenever the analysis changes, so that a result is read only for the analysis
        /// a deck ran.
        fn id(&self) -> u64;
        /// The ngspice command.
        fn command(&self) -> String;
        /// The commands before [`Self::command`]: `save all` with the probes ngspice records only
        /// if they are saved (device parameters), or none.
        fn setup_commands(&self) -> Vec<String> {
            let saved: Vec<&str> = self
                .probes()
                .iter()
                .filter(|probe| probe.saved)
                .map(|probe| probe.expression.as_str())
                .collect();
            if saved.is_empty() {
                Vec::new()
            } else {
                vec![format!("save all {}", saved.join(" "))]
            }
        }
        fn probes(&self) -> &[Probe];
        /// Whether the vectors are complex (written as their real and imaginary parts).
        fn complex(&self) -> bool {
            false
        }
        /// The commands after [`Self::command`] that write the output into `file`: a `wrdata`
        /// command recording the probes, or none without probes.
        fn output_commands(&self, file: &str) -> Vec<String> {
            let probes = self.probes();
            if probes.is_empty() {
                return Vec::new();
            }
            let mut command = format!("wrdata {file}");
            for probe in probes {
                if self.complex() {
                    let _ = write!(command, " real({probe}) imag({probe})");
                } else {
                    let _ = write!(command, " {probe}");
                }
            }
            vec![command]
        }
        /// The number of columns of the output: the scale and the probes.
        fn column_count(&self) -> usize {
            1 + self.probes().len() * if self.complex() { 2 } else { 1 }
        }
        /// The result from what `wrdata` wrote in the run `sim`: the scale and one column per
        /// probe (two for complex vectors), or why it cannot be read.
        fn read(
            &self,
            table: Table,
            sim: &Simulation,
        ) -> Result<<Self as super::Analysis>::Output, String>
        where
            Self: super::Analysis + Sized;
    }
}

/// An analysis to add to a deck with [`SpiceDeck::analysis`] and read with
/// [`Simulation::result`](crate::spice::Simulation::result).
pub trait Analysis: sealed::Sealed {
    /// The result of the analysis.
    type Output;
}

/// Probes shared by the analyses, with a new identity for each change.
#[derive(Debug, Clone)]
struct Probes {
    id: u64,
    probes: Vec<Probe>,
}

impl Probes {
    fn new() -> Self {
        Probes {
            id: next_id(),
            probes: Vec::new(),
        }
    }

    fn add(mut self, probes: impl IntoIterator<Item = Probe>) -> Self {
        self.probes.extend(probes);
        self.renew()
    }

    /// The same probes with a new identity, for a change of the analysis.
    fn renew(mut self) -> Self {
        self.id = next_id();
        self
    }
}

macro_rules! analysis_probes {
    ($analysis:ty) => {
        impl $analysis {
            /// Records `probe` in the analysis.
            pub fn probe(self, probe: &Probe) -> Self {
                self.probes([probe.clone()])
            }

            /// Records `probes` in the analysis.
            pub fn probes(mut self, probes: impl IntoIterator<Item = Probe>) -> Self {
                self.probes = self.probes.add(probes);
                self
            }
        }
    };
}

/// The operating point, `op`.
#[derive(Debug, Clone)]
pub struct Op {
    probes: Probes,
}

impl Op {
    /// The operating point without probes.
    pub fn new() -> Self {
        Op {
            probes: Probes::new(),
        }
    }
}

impl Default for Op {
    fn default() -> Self {
        Op::new()
    }
}

analysis_probes!(Op);

impl sealed::Sealed for Op {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        "op".into()
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, table: Table, _: &Simulation) -> Result<OpResult, String> {
        let columns = table.into_columns(self.column_count())?;
        // `wrdata` writes the first vector of the plot as the scale of `op`.
        Ok(OpResult {
            probes: self.probes.probes.clone(),
            values: columns.into_iter().skip(1).map(|c| c[0]).collect(),
        })
    }
}

impl Analysis for Op {
    type Output = OpResult;
}

/// Whether `value` is finite and above 0.
pub(super) fn is_positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// A transient analysis, `tran <step> <stop> [<start> [<max step>]] [uic]`.
#[derive(Debug, Clone)]
pub struct Tran {
    step: f64,
    stop: f64,
    start: Option<f64>,
    max_step: Option<f64>,
    uic: bool,
    probes: Probes,
}

impl Tran {
    /// From 0 to `stop` seconds, printing every `step` seconds (ngspice also limits its time step
    /// to `step` or to `(stop - start) / 50`, whichever is smaller).
    ///
    /// # Panics
    /// If `step` or `stop` is not finite and positive.
    #[track_caller]
    pub fn new(step: f64, stop: f64) -> Self {
        assert!(
            is_positive(step) && is_positive(stop),
            "the step and the stop time of a transient analysis must be finite and positive: \
             {step}, {stop}"
        );
        Tran {
            step,
            stop,
            start: None,
            max_step: None,
            uic: false,
            probes: Probes::new(),
        }
    }

    /// Records the points from `start` seconds on; the simulation still starts at 0.
    ///
    /// # Panics
    /// If `start` is not finite, is negative, or is not before the stop time (ngspice rejects
    /// it).
    #[track_caller]
    pub fn with_start(mut self, start: f64) -> Self {
        assert!(
            (0.0..self.stop).contains(&start),
            "the start time of a transient analysis must be from 0 to before the stop time {}: \
             {start}",
            self.stop
        );
        self.start = Some(start);
        self.probes = self.probes.renew();
        self
    }

    /// Limits the internal time step of ngspice to `max_step` seconds, instead of the smaller of
    /// `step` and `(stop - start) / 50`.
    ///
    /// # Panics
    /// If `max_step` is not finite and positive.
    #[track_caller]
    pub fn with_max_step(mut self, max_step: f64) -> Self {
        assert!(
            is_positive(max_step),
            "the maximum step of a transient analysis must be finite and positive: {max_step}"
        );
        self.max_step = Some(max_step);
        self.probes = self.probes.renew();
        self
    }

    /// Skips the operating point before the analysis (`uic`): it starts from the initial
    /// conditions of the elements (`IC=`) and of `.ic` directives, and from 0 elsewhere.
    ///
    /// Initial values that do not fit together, such as an inductor without a current in series with
    /// a current source, make voltages or currents jump at the first points, far above those of the
    /// circuit.
    pub fn with_uic(mut self) -> Self {
        self.uic = true;
        self.probes = self.probes.renew();
        self
    }
}

analysis_probes!(Tran);

impl sealed::Sealed for Tran {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        let mut command = format!(
            "tran {} {}",
            spice_number(self.step),
            spice_number(self.stop)
        );
        // The maximum step is the fourth argument, after the start.
        if self.start.is_some() || self.max_step.is_some() {
            let _ = write!(command, " {}", spice_number(self.start.unwrap_or(0.0)));
        }
        if let Some(max_step) = self.max_step {
            let _ = write!(command, " {}", spice_number(max_step));
        }
        if self.uic {
            command.push_str(" uic");
        }
        command
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, table: Table, _: &Simulation) -> Result<SweepResult, String> {
        let columns = table.into_columns(self.column_count())?;
        let from_zero = self.start.unwrap_or(0.0) == 0.0;
        let probes = self.probes.probes.clone();
        Ok(SweepResult::new(SweepScale::Time, probes, columns)
            .starting_with_uic(self.uic && from_zero))
    }
}

impl Analysis for Tran {
    type Output = SweepResult;
}

/// A DC sweep of the value of an independent source, `dc <source> <start> <stop> <step>`.
#[derive(Debug, Clone)]
pub struct Dc {
    source: String,
    start: f64,
    stop: f64,
    step: f64,
    probes: Probes,
}

impl Dc {
    /// Sweeps the value of `source` from `start` to `stop` by `step`.
    ///
    /// # Panics
    /// If a value is not finite, `step` is 0, `step` goes away from `stop` (ngspice would write no
    /// points), or `step` is larger than the range (ngspice would write `start` only). With `stop`
    /// equal to `start`, any step gives the one point.
    #[track_caller]
    pub fn new(source: &Source, start: f64, stop: f64, step: f64) -> Self {
        assert!(
            [start, stop, step].iter().all(|value| value.is_finite())
                && step != 0.0
                && (stop - start) * step >= 0.0,
            "a DC sweep must go from {start} to {stop} by a finite step toward the stop: {step}"
        );
        // ngspice takes a point this far beyond the stop as the stop.
        let tolerance = 1e3 * f64::EPSILON;
        assert!(
            start == stop || step.abs() <= (stop - start).abs() + tolerance,
            "the step {step} of a DC sweep is larger than its range from {start} to {stop}, so \
             that it would have only the point {start}"
        );
        Dc {
            source: source.element.clone(),
            start,
            stop,
            step,
            probes: Probes::new(),
        }
    }
}

analysis_probes!(Dc);

impl sealed::Sealed for Dc {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        format!(
            "dc {} {} {} {}",
            self.source,
            spice_number(self.start),
            spice_number(self.stop),
            spice_number(self.step)
        )
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, table: Table, _: &Simulation) -> Result<SweepResult, String> {
        let columns = table.into_columns(self.column_count())?;
        let probes = self.probes.probes.clone();
        Ok(SweepResult::new(SweepScale::SourceValue, probes, columns))
    }
}

impl Analysis for Dc {
    type Output = SweepResult;
}

/// The frequencies of an AC or a noise analysis, `<dec|oct|lin> <points> <start> <stop>`.
#[derive(Debug, Clone)]
struct FrequencySweep {
    variation: &'static str,
    points: u32,
    start: f64,
    stop: f64,
}

impl FrequencySweep {
    #[track_caller]
    fn new(analysis: &str, variation: &'static str, points: u32, start: f64, stop: f64) -> Self {
        // ngspice rejects a start of 0 for `dec` and `oct`, and takes default values for a stop
        // before the start.
        let lowest_start = if variation == "lin" {
            0.0
        } else {
            f64::MIN_POSITIVE
        };
        assert!(
            points > 0 && start >= lowest_start && stop.is_finite() && start <= stop,
            "{analysis} ({variation}) needs points and frequencies from {} up to a finite \
             stop: {points} points from {start} to {stop}",
            if variation == "lin" { "0" } else { "above 0" }
        );
        FrequencySweep {
            variation,
            points,
            start,
            stop,
        }
    }

    fn is_two_points(&self) -> bool {
        self.variation == "lin" && self.points == 2
    }
}

impl fmt::Display for FrequencySweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {}",
            self.variation,
            self.points,
            spice_number(self.start),
            spice_number(self.stop)
        )
    }
}

/// A small-signal AC analysis, `ac <dec|oct|lin> <points> <start> <stop>`.
#[derive(Debug, Clone)]
pub struct Ac {
    sweep: FrequencySweep,
    probes: Probes,
}

impl Ac {
    #[track_caller]
    fn new(variation: &'static str, points: u32, start: f64, stop: f64) -> Self {
        Ac {
            sweep: FrequencySweep::new("an AC analysis", variation, points, start, stop),
            probes: Probes::new(),
        }
    }

    /// `points` frequencies per decade from `start` to `stop` hertz.
    ///
    /// # Panics
    /// If `points` is 0, `start` is not positive, or `stop` is not finite or is below `start`.
    #[track_caller]
    pub fn decade(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("dec", points, start, stop)
    }

    /// `points` frequencies per octave from `start` to `stop` hertz.
    ///
    /// # Panics
    /// As [`Ac::decade`].
    #[track_caller]
    pub fn octave(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("oct", points, start, stop)
    }

    /// `points` frequencies in all, evenly spaced from `start` to `stop` hertz (only one if they
    /// are equal).
    ///
    /// For 2 points, ngspice computes 3 and the one in the middle is left out of the [`AcResult`],
    /// since `ac lin 2` of ngspice computes `start` only. A `meas` after the analysis sees all 3.
    ///
    /// # Panics
    /// If `points` is 0, `start` is negative, or `stop` is not finite or is below `start`.
    #[track_caller]
    pub fn linear(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("lin", points, start, stop)
    }
}

analysis_probes!(Ac);

impl sealed::Sealed for Ac {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        let mut sweep = self.sweep.clone();
        if self.sweep.is_two_points() {
            // `ac lin 2` computes the start only (`noise lin 2` both); `read` drops the middle.
            sweep.points = 3;
        }
        format!("ac {sweep}")
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn complex(&self) -> bool {
        true
    }
    fn read(&self, table: Table, _: &Simulation) -> Result<AcResult, String> {
        let mut columns = table.into_columns(self.column_count())?;
        if self.sweep.is_two_points() {
            // One row if the start and the stop are the same.
            for column in columns.iter_mut().filter(|column| column.len() == 3) {
                column.remove(1);
            }
        }
        let mut columns = columns.into_iter();
        let frequency = columns.next().unwrap_or_default();
        let mut values = Vec::new();
        while let (Some(re), Some(im)) = (columns.next(), columns.next()) {
            values.push(
                re.into_iter()
                    .zip(im)
                    .map(|(re, im)| Complex { re, im })
                    .collect(),
            );
        }
        let result = AcResult {
            probes: self.probes.probes.clone(),
            frequency,
            values,
        };
        if result.is_zero() {
            log::warn!(
                "every probe of `{}` is 0 at every frequency: does the deck have a source with an \
                 AC value (IndependentSource::with_ac)?",
                self.command()
            );
        }
        Ok(result)
    }
}

impl Analysis for Ac {
    type Output = AcResult;
}

pub(crate) use sealed::Sealed as AnalysisCommand;

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(expression: &str) -> Probe {
        Probe::of_expression(expression)
    }

    /// The output nodes of `noise` go unquoted, with `0` for the ground.
    #[test]
    fn test_noise_command() {
        use sealed::Sealed;
        let source = Source {
            element: "V1".into(),
        };
        let voltage = |p: Option<&str>, n: Option<&str>| Probe {
            expression: String::new(),
            voltage: Some([p.map(Into::into), n.map(Into::into)]),
            saved: false,
        };
        let command = |probe: &Probe| Noise::linear(probe, &source, 3, 0.0, 2e3).command();
        assert_eq!(
            command(&voltage(Some("/out"), None)),
            "noise v(/out) V1 lin 3 0 2000"
        );
        assert_eq!(
            command(&voltage(Some("/out"), Some("/in"))),
            "noise v(/out,/in) V1 lin 3 0 2000"
        );
        assert_eq!(
            command(&voltage(None, Some("/in"))),
            "noise v(0,/in) V1 lin 3 0 2000"
        );
    }

    /// Values ngspice rejects, or that cannot be written, are rejected when the analysis is made.
    #[test]
    fn test_invalid_analyses_panic() {
        let source = Source {
            element: "V1".into(),
        };
        let panics =
            |case: &dyn Fn()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)).is_err();
        assert!(panics(&|| drop(Tran::new(f64::NAN, 1.0))));
        assert!(panics(&|| drop(Tran::new(1e-6, 0.0))));
        assert!(panics(&|| drop(Tran::new(1e-6, 1e-3).with_start(1e-3))));
        assert!(panics(&|| drop(Tran::new(1e-6, 1e-3).with_start(-1.0))));
        assert!(panics(&|| drop(
            Tran::new(1e-6, 1e-3).with_max_step(f64::INFINITY)
        )));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, 0.0))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, -0.1))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, f64::NAN, 0.1))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, 3.0))));
        assert!(panics(&|| drop(Dc::new(&source, 1.0, 0.0, -1.1))));
        assert!(panics(&|| drop(Ac::decade(0, 1.0, 1e3))));
        assert!(panics(&|| drop(Ac::decade(10, 0.0, 1e3))));
        assert!(panics(&|| drop(Ac::octave(10, f64::NAN, 1e3))));
        assert!(panics(&|| drop(Ac::linear(10, 10.0, 1.0))));
        assert!(panics(&|| drop(Ac::linear(10, 0.0, f64::INFINITY))));
        let out = Probe {
            expression: r#"v("out")"#.into(),
            voltage: Some([Some("out".into()), None]),
            saved: false,
        };
        assert!(panics(&|| drop(Noise::decade(
            &probe("i(V1)"),
            &source,
            1,
            1.0,
            10.0
        ))));
        assert!(panics(&|| drop(Noise::decade(&out, &source, 1, 0.0, 10.0))));
        assert!(panics(&|| drop(Noise::linear(&out, &source, 0, 0.0, 10.0))));
        // The edge cases ngspice accepts.
        drop(Ac::linear(5, 0.0, 10.0));
        drop(Ac::decade(5, 10.0, 10.0));
        drop(Dc::new(&source, 1.0, 0.0, -0.1));
        drop(Dc::new(&source, 1.0, 1.0, 3.0));
        drop(Dc::new(&source, 0.0, 0.3, 0.1 + 0.2));
        drop(Tran::new(1e-6, 1e-3).with_start(0.0).with_max_step(1e-7));
    }
}
