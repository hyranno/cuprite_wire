//! Ratings of parts and the check of their stress in a simulation (derating).
//!
//! A part is given [`Ratings`] (its maximum power, voltage, current and RMS current) by its type
//! (the parts of [`basic`](crate::basic) have typical ones) or with
//! [`PartExt::with_ratings`](crate::parts::PartExt::with_ratings). A [`StressCheck`] gives the
//! probes to record in a [`Tran`] or an [`Op`], and compares what they recorded with the ratings,
//! times a derating factor, in a [`StressReport`]:
//!
//! ```no_run
//! # use cuprite_wire::spice::{SpiceNetlist, analysis::Tran, stress::StressCheck};
//! # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
//! let deck = netlist.deck();
//! let check = StressCheck::new(deck.netlist())?.derating(0.5);
//! let tran = Tran::new(1e-6, 10e-3).probes(check.probes());
//! let sim = deck.analysis(&tran).run()?;
//! let report = check.report(&sim.result(&tran)?)?;
//! assert!(report.passed(), "{report}");
//! # Ok(()) }
//! ```
//!
//! See the guide [Verifying a Circuit in Tests](https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md).
//!
//! [`Tran`]: crate::spice::analysis::Tran
//! [`Op`]: crate::spice::analysis::Op

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::{Bound, RangeBounds},
    sync::Arc,
};

use crate::{
    spice::{
        GROUND, SimulationError, SpiceNetlist,
        analysis::{OpResult, PartRef, Probe, ProbeError, SweepResult, SweepScale},
        measure::Signal,
        netlist::{CircuitNodes, SimulatedElement, SimulatedPart},
        terminals::DEVICES,
        value::Sig,
    },
    trace::Trace,
    uncompared::Uncompared,
};

/// A quantity of a part that has a rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Quantity {
    /// The power the part dissipates, in watts: of its resistors (`R` elements) and diodes (`D`),
    /// and the power into the terminals of its transistors (`Q`, `M`, `J`, `Z`), switches (`S`)
    /// and subcircuits (`X`). It is compared on average over the window of a transient analysis,
    /// and at its peak over a DC sweep, where each point is a steady state. The peak at the
    /// terminals includes the power that charges the capacitances of the element.
    Power,
    /// The voltage across the part, in volts: the highest voltage of its pins minus the lowest (the
    /// voltage between the pins of a two-pin part, the supply span of an IC), compared at its peak. The
    /// pins that its model leaves out count too, if their nets are simulated.
    Voltage,
    /// The current through the part, in amperes: the largest magnitude of the current of its
    /// elements (`R`, `C`, `L` or `D`) and of the terminals of its transistors (`Q`, `M`, `J`,
    /// `Z`), switches (`S`) and subcircuits (`X`), compared at its peak.
    Current,
    /// The RMS current through the part, in amperes: the largest RMS current of its elements or
    /// their terminals, as for [`Quantity::Current`], over the window of a transient analysis, for
    /// a rating that is a matter of heat, such as the ripple current of a capacitor or the
    /// continuous current of an inductor. Over a DC sweep, where each point is a steady state, it
    /// is compared at its peak.
    RmsCurrent,
}

impl Quantity {
    /// The quantities, in order.
    pub const ALL: &'static [Quantity] = &[
        Quantity::Power,
        Quantity::Voltage,
        Quantity::Current,
        Quantity::RmsCurrent,
    ];

    /// The unit: `W`, `V` or `A`.
    pub fn unit(self) -> &'static str {
        match self {
            Quantity::Power => "W",
            Quantity::Voltage => "V",
            Quantity::Current | Quantity::RmsCurrent => "A",
        }
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Quantity::Power => "power",
            Quantity::Voltage => "voltage",
            Quantity::Current => "current",
            Quantity::RmsCurrent => "RMS current",
        })
    }
}

/// The maximum ratings of a part: power, voltage, current and RMS current, each optional.
///
/// ```
/// use cuprite_wire::spice::stress::{Quantity, Ratings};
///
/// // A 0805 resistor: 1/8 W, 150 V.
/// let ratings = Ratings::new().power(0.125).voltage(150.0);
/// assert_eq!(ratings.get(Quantity::Power), Some(0.125));
/// assert_eq!(ratings.get(Quantity::Current), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Ratings {
    power: Option<f64>,
    voltage: Option<f64>,
    current: Option<f64>,
    rms_current: Option<f64>,
}

// The numbers are checked to be finite.
impl Eq for Ratings {}

impl Ratings {
    /// No ratings.
    pub fn new() -> Self {
        Self::default()
    }

