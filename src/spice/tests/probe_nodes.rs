//! Probes given by a [`Node`] of the circuit ([`NetRef`](crate::spice::analysis::NetRef)).

use std::sync::{Arc, Mutex};

use crate::{
    basic::Resistor0603,
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    parts::PartExt,
    spice::{
        IndependentSource, SpiceDeck, SpiceNetlist, SpiceOptions,
        analysis::{AnyNet, Op, ProbeError},
        variation::{Adjustment, Parameter, Tolerance, Variation},
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, spice_netlist},
};

/// A divider of 10 V without labels but the ground, and its input and output.
fn divider() -> (CircuitBuilder, Node, Node) {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(IndependentSource::voltage(10.0));
    let top = c.instantiate_part(Named(
        "top",
        Resistor0603::new("1k").with_tolerance(Tolerance::percent(1.0)),
    ));
    let bottom = c.instantiate_part(Resistor0603::new("1k"));
    c.connect(vin.p, top.p1);
    c.connect(top.p2, bottom.p1);
    c.connect(bottom.p2, vin.n);
    c.label(vin.n, NetLabel::global("GND"));
    (c, top.p1, bottom.p1)
}

fn deck(c: &CircuitBuilder) -> SpiceDeck {
    spice_netlist(c).deck()
}

fn expression(deck: &SpiceDeck, node: Node) -> String {
    deck.voltage(node).unwrap().expression().to_string()
}

