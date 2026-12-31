//! The noise analysis, `noise`, and its result.

use std::ops::RangeBounds;

mod by_part;

pub use by_part::{NoiseByPart, NoiseByPartResult, NoiseContribution, NoiseDensityContribution};

use crate::spice::{
    Simulation, SimulationError, Table,
    analysis::{Analysis, FrequencySweep, Probe, Source, next_id, sealed},
    measure::range_within,
    simulation::within_rounding,
};

/// A small-signal noise analysis,
/// `noise v(<out>[,<ref>]) <source> <dec|oct|lin> <points> <start> <stop>`: the noise density of
/// a voltage from the noise of every element (the thermal noise of resistors, the shot and flicker
/// noise of semiconductors), and the same density referred to an independent source as the input.
///
/// The output is a voltage ([`SpiceDeck::voltage`] or [`SpiceDeck::voltage_between`]); ngspice
/// cannot take a current. The input source needs an AC value (`AC 1`, as for an [`Ac`] analysis):
/// without one, ngspice stops the analysis (`Noise input source ... has no AC value`) and the run
/// fails. Its magnitude does not change the result. The temperature of the noise is that of the
/// deck ([`SpiceDeck::temperature`]).
///
/// ngspice writes the density curves and the integrated noise as two plots; the deck goes back to
/// the curves to record them (`setplot previous`), so commands after the analysis see that plot.
/// [`NoiseResult`] integrates the curves itself.
///
/// For the parts that the noise comes from, see [`Noise::by_part`].
///
/// [`SpiceDeck::voltage`]: crate::spice::SpiceDeck::voltage
/// [`SpiceDeck::temperature`]: crate::spice::SpiceDeck::temperature
/// [`SpiceDeck::voltage_between`]: crate::spice::SpiceDeck::voltage_between
/// [`Ac`]: crate::spice::analysis::Ac
#[derive(Debug, Clone)]
pub struct Noise {
    id: u64,
    output: String,
    input: String,
    sweep: FrequencySweep,
}

impl Noise {
    #[track_caller]
    fn new(
        output: &Probe,
        input: &Source,
        variation: &'static str,
        points: u32,
        start: f64,
        stop: f64,
    ) -> Self {
        // The command is read like a dot directive: the nodes go unquoted (a quoted node is not
        // found, and its noise reads 0).
        let output = match output.voltage_nodes() {
            Some([Some(p), None]) => format!("v({p})"),
            Some([Some(p), Some(n)]) => format!("v({p},{n})"),
            Some([None, Some(n)]) => format!("v(0,{n})"),
            _ => panic!("the output of a noise analysis must be a voltage: {output}"),
        };
        let sweep = FrequencySweep::new("a noise analysis", variation, points, start, stop);
        assert!(
            start < stop,
            "a noise analysis needs a band to integrate the noise over, not only {start} Hz"
        );
        Noise {
            id: next_id(),
            output,
            input: input.element().to_string(),
            sweep,
        }
    }

    /// The noise of `output` referred to `input`, at `points` frequencies per decade from `start`
    /// to `stop` hertz.
    ///
    /// # Panics
    /// If `output` is not a voltage, `points` is 0, `start` is not positive, or `stop` is not
    /// finite or is not above `start` (ngspice integrates the noise from one to the other).
    #[track_caller]
    pub fn decade(output: &Probe, input: &Source, points: u32, start: f64, stop: f64) -> Self {
        Noise::new(output, input, "dec", points, start, stop)
    }

    /// As [`Noise::decade`], at `points` frequencies per octave.
    ///
    /// # Panics
    /// As [`Noise::decade`].
    #[track_caller]
    pub fn octave(output: &Probe, input: &Source, points: u32, start: f64, stop: f64) -> Self {
        Noise::new(output, input, "oct", points, start, stop)
    }

    /// As [`Noise::decade`], at `points` frequencies in all, evenly spaced.
    ///
    /// # Panics
    /// If `output` is not a voltage, `points` is 0, `start` is negative, or `stop` is not finite
    /// or is not above `start`.
    #[track_caller]
    pub fn linear(output: &Probe, input: &Source, points: u32, start: f64, stop: f64) -> Self {
        Noise::new(output, input, "lin", points, start, stop)
    }

    /// The same analysis that also records the noise of each part, to tell which part makes the
    /// most ([`NoiseByPartResult::contributions`]).
    ///
    /// It is another analysis: add the returned one to the deck. ngspice writes some vectors for
    /// each element with noise, so the output of a large circuit is large.
    pub fn by_part(self) -> NoiseByPart {
        NoiseByPart::new(self)
    }
}

impl sealed::Sealed for Noise {
    fn id(&self) -> u64 {
        self.id
    }
    fn command(&self) -> String {
        format!("noise {} {} {}", self.output, self.input, self.sweep)
    }
    fn probes(&self) -> &[Probe] {
        &[]
    }
    fn output_commands(&self, file: &str) -> Vec<String> {
        // `noise` leaves the integrated noise (`noise2`) as the current plot, after the density
        // curves (`noise1`); the names count up with each analysis.
        vec![
            "setplot previous".into(),
            format!("wrdata {file} onoise_spectrum inoise_spectrum"),
        ]
    }
    fn column_count(&self) -> usize {
        3
    }
    fn read(&self, table: Table, _: &Simulation) -> Result<NoiseResult, String> {
        let mut columns = table.into_columns(self.column_count())?.into_iter();
        let mut next = || columns.next().unwrap_or_default();
        Ok(NoiseResult {
            frequency: next(),
            output: next(),
            input: next(),
        })
    }
}

