//! The noise analysis with the noise of each part, [`NoiseByPart`], and its result.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    ops::RangeBounds,
    sync::Arc,
};

use super::{Noise, NoiseResult, integrate_power};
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
        let mut parts = Vec::new();
        for (instance, power) in &self.powers {
            let power = integrate_power(&self.total.frequency, power, &range)?;
            parts.push((instance, power));
        }
        let sum: f64 = parts.iter().map(|(_, power)| power).sum();
        // Parts with the same noise stay in the order of their instance paths.
        parts.sort_by(|(_, a), (_, b)| b.total_cmp(a));
        Ok((parts.into_iter())
            .map(|(instance, power)| NoiseContribution {
                instance: instance.clone(),
                rms: power.sqrt(),
                share: if sum > 0.0 { power / sum } else { 0.0 },
            })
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
        let instance = (self.circuit_nodes.part_name(&part))
            .map_err(|e| SimulationError::Analysis(format!("the noise of a part: {e}")))?;
        (self.contributions(range)?.into_iter())
            .find(|contribution| contribution.instance == instance)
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
