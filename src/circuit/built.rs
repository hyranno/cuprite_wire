//! Circuits with their subcircuits expanded: [`BuiltCircuit`] and its [`Board`]s.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use petgraph::{graph::NodeIndex, unionfind::UnionFind, visit::EdgeRef};

#[cfg(doc)]
use super::CircuitBuilder;
use super::{
    NetGraph, Node, NodeClass, NodeInfo, NodeOwners, References, references::number_parts,
    shared::UnitPlacement,
};
use crate::{
    erc::{ErcMark, NodeMark, PinAllowance},
    error::{CircuitError, CircuitErrorKind, CircuitWarning},
    naming::{HierPath, NetLabel, NodeLabel},
    parts::PartInstance,
    subcircuit::{Constructed, InterfacePort, SubcircuitInstance},
    trace::{Loc, Trace},
};

#[derive(Debug, Clone)]
pub(crate) struct ExpandedCircuit {
    pub(super) parts: Vec<PartInstance>,
    pub(super) nets: NetGraph,
    /// The units placed in this circuit whose shared parts are outside it.
    pub(super) placements: Vec<UnitPlacement>,
    /// The boards in this circuit.
    pub(super) boards: Vec<Board>,
    pub(super) node_owners: NodeOwners,
    /// The node inside a subcircuit that each node standing for a probe point is, of the instances in
    /// this circuit. There is no edge between them: the points must not change the netlist.
    pub(super) probe_points: HashMap<NodeIndex, NodeIndex>,
    pub(super) errors: Vec<CircuitError>,
}

/// A board in a [`BuiltCircuit`] ([`CircuitBuilder::instantiate_board`], [`BuiltCircuit::boards`]).
#[derive(Debug, Clone)]
pub struct Board {
    pub(super) path: HierPath,
    pub(super) circuit: BuiltCircuit,
    trace: Trace,
}

impl Board {
    /// The name of the board in the net names (`supply:GND`) and references (`supply/R1`) of the
    /// whole circuit: its instance name, after those of the subcircuits around it if any
    /// (`rack/supply`), `/` in a name escaped as `{slash}`.
    pub fn name(&self) -> String {
        self.path.joined()
    }

    /// The path of the board, as in [`NodeLabel::board`] and
    /// [`Component::board`](crate::netlist::Component::board).
    pub fn path(&self) -> &HierPath {
        &self.path
    }

    /// The circuit of the board alone, for its KiCad netlist, BOM, snapshot and schematic: what
    /// its generator describes, with the references, net names, paths and UUIDs of a circuit
    /// that is nothing but the board. The nodes of its interface are connected to nothing
    /// outside.
    pub fn circuit(&self) -> &BuiltCircuit {
        &self.circuit
    }

    /// Where the board was instantiated.
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// This board, in the circuit that the subcircuit `name` with it is merged into at `location`.
    fn merged(mut self, name: &str, location: Loc) -> Self {
        self.path = self.path.prepended(name);
        self.trace = self.trace.prepended(location);
        self
    }
}

/// A subcircuit instance as seen from the circuit around it: what is in the subcircuit, with the
/// paths, boards and traces it has in that circuit.
#[derive(Clone, Copy)]
struct Outward<'a> {
    name: &'a str,
    is_board: bool,
    location: Loc,
}