    /// With the maximum power `watts` ([`Quantity::Power`]).
    ///
    /// # Panics
    /// If `watts` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn power(self, watts: f64) -> Self {
        self.with(Quantity::Power, watts)
    }

    /// With the maximum voltage `volts` ([`Quantity::Voltage`]).
    ///
    /// # Panics
    /// If `volts` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn voltage(self, volts: f64) -> Self {
        self.with(Quantity::Voltage, volts)
    }

    /// With the maximum current `amperes`, at its peak ([`Quantity::Current`]).
    ///
    /// # Panics
    /// If `amperes` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn current(self, amperes: f64) -> Self {
        self.with(Quantity::Current, amperes)
    }

    /// With the maximum RMS current `amperes` ([`Quantity::RmsCurrent`]).
    ///
    /// # Panics
    /// If `amperes` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn rms_current(self, amperes: f64) -> Self {
        self.with(Quantity::RmsCurrent, amperes)
    }

    /// With the rating `value` of `quantity`.
    ///
    /// # Panics
    /// If `value` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn with(mut self, quantity: Quantity, value: f64) -> Self {
        assert!(
            value.is_finite() && value > 0.0,
            "a rating must be finite and positive: {quantity} {value}"
        );
        *self.slot(quantity) = Some(value);
        self
    }

    /// The rating of `quantity`, if any.
    pub fn get(&self, quantity: Quantity) -> Option<f64> {
        match quantity {
            Quantity::Power => self.power,
            Quantity::Voltage => self.voltage,
            Quantity::Current => self.current,
            Quantity::RmsCurrent => self.rms_current,
        }
    }

    /// Whether there is no rating.
    pub fn is_empty(&self) -> bool {
        Quantity::ALL.iter().all(|&q| self.get(q).is_none())
    }

    /// These ratings with those of `other` replacing them.
    #[must_use]
    pub fn merged(mut self, other: Ratings) -> Self {
        for &quantity in Quantity::ALL {
            if let Some(value) = other.get(quantity) {
                *self.slot(quantity) = Some(value);
            }
        }
        self
    }

    /// These ratings without those of the quantities that `other` has a rating of.
    pub(crate) fn without(mut self, other: &Ratings) -> Self {
        for (quantity, _) in other.iter() {
            *self.slot(quantity) = None;
        }
        self
    }

    fn slot(&mut self, quantity: Quantity) -> &mut Option<f64> {
        match quantity {
            Quantity::Power => &mut self.power,
            Quantity::Voltage => &mut self.voltage,
            Quantity::Current => &mut self.current,
            Quantity::RmsCurrent => &mut self.rms_current,
        }
    }

    /// Whether a rating needs the currents of the elements.
    pub(crate) fn needs_current(&self) -> bool {
        self.iter().any(|(quantity, _)| match quantity {
            Quantity::Power | Quantity::Current | Quantity::RmsCurrent => true,
            Quantity::Voltage => false,
        })
    }

    /// The ratings given, in order.
    fn iter(&self) -> impl Iterator<Item = (Quantity, f64)> + '_ {
        Quantity::ALL
            .iter()
            .filter_map(|&q| self.get(q).map(|value| (q, value)))
    }
}

impl fmt::Display for Ratings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("no ratings");
        }
        for (i, (quantity, value)) in self.iter().enumerate() {
            let separator = if i == 0 { "" } else { ", " };
            write!(f, "{separator}{value} {}", quantity.unit())?;
            if quantity == Quantity::RmsCurrent {
                f.write_str(" RMS")?;
            }
        }
        Ok(())
    }
}

/// The devices whose elements have `quantity` themselves, besides those measured at their terminals
/// ([`DEVICES`]). `None` if every element has it.
fn measured_devices(quantity: Quantity) -> Option<&'static [char]> {
    match quantity {
        Quantity::Power => Some(&['R', 'D']),
        Quantity::Current | Quantity::RmsCurrent => Some(&['R', 'C', 'L', 'D']),
        Quantity::Voltage => None,
    }
}

/// The first of `devices` whose elements do not have `quantity`.
fn unmeasured(quantity: Quantity, mut devices: impl Iterator<Item = char>) -> Option<char> {
    let accepted = measured_devices(quantity)?;
    devices.find(|d| !accepted.contains(d) && !DEVICES.contains(d))
}

/// The ratings of `ratings` whose quantities the elements of the devices `devices` have, and the
/// quantities of the others.
pub(crate) fn split_measured(
    ratings: &Ratings,
    devices: impl Iterator<Item = char> + Clone,
) -> (Ratings, Vec<Quantity>) {
    let mut measured = Ratings::new();
    let mut others = Vec::new();
    for (quantity, value) in ratings.iter() {
        if unmeasured(quantity, devices.clone()).is_none() {
            measured = measured.with(quantity, value);
        } else {
            others.push(quantity);
        }
    }
    (measured, others)
}

