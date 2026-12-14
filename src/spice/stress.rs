//! Ratings of parts and the check of their stress in a simulation (derating).
//!
//! A part is given [`Ratings`] (its maximum power, voltage and current) by its type (the parts of
//! [`basic`](crate::basic) have typical ones) or with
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
    collections::BTreeMap,
    fmt,
    ops::{Bound, RangeBounds},
};

use crate::{
    spice::{
        GROUND, SimulationError, SpiceNetlist,
        analysis::{OpResult, Probe, ProbeError, SweepResult, SweepScale},
        measure::Signal,
    },
    trace::Trace,
};

/// A quantity of a part that has a rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Quantity {
    /// The power the part dissipates, in watts: of its resistors (`R` elements) and diodes (`D`),
    /// compared on average over the window of a transient analysis, and at its peak over a DC
    /// sweep, where each point is a steady state.
    Power,
    /// The voltage across the part, in volts: the highest voltage of the nodes of its elements
    /// minus the lowest (the voltage between the pins of a two-pin part, the supply span of an
    /// IC), compared at its peak.
    Voltage,
    /// The current through the part, in amperes: the largest magnitude of the current of its
    /// elements (`R`, `C`, `L` or `D`), compared at its peak.
    Current,
}

impl Quantity {
    /// The quantities, in order.
    pub const ALL: [Quantity; 3] = [Quantity::Power, Quantity::Voltage, Quantity::Current];

    /// The unit: `W`, `V` or `A`.
    pub fn unit(self) -> &'static str {
        match self {
            Quantity::Power => "W",
            Quantity::Voltage => "V",
            Quantity::Current => "A",
        }
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Quantity::Power => "power",
            Quantity::Voltage => "voltage",
            Quantity::Current => "current",
        })
    }
}

/// The maximum ratings of a part: power, voltage and current, each optional.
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

    /// With the maximum current `amperes` ([`Quantity::Current`]).
    ///
    /// # Panics
    /// If `amperes` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn current(self, amperes: f64) -> Self {
        self.with(Quantity::Current, amperes)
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
        }
    }

    /// Whether there is no rating.
    pub fn is_empty(&self) -> bool {
        Quantity::ALL.iter().all(|&q| self.get(q).is_none())
    }

    /// These ratings with those of `other` replacing them.
    #[must_use]
    pub fn merged(mut self, other: Ratings) -> Self {
        for quantity in Quantity::ALL {
            if let Some(value) = other.get(quantity) {
                *self.slot(quantity) = Some(value);
            }
        }
        self
    }

    fn slot(&mut self, quantity: Quantity) -> &mut Option<f64> {
        match quantity {
            Quantity::Power => &mut self.power,
            Quantity::Voltage => &mut self.voltage,
            Quantity::Current => &mut self.current,
        }
    }

    /// The ratings given, in order.
    fn iter(&self) -> impl Iterator<Item = (Quantity, f64)> + '_ {
        Quantity::ALL
            .into_iter()
            .filter_map(|q| self.get(q).map(|value| (q, value)))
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
        }
        Ok(())
    }
}

/// Checks that the elements of the devices `devices` have the quantities of `ratings`; the reason
/// otherwise.
pub(crate) fn check_ratings(
    ratings: &Ratings,
    devices: impl Iterator<Item = char> + Clone,
) -> Result<(), String> {
    let check = |quantity: Quantity, accepted: &[char], which: &str| {
        if ratings.get(quantity).is_none() {
            return Ok(());
        }
        match devices.clone().find(|d| !accepted.contains(d)) {
            Some(device) => Err(format!(
                "a {quantity} rating needs {which} elements, not {device} (measure the \
                 {quantity} with `SpiceDeck::device_parameter` instead)"
            )),
            None => Ok(()),
        }
    };
    check(Quantity::Power, &['R', 'D'], "R or D")?;
    check(Quantity::Current, &['R', 'C', 'L', 'D'], "R, C, L or D")
}

/// The records of a node voltage: the index of its probe, or `None` for the ground.
type NodeProbe = Option<usize>;