impl Outward<'_> {
    /// The path of the board that something in the subcircuit is on: the board `board` inside the
    /// subcircuit, or the subcircuit itself if it is a board.
    fn board(self, board: Option<&HierPath>) -> Option<HierPath> {
        match board {
            Some(board) => Some(board.prepended(self.name)),
            None => (self.is_board).then(|| HierPath::default().prepended(self.name)),
        }
    }

    fn label(self, label: &NodeLabel) -> NodeLabel {
        NodeLabel {
            label: label.label.clone(),
            scope: label.scope.prepended(self.name),
            board: self.board(label.board.as_ref()),
            trace: label.trace.prepended(self.location),
        }
    }

    fn mark(self, mark: &NodeMark) -> NodeMark {
        NodeMark {
            mark: mark.mark.clone(),
            board: self.board(mark.board.as_ref()),
            trace: mark.trace.prepended(self.location),
        }
    }

    fn interface_port(self, port: &InterfacePort) -> InterfacePort {
        InterfacePort {
            instance: port.instance.prepended(self.name),
            name: port.name.clone(),
            board_net: port.board_net,
        }
    }

    fn node(self, node: &NodeInfo) -> NodeInfo {
        NodeInfo {
            trace: node.trace.prepended(self.location),
            labels: node.labels.iter().map(|l| self.label(l)).collect(),
            marks: node.marks.iter().map(|m| self.mark(m)).collect(),
            allowances: (node.allowances.iter())
                .map(|allowance| PinAllowance {
                    rule: allowance.rule,
                    trace: allowance.trace.prepended(self.location),
                })
                .collect(),
            connections: (node.connections.iter())
                .map(|trace| trace.prepended(self.location))
                .collect(),
            sim_aliases: node.sim_aliases.iter().map(|l| self.label(l)).collect(),
            net_classes: (node.net_classes.iter())
                .map(|class| NodeClass {
                    name: class.name.clone(),
                    trace: class.trace.prepended(self.location),
                })
                .collect(),
            interface_ports: (node.interface_ports.iter())
                .map(|port| self.interface_port(port))
                .collect(),
        }
    }

    /// The part `part`, whose nodes are `index_map` of those in the subcircuit.
    fn part(self, part: PartInstance, index_map: &HashMap<NodeIndex, NodeIndex>) -> PartInstance {
        PartInstance {
            pin_mapping: (part.pin_mapping.into_iter())
                .map(|(pin, node)| (pin, index_map[&node]))
                .collect(),
            name: part.name,
            path: part.path.prepended(self.name),
            board: self.board(part.board.as_ref()),
            trace: part.trace.prepended(self.location),
            part: part.part,
            shared: part.shared,
        }
    }
}

impl ExpandedCircuit {
    /// Merges the subcircuit generated for `instance`.
    pub(super) fn merge<B>(
        &mut self,
        subcircuit: Constructed<ExpandedCircuit>,
        instance: &SubcircuitInstance<B>,
    ) {
        let Constructed {
            circuit: mut other,
            interface,
            probe_points,
        } = subcircuit;
        let interface: Vec<_> = interface.into_iter().map(Node::index).collect();
        let location = instance.location;
        let name = instance.name.as_str();
        let outward = Outward {
            name,
            is_board: instance.is_board,
            location,
        };
        let board_nets = if instance.is_board {
            self.add_board(&mut other, name, location)
        } else {
            HashMap::new()
        };
        let names = instance.interface_names.iter();
        for ((&outer, port_name), inner) in instance.interface.iter().zip(names).zip(&interface) {
            self.nets[outer].interface_ports.push(InterfacePort {
                instance: HierPath::default().prepended(name),
                name: port_name.clone(),
                board_net: board_nets.get(inner).copied(),
            });
        }
        let outer_node: HashMap<NodeIndex, NodeIndex> = (interface.iter().copied())
            .zip(instance.interface.iter().copied())
            .collect();
        let index_map = self.merge_nets(&other.nets, &outer_node, outward);

        for (&outer, inner) in instance.probe_points.iter().zip(probe_points) {
            // The point may be one that the subcircuit got from an instance inside it.
            let inner = inner.map(|inner| *other.probe_points.get(&inner).unwrap_or(&inner));
            self.probe_points
                .extend(inner.map(|inner| (outer, index_map[&inner])));
        }

        self.node_owners.add_subcircuit(other.node_owners);
        let parts = other.parts.into_iter();
        self.parts
            .extend(parts.map(|part| outward.part(part, &index_map)));
        let placements = other.placements.into_iter();
        self.placements
            .extend(placements.map(|placement| placement.merged(&index_map, location)));
        let boards = other.boards.into_iter();
        self.boards
            .extend(boards.map(|board| board.merged(name, location)));
        let errors = other.errors.into_iter();
        self.errors
            .extend(errors.map(|error| error.prepended(location)));
    }