/// Checks that the elements of the devices `devices` have the quantities of `ratings`; the reason
/// otherwise.
pub(crate) fn check_ratings(
    ratings: &Ratings,
    devices: impl Iterator<Item = char> + Clone,
) -> Result<(), String> {
    for (quantity, _) in ratings.iter() {
        let Some(device) = unmeasured(quantity, devices.clone()) else {
            continue;
        };
        let article = match quantity {
            Quantity::RmsCurrent => "an",
            _ => "a",
        };
        let accepted = measured_devices(quantity).unwrap_or_default();
        let names: Vec<String> = (accepted.iter().chain(&DEVICES))
            .map(char::to_string)
            .collect();
        let (last, others) = names.split_last().expect("there are devices");
        return Err(format!(
            "{article} {quantity} rating needs {} or {last} elements, not {device}",
            others.join(", ")
        ));
    }
    Ok(())
}

/// The records of a node voltage: the index of its probe, or `None` for the ground.
pub(super) type NodeProbe = Option<usize>;

/// What is recorded for a power term of a part.
#[derive(Debug, Clone)]
pub(super) enum PowerTerm {
    /// The power of a resistor, `@r[p]`.
    Resistor(usize),
    /// The current of an element from its first node to its second (`@d[id]` of a diode), times the
    /// voltage between them.
    Branch {
        current: usize,
        nodes: [NodeProbe; 2],
    },
    /// The current into a terminal times its voltage.
    Terminal { current: usize, node: usize },
}

impl PowerTerm {
    /// The power, from the recorded `value(probe)`.
    pub(super) fn power(&self, value: impl Fn(usize) -> f64) -> f64 {
        let node = |node: NodeProbe| node.map_or(0.0, &value);
        match *self {
            PowerTerm::Resistor(p) => value(p),
            PowerTerm::Branch { current, nodes } => {
                value(current) * (node(nodes[0]) - node(nodes[1]))
            }
            PowerTerm::Terminal { current, node } => value(current) * value(node),
        }
    }
}

/// What is recorded for a part with ratings.
#[derive(Debug, Clone)]
struct CheckedPart {
    instance: String,
    ref_name: String,
    trace: Trace,
    ratings: Ratings,
    /// The nodes of the elements and of the pins that they do not have, for the voltage.
    nodes: Vec<NodeProbe>,
    power: Vec<PowerTerm>,
    /// The currents of the elements, or of their terminals.
    currents: Vec<usize>,
}

/// A part without ratings, which a [`StressCheck`] does not check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnratedPart {
    /// The instance path of the part
    /// ([`Component::instance_path`](crate::netlist::Component::instance_path)).
    pub instance: String,
    /// The reference designator.
    pub ref_name: String,
    /// Where the part was instantiated.
    pub trace: Trace,
}

/// The check of the parts of a netlist against their [`Ratings`]: the probes to record, and the
/// [`StressReport`] of a result. See the [module](self) documentation.
#[derive(Debug, Clone)]
pub struct StressCheck {
    probes: Vec<Probe>,
    parts: Vec<CheckedPart>,
    unrated: Vec<UnratedPart>,
    left_out: usize,
    /// The number of ratings left out of each quantity.
    left_out_quantities: BTreeMap<Quantity, usize>,
    derating: f64,
    window: (Bound<f64>, Bound<f64>),
    /// To find a part given to [`StressReport::get`].
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

/// The probes of a check, each recorded once.
#[derive(Default)]
pub(super) struct ProbeSet {
    pub(super) probes: Vec<Probe>,
    index: BTreeMap<String, usize>,
}

impl ProbeSet {
    fn add(&mut self, probe: Probe) -> usize {
        let next = self.probes.len();
        let index = *self
            .index
            .entry(probe.expression().to_string())
            .or_insert(next);
        if index == next {
            self.probes.push(probe);
        }
        index
    }

