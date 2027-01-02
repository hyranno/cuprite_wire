//! Format-independent netlist, the common input of the KiCad and SPICE exporters, and its
//! [snapshots](snapshot).

pub mod snapshot;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use petgraph::graph::NodeIndex;
use uuid::Uuid;

use crate::{
    circuit::{BuiltCircuit, NodeOwners},
    erc::{NodeMark, PinAllowance},
    error::{
        CircuitError, CircuitErrorKind, CircuitErrors, CircuitWarning, CircuitWarningKind,
        DeniedWarnings, warn,
    },
    kicad::{KicadPartInfo, PinInfoProblem, unit_letters},
    naming::{HierPath, NetLabel, NodeLabel, escape_name, natural_cmp},
    parts::{Part, PartPins, PinType},
    subcircuit::InterfacePort,
    trace::Trace,
    uncompared::Uncompared,
};

pub use snapshot::{NetlistDiff, NetlistSnapshot};

/// A resolved netlist. Components are grouped by subcircuit instance (in the order of their first
/// parts, like the pages of a KiCad schematic) and sorted by reference in each, and nets are sorted
/// by name (both in natural order).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Netlist {
    /// The components (part instances).
    pub components: Vec<Component>,
    /// The nets with at least one part pin.
    pub nets: Vec<Net>,
    /// The groups of connected nodes without part pins that have labels or ERC marks (they are
    /// not in [`Netlist::nets`]).
    pub pinless_nets: Vec<PinlessNet>,
    /// The warnings of the conversion (several names on a net, labels on nets without part pins, a
    /// local and a global label with the same name on different nets).
    pub warnings: Vec<CircuitWarning>,
    /// The name and the trace of each board in the circuit ([`BuiltCircuit::boards`]).
    pub(crate) boards: Vec<(String, Trace)>,
    /// Which [`Node`](crate::circuit::Node)s are those of the circuit, for [`Net::circuit_nodes`].
    pub(crate) node_owners: Arc<NodeOwners>,
}

impl Netlist {
    /// The netlist itself if it has no [`warnings`](Netlist::warnings).
    ///
    /// ERC reports the nets with several names and the labels on nets without part pins too, and
    /// leaves out those that are allowed
    /// ([`CircuitBuilder::erc_allow`](crate::circuit::CircuitBuilder::erc_allow)). This does not: an
    /// allowed one is still a warning.
    ///
    /// # Errors
    /// All the warnings, if there is any.
    pub fn deny_warnings(self) -> Result<Self, DeniedWarnings<CircuitWarning>> {
        DeniedWarnings::check(self, |netlist| &netlist.warnings)
    }
}

/// A part instance in a [`Netlist`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Component {
    /// The reference designator (e.g. `R1`), unique in the netlist. That of a part on a
    /// [board](crate::circuit::CircuitBuilder::instantiate_board) is its reference on the board
    /// alone after the name of the board (`supply/R1`).
    pub ref_name: String,
    /// The part.
    pub part: Box<dyn Part>,
    /// The pin structure of the part.
    pub pins: PartPins,
    /// [`Part::kicad`] of the part, made once.
    pub(crate) kicad: Option<KicadPartInfo>,
    /// The mismatches between the pins of the part and [`Component::kicad`].
    pub(crate) pin_problems: Vec<PinInfoProblem>,
    /// The electrical types of the pins for ERC, keyed by pin ID: those of the KiCad pin
    /// information and [`Part::extra_pin_types`].
    pub pin_types: BTreeMap<String, PinType>,
    /// Path of the subcircuit instance containing the component.
    pub path: HierPath,
    /// Path of the board the component is on
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board)),
    /// or `None` outside the boards.
    pub board: Option<HierPath>,
    /// The instance name in its subcircuit instance: explicit ([`Named`](crate::circuit::Named)),
    /// or automatic (`<reference prefix>#<n>`).
    pub name: String,
    /// Derived from the path and the instance name, so it does not change between builds.
    pub uuid: Uuid,
    /// Where the component was instantiated.
    pub trace: Trace,
    /// The units of a shared part that are not placed ([`Component::unplaced_units`]).
    unplaced_units: Vec<u32>,
    /// The pins of [`Component::unplaced_units`], and those a stand-in for a part outside the
    /// circuit leaves to it.
    unplaced_pins: HashSet<String>,
    /// The nodes of the outermost circuit that are its pins, with the IDs of these, to find it and its pins by a
    /// [`Node`](crate::circuit::Node): those of the pins themselves, or in a subcircuit those of the
    /// [`ProbePoint`](crate::subcircuit::ProbePoint)s made from pins.
    pub(crate) circuit_nodes: Vec<(NodeIndex, String)>,
}

impl Component {
    /// The units (from 1, as in [`Part::unit_pins`]) that are not placed: those of a part
    /// instantiated by [`CircuitBuilder::shared_part`] that no
    /// [`CircuitBuilder::place_unit`] placed. Empty for other parts, whose units are all placed.
    ///
    /// [`CircuitBuilder::shared_part`]: crate::circuit::CircuitBuilder::shared_part
    /// [`CircuitBuilder::place_unit`]: crate::circuit::CircuitBuilder::place_unit
    pub fn unplaced_units(&self) -> &[u32] {
        &self.unplaced_units
    }

    /// Whether the pin `pin_id` is placed: it is not a pin of one of
    /// [`Component::unplaced_units`]. Like KiCad, which has no such pins in its schematic, the
    /// KiCad netlist, ERC, the [schematic](crate::schematic) and the [snapshot] leave out the pins
    /// that are not placed.
    pub fn is_pin_placed(&self, pin_id: &str) -> bool {
        !self.unplaced_pins.contains(pin_id)
    }

    /// The electrical type of the pin `pin_id` for ERC: passive if it has none in
    /// [`Component::pin_types`].
    pub(crate) fn pin_type(&self, pin_id: &str) -> PinType {
        (self.pin_types.get(pin_id).copied()).unwrap_or(PinType::Passive)
    }

    /// The name of the unit `unit` (from 1): its name in KiCad, or the letters `A`, `B`, ...
    pub(crate) fn unit_name(&self, unit: u32) -> String {
        self.kicad
            .as_ref()
            .and_then(|info| info.units.get(unit as usize - 1).cloned())
            .unwrap_or_else(|| unit_letters(unit))
    }

    /// The hierarchical path of the instance, like a net name: the subcircuit instance names and
    /// the instance name separated by `/` (`/cc/vd`, or `/R#1` at the root), `/` in a name escaped as
    /// `{slash}`.
    pub fn instance_path(&self) -> String {
        format!("{}{}", self.path, escape_name(&self.name))
    }

    /// Checks the format-specific information `info` of the component for an exporter. Reports
    /// `unsupported` if there is none, and the problems `check` finds otherwise, with the trace of
    /// the component. Returns the information if there was no problem.
    pub(crate) fn checked_info<I>(
        &self,
        info: Option<I>,
        unsupported: impl FnOnce(String) -> CircuitErrorKind,
        check: impl FnOnce(&I) -> Vec<CircuitErrorKind>,
        errors: &mut Vec<CircuitError>,
    ) -> Option<I> {
        let error = |kind| CircuitError::new(kind, self.trace.clone());
        let Some(info) = info else {
            errors.push(error(unsupported(self.ref_name.clone())));
            return None;
        };
        let problems = check(&info);
        let ok = problems.is_empty();
        errors.extend(problems.into_iter().map(error));
        ok.then_some(info)
    }