    /// Adds the subcircuit `circuit`, instantiated as the board `name` at `location`, to the
    /// boards, after removing what cannot be on it. Returns the net on the board of each of its
    /// nodes, if it has pins.
    fn add_board(
        &mut self,
        circuit: &mut ExpandedCircuit,
        name: &str,
        location: Loc,
    ) -> HashMap<NodeIndex, usize> {
        circuit.check_board(name);
        let circuit = BuiltCircuit::from(circuit.clone());
        let board_nets = circuit.nets_with_pins();
        self.boards.push(Board {
            path: HierPath::default().prepended(name),
            circuit,
            trace: Trace::new(location),
        });
        board_nets
    }

    /// Adds the nodes and connections of a subcircuit; its interface nodes are those of this
    /// circuit in `outer_node`. Returns the node in this circuit of each node of the subcircuit.
    fn merge_nets(
        &mut self,
        nets: &NetGraph,
        outer_node: &HashMap<NodeIndex, NodeIndex>,
        outward: Outward<'_>,
    ) -> HashMap<NodeIndex, NodeIndex> {
        let mut index_map = HashMap::new();
        for node in nets.node_indices() {
            let inner = outward.node(&nets[node]);
            let merged_node = match outer_node.get(&node) {
                // The interface node keeps its own trace and collects the labels and marks from both sides.
                Some(&merged_node) => {
                    let outer = &mut self.nets[merged_node];
                    outer.labels.extend(inner.labels);
                    outer.marks.extend(inner.marks);
                    outer.sim_aliases.extend(inner.sim_aliases);
                    outer.net_classes.extend(inner.net_classes);
                    outer.interface_ports.extend(inner.interface_ports);
                    merged_node
                }
                None => self.nets.add_node(inner),
            };
            index_map.insert(node, merged_node);
        }
        for edge in nets.edge_references() {
            self.nets.add_edge(
                index_map[&edge.source()],
                index_map[&edge.target()],
                *edge.weight(),
            );
        }
        index_map
    }

    /// Reports what cannot be in this circuit if it is the board `name`: other boards, and units
    /// of shared parts outside it. Removes them, so that they are reported once.
    fn check_board(&mut self, name: &str) {
        for inner in std::mem::take(&mut self.boards) {
            self.errors.push(CircuitError::new(
                CircuitErrorKind::NestedBoard {
                    board: inner.path.names().last().cloned().unwrap_or_default(),
                    outer: name.to_string(),
                },
                inner.trace,
            ));
        }
        self.report_placements_across_boards(name);
    }
}

impl From<ExpandedCircuit> for BuiltCircuit {
    /// Numbers the references (`number_parts`). Those kept from an earlier version of the circuit are
    /// given afterwards ([`BuiltCircuit::with_references`]).
    fn from(expanded: ExpandedCircuit) -> Self {
        let boards = expanded.boards.iter().map(|board| &board.path).collect();
        let (ref_names, warnings) = number_parts(
            &expanded.parts,
            boards,
            &References::new(),
            Trace::default(),
        );
        BuiltCircuit {
            parts: expanded.parts,
            ref_names,
            nets: expanded.nets,
            boards: expanded.boards,
            node_owners: Arc::new(expanded.node_owners),
            probe_points: expanded.probe_points,
            errors: expanded.errors,
            warnings,
        }
    }
}

/// A circuit with all subcircuits expanded, returned by [`CircuitBuilder::build`]. Convert it
/// with [`BuiltCircuit::to_netlist`].
#[derive(Debug, Clone)]
pub struct BuiltCircuit {
    pub(crate) parts: Vec<PartInstance>,
    /// The reference designator of each part.
    pub(crate) ref_names: Vec<String>,
    pub(crate) nets: NetGraph,
    pub(super) boards: Vec<Board>,
    /// Which [`Node`]s are those of this circuit.
    pub(crate) node_owners: Arc<NodeOwners>,
    /// As [`ExpandedCircuit::probe_points`].
    pub(crate) probe_points: HashMap<NodeIndex, NodeIndex>,
    /// Errors found while describing the circuit (reported by the netlist conversion).
    pub(crate) errors: Vec<CircuitError>,
    /// Warnings about the references given to the circuit (reported by the netlist conversion).
    pub(crate) warnings: Vec<CircuitWarning>,
}