impl Analysis for Noise {
    type Output = NoiseResult;
}

/// The noise densities of a [`Noise`] analysis, and their integrals over a band.
///
/// Between two frequencies, a density squared (the power density) is taken as a power of the
/// frequency, a straight line on a log-log plot, as ngspice integrates it. ngspice integrates the
/// noise of each element that way and adds them up (`onoise_total`), while this integrates their
/// sum: where the noise of several elements with different slopes meet, the two differ a little,
/// less with more points.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseResult {
    frequency: Vec<f64>,
    output: Vec<f64>,
    input: Vec<f64>,
}

impl NoiseResult {
    /// The frequencies, in hertz.
    pub fn frequency(&self) -> &[f64] {
        &self.frequency
    }

    /// The noise density of the output, in V/√Hz, at each frequency (`onoise_spectrum`).
    pub fn output_density(&self) -> &[f64] {
        &self.output
    }

    /// The noise density referred to the input source (`inoise_spectrum`): the output density
    /// divided by the gain from the source to the output, in V/√Hz for a voltage source and A/√Hz
    /// for a current source.
    pub fn input_density(&self) -> &[f64] {
        &self.input
    }

    /// The output density at `frequency`, interpolated as a power of the frequency (`None`
    /// outside the frequencies of the analysis).
    pub fn output_density_at(&self, frequency: f64) -> Option<f64> {
        density_at(&self.frequency, &self.output, frequency)
    }

    /// The input density at `frequency`, as [`Self::output_density_at`].
    pub fn input_density_at(&self, frequency: f64) -> Option<f64> {
        density_at(&self.frequency, &self.input, frequency)
    }

    /// The RMS noise voltage of the output within the band `range` in hertz, e.g. `20.0..20e3`
    /// or `..` for all the frequencies of the analysis: the square root of the integral of the
    /// density squared.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the band reaches out of the frequencies of the analysis,
    /// is empty (its start not before its end) or has an end that is NaN.
    pub fn integrated_output(&self, range: impl RangeBounds<f64>) -> Result<f64, SimulationError> {
        integrate(&self.frequency, &self.output, range)
    }

    /// The RMS noise referred to the input within the band `range`, as
    /// [`Self::integrated_output`], in volts or amperes.
    ///
    /// # Errors
    /// As [`Self::integrated_output`].
    pub fn integrated_input(&self, range: impl RangeBounds<f64>) -> Result<f64, SimulationError> {
        integrate(&self.frequency, &self.input, range)
    }
}

/// The density squared at `x` between the points `i` and `i + 1`, a power of the frequency
/// between them (linear where a frequency or a density is 0, which has no logarithm).
fn power_at(f: &[f64], s: &[f64], i: usize, x: f64) -> f64 {
    let (f0, f1, s0, s1) = (f[i], f[i + 1], s[i], s[i + 1]);
    if f0 == f1 {
        s0
    } else if f0 > 0.0 && s0 > 0.0 && s1 > 0.0 {
        s0 * (x / f0).powf((s1 / s0).ln() / (f1 / f0).ln())
    } else {
        s0 + (s1 - s0) * (x - f0) / (f1 - f0)
    }
}

/// The integral of the density squared from `a` to `b` within the points `i` and `i + 1`.
fn segment_integral(f: &[f64], s: &[f64], i: usize, a: f64, b: f64) -> f64 {
    let (f0, f1, s0, s1) = (f[i], f[i + 1], s[i], s[i + 1]);
    if a >= b {
        return 0.0;
    }
    if f0 > 0.0 && s0 > 0.0 && s1 > 0.0 {
        // s = s0 (f / f0)^k, whose integral is s0 f0 ((b / f0)^(k+1) - (a / f0)^(k+1)) / (k + 1).
        let k = (s1 / s0).ln() / (f1 / f0).ln();
        let k1 = k + 1.0;
        if k1.abs() < 1e-10 {
            s0 * f0 * (b / a).ln()
        } else {
            s0 * f0 * ((b / f0).powf(k1) - (a / f0).powf(k1)) / k1
        }
    } else {
        (power_at(f, s, i, a) + power_at(f, s, i, b)) / 2.0 * (b - a)
    }
}

/// The density at `x`, as the square root of the power between the points around it.
fn density_at(f: &[f64], density: &[f64], x: f64) -> Option<f64> {
    let s: Vec<f64> = density.iter().map(|d| d * d).collect();
    Some(density_squared_at(f, &s, x)?.sqrt())
}