    /// Reports the pin IDs of the part that are duplicated or unknown (in its internal connections,
    /// global labels, units, schematic symbols or extra pin types), and the pins given a type
    /// by both the KiCad pin information and [`Part::extra_pin_types`] (`extra_ids`).
    fn check_pin_ids(&self, extra_ids: Vec<String>, errors: &mut Vec<CircuitError>) {
        let error = |kind| CircuitError::new(kind, self.trace.clone());
        let ref_name = || self.ref_name.clone();
        for pin_id in self.pins.duplicate_ids() {
            errors.push(error(CircuitErrorKind::DuplicatePinId {
                ref_name: ref_name(),
                pin_id: pin_id.clone(),
            }));
        }
        for pin_id in self.pins.unknown_ids() {
            errors.push(error(CircuitErrorKind::UnknownPinId {
                ref_name: ref_name(),
                pin_id: pin_id.clone(),
            }));
        }
        for (pin_id, _) in self.part.global_labels() {
            if !self.pins.contains(&pin_id) {
                errors.push(error(CircuitErrorKind::UnknownPinId {
                    ref_name: ref_name(),
                    pin_id,
                }));
            }
        }
        self.check_unit_pins(errors);
        // A pin may be on several symbols (the supplies of op-amp units): it is reported once.
        let symbols = self.part.schematic_symbols().unwrap_or_default();
        let symbol_pins: BTreeSet<&str> = symbols.iter().flat_map(|s| s.pins()).collect();
        for pin_id in symbol_pins {
            if !self.pins.contains(pin_id) {
                errors.push(error(CircuitErrorKind::UnknownPinId {
                    ref_name: ref_name(),
                    pin_id: pin_id.to_string(),
                }));
            }
        }
        for pin_id in extra_ids {
            if self
                .kicad
                .as_ref()
                .is_some_and(|info| info.pins.contains_key(&pin_id))
            {
                errors.push(error(CircuitErrorKind::DuplicatePinType {
                    ref_name: ref_name(),
                    pin_id,
                }));
            } else if !self.pins.contains(&pin_id) {
                errors.push(error(CircuitErrorKind::UnknownPinId {
                    ref_name: ref_name(),
                    pin_id,
                }));
            }
        }
    }
}

impl Component {
    /// Reports the pins of [`Part::unit_pins`] that are unknown, in more than one unit or role, or
    /// in another unit than in the KiCad pin information, and the role names that are the pin ID
    /// of a common pin.
    fn check_unit_pins(&self, errors: &mut Vec<CircuitError>) {
        let units = self.part.unit_pins();
        if units.is_empty() {
            return;
        }
        let error = |kind| CircuitError::new(kind, self.trace.clone());
        let ref_name = || self.ref_name.clone();
        let mut unit_of: HashMap<&str, u32> = HashMap::new();
        for (unit, pins) in (1..).zip(&units) {
            for pin_id in pins.pins.values() {
                if !self.pins.contains(pin_id) {
                    errors.push(error(CircuitErrorKind::UnknownPinId {
                        ref_name: ref_name(),
                        pin_id: pin_id.clone(),
                    }));
                } else if unit_of.contains_key(pin_id.as_str()) {
                    // The first unit is kept, so that the pin is not also reported as a mismatch.
                    errors.push(error(CircuitErrorKind::DuplicateUnitPin {
                        ref_name: ref_name(),
                        pin_id: pin_id.clone(),
                    }));
                } else {
                    unit_of.insert(pin_id, unit);
                }
            }
        }
        for (unit, pins) in (1..).zip(&units) {
            for role in pins.pins.keys() {
                if self.pins.contains(role) && !unit_of.contains_key(role.as_str()) {
                    errors.push(error(CircuitErrorKind::UnitRoleCollision {
                        ref_name: ref_name(),
                        unit,
                        role: role.clone(),
                    }));
                }
            }
        }
        let Some(kicad) = &self.kicad else {
            return;
        };
        for pin_id in self.pins.ids() {
            let Some(info) = kicad.pins.get(pin_id) else {
                continue;
            };
            let unit = unit_of.get(pin_id.as_str()).copied().unwrap_or(0);
            if info.unit != unit {
                errors.push(error(CircuitErrorKind::UnitPinMismatch {
                    ref_name: ref_name(),
                    pin_id: pin_id.clone(),
                    unit,
                    kicad_unit: info.unit,
                }));
            }
        }
    }
}

/// A net: a group of connected nodes with at least one part pin.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Net {
    /// The net name, unique in the netlist: given by a label (`NAME` for a global one, `/path/NAME`
    /// for a local one, `board:NAME` for a global one on a
    /// [board](crate::circuit::CircuitBuilder::instantiate_board)), or, for nets without labels,
    /// after one of its pins like KiCad (`Net-(R1-Pad2)`, or `unconnected-(U1-NC-Pad7)` for a
    /// single pin), a placed one ([`Component::is_pin_placed`]) if it has any. `/` in
    /// the label and in the instance names on the path is escaped as `{slash}`, as KiCad does ([`NetLabel`]).
    pub name: String,
    /// Sorted by component, then by pin ID.
    pub nodes: Vec<NetNode>,
    /// The location of the label giving the name, or of the first node for unnamed nets.
    pub trace: Trace,
    /// Whether the name is given by a label.
    pub labeled: bool,
    /// Every label on the net, in the order of the nodes they are on: the one giving
    /// [`name`](Net::name) and the others, which [`CircuitWarningKind::MultipleNetNames`] reports.
    /// Each has the path of the subcircuit instance it was attached in.
    pub labels: Vec<NodeLabel>,
    /// ERC marks attached to the net. The exporters ignore them, except that the KiCad netlist
    /// writes the pin type of a single pin on a net with a no-connect mark with the suffix `+no_connect`.
    pub marks: Vec<NodeMark>,
    /// The names for the simulation only ([`CircuitBuilder::sim_alias`]), as local labels.
    ///
    /// [`CircuitBuilder::sim_alias`]: crate::circuit::CircuitBuilder::sim_alias
    pub sim_aliases: Vec<NodeLabel>,
    /// The net classes of the net ([`CircuitBuilder::net_class`]), sorted, each once. Empty for a net that has
    /// only the class `Default`. Only the KiCad netlist and the [snapshot] have them.
    ///
    /// [`CircuitBuilder::net_class`]: crate::circuit::CircuitBuilder::net_class
    pub net_classes: Vec<String>,
    /// The interface values of subcircuit instances the net is connected to, in the order of the
    /// nodes they are on: the names the subcircuits give the net.
    pub interface_ports: Vec<InterfacePort>,
    /// The nodes of the outermost circuit on the net, to find the net of a
    /// [`Node`](crate::circuit::Node). They are kept in the net, as the nets can be reordered.
    pub(crate) circuit_nodes: Uncompared<Vec<NodeIndex>>,
}

impl Net {
    /// The distinct names the labels of the net give it, sorted: [`name`](Net::name) for a
    /// labeled net, and the other names, which a [`CircuitWarningKind::MultipleNetNames`] lists
    /// unless they are the only name on their
    /// [board](crate::circuit::CircuitBuilder::instantiate_board).
    /// Empty for a net without labels.
    pub fn label_names(&self) -> Vec<String> {
        distinct_names(&self.labels.iter().collect::<Vec<_>>())
    }
}

