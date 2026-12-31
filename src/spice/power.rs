//! The power budget of a circuit: what its supplies deliver on average, and which parts take it.
//!
//! ```no_run
//! # use cuprite_wire::{netlist::Netlist, spice::{SpiceOptions, analysis::Tran, power::PowerBudget}};
//! # use cuprite_wire::spice::sources::IndependentSourceNodes;
//! # fn f(netlist: Netlist, battery: IndependentSourceNodes) -> Result<(), Box<dyn std::error::Error>> {
//! let deck = netlist.to_spice_with(&SpiceOptions::new().measure_power())?.deck();
//! // The second period of 1 s: the first one also charges the capacitors.
//! let budget = PowerBudget::new(deck.netlist())?.window(1.0..2.0);
//! let tran = Tran::new(1e-3, 2.0).probes(budget.probes());
//! let report = budget.report(&deck.analysis(&tran).run()?.result(&tran)?)?;
//! assert!(report.warnings().is_empty(), "{report}");
//! assert!(report.supply(&battery)?.average_current < 250e-6, "{report}");
//! # Ok(()) }
//! ```
//!
//! See the guide [Verifying a Circuit in Tests](https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md).

use std::{
    fmt,
    ops::{Bound, RangeBounds},
    sync::Arc,
};

use crate::{
    naming::is_within,
    spice::{
        SimulationError, SpiceNetlist,
        analysis::{PartRef, Probe, ProbeError, SweepResult, SweepScale, VoltageSourceRef},
        element_power::{ElementPower, PowerTerm, ProbeSet, element_power},
        measure::Signal,
        netlist::CircuitNodes,
        value::Sig,
    },
    trace::Trace,
    uncompared::Uncompared,
};

/// The fraction of the supplied power from which a [`PowerWarning`] is given.
const TOLERANCE: f64 = 0.05;

/// The power to record in a transient analysis, and the [`PowerReport`] of a result. See the
/// [module](self) documentation.
#[derive(Debug, Clone)]
pub struct PowerBudget {
    probes: Vec<Probe>,
    parts: Vec<MeasuredPart>,
    supplies: Vec<MeasuredSupply>,
    /// What [`SpiceNetlist::with_series`] added at the pins.
    series: MeasuredSeries,
    window: (Bound<f64>, Bound<f64>),
    tolerance: f64,
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

/// What is recorded for a part.
#[derive(Debug, Clone)]
struct MeasuredPart {
    instance: String,
    ref_name: String,
    trace: Trace,
    dissipated: Vec<PowerTerm>,
    stored: Vec<PowerTerm>,
    /// Whether it has an element whose power is not known.
    unknown: bool,
    /// Whether it may deliver power: it has a source, or the test says so.
    is_source: bool,
}

/// What is recorded for the elements in series with the pins, which belong to no part.
#[derive(Debug, Clone, Default)]
struct MeasuredSeries {
    dissipated: Vec<PowerTerm>,
    stored: Vec<PowerTerm>,
}

/// What is recorded for a voltage source.
#[derive(Debug, Clone)]
struct MeasuredSupply {
    element: String,
    instance: String,
    ref_name: String,
    current: usize,
    power: PowerTerm,
}

impl PowerBudget {
    /// The budget of all the parts of `netlist`, over the whole analysis.
    ///
    /// # Errors
    /// [`ProbeError::PowerNotMeasured`] if the netlist has transistors, switches or subcircuits and was
    /// made without [`SpiceOptions::measure_power`](crate::spice::SpiceOptions::measure_power), and
    /// [`ProbeError::UnsupportedNode`] if a part has a node ngspice cannot refer to in a command (a
    /// node with `$`).
    pub fn new(netlist: &SpiceNetlist) -> Result<Self, ProbeError> {
        let mut set = ProbeSet::default();
        let mut parts = Vec::new();
        let mut supplies = Vec::new();
        let mut without_terminals = Vec::new();
        for part in netlist.simulated_parts() {
            let mut measured = MeasuredPart {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                trace: part.trace.clone(),
                dissipated: Vec::new(),
                stored: Vec::new(),
                unknown: false,
                is_source: false,
            };
            for index in part.elements.clone() {
                let element = netlist.element_at(index);
                measured.is_source |= element
                    .name
                    .starts_with(['V', 'I', 'B', 'E', 'F', 'G', 'H']);
                match element_power(&mut set, netlist, &element)? {
                    ElementPower::Dissipated(terms) => {
                        if let [term @ PowerTerm::Branch { current, .. }] = terms.as_slice()
                            && element.name.starts_with('V')
                        {
                            supplies.push(MeasuredSupply {
                                element: element.name.to_string(),
                                instance: part.instance.clone(),
                                ref_name: part.ref_name.clone(),
                                current: *current,
                                power: term.clone(),
                            });
                        }
                        measured.dissipated.extend(terms);
                    }
                    ElementPower::Stored(term) => measured.stored.push(term),
                    ElementPower::NoTerminals => without_terminals.push(part.instance.clone()),
                    ElementPower::Unknown => measured.unknown = true,
                }
            }
            parts.push(measured);
        }
        let mut series = MeasuredSeries::default();
        for element in netlist.series_elements() {
            match element_power(&mut set, netlist, &element)? {
                ElementPower::Dissipated(terms) => series.dissipated.extend(terms),
                ElementPower::Stored(term) => series.stored.push(term),
                ElementPower::NoTerminals | ElementPower::Unknown => {
                    unreachable!("only `R` and `L` elements are in series with a pin")
                }
            }
        }
        if !without_terminals.is_empty() {
            without_terminals.dedup();
            return Err(ProbeError::PowerNotMeasured {
                parts: without_terminals,
            });
        }
        Ok(PowerBudget {
            probes: set.probes,
            parts,
            supplies,
            series,
            window: (Bound::Unbounded, Bound::Unbounded),
            tolerance: TOLERANCE,
            circuit_nodes: netlist.circuit_nodes().clone(),
        })
    }

