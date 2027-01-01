//! Describing circuits: nodes, parts, labels and subcircuits, built into a netlist.
//!
//! See the guide [Describing circuits](https://github.com/hyranno/cuprite_wire/blob/main/doc/circuits.md).

use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    panic::Location,
    sync::atomic::{AtomicU64, Ordering},
};

use petgraph::graph::{NodeIndex, UnGraph};

use crate::{
    erc::{ErcMark, ErcRule, NodeMark, PinAllowance},
    error::{CircuitError, CircuitErrorKind},
    naming::{
        AUTO_NAME_SEPARATOR, HierPath, NetLabel, NodeLabel, check_instance_name, check_label_name,
        check_net_class_name, check_ref_prefix,
    },
    parts::{Part, PartInstance, PinType},
    subcircuit::{
        BoundGenerator, Interface, InterfacePort, IntoSubcircuit, SubcircuitInstance,
        interface_nodes, stand_ins,
    },
    trace::{Loc, Trace},
};

#[cfg(test)]
mod board_tests;
mod built;
mod nodes;
mod owners;
mod references;
mod shared;
#[cfg(test)]
mod tests;
mod wiring;

pub(crate) use built::ExpandedCircuit;
pub use built::{Board, BuiltCircuit};
pub use nodes::{PartNodes, PinNodes, UnitNodes};
pub(crate) use owners::{NodeOwners, NotOwned};
pub use references::References;
use references::reference_number;
pub use shared::SharedPart;
pub(crate) use shared::SharedUnits;
use shared::{SharedPartId, UnitPlacement};

/// Weight of a node in the net graph.
#[derive(Debug, Clone)]
pub(crate) struct NodeInfo {
    /// Where the node was created.
    pub(crate) trace: Trace,
    /// Labels attached to the node (including those attached inside subcircuits
    /// when this node is an interface node).
    pub(crate) labels: Vec<NodeLabel>,
    /// ERC marks attached to the node (including those attached inside subcircuits).
    pub(crate) marks: Vec<NodeMark>,
    /// The ERC rules allowed for the pin of the node ([`CircuitBuilder::erc_allow_pin`]). Only on
    /// the node of a pin of a part, or of a placed unit until it is connected to its part.
    pub(crate) allowances: Vec<PinAllowance>,
    /// Where the node was connected or labeled, in the circuit it was created in. Used for the
    /// nodes of pins; those of a placed unit move to its part like the allowances.
    pub(crate) connections: Vec<Trace>,
    /// Simulation aliases attached to the node (including those attached inside subcircuits),
    /// as local labels.
    pub(crate) sim_aliases: Vec<NodeLabel>,
    /// The net classes given to the node (including those given inside subcircuits).
    pub(crate) net_classes: Vec<NodeClass>,
    /// The interface values of the subcircuit instances (inside this circuit) the node is
    /// connected to as an interface node.
    pub(crate) interface_ports: Vec<InterfacePort>,
}

impl NodeInfo {
    fn new(trace: Trace) -> Self {
        NodeInfo {
            trace,
            labels: Vec::new(),
            marks: Vec::new(),
            allowances: Vec::new(),
            connections: Vec::new(),
            sim_aliases: Vec::new(),
            net_classes: Vec::new(),
            interface_ports: Vec::new(),
        }
    }
}

/// A net class given to a node ([`CircuitBuilder::net_class`]).
#[derive(Debug, Clone)]
pub(crate) struct NodeClass {
    pub(crate) name: String,
    /// Where it was given.
    pub(crate) trace: Trace,
}

/// Nodes carry their creation location and labels, and edges carry the location where they were
/// connected.
pub(crate) type NetGraph = UnGraph<NodeInfo, Loc>;

/// Identifies a [`CircuitBuilder`], so that the nodes of other builders are detected. A clone
/// gets a new id and remembers the ids it was cloned from (see [`CircuitBuilder::ancestors`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct BuilderId(u64);

impl BuilderId {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        BuilderId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A node of a circuit: a point that pins and other nodes can be connected to. Created by a
/// [`CircuitBuilder`] and usable only with it; a node of another builder (e.g. of the circuit
/// around a subcircuit, used inside it) is reported as [`CircuitErrorKind::ForeignNode`]. A clone
/// of a builder also takes the nodes the builder had when it was cloned, but not those either of
/// them makes afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node {
    builder: BuilderId,
    index: NodeIndex,
}

impl Node {
    pub(crate) fn index(self) -> NodeIndex {
        self.index
    }
}

/// Assigns instance names in one (sub)circuit: explicit names are checked for validity and
/// uniqueness, and automatic names are numbered per reference prefix or subcircuit base name
/// (`R#1`, `R#2`, ...).
#[derive(Debug, Clone, Default)]
pub(crate) struct NameRegistry {
    counters: HashMap<String, u32>,
    explicit_names: HashMap<String, Trace>,
}