    /// Adds the voltage of `node`, a node of `netlist`.
    fn add_node(&mut self, netlist: &SpiceNetlist, node: &str) -> Result<NodeProbe, ProbeError> {
        if node == GROUND {
            Ok(None)
        } else if node.contains('$') {
            Err(ProbeError::UnsupportedNode {
                net: netlist.net_of_node(node).unwrap_or(node).to_string(),
                node: node.to_string(),
            })
        } else {
            Ok(Some(self.add(Probe::node_voltage(node))))
        }
    }
}

/// The nodes to record for the voltage of `part` ([`CheckedPart::nodes`]).
fn voltage_nodes(
    set: &mut ProbeSet,
    netlist: &SpiceNetlist,
    part: &SimulatedPart,
    elements: &[SimulatedElement<'_>],
) -> Result<Vec<NodeProbe>, ProbeError> {
    let names: BTreeSet<&str> = (elements.iter())
        .flat_map(|element| element.nodes)
        .chain(&part.unmodeled_nodes)
        .map(String::as_str)
        .collect();
    (names.into_iter())
        .map(|name| set.add_node(netlist, name))
        .collect()
}

/// What to record for the power of an element.
pub(super) enum ElementPower {
    /// The power it dissipates, or delivers if negative.
    Dissipated(Vec<PowerTerm>),
    /// The power into the energy a capacitor or an inductor stores.
    Stored(PowerTerm),
    /// Nothing: it is of a device that has to be measured at its terminals, and is not.
    NoTerminals,
    /// Nothing: ngspice does not tell the current of such an element.
    Unknown,
}

/// What to record for the power of `element`.
pub(super) fn element_power(
    set: &mut ProbeSet,
    netlist: &SpiceNetlist,
    element: &SimulatedElement<'_>,
) -> Result<ElementPower, ProbeError> {
    if !element.terminals.is_empty() {
        let mut terms = Vec::new();
        for terminal in element.terminals {
            // A current into the ground carries no power.
            if let Some(node) = set.add_node(netlist, &terminal.net)? {
                let current = set.add(Probe::source_current(&terminal.source));
                terms.push(PowerTerm::Terminal { current, node });
            }
        }
        return Ok(ElementPower::Dissipated(terms));
    }
    // The name starts with the letter of the device.
    let device = element.name.chars().next().map(|c| c.to_ascii_uppercase());
    let parameter = |parameter| Probe::device_parameter(element.name, parameter);
    let current = match device {
        Some('R') => {
            let power = set.add(parameter("p"));
            return Ok(ElementPower::Dissipated(vec![PowerTerm::Resistor(power)]));
        }
        // `@d[p]` of a diode is infinite, and `@i[p]` and `@i[c]` of a source with a waveform are 0
        // (ngspice 44.2).
        Some('D') => parameter("id"),
        Some('I') => parameter("current"),
        Some('V') => Probe::source_current(element.name),
        Some('B' | 'E' | 'F' | 'G' | 'H' | 'W' | 'C' | 'L') => parameter("i"),
        Some(device) if DEVICES.contains(&device) => return Ok(ElementPower::NoTerminals),
        _ => return Ok(ElementPower::Unknown),
    };
    let [from, to, ..] = element.nodes else {
        return Ok(ElementPower::Unknown);
    };
    let term = PowerTerm::Branch {
        current: set.add(current),
        nodes: [set.add_node(netlist, from)?, set.add_node(netlist, to)?],
    };
    Ok(if matches!(device, Some('C' | 'L')) {
        ElementPower::Stored(term)
    } else {
        ElementPower::Dissipated(vec![term])
    })
}

/// What to record for the power of `elements` ([`CheckedPart::power`]), which have one
/// ([`check_ratings`]).
fn power_terms(
    set: &mut ProbeSet,
    netlist: &SpiceNetlist,
    elements: &[SimulatedElement<'_>],
) -> Result<Vec<PowerTerm>, ProbeError> {
    let mut terms = Vec::new();
    for element in elements {
        if let ElementPower::Dissipated(power) = element_power(set, netlist, element)? {
            terms.extend(power);
        }
    }
    Ok(terms)
}

/// The currents to record of `elements` ([`CheckedPart::currents`]).
fn element_currents(set: &mut ProbeSet, elements: &[SimulatedElement<'_>]) -> Vec<usize> {
    let mut currents = Vec::new();
    for element in elements {
        if element.terminals.is_empty() {
            let parameter = if is_diode(element) { "id" } else { "i" };
            currents.push(set.add(Probe::device_parameter(element.name, parameter)));
        } else {
            let sources = element.terminals.iter().map(|terminal| &terminal.source);
            currents.extend(sources.map(|source| set.add(Probe::source_current(source))));
        }
    }
    currents
}

fn is_diode(element: &SimulatedElement<'_>) -> bool {
    element.name.starts_with(['D', 'd'])
}

impl StressCheck {
    /// The check of the parts of `netlist` with ratings, without derating (the factor 1).
    ///
    /// # Errors
    /// [`ProbeError::UnsupportedNode`] if a part with ratings has a node ngspice cannot refer to
    /// in a command (a node with `$`).
    pub fn new(netlist: &SpiceNetlist) -> Result<Self, ProbeError> {
        Self::of_parts(netlist, netlist.simulated_parts().iter(), 0)
    }

    /// The check of only the parts whose instance path `select` accepts, otherwise as
    /// [`Self::new`]: to leave out the parts of the test bench, to record less, or to give groups
    /// of parts a [`derating`](Self::derating) or a [`window`](Self::window) of their own. The
    /// report says how many parts were left out ([`StressReport::left_out`]).
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceNetlist, stress::StressCheck};
    /// use cuprite_wire::naming::is_within;
    ///
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let check = StressCheck::for_parts(&netlist, |part| is_within(part, "/amp"))?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// [`ProbeError::UnsupportedNode`] as [`Self::new`], for the selected parts.
    ///
    /// # Panics
    /// If `select` accepts none of the simulated parts, as a misspelled path would make a check
    /// that always passes.
    #[track_caller]
    pub fn for_parts(
        netlist: &SpiceNetlist,
        mut select: impl FnMut(&str) -> bool,
    ) -> Result<Self, ProbeError> {
        let all = netlist.simulated_parts();
        let selected: Vec<&SimulatedPart> =
            all.iter().filter(|part| select(&part.instance)).collect();
        assert!(
            !selected.is_empty(),
            "no part is selected for the stress check; the simulated parts are {}",
            all.iter()
                .map(|part| part.instance.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let left_out = all.len() - selected.len();
        Self::of_parts(netlist, selected.into_iter(), left_out)
    }

    /// The check of `selected`, the parts of `netlist` without `left_out` of them.
    fn of_parts<'a>(
        netlist: &SpiceNetlist,
        selected: impl Iterator<Item = &'a SimulatedPart>,
        left_out: usize,
    ) -> Result<Self, ProbeError> {
        let mut set = ProbeSet::default();
        let mut parts = Vec::new();
        let mut unrated = Vec::new();
        for part in selected {
            if part.ratings.is_empty() {
                unrated.push(UnratedPart {
                    instance: part.instance.clone(),
                    ref_name: part.ref_name.clone(),
                    trace: part.trace.clone(),
                });
                continue;
            }
            let elements: Vec<SimulatedElement<'_>> = (part.elements.clone())
                .map(|i| netlist.element_at(i))
                .collect();
            let is_rated = |quantity| part.ratings.get(quantity).is_some();
            let mut checked = CheckedPart {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                trace: part.trace.clone(),
                ratings: part.ratings,
                nodes: Vec::new(),
                power: Vec::new(),
                currents: Vec::new(),
            };
            if is_rated(Quantity::Voltage) {
                checked.nodes = voltage_nodes(&mut set, netlist, part, &elements)?;
            }
            if is_rated(Quantity::Power) {
                checked.power = power_terms(&mut set, netlist, &elements)?;
            }
            if is_rated(Quantity::Current) || is_rated(Quantity::RmsCurrent) {
                checked.currents = element_currents(&mut set, &elements);
            }
            parts.push(checked);
        }
        Ok(StressCheck {
            probes: set.probes,
            parts,
            unrated,
            left_out,
            left_out_quantities: BTreeMap::new(),
            derating: 1.0,
            window: (Bound::Unbounded, Bound::Unbounded),
            circuit_nodes: netlist.circuit_nodes().clone(),
        })
    }

    /// Checks only the quantities `select` accepts, e.g. without the RMS current over the short
    /// window of an inrush, which is not the continuous current that the rating is about. With
    /// [`Self::for_parts`], it gives one quantity of a part a [`derating`](Self::derating) of its
    /// own. The check and its report say how many ratings were left out
    /// ([`Self::left_out_quantities`]), and their probes are not recorded.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceNetlist, stress::{Quantity, StressCheck}};
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let inrush = StressCheck::new(&netlist)?.for_quantities(|q| q != Quantity::RmsCurrent);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    /// If no part has a rating of the quantities left, as the check would always pass.
    #[track_caller]
    #[must_use]
    pub fn for_quantities(mut self, mut select: impl FnMut(Quantity) -> bool) -> Self {
        let selected: Vec<Quantity> = (Quantity::ALL.iter().copied())
            .filter(|&quantity| select(quantity))
            .collect();
        let rated: BTreeSet<Quantity> = (self.parts.iter())
            .flat_map(|part| part.ratings.iter().map(|(quantity, _)| quantity))
            .collect();
        assert!(
            selected.iter().any(|quantity| rated.contains(quantity)),
            "no rating is selected for the stress check; the quantities with a rating are: {}",
            rated
                .iter()
                .map(Quantity::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut set = ProbeSet::default();
        for part in &mut self.parts {
            let mut ratings = Ratings::new();
            for (quantity, rating) in part.ratings.iter() {
                if selected.contains(&quantity) {
                    ratings = ratings.with(quantity, rating);
                } else {
                    *self.left_out_quantities.entry(quantity).or_default() += 1;
                }
            }
            part.ratings = ratings;
            part.retain_rated();
            for probe in part.probes_mut() {
                *probe = set.add(self.probes[*probe].clone());
            }
        }
        self.probes = set.probes;
        self
    }

    /// Compares the quantities with `factor` times the ratings, e.g. 0.5 to use at most half of
    /// each rating.
    ///
    /// # Panics
    /// If `factor` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn derating(mut self, factor: f64) -> Self {
        assert!(
            factor.is_finite() && factor > 0.0,
            "the derating factor must be finite and positive: {factor}"
        );
        self.derating = factor;
        self
    }

    /// Checks only the part `range` of a [`Tran`](crate::spice::analysis::Tran) (or a
    /// [`Dc`](crate::spice::analysis::Dc) sweep), e.g. `1e-3..` to leave out the start-up, as
    /// [`Signal::window`]. An operating point has no window.
    #[must_use]
    pub fn window(mut self, range: impl RangeBounds<f64>) -> Self {
        self.window = (range.start_bound().cloned(), range.end_bound().cloned());
        self
    }

    /// The probes to record in the analysis: the voltages of the nodes of the parts, and the
    /// power and the current of their elements (device parameters, see
    /// [`SpiceDeck::device_parameter`](crate::spice::SpiceDeck::device_parameter), or the currents
    /// of the 0 V sources that the netlist has at the terminals of transistors, switches and
    /// subcircuits with such a rating).
    pub fn probes(&self) -> impl Iterator<Item = Probe> + '_ {
        self.probes.iter().cloned()
    }

    /// The parts without ratings, which are not checked, sorted by the instance path. Those left
    /// out by [`Self::for_parts`] are not among them.
    pub fn unrated(&self) -> &[UnratedPart] {
        &self.unrated
    }

    /// The number of simulated parts, with or without ratings, left out by [`Self::for_parts`].
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// The quantities left out by [`Self::for_quantities`], each with the number of parts that have
    /// a rating of it. Parts left out by [`Self::for_parts`] do not count.
    pub fn left_out_quantities(&self) -> impl Iterator<Item = (Quantity, usize)> + '_ {
        self.left_out_quantities.iter().map(|(&q, &n)| (q, n))
    }

    /// The report of a transient analysis or a DC sweep that recorded [`Self::probes`]: the peak
    /// voltage and current in the window, and the average power and the RMS current of a transient
    /// analysis or their peaks over a DC sweep.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the result lacks a probe, cannot be measured (see
    /// [`SweepResult::signal`]), or the window reaches out of it.
    pub fn report(&self, result: &SweepResult) -> Result<StressReport, SimulationError> {
        let columns = self
            .probes
            .iter()
            .map(|probe| result.get(probe))
            .collect::<Result<Vec<_>, _>>()?;
        let scale = result.scale();
        let signal = |values: Vec<f64>| -> Result<Signal, SimulationError> {
            Signal::new(scale.to_vec(), values)?.window(self.window)
        };
        let mut items = Vec::new();
        for part in &self.parts {
            for (quantity, rating) in part.ratings.iter() {
                let series = part.series(quantity, scale.len(), |i, point| columns[i][point]);
                let series = signal(series)?;
                let peak = series.max();
                let value = match (quantity, result.scale_kind()) {
                    (Quantity::Power, SweepScale::Time) => series.average(),
                    // Of each element with its sign: between two points, the magnitude of a
                    // current that changes its sign is not linear.
                    (Quantity::RmsCurrent, SweepScale::Time) => {
                        let mut largest = 0.0_f64;
                        for &i in &part.currents {
                            largest = largest.max(signal(columns[i].to_vec())?.rms());
                        }
                        largest
                    }
                    // Each point of a DC sweep is a steady state that can last.
                    (Quantity::Power | Quantity::RmsCurrent, SweepScale::SourceValue)
                    | (Quantity::Voltage | Quantity::Current, _) => peak.value,
                };
                let at = Some((peak.at, result.scale_kind()));
                let mut item = self.item(part, quantity, rating, value, peak.value, at);
                let is_peak = matches!(quantity, Quantity::Voltage | Quantity::Current);
                if is_peak && result.starts_with_uic() && series.scale().first() == scale.first() {
                    item.initial_jump_end = initial_jump_end(&series, item.limit);
                }
                items.push(item);
            }
        }
        Ok(self.finish(items))
    }

    /// The report of an operating point that recorded [`Self::probes`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the result lacks a probe.
    pub fn report_op(&self, result: &OpResult) -> Result<StressReport, SimulationError> {
        let values = self
            .probes
            .iter()
            .map(|probe| result.get(probe))
            .collect::<Result<Vec<_>, _>>()?;
        let mut items = Vec::new();
        for part in &self.parts {
            for (quantity, rating) in part.ratings.iter() {
                let value = part.series(quantity, 1, |i, _| values[i])[0];
                items.push(self.item(part, quantity, rating, value, value, None));
            }
        }
        Ok(self.finish(items))
    }

    fn item(
        &self,
        part: &CheckedPart,
        quantity: Quantity,
        rating: f64,
        value: f64,
        peak: f64,
        peak_at: Option<(f64, SweepScale)>,
    ) -> StressItem {
        StressItem {
            instance: part.instance.clone(),
            ref_name: part.ref_name.clone(),
            quantity,
            value,
            peak,
            peak_at: peak_at.map(|(at, _)| at),
            scale_kind: peak_at.map(|(_, kind)| kind),
            rating,
            limit: rating * self.derating,
            initial_jump_end: None,
            trace: part.trace.clone(),
        }
    }

    fn finish(&self, items: Vec<StressItem>) -> StressReport {
        StressReport {
            items,
            unrated: self.unrated.clone(),
            left_out: self.left_out,
            left_out_quantities: self.left_out_quantities.clone(),
            derating: self.derating,
            circuit_nodes: self.circuit_nodes.clone(),
        }
    }
}

impl CheckedPart {
    /// Forgets what is recorded only for quantities without a rating.
    fn retain_rated(&mut self) {
        let rated = |quantity| self.ratings.get(quantity).is_some();
        if !rated(Quantity::Voltage) {
            self.nodes.clear();
        }
        if !rated(Quantity::Power) {
            self.power.clear();
        }
        if !rated(Quantity::Current) && !rated(Quantity::RmsCurrent) {
            self.currents.clear();
        }
    }

    /// The indices of the probes of the part.
    fn probes_mut(&mut self) -> impl Iterator<Item = &mut usize> {
        let power = self.power.iter_mut().flat_map(|term| match term {
            PowerTerm::Resistor(power) => [Some(power), None, None],
            PowerTerm::Branch { current, nodes } => {
                let [from, to] = nodes;
                [Some(current), from.as_mut(), to.as_mut()]
            }
            PowerTerm::Terminal { current, node } => [Some(current), Some(node), None],
        });
        (self.nodes.iter_mut().flatten())
            .chain(power.flatten())
            .chain(&mut self.currents)
    }

    /// The values of `quantity` at the `len` points, from the recorded `value(probe, point)`.
    fn series(
        &self,
        quantity: Quantity,
        len: usize,
        value: impl Fn(usize, usize) -> f64,
    ) -> Vec<f64> {
        let node = |node: NodeProbe, point| node.map_or(0.0, |i| value(i, point));
        (0..len)
            .map(|point| match quantity {
                Quantity::Voltage => {
                    let voltages = self.nodes.iter().map(|&n| node(n, point));
                    let (low, high) = voltages
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
                            (l.min(v), h.max(v))
                        });
                    if high >= low { high - low } else { 0.0 }
                }
                Quantity::Power => self
                    .power
                    .iter()
                    .map(|term| term.power(|probe| value(probe, point)))
                    .sum(),
                // The report takes the RMS over the points.
                Quantity::Current | Quantity::RmsCurrent => self
                    .currents
                    .iter()
                    .map(|&i| value(i, point).abs())
                    .fold(0.0, f64::max),
            })
            .collect()
    }
}

/// The time of the first point of `series` within `limit`, if only a few points before it, at the
/// start and in a small part of the whole time, are over it.
///
/// ngspice starts with a small fraction of its time step and at most doubles it from point to point,
/// so a jump that decays at once still has several points.
fn initial_jump_end(series: &Signal, limit: f64) -> Option<f64> {
    const MAX_POINTS: usize = 10;
    const MAX_FRACTION: f64 = 0.01;
    let (scale, values) = (series.scale(), series.values());
    let count = values.iter().take_while(|&&value| value > limit).count();
    let end = *scale.get(count)?;
    let is_short = end - scale[0] <= MAX_FRACTION * (scale.last()? - scale[0]);
    let stays_within = values[count..].iter().all(|&value| value <= limit);
    ((1..=MAX_POINTS).contains(&count) && is_short && stays_within).then_some(end)
}

/// A quantity of a part compared with its rating.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StressItem {
    /// The instance path of the part.
    pub instance: String,
    /// The reference designator.
    pub ref_name: String,
    /// The quantity.
    pub quantity: Quantity,
    /// The value compared with the limit: the average of the power and the RMS of
    /// [`Quantity::RmsCurrent`] over a transient analysis, the peak otherwise.
    pub value: f64,
    /// The highest value (of an RMS current, the highest magnitude of the current).
    pub peak: f64,
    /// Where the highest value is on the scale (the time, or the swept value of a DC sweep),
    /// `None` for an operating point.
    pub peak_at: Option<f64>,
    /// What `peak_at` is.
    scale_kind: Option<SweepScale>,
    /// The rating.
    pub rating: f64,
    /// The rating times the derating factor.
    pub limit: f64,
    /// If the peak is over the limit only at the first points of an analysis with `uic`, the time
    /// of the first point within it ([`initial_jump_end`]).
    initial_jump_end: Option<f64>,
    /// Where the part was instantiated.
    pub trace: Trace,
}