    /// Takes the averages over `range` of the time, e.g. `1.0..2.0`, as [`Signal::window`]: whole
    /// periods after the start-up. Otherwise what charges the capacitors counts too, which is not
    /// in the average of a long run ([`PowerWarning::Stored`]).
    #[must_use]
    pub fn window(mut self, range: impl RangeBounds<f64>) -> Self {
        self.window = (range.start_bound().cloned(), range.end_bound().cloned());
        self
    }

    /// Gives the [warnings](PowerReport::warnings) from `fraction` of the supplied power, instead of
    /// 0.05 (5 %): for a single event, such as a start-up, which stores energy for good.
    ///
    /// # Panics
    /// If `fraction` is negative or not finite.
    #[track_caller]
    #[must_use]
    pub fn tolerance(mut self, fraction: f64) -> Self {
        assert!(
            fraction.is_finite() && fraction >= 0.0,
            "the tolerance of a power budget must be finite and not negative: {fraction}"
        );
        self.tolerance = fraction;
        self
    }

    /// Takes `part` as a supply, although it is not one of the sources of SPICE, such as the model of a
    /// battery or a solar cell as a subcircuit: no [`PowerWarning::Delivers`] about it.
    ///
    /// # Errors
    /// If `part`, given as in [`PowerReport::part`], is not a simulated part of the netlist.
    pub fn allow_delivery(mut self, part: impl PartRef) -> Result<Self, ProbeError> {
        let name = self.circuit_nodes.part_name(&part)?;
        let index = find_part(&self.parts, |part| &part.instance, name)?;
        self.parts[index].is_source = true;
        Ok(self)
    }

    /// The probes to record in the [`Tran`](crate::spice::analysis::Tran): the voltages of the nodes and
    /// the currents of the elements of all the parts.
    pub fn probes(&self) -> impl Iterator<Item = Probe> + '_ {
        self.probes.iter().cloned()
    }

