//! Parts whose units are placed in different (sub)circuits: [`CircuitBuilder::shared_part`] and
//! [`CircuitBuilder::place_unit`].

use std::{
    collections::{BTreeSet, HashMap, HashSet, hash_map::Entry},
    panic::Location,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use petgraph::graph::NodeIndex;

use super::{
    CircuitBuilder, ExpandedCircuit, IntoPart, UnitNodes, add_pin_nodes, nodes::unit_or_panic,
};
use crate::{
    error::{CircuitError, CircuitErrorKind},
    naming::HierPath,
    parts::{Part, PartInstance},
    trace::{Loc, Trace},
};

/// Identifies a part instantiated by [`CircuitBuilder::shared_part`], unique in the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SharedPartId(u64);

impl SharedPartId {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        SharedPartId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The units of a shared part placed so far, kept with the part instance.
#[derive(Debug, Clone)]
pub(crate) struct SharedUnits {
    id: SharedPartId,
    /// The placed units, from 1.
    pub placed: BTreeSet<u32>,
    /// Whether the part stands in for a part outside the circuit
    /// ([`ExpandedCircuit::stand_in_foreign_parts`]): its units that are not placed are not
    /// reported.
    pub stand_in: bool,
    /// The pins of a stand-in that are left to the circuit outside, as those of units that are not
    /// placed: the pins common to every unit that no placement connects.
    pub outside_pins: BTreeSet<String>,
}

/// The part of a [`SharedPart`] and the nodes of its pins in the circuit that has it, to stand in
/// for it where it is not ([`ExpandedCircuit::stand_in_foreign_parts`]).
#[derive(Debug)]
struct SharedPartSource {
    part: Box<dyn Part>,
    pin_mapping: HashMap<String, NodeIndex>,
}

/// A part instance whose units are placed one by one, possibly in different subcircuits, like the
/// units of a KiCad symbol on several sheets: what [`CircuitBuilder::shared_part`] returns, for
/// [`CircuitBuilder::place_unit`].
///
/// Pass it to the generators of the subcircuits that place its units (a field of the generator).
/// It does not give the nodes of the part itself: place a unit to connect to its pins.
///
/// Two `SharedPart`s are equal if they are the same part (clones of the same `shared_part` result).
#[derive(Clone)]
pub struct SharedPart {
    id: SharedPartId,
    /// The instance name of the part.
    name: String,
    /// The nodes of each unit, in the circuit that has the part.
    units: Vec<UnitNodes>,
    source: Rc<SharedPartSource>,
}

impl PartialEq for SharedPart {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for SharedPart {}

impl std::fmt::Debug for SharedPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedPart")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("units", &self.units)
            .finish_non_exhaustive()
    }
}

impl SharedPart {
    /// The instance name of the part in the (sub)circuit that has it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The number of units ([`Part::unit_pins`]).
    pub fn unit_count(&self) -> u32 {
        u32::try_from(self.units.len()).unwrap_or(u32::MAX)
    }
}

/// A unit placed by [`CircuitBuilder::place_unit`], until it is connected to its part.
#[derive(Debug, Clone)]
pub(super) struct UnitPlacement {
    part: SharedPartId,
    /// The instance name of the part, for the errors.
    part_name: String,
    source: Rc<SharedPartSource>,
    unit: u32,
    /// Each pin of the unit: the node of the part's pin in the circuit that has the part, and the
    /// node of the placement.
    pins: Vec<(NodeIndex, NodeIndex)>,
    location: Loc,
    trace: Trace,
}

impl UnitPlacement {
    /// Whether `node` is that of a pin of the placement.
    pub(super) fn has_node(&self, node: NodeIndex) -> bool {
        self.pins.iter().any(|&(_, placed)| placed == node)
    }

    /// This placement, in the circuit that a subcircuit with the nodes `index_map` is merged into
    /// at `location`. The nodes of the part are outside the subcircuit and stay as they are.
    pub(super) fn merged(
        mut self,
        index_map: &HashMap<NodeIndex, NodeIndex>,
        location: Loc,
    ) -> Self {
        for (_, node) in &mut self.pins {
            *node = index_map[node];
        }
        self.trace = self.trace.prepended(location);
        self
    }
}

impl<B> CircuitBuilder<B> {
    /// Instantiates a part whose units are placed one by one with [`place_unit`], in this circuit
    /// or in the subcircuits inside it, like the units of a KiCad symbol on several sheets.
    ///
    /// The part belongs to this circuit: its reference, UUID and path are those of a part
    /// instantiated here with [`instantiate_part`](Self::instantiate_part), which also names it
    /// in the same way. Each placement connects the pins of its unit and the pins common to every
    /// unit; the common pins of all the placements are one net. As in KiCad, the pins of a unit
    /// that is not placed are left out of the KiCad netlist and of ERC, which reports the unit
    /// ([`ErcRule::MissingUnit`](crate::erc::ErcRule::MissingUnit) and the rules after it).
    ///
    /// The units are those of [`Part::unit_pins`]. A subcircuit is
    /// generated for each of its instances, so a shared part made inside a subcircuit is a
    /// different part in each instance.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     circuit::{CircuitBuilder, Named, PartNodes, SharedPart},
    ///     parts::{Part, UnitPins},
    ///     subcircuit::SubcircuitGenerator,
    /// };
    ///
    /// // A dual comparator: unit 1 on pins 1 to 3, unit 2 on pins 5 to 7, power on 4 and 8.
    /// #[derive(Debug, Clone)]
    /// struct DualComparator;
    ///
    /// impl Part for DualComparator {
    ///     type Pins = PartNodes;
    ///
    ///     fn ref_prefix(&self) -> String {
    ///         "U".to_string()
    ///     }
    ///     fn pin_ids(&self) -> Vec<String> {
    ///         (1..=8).map(|pin| pin.to_string()).collect()
    ///     }
    ///     fn value(&self) -> String {
    ///         "LM393".to_string()
    ///     }
    ///     fn unit_pins(&self) -> Vec<UnitPins> {
    ///         vec![
    ///             UnitPins::new([("out", "1"), ("in_n", "2"), ("in_p", "3")]),
    ///             UnitPins::new([("out", "7"), ("in_n", "6"), ("in_p", "5")]),
    ///         ]
    ///     }
    /// }
    ///
    /// // A channel using one unit of the comparator.
    /// #[derive(Debug, Clone)]
    /// struct Channel {
    ///     comparator: SharedPart,
    ///     unit: u32,
    /// }
    ///
    /// impl SubcircuitGenerator for Channel {
    ///     type Options = ();
    ///     type Interface = [cuprite_wire::circuit::Node; 2];
    ///     type ProbePoints = ();
    ///
    ///     fn construct_subcircuit(
    ///         &self,
    ///         _options: &(),
    ///         c: &mut CircuitBuilder,
    ///         [input, output]: Self::Interface,
    ///     ) {
    ///         let u = c.place_unit(&self.comparator, self.unit);
    ///         c.connect(u["in_p"], input);
    ///         c.connect(u["out"], output);
    ///     }
    /// }
    ///
    /// let mut c = CircuitBuilder::new();
    /// let comparator = c.shared_part(Named("U_CMP", DualComparator));
    /// for unit in 1..=2 {
    ///     let [_input, _output] = c.instantiate_subcircuit(Channel {
    ///         comparator: comparator.clone(),
    ///         unit,
    ///     });
    /// }
    /// let netlist = c.build(&()).to_netlist().unwrap();
    /// assert_eq!(netlist.components.len(), 1);
    /// ```
    ///
    /// [`place_unit`]: Self::place_unit
    #[track_caller]
    pub fn shared_part(&mut self, part: impl IntoPart) -> SharedPart {
        let (nodes, name) = self.add_part(part, Location::caller());
        let id = SharedPartId::new();
        self.shared_parts.push(id);
        // The part was just added.
        let index = self.parts.len() - 1;
        let part = &mut self.parts[index];
        part.shared = Some(SharedUnits {
            id,
            placed: BTreeSet::new(),
            stand_in: false,
            outside_pins: BTreeSet::new(),
        });
        let source = Rc::new(SharedPartSource {
            part: part.part.clone(),
            pin_mapping: part.pin_mapping.clone(),
        });
        SharedPart {
            id,
            name,
            units: nodes.units().to_vec(),
            source,
        }
    }

    /// Places the unit `unit` (from 1) of `part` in this circuit, and returns the nodes of its
    /// pins: those of the unit keyed by their role, then the common pins keyed by their pin IDs,
    /// as [`PartNodes::unit`](super::PartNodes::unit).
    ///
    /// The nodes are connected to the part when the circuit that has the part
    /// ([`shared_part`](Self::shared_part)) is built. Placing a unit twice is reported as
    /// [`CircuitErrorKind::DuplicateUnitPlacement`], placing it outside that circuit and the
    /// subcircuits inside it as [`CircuitErrorKind::ForeignSharedPart`], and placing it on a board
    /// ([`instantiate_board`](Self::instantiate_board)) that does not have the part as
    /// [`CircuitErrorKind::SharedPartAcrossBoards`]; such a placement is not connected. A
    /// subcircuit that places units of a part outside it can be checked alone with
    /// [`check_subcircuit`](crate::erc::check_subcircuit), which puts the part in it.
    ///
    /// # Panics
    ///
    /// If the part has no such unit.
    #[track_caller]
    pub fn place_unit(&mut self, part: &SharedPart, unit: u32) -> UnitNodes {
        let location = Location::caller();
        let owner = format_args!("the shared part {:?}", part.name);
        let part_unit = unit_or_panic(&part.units, unit, owner);
        let mut pins = Vec::with_capacity(part_unit.len());
        let mut keyed = Vec::with_capacity(part_unit.len());
        for (key, part_node) in part_unit {
            let node = self.add_node_at(location);
            pins.push((part_node.index(), node.index()));
            keyed.push((key.to_string(), node));
        }
        self.placements.push(UnitPlacement {
            part: part.id,
            part_name: part.name.clone(),
            source: Rc::clone(&part.source),
            unit,
            pins,
            location,
            trace: Trace::new(location),
        });
        UnitNodes::new(unit, keyed)
    }
}

impl ExpandedCircuit {
    /// Connects the placements of the units of `shared_parts` (the shared parts of this circuit)
    /// to their parts, records the placed units, and reports the units placed twice. Keeps the
    /// other placements.
    pub(super) fn resolve_placements(&mut self, shared_parts: &[SharedPartId]) {
        if shared_parts.is_empty() {
            return;
        }
        let mut placed = HashMap::<(SharedPartId, u32), Trace>::new();
        for placement in std::mem::take(&mut self.placements) {
            if !shared_parts.contains(&placement.part) {
                self.placements.push(placement);
                continue;
            }
            match placed.entry((placement.part, placement.unit)) {
                Entry::Occupied(first) => self.errors.push(
                    CircuitError::new(
                        CircuitErrorKind::DuplicateUnitPlacement {
                            part: placement.part_name,
                            unit: placement.unit,
                        },
                        placement.trace,
                    )
                    .with_note("the unit is first placed here", first.get().clone()),
                ),
                Entry::Vacant(entry) => {
                    entry.insert(placement.trace);
                    let shared = self
                        .parts
                        .iter_mut()
                        .find_map(|part| part.shared.as_mut().filter(|s| s.id == placement.part))
                        .expect("a shared part of this circuit is one of its parts");
                    shared.placed.insert(placement.unit);
                    for (part_node, node) in placement.pins {
                        self.nets.add_edge(part_node, node, placement.location);
                        // The allowances and connections are about the pin of the part.
                        let allowances = std::mem::take(&mut self.nets[node].allowances);
                        self.nets[part_node].allowances.extend(allowances);
                        let connections = std::mem::take(&mut self.nets[node].connections);
                        self.nets[part_node].connections.extend(connections);
                    }
                }
            }
        }
    }

    /// Puts a stand-in for each part whose units are placed in this circuit but that is outside it,
    /// and connects the placements to it: the part, with the same instance name, as if it were
    /// instantiated in this circuit at the first placement of its units. ERC checks the pins of
    /// the placed units as those of a part, and does not report the units that are not placed
    /// (the part is outside), nor the pins common to every unit that no placement connects to
    /// anything (the circuit outside may connect them). For
    /// [`check_subcircuit`](crate::erc::check_subcircuit), on a subcircuit alone.
    pub(crate) fn stand_in_foreign_parts(&mut self) {
        // For each part, its nodes in the circuit that has it -> those of its stand-in.
        let mut stand_in_nodes = HashMap::<SharedPartId, HashMap<NodeIndex, NodeIndex>>::new();
        let mut stand_ins = Vec::new();
        for placement in &self.placements {
            let Entry::Vacant(entry) = stand_in_nodes.entry(placement.part) else {
                continue;
            };
            let source = &placement.source;
            let pin_mapping = add_pin_nodes(
                &mut self.nets,
                source.part.as_ref(),
                &placement.trace,
                &mut self.errors,
            );
            entry.insert(
                source
                    .pin_mapping
                    .iter()
                    .map(|(pin, &node)| (node, pin_mapping[pin]))
                    .collect(),
            );
            self.parts.push(PartInstance {
                part: source.part.clone(),
                pin_mapping,
                name: placement.part_name.clone(),
                path: HierPath::default(),
                board: None,
                trace: placement.trace.clone(),
                shared: Some(SharedUnits {
                    id: placement.part,
                    placed: BTreeSet::new(),
                    stand_in: true,
                    outside_pins: BTreeSet::new(),
                }),
            });
            stand_ins.push((placement.part, self.parts.len() - 1));
        }
        // The nodes of the stand-ins' pins that a placement connects to something.
        let mut connected = HashSet::new();
        for placement in &mut self.placements {
            let nodes = &stand_in_nodes[&placement.part];
            for (part_node, node) in &mut placement.pins {
                *part_node = nodes[part_node];
                let info = &self.nets[*node];
                if self.nets.neighbors(*node).next().is_some()
                    || !info.labels.is_empty()
                    || !info.marks.is_empty()
                {
                    connected.insert(*part_node);
                }
            }
        }
        for &(_, index) in &stand_ins {
            let part = &mut self.parts[index];
            let in_units: HashSet<String> = part
                .part
                .unit_pins()
                .into_iter()
                .flat_map(|unit| unit.pins.into_values())
                .collect();
            let outside_pins = part
                .pin_mapping
                .iter()
                .filter(|(pin, node)| !in_units.contains(*pin) && !connected.contains(*node))
                .map(|(pin, _)| pin.clone())
                .collect();
            if let Some(shared) = &mut part.shared {
                shared.outside_pins = outside_pins;
            }
        }
        let ids: Vec<_> = stand_ins.into_iter().map(|(id, _)| id).collect();
        self.resolve_placements(&ids);
    }

    /// Reports the placements left in the circuit of the board `board`: their parts are not on it.
    pub(super) fn report_placements_across_boards(&mut self, board: &str) {
        for placement in std::mem::take(&mut self.placements) {
            self.errors.push(CircuitError::new(
                CircuitErrorKind::SharedPartAcrossBoards {
                    part: placement.part_name,
                    unit: placement.unit,
                    board: board.to_string(),
                },
                placement.trace,
            ));
        }
    }

    /// Reports the placements left after building the circuit: their parts are not in it.
    pub(super) fn report_foreign_placements(&mut self) {
        for placement in std::mem::take(&mut self.placements) {
            self.errors.push(CircuitError::new(
                CircuitErrorKind::ForeignSharedPart {
                    part: placement.part_name,
                    unit: placement.unit,
                },
                placement.trace,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        circuit::{BuiltCircuit, CircuitBuilder, Named, Node, SharedPart},
        error::CircuitErrorKind,
        subcircuit::SubcircuitGenerator,
        test_parts::{CustomPart, dual_comparator},
    };

    /// The pins (`U1.7`) of each net with more than one pin, sorted.
    fn connected_pins(circuit: &BuiltCircuit) -> Vec<Vec<String>> {
        let netlist = circuit.to_netlist().unwrap();
        let mut nets: Vec<Vec<String>> = netlist
            .nets
            .iter()
            .filter(|net| net.nodes.len() > 1)
            .map(|net| {
                let mut pins: Vec<_> = net
                    .nodes
                    .iter()
                    .map(|node| {
                        let component = &netlist.components[node.component];
                        format!("{}.{}", component.ref_name, node.pin_id)
                    })
                    .collect();
                pins.sort();
                pins
            })
            .collect();
        nets.sort();
        nets
    }

    fn error_kinds(circuit: &BuiltCircuit) -> Vec<CircuitErrorKind> {
        circuit
            .errors()
            .iter()
            .map(|error| error.kind.clone())
            .collect()
    }

    fn resistor() -> CustomPart {
        CustomPart {
            ref_prefix: "R",
            ..CustomPart::valid()
        }
    }

    /// Places a unit of `part` and connects a resistor between its output and the common pin 4.
    #[derive(Debug, Clone)]
    struct Channel {
        part: SharedPart,
        unit: u32,
    }

    impl SubcircuitGenerator for Channel {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
            let u = c.place_unit(&self.part, self.unit);
            let r = c.instantiate_part(resistor());
            c.connect(u["out"], r["1"]);
            c.connect(u["4"], r["2"]);
        }
    }

    #[test]
    fn test_units_placed_in_subcircuits() {
        let mut c = CircuitBuilder::new();
        let u = c.shared_part(Named("U_CMP", dual_comparator()));
        assert_eq!(u.name(), "U_CMP");
        assert_eq!(u.unit_count(), 2);
        for unit in [2, 1] {
            c.instantiate_subcircuit(Channel {
                part: u.clone(),
                unit,
            });
        }
        let built = c.build(&());
        assert_eq!(error_kinds(&built), []);
        assert_eq!(
            connected_pins(&built),
            [
                vec!["R1.1", "U1.7"],
                vec!["R1.2", "R2.2", "U1.4"],
                vec!["R2.1", "U1.1"],
            ]
        );
        let netlist = built.to_netlist().unwrap();
        assert_eq!(netlist.components.len(), 3);
        let part = &netlist.components[0];
        assert_eq!(part.instance_path(), "/U_CMP");
    }

    #[test]
    fn test_unplaced_units() {
        let mut c = CircuitBuilder::new();
        let u = c.shared_part(dual_comparator());
        c.instantiate_subcircuit(Channel {
            part: u.clone(),
            unit: 2,
        });
        c.instantiate_part(dual_comparator());
        let netlist = c.build(&()).to_netlist().unwrap();
        let shared = &netlist.components[0];
        assert_eq!(shared.unplaced_units(), [1]);
        let placed: Vec<_> = ["1", "2", "3", "4", "5", "6", "7", "8"]
            .into_iter()
            .filter(|pin| shared.is_pin_placed(pin))
            .collect();
        assert_eq!(placed, ["4", "5", "6", "7", "8"]);
        let instantiated = &netlist.components[1];
        assert_eq!(instantiated.unplaced_units(), [] as [u32; 0]);
        assert!(instantiated.is_pin_placed("1"));
    }

    #[test]
    fn test_unit_placed_in_the_circuit_of_the_part() {
        let mut c = CircuitBuilder::new();
        let u = c.shared_part(dual_comparator());
        let a = c.place_unit(&u, 1);
        assert_eq!(a.unit(), 1);
        assert_eq!(
            a.keys().collect::<Vec<_>>(),
            ["in_n", "in_p", "out", "4", "8"]
        );
        let r = c.instantiate_part(resistor());
        c.connect(a["in_p"], r["1"]);
        c.connect(a["8"], r["2"]);
        let built = c.build(&());
        assert_eq!(error_kinds(&built), []);
        assert_eq!(
            connected_pins(&built),
            [vec!["R1.1", "U1.3"], vec!["R1.2", "U1.8"]]
        );
    }

    /// A subcircuit with its own shared part: unit 1 in a channel, unit 2 here.
    #[derive(Debug, Clone)]
    struct Window;

    impl SubcircuitGenerator for Window {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, [input]: [Node; 1]) {
            let u = c.shared_part(dual_comparator());
            c.instantiate_subcircuit(Channel {
                part: u.clone(),
                unit: 1,
            });
            let b = c.place_unit(&u, 2);
            c.connect(b["in_p"], input);
        }
    }

    #[test]
    fn test_each_subcircuit_instance_has_its_own_shared_part() {
        let mut c = CircuitBuilder::new();
        let r = c.instantiate_part(resistor());
        let [a] = c.instantiate_subcircuit(Window);
        let [b] = c.instantiate_subcircuit(Window);
        c.connect(r["1"], a);
        c.connect(r["2"], b);
        let built = c.build(&());
        assert_eq!(error_kinds(&built), []);
        let netlist = built.to_netlist().unwrap();
        let paths: Vec<_> = netlist
            .components
            .iter()
            .map(|component| (component.ref_name.as_str(), component.instance_path()))
            .collect();
        assert_eq!(
            paths,
            [
                ("R1", "/R#1".to_string()),
                ("U1", "/Window#1/U#1".to_string()),
                ("R2", "/Window#1/Channel#1/R#1".to_string()),
                ("U2", "/Window#2/U#1".to_string()),
                ("R3", "/Window#2/Channel#1/R#1".to_string()),
            ]
        );
        assert_eq!(
            connected_pins(&built),
            [
                vec!["R1.1", "U1.5"],
                vec!["R1.2", "U2.5"],
                vec!["R2.1", "U1.1"],
                vec!["R2.2", "U1.4"],
                vec!["R3.1", "U2.1"],
                vec!["R3.2", "U2.4"],
            ]
        );
    }

    #[test]
    fn test_duplicate_placement() {
        let mut c = CircuitBuilder::new();
        let u = c.shared_part(dual_comparator());
        let first_line = line!() + 1;
        c.place_unit(&u, 2);
        let second_line = line!() + 1;
        let second = c.place_unit(&u, 2);
        let r = c.instantiate_part(resistor());
        c.connect(second["out"], r["1"]);
        let built = c.build(&());
        let [error] = built.errors() else {
            panic!("{:?}", built.errors());
        };
        assert_eq!(
            error.kind,
            CircuitErrorKind::DuplicateUnitPlacement {
                part: "U#1".to_string(),
                unit: 2
            }
        );
        assert_eq!(error.trace.0[0].line(), second_line);
        assert_eq!(error.notes[0].trace.0[0].line(), first_line);
        assert_eq!(
            error.to_string().lines().next().unwrap(),
            "error: unit 2 of the shared part \"U#1\" is placed more than once"
        );
    }

    #[test]
    fn test_placement_of_a_part_of_another_circuit() {
        let mut other = CircuitBuilder::<()>::new();
        let u = other.shared_part(dual_comparator());
        let mut c = CircuitBuilder::new();
        let line = line!() + 1;
        let a = c.place_unit(&u, 1);
        let r = c.instantiate_part(resistor());
        c.connect(a["out"], r["1"]);
        let built = c.build(&());
        let [error] = built.errors() else {
            panic!("{:?}", built.errors());
        };
        assert_eq!(
            error.kind,
            CircuitErrorKind::ForeignSharedPart {
                part: "U#1".to_string(),
                unit: 1
            }
        );
        assert_eq!(error.trace.0[0].line(), line);
        // The part of `other` is built without the placement.
        let built = other.build(&());
        assert_eq!(error_kinds(&built), []);
        assert_eq!(connected_pins(&built), Vec::<Vec<String>>::new());
    }

    #[test]
    #[should_panic(expected = "the shared part \"U#1\" has no unit 3 (units: 1 to 2)")]
    fn test_place_unit_panics_on_an_unknown_unit() {
        let mut c = CircuitBuilder::<()>::new();
        let u = c.shared_part(dual_comparator());
        c.place_unit(&u, 3);
    }

    #[test]
    #[should_panic(expected = "the shared part \"X#1\" has no unit 1 (it has no units)")]
    fn test_place_unit_panics_on_a_part_without_units() {
        let mut c = CircuitBuilder::<()>::new();
        let u = c.shared_part(CustomPart::valid());
        c.place_unit(&u, 1);
    }
}