/// Reports `name` as a [`CircuitErrorKind::InvalidName`] if `check` rejects it, and returns
/// whether it is accepted.
fn check_name(
    name: &str,
    check: fn(&str) -> Result<(), &'static str>,
    trace: &Trace,
    errors: &mut Vec<CircuitError>,
) -> bool {
    let result = check(name);
    if let Err(reason) = result {
        errors.push(CircuitError::new(
            CircuitErrorKind::InvalidName {
                name: name.to_string(),
                reason,
            },
            trace.clone(),
        ));
    }
    result.is_ok()
}

impl NameRegistry {
    fn assign(
        &mut self,
        explicit_name: Option<&str>,
        base_name: &str,
        trace: &Trace,
        errors: &mut Vec<CircuitError>,
    ) -> String {
        let Some(name) = explicit_name else {
            let counter = self.counters.entry(base_name.to_string()).or_insert(0);
            *counter += 1;
            return format!("{base_name}{AUTO_NAME_SEPARATOR}{counter}");
        };
        if !check_name(name, check_instance_name, trace, errors) {
            return name.to_string();
        }
        if let Some(previous) = self.explicit_names.get(name) {
            errors.push(
                CircuitError::new(
                    CircuitErrorKind::DuplicateInstanceName {
                        name: name.to_string(),
                    },
                    trace.clone(),
                )
                .with_note("the name is first used here", previous.clone()),
            );
        } else {
            self.explicit_names.insert(name.to_string(), trace.clone());
        }
        name.to_string()
    }
}

/// Describes a circuit: nodes, parts, labels, ERC marks and subcircuit instances.
///
/// `B` is the type of the options the circuit is built with ([`CircuitBuilder::build`]), passed
/// to the generators of its subcircuits.
pub struct CircuitBuilder<B = ()> {
    id: BuilderId,
    /// The builders this one was cloned from, oldest first, with their node count at the time of
    /// cloning: their nodes created before that are also nodes of this builder.
    ancestors: Vec<(BuilderId, usize)>,
    pub(crate) parts: Vec<PartInstance>,
    pub(crate) subcircuits: Vec<SubcircuitInstance<B>>,
    pub(crate) nets: NetGraph,
    pub(crate) subcircuit_names: NameRegistry,
    pub(crate) part_names: NameRegistry,
    /// The parts of this circuit that units are placed from ([`CircuitBuilder::shared_part`]).
    shared_parts: Vec<SharedPartId>,
    /// The units placed in this circuit ([`CircuitBuilder::place_unit`]).
    placements: Vec<UnitPlacement>,
    pub(crate) errors: Vec<CircuitError>,
}

impl<B> Clone for CircuitBuilder<B> {
    fn clone(&self) -> Self {
        let mut ancestors = self.ancestors.clone();
        ancestors.push((self.id, self.nets.node_count()));
        Self {
            id: BuilderId::new(),
            ancestors,
            parts: self.parts.clone(),
            subcircuits: self.subcircuits.clone(),
            nets: self.nets.clone(),
            subcircuit_names: self.subcircuit_names.clone(),
            part_names: self.part_names.clone(),
            shared_parts: self.shared_parts.clone(),
            placements: self.placements.clone(),
            errors: self.errors.clone(),
        }
    }
}

impl<B> Debug for CircuitBuilder<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CircuitBuilder")
            .field("parts", &self.parts)
            .field("subcircuits", &self.subcircuits)
            .field("nets", &self.nets)
            .field("errors", &self.errors)
            .finish_non_exhaustive()
    }
}