/// A group of connected nodes without part pins, which is not a [`Net`] but is checked by ERC.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PinlessNet {
    /// The names its labels give it, sorted (as in [`CircuitWarningKind::LabelOnlyNet`]).
    pub names: Vec<String>,
    /// ERC marks attached to it.
    pub marks: Vec<NodeMark>,
}

/// A part pin on a [`Net`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NetNode {
    /// Index into [`Netlist::components`].
    pub component: usize,
    /// The pin ID of the part.
    pub pin_id: String,
    /// The ERC rules allowed for the pin
    /// ([`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin)).
    pub(crate) allowances: Vec<PinAllowance>,
    /// Where the pin was connected or labeled, for the notes of ERC.
    pub(crate) connections: Vec<Trace>,
}

impl BuiltCircuit {
    /// Resolves nets and their names, and checks the circuit independently of the output format.
    ///
    /// Warnings are reported and also kept in [`Netlist::warnings`].
    ///
    /// # Errors
    /// The problems that prevent a netlist (duplicate reference designators or net names,
    /// invalid names, ...). All errors are collected, including those found while describing the
    /// circuit ([`BuiltCircuit::errors`]).
    pub fn to_netlist(&self) -> Result<Netlist, CircuitErrors> {
        let mut errors = self.errors.clone();
        let mut warnings = self.warnings.clone();

        let (components, component_of_part) = self.sorted_components(&mut errors);
        // KiCad pin names and pads are used for naming unnamed nets, unless they are inconsistent
        // (the KiCad exporter reports that), so that the names stay unique.
        let kicad_infos: Vec<_> = components
            .iter()
            .map(|c| c.kicad.as_ref().filter(|_| c.pin_problems.is_empty()))
            .collect();
        let pins_by_node = self.pins_by_node(&component_of_part);
        let unnamed = |nodes: &[NetNode]| unnamed_net_name(nodes, &components, &kicad_infos);

        let mut nets = Vec::new();
        let mut pinless_nets = Vec::new();
        for group in self.connected_nodes() {
            match self.resolve_net(&group, &pins_by_node, unnamed, &mut warnings) {
                Ok(net) => nets.push(net),
                Err(pinless) => pinless_nets.extend(pinless),
            }
        }
        nets.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        warnings.extend(same_local_global_warnings(&nets));
        // Two parts with one reference also give their unnamed nets the same names, which says nothing new.
        let duplicate_refs =
            (errors.iter()).any(|e| matches!(e.kind, CircuitErrorKind::DuplicateRef { .. }));
        let named: Vec<&Net> = (nets.iter())
            .filter(|net| net.labeled || !duplicate_refs)
            .collect();
        errors.extend(duplicate_name_errors(
            &named,
            |net| (&net.name, &net.trace),
            |name| CircuitErrorKind::DuplicateNetName { name },
            "the other net is named here",
        ));

        for warning in &warnings {
            warn(warning);
        }
        CircuitErrors::into_result(errors, &warnings, ())?;
        Ok(Netlist {
            components,
            nets,
            pinless_nets,
            warnings,
            boards: self
                .boards()
                .iter()
                .map(|board| (board.name(), board.trace().clone()))
                .collect(),
            node_owners: Arc::clone(&self.node_owners),
        })
    }

    /// Components in the order of the netlist, after checking the parts,
    /// and the component index of each part.
    fn sorted_components(&self, errors: &mut Vec<CircuitError>) -> (Vec<Component>, Vec<usize>) {
        let ref_names = &self.ref_names;
        let sheet_rank = sheet_order(self.parts.iter().map(|part| &part.path));
        let mut order: Vec<usize> = (0..self.parts.len()).collect();
        order.sort_by(|&a, &b| {
            sheet_rank[&self.parts[a].path]
                .cmp(&sheet_rank[&self.parts[b].path])
                .then_with(|| natural_cmp(&ref_names[a], &ref_names[b]))
        });
        let mut component_of_part = vec![0; self.parts.len()];
        for (component, &part) in order.iter().enumerate() {
            component_of_part[part] = component;
        }
        let (components, extra_ids): (Vec<_>, Vec<_>) = order
            .into_iter()
            .map(|i| self.component(i, ref_names[i].clone()))
            .unzip();

        let mut by_ref: Vec<&Component> = components.iter().collect();
        by_ref.sort_by(|a, b| natural_cmp(&a.ref_name, &b.ref_name));
        errors.extend(duplicate_name_errors(
            &by_ref,
            |component| (&component.ref_name, &component.trace),
            |ref_name| CircuitErrorKind::DuplicateRef { ref_name },
            "the other part is instantiated here",
        ));
        for (component, extra_ids) in components.iter().zip(extra_ids) {
            component.check_pin_ids(extra_ids, errors);
        }
        (components, component_of_part)
    }

    /// The component of the part `i` with the reference `ref_name`, and the IDs of the pins
    /// that [`Part::extra_pin_types`] gives types to.
    fn component(&self, i: usize, ref_name: String) -> (Component, Vec<String>) {
        let part = &self.parts[i];
        let kicad = part.part.kicad();
        let pins = PartPins::of(part.part.as_ref());
        let mut pin_types: BTreeMap<_, _> = kicad
            .iter()
            .flat_map(|info| &info.pins)
            .map(|(id, pin)| (id.clone(), pin.pin_type))
            .collect();
        let mut extra_types = part.part.extra_pin_types();
        let extra_ids = extra_types.keys().cloned().collect();
        extra_types.retain(|id, _| !pin_types.contains_key(id));
        pin_types.append(&mut extra_types);
        let pin_problems = kicad
            .as_ref()
            .map(|info| info.check_pins(&pins))
            .unwrap_or_default();
        let (unplaced_units, unplaced_pins) = match &part.shared {
            None => (Vec::new(), HashSet::new()),
            Some(shared) => {
                let units = part.part.unit_pins();
                let unplaced: Vec<u32> = (1..=units.len() as u32)
                    .filter(|unit| !shared.placed.contains(unit))
                    .collect();
                let pins = unplaced
                    .iter()
                    .flat_map(|&unit| units[unit as usize - 1].pins.values().cloned())
                    .chain(shared.outside_pins.iter().cloned())
                    .collect();
                // The units of a stand-in that are not placed are placed outside the circuit.
                let unplaced = if shared.stand_in {
                    Vec::new()
                } else {
                    unplaced
                };
                (unplaced, pins)
            }
        };
        let component = Component {
            ref_name,
            part: part.part.clone(),
            pins,
            kicad,
            pin_problems,
            pin_types,
            path: part.path.clone(),
            board: part.board.clone(),
            name: part.name.clone(),
            uuid: part.uuid(),
            trace: part.trace.clone(),
            unplaced_units,
            unplaced_pins,
            circuit_nodes: (part.pin_mapping.iter())
                .flat_map(|(pin_id, &node)| {
                    let points = (self.probe_points.iter())
                        .filter(move |&(_, &inner)| inner == node)
                        .map(|(&outer, _)| outer);
                    (std::iter::once(node).chain(points)).map(move |node| (node, pin_id.clone()))
                })
                .filter(|(node, _)| node.index() < self.node_owners.node_count())
                .collect(),
        };
        (component, extra_ids)
    }