    /// The budget of a transient analysis that recorded [`Self::probes`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the result is of a DC sweep, which has no time, lacks a probe, cannot
    /// be measured (see [`SweepResult::signal`]), or the window reaches out of it.
    pub fn report(&self, result: &SweepResult) -> Result<PowerReport, SimulationError> {
        if result.scale_kind() != SweepScale::Time {
            return Err(SimulationError::Analysis(
                "a power budget needs a transient analysis, not a DC sweep".into(),
            ));
        }
        let columns = (self.probes.iter())
            .map(|probe| result.get(probe))
            .collect::<Result<Vec<_>, _>>()?;
        let scale = result.scale();
        let signal = |values: Vec<f64>| -> Result<Signal, SimulationError> {
            Signal::new(scale.to_vec(), values)?.window(self.window)
        };
        let average = |terms: &[PowerTerm]| -> Result<f64, SimulationError> {
            if terms.is_empty() {
                return Ok(0.0);
            }
            let power = |point: usize| {
                let of_term = |term: &PowerTerm| term.power(|probe| columns[probe][point]);
                terms.iter().map(of_term).sum()
            };
            Ok(signal((0..scale.len()).map(power).collect())?.average())
        };

        let span = signal(vec![0.0; scale.len()])?;
        let duration = span.end() - span.start();
        let mut parts = Vec::new();
        for part in &self.parts {
            parts.push(PartPower {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                average: average(&part.dissipated)?,
                stored: average(&part.stored)?,
                share: 0.0,
                measured: !part.unknown,
                trace: part.trace.clone(),
            });
        }
        let supplied = (parts.iter()).map(|part| (-part.average).max(0.0)).sum();
        for part in &mut parts {
            part.share = share(part.average, supplied);
        }
        let mut supplies = Vec::new();
        for supply in &self.supplies {
            // The current of a source is the one into its positive pin.
            let average_current = -signal(columns[supply.current].to_vec())?.average();
            supplies.push(SupplyPower {
                element: supply.element.clone(),
                instance: supply.instance.clone(),
                ref_name: supply.ref_name.clone(),
                average_current,
                average_power: -average(std::slice::from_ref(&supply.power))?,
                charge: average_current * duration,
                duration,
            });
        }
        let mut report = PowerReport {
            start: span.start(),
            end: span.end(),
            supplied,
            parts,
            supplies,
            in_series: average(&self.series.dissipated)?,
            stored_in_series: average(&self.series.stored)?,
            warnings: Vec::new(),
            circuit_nodes: self.circuit_nodes.clone(),
        };
        report.warnings = self.warnings(&report);
        Ok(report)
    }

    fn warnings(&self, report: &PowerReport) -> Vec<PowerWarning> {
        let is_much = |watts: f64| watts.abs() > self.tolerance * report.supplied;
        let mut warnings = Vec::new();
        for (measured, part) in self.parts.iter().zip(&report.parts) {
            if !measured.is_source && part.average < 0.0 && is_much(part.average) {
                warnings.push(PowerWarning::Delivers {
                    instance: part.instance.clone(),
                    ref_name: part.ref_name.clone(),
                    watts: -part.average,
                    share: -part.share,
                });
            }
        }
        let (stored, unaccounted) = (report.stored(), report.unaccounted());
        if is_much(stored) {
            warnings.push(PowerWarning::Stored {
                watts: stored,
                share: share(stored, report.supplied),
            });
        }
        if is_much(unaccounted) {
            warnings.push(PowerWarning::Unaccounted {
                watts: unaccounted,
                share: share(unaccounted, report.supplied),
                parts: (report.unmeasured().map(|part| part.instance.clone())).collect(),
            });
        }
        warnings
    }
}

fn share(watts: f64, supplied: f64) -> f64 {
    if supplied > 0.0 {
        watts / supplied
    } else {
        0.0
    }
}

/// The index of the part at the instance path `name`.
fn find_part<T>(
    parts: &[T],
    instance: impl Fn(&T) -> &String,
    name: &str,
) -> Result<usize, ProbeError> {
    (parts.iter().position(|part| instance(part) == name)).ok_or_else(|| ProbeError::UnknownPart {
        name: name.to_string(),
        candidates: parts.iter().map(|part| instance(part).clone()).collect(),
    })
}

/// The average power of a part.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PartPower {
    /// The instance path of the part.
    pub instance: String,
    /// The reference designator.
    pub ref_name: String,
    /// The power it dissipates, in watts; negative if it delivers power. Of an IC it is what goes into
    /// its pins and does not come out.
    pub average: f64,
    /// The power into the energy that its capacitors and inductors (`C` and `L` elements) store, in watts:
    /// about 0 over whole periods.
    pub stored: f64,
    /// `average` as a fraction of [`PowerReport::supplied`].
    pub share: f64,
    /// Whether all its elements were measured. The power of transmission lines and XSPICE code models
    /// (`T`, `A` elements) is not known; it is in [`PowerReport::unaccounted`].
    pub measured: bool,
    /// Where the part was instantiated.
    pub trace: Trace,
}