#[test]
fn test_probe_net_without_label() {
    let (c, input, out) = divider();
    let deck = deck(&c);
    assert_eq!(expression(&deck, out), r#"v("Net-_R1-Pad2_")"#);
    assert_eq!(deck.voltage(out), deck.voltage("Net-(R1-Pad2)"));
    // By reference, as from an iterator over the nodes of a bus.
    for node in &[input, out] {
        assert_eq!(deck.voltage(node), deck.voltage(*node));
    }
    assert_eq!(
        deck.voltage_between(input, out),
        deck.voltage_between("Net-(R1-Pad1)", "Net-(R1-Pad2)")
    );
    // A node and a name together.
    assert_eq!(deck.voltage_between(out, "GND"), deck.voltage(out));
    let named = deck
        .clone()
        .initial_condition("Net-(R1-Pad2)", 1.0)
        .unwrap();
    assert_eq!(deck.clone().initial_condition(out, 1.0).unwrap(), named);
    let named = deck.clone().nodeset("Net-(R1-Pad2)", 1.0).unwrap();
    assert_eq!(deck.nodeset(out, 1.0).unwrap(), named);
}

/// The SPICE node to write in a directive.
#[test]
fn test_spice_node_of_net() {
    let (c, _, out) = divider();
    let (_, _, other) = divider();
    let netlist = spice_netlist(&c);
    let name = "Net-(R1-Pad2)";
    assert_eq!(netlist.node(out), Ok("Net-_R1-Pad2_"));
    assert_eq!(netlist.node(out), netlist.node(name));
    assert_eq!(netlist.node(out), netlist.node(name.to_string()));
    assert_eq!(netlist.node(out), netlist.node(AnyNet::from(out)));
    // The name does not borrow from the net.
    let node = {
        let net = AnyNet::from(name);
        netlist.node(&net).unwrap()
    };
    assert_eq!(node, "Net-_R1-Pad2_");
    assert_eq!(netlist.node(other), Err(ProbeError::ForeignNode));
    assert_eq!(
        netlist.node("/OUT"),
        Err(ProbeError::UnknownNet("/OUT".into()))
    );
}

#[test]
fn test_simulated_voltage_of_node() {
    let (c, _, out) = divider();
    let deck = deck(&c);
    let v = deck.voltage(out).unwrap();
    let op = Op::new().probe(&v);
    let sim = deck.analysis(&op).run().unwrap();
    let volts = sim.result(&op).unwrap().get(&v).unwrap();
    assert!((volts - 5.0).abs() < 1e-6, "{volts}");
}

#[test]
fn test_ground_node() {
    let (mut c, _, out) = divider();
    let gnd = c.add_node();
    c.label(gnd, NetLabel::global("GND"));
    let deck = deck(&c);
    let ground = ProbeError::Ground("GND".into());
    assert_eq!(deck.voltage(gnd), Err(ground.clone()));
    assert_eq!(deck.voltage_between(gnd, "GND"), Err(ground.clone()));
    assert_eq!(
        deck.voltage_between(gnd, out).unwrap().expression(),
        r#"(-v("Net-_R1-Pad2_"))"#
    );
    assert_eq!(deck.initial_condition(gnd, 1.0).unwrap_err(), ground);
}

/// The voltage between two nodes of one net is always 0, also under two names.
#[test]
fn test_voltage_between_nodes_of_one_net() {
    let (mut c, input, out) = divider();
    let other = c.instantiate_part(Resistor0603::new("1k"));
    c.connect(other.p1, out);
    c.label(other.p2, NetLabel::global("GND"));
    c.sim_alias(out, "MID");
    let deck = deck(&c);
    let net = "Net-(R1-Pad2)";
    let same = |p: &str, n: &str| {
        Err(ProbeError::SameNet {
            p: p.into(),
            n: n.into(),
        })
    };
    assert_eq!(deck.voltage_between(out, out), same(net, net));
    assert_eq!(deck.voltage_between(out, other.p1), same(net, net));
    assert_eq!(deck.voltage_between("/MID", out), same("/MID", net));
    assert!(deck.voltage_between(input, out).is_ok());
    let message = deck.voltage_between("/MID", out).unwrap_err().to_string();
    assert!(message.contains("name the same net"), "{message}");
}

/// A net that [`SpiceOptions::ground_net`] connects to the ground.
#[test]
fn test_node_on_ground_net_of_options() {
    let (mut c, input, _) = divider();
    let r = c.instantiate_part(Resistor0603::new("1k"));
    c.connect(r.p1, input);
    c.label(r.p2, NetLabel::global("AGND"));
    let netlist = c.build(&()).to_netlist().unwrap();
    let options = SpiceOptions::new().ground_net("AGND");
    let deck = netlist.to_spice_with(&options).unwrap().deck();
    assert_eq!(deck.voltage(r.p2), Err(ProbeError::Ground("AGND".into())));
    // The ground has a node, though no vector to probe.
    assert_eq!(deck.netlist().node(r.p2), Ok("0"));
}

/// The nodes of another circuit have the same indices: they must not be read as nodes of this one.
#[test]
fn test_node_of_another_circuit() {
    let (c, _, out) = divider();
    let (_, _, other) = divider();
    let deck = deck(&c);
    assert_eq!(deck.voltage(other), Err(ProbeError::ForeignNode));
    for (p, n) in [(other, out), (out, other)] {
        assert_eq!(deck.voltage_between(p, n), Err(ProbeError::ForeignNode));
    }
}

#[test]
fn test_node_added_after_build() {
    let (mut c, _, out) = divider();
    let deck = deck(&c);
    let late = c.add_node();
    c.connect(late, out);
    assert_eq!(deck.voltage(late), Err(ProbeError::NodeAddedLater));
    assert!(deck.voltage(out).is_ok());
    // The circuit built again has it.
    assert_eq!(spice_netlist(&c).deck().voltage(late), deck.voltage(out));
}

#[test]
fn test_node_without_pins() {
    let (mut c, _, _) = divider();
    let bare = c.add_node();
    let labeled = c.add_node();
    c.label(labeled, NetLabel::local("NOWHERE"));
    let deck = deck(&c);
    for node in [bare, labeled] {
        assert_eq!(deck.voltage(node), Err(ProbeError::NodeWithoutPins));
    }
}

/// A clone has the nodes made before it, and each builder those it made afterwards.
#[test]
fn test_nodes_of_cloned_builders() {
    let (mut base, _, out) = divider();
    let mut bench = base.clone();
    let load = bench.instantiate_part(Resistor0603::new("1k"));
    bench.connect(load.p1, out);
    bench.label(load.p2, NetLabel::global("GND"));
    // The same index as `load.p1`, on another net.
    let other = base.instantiate_part(Resistor0603::new("1k"));
    base.label(other.p1, NetLabel::global("GND"));
    base.connect(other.p2, out);

    let bench_deck = deck(&bench);
    assert_eq!(bench_deck.voltage(load.p1), bench_deck.voltage(out));
    assert_eq!(
        bench_deck.voltage(other.p2),
        Err(ProbeError::NodeAddedLater)
    );
    let base_deck = deck(&base);
    assert_eq!(base_deck.voltage(other.p2), base_deck.voltage(out));
    assert_eq!(base_deck.voltage(load.p1), Err(ProbeError::ForeignNode));
}

/// A resistor from the input to a node inside, and one from there to the ground. It hands the node
/// inside out of the generator, which a circuit should not do.
#[derive(Debug, Clone, Default)]
struct Attenuator {
    leaked: Arc<Mutex<Option<Node>>>,
}

impl SubcircuitGenerator for Attenuator {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [input, gnd]: [Node; 2]) {
        let top = c.instantiate_part(Resistor0603::new("1k"));
        let bottom = c.instantiate_part(Resistor0603::new("1k"));
        c.connect(top.p1, input);
        c.connect(top.p2, bottom.p1);
        c.connect(bottom.p2, gnd);
        c.label(gnd, NetLabel::global("GND"));
        c.sim_alias(top.p2, "MID");
        *self.leaked.lock().unwrap() = Some(top.p2);
    }
}

