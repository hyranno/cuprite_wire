//! Electrical rules check (ERC) of a netlist, following the netlist-level rules of KiCad 10's ERC.
//!
//! The electrical types of pins come from their KiCad pin information and
//! [`Part::extra_pin_types`](crate::parts::Part::extra_pin_types)
//! ([`Component::pin_types`](crate::netlist::Component::pin_types)). Marks attached to nodes stand
//! for the schematic items KiCad uses: a no-connect flag ([`CircuitBuilder::no_connect`]), a
//! `PWR_FLAG` ([`CircuitBuilder::power_flag`]), and pins outside the circuit
//! ([`CircuitBuilder::virtual_pin`]). A violation is excluded on one net with
//! [`CircuitBuilder::erc_allow`], and on one pin with [`CircuitBuilder::erc_allow_pin`]. Names that
//! boards give one net are allowed with [`CircuitBuilder::allow_board_names`].
//! [`check_subcircuit`] checks a subcircuit alone.
//!
//! See the guide [Electrical rules check](https://github.com/hyranno/cuprite_wire/blob/main/doc/erc.md).
//!
//! [`CircuitBuilder::no_connect`]: crate::circuit::CircuitBuilder::no_connect
//! [`CircuitBuilder::power_flag`]: crate::circuit::CircuitBuilder::power_flag
//! [`CircuitBuilder::virtual_pin`]: crate::circuit::CircuitBuilder::virtual_pin
//! [`CircuitBuilder::erc_allow`]: crate::circuit::CircuitBuilder::erc_allow
//! [`CircuitBuilder::erc_allow_pin`]: crate::circuit::CircuitBuilder::erc_allow_pin
//! [`CircuitBuilder::allow_board_names`]: crate::circuit::CircuitBuilder::allow_board_names

mod boards;
mod dc_path;
mod notes;
mod report;
mod rules;
mod subcircuit;
#[cfg(test)]
mod tests;
mod violation;

use std::collections::{BTreeMap, HashMap, HashSet};

pub use report::{ErcReport, UnusedAllowance};
pub use subcircuit::check_subcircuit;
pub use violation::{ErcPin, ErcViolation, ErcViolationKind};

use crate::{
    error::{CircuitWarning, CircuitWarningKind, Diagnostic},
    naming::{HierPath, case_insensitive_duplicates},
    netlist::{Net, NetNode, Netlist},
    parts::PinType,
    trace::Trace,
};
use notes::Place;
use report::Reporter;
use rules::{NetFinding, NetFlags, NetPin, Stack, check_net};

/// A mark attached to a node for ERC.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErcMark {
    /// The net is intentionally unconnected (KiCad's no-connect flag).
    NoConnect,
    /// A pin outside the circuit, seen by ERC as a pin of this type (`PWR_FLAG` is a `PowerOut` one).
    VirtualPin {
        /// The type ERC sees the pin as.
        pin_type: PinType,
        /// The name shown in ERC messages.
        name: String,
    },
    /// The violations of the rule on this net are not reported (like an excluded KiCad ERC marker).
    Allow(ErcRule),
    /// The boards on this net may name it differently, with these names
    /// ([`CircuitBuilder::allow_board_names`](crate::circuit::CircuitBuilder::allow_board_names)).
    AllowBoardNames(Vec<String>),
}

/// A mark with the location where it was attached.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeMark {
    /// The mark.
    pub mark: ErcMark,
    /// The path of the board the mark was attached on
    /// ([`CircuitBuilder::instantiate_board`]), or `None` outside the boards.
    ///
    /// [`CircuitBuilder::instantiate_board`]: crate::circuit::CircuitBuilder::instantiate_board
    pub board: Option<HierPath>,
    /// Where the mark was attached, reported by violations about it.
    pub trace: Trace,
}

/// A rule allowed for a pin
/// ([`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinAllowance {
    pub rule: ErcRule,
    /// Where it was allowed.
    pub trace: Trace,
}

/// The severity of an ERC rule or a pin conflict, ordered from [`Severity::Ignore`] to
/// [`Severity::Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Not checked: violations are left out of the [`ErcReport`].
    Ignore,
    /// Reported as a warning.
    Warning,
    /// Reported as an error (see [`ErcReport::has_errors`]).
    Error,
}