/// The average power of the parts of a subcircuit ([`PowerReport::subcircuit`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SubcircuitPower {
    /// The power they dissipate together, in watts, less what they deliver.
    pub average: f64,
    /// `average` as a fraction of [`PowerReport::supplied`].
    pub share: f64,
    /// The number of parts.
    pub parts: usize,
}

/// What a voltage source delivers.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SupplyPower {
    element: String,
    /// The instance path of its part.
    pub instance: String,
    /// The reference designator.
    pub ref_name: String,
    /// The average current out of its positive pin, in amperes.
    pub average_current: f64,
    /// The average power it delivers, in watts.
    pub average_power: f64,
    /// The charge out of its positive pin within the window, in coulombs.
    pub charge: f64,
    /// The length of the window, in seconds.
    pub duration: f64,
}

impl SupplyPower {
    /// The average current if what happens in the window comes once in `period` seconds, and the
    /// supply delivers `sleep_amps` the rest of the time.
    ///
    /// A board that wakes once an hour needs no simulation of an hour: take a window from the
    /// wake-up until the capacitors are charged again, and the current of the sleep from another window.
    ///
    /// # Panics
    /// If `period` is shorter than the window, or a value is not finite.
    #[track_caller]
    pub fn average_current_every(&self, period: f64, sleep_amps: f64) -> f64 {
        assert!(
            period.is_finite() && period >= self.duration,
            "the period must be finite and not shorter than the window of {} s: {period}",
            self.duration
        );
        assert!(
            sleep_amps.is_finite(),
            "the current of the sleep must be finite: {sleep_amps}"
        );
        (self.charge + (period - self.duration) * sleep_amps) / period
    }
}

/// How many hours a battery of `capacity_ah` ampere hours (0.22 for one of 220 mAh) lasts at the average
/// current `amps`.
///
/// The self-discharge, and the capacity lost to the temperature, the cut-off voltage and pulses of
/// current, are not in it: give the capacity that is left of the nominal one.
///
/// ```
/// use cuprite_wire::spice::power::battery_life_hours;
///
/// let days = battery_life_hours(0.8 * 0.22, 200e-6) / 24.0;
/// assert!((days - 36.7).abs() < 0.1);
/// ```
///
/// # Panics
/// If a value is not finite and positive.
#[track_caller]
pub fn battery_life_hours(capacity_ah: f64, amps: f64) -> f64 {
    for (name, value) in [("capacity", capacity_ah), ("average current", amps)] {
        assert!(
            value.is_finite() && value > 0.0,
            "the {name} for the life of a battery must be finite and positive: {value}"
        );
    }
    capacity_ah / amps
}

/// Why the numbers of a [`PowerReport`] may not be those of the real circuit.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PowerWarning {
    /// The capacitors and inductors store or release much of the power, which they do not over whole
    /// periods: the window has the start-up in it, or is not a whole number of periods.
    Stored {
        /// The power, negative if released.
        watts: f64,
        /// It as a fraction of the supplied power.
        share: f64,
    },
    /// What the parts dissipate and store is not what the supplies deliver.
    Unaccounted {
        /// The difference.
        watts: f64,
        /// It as a fraction of the supplied power.
        share: f64,
        /// The parts whose power is not known ([`PartPower::measured`]).
        parts: Vec<String>,
    },
    /// A part that is no source delivers power, such as a device without a supply pin or a model of
    /// an op-amp that drives its output from nowhere: the supplies deliver less than on the real board.
    /// [`PowerBudget::allow_delivery`] silences it.
    Delivers {
        /// The instance path of the part.
        instance: String,
        /// The reference designator.
        ref_name: String,
        /// The power it delivers.
        watts: f64,
        /// It as a fraction of the supplied power.
        share: f64,
    },
}