impl<B> CircuitBuilder<B> {
    /// An empty circuit.
    pub fn new() -> Self {
        CircuitBuilder {
            id: BuilderId::new(),
            ancestors: Vec::new(),
            parts: Vec::new(),
            subcircuits: Vec::new(),
            nets: NetGraph::new_undirected(),
            subcircuit_names: NameRegistry::default(),
            part_names: NameRegistry::default(),
            shared_parts: Vec::new(),
            placements: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Expands all subcircuits. This always succeeds; problems found while describing the
    /// circuit are reported when it is converted to a netlist.
    pub fn build(&self, options: &B) -> BuiltCircuit {
        let mut expanded = self.clone().expand(options);
        expanded.report_foreign_placements();
        expanded.into()
    }

    /// Expands all subcircuits of a subcircuit built alone, with stand-ins for the shared parts
    /// outside it whose units it places ([`ExpandedCircuit::stand_in_foreign_parts`]).
    pub(crate) fn build_alone(&self, options: &B) -> BuiltCircuit {
        let mut expanded = self.clone().expand(options);
        expanded.stand_in_foreign_parts();
        expanded.into()
    }

    pub(crate) fn expand(self, options: &B) -> ExpandedCircuit {
        let CircuitBuilder {
            id,
            ancestors: mut own_builders,
            parts,
            subcircuits,
            nets,
            subcircuit_names: _,
            part_names: _,
            shared_parts,
            placements,
            errors,
        } = self;
        own_builders.push((id, nets.node_count()));
        let mut expanded = ExpandedCircuit {
            node_owners: NodeOwners::new(own_builders),
            parts,
            nets,
            placements,
            boards: Vec::new(),
            probe_points: HashMap::new(),
            errors,
        };

        for instance in subcircuits {
            let subcircuit = instance.generator.generate(options, instance.location);
            expanded.merge(subcircuit, &instance);
        }
        // The units of the shared parts of this circuit can only be placed in it or in the
        // subcircuits inside it, all merged now.
        expanded.resolve_placements(&shared_parts);

        expanded
    }

    /// Creates a new node (a point that pins and other nodes can be connected to).
    #[track_caller]
    pub fn add_node(&mut self) -> Node {
        self.add_node_at(Location::caller())
    }

    pub(crate) fn add_node_at(&mut self, location: &'static Location<'static>) -> Node {
        let index = self.nets.add_node(NodeInfo::new(Trace::new(location)));
        self.node(index)
    }

    fn node(&self, index: NodeIndex) -> Node {
        Node {
            builder: self.id,
            index,
        }
    }

    /// The index of `node` in this circuit, or `None` (reported as
    /// [`CircuitErrorKind::ForeignNode`] at `location`) if another builder created it. The nodes
    /// a builder had when it was cloned belong to both the builder and the clone; nodes created
    /// afterwards belong to only one of them.
    pub(crate) fn index_of(&mut self, node: Node, location: Loc) -> Option<NodeIndex> {
        let owned = node.builder == self.id
            || self
                .ancestors
                .iter()
                .any(|&(id, count)| node.builder == id && node.index.index() < count);
        if owned {
            return Some(node.index);
        }
        self.errors.push(CircuitError::new(
            CircuitErrorKind::ForeignNode,
            Trace::new(location),
        ));
        None
    }

    /// Connects two nodes.
    #[track_caller]
    pub fn connect(&mut self, a: Node, b: Node) {
        self.connect_at(a, b, Location::caller());
    }

    fn connect_at(&mut self, a: Node, b: Node, location: Loc) {
        if let (Some(a), Some(b)) = (self.index_of(a, location), self.index_of(b, location)) {
            self.nets.add_edge(a, b, location);
            for node in [a, b] {
                self.nets[node].connections.push(Trace::new(location));
            }
        }
    }

    /// Gives a name to the net containing `node`.
    ///
    /// Nodes with the same global label, or with the same local label in the same
    /// (sub)circuit instance, are connected. If a net ends up with several names,
    /// one of them is used (see the netlist conversion) and a warning is reported. A label on a
    /// net without part pins is reported as [`CircuitWarningKind::LabelOnlyNet`].
    ///
    /// [`CircuitWarningKind::LabelOnlyNet`]: crate::error::CircuitWarningKind::LabelOnlyNet
    #[track_caller]
    pub fn label(&mut self, node: Node, label: NetLabel) {
        let location = Location::caller();
        let trace = Trace::new(location);
        check_name(label.name(), check_label_name, &trace, &mut self.errors);
        let Some(node) = self.index_of(node, location) else {
            return;
        };
        self.nets[node].connections.push(trace.clone());
        self.nets[node].labels.push(NodeLabel::new(label, trace));
    }

    /// Gives the net containing `node` a name for the simulation only, e.g. to refer to a node
    /// inside a subcircuit from a test bench, without a label on the board.
    ///
    /// The alias is hierarchical like a local label (`/cc/INN_A` for `INN_A` in the subcircuit
    /// instance `cc`), but it does not name the net, connect nodes, or appear in the KiCad
    /// netlist or ERC. [`SpiceNetlist::node`] and the probes of a [`SpiceDeck`] accept it as a net
    /// name. [`Netlist::to_spice`] reports an alias equal to another alias or to the name of
    /// another net.
    ///
    /// [`SpiceNetlist::node`]: crate::spice::SpiceNetlist::node
    /// [`SpiceDeck`]: crate::spice::SpiceDeck
    /// [`Netlist::to_spice`]: crate::netlist::Netlist::to_spice
    #[track_caller]
    pub fn sim_alias(&mut self, node: Node, alias: &str) {
        let location = Location::caller();
        let trace = Trace::new(location);
        check_name(alias, check_label_name, &trace, &mut self.errors);
        let Some(node) = self.index_of(node, location) else {
            return;
        };
        self.nets[node]
            .sim_aliases
            .push(NodeLabel::new(NetLabel::local(alias), trace));
    }

    /// Gives the net containing `node` the net class `class` of the KiCad project, which has the width of the
    /// tracks, the clearance and so on. Like a label, it can be given inside a subcircuit. A net can have
    /// several classes, as in KiCad.
    ///
    /// KiCad does not take the class from the netlist: the project (`.kicad_pro`) of the board must give it to
    /// the net too, with a pattern. `cargo cuprite check-board` warns if it does not, and prints the pattern. See
    /// [Net classes](https://github.com/hyranno/cuprite_wire/blob/main/doc/pcbnew.md#41-net-classes).
    ///
    /// ```
    /// # use cuprite_wire::{circuit::CircuitBuilder, naming::NetLabel};
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let vbus = c.add_node();
    /// const H_PWR: &str = "H_PWR";
    ///
    /// c.label(vbus, NetLabel::global("VBUS"));
    /// c.net_class(vbus, H_PWR);
    /// ```
    ///
    /// The netlist conversion reports a name that is empty, `Default` (the class every net has) or contains a
    /// comma ([`CircuitErrorKind::InvalidName`]), and warns of a class on a net without part pins
    /// ([`CircuitWarningKind::NetClassWithoutPins`]).
    ///
    /// [`CircuitWarningKind::NetClassWithoutPins`]: crate::error::CircuitWarningKind::NetClassWithoutPins
    #[track_caller]
    pub fn net_class(&mut self, node: Node, class: impl Into<String>) {
        let location = Location::caller();
        let trace = Trace::new(location);
        let name = class.into();
        let is_valid = check_name(&name, check_net_class_name, &trace, &mut self.errors);
        let Some(node) = self.index_of(node, location) else {
            return;
        };
        if is_valid {
            self.nets[node].net_classes.push(NodeClass { name, trace });
        }
    }

    /// Marks the net containing `node` as intentionally unconnected (KiCad's no-connect flag).
    /// ERC reports the mark if the net has more than one pin, or no pin.
    #[track_caller]
    pub fn no_connect(&mut self, node: Node) {
        self.mark(node, ErcMark::NoConnect);
    }

    /// Marks the net containing `node` as driven by a power source outside the circuit
    /// (KiCad's `PWR_FLAG`): a virtual `power_out` pin named `PWR_FLAG`.
    #[track_caller]
    pub fn power_flag(&mut self, node: Node) {
        self.virtual_pin(node, PinType::PowerOut, "PWR_FLAG");
    }

    /// Adds a pin outside the circuit to the net containing `node`, seen only by ERC
    /// (e.g. what an off-board connection or the circuit around a subcircuit provides).
    #[track_caller]
    pub fn virtual_pin(&mut self, node: Node, pin_type: PinType, name: &str) {
        self.mark(
            node,
            ErcMark::VirtualPin {
                pin_type,
                name: name.to_string(),
            },
        );
    }

    /// Leaves the violations of `rule` on the net containing `node` out of ERC (like excluding a
    /// KiCad ERC marker), e.g. [`ErcRule::PinToPin`] for outputs that are connected on purpose.
    /// Nothing is reported if there is no such violation. On a net without part pins, it allows
    /// the rules about such nets ([`ErcRule::NoConnectDangling`], [`ErcRule::VirtualPinDangling`]
    /// and [`ErcRule::LabelOnlyNet`]).
    ///
    /// Prefer [`erc_allow_pin`](Self::erc_allow_pin) on a net with many pins, such as a ground:
    /// this also hides the mistakes made later on the net.
    #[track_caller]
    pub fn erc_allow(&mut self, node: Node, rule: ErcRule) {
        self.mark(node, ErcMark::Allow(rule));
    }

    /// Allows the boards on the net containing `node` to name it differently, with `names`: ERC does
    /// not report [`ErcRule::BoardNetNamesDiffer`] if each of the names it would report is one of these.
    /// Any other name is reported, unlike with [`erc_allow`](Self::erc_allow): of two wires with an
    /// allowance each, swapped ones are found.
    ///
    /// The names are those of the labels on the boards, without the path (`SCL` for `/mcu/i2c/SCL`).
    /// An allowance that excluded nothing is in
    /// [`ErcReport::unused_allowances`](crate::erc::ErcReport::unused_allowances).
    ///
    /// ```
    /// # use cuprite_wire::circuit::CircuitBuilder;
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let [scl, sda] = [c.add_node(), c.add_node()];
    /// c.allow_board_names(scl, ["LCD_SCL", "SCL"]);
    /// c.allow_board_names(sda, ["LCD_SDA", "SDA"]);
    /// ```
    ///
    /// Reported by the netlist conversion: fewer than two different names, which allow nothing
    /// ([`CircuitErrorKind::TooFewBoardNames`]), and a name that cannot be that of a label.
    #[track_caller]
    pub fn allow_board_names<N: Into<String>>(
        &mut self,
        node: Node,
        names: impl IntoIterator<Item = N>,
    ) {
        let trace = Trace::new(Location::caller());
        let names: Vec<String> = names.into_iter().map(Into::into).collect();
        for name in &names {
            check_name(name, check_label_name, &trace, &mut self.errors);
        }
        if names.iter().all(|name| *name == names[0]) {
            let problem = CircuitErrorKind::TooFewBoardNames { names };
            self.errors.push(CircuitError::new(problem, trace));
            return;
        }
        self.mark(node, ErcMark::AllowBoardNames(names));
    }

    /// Leaves the violations of `rule` about the pin `pin` of a part out of ERC, e.g.
    /// [`ErcRule::PinToPin`] for an unused output that is grounded on purpose. The other pins of
    /// the net are still checked.
    ///
    /// For [`ErcRule::PinToPin`], this allows the connection of the pin to a supply (a `power_out` or
    /// `power_in` pin, or a virtual one) and to other pins the rule is allowed for. A conflict with
    /// any other pin is still reported: an output of another part shorted to the same net is a mistake.
    /// The other rules a pin can be allowed are [`ErcRule::PinNotConnected`],
    /// [`ErcRule::PinNotDriven`], [`ErcRule::PowerPinNotDriven`], [`ErcRule::LabelSinglePin`] and
    /// [`ErcRule::GroundPinNotGround`].
    ///
    /// Pins that ERC counts as one (connected inside the part, of the same type) are allowed
    /// together. An allowance that excluded nothing is in
    /// [`ErcReport::unused_allowances`](crate::erc::ErcReport::unused_allowances).
    ///
    /// ```
    /// # use cuprite_wire::{circuit::CircuitBuilder, basic::OpAmpSot23, erc::ErcRule};
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let gnd = c.add_node();
    /// let unused = c.instantiate_part(OpAmpSot23::new("OPA"));
    /// c.connect(unused.out, gnd);
    /// c.erc_allow_pin(unused.out, ErcRule::PinToPin);
    /// ```
    ///
    /// Reported by the netlist conversion: a node that is not a pin of a part instantiated, or of a
    /// unit placed, in this circuit ([`CircuitErrorKind::AllowanceNotOnPin`]), and a rule that is
    /// about nets or parts ([`CircuitErrorKind::RuleNotAboutPins`]).
    #[track_caller]
    pub fn erc_allow_pin(&mut self, pin: Node, rule: ErcRule) {
        let location = Location::caller();
        let Some(node) = self.index_of(pin, location) else {
            return;
        };
        let trace = Trace::new(location);
        let is_pin = (self.parts.iter())
            .any(|part| part.pin_mapping.values().any(|&pin| pin == node))
            || (self.placements.iter()).any(|placement| placement.has_node(node));
        let problem = if !is_pin {
            CircuitErrorKind::AllowanceNotOnPin { rule }
        } else if !rule.is_about_pins() {
            CircuitErrorKind::RuleNotAboutPins { rule }
        } else {
            self.nets[node]
                .allowances
                .push(PinAllowance { rule, trace });
            return;
        };
        self.errors.push(CircuitError::new(problem, trace));
    }

    /// Records that `nodes` are the interface of this circuit, a subcircuit checked alone, with the
    /// names `names`: ports of an instance without a path.
    pub(crate) fn name_ports(&mut self, nodes: &[Node], names: &[String]) {
        for (node, name) in nodes.iter().zip(names) {
            self.nets[node.index].interface_ports.push(InterfacePort {
                instance: HierPath::default(),
                name: name.clone(),
                board_net: None,
            });
        }
    }

    #[track_caller]
    fn mark(&mut self, node: Node, mark: ErcMark) {
        let location = Location::caller();
        if let Some(node) = self.index_of(node, location) {
            let trace = Trace::new(location);
            self.nets[node].marks.push(NodeMark {
                mark,
                board: None,
                trace,
            });
        }
    }

    /// Instantiates a subcircuit and returns its interface: new nodes in this circuit, connected
    /// to the subcircuit's interface nodes.
    ///
    /// `subcircuit` is a [`SubcircuitGenerator`], generated with the options this circuit is built
    /// with, or a generator with its own options ([`SubcircuitGenerator::with_options`]). Its
    /// instance name is automatic (`<base name>#<n>`), or explicit with [`Named`]: the name is
    /// used in hierarchical net names (`/name/LABEL`) and as the key of the deterministic UUIDs of
    /// the parts inside it.
    ///
    /// [`SubcircuitGenerator`]: crate::subcircuit::SubcircuitGenerator
    /// [`SubcircuitGenerator::with_options`]: crate::subcircuit::SubcircuitGenerator::with_options
    #[track_caller]
    pub fn instantiate_subcircuit<S: IntoSubcircuit<B>>(&mut self, subcircuit: S) -> S::Interface {
        self.add_subcircuit(subcircuit, false, Location::caller())
    }

    /// Instantiates a subcircuit like [`instantiate_subcircuit`](Self::instantiate_subcircuit), and
    /// returns its points to probe ([`ProbePoints`]) besides its interface.
    ///
    /// [`ProbePoints`]: crate::subcircuit::ProbePoints
    #[track_caller]
    pub fn instantiate_probed<S: IntoSubcircuit<B>>(
        &mut self,
        subcircuit: S,
    ) -> (S::Interface, S::ProbePoints) {
        self.add_probed(subcircuit, false, Location::caller())
    }

    /// Instantiates a subcircuit as a board of its own, in a circuit of several boards, and
    /// returns its interface like [`instantiate_subcircuit`](Self::instantiate_subcircuit).
    ///
    /// Boards are connected only where this circuit connects them: a global label
    /// ([`NetLabel::Global`]) connects only the nodes on its board, so that the `GND` of two boards
    /// are different nets until their interfaces are connected. The net is named after the board
    /// (`supply:GND` for `GND` on the board `supply`); a global label outside the boards keeps its
    /// name. The references of the parts are numbered on each board, after its name (`supply/R1`).
    /// [`BuiltCircuit::boards`] gives the circuit of each board alone, for its KiCad netlist.
    ///
    /// In SPICE, too, the `GND` of a board is not the ground by itself: give the global label
    /// `GND` in this circuit to the net that is, or name it with
    /// [`SpiceOptions::ground_net`](crate::spice::SpiceOptions::ground_net).
    ///
    /// Any generator can be a board; instantiate it with `instantiate_subcircuit` for a part of the
    /// same board. A board inside a board is reported as [`CircuitErrorKind::NestedBoard`], and a
    /// unit of a shared part outside the board placed on it as
    /// [`CircuitErrorKind::SharedPartAcrossBoards`].
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::{CircuitBuilder, Named, Node},
    ///     naming::NetLabel,
    ///     subcircuit::SubcircuitGenerator,
    /// };
    ///
    /// #[derive(Debug, Clone)]
    /// struct Load;
    ///
    /// impl SubcircuitGenerator for Load {
    ///     type Options = ();
    ///     type Interface = [Node; 2];
    ///     type ProbePoints = ();
    ///
    ///     fn construct_subcircuit(
    ///         &self,
    ///         _options: &(),
    ///         c: &mut CircuitBuilder,
    ///         [vin, gnd]: Self::Interface,
    ///     ) {
    ///         let r = c.instantiate_part(Resistor0603::new("1k"));
    ///         c.connect(r.p1, vin);
    ///         c.connect(r.p2, gnd);
    ///         c.label(gnd, NetLabel::global("GND"));
    ///     }
    /// }
    ///
    /// let mut c = CircuitBuilder::new();
    /// let a = c.instantiate_board(Named("a", Load));
    /// let b = c.instantiate_board(Named("b", Load));
    /// c.connect(a[0], b[0]);
    /// // Nothing connects the grounds.
    /// let netlist = c.build(&()).to_netlist().unwrap();
    /// let names: Vec<_> = netlist.nets.iter().map(|net| net.name.as_str()).collect();
    /// assert_eq!(names, ["Net-(a/R1-Pad1)", "a:GND", "b:GND"]);
    /// ```
    #[track_caller]
    pub fn instantiate_board<S: IntoSubcircuit<B>>(&mut self, board: S) -> S::Interface {
        self.add_subcircuit(board, true, Location::caller())
    }

    /// Instantiates a board like [`instantiate_board`](Self::instantiate_board), and returns its
    /// points to probe ([`ProbePoints`]) besides its interface.
    ///
    /// [`ProbePoints`]: crate::subcircuit::ProbePoints
    #[track_caller]
    pub fn instantiate_probed_board<S: IntoSubcircuit<B>>(
        &mut self,
        board: S,
    ) -> (S::Interface, S::ProbePoints) {
        self.add_probed(board, true, Location::caller())
    }

    fn add_probed<S: IntoSubcircuit<B>>(
        &mut self,
        subcircuit: S,
        is_board: bool,
        location: Loc,
    ) -> (S::Interface, S::ProbePoints) {
        let interface = self.add_subcircuit(subcircuit, is_board, location);
        let (points, nodes) = stand_ins(|| self.add_node_at(location));
        let instance = self.subcircuits.last_mut().expect("just added");
        instance.probe_points = nodes;
        (interface, points)
    }

    fn add_subcircuit<S: IntoSubcircuit<B>>(
        &mut self,
        subcircuit: S,
        is_board: bool,
        location: Loc,
    ) -> S::Interface {
        let (name, bound) = subcircuit.into_named_subcircuit();
        if name.is_none() {
            check_name(
                &bound.base_name,
                check_instance_name,
                &Trace::new(location),
                &mut self.errors,
            );
        }
        let name = self.subcircuit_names.assign(
            name.as_deref(),
            &bound.base_name,
            &Trace::new(location),
            &mut self.errors,
        );
        let interface = S::Interface::from_fn(|_| self.add_node_at(location));
        self.subcircuits.push(SubcircuitInstance {
            generator: bound.generator,
            interface: interface_nodes(&interface),
            interface_names: S::Interface::names(),
            probe_points: Vec::new(),
            name,
            is_board,
            location,
        });
        interface
    }

    /// Instantiates a part and returns the nodes of its pins, in the type of the part
    /// ([`Part::Pins`]): for the parts of `kicad_part!`, `spice_part!` and
    /// [`basic`](crate::basic), a struct with a field for each pin. Every type is also indexed with
    /// the pin IDs.
    ///
    /// ```
    /// # use cuprite_wire::{circuit::CircuitBuilder, basic::OpAmpSot23};
    /// # let mut c = CircuitBuilder::<()>::new();
    /// let amp = c.instantiate_part(OpAmpSot23::new("LMV321"));
    /// c.connect(amp.out, amp.in_n);
    /// assert_eq!(amp.out, amp["out"]);
    /// ```
    ///
    /// `part` is an `impl Part` or a `Box<dyn Part>`. Its instance name, the key of the
    /// deterministic UUID of the part, is automatic (`<reference prefix>#<n>`), or explicit with
    /// [`Named`] (unique in this (sub)circuit). Automatic names shift when a part of the same kind
    /// is added or removed before this one in the same (sub)circuit; name the part to keep the
    /// UUID stable.
    #[track_caller]
    pub fn instantiate_part<P: IntoPart>(&mut self, part: P) -> P::Pins {
        P::Pins::from_nodes(self.add_part(part, Location::caller()).0)
    }

    /// Instantiates a part like [`instantiate_part`](Self::instantiate_part), and connects its pins: each
    /// pin ID in `pins` to the node next to it.
    ///
    /// ```
    /// # use cuprite_wire::{basic::{DiodeSod123, Resistor0603}, circuit::{CircuitBuilder, Named}};
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let [vcc, out] = [c.add_node(), c.add_node()];
    /// c.instantiate_connected(Named("r1", Resistor0603::new("10k")), [("1", vcc), ("2", out)]);
    /// c.instantiate_connected(
    ///     Named("d1", DiodeSod123::new("1N4148W")),
    ///     [(DiodeSod123::A, out), (DiodeSod123::K, vcc)],
    /// );
    /// ```
    ///
    /// Pins that are not in `pins` are left as they are, to be connected with the nodes returned; ERC
    /// reports those that stay unconnected. A pin that is in `pins` twice is reported as
    /// [`CircuitErrorKind::PinGivenTwice`], and only its first node is connected.
    ///
    /// # Panics
    ///
    /// If the part has no pin with one of the IDs, as when its nodes are indexed with it.
    #[track_caller]
    pub fn instantiate_connected<P: IntoPart, K: AsRef<str>>(
        &mut self,
        part: P,
        pins: impl IntoIterator<Item = (K, Node)>,
    ) -> P::Pins {
        let location = Location::caller();
        let (nodes, name) = self.add_part(part, location);
        let mut given = HashSet::new();
        for (pin, node) in pins {
            let pin_id = pin.as_ref();
            let pin_node = nodes[pin_id];
            if given.insert(pin_node) {
                self.connect_at(pin_node, node, location);
            } else {
                let problem = CircuitErrorKind::PinGivenTwice {
                    name: name.clone(),
                    pin_id: pin_id.to_string(),
                };
                self.errors
                    .push(CircuitError::new(problem, Trace::new(location)));
            }
        }
        P::Pins::from_nodes(nodes)
    }

    /// Instantiates `part` at `location`. Returns the nodes of its pins and its instance name.
    fn add_part(&mut self, part: impl IntoPart, location: Loc) -> (PartNodes, String) {
        let (name, part) = part.into_named_part();
        let trace = Trace::new(location);
        let prefix = part.ref_prefix();
        check_name(&prefix, check_ref_prefix, &trace, &mut self.errors);
        let name = self
            .part_names
            .assign(name.as_deref(), &prefix, &trace, &mut self.errors);
        if let Some((_, overrides)) = part.overridden() {
            let footprint = (overrides.footprint_error.iter()).map(|error| {
                CircuitErrorKind::InvalidFootprint {
                    name: name.clone(),
                    error: error.clone(),
                }
            });
            let reference = (overrides.ref_name.iter())
                .filter(|ref_name| reference_number(ref_name, &prefix).is_none())
                .map(|ref_name| CircuitErrorKind::InvalidReference {
                    name: name.clone(),
                    ref_name: ref_name.clone(),
                    prefix: prefix.clone(),
                });
            self.errors.extend(
                (footprint.chain(reference)).map(|kind| CircuitError::new(kind, trace.clone())),
            );
        }
        let pin_mapping = add_pin_nodes(&mut self.nets, part.as_ref(), &trace, &mut self.errors);
        let pins = part
            .pin_ids()
            .into_iter()
            .map(|pin| {
                let node = self.node(pin_mapping[&pin]);
                (pin, node)
            })
            .collect();
        // Repeated pins, and unknown and repeated pins of the units, are skipped here, and reported
        // when the netlist is created.
        let nodes = PartNodes::new(pins, &part.unit_pins());
        self.parts.push(PartInstance {
            part,
            pin_mapping,
            name: name.clone(),
            path: HierPath::default(),
            board: None,
            trace,
            shared: None,
        });
        (nodes, name)
    }
}

/// Adds a node for each pin of `part` instantiated at `trace` to `nets`, with the part's internal
/// connections and global labels. Returns the node of each pin ID.
fn add_pin_nodes(
    nets: &mut NetGraph,
    part: &dyn Part,
    trace: &Trace,
    errors: &mut Vec<CircuitError>,
) -> HashMap<String, NodeIndex> {
    let mut pin_mapping = HashMap::new();
    for pin in part.pin_ids() {
        pin_mapping.insert(pin, nets.add_node(NodeInfo::new(trace.clone())));
    }
    // Unknown pin IDs are skipped here and reported when the netlist is created.
    for group in part.internal_connections() {
        let nodes: Vec<_> = group
            .iter()
            .filter_map(|pin| pin_mapping.get(pin))
            .collect();
        for pair in nodes.windows(2) {
            nets.add_edge(*pair[0], *pair[1], trace.0[0]);
        }
    }
    // Unknown pin IDs are skipped here too.
    for (pin, name) in part.global_labels() {
        check_name(&name, check_label_name, trace, errors);
        if let Some(&node) = pin_mapping.get(&pin) {
            nets[node]
                .labels
                .push(NodeLabel::new(NetLabel::Global(name), trace.clone()));
        }
    }
    pin_mapping
}

/// An explicit instance name for [`CircuitBuilder::instantiate_part`] and
/// [`CircuitBuilder::instantiate_subcircuit`], e.g. `Named("R_LOAD", part)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Named<'a, T>(pub &'a str, pub T);

/// What [`CircuitBuilder::instantiate_part`] takes: an `impl Part` or a `Box<dyn Part>`,
/// optionally [`Named`].
pub trait IntoPart {
    /// The nodes of the pins ([`Part::Pins`]); [`PartNodes`] for a `Box<dyn Part>`.
    type Pins: PinNodes;

    /// The explicit instance name, if any, and the part.
    #[doc(hidden)]
    fn into_named_part(self) -> (Option<String>, Box<dyn Part>);
}

impl<P: Part> IntoPart for P {
    type Pins = <P as Part>::Pins;

    fn into_named_part(self) -> (Option<String>, Box<dyn Part>) {
        (None, Box::new(self))
    }
}

impl IntoPart for Box<dyn Part> {
    type Pins = PartNodes;

    fn into_named_part(self) -> (Option<String>, Box<dyn Part>) {
        (None, self)
    }
}

impl<P: IntoPart> IntoPart for Named<'_, P> {
    type Pins = P::Pins;

    fn into_named_part(self) -> (Option<String>, Box<dyn Part>) {
        (Some(self.0.to_string()), self.1.into_named_part().1)
    }
}

impl<B, S: IntoSubcircuit<B>> IntoSubcircuit<B> for Named<'_, S> {
    type Interface = S::Interface;
    type ProbePoints = S::ProbePoints;

    fn into_named_subcircuit(self) -> (Option<String>, BoundGenerator<B>) {
        (Some(self.0.to_string()), self.1.into_named_subcircuit().1)
    }
}

impl<B> Default for CircuitBuilder<B> {
    fn default() -> Self {
        Self::new()
    }
}