/// Severities of connecting two pin types (KiCad's pin conflict matrix). Symmetric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinMap([[Severity; 12]; 12]);

impl PinMap {
    /// The severity of connecting `a` and `b`.
    pub fn get(&self, a: PinType, b: PinType) -> Severity {
        self.0[a.index()][b.index()]
    }

    /// Sets the severity of connecting `a` and `b` (in both orders).
    pub fn set(&mut self, a: PinType, b: PinType, severity: Severity) {
        self.0[a.index()][b.index()] = severity;
        self.0[b.index()][a.index()] = severity;
    }
}

impl Default for PinMap {
    /// KiCad's default (`erc.pin_map` of a new project, the same in KiCad 9 and 10).
    fn default() -> Self {
        use PinType::*;
        let mut map = PinMap([[Severity::Ignore; 12]; 12]);
        let warnings = [
            (Output, TriState),
            (Bidirectional, PowerOut),
            (Bidirectional, OpenEmitter),
            (TriState, PowerIn),
            (TriState, OpenCollector),
            (TriState, OpenEmitter),
        ];
        let errors = [
            (Output, Output),
            (Output, PowerOut),
            (Output, OpenCollector),
            (Output, OpenEmitter),
            (TriState, PowerOut),
            (PowerOut, PowerOut),
            (PowerOut, OpenCollector),
            (PowerOut, OpenEmitter),
        ];
        for (a, b) in warnings {
            map.set(a, b, Severity::Warning);
        }
        for (a, b) in errors {
            map.set(a, b, Severity::Error);
        }
        // An unspecified pin warns with anything but a free pin, and a no-connect pin is an error with anything.
        for other in PinType::ALL {
            if other != Free {
                map.set(Unspecified, other, Severity::Warning);
            }
        }
        for other in PinType::ALL {
            map.set(NoConnect, other, Severity::Error);
        }
        map
    }
}

/// The rules ERC checks, each with its severity in [`ErcSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ErcRule {
    /// Two connected pins whose types conflict (`pin_to_pin`). The severity of a conflict is given
    /// by [`PinMap`], and that of this rule is the highest it can be: [`Severity::Warning`] reports
    /// the errors of the pin map as warnings, and [`Severity::Ignore`] turns pin conflicts off.
    PinToPin,
    /// A pin is not connected to anything (`pin_not_connected`).
    PinNotConnected,
    /// An input pin has no driver on its net (`pin_not_driven`).
    PinNotDriven,
    /// A `power_in` pin has no `power_out` pin on its net (`power_pin_not_driven`).
    PowerPinNotDriven,
    /// A net marked no-connect connects several pins (`no_connect_connected`).
    NoConnectConnected,
    /// A no-connect mark is on a net without pins (`no_connect_dangling`).
    NoConnectDangling,
    /// A virtual pin is on a net without part pins.
    VirtualPinDangling,
    /// Net names differ only in case (`similar_labels`).
    SimilarNetNames,
    /// A net has several names (`multiple_net_names`, reported by [`Netlist`] too).
    MultipleNetNames,
    /// A labeled net has no part pins (`label_dangling`, reported by [`Netlist`] too).
    LabelOnlyNet,
    /// A labeled net has only one pin (`isolated_pin_label`, KiCad 10). Reported instead of
    /// [`ErcRule::PinNotConnected`].
    LabelSinglePin,
    /// A power pin named like a ground (`GND`, ...) is not on a ground net while another power pin
    /// of the part is (`ground_pin_not_ground`, KiCad 10).
    GroundPinNotGround,
    /// A unit of a shared part is not placed (`missing_unit`, see
    /// [`Component::unplaced_units`](crate::netlist::Component::unplaced_units)).
    MissingUnit,
    /// A unit that is not placed, or a pin common to every unit, has a `power_in` pin
    /// (`missing_power_pin`).
    MissingPowerPin,
    /// A unit that is not placed, or a pin common to every unit, has an `input` pin
    /// (`missing_input_pin`).
    MissingInputPin,
    /// A unit that is not placed, or a pin common to every unit, has a `bidirectional` pin
    /// (`missing_bidi_pin`).
    MissingBidiPin,
    /// An interface value of a board
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board))
    /// is connected to nothing outside the board: no pin or virtual pin, also not through the
    /// interface of another board. Not a rule of KiCad.
    BoardPortNotConnected,
    /// A net connects only pins of capacitors, so nothing sets its DC voltage, e.g. between two
    /// capacitors in series. Not a rule of KiCad.
    NoDcPath,
    /// Boards connected by a net have no name for it in common: a wire between different signals.
    /// Not a rule of KiCad.
    BoardNetNamesDiffer,
}