impl fmt::Display for PowerWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PowerWarning::Stored { watts, share } => write!(
                f,
                "the capacitors and inductors {} {:.4} W, {:.0} % of the supplied power: take whole \
                 periods after the start-up (`PowerBudget::window`; `PowerBudget::tolerance` if this \
                 is intended)",
                if *watts > 0.0 { "store" } else { "release" },
                Sig(watts.abs()),
                share.abs() * 100.0
            ),
            PowerWarning::Unaccounted {
                watts,
                share,
                parts,
            } => {
                write!(
                    f,
                    "{:.4} W, {:.0} % of the supplied power, is not accounted for: ",
                    Sig(*watts),
                    share * 100.0
                )?;
                if parts.is_empty() {
                    f.write_str(
                        "it may go through resistances of the simulator (`rshunt`, `gmin`) or be \
                         an error of the simulation (`reltol`)",
                    )
                } else {
                    write!(f, "the power of {} is not known", parts.join(", "))
                }
            }
            PowerWarning::Delivers {
                instance,
                ref_name,
                watts,
                share,
            } => write!(
                f,
                "{ref_name} ({instance}) delivers {:.4} W, {:.0} % of the supplied power, but is no \
                 source: its model takes too little from its supply (a co-simulated device needs a \
                 supply pin; `PowerBudget::allow_delivery` if it is a supply)",
                Sig(*watts),
                share * 100.0
            ),
        }
    }
}

/// The result of a [`PowerBudget`]. Its `Display` is a table: what each supply delivers, the parts by
/// their power, the largest first, what is stored and not accounted for, and the warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerReport {
    start: f64,
    end: f64,
    supplied: f64,
    parts: Vec<PartPower>,
    supplies: Vec<SupplyPower>,
    in_series: f64,
    stored_in_series: f64,
    warnings: Vec<PowerWarning>,
    /// Not compared: two builds of the same circuit have different builders.
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

impl PowerReport {
    /// What the voltage source `source` delivers: the instantiated part (`&battery`), or its name
    /// ([`VoltageSourceRef`]).
    ///
    /// # Errors
    /// As [`SpiceDeck::current`](crate::spice::SpiceDeck::current).
    pub fn supply(&self, source: impl VoltageSourceRef) -> Result<&SupplyPower, ProbeError> {
        let name = self.circuit_nodes.part_name(&source)?;
        let mut found = self
            .supplies
            .iter()
            .filter(|supply| supply.instance == name || supply.element.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(supply), None) => Ok(supply),
            _ => Err(ProbeError::UnknownVoltageSource {
                name: name.to_string(),
                candidates: (self.supplies.iter())
                    .map(|supply| (supply.element.clone(), supply.instance.clone()))
                    .collect(),
            }),
        }
    }

    /// The power of `part`: the instantiated part (`&divider`), or its instance path ([`PartRef`]).
    ///
    /// # Errors
    /// If it is not a simulated part of the circuit.
    pub fn part(&self, part: impl PartRef) -> Result<&PartPower, ProbeError> {
        let name = self.circuit_nodes.part_name(&part)?;
        let index = find_part(&self.parts, |part| &part.instance, name)?;
        Ok(&self.parts[index])
    }

    /// The power of the parts in the subcircuit instance `path`, e.g. `"/sensor"`, and in the
    /// subcircuits inside it.
    ///
    /// # Errors
    /// [`ProbeError::UnknownPart`] if no simulated part is in it.
    ///
    /// # Panics
    /// If `path` does not start with `/`.
    #[track_caller]
    pub fn subcircuit(&self, path: &str) -> Result<SubcircuitPower, ProbeError> {
        let inside = (self.parts.iter())
            .filter(|part| part.instance != path && is_within(&part.instance, path));
        let (parts, average) = inside.fold((0, 0.0), |(n, sum), part| (n + 1, sum + part.average));
        if parts == 0 {
            return Err(ProbeError::UnknownPart {
                name: path.to_string(),
                candidates: (self.parts.iter())
                    .map(|part| part.instance.clone())
                    .collect(),
            });
        }
        Ok(SubcircuitPower {
            average,
            share: share(average, self.supplied),
            parts,
        })
    }

    /// The power of every part, sorted by the instance path.
    pub fn parts(&self) -> &[PartPower] {
        &self.parts
    }

    /// What every voltage source delivers. The current sources are only in [`Self::parts`].
    pub fn supplies(&self) -> &[SupplyPower] {
        &self.supplies
    }

    /// The power that all the parts delivering power (on average) deliver together, in watts.
    pub fn supplied(&self) -> f64 {
        self.supplied
    }

    /// The power into the energy stored in the capacitors and inductors, in watts: about 0 over whole
    /// periods. That inside subcircuit models is in the power of their parts.
    pub fn stored(&self) -> f64 {
        let in_parts: f64 = self.parts.iter().map(|part| part.stored).sum();
        in_parts + self.stored_in_series
    }

    /// The power that the resistances in series with pins ([`SpiceNetlist::with_series`]) dissipate together, in
    /// watts. It is in no part and no subcircuit.
    pub fn in_series(&self) -> f64 {
        self.in_series
    }

    /// The supplied power that is neither dissipated by a part or [in series](Self::in_series) with one nor
    /// stored, in watts: that of the parts
    /// whose power is not known ([`PartPower::measured`]), and the error of the simulation.
    pub fn unaccounted(&self) -> f64 {
        let dissipated: f64 = self.parts.iter().map(|part| part.average).sum();
        // Not a negation, which is -0 for 0.
        0.0 - (dissipated + self.in_series + self.stored())
    }

    /// What may be wrong with the numbers. Assert in the test that there is nothing.
    pub fn warnings(&self) -> &[PowerWarning] {
        &self.warnings
    }

    fn unmeasured(&self) -> impl Iterator<Item = &PartPower> {
        self.parts.iter().filter(|part| !part.measured)
    }
}