impl StressItem {
    /// Whether the value is within the limit.
    pub fn passed(&self) -> bool {
        self.value <= self.limit
    }

    /// The value as a fraction of the rating (1.0 at the rating).
    pub fn ratio(&self) -> f64 {
        self.value / self.rating
    }
}

impl fmt::Display for StressItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unit = self.quantity.unit();
        let how = match (self.quantity, self.scale_kind) {
            (Quantity::Power, Some(SweepScale::Time)) => " on average",
            _ => "",
        };
        write!(
            f,
            "{} ({}): {} {:.4} {unit}{how} is {:.0} % of the rating {} {unit}",
            self.ref_name,
            self.instance,
            self.quantity,
            Sig(self.value),
            self.ratio() * 100.0,
            self.rating,
        )?;
        if let Some(at) = self.peak_at {
            let (peak, at) = (Sig(self.peak), Sig(at));
            if self.scale_kind == Some(SweepScale::SourceValue) {
                write!(f, " (peak {peak:.4} {unit} at the swept value {at:.4})")?;
            } else {
                write!(f, " (peak {peak:.4} {unit} at {at:.4} s)")?;
            }
        }
        if self.limit != self.rating {
            write!(f, ", limit {:.4} {unit}", Sig(self.limit))?;
        }
        Ok(())
    }
}