impl ErcRule {
    /// Whether the violations are about a pin, so that the rule can be allowed for one.
    pub(crate) fn is_about_pins(self) -> bool {
        match self {
            ErcRule::PinToPin
            | ErcRule::PinNotConnected
            | ErcRule::PinNotDriven
            | ErcRule::PowerPinNotDriven
            | ErcRule::LabelSinglePin
            | ErcRule::GroundPinNotGround => true,
            ErcRule::NoConnectConnected
            | ErcRule::NoConnectDangling
            | ErcRule::VirtualPinDangling
            | ErcRule::SimilarNetNames
            | ErcRule::MultipleNetNames
            | ErcRule::LabelOnlyNet
            | ErcRule::MissingUnit
            | ErcRule::MissingPowerPin
            | ErcRule::MissingInputPin
            | ErcRule::MissingBidiPin
            | ErcRule::NoDcPath
            | ErcRule::BoardPortNotConnected
            | ErcRule::BoardNetNamesDiffer => false,
        }
    }

    /// The default severity, KiCad's except for [`ErcRule::LabelOnlyNet`] (an error in KiCad) and
    /// the rules KiCad does not have.
    pub fn default_severity(self) -> Severity {
        match self {
            ErcRule::PinToPin
            | ErcRule::PinNotConnected
            | ErcRule::PinNotDriven
            | ErcRule::PowerPinNotDriven
            | ErcRule::MissingPowerPin => Severity::Error,
            ErcRule::NoConnectConnected
            | ErcRule::NoConnectDangling
            | ErcRule::VirtualPinDangling
            | ErcRule::SimilarNetNames
            | ErcRule::MultipleNetNames
            | ErcRule::LabelOnlyNet
            | ErcRule::LabelSinglePin
            | ErcRule::GroundPinNotGround
            | ErcRule::MissingUnit
            | ErcRule::MissingInputPin
            | ErcRule::MissingBidiPin
            | ErcRule::NoDcPath
            | ErcRule::BoardPortNotConnected
            | ErcRule::BoardNetNamesDiffer => Severity::Warning,
        }
    }
}

/// The severities ERC uses; the default is KiCad 10's (see [`ErcRule::default_severity`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErcSettings {
    /// The severities of pin conflicts.
    pub pin_map: PinMap,
    /// Severities differing from [`ErcRule::default_severity`].
    severities: BTreeMap<ErcRule, Severity>,
}

impl ErcSettings {
    /// The severity of `rule`.
    pub fn severity(&self, rule: ErcRule) -> Severity {
        self.severities
            .get(&rule)
            .copied()
            .unwrap_or_else(|| rule.default_severity())
    }

    /// Sets the severity of `rule`.
    pub fn with_severity(mut self, rule: ErcRule, severity: Severity) -> Self {
        self.severities.insert(rule, severity);
        self
    }
}

impl Netlist {
    /// Checks the netlist. Its warnings are included in the report (as [`ErcRule::MultipleNetNames`]
    /// and [`ErcRule::LabelOnlyNet`]). The violations of the rules allowed for a net
    /// ([`ErcMark::Allow`], [`ErcMark::AllowBoardNames`]) or a pin
    /// ([`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin)) are left out.
    pub fn erc(&self, settings: &ErcSettings) -> ErcReport {
        let mut report = Reporter {
            settings,
            violations: Vec::new(),
            used_marks: HashSet::new(),
            used_allowances: HashSet::new(),
        };
        self.check_nets(&mut report);
        self.check_dc_paths(&mut report);
        self.check_ground_pins(&mut report);
        self.check_unplaced_units(&mut report);
        self.check_pinless_nets(&mut report);
        self.check_similar_net_names(&mut report);
        self.check_board_ports(&mut report);
        self.check_board_net_names(&mut report);
        self.report_warnings(&mut report);
        ErcReport {
            unused_allowances: self.unused_allowances(&report),
            violations: report.violations,
        }
    }