#[derive(Debug, Clone, Default)]
struct Nested(Attenuator);

impl SubcircuitGenerator for Nested {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [input, gnd]: [Node; 2]) {
        let inner = c.instantiate_subcircuit(Named("inner", self.0.clone()));
        c.connect(inner[0], input);
        c.connect(inner[1], gnd);
    }
}

#[test]
fn test_nodes_of_subcircuits() {
    let (mut c, _, out) = divider();
    let attenuator = Attenuator::default();
    let nested = Attenuator::default();
    let a = c.instantiate_subcircuit(Named("a", attenuator.clone()));
    let b = c.instantiate_subcircuit(Named("b", Nested(nested.clone())));
    c.connect(a[0], out);
    c.connect(b[0], out);
    // Added after the subcircuits, whose nodes are put after those of this circuit.
    let last = c.add_node();
    c.connect(last, out);
    let deck = deck(&c);
    for node in [a[0], b[0], last] {
        assert_eq!(deck.voltage(node), deck.voltage(out));
    }
    assert_eq!(deck.voltage(a[1]), Err(ProbeError::Ground("GND".into())));
    for inner in [attenuator, nested] {
        let node = inner.leaked.lock().unwrap().unwrap();
        assert_eq!(deck.voltage(node), Err(ProbeError::NodeInSubcircuit));
    }
    assert!(deck.voltage("/a/MID").is_ok());
}

/// The circuit around the boards finds its nodes, and that of a board alone does not have them.
#[test]
fn test_nodes_across_boards() {
    let (mut c, _, out) = divider();
    let board = c.instantiate_board(Named("load", Attenuator::default()));
    let gnd = c.add_node();
    c.label(gnd, NetLabel::global("GND"));
    c.connect(board[1], gnd);
    c.connect(board[0], out);
    let built = c.build(&());
    let deck = built.to_netlist().unwrap().to_spice().unwrap().deck();
    assert_eq!(deck.voltage(board[0]), deck.voltage(out));
    assert_eq!(
        deck.voltage(board[1]),
        Err(ProbeError::Ground("GND".into()))
    );

    let alone = built.boards()[0].circuit().to_netlist().unwrap();
    let deck = alone.to_spice().unwrap().deck();
    assert_eq!(deck.voltage(board[0]), Err(ProbeError::ForeignNode));
}

#[test]
fn test_node_after_vary() {
    let (c, _, out) = divider();
    let netlist = spice_netlist(&c);
    let varied =
        netlist.vary(&Variation::new().with("/top", Parameter::Value, Adjustment::Factor(1.01)));
    assert_ne!(varied, netlist);
    assert_eq!(varied.deck().voltage(out), netlist.deck().voltage(out));
}

/// A net whose only parts are left out of the simulation has no SPICE node.
#[test]
fn test_node_without_elements() {
    let (mut c, _, out) = divider();
    let connector = c.instantiate_part(CustomPart {
        spice: None,
        ..CustomPart::valid()
    });
    c.connect(connector["1"], out);
    c.label(connector["2"], NetLabel::local("SENSE"));
    let netlist = c.build(&()).to_netlist().unwrap();
    let options = SpiceOptions::new().exclude_unsupported();
    let deck = netlist.to_spice_with(&options).unwrap().deck();
    assert_eq!(deck.voltage(connector["1"]), deck.voltage(out));
    assert_eq!(
        deck.voltage(connector["2"]),
        Err(ProbeError::UnknownNet("/SENSE".into()))
    );
}

/// The nets of a [`Netlist`](crate::netlist::Netlist) are public and can be reordered.
#[test]
fn test_node_after_reordering_nets() {
    let (c, input, out) = divider();
    let mut netlist = c.build(&()).to_netlist().unwrap();
    netlist.nets.reverse();
    let deck = netlist.to_spice().unwrap().deck();
    assert_eq!(expression(&deck, input), r#"v("Net-_R1-Pad1_")"#);
    assert_eq!(expression(&deck, out), r#"v("Net-_R1-Pad2_")"#);
}

/// The ids of the builders do not make the netlists of the same circuit differ.
#[test]
fn test_builders_not_compared() {
    fn netlist() -> (Vec<crate::netlist::Net>, SpiceNetlist) {
        let netlist = divider().0.build(&()).to_netlist().unwrap();
        let spice = netlist.to_spice().unwrap();
        (netlist.nets, spice)
    }
    assert_eq!(netlist(), netlist());
}

#[test]
fn test_messages() {
    let message = |error: ProbeError| error.to_string();
    assert!(message(ProbeError::NodeInSubcircuit).contains("sim_alias"));
    assert!(message(ProbeError::NodeAddedLater).contains("after the circuit"));
}
