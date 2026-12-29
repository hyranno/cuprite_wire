//! The results of the analyses: [`OpResult`], [`SweepResult`] and [`AcResult`].

#[cfg(doc)]
use super::{Ac, Dc, Tran};
use super::{Complex, Probe, continuous_phase};
use crate::spice::{
    SimulationError, Waveform,
    measure::{Extremum, FrequencyResponse, Signal},
};

fn missing_probe(probe: &Probe) -> SimulationError {
    SimulationError::Analysis(format!("the analysis: {probe} is not one of its probes"))
}

fn index_of(probes: &[Probe], probe: &Probe) -> Result<usize, SimulationError> {
    probes
        .iter()
        .position(|p| p == probe)
        .ok_or_else(|| missing_probe(probe))
}

/// The values of the probes at the operating point.
#[derive(Debug, Clone, PartialEq)]
pub struct OpResult {
    pub(super) probes: Vec<Probe>,
    pub(super) values: Vec<f64>,
}

impl OpResult {
    /// The value of `probe`.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<f64, SimulationError> {
        Ok(self.values[index_of(&self.probes, probe)?])
    }
}

/// What the scale of a [`SweepResult`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SweepScale {
    /// The time of a [`Tran`].
    Time,
    /// The value of the source of a [`Dc`]: each point is a steady state.
    SourceValue,
}

/// The values of the probes over a sweep: time for [`Tran`], the source value for [`Dc`].
#[derive(Debug, Clone, PartialEq)]
pub struct SweepResult {
    scale_kind: SweepScale,
    /// Whether the first point is the first of a [`Tran`] with `uic`.
    starts_with_uic: bool,
    probes: Vec<Probe>,
    scale: Vec<f64>,
    values: Vec<Vec<f64>>,
}

impl SweepResult {
    pub(super) fn new(scale_kind: SweepScale, probes: Vec<Probe>, columns: Vec<Vec<f64>>) -> Self {
        let mut columns = columns.into_iter();
        SweepResult {
            scale_kind,
            starts_with_uic: false,
            probes,
            scale: columns.next().unwrap_or_default(),
            values: columns.collect(),
        }
    }

    /// Says whether the first point is the first of a [`Tran`] with `uic`.
    pub(super) fn starting_with_uic(mut self, starts_with_uic: bool) -> Self {
        self.starts_with_uic = starts_with_uic;
        self
    }

    /// Whether the first point is the first of a [`Tran`] with `uic`, which may jump from the
    /// initial values.
    pub(crate) fn starts_with_uic(&self) -> bool {
        self.starts_with_uic
    }

    /// What [`Self::scale`] is.
    pub(crate) fn scale_kind(&self) -> SweepScale {
        self.scale_kind
    }

    /// The time or the swept value of each point.
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    /// The values of `probe` at the points of [`Self::scale`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<&[f64], SimulationError> {
        Ok(&self.values[index_of(&self.probes, probe)?])
    }

    /// The value of `probe` at `x` on the scale, interpolated linearly (`None` outside the scale).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn interpolate(&self, probe: &Probe, x: f64) -> Result<Option<f64>, SimulationError> {
        Ok(crate::spice::simulation::interpolate(
            &self.scale,
            self.get(probe)?,
            x,
        ))
    }

    /// The values of `probe` as a [`Signal`] to measure: its crossings of a level, its extremes,
    /// average, rise time, ... (see [`crate::spice::measure`]).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis, or the result
    /// cannot be measured ([`Signal::new`]): fewer than 2 points, a value that is not finite, or
    /// a scale that decreases (a [`Dc`] sweep with a negative step).
    pub fn signal(&self, probe: &Probe) -> Result<Signal, SimulationError> {
        Signal::new(self.scale.clone(), self.get(probe)?.to_vec())
    }

    /// The values of `probe` as a piecewise linear waveform over the scale, within `tolerance` of
    /// the result (see [`Waveform::pwl_simplified`]): to drive a source of another deck with the
    /// result of a [`Tran`], so that a one-way coupled circuit can be solved in parts.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    ///
    /// # Panics
    /// As [`Waveform::pwl_simplified`]: if the scale decreases (a [`Dc`] sweep with a negative
    /// step), or `tolerance` is negative or not finite.
    #[track_caller]
    pub fn pwl(&self, probe: &Probe, tolerance: f64) -> Result<Waveform, SimulationError> {
        let values = self.get(probe)?;
        Ok(Waveform::pwl_simplified(
            self.scale.iter().copied().zip(values.iter().copied()),
            tolerance,
        ))
    }
}

