//! The noise analysis with the noise of each part, [`NoiseByPart`], and its result.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    ops::RangeBounds,
    sync::Arc,
};

use super::{Noise, NoiseResult, density_squared_at, integrate_power};
use crate::{
    spice::{
        Simulation, SimulationError, Table,
        analysis::{Analysis, PartRef, Probe, next_id, sealed},
        netlist::CircuitNodes,
    },
    uncompared::Uncompared,
};

/// A [`Noise`] analysis that also records the noise of each part, from [`Noise::by_part`].
#[derive(Debug, Clone)]
pub struct NoiseByPart {
    id: u64,
    noise: Noise,
}

impl NoiseByPart {
    pub(super) fn new(noise: Noise) -> Self {
        NoiseByPart {
            id: next_id(),
            noise,
        }
    }
}

impl sealed::Sealed for NoiseByPart {
    fn id(&self) -> u64 {
        self.id
    }
    fn command(&self) -> String {
        // The last argument makes ngspice record the noise of each element, at every point.
        format!("{} 1", self.noise.command())
    }
    fn probes(&self) -> &[Probe] {
        &[]
    }
    fn output_commands(&self, file: &str) -> Vec<String> {
        // Which elements have noise is known only from the names in the output: `wrdata` writes
        // nothing at all if one of the vectors it is given does not exist.
        vec!["setplot previous".into(), format!("wrdata {file} all")]
    }
    fn read(&self, table: Table, sim: &Simulation) -> Result<NoiseByPartResult, String> {
        let elements = (sim.expanded_elements())
            .map_err(|e| format!("the elements of the circuit cannot be read: {e}"))?;
        let owners = sim.owners();
        NoiseByPartResult::new(
            &table,
            &elements,
            |element| owners.instance_of(element).map(str::to_string),
            owners.circuit_nodes.clone(),
        )
    }
}

impl Analysis for NoiseByPart {
    type Output = NoiseByPartResult;
}