    /// The net of a group of connected nodes, named by its labels or by `unnamed`. Reports a
    /// warning if the net has several names. A group without part pins is not a net: its labels
    /// are reported, and it is returned as the error if it has labels or ERC marks.
    fn resolve_net(
        &self,
        group: &[NodeIndex],
        pins_by_node: &HashMap<NodeIndex, NetNode>,
        unnamed: impl Fn(&[NetNode]) -> String,
        warnings: &mut Vec<CircuitWarning>,
    ) -> Result<Net, Option<PinlessNet>> {
        let marks: Vec<NodeMark> = group
            .iter()
            .flat_map(|&node| self.nets[node].marks.iter().cloned())
            .collect();
        let mut nodes: Vec<NetNode> = group
            .iter()
            .filter_map(|node| pins_by_node.get(node).cloned())
            .collect();
        let labels: Vec<&NodeLabel> = group
            .iter()
            .flat_map(|&node| &self.nets[node].labels)
            .collect();
        let sim_aliases: Vec<NodeLabel> = group
            .iter()
            .flat_map(|&node| self.nets[node].sim_aliases.iter().cloned())
            .collect();
        let classes = || group.iter().flat_map(|&node| &self.nets[node].net_classes);
        let net_classes: Vec<String> = (classes().map(|class| &class.name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let interface_ports: Vec<InterfacePort> = group
            .iter()
            .flat_map(|&node| self.nets[node].interface_ports.iter().cloned())
            .collect();
        if nodes.is_empty() {
            let names = distinct_names(&labels);
            if let Some(first) = labels.first() {
                warnings.push(CircuitWarning::new(
                    CircuitWarningKind::LabelOnlyNet {
                        names: names.clone(),
                    },
                    first.trace.clone(),
                ));
            } else if let Some(first) = classes().next() {
                warnings.push(CircuitWarning::new(
                    CircuitWarningKind::NetClassWithoutPins {
                        classes: net_classes,
                    },
                    first.trace.clone(),
                ));
            }
            let kept = !names.is_empty() || !marks.is_empty();
            return Err(kept.then_some(PinlessNet { names, marks }));
        }
        nodes.sort();
        // The nodes that stand for a point on the net.
        let probe_points = (self.probe_points.iter())
            .filter(|(_, inner)| group.binary_search(inner).is_ok())
            .map(|(&outer, _)| outer);

        let (name, trace) = match choose_label(&labels) {
            Some(label) => {
                let name = label.net_name();
                warnings.extend(multiple_names_warning(&name, label, &labels));
                (name, label.trace.clone())
            }
            None => (unnamed(&nodes), self.nets[group[0]].trace.clone()),
        };
        Ok(Net {
            name,
            nodes,
            trace,
            labeled: !labels.is_empty(),
            labels: labels.into_iter().cloned().collect(),
            marks,
            sim_aliases,
            net_classes,
            interface_ports,
            circuit_nodes: Uncompared(
                (group.iter().copied())
                    .filter(|node| node.index() < self.node_owners.node_count())
                    .chain(probe_points)
                    .collect(),
            ),
        })
    }

    fn pins_by_node(&self, component_of_part: &[usize]) -> HashMap<NodeIndex, NetNode> {
        self.parts
            .iter()
            .zip(component_of_part)
            .flat_map(|(part, &component)| {
                part.pin_mapping.iter().map(move |(pin_id, &node)| {
                    (
                        node,
                        NetNode {
                            component,
                            pin_id: pin_id.clone(),
                            allowances: self.nets[node].allowances.clone(),
                            connections: self.nets[node].connections.clone(),
                        },
                    )
                })
            })
            .collect()
    }
}

/// Ranks subcircuit instances (sheets) by their first part, given the paths of the parts in
/// instantiation order. Parts are expanded depth-first, so the root comes first and each
/// subcircuit instance is followed by the ones inside it, like the pages of a KiCad schematic.
/// Eeschema writes components sheet by sheet in page order.
fn sheet_order<'a>(paths: impl Iterator<Item = &'a HierPath>) -> HashMap<&'a HierPath, usize> {
    let mut rank = HashMap::new();
    for path in paths {
        let next = rank.len();
        rank.entry(path).or_insert(next);
    }
    rank
}

/// Picks the label naming a net: global labels first (those outside the boards before those of a
/// board), then labels in shallower subcircuit instances, then the smallest name.
pub(crate) fn choose_label<'a>(labels: &[&'a NodeLabel]) -> Option<&'a NodeLabel> {
    let rank = |label: &NodeLabel| match (&label.label, &label.board) {
        (NetLabel::Global(_), None) => 0,
        (NetLabel::Global(_), Some(_)) => 1,
        (NetLabel::Local(_), _) => 2,
    };
    labels.iter().copied().min_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.scope.names().len().cmp(&b.scope.names().len()))
            .then_with(|| a.net_name().cmp(&b.net_name()))
    })
}

/// The warning for a net named `name` by `label` that the other `labels` name differently. Each
/// board, and the circuit outside the boards, has its own name for the net: only different names
/// given in the same one are reported.
fn multiple_names_warning(
    name: &str,
    label: &NodeLabel,
    labels: &[&NodeLabel],
) -> Option<CircuitWarning> {
    let is_ambiguous = |label: &NodeLabel| {
        labels
            .iter()
            .any(|other| other.board == label.board && other.net_name() != label.net_name())
    };
    let others: Vec<&NodeLabel> = labels
        .iter()
        .copied()
        .filter(|other| other.net_name() != name && is_ambiguous(other))
        .collect();
    if others.is_empty() {
        return None;
    }
    let mut warning = CircuitWarning::new(
        CircuitWarningKind::MultipleNetNames {
            used: name.to_string(),
            others: distinct_names(&others),
        },
        label.trace.clone(),
    );
    for other in others {
        warning = warning.with_note(
            format!("also named {:?} here", other.net_name()),
            other.trace.clone(),
        );
    }
    Some(warning)
}

/// The warnings for the local labels with the name of a global label on another net: one for each local
/// name of a subcircuit instance. Only the global labels of the same board that are attached in that
/// instance or inside it count, as a subcircuit cannot know the names used around it.
fn same_local_global_warnings(nets: &[Net]) -> Vec<CircuitWarning> {
    let mut globals: HashMap<_, Vec<(usize, &NodeLabel)>> = HashMap::new();
    for (i, net) in nets.iter().enumerate() {
        for label in &net.labels {
            if let NetLabel::Global(name) = &label.label {
                let same_name = globals.entry((&label.board, name)).or_default();
                same_name.push((i, label));
            }
        }
    }
    let mut warnings = Vec::new();
    for (i, net) in nets.iter().enumerate() {
        let mut seen = HashSet::new();
        for local in &net.labels {
            let NetLabel::Local(name) = &local.label else {
                continue;
            };
            if !seen.insert((&local.scope, name)) {
                continue;
            }
            let global = (globals.get(&(&local.board, name)).into_iter().flatten())
                .find(|(j, global)| *j != i && global.scope.starts_with(&local.scope));
            if let Some((_, global)) = global {
                let kind = CircuitWarningKind::SameLocalGlobalName {
                    local: local.net_name(),
                    global: global.net_name(),
                };
                warnings.push(
                    CircuitWarning::new(kind, local.trace.clone())
                        .with_note("the global label is here", global.trace.clone()),
                );
            }
        }
    }
    warnings
}