/// What is recorded for a power term of a part.
#[derive(Debug, Clone)]
enum PowerTerm {
    /// The power of a resistor, `@r[p]`.
    Resistor(usize),
    /// The current of a diode, `@d[id]`, times the voltage from its first node to its second.
    Diode {
        current: usize,
        nodes: [NodeProbe; 2],
    },
}

/// What is recorded for a part with ratings.
#[derive(Debug, Clone)]
struct CheckedPart {
    instance: String,
    ref_name: String,
    trace: Trace,
    ratings: Ratings,
    /// The nodes of the elements, for the voltage.
    nodes: Vec<NodeProbe>,
    power: Vec<PowerTerm>,
    /// The currents of the elements.
    currents: Vec<usize>,
}

/// A part without ratings, which a [`StressCheck`] does not check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnratedPart {
    /// The instance path of the part ([`Component::instance_path`](crate::netlist::Component::instance_path)).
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
    derating: f64,
    window: (Bound<f64>, Bound<f64>),
}

/// The probes of a check, each recorded once.
#[derive(Default)]
struct ProbeSet {
    probes: Vec<Probe>,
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
}

impl StressCheck {
    /// The check of the parts of `netlist` with ratings, without derating (the factor 1).
    ///
    /// # Errors
    /// [`ProbeError::UnsupportedNode`] if a part with ratings has a node ngspice cannot refer to
    /// in a command (a node with `$`).
    pub fn new(netlist: &SpiceNetlist) -> Result<Self, ProbeError> {
        let mut set = ProbeSet::default();
        let mut parts = Vec::new();
        let mut unrated = Vec::new();
        for part in netlist.simulated_parts() {
            if part.ratings.is_empty() {
                unrated.push(UnratedPart {
                    instance: part.instance.clone(),
                    ref_name: part.ref_name.clone(),
                    trace: part.trace.clone(),
                });
                continue;
            }
            let node = |set: &mut ProbeSet, node: &str| -> Result<NodeProbe, ProbeError> {
                if node == GROUND {
                    Ok(None)
                } else if node.contains('$') {
                    Err(ProbeError::UnsupportedNode {
                        net: netlist.net_of_node(node).unwrap_or(node).to_string(),
                        node: node.to_string(),
                    })
                } else {
                    Ok(Some(set.add(Probe::node_voltage(node))))
                }
            };
            let elements: Vec<(&str, &[String])> = part
                .elements
                .clone()
                .map(|i| netlist.element_at(i))
                .collect();
            let device = |name: &str| name.chars().next().map(|c| c.to_ascii_uppercase());
            let mut checked = CheckedPart {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                trace: part.trace.clone(),
                ratings: part.ratings,
                nodes: Vec::new(),
                power: Vec::new(),
                currents: Vec::new(),
            };
            if part.ratings.get(Quantity::Voltage).is_some() {
                let mut names: Vec<&str> = elements
                    .iter()
                    .flat_map(|(_, nodes)| nodes.iter().map(String::as_str))
                    .collect();
                names.sort_unstable();
                names.dedup();
                for name in names {
                    checked.nodes.push(node(&mut set, name)?);
                }
            }
            if part.ratings.get(Quantity::Power).is_some() {
                for (name, nodes) in &elements {
                    let term = if device(name) == Some('D') {
                        PowerTerm::Diode {
                            current: set.add(Probe::device_parameter(name, "id")),
                            nodes: [node(&mut set, &nodes[0])?, node(&mut set, &nodes[1])?],
                        }
                    } else {
                        PowerTerm::Resistor(set.add(Probe::device_parameter(name, "p")))
                    };
                    checked.power.push(term);
                }
            }
            if part.ratings.get(Quantity::Current).is_some() {
                for (name, _) in &elements {
                    let parameter = if device(name) == Some('D') { "id" } else { "i" };
                    checked
                        .currents
                        .push(set.add(Probe::device_parameter(name, parameter)));
                }
            }
            parts.push(checked);
        }
        Ok(StressCheck {
            probes: set.probes,
            parts,
            unrated,
            derating: 1.0,
            window: (Bound::Unbounded, Bound::Unbounded),
        })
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
    /// power and the current of their elements (device parameters; see
    /// [`SpiceDeck::device_parameter`](crate::spice::SpiceDeck::device_parameter)).
    pub fn probes(&self) -> impl Iterator<Item = Probe> + '_ {
        self.probes.iter().cloned()
    }