/// The noise of a [`NoiseByPart`] analysis: of the whole circuit, and of each part.
///
/// ```no_run
/// # use cuprite_wire::{circuit::PartNodes, spice::{SpiceDeck, analysis::{Noise, Probe, Source}}};
/// # fn f(deck: SpiceDeck, out: Probe, source: Source, r_load: PartNodes) -> Result<(), Box<dyn std::error::Error>> {
/// let noise = Noise::decade(&out, &source, 20, 10.0, 100e3).by_part();
/// let result = deck.analysis(&noise).run()?.result(&noise)?;
/// let rms = result.total().integrated_output(20.0..20e3)?;
/// for contribution in result.contributions(20.0..20e3)? {
///     println!("{contribution}"); // /amp: 1.200e-6 V (64.0 %)
/// }
/// assert!(result.contribution(&r_load, 20.0..20e3)?.share < 0.1);
/// // The density at one frequency, also referred to the input.
/// assert!(result.contribution_at(&r_load, 1e3)?.input < 2e-9);
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseByPartResult {
    total: NoiseResult,
    /// The density squared at the output of each part, by its instance path or the name of an
    /// element that is not of a part.
    powers: BTreeMap<String, Vec<f64>>,
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

/// How far the sum of the noise of the elements may be from the noise of the output, relative to it.
const SUM_TOLERANCE: f64 = 1e-6;

impl NoiseByPartResult {
    /// The result from `table`, with all the vectors of the analysis. `elements` are the names of
    /// all the elements, and `instance_of` tells the part of one.
    fn new(
        table: &Table,
        elements: &[String],
        instance_of: impl Fn(&str) -> Option<String>,
        circuit_nodes: Uncompared<Arc<CircuitNodes>>,
    ) -> Result<Self, String> {
        table.check_rows()?;
        let column = |name: &str| {
            let column = table.column(name).map(<[f64]>::to_vec);
            column.ok_or_else(|| format!("there is no vector {name}"))
        };
        let total = NoiseResult {
            frequency: column("frequency")?,
            output: column("onoise_spectrum")?,
            input: column("inoise_spectrum")?,
        };

        // An element with several sources of noise also has a vector for each, such as
        // `onoise_r1_thermal` of `r1`. Only the names of the elements tell that it is not the
        // noise of an element `r1_thermal`.
        let elements: HashMap<String, &str> = (elements.iter())
            .map(|name| {
                (
                    format!("onoise_{}", name.to_ascii_lowercase()),
                    name.as_str(),
                )
            })
            .collect();
        let mut found: HashMap<&str, &[f64]> = HashMap::new();
        for (name, density) in table.named_columns() {
            let Some(&element) = elements.get(&name.to_ascii_lowercase()) else {
                continue;
            };
            if found.insert(element, density).is_some() {
                return Err(format!(
                    "ngspice writes two vectors {name}, one for the element {element} and one for a \
                     source of noise in another element: rename one of the two elements"
                ));
            }
        }
        let mut powers: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for (element, density) in found {
            let part = instance_of(element).unwrap_or_else(|| element.to_string());
            let power = (powers.entry(part)).or_insert_with(|| vec![0.0; density.len()]);
            for (power, density) in power.iter_mut().zip(density) {
                *power += density * density;
            }
        }

        for (i, (frequency, output)) in total.frequency.iter().zip(&total.output).enumerate() {
            let sum = powers.values().map(|power| power[i]).sum::<f64>().sqrt();
            // Also if one of them is NaN.
            let is_sum = (sum - output).abs() <= output.abs() * SUM_TOLERANCE;
            if !is_sum {
                return Err(format!(
                    "the noise of the elements at {frequency} Hz adds up to {sum} V/√Hz, not to the \
                     {output} V/√Hz of the output"
                ));
            }
        }
        Ok(NoiseByPartResult {
            total,
            powers,
            circuit_nodes,
        })
    }

    /// The noise of the whole circuit, the same as from the [`Noise`] analysis.
    pub fn total(&self) -> &NoiseResult {
        &self.total
    }

    /// The noise at the output from each part within the band `range` in hertz, the largest first.
    ///
    /// A part has the noise of all its elements, also of those inside its model and of all its
    /// units. Parts without a source of noise (capacitors, ideal sources) are not in the list.
    ///
    /// The RMS values add up as the root of the sum of their squares, to that of
    /// [`NoiseResult::integrated_output`] of the [`total`](Self::total) but for the difference
    /// between the integrals described at [`NoiseResult`].
    ///
    /// # Errors
    /// As [`NoiseResult::integrated_output`].
    pub fn contributions(
        &self,
        range: impl RangeBounds<f64>,
    ) -> Result<Vec<NoiseContribution>, SimulationError> {
        let shares = self.shares(|power| integrate_power(&self.total.frequency, power, &range))?;
        Ok((shares.into_iter())
            .map(|(instance, power, share)| NoiseContribution {
                instance: instance.to_string(),
                rms: power.sqrt(),
                share,
            })
            .collect())
    }

    /// The instance path of each part, its power that `power_of` makes from its density squared,
    /// and its share of the sum, the largest first.
    fn shares(
        &self,
        power_of: impl Fn(&[f64]) -> Result<f64, SimulationError>,
    ) -> Result<Vec<(&str, f64, f64)>, SimulationError> {
        let mut parts = (self.powers.iter())
            .map(|(instance, power)| Ok((instance.as_str(), power_of(power)?)))
            .collect::<Result<Vec<_>, SimulationError>>()?;
        let sum: f64 = parts.iter().map(|(_, power)| power).sum();
        // Parts with the same noise stay in the order of their instance paths.
        parts.sort_by(|(_, a), (_, b)| b.total_cmp(a));
        let share = |power: f64| if sum > 0.0 { power / sum } else { 0.0 };
        Ok((parts.into_iter())
            .map(|(instance, power)| (instance, power, share(power)))
            .collect())
    }

    /// The one of the [`contributions`](Self::contributions) that is of `part`, an instantiated part
    /// (`&r`) or its instance path ([`PartRef`]).
    ///
    /// # Errors
    /// As [`Self::contributions`], and [`SimulationError::Analysis`] if `part` is not a part of the
    /// circuit or has no source of noise: a model without one says nothing about the noise of the
    /// part.
    pub fn contribution(
        &self,
        part: impl PartRef,
        range: impl RangeBounds<f64>,
    ) -> Result<NoiseContribution, SimulationError> {
        self.of_part(&part, self.contributions(range)?, |c| &c.instance)
    }

    /// The noise density from each part at `frequency` in hertz, at the output and referred to the
    /// input, the largest first: which part to improve for a limit in nV/√Hz.
    ///
    /// The parts are those of [`contributions`](Self::contributions). Between two frequencies of
    /// the analysis, the density of each part is interpolated as in
    /// [`NoiseResult::output_density_at`]. The `input` densities add up as the root of the sum of
    /// their squares to [`NoiseResult::input_density_at`] of the [`total`](Self::total), and the
    /// `output` ones to `output_density_at`, but for the difference between interpolating the parts
    /// and their sum: none at the frequencies of the analysis, and less with more points.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `frequency` is outside the frequencies of the analysis or
    /// is NaN.
    pub fn contributions_at(
        &self,
        frequency: f64,
    ) -> Result<Vec<NoiseDensityContribution>, SimulationError> {
        let f = &self.total.frequency;
        let outside = || {
            SimulationError::Analysis(format!(
                "the noise at {frequency} Hz is not in the analysis, from {} to {} Hz",
                f[0],
                f[f.len() - 1]
            ))
        };
        let input = (self.total.input_density_at(frequency)).ok_or_else(outside)?;
        let shares =
            self.shares(|power| density_squared_at(f, power, frequency).ok_or_else(outside))?;
        Ok((shares.into_iter())
            .map(|(instance, power, share)| NoiseDensityContribution {
                instance: instance.to_string(),
                output: power.sqrt(),
                // At one frequency, the gain that refers the noise to the input is the same for all
                // the parts.
                input: input * share.sqrt(),
                share,
            })
            .collect())
    }

    /// The one of the [`contributions_at`](Self::contributions_at) `frequency` that is of `part`,
    /// given as in [`contribution`](Self::contribution).
    ///
    /// # Errors
    /// As [`Self::contributions_at`], and as [`Self::contribution`] for `part`.
    pub fn contribution_at(
        &self,
        part: impl PartRef,
        frequency: f64,
    ) -> Result<NoiseDensityContribution, SimulationError> {
        self.of_part(&part, self.contributions_at(frequency)?, |c| &c.instance)
    }

    /// The one of `contributions` that is of `part`.
    fn of_part<C>(
        &self,
        part: &impl PartRef,
        contributions: Vec<C>,
        instance_of: impl Fn(&C) -> &str,
    ) -> Result<C, SimulationError> {
        let instance = (self.circuit_nodes.part_name(part))
            .map_err(|e| SimulationError::Analysis(format!("the noise of a part: {e}")))?;
        (contributions.into_iter())
            .find(|contribution| instance_of(contribution) == instance)
            .ok_or_else(|| {
                let parts: Vec<&str> = self.powers.keys().map(String::as_str).collect();
                SimulationError::Analysis(format!(
                    "{instance:?} has no source of noise in its model, or is not a part of the \
                     circuit; the parts with noise are: [{}]",
                    parts.join(", ")
                ))
            })
    }
}

/// The noise at the output from one part, from [`NoiseByPartResult::contributions`].
///
/// Its [`Display`](fmt::Display) is e.g. `/amp: 1.200e-6 V (64.0 %)`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct NoiseContribution {
    /// The instance path of the part. For an element that is not of a part, written with
    /// [`SpiceDeck::directive`](crate::spice::SpiceDeck::directive), its name in ngspice, in
    /// lowercase and without a `/` at the start.
    pub instance: String,
    /// The RMS noise voltage at the output.
    pub rms: f64,
    /// The share of the noise power at the output, from 0 to 1. Those of all the parts add up to 1.
    pub share: f64,
}