/// Errors for the items named like the item before them, with a note pointing at it.
/// `items` are sorted so that equal names are adjacent; `name_and_trace` gives the name and the
/// trace of an item.
fn duplicate_name_errors<T>(
    items: &[T],
    name_and_trace: impl Fn(&T) -> (&String, &Trace),
    kind: impl Fn(String) -> CircuitErrorKind,
    note: &str,
) -> Vec<CircuitError> {
    items
        .windows(2)
        .filter_map(|pair| {
            let ((name, trace), (other, other_trace)) =
                (name_and_trace(&pair[1]), name_and_trace(&pair[0]));
            (name == other).then(|| {
                CircuitError::new(kind(name.clone()), trace.clone())
                    .with_note(note, other_trace.clone())
            })
        })
        .collect()
}

fn distinct_names(labels: &[&NodeLabel]) -> Vec<String> {
    let mut names: Vec<_> = labels.iter().map(|label| label.net_name()).collect();
    names.sort();
    names.dedup();
    names
}

/// Names a net without labels after one of its pins, like KiCad:
/// `Net-(R1-Pad2)` / `Net-(U1-OUT)`, or `unconnected-(U1-NC-Pad7)` for a single pin.
/// A pin without a name, or named as its pad number, is written as the pad (`Pad2`), and a pin
/// name shared by several pins of its unit is followed by the pad (`Net-(U1-GND-Pad5)`).
/// A pin written by its name is written with the reference of its unit for a part with several
/// units (`Net-(U1B-OUT)`); a pin of every unit is a candidate in each of them.
///
/// As KiCad does, a pin written by its name alone is preferred to one written with the pad,
/// and among those the smallest name in string order (not natural order) is chosen.
///
/// The pins and units that are not placed ([`Component::is_pin_placed`]), which KiCad does not have
/// in its schematic, name only the nets without a placed pin.
///
/// References are written as they are: the only `/` in one is after the name of a board
/// (`Net-(supply/R1-Pad2)`), whose own `/` are escaped, as the prefix has none (`check_ref_prefix`).
///
/// Pin names and pad numbers come from the KiCad information of the parts. Pins of parts
/// without it are used only when no pin has it, and are named by their pin IDs.
fn unnamed_net_name(
    nodes: &[NetNode],
    components: &[Component],
    kicad_infos: &[Option<&KicadPartInfo>],
) -> String {
    let placed: Vec<&NetNode> = nodes
        .iter()
        .filter(|node| components[node.component].is_pin_placed(&node.pin_id))
        .collect();
    let nodes = if placed.is_empty() {
        nodes.iter().collect()
    } else {
        placed
    };
    let unconnected = nodes.len() == 1;
    let prefix = if unconnected { "unconnected" } else { "Net" };
    nodes
        .iter()
        .flat_map(|node| net_name_candidates(node, prefix, unconnected, components, kicad_infos))
        .min()
        .map(|(_, name)| name)
        .unwrap_or_else(|| {
            // `nodes` is sorted, so the first node is the smallest.
            let node = nodes[0];
            let ref_name = &components[node.component].ref_name;
            format!("{prefix}-({ref_name}-{})", escape_name(&node.pin_id))
        })
}

/// The names of a net after the pin `node` with KiCad information, for [`unnamed_net_name`]:
/// whether each is written with the pad, and the name, in each unit of the pin.
fn net_name_candidates(
    node: &NetNode,
    prefix: &str,
    unconnected: bool,
    components: &[Component],
    kicad_infos: &[Option<&KicadPartInfo>],
) -> Vec<(bool, String)> {
    let Some(info) = kicad_infos[node.component] else {
        return Vec::new();
    };
    let Some(pin) = info.pins.get(&node.pin_id) else {
        return Vec::new();
    };
    let component = &components[node.component];
    let ref_name = &component.ref_name;
    let pad = format!("Pad{}", escape_name(&pin.pad));
    let name = pin
        .name
        .as_deref()
        .filter(|name| !name.is_empty() && *name != pin.pad);
    let Some(name) = name else {
        return vec![(true, format!("{prefix}-({ref_name}-{pad})"))];
    };
    // (unit, suffix of the reference): unit 0 stands for the single unit.
    let units: Vec<(u32, &str)> = match (info.unit_count(), pin.unit) {
        (1, _) => vec![(0, "")],
        (_, 0) => {
            let all = (1..).zip(info.units.iter().map(String::as_str));
            let unplaced = component.unplaced_units();
            let placed: Vec<_> = (all.clone())
                .filter(|(unit, _)| !unplaced.contains(unit))
                .collect();
            if placed.is_empty() {
                all.collect()
            } else {
                placed
            }
        }
        (_, unit) => vec![(unit, &info.units[unit as usize - 1])],
    };
    units
        .into_iter()
        .map(|(unit, suffix)| {
            let unit_ref = format!("{ref_name}{}", escape_name(suffix));
            let label = if unconnected || info.is_pin_name_shared(pin, unit) {
                (true, format!("{}-{pad}", escape_name(name)))
            } else {
                (false, escape_name(name))
            };
            (label.0, format!("{prefix}-({unit_ref}-{})", label.1))
        })
        .collect()
}

impl Ord for NetNode {
    fn cmp(&self, other: &Self) -> Ordering {
        self.component
            .cmp(&other.component)
            .then_with(|| natural_cmp(&self.pin_id, &other.pin_id))
    }
}