impl fmt::Display for PowerReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// The parts with less than this share are in one line.
        const SMALL: f64 = 1e-3;
        write!(
            f,
            "power: {:.4} W supplied on average from {:.4} s to {:.4} s",
            Sig(self.supplied),
            Sig(self.start),
            Sig(self.end)
        )?;
        let row = |f: &mut fmt::Formatter<'_>, watts: f64, name: &str| {
            let percent = share(watts, self.supplied) * 100.0;
            write!(
                f,
                "\n{:>11} W {percent:>6.1} %  {name}",
                format!("{:.4}", Sig(watts))
            )
        };
        let mut delivering: Vec<&PartPower> = (self.parts.iter())
            .filter(|part| part.average < 0.0)
            .collect();
        delivering.sort_by(|a, b| a.average.total_cmp(&b.average));
        let mut taking: Vec<&PartPower> = (self.parts.iter())
            .filter(|part| part.average >= 0.0)
            .collect();
        taking.sort_by(|a, b| b.average.total_cmp(&a.average));
        for (title, sign, parts) in [("supplies", -1.0, delivering), ("parts", 1.0, taking)] {
            write!(f, "\n{title}:")?;
            let mut small = 0;
            let mut small_watts = 0.0;
            for part in parts {
                if part.share.abs() < SMALL {
                    small += 1;
                    small_watts += part.average;
                    continue;
                }
                let mut name = format!("{} ({})", part.ref_name, part.instance);
                let mut supplies = (self.supplies.iter()).filter(|s| s.instance == part.instance);
                if let (Some(supply), None) = (supplies.next(), supplies.next()) {
                    let amps = sign * -supply.average_current;
                    name = format!("{name}, {:.4} A", Sig(amps));
                }
                row(f, sign * part.average, &name)?;
            }
            if small > 0 {
                let plural = if small == 1 { "part" } else { "parts" };
                let name = format!("{small} {plural} below 0.1 % each");
                row(f, sign * small_watts, &name)?;
            }
        }
        f.write_str("\nbalance:")?;
        if self.in_series != 0.0 {
            row(f, self.in_series, "in the resistances in series with pins")?;
        }
        row(f, self.stored(), "stored in capacitors and inductors")?;
        row(f, self.unaccounted(), "not accounted for")?;
        let unmeasured: Vec<String> = (self.unmeasured())
            .map(|part| format!("{} ({})", part.ref_name, part.instance))
            .collect();
        if !unmeasured.is_empty() {
            write!(f, "\nnot measured: {}", unmeasured.join(", "))?;
        }
        for warning in &self.warnings {
            write!(f, "\nwarning: {warning}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