/// The complex values of the probes over the frequencies of an AC analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct AcResult {
    pub(super) probes: Vec<Probe>,
    pub(super) frequency: Vec<f64>,
    pub(super) values: Vec<Vec<Complex>>,
}

impl AcResult {
    /// Whether every probe is 0 at every frequency, as without a source with an AC value (ngspice
    /// runs the analysis without a warning).
    pub(super) fn is_zero(&self) -> bool {
        self.values.iter().flatten().all(|v| v.norm() == 0.0)
    }

    /// The frequencies in hertz.
    pub fn frequency(&self) -> &[f64] {
        &self.frequency
    }

    /// The values of `probe` at [`Self::frequency`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<&[Complex], SimulationError> {
        Ok(&self.values[index_of(&self.probes, probe)?])
    }

    /// The phase of `probe` in radians at [`Self::frequency`], without the jumps of 2π of
    /// [`Complex::phase`] (as `cph()` of ngspice): each step from one frequency to the next is
    /// taken between -π and π.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn continuous_phase(&self, probe: &Probe) -> Result<Vec<f64>, SimulationError> {
        Ok(continuous_phase(self.get(probe)?))
    }

    /// The frequency response of `probe` (the gain from the AC source of the deck, with an AC
    /// magnitude of 1) to measure: its gain at a frequency, bandwidth, peak, ... (see
    /// [`FrequencyResponse`]). Without a source with an AC value
    /// ([`IndependentSource::with_ac`](crate::spice::IndependentSource::with_ac)), every value
    /// is 0.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis, or the result
    /// cannot be measured ([`FrequencyResponse::new`]): fewer than 2 frequencies, a frequency of 0
    /// (an [`Ac::linear`] analysis from 0), or a value that is 0 or not finite.
    pub fn response(&self, probe: &Probe) -> Result<FrequencyResponse, SimulationError> {
        FrequencyResponse::new(self.frequency.clone(), self.get(probe)?.to_vec())
    }

    /// The frequency response from `input` to `output`, `output / input`: the gain of a stage
    /// whatever drives it.
    ///
    /// An output that is 0 at a frequency has no gain in decibels and is an error; use
    /// [`Self::max_transfer`] for a limit that an output of 0 meets.
    ///
    /// # Errors
    /// As [`Self::response`], for either probe.
    pub fn transfer(
        &self,
        output: &Probe,
        input: &Probe,
    ) -> Result<FrequencyResponse, SimulationError> {
        let (output, input) = (self.get(output)?, self.get(input)?);
        let values = output.iter().zip(input).map(|(&o, &i)| o / i).collect();
        FrequencyResponse::new(self.frequency.clone(), values)
    }

    /// The highest magnitude of `output / input` (a ratio, not decibels) and the frequency it is
    /// at: for the upper limit of a leakage or a crosstalk, which ideal models may make exactly 0.
    /// [`Self::transfer`] does not take an output of 0. The frequencies between those of the
    /// analysis are not looked at.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SimulationError, analysis::{AcResult, Probe}};
    /// # fn f(result: AcResult, monitor: Probe, dither: Probe) -> Result<(), SimulationError> {
    /// let crosstalk = result.max_transfer(&monitor, &dither)?;
    /// assert!(crosstalk.value < 1e-4, "{crosstalk:?}"); // below -80 dB
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if one of the two is not a probe of the analysis, a value is not
    /// finite, or `input` is 0 at a frequency: nothing drives it, so that the ratio would say
    /// nothing.
    pub fn max_transfer(&self, output: &Probe, input: &Probe) -> Result<Extremum, SimulationError> {
        let values = self.get(output)?.iter().zip(self.get(input)?);
        let mut max: Option<Extremum> = None;
        for (&frequency, (value, driven)) in self.frequency.iter().zip(values) {
            let invalid = |reason: &str| {
                SimulationError::Analysis(format!(
                    "{output} over {input}: at {frequency} Hz, {reason}"
                ))
            };
            if driven.norm() == 0.0 {
                return Err(invalid(
                    "the input is 0 (does the deck have a source with an AC value, \
                     IndependentSource::with_ac?)",
                ));
            }
            let ratio = value.norm() / driven.norm();
            if !ratio.is_finite() {
                return Err(invalid("a value is not finite"));
            }
            if max.is_none_or(|max| ratio > max.value) {
                max = Some(Extremum {
                    at: frequency,
                    value: ratio,
                });
            }
        }
        max.ok_or_else(|| SimulationError::Analysis("an analysis without frequencies".into()))
    }

    /// The loop gain `T = -returned / driven` measured by a voltage source injected into the loop
    /// (Middlebrook's method): `driven` is the node on the side the source drives into the loop,
    /// `returned` the node on the other side, where the loop comes back. The minus sign makes
    /// `T` of a negative feedback loop start near 0° at low frequencies, as
    /// [`FrequencyResponse::phase_margin`] takes it.
    ///
    /// # Errors
    /// As [`Self::response`], for either probe.
    pub fn loop_gain(
        &self,
        returned: &Probe,
        driven: &Probe,
    ) -> Result<FrequencyResponse, SimulationError> {
        let (returned, driven) = (self.get(returned)?, self.get(driven)?);
        let values = returned
            .iter()
            .zip(driven)
            .map(|(&r, &d)| -(r / d))
            .collect();
        FrequencyResponse::new(self.frequency.clone(), values)
    }

    /// The group delay of `probe` in seconds at [`Self::frequency`], `-dφ/dω` of
    /// [`Self::continuous_phase`] over the angular frequency ω = 2πf.
    ///
    /// The derivative is taken by finite differences: of second order between the neighbors of a
    /// frequency, of first order at the first and the last ones, so it needs enough points per
    /// decade where the phase turns quickly. With fewer than 2 frequencies, it is NaN.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn group_delay(&self, probe: &Probe) -> Result<Vec<f64>, SimulationError> {
        let phase = self.continuous_phase(probe)?;
        let omega: Vec<f64> = self
            .frequency
            .iter()
            .map(|f| std::f64::consts::TAU * f)
            .collect();
        let n = phase.len();
        if n < 2 {
            return Ok(vec![f64::NAN; n]);
        }
        let slope = |i: usize, j: usize| (phase[j] - phase[i]) / (omega[j] - omega[i]);
        Ok((0..n)
            .map(|i| {
                let derivative = if i == 0 {
                    slope(0, 1)
                } else if i == n - 1 {
                    slope(n - 2, n - 1)
                } else {
                    // The slopes on both sides weighted by the width of the other side.
                    let (h0, h1) = (omega[i] - omega[i - 1], omega[i + 1] - omega[i]);
                    (slope(i - 1, i) * h1 + slope(i, i + 1) * h0) / (h0 + h1)
                };
                -derivative
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn polar(phase: f64) -> Complex {
        Complex {
            re: phase.cos(),
            im: phase.sin(),
        }
    }

    fn probe(expression: &str) -> Probe {
        Probe::of_expression(expression)
    }

    /// A delay of 1 ms (φ = -ωτ, wrapped several times) on a linear scale.
    #[test]
    fn test_continuous_phase_and_group_delay() {
        let out = probe("v(out)");
        let frequency: Vec<f64> = (0..=40).map(|i| 50.0 * f64::from(i)).collect();
        let values = frequency.iter().map(|f| polar(-TAU * f * 1e-3)).collect();
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: frequency.clone(),
            values: vec![values],
        };
        let phase = result.continuous_phase(&out).unwrap();
        for (f, phase) in frequency.iter().zip(&phase) {
            assert!((phase + TAU * f * 1e-3).abs() < 1e-9, "{f}: {phase}");
        }
        for delay in result.group_delay(&out).unwrap() {
            assert!((delay - 1e-3).abs() < 1e-12, "{delay}");
        }
    }

    /// The second-order difference is exact for a quadratic phase on an uneven scale.
    #[test]
    fn test_group_delay_uneven_scale() {
        let out = probe("v(out)");
        let frequency = vec![1.0, 2.0, 5.0, 6.0, 10.0];
        // φ = -(ω / 100)², so the group delay is 2ω / 100².
        let phase = |f: f64| -(TAU * f / 100.0).powi(2);
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: frequency.clone(),
            values: vec![frequency.iter().map(|&f| polar(phase(f))).collect()],
        };
        let delay = result.group_delay(&out).unwrap();
        for i in 1..frequency.len() - 1 {
            let expected = 2.0 * TAU * frequency[i] / 100.0 / 100.0;
            assert!(
                (delay[i] - expected).abs() < 1e-12,
                "{}: {}",
                frequency[i],
                delay[i]
            );
        }
    }

    #[test]
    fn test_group_delay_single_frequency() {
        let out = probe("v(out)");
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: vec![1.0],
            values: vec![vec![polar(0.5)]],
        };
        assert!(result.group_delay(&out).unwrap()[0].is_nan());
        assert_eq!(result.continuous_phase(&out).unwrap(), [0.5]);
        assert!(matches!(
            result.group_delay(&probe("v(in)")),
            Err(SimulationError::Analysis(_))
        ));
    }
}