impl PartialOrd for NetNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named, Node},
        kicad::KicadPinInfo,
        spice::IndependentSource,
        subcircuit::SubcircuitGenerator,
        test_parts::{Capacitor, CustomPart, MultiGndIc, OpAmp, Resistor},
    };

    fn summary(netlist: &Netlist) -> Vec<(String, Vec<String>)> {
        netlist
            .nets
            .iter()
            .map(|net| {
                let nodes = net
                    .nodes
                    .iter()
                    .map(|node| {
                        format!(
                            "{}.{}",
                            netlist.components[node.component].ref_name, node.pin_id
                        )
                    })
                    .collect();
                (net.name.clone(), nodes)
            })
            .collect()
    }

    fn expected(nets: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        nets.iter()
            .map(|(name, nodes)| {
                (
                    name.to_string(),
                    nodes.iter().map(|s| s.to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn test_net_names_and_order() {
        let mut circuit = CircuitBuilder::<()>::new();
        let u = circuit.instantiate_part(OpAmp);
        let r = circuit.instantiate_part(Resistor("10k"));
        let c = circuit.instantiate_part(Capacitor("100n"));
        circuit.label(r["1"], NetLabel::local("IN"));
        circuit.connect(r["2"], c["1"]);
        circuit.connect(c["1"], u["in_p"]);
        circuit.label(c["2"], NetLabel::global("GND"));
        circuit.label(u["vss"], NetLabel::global("GND"));
        circuit.connect(u["out"], u["in_n"]);
        let netlist = circuit.build(&()).to_netlist().unwrap();

        let refs: Vec<_> = netlist
            .components
            .iter()
            .map(|c| c.ref_name.as_str())
            .collect();
        assert_eq!(refs, vec!["C1", "R1", "U1"]);
        assert_eq!(
            summary(&netlist),
            expected(&[
                ("/IN", &["R1.1"]),
                ("GND", &["C1.2", "U1.vss"]),
                // Named pins are preferred, then the smallest name in string order.
                ("Net-(U1-+)", &["C1.1", "R1.2", "U1.in_p"]),
                ("Net-(U1--)", &["U1.in_n", "U1.out"]),
                ("unconnected-(U1-V+-Pad5)", &["U1.vdd"]),
            ])
        );
        assert!(netlist.warnings.is_empty());
    }

    #[test]
    fn test_unnamed_net_names_follow_kicad() {
        let mut circuit = CircuitBuilder::<()>::new();
        let r: Vec<_> = (0..10)
            .map(|_| circuit.instantiate_part(Resistor("1k")))
            .collect();
        let named = |names: [&str; 2]| {
            let pin = |pad: &str, name| {
                (
                    pad.to_string(),
                    KicadPinInfo::new(pad, Some(name), PinType::Passive),
                )
            };
            let pins = BTreeMap::from([pin("1", names[0]), pin("2", names[1])]);
            CustomPart {
                kicad: Some(KicadPartInfo {
                    pins,
                    ..CustomPart::valid().kicad.unwrap()
                }),
                ..CustomPart::valid()
            }
        };
        let x1 = circuit.instantiate_part(named(["1", "2"]));
        let x2 = circuit.instantiate_part(named(["A", "B"]));
        circuit.connect(r[8]["1"], r[9]["1"]);
        circuit.connect(r[0]["2"], x1["1"]);
        circuit.connect(r[1]["2"], x2["1"]);
        let netlist = circuit.build(&()).to_netlist().unwrap();
        let name_of = |node: &str| {
            summary(&netlist)
                .into_iter()
                .find(|(_, nodes)| nodes.iter().any(|n| n == node))
                .unwrap()
                .0
        };
        // String order, not natural order (as KiCad does).
        assert_eq!(name_of("R9.1"), "Net-(R10-Pad1)");
        // A pin named as its pad number is written as the pad, like an unnamed pin.
        assert_eq!(name_of("X1.1"), "Net-(R1-Pad2)");
        // A named pin is preferred to unnamed ones.
        assert_eq!(name_of("X2.1"), "Net-(X2-A)");
    }

    #[test]
    fn test_unnamed_net_names_of_units() {
        // Units A, B and "PWR"; pins: (pad, name, unit).
        let pins = [
            ("1", "K", 1),
            ("2", "A", 1),
            ("3", "K", 2),
            ("4", "A", 2),
            ("5", "V", 0),
            ("6", "G", 3),
            ("7", "G", 3),
            ("8", "8", 3),
        ];
        let mut circuit = CircuitBuilder::<()>::new();
        let x = circuit.instantiate_part(CustomPart {
            pin_ids: pins.iter().map(|(pad, _, _)| *pad).collect(),
            kicad: Some(KicadPartInfo {
                pins: pins
                    .iter()
                    .map(|&(pad, name, unit)| {
                        let pin = KicadPinInfo::new(pad, Some(name), PinType::Passive);
                        (pad.to_string(), pin.with_unit(unit))
                    })
                    .collect(),
                units: vec!["A".into(), "B".into(), "PWR".into()],
                ..CustomPart::valid().kicad.unwrap()
            }),
            spice: None,
            ..CustomPart::valid()
        });
        let r: Vec<_> = (0..3)
            .map(|_| circuit.instantiate_part(Resistor("1k")))
            .collect();
        for (i, pad) in ["1", "3", "5"].into_iter().enumerate() {
            circuit.connect(x[pad], r[i]["1"]);
        }
        circuit.connect(x["6"], x["7"]);
        let netlist = circuit.build(&()).to_netlist().unwrap();
        let names: Vec<_> = summary(&netlist)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(
            names,
            [
                // K is not shared in its unit, though unit B has a K too.
                "Net-(X1A-K)",
                // A pin of every unit is named in the smallest of them.
                "Net-(X1A-V)",
                "Net-(X1B-K)",
                // G is shared in its unit.
                "Net-(X1PWR-G-Pad6)",
                "unconnected-(R1-Pad2)",
                "unconnected-(R2-Pad2)",
                "unconnected-(R3-Pad2)",
                // A pin named as its pad is written without the unit.
                "unconnected-(X1-Pad8)",
                "unconnected-(X1A-A-Pad2)",
                "unconnected-(X1B-A-Pad4)",
            ]
        );
    }

    #[derive(Debug, Clone)]
    struct Divider;
    impl SubcircuitGenerator for Divider {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();

        // Node 0: input (labeled "IN" inside), node 1: output.
        fn construct_subcircuit(
            &self,
            _options: &(),
            circuit: &mut CircuitBuilder<()>,
            interface: Self::Interface,
        ) {
            let [input, output] = interface;
            circuit.label(input, NetLabel::local("IN"));
            let top = circuit.instantiate_part(Named("top", Resistor("10k")));
            let bottom = circuit.instantiate_part(Named("bottom", Resistor("10k")));
            circuit.connect(input, top["1"]);
            circuit.connect(top["2"], output);
            circuit.connect(output, bottom["1"]);
            circuit.label(output, NetLabel::local("MID"));
            circuit.label(bottom["2"], NetLabel::global("GND"));
        }
    }

    #[test]
    fn test_hierarchical_names() {
        let mut circuit = CircuitBuilder::<()>::new();
        let first = circuit.instantiate_subcircuit(Named("first", Divider));
        let second = circuit.instantiate_subcircuit(Named("second", Divider));
        circuit.connect(first[1], second[0]);
        // A name in the outer circuit is preferred to one inside the subcircuit.
        circuit.label(first[0], NetLabel::local("ZZZ"));
        let netlist = circuit.build(&()).to_netlist().unwrap();

        assert_eq!(
            summary(&netlist),
            expected(&[
                // Natural order is case-sensitive.
                ("/ZZZ", &["R1.1"]),
                ("/first/MID", &["R1.2", "R2.1", "R3.1"]),
                ("/second/MID", &["R3.2", "R4.1"]),
                ("GND", &["R2.2", "R4.2"]),
            ])
        );
        let paths: Vec<_> = netlist
            .components
            .iter()
            .map(|c| c.path.to_string())
            .collect();
        assert_eq!(paths, vec!["/first/", "/first/", "/second/", "/second/"]);

        let warnings: Vec<_> = netlist.warnings.iter().map(|w| w.kind.clone()).collect();
        assert_eq!(
            warnings,
            vec![
                CircuitWarningKind::MultipleNetNames {
                    used: "/ZZZ".into(),
                    others: vec!["/first/IN".into()],
                },
                CircuitWarningKind::MultipleNetNames {
                    used: "/first/MID".into(),
                    others: vec!["/second/IN".into()],
                },
            ]
        );
        assert_eq!(netlist.warnings[0].notes.len(), 1);
        let warnings = netlist.warnings.clone();
        assert_eq!(
            netlist.clone().deny_warnings().unwrap_err().warnings,
            warnings
        );

        // Every net lists all its names, with the path of the instance each label is in.
        let names: Vec<_> = netlist.nets.iter().map(Net::label_names).collect();
        assert_eq!(
            names,
            vec![
                vec!["/ZZZ", "/first/IN"],
                vec!["/first/MID", "/second/IN"],
                vec!["/second/MID"],
                vec!["GND"],
            ]
        );
        let scopes: Vec<_> = netlist.nets[0]
            .labels
            .iter()
            .map(|label| label.scope.to_string())
            .collect();
        assert_eq!(scopes, vec!["/", "/first/"]);
    }

    /// As in KiCad, which has only the placed units in its schematic, a net is named after a pin of
    /// a placed unit. A net with no such pin keeps a name of its own.
    #[test]
    fn test_unplaced_units_do_not_name_nets() {
        let names = |units: &[u32]| -> Vec<String> {
            let mut circuit = CircuitBuilder::<()>::new();
            let d = circuit.shared_part(crate::test_parts::series_diodes());
            for &unit in units {
                circuit.place_unit(&d, unit);
            }
            let netlist = circuit.build(&()).to_netlist().unwrap();
            netlist.nets.into_iter().map(|net| net.name).collect()
        };
        assert_eq!(
            names(&[2]),
            [
                "unconnected-(D1A-A-Pad1)",
                "unconnected-(D1B-A-Pad6)",
                "unconnected-(D1B-K-Pad2)",
                "unconnected-(D1B-SUB-Pad3)",
            ]
        );
        let all = [
            "Net-(D1A-K)",
            "unconnected-(D1A-A-Pad1)",
            "unconnected-(D1A-SUB-Pad3)",
            "unconnected-(D1B-K-Pad2)",
        ];
        assert_eq!(names(&[1, 2]), all);
        assert_eq!(names(&[]), all);
    }

    #[test]
    fn test_net_class_without_pins_is_warned() {
        let warnings = |label: bool| {
            let mut circuit = CircuitBuilder::<()>::new();
            circuit.instantiate_part(Resistor("1k"));
            let node = circuit.add_node();
            circuit.net_class(node, "HV");
            if label {
                circuit.label(node, NetLabel::global("VBUS"));
            }
            let warnings = circuit.build(&()).to_netlist().unwrap().warnings;
            let kinds = warnings.into_iter().map(|warning| warning.kind);
            kinds.collect::<Vec<_>>()
        };
        let classes = vec!["HV".into()];
        assert_eq!(
            warnings(false),
            [CircuitWarningKind::NetClassWithoutPins { classes }]
        );
        let names = vec!["VBUS".into()];
        assert_eq!(warnings(true), [CircuitWarningKind::LabelOnlyNet { names }]);
    }

    #[test]
    fn test_invalid_net_classes() {
        let mut circuit = CircuitBuilder::<()>::new();
        let r = circuit.instantiate_part(Resistor("1k"));
        let invalid = ["", "A,B", "Default", "A\nB"];
        for class in invalid {
            circuit.net_class(r["1"], class);
        }
        let errors = circuit.build(&()).to_netlist().unwrap_err().errors;
        let names: Vec<_> = (errors.iter())
            .map(|error| match &error.kind {
                CircuitErrorKind::InvalidName { name, .. } => name.as_str(),
                kind => panic!("{kind:?}"),
            })
            .collect();
        assert_eq!(names, invalid);
    }

    #[test]
    fn test_label_only_net_is_warned() {
        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(Resistor("1k"));
        let node = circuit.add_node();
        circuit.label(node, NetLabel::global("VBUS"));
        let netlist = circuit.build(&()).to_netlist().unwrap();
        assert_eq!(netlist.nets.len(), 2);
        assert_eq!(
            netlist
                .warnings
                .iter()
                .map(|w| w.kind.clone())
                .collect::<Vec<_>>(),
            vec![CircuitWarningKind::LabelOnlyNet {
                names: vec!["VBUS".into()]
            }]
        );
    }

    /// The `(local, global)` names of the [`CircuitWarningKind::SameLocalGlobalName`] warnings.
    fn same_names(circuit: CircuitBuilder<()>) -> Vec<(String, String)> {
        let warnings = circuit.build(&()).to_netlist().unwrap().warnings;
        (warnings.into_iter())
            .filter_map(|warning| match warning.kind {
                CircuitWarningKind::SameLocalGlobalName { local, global } => {
                    assert_eq!(warning.notes.len(), 1);
                    Some((local, global))
                }
                _ => None,
            })
            .collect()
    }

    fn name_pair(local: &str, global: &str) -> (String, String) {
        (local.into(), global.into())
    }

    #[test]
    fn test_same_local_and_global_name_is_warned() {
        let names = |labels: [&[NetLabel]; 3]| {
            let mut circuit = CircuitBuilder::<()>::new();
            for labels in labels {
                let r = circuit.instantiate_part(Resistor("1k"));
                for label in labels {
                    circuit.label(r["1"], label.clone());
                }
            }
            same_names(circuit)
        };
        let (local, global) = (NetLabel::local, NetLabel::global);
        // Once, also for several labels.
        assert_eq!(
            names([&[local("GND")], &[global("GND")], &[local("GND")]]),
            [name_pair("/GND", "GND")]
        );
        // Also for names that are not the ones of the nets.
        assert_eq!(
            names([
                &[local("GND"), global("A")],
                &[global("GND"), global("B")],
                &[]
            ]),
            [name_pair("/GND", "GND")]
        );
        assert_eq!(names([&[local("VSS")], &[global("GND")], &[]]), []);
        // One net with both.
        assert_eq!(
            names([
                &[local("GND"), global("GND")],
                &[global("GND")],
                &[local("GND")]
            ]),
            []
        );
    }

    /// A resistor with the label on a pin, in a subcircuit.
    #[derive(Debug, Clone)]
    struct Labeled(NetLabel);
    impl SubcircuitGenerator for Labeled {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();

        fn construct_subcircuit(
            &self,
            _options: &(),
            circuit: &mut CircuitBuilder<()>,
            _interface: Self::Interface,
        ) {
            let r = circuit.instantiate_part(Resistor("1k"));
            circuit.label(r["1"], self.0.clone());
        }
    }

    /// A global label inside the instance of the local label counts, one around it or on another board
    /// does not.
    #[test]
    fn test_same_local_and_global_name_in_subcircuits() {
        let names = |outer: NetLabel, inner: NetLabel, board: bool| {
            let mut circuit = CircuitBuilder::<()>::new();
            let r = circuit.instantiate_part(Resistor("1k"));
            circuit.label(r["1"], outer);
            if board {
                circuit.instantiate_board(Named("sub", Labeled(inner)));
            } else {
                circuit.instantiate_subcircuit(Named("sub", Labeled(inner)));
            }
            same_names(circuit)
        };
        let (local, global) = (|| NetLabel::local("GND"), || NetLabel::global("GND"));
        assert_eq!(names(local(), global(), false), [name_pair("/GND", "GND")]);
        assert_eq!(names(global(), local(), false), []);
        assert_eq!(names(local(), global(), true), []);
        assert_eq!(names(global(), local(), true), []);
    }

    #[test]
    fn test_errors_keep_warnings() {
        let mut circuit = CircuitBuilder::<()>::new();
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.label(r["1"], NetLabel::global("A"));
        circuit.label(r["1"], NetLabel::global("B"));
        circuit.instantiate_part(Named("X", Resistor("1k")));
        circuit.instantiate_part(Named("X", Resistor("1k")));
        let errors = circuit.build(&()).to_netlist().unwrap_err();

        assert!(matches!(
            errors.errors[..],
            [CircuitError {
                kind: CircuitErrorKind::DuplicateInstanceName { .. },
                ..
            }]
        ));
        assert_eq!(
            errors
                .warnings
                .iter()
                .map(|w| w.kind.clone())
                .collect::<Vec<_>>(),
            vec![CircuitWarningKind::MultipleNetNames {
                used: "A".into(),
                others: vec!["B".into()],
            }]
        );
        let message = errors.to_string();
        let error = message.find("error: ").unwrap();
        let warning = message
            .find("\nwarning: net \"A\" is also named \"B\"")
            .unwrap();
        assert!(error < warning, "{message}");
    }

    #[test]
    fn test_parts_without_kicad_info_use_pin_ids() {
        let mut circuit = CircuitBuilder::<()>::new();
        let v = circuit.instantiate_part(IndependentSource::voltage(5.0));
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(v[IndependentSource::P], r["1"]);
        circuit.connect(v[IndependentSource::N], r["2"]);
        let v2 = circuit.instantiate_part(IndependentSource::voltage(5.0));
        circuit.connect(v2[IndependentSource::P], v2[IndependentSource::N]);
        let netlist = circuit.build(&()).to_netlist().unwrap();
        assert_eq!(
            summary(&netlist),
            expected(&[
                ("Net-(R1-Pad1)", &["R1.1", "V1.p"]),
                ("Net-(R1-Pad2)", &["R1.2", "V1.n"]),
                ("Net-(V2-n)", &["V2.n", "V2.p"]),
            ])
        );
    }

    #[test]
    fn test_errors_are_collected() {
        let mut circuit = CircuitBuilder::<()>::new();
        let line1 = line!() + 1;
        let a = circuit.instantiate_part(CustomPart {
            pin_ids: vec!["1", "1", "2"],
            ..CustomPart::valid()
        });
        let line2 = line!() + 1;
        circuit.instantiate_part(CustomPart {
            internal_connections: vec![vec!["1", "3"]],
            ..CustomPart::valid()
        });
        // Collides with the name of the unnamed net of a["2"].
        let line3 = line!() + 1;
        circuit.label(a["1"], NetLabel::global("unconnected-(X1-Pad2)"));
        let errors = circuit.build(&()).to_netlist().unwrap_err().errors;

        let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                CircuitErrorKind::DuplicatePinId {
                    ref_name: "X1".into(),
                    pin_id: "1".into()
                },
                CircuitErrorKind::UnknownPinId {
                    ref_name: "X2".into(),
                    pin_id: "3".into()
                },
                CircuitErrorKind::DuplicateNetName {
                    name: "unconnected-(X1-Pad2)".into()
                },
            ]
        );
        let lines: Vec<_> = errors
            .iter()
            .map(|e| e.trace.innermost().unwrap().line())
            .collect();
        assert_eq!(lines[..2], [line1, line2]);
        assert!(lines[2] == line3 || errors[2].notes[0].trace.innermost().unwrap().line() == line3);
    }

    /// [`Part::unit_pins`] agreeing with the KiCad units is accepted; unknown pins, pins with
    /// several roles, roles named like a common pin and units other than KiCad's are reported.
    #[test]
    fn test_unit_pins_are_checked() {
        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(crate::test_parts::dual_comparator());
        assert!(circuit.build(&()).to_netlist().is_ok());

        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(CustomPart {
            unit_pins: vec![
                vec![("out", "1"), ("in_n", "2"), ("in_p", "9"), ("4", "3")],
                vec![("out", "7"), ("in_n", "6"), ("in_p", "5"), ("x", "1")],
            ],
            ..crate::test_parts::dual_comparator()
        });
        // Unit 1 of the part is unit 2 in KiCad.
        circuit.instantiate_part(CustomPart {
            unit_pins: vec![vec![("out", "7"), ("in_n", "6"), ("in_p", "5")]],
            ..crate::test_parts::dual_comparator()
        });
        let errors = circuit.build(&()).to_netlist().unwrap_err().errors;
        let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
        let mismatch =
            |ref_name: &str, pin_id: &str, unit, kicad_unit| CircuitErrorKind::UnitPinMismatch {
                ref_name: ref_name.into(),
                pin_id: pin_id.into(),
                unit,
                kicad_unit,
            };
        assert_eq!(
            kinds,
            vec![
                CircuitErrorKind::UnknownPinId {
                    ref_name: "U1".into(),
                    pin_id: "9".into()
                },
                CircuitErrorKind::DuplicateUnitPin {
                    ref_name: "U1".into(),
                    pin_id: "1".into()
                },
                CircuitErrorKind::UnitRoleCollision {
                    ref_name: "U1".into(),
                    unit: 1,
                    role: "4".into()
                },
                mismatch("U2", "1", 0, 1),
                mismatch("U2", "2", 0, 1),
                mismatch("U2", "3", 0, 1),
                mismatch("U2", "5", 1, 2),
                mismatch("U2", "6", 1, 2),
                mismatch("U2", "7", 1, 2),
            ]
        );
        assert_eq!(
            errors[1].to_string().lines().next().unwrap(),
            "error: U1: pin ID \"1\" has more than one role in the units of the part"
        );
        assert_eq!(
            errors[3].to_string().lines().next().unwrap(),
            "error: U2: pin ID \"1\" is in no unit of the part's units but in unit 1 of its KiCad pin information"
        );
    }

    /// Pins of [`Part::schematic_symbols`] that the part does not have are reported, once each; a pin
    /// on several symbols is accepted.
    #[test]
    fn test_schematic_symbols_are_checked() {
        use crate::{parts::PartExt, schematic::SchematicSymbol};
        let op_amp = |supply: &str, output| {
            SchematicSymbol::op_amp_with_supplies("3", "2", output, supply, "4")
        };
        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(
            crate::test_parts::dual_comparator()
                .with_schematic_symbols([op_amp("8", "1"), op_amp("8", "7")]),
        );
        assert!(circuit.build(&()).to_netlist().is_ok());

        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(
            crate::test_parts::dual_comparator()
                .with_schematic_symbols([op_amp("vcc", "1"), op_amp("vcc", "out")]),
        );
        let errors = circuit.build(&()).to_netlist().unwrap_err().errors;
        let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
        let unknown = |pin_id: &str| CircuitErrorKind::UnknownPinId {
            ref_name: "U1".into(),
            pin_id: pin_id.into(),
        };
        assert_eq!(kinds, [unknown("out"), unknown("vcc")]);
    }

    /// The pins of [`Part::global_labels`] get global labels: unknown pin IDs and invalid names
    /// are reported.
    #[test]
    fn test_global_labels_of_parts() {
        let mut circuit = CircuitBuilder::<()>::new();
        let a = circuit.instantiate_part(CustomPart {
            global_labels: vec![("2", "GND")],
            ..CustomPart::valid()
        });
        circuit.label(a["1"], NetLabel::global("GND"));
        let netlist = circuit.build(&()).to_netlist().unwrap();
        assert_eq!(summary(&netlist), expected(&[("GND", &["X1.1", "X1.2"])]));

        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(CustomPart {
            global_labels: vec![("3", "VCC"), ("1", "{x}")],
            ..CustomPart::valid()
        });
        let errors = circuit.build(&()).to_netlist().unwrap_err().errors;
        let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
        assert!(
            matches!(&kinds[..], [
                CircuitErrorKind::InvalidName { name, .. },
                CircuitErrorKind::UnknownPinId { pin_id, .. },
            ] if name == "{x}" && pin_id == "3"),
            "{kinds:?}"
        );
    }

    #[test]
    fn test_internal_connections_and_escaped_pin_names() {
        let mut circuit = CircuitBuilder::<()>::new();
        circuit.instantiate_part(MultiGndIc);
        let netlist = circuit.build(&()).to_netlist().unwrap();
        assert_eq!(
            summary(&netlist),
            expected(&[
                ("Net-(U1-GND-Pad10)", &["U1.gnd_a", "U1.gnd_b", "U1.gnd_c"]),
                ("unconnected-(U1-I{slash}O-Pad3)", &["U1.io"]),
                ("unconnected-(U1-VCC-Pad1)", &["U1.vcc"]),
            ])
        );
    }
}