impl BuiltCircuit {
    /// The errors found while describing the circuit, reported by [`BuiltCircuit::to_netlist`].
    pub fn errors(&self) -> &[CircuitError] {
        &self.errors
    }

    /// The boards of the circuit ([`CircuitBuilder::instantiate_board`]), in the order of their
    /// instantiation, each with a circuit of its own ([`Board::circuit`]). Empty for a circuit
    /// without boards, which is a single board as a whole.
    ///
    /// ```
    /// # use cuprite_wire::{
    /// #     basic::Resistor0603,
    /// #     circuit::{CircuitBuilder, Named, Node},
    /// #     subcircuit::SubcircuitGenerator,
    /// # };
    /// # #[derive(Debug, Clone)]
    /// # struct Load;
    /// # impl SubcircuitGenerator for Load {
    /// #     type Options = ();
    /// #     type Interface = [Node; 2];
    /// #     type ProbePoints = ();
    /// #     fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [a, b]: [Node; 2]) {
    /// #         let r = c.instantiate_part(Resistor0603::new("1k"));
    /// #         c.connect(r.p1, a);
    /// #         c.connect(r.p2, b);
    /// #     }
    /// # }
    /// let mut c = CircuitBuilder::new();
    /// c.instantiate_board(Named("a", Load));
    /// c.instantiate_board(Named("b", Load));
    /// let built = c.build(&());
    /// // The references of the whole circuit have the name of the board.
    /// assert_eq!(built.to_netlist()?.components[1].ref_name, "b/R1");
    /// for board in built.boards() {
    ///     let netlist = board.circuit().to_netlist()?;
    ///     assert_eq!(netlist.components[0].ref_name, "R1");
    ///     let _net_file = netlist.to_kicad()?.to_string();
    /// }
    /// # Ok::<(), cuprite_wire::error::CircuitErrors>(())
    /// ```
    pub fn boards(&self) -> &[Board] {
        &self.boards
    }

    /// The net of each node on a net with a part pin or a virtual pin, as an index in
    /// [`BuiltCircuit::connected_nodes`].
    fn nets_with_pins(&self) -> HashMap<NodeIndex, usize> {
        let pins: HashSet<NodeIndex> = (self.parts.iter())
            .flat_map(|part| part.pin_mapping.values().copied())
            .collect();
        let has_pin = |node: &NodeIndex| {
            let mut marks = self.nets[*node].marks.iter();
            pins.contains(node) || marks.any(|mark| matches!(mark.mark, ErcMark::VirtualPin { .. }))
        };
        (self.connected_nodes().into_iter().enumerate())
            .filter(|(_, nodes)| nodes.iter().any(has_pin))
            .flat_map(|(net, nodes)| nodes.into_iter().map(move |node| (node, net)))
            .collect()
    }

    /// Groups nodes into nets: nodes connected by edges, by the same global label,
    /// or by the same local label in the same subcircuit instance. A global label connects the
    /// nodes of its board, or those outside the boards.
    /// Each group is sorted, and groups are sorted by their first node.
    pub(crate) fn connected_nodes(&self) -> Vec<Vec<NodeIndex>> {
        let mut union_find = UnionFind::<usize>::new(self.nets.node_count());
        for edge in self.nets.edge_references() {
            union_find.union(edge.source().index(), edge.target().index());
        }
        let mut first_node_by_name = HashMap::<(bool, Option<&HierPath>, String), NodeIndex>::new();
        for node in self.nets.node_indices() {
            for label in &self.nets[node].labels {
                let is_global = matches!(label.label, NetLabel::Global(_));
                let key = (is_global, label.board.as_ref(), label.net_name());
                let first = *first_node_by_name.entry(key).or_insert(node);
                union_find.union(first.index(), node.index());
            }
        }

        let mut groups = HashMap::<usize, Vec<NodeIndex>>::new();
        for node in self.nets.node_indices() {
            groups
                .entry(union_find.find(node.index()))
                .or_default()
                .push(node);
        }
        let mut groups: Vec<_> = groups.into_values().collect();
        groups.sort();
        groups
    }
}