/// The result of a [`StressCheck`]: each rated quantity of each part, and the parts without
/// ratings. Its `Display` lists the quantities over the limit with where the parts were
/// instantiated (with a note if a peak is over it only at the first points of an analysis with
/// `uic`), the parts without ratings, and the number of parts and ratings left out.
#[derive(Debug, Clone, PartialEq)]
pub struct StressReport {
    items: Vec<StressItem>,
    unrated: Vec<UnratedPart>,
    left_out: usize,
    left_out_quantities: BTreeMap<Quantity, usize>,
    derating: f64,
    /// Not compared: two builds of the same circuit have different builders.
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

impl StressReport {
    /// Every quantity checked, sorted by the instance path, then by [`Quantity`].
    pub fn items(&self) -> &[StressItem] {
        &self.items
    }

    /// The quantities over the limit.
    pub fn violations(&self) -> impl Iterator<Item = &StressItem> {
        self.items.iter().filter(|item| !item.passed())
    }

    /// Whether every quantity is within its limit. Parts without ratings do not count.
    pub fn passed(&self) -> bool {
        self.violations().next().is_none()
    }

    /// The quantity of `part`, if it was checked. `part` is an instantiated part (`&r`) or its
    /// instance path ([`PartRef`]).
    ///
    /// `None` also for a part that is not one of the circuit: one of another circuit, inside a
    /// subcircuit (give its instance path), or added after the circuit was built.
    pub fn get(&self, part: impl PartRef, quantity: Quantity) -> Option<&StressItem> {
        let instance = self.circuit_nodes.part_name(&part).ok()?;
        self.items
            .iter()
            .find(|item| item.instance == instance && item.quantity == quantity)
    }