/// The density squared `s` at `x`, from the points around it (`None` outside of them).
fn density_squared_at(f: &[f64], s: &[f64], x: f64) -> Option<f64> {
    let x = within_rounding(x, *f.first()?, *f.last()?);
    if !(f.first()? <= &x && &x <= f.last()?) {
        return None;
    }
    let i = f.partition_point(|&f| f < x);
    if f[i] == x {
        return Some(s[i]);
    }
    Some(power_at(f, s, i - 1, x))
}

/// The square root of the integral of `density` squared over `range`.
fn integrate(
    f: &[f64],
    density: &[f64],
    range: impl RangeBounds<f64>,
) -> Result<f64, SimulationError> {
    let s: Vec<f64> = density.iter().map(|d| d * d).collect();
    Ok(integrate_power(f, &s, &range)?.sqrt())
}

/// The integral of the density squared `s` over `range`.
fn integrate_power(
    f: &[f64],
    s: &[f64],
    range: &impl RangeBounds<f64>,
) -> Result<f64, SimulationError> {
    let (first, last) = (f[0], f[f.len() - 1]);
    let (from, to) = range_within(range, first, last, "analysis", |from, to| {
        format!("the band {from} to {to} Hz of the noise from {first} to {last} Hz")
    })?;
    Ok((0..f.len() - 1)
        .map(|i| segment_integral(f, s, i, from.max(f[i]), to.min(f[i + 1])))
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(frequency: Vec<f64>, output: Vec<f64>) -> NoiseResult {
        NoiseResult {
            input: output.clone(),
            frequency,
            output,
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            ((actual - expected) / expected).abs() < 1e-9,
            "{actual} for {expected}"
        );
    }

    #[test]
    #[should_panic(
        expected = "a noise analysis needs a band to integrate the noise over, not only 1000 Hz"
    )]
    fn test_single_frequency() {
        let input = Source {
            element: "V1".into(),
        };
        Noise::linear(&Probe::node_voltage("/OUT"), &input, 1, 1e3, 1e3);
    }

    /// A white density integrates to density × √bandwidth, on any scale and within a band.
    #[test]
    fn test_white_noise() {
        let noise = result(vec![10.0, 100.0, 1e3, 10e3], vec![2e-9; 4]);
        assert_close(
            noise.integrated_output(..).unwrap(),
            2e-9 * (10e3f64 - 10.0).sqrt(),
        );
        assert_close(
            noise.integrated_input(20.0..=2e3).unwrap(),
            2e-9 * (2e3f64 - 20.0).sqrt(),
        );
        assert_close(noise.output_density_at(500.0).unwrap(), 2e-9);
        assert_eq!(noise.output_density_at(5.0), None);
        // The last frequency of an analysis may miss its stop by a rounding error.
        let beyond = 10e3f64.next_up();
        assert_close(noise.output_density_at(beyond).unwrap(), 2e-9);
        assert!(noise.integrated_output(20.0..beyond).is_ok());
    }

    /// Flicker noise (power ∝ 1/f) integrates to s₀f₀ ln(b/a), a power law of slope -1 to
    /// (k+1)⁻¹ ((b/f₀)^(k+1) - (a/f₀)^(k+1)) s₀f₀; both are exact between the points.
    #[test]
    fn test_power_laws() {
        let f = vec![1.0, 10.0, 100.0, 1e3];
        let flicker = result(f.clone(), f.iter().map(|f| (1e-12 / f).sqrt()).collect());
        assert_close(
            flicker.integrated_output(2.0..500.0).unwrap(),
            (1e-12 * (500.0f64 / 2.0).ln()).sqrt(),
        );
        assert_close(
            flicker.output_density_at(30.0).unwrap(),
            (1e-12f64 / 30.0).sqrt(),
        );
        // The density of a first-order low-pass far above its corner: power ∝ f⁻².
        let steep = result(f.clone(), f.iter().map(|f| 1e-6 / f).collect());
        assert_close(
            steep.integrated_output(..).unwrap(),
            (1e-12 * (1.0 - 1.0 / 1e3f64)).sqrt(),
        );
    }

    /// Where a frequency or a density is 0, the power is linear between the points.
    #[test]
    fn test_zero_frequency_and_density() {
        let noise = result(vec![0.0, 100.0, 200.0], vec![1e-9, 1e-9, 0.0]);
        assert_close(
            noise.integrated_output(..).unwrap(),
            (1e-18 * 100.0 + 1e-18 * 50.0f64).sqrt(),
        );
        assert_close(noise.output_density_at(150.0).unwrap(), (0.5e-18f64).sqrt());
    }

    #[test]
    fn test_invalid_bands() {
        let noise = result(vec![10.0, 100.0], vec![1e-9; 2]);
        for band in [1.0..50.0, 20.0..200.0, 50.0..50.0, f64::NAN..50.0] {
            assert!(
                matches!(
                    noise.integrated_output(band.clone()),
                    Err(SimulationError::Analysis(_))
                ),
                "{band:?}"
            );
        }
        let error = noise.integrated_output(1.0..50.0).unwrap_err();
        assert!(error.to_string().ends_with(
            "the band 1 to 50 Hz of the noise from 10 to 100 Hz: it reaches out of the analysis"
        ));
    }
}