    /// The allowances that `report` did not use, after all checks.
    fn unused_allowances(&self, report: &Reporter) -> Vec<UnusedAllowance> {
        let of_marks = |net: &str, marks: &[NodeMark]| -> Vec<UnusedAllowance> {
            (marks.iter())
                .filter(|mark| !report.used_marks.contains(&std::ptr::from_ref(*mark)))
                .filter_map(|mark| {
                    let (rule, board_names) = match &mark.mark {
                        ErcMark::Allow(rule) => (*rule, Vec::new()),
                        ErcMark::AllowBoardNames(names) => {
                            (ErcRule::BoardNetNamesDiffer, names.clone())
                        }
                        ErcMark::NoConnect | ErcMark::VirtualPin { .. } => return None,
                    };
                    Some(UnusedAllowance {
                        rule,
                        net: net.to_string(),
                        pin: None,
                        board_names,
                        trace: mark.trace.clone(),
                    })
                })
                .collect()
        };
        let mut unused = Vec::new();
        for net in &self.nets {
            unused.extend(of_marks(&net.name, &net.marks));
            for node in &net.nodes {
                let allowances = (node.allowances.iter())
                    .filter(|a| !report.used_allowances.contains(&std::ptr::from_ref(*a)));
                unused.extend(allowances.map(|allowance| UnusedAllowance {
                    rule: allowance.rule,
                    net: net.name.clone(),
                    pin: Some(self.erc_pin(node)),
                    board_names: Vec::new(),
                    trace: allowance.trace.clone(),
                }));
            }
        }
        for net in &self.pinless_nets {
            unused.extend(of_marks(&net.names.join(", "), &net.marks));
        }
        unused
    }

    /// The part pin `node` in a message.
    fn erc_pin(&self, node: &NetNode) -> ErcPin {
        let component = &self.components[node.component];
        ErcPin::Part {
            ref_name: component.ref_name.clone(),
            pin_id: node.pin_id.clone(),
            pin_type: component.pin_type(&node.pin_id),
        }
    }

    /// Checks the pins and marks on each net.
    fn check_nets(&self, report: &mut Reporter) {
        for net in &self.nets {
            if !net.nodes.is_empty() && net.nodes.iter().all(|node| !self.is_placed(node)) {
                // KiCad has no such net: its pins are not in the schematic.
                continue;
            }
            let (pins, net_pins, places) = self.net_pins(net);
            let no_connect = net
                .marks
                .iter()
                .find(|mark| mark.mark == ErcMark::NoConnect);
            let flags = NetFlags {
                no_connect: no_connect.is_some(),
                no_connect_outside_board: self.only_board(net).is_some()
                    && net
                        .marks
                        .iter()
                        .filter(|mark| mark.mark == ErcMark::NoConnect)
                        .all(|mark| mark.board.is_none()),
                labeled: net.labeled,
            };
            for finding in check_net(&net_pins, flags, &report.settings.pin_map) {
                if let NetFinding::Allowed { pin, rule } = finding {
                    report.use_allowances(net_pins[pin].allowances, rule);
                    continue;
                }
                report.net_finding(net, finding, &pins, &places, no_connect);
            }
        }
    }