    /// The parts without ratings, which were not checked.
    pub fn unrated(&self) -> &[UnratedPart] {
        &self.unrated
    }

    /// The number of parts not checked because [`StressCheck::for_parts`] left them out.
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// The quantities not checked because [`StressCheck::for_quantities`] left them out, each with
    /// the number of parts that have a rating of it. Parts that [`StressCheck::for_parts`] left
    /// out do not count.
    pub fn left_out_quantities(&self) -> impl Iterator<Item = (Quantity, usize)> + '_ {
        self.left_out_quantities.iter().map(|(&q, &n)| (q, n))
    }

    /// The derating factor.
    pub fn derating(&self) -> f64 {
        self.derating
    }
}

impl fmt::Display for StressReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let violations: Vec<&StressItem> = self.violations().collect();
        let derating = if self.derating == 1.0 {
            String::new()
        } else {
            format!(" (derating {})", self.derating)
        };
        if violations.is_empty() {
            write!(
                f,
                "stress: {} quantities within their limits{derating}",
                self.items.len()
            )?;
        } else {
            write!(
                f,
                "stress: {} of {} quantities over their limits{derating}",
                violations.len(),
                self.items.len()
            )?;
        }
        for item in violations {
            write!(f, "\nerror: {item}\n{}", item.trace)?;
            if let Some(end) = item.initial_jump_end {
                write!(
                    f,
                    "\nnote: over the limit only before {:.4} s, at the first points of an analysis \
                     with `uic`: this may be a jump from initial values that do not fit together, \
                     not a stress of the real circuit. If so, correct the initial conditions or \
                     leave these points out with `StressCheck::window`",
                    Sig(end)
                )?;
            }
        }
        if !self.unrated.is_empty() {
            let parts: Vec<String> = self
                .unrated
                .iter()
                .map(|part| format!("{} ({})", part.ref_name, part.instance))
                .collect();
            write!(f, "\nnot checked (no ratings): {}", parts.join(", "))?;
        }
        let parts = |n: usize| format!("{n} {}", if n == 1 { "part" } else { "parts" });
        let left_out: Vec<String> = (self.left_out > 0)
            .then(|| parts(self.left_out))
            .into_iter()
            .chain(
                self.left_out_quantities()
                    .map(|(quantity, n)| format!("{quantity} of {}", parts(n))),
            )
            .collect();
        if !left_out.is_empty() {
            write!(f, "\nnot checked (left out): {}", left_out.join(", "))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod terminal_tests;