impl fmt::Display for NoiseContribution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {:.3e} V ({:.1} %)",
            self.instance,
            self.rms,
            self.share * 100.0
        )
    }
}

/// The noise density from one part at a frequency, from [`NoiseByPartResult::contributions_at`].
///
/// Its [`Display`](fmt::Display) is e.g. `/amp: 1.200e-8 V/√Hz (64.0 %)`, with the density at the
/// output.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct NoiseDensityContribution {
    /// The instance path of the part, as in [`NoiseContribution::instance`].
    pub instance: String,
    /// The noise density at the output, in V/√Hz.
    pub output: f64,
    /// The noise density referred to the input source: that at the output divided by the gain from
    /// the source to the output, in V/√Hz for a voltage source and A/√Hz for a current source.
    pub input: f64,
    /// The share of the noise power at the frequency, from 0 to 1, the same at the output and at the
    /// input. Those of all the parts add up to 1.
    pub share: f64,
}

impl fmt::Display for NoiseDensityContribution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {:.3e} V/√Hz ({:.1} %)",
            self.instance,
            self.output,
            self.share * 100.0
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::CircuitBuilder,
        naming::NetLabel,
        test_parts::{Resistor, spice_netlist},
    };

    /// White noise of `r` and flicker noise of `q`, with a gain of 10.
    fn result() -> NoiseByPartResult {
        let frequency = vec![1.0, 10.0, 100.0];
        let powers = BTreeMap::from([
            (
                "/q".to_string(),
                frequency.iter().map(|f| 1e-14 / f).collect(),
            ),
            ("/r".to_string(), vec![1e-16; 3]),
        ]);
        let output: Vec<f64> = (frequency.iter())
            .map(|f| (1e-14 / f + 1e-16_f64).sqrt())
            .collect();
        // The parts are given by their paths: any circuit does.
        let mut circuit = CircuitBuilder::new();
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.label(r["1"], NetLabel::global("GND"));
        NoiseByPartResult {
            total: NoiseResult {
                input: output.iter().map(|density| density / 10.0).collect(),
                frequency,
                output,
            },
            powers,
            circuit_nodes: spice_netlist(&circuit).circuit_nodes().clone(),
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual / expected - 1.0).abs() < 1e-9,
            "{actual} for {expected}"
        );
    }

    #[test]
    fn test_contributions_at() {
        let result = result();
        // At a frequency of the analysis, and between two, where each part keeps its slope.
        for frequency in [10.0, 30.0] {
            let parts = result.contributions_at(frequency).unwrap();
            let [q, r] = &parts[..] else {
                panic!("{parts:?}")
            };
            assert_eq!([q.instance.as_str(), &r.instance], ["/q", "/r"]);
            let flicker = 1e-14 / frequency;
            assert_close(q.output, flicker.sqrt());
            assert_close(r.output, 1e-8);
            assert_close(q.share, flicker / (flicker + 1e-16));
            assert_close(q.share + r.share, 1.0);
            let input = result.total().input_density_at(frequency).unwrap();
            assert_close(q.input.hypot(r.input), input);
        }
        let r = result.contribution_at("/r", 10.0).unwrap();
        assert_close(r.input, 1e-9);
        assert_eq!(r.to_string(), "/r: 1.000e-8 V/√Hz (9.1 %)");
        // The same at both, in the order of the instance paths.
        assert_eq!(result.contributions_at(100.0).unwrap()[0].instance, "/q");
    }

    #[test]
    fn test_contributions_at_errors() {
        let result = result();
        for frequency in [0.5, 200.0, f64::NAN] {
            let error = result.contributions_at(frequency).unwrap_err().to_string();
            assert!(
                error.ends_with(&format!(
                    "the noise at {frequency} Hz is not in the analysis, from 1 to 100 Hz"
                )),
                "{error}"
            );
        }
        let error = result.contribution_at("/c", 10.0).unwrap_err().to_string();
        assert!(error.contains("no source of noise"), "{error}");
    }
}