    /// The pins on `net` (part pins, then virtual pins) for ERC, with the place of each.
    fn net_pins<'a>(&'a self, net: &'a Net) -> (Vec<ErcPin>, Vec<NetPin<'a>>, Vec<Place<'a>>) {
        let mut pins = Vec::new();
        let mut net_pins = Vec::new();
        let mut places = Vec::new();
        for node in net.nodes.iter().filter(|node| self.is_placed(node)) {
            let component = &self.components[node.component];
            let pin_type = component.pin_type(&node.pin_id);
            let stack = match component.pins.group(&node.pin_id) {
                Some(group) => Stack::Group {
                    component: node.component,
                    group,
                },
                None => Stack::Alone,
            };
            pins.push(self.erc_pin(node));
            net_pins.push(NetPin {
                pin_type,
                stack,
                allowances: &node.allowances,
            });
            places.push(Place {
                trace: &component.trace,
                connections: &node.connections,
            });
        }
        for mark in &net.marks {
            if let ErcMark::VirtualPin { pin_type, name } = &mark.mark {
                pins.push(ErcPin::Virtual {
                    name: name.clone(),
                    pin_type: *pin_type,
                });
                net_pins.push(NetPin {
                    pin_type: *pin_type,
                    stack: Stack::Virtual,
                    allowances: &[],
                });
                places.push(Place {
                    trace: &mark.trace,
                    connections: &[],
                });
            }
        }
        (pins, net_pins, places)
    }

    /// Reports the power pins named like a ground that are not on a ground net, on parts with
    /// another power pin on one (KiCad 10's `ERC_TESTER::TestGroundPins`).
    fn check_ground_pins(&self, report: &mut Reporter) {
        let net_of: HashMap<(usize, &str), (&Net, &NetNode)> = self
            .nets
            .iter()
            .flat_map(|net| {
                net.nodes
                    .iter()
                    .filter(|node| self.is_placed(node))
                    .map(move |node| ((node.component, node.pin_id.as_str()), (net, node)))
            })
            .collect();
        for (index, component) in self.components.iter().enumerate() {
            let Some(info) = &component.kicad else {
                continue;
            };
            let mut has_ground_net = false;
            let mut mismatched = Vec::new();
            for (pin_id, &pin_type) in &component.pin_types {
                if !matches!(pin_type, PinType::PowerIn | PinType::PowerOut) {
                    continue;
                }
                let Some(&(net, node)) = net_of.get(&(index, pin_id.as_str())) else {
                    continue;
                };
                let net_is_ground = net.is_ground();
                has_ground_net |= net_is_ground;
                let pin_name = info.pins.get(pin_id).and_then(|pin| pin.name.as_deref());
                if let Some(pin_name) = pin_name.filter(|name| is_ground_name(name))
                    && !net_is_ground
                {
                    mismatched.push((node, pin_name, net));
                }
            }
            if !has_ground_net {
                continue;
            }
            for (node, pin_name, net) in mismatched {
                let rule = ErcRule::GroundPinNotGround;
                if report.is_allowed(&net.marks, rule)
                    || self.is_allowed_for_pin(report, net, node, rule)
                {
                    continue;
                }
                let pin = self.erc_pin(node);
                let kind = ErcViolationKind::GroundPinNotGround {
                    net: net.name.clone(),
                    pin: pin.clone(),
                    pin_name: pin_name.to_string(),
                };
                report.push(
                    report.settings.severity(rule),
                    Diagnostic::new(kind, component.trace.clone())
                        .with_connections(&pin, &node.connections)
                        .with_ports(net),
                );
            }
        }
    }

    /// Whether `rule`, which the pin `node` of `net` violates, is allowed for it or for a pin
    /// stacked with it. Records the use of the allowances.
    fn is_allowed_for_pin(
        &self,
        report: &mut Reporter,
        net: &Net,
        node: &NetNode,
        rule: ErcRule,
    ) -> bool {
        let component = &self.components[node.component];
        let kind = |pin_id: &str| (component.pins.group(pin_id), component.pin_type(pin_id));
        let (group, pin_type) = kind(&node.pin_id);
        let mut allowed = false;
        for other in &net.nodes {
            let is_stacked = other.component == node.component
                && group.is_some()
                && kind(&other.pin_id) == (group, pin_type);
            if other == node || is_stacked {
                allowed |= report.use_allowances(&other.allowances, rule);
            }
        }
        allowed
    }

    /// Whether the pin of `node` is placed
    /// ([`Component::is_pin_placed`](crate::netlist::Component::is_pin_placed)).
    fn is_placed(&self, node: &NetNode) -> bool {
        self.components[node.component].is_pin_placed(&node.pin_id)
    }

    /// Reports the units of shared parts that are not placed, and those with `power_in`, `input`
    /// or `bidirectional` pins (KiCad 10's `ERC_TESTER::TestMissingUnits`). Like KiCad, the pins
    /// of a unit include the pins common to every unit.
    fn check_unplaced_units(&self, report: &mut Reporter) {
        for component in &self.components {
            let unplaced = component.unplaced_units();
            if unplaced.is_empty() {
                continue;
            }
            let units = component.part.unit_pins();
            let in_units: HashSet<&str> = units
                .iter()
                .flat_map(|unit| unit.pins.values().map(String::as_str))
                .collect();
            let common: Vec<&str> = component
                .pins
                .ids()
                .iter()
                .map(String::as_str)
                .filter(|pin| !in_units.contains(pin))
                .collect();
            let name = |unit: u32| component.unit_name(unit);
            let with_type = |pin_type: PinType| -> Vec<String> {
                unplaced
                    .iter()
                    .copied()
                    .filter(|&unit| {
                        let pins = units[unit as usize - 1].pins.values().map(String::as_str);
                        pins.chain(common.iter().copied())
                            .any(|pin| component.pin_type(pin) == pin_type)
                    })
                    .map(name)
                    .collect()
            };
            let ref_name = || component.ref_name.clone();
            type MakeKind = fn(String, Vec<String>) -> ErcViolationKind;
            let violations: [(ErcRule, Vec<String>, MakeKind); 4] = [
                (
                    ErcRule::MissingUnit,
                    unplaced.iter().copied().map(name).collect(),
                    |ref_name, units| ErcViolationKind::MissingUnit { ref_name, units },
                ),
                (
                    ErcRule::MissingPowerPin,
                    with_type(PinType::PowerIn),
                    |ref_name, units| ErcViolationKind::MissingPowerPin { ref_name, units },
                ),
                (
                    ErcRule::MissingInputPin,
                    with_type(PinType::Input),
                    |ref_name, units| ErcViolationKind::MissingInputPin { ref_name, units },
                ),
                (
                    ErcRule::MissingBidiPin,
                    with_type(PinType::Bidirectional),
                    |ref_name, units| ErcViolationKind::MissingBidiPin { ref_name, units },
                ),
            ];
            for (rule, units, kind) in violations {
                if !units.is_empty() {
                    report.push(
                        report.settings.severity(rule),
                        Diagnostic::new(kind(ref_name(), units), component.trace.clone()),
                    );
                }
            }
        }
    }

    /// Reports the marks on nets without part pins, unless the net allows their rule.
    fn check_pinless_nets(&self, report: &mut Reporter) {
        for (net, mark) in self
            .pinless_nets
            .iter()
            .flat_map(|net| net.marks.iter().map(move |mark| (net, mark)))
        {
            let (rule, kind) = match &mark.mark {
                ErcMark::Allow(_) | ErcMark::AllowBoardNames(_) => continue,
                ErcMark::NoConnect => (
                    ErcRule::NoConnectDangling,
                    ErcViolationKind::NoConnectDangling,
                ),
                ErcMark::VirtualPin { name, .. } => (
                    ErcRule::VirtualPinDangling,
                    ErcViolationKind::VirtualPinDangling { name: name.clone() },
                ),
            };
            if report.is_allowed(&net.marks, rule) {
                continue;
            }
            report.push(
                report.settings.severity(rule),
                Diagnostic::new(kind, mark.trace.clone()),
            );
        }
    }

    /// Reports net names that differ only in case.
    fn check_similar_net_names(&self, report: &mut Reporter) {
        for (i, first) in case_insensitive_duplicates(self.nets.iter().map(|net| net.name.as_str()))
        {
            let (net, other) = (&self.nets[i], &self.nets[first]);
            // Both are asked, so that the allowances of both count as used.
            let allowed =
                [net, other].map(|net| report.is_allowed(&net.marks, ErcRule::SimilarNetNames));
            if allowed.contains(&true) {
                continue;
            }
            let kind = ErcViolationKind::SimilarNetNames {
                name: net.name.clone(),
                other: other.name.clone(),
            };
            report.push(
                report.settings.severity(ErcRule::SimilarNetNames),
                Diagnostic::new(kind, net.trace.clone())
                    .with_note("the other net is named here", other.trace.clone()),
            );
        }
    }

    /// Reports the warnings of the netlist conversion.
    fn report_warnings(&self, report: &mut Reporter) {
        for warning in &self.warnings {
            let Some((rule, marks)) = self.erc_rule_of(warning) else {
                continue;
            };
            if report.is_allowed(marks, rule) {
                continue;
            }
            let diagnostic = Diagnostic {
                kind: ErcViolationKind::Netlist(warning.kind.clone()),
                trace: warning.trace.clone(),
                notes: warning.notes.clone(),
            };
            report.push(report.settings.severity(rule), diagnostic);
        }
    }

    /// The rule that `warning`, one of [`Netlist::warnings`], is a violation of, with the marks of its
    /// net, which may allow it. `None` if it is not about a rule.
    pub(crate) fn erc_rule_of(&self, warning: &CircuitWarning) -> Option<(ErcRule, &[NodeMark])> {
        match &warning.kind {
            CircuitWarningKind::MultipleNetNames { used, .. } => {
                let net = self.nets.iter().find(|net| &net.name == used);
                let marks = net.map_or(&[][..], |net| &net.marks);
                Some((ErcRule::MultipleNetNames, marks))
            }
            CircuitWarningKind::LabelOnlyNet { names } => {
                let net = self.pinless_nets.iter().find(|net| &net.names == names);
                let marks = net.map_or(&[][..], |net| &net.marks);
                Some((ErcRule::LabelOnlyNet, marks))
            }
            // Not a rule: renaming a label is the way to accept it.
            CircuitWarningKind::SameLocalGlobalName { .. } => None,
            // A warning of the SPICE netlist, about the units that MissingUnit reports.
            CircuitWarningKind::UnplacedUnitPinsFloating { .. } => None,
            // About the layout, not about the connections.
            CircuitWarningKind::NetClassWithoutPins { .. } => None,
            // About the references, not about the connections.
            CircuitWarningKind::ReferencesWithoutPart { .. }
            | CircuitWarningKind::AutomaticNamesChanged { .. }
            | CircuitWarningKind::ReferenceNotKept { .. } => None,
            // Warnings of the SPICE netlist, about the simulation only.
            CircuitWarningKind::SimulatedValueDiffers { .. }
            | CircuitWarningKind::DnpSimulated { .. }
            | CircuitWarningKind::ToleranceNotInTransient { .. }
            | CircuitWarningKind::ChangeNotInTransient { .. }
            | CircuitWarningKind::UnknownGroundNet { .. }
            | CircuitWarningKind::MisreadLimitFunction { .. }
            | CircuitWarningKind::FloatingGnd { .. }
            | CircuitWarningKind::InnerGndPort { .. }
            | CircuitWarningKind::UnusedPinsConnected { .. }
            | CircuitWarningKind::RatingsNotMeasured { .. } => None,
        }
    }
}