    /// The parts without ratings, which are not checked, sorted by the instance path.
    pub fn unrated(&self) -> &[UnratedPart] {
        &self.unrated
    }

    /// The report of a transient analysis or a DC sweep that recorded [`Self::probes`]: the peak
    /// voltage and current in the window, and the average power of a transient analysis or the
    /// peak power of a DC sweep.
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
                let signal = signal(series)?;
                let peak = signal.max();
                let value = match (quantity, result.scale_kind()) {
                    (Quantity::Power, SweepScale::Time) => signal.average(),
                    // Each point of a DC sweep is a steady state that can last.
                    (Quantity::Power, SweepScale::SourceValue)
                    | (Quantity::Voltage | Quantity::Current, _) => peak.value,
                };
                let at = Some((peak.at, result.scale_kind()));
                items.push(self.item(part, quantity, rating, value, peak.value, at));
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
            trace: part.trace.clone(),
        }
    }

    fn finish(&self, items: Vec<StressItem>) -> StressReport {
        StressReport {
            items,
            unrated: self.unrated.clone(),
            derating: self.derating,
        }
    }
}

impl CheckedPart {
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
                    .map(|term| match *term {
                        PowerTerm::Resistor(p) => value(p, point),
                        PowerTerm::Diode { current, nodes } => {
                            value(current, point) * (node(nodes[0], point) - node(nodes[1], point))
                        }
                    })
                    .sum(),
                Quantity::Current => self
                    .currents
                    .iter()
                    .map(|&i| value(i, point).abs())
                    .fold(0.0, f64::max),
            })
            .collect()
    }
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
    /// The value compared with the limit: the average of the power over a transient analysis, the
    /// peak otherwise.
    pub value: f64,
    /// The highest value.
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

/// A number written with significant digits (the precision), in exponent form when large or small.
struct Sig(f64);

impl fmt::Display for Sig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = f.precision().unwrap_or(4);
        let x = self.0;
        let magnitude = if x == 0.0 {
            0
        } else {
            x.abs().log10().floor() as i32
        };
        if (-3..6).contains(&magnitude) {
            let decimals = (digits as i32 - 1 - magnitude).max(0) as usize;
            let text = format!("{x:.decimals$}");
            // Trailing zeros of the decimals say nothing.
            let text = if text.contains('.') {
                text.trim_end_matches('0').trim_end_matches('.')
            } else {
                &text
            };
            f.write_str(text)
        } else {
            write!(f, "{x:.*e}", digits.saturating_sub(1))
        }
    }
}

/// The result of a [`StressCheck`]: each rated quantity of each part, and the parts without
/// ratings. Its `Display` lists the quantities over the limit with where the parts were
/// instantiated, and the parts not checked.
#[derive(Debug, Clone, PartialEq)]
pub struct StressReport {
    items: Vec<StressItem>,
    unrated: Vec<UnratedPart>,
    derating: f64,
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

    /// The quantity of the part at the instance path `instance`, if it was checked.
    pub fn get(&self, instance: &str, quantity: Quantity) -> Option<&StressItem> {
        self.items
            .iter()
            .find(|item| item.instance == instance && item.quantity == quantity)
    }

    /// The parts without ratings, which were not checked.
    pub fn unrated(&self) -> &[UnratedPart] {
        &self.unrated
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
        }
        if !self.unrated.is_empty() {
            let parts: Vec<String> = self
                .unrated
                .iter()
                .map(|part| format!("{} ({})", part.ref_name, part.instance))
                .collect();
            write!(f, "\nnot checked (no ratings): {}", parts.join(", "))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