/// Whether KiCad takes a net or pin name for a ground: it contains `GND`, or is `EARTH`
/// (`EARTH_...`), `VSS` or `VSSA`, ignoring case.
fn is_ground_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.contains("GND")
        || upper == "EARTH"
        || upper.starts_with("EARTH_")
        || upper == "VSS"
        || upper == "VSSA"
}

impl Net {
    /// Whether the net is a ground net: its name is a ground name, or a word of the name of a
    /// virtual pin on it is (as the port `gnd` of [`check_subcircuit`], named `port gnd`), or a part of
    /// the path to a port in a nested interface (`port supply.vss`, `port vss.0`). A name given on a
    /// board counts without the name of the board, whichever board names the net.
    fn is_ground(&self) -> bool {
        let mut on_boards = self.labels.iter().filter(|label| label.board.is_some());
        let named_by_board = on_boards.clone().any(|label| label.net_name() == self.name);
        (!named_by_board && is_ground_name(&self.name))
            || on_boards.any(|label| is_ground_name(&label.name_on_board()))
            || self.marks.iter().any(|mark| match &mark.mark {
                ErcMark::VirtualPin { name, .. } => name
                    .split(|c: char| c.is_whitespace() || c == '.')
                    .any(is_ground_name),
                _ => false,
            })
    }
}

impl NodeMark {
    /// Whether this is an [`ErcMark::Allow`] mark for `rule`.
    pub(crate) fn allows(&self, rule: ErcRule) -> bool {
        self.mark == ErcMark::Allow(rule)
    }
}
