//! Probes given by an instantiated part ([`PartRef`](crate::spice::analysis::PartRef)).

use std::{
    borrow::Cow,
    sync::{Arc, Mutex},
};

use crate::{
    basic::Resistor0603,
    circuit::{CircuitBuilder, Named, Node, PartNodes, PinNodes},
    naming::NetLabel,
    parts::{Part, PartExt},
    spice::{
        Ammeter, IndependentSource, SpiceDeck, SpiceOptions,
        analysis::{Dc, Op, ProbeError},
        sources::{AmmeterNodes, IndependentSourceNodes},
        stress::{Quantity, StressCheck},
        variation::{Adjustment, Parameter, Tolerance, Variation},
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, spice_netlist},
};

struct Bench {
    c: CircuitBuilder,
    vin: IndependentSourceNodes,
    meter: AmmeterNodes,
    load: <Resistor0603 as Part>::Pins,
}

/// A source of 10 V with a load of 1 kΩ behind an ammeter; no part has a name.
fn bench() -> Bench {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(IndependentSource::voltage(10.0));
    let meter = c.instantiate_part(Ammeter);
    let load = c.instantiate_part(Resistor0603::new("1k").with_tolerance(Tolerance::percent(1.0)));
    c.connect(vin.p, meter.p);
    c.connect(meter.n, load.p1);
    c.connect(load.p2, vin.n);
    c.label(vin.n, NetLabel::global("GND"));
    Bench {
        c,
        vin,
        meter,
        load,
    }
}

fn deck(c: &CircuitBuilder) -> SpiceDeck {
    spice_netlist(c).deck()
}

#[test]
fn test_parts_without_names() {
    let b = bench();
    let deck = deck(&b.c);
    assert_eq!(deck.current(&b.vin), deck.current("V1"));
    assert_eq!(deck.current(&b.meter), deck.current("/VM#1"));
    assert_eq!(deck.source(&b.vin), deck.source("V1"));
    assert_eq!(
        deck.device_parameter(&b.load, "p"),
        deck.device_parameter("R1", "p")
    );
    // The nodes without fields, as of a `Box<dyn Part>`.
    assert_eq!(
        deck.device_parameter(b.load.nodes(), "p"),
        deck.device_parameter("R1", "p")
    );
}

#[test]
fn test_types_of_names() {
    let deck = deck(&bench().c);
    let expected = deck.current("V1");
    let name = String::from("V1");
    assert_eq!(deck.current(&name), expected);
    assert_eq!(deck.current(name.as_str()), expected);
    assert_eq!(deck.current(Cow::Borrowed("V1")), expected);
    assert_eq!(deck.current(Arc::<str>::from("V1")), expected);
    assert_eq!(deck.current(name), expected);
}

#[test]
fn test_simulated_parts() {
    let b = bench();
    let deck = deck(&b.c);
    let supply = deck.current(&b.vin).unwrap();
    let load = deck.current(&b.meter).unwrap();
    let power = deck.device_parameter(&b.load, "p").unwrap();
    let check = StressCheck::new(deck.netlist()).unwrap();
    let probes = [supply.clone(), load.clone(), power.clone()];
    let op = Op::new().probes(probes.into_iter().chain(check.probes()));
    let dc = Dc::new(&deck.source(&b.vin).unwrap(), 0.0, 2.0, 1.0).probe(&load);
    let sim = deck.analysis(&op).analysis(&dc).run().unwrap();
    let result = sim.result(&op).unwrap();
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} {b}");
    close(result.get(&supply).unwrap(), -10e-3);
    close(result.get(&load).unwrap(), 10e-3);
    close(result.get(&power).unwrap(), 0.1);
    close(sim.result(&dc).unwrap().get(&load).unwrap()[2], 2e-3);

    let report = check.report_op(&result).unwrap();
    let item = report.get(&b.load, Quantity::Power).unwrap();
    close(item.value, 0.1);
    assert_eq!(report.get("/R#1", Quantity::Power), Some(item));
    // Not rated, and of another circuit.
    assert_eq!(report.get(&b.vin, Quantity::Power), None);
    assert_eq!(report.get(&bench().load, Quantity::Power), None);
}

/// A report does not differ between two builds of the same circuit.
#[test]
fn test_reports_are_comparable() {
    let report = || {
        let deck = deck(&bench().c);
        let check = StressCheck::new(deck.netlist()).unwrap();
        let op = Op::new().probes(check.probes());
        let sim = deck.analysis(&op).run().unwrap();
        check.report_op(&sim.result(&op).unwrap()).unwrap()
    };
    assert_eq!(report(), report());
}

/// The type does not tell a current source, which has no current vector.
#[test]
fn test_current_source() {
    let mut b = bench();
    let sink = b.c.instantiate_part(IndependentSource::current(1e-3));
    b.c.connect(sink.p, b.load.p1);
    b.c.connect(sink.n, b.load.p2);
    let deck = deck(&b.c);
    assert_eq!(deck.source(&sink).unwrap().element(), "I1");
    assert_eq!(deck.current(&sink), deck.current("/I#1"));
    assert!(matches!(
        deck.current(&sink),
        Err(ProbeError::UnknownVoltageSource { name, .. }) if name == "/I#1"
    ));
}

/// The parts of another circuit have the same nodes: they must not be read as parts of this one.
#[test]
fn test_part_of_another_circuit() {
    let (b, other) = (bench(), bench());
    let deck = deck(&b.c);
    assert_eq!(deck.current(&other.vin), Err(ProbeError::ForeignPart));
    assert_eq!(deck.source(&other.vin), Err(ProbeError::ForeignPart));
    assert_eq!(
        deck.device_parameter(&other.load, "p"),
        Err(ProbeError::ForeignPart)
    );
}

#[test]
fn test_part_added_after_build_or_clone() {
    let mut base = bench();
    let before = deck(&base.c);
    let mut clone = base.c.clone();
    let parallel = |c: &mut CircuitBuilder, b: &<Resistor0603 as Part>::Pins| {
        let r = c.instantiate_part(Resistor0603::new("2k"));
        c.connect(r.p1, b.p1);
        c.connect(r.p2, b.p2);
        r
    };
    let late = parallel(&mut base.c, &base.load);
    let cloned = parallel(&mut clone, &base.load);
    assert_eq!(
        before.device_parameter(&late, "p"),
        Err(ProbeError::PartAddedLater)
    );
    let clone = deck(&clone);
    assert!(clone.device_parameter(&cloned, "p").is_ok());
    assert_eq!(clone.current(&base.vin), clone.current("V1"));
    // Its nodes have the indices of those of `cloned`.
    assert_eq!(
        clone.device_parameter(&late, "p"),
        Err(ProbeError::PartAddedLater)
    );
    assert_eq!(
        deck(&base.c).device_parameter(&cloned, "p"),
        Err(ProbeError::ForeignPart)
    );
}

/// A resistor, whose nodes it hands out of the generator, which a circuit should not do.
#[derive(Debug, Clone, Default)]
struct Load {
    leaked: Arc<Mutex<Option<PartNodes>>>,
}

impl SubcircuitGenerator for Load {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [p, n]: [Node; 2]) {
        let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
        c.connect(r.p1, p);
        c.connect(r.p2, n);
        *self.leaked.lock().unwrap() = Some(r.nodes().clone());
    }
}

#[test]
fn test_parts_of_subcircuits_and_boards() {
    let mut b = bench();
    let (sub, board) = (Load::default(), Load::default());
    let a = b.c.instantiate_subcircuit(Named("sub", sub.clone()));
    let l = b.c.instantiate_board(Named("board", board.clone()));
    for nodes in [a, l] {
        b.c.connect(nodes[0], b.load.p1);
        b.c.connect(nodes[1], b.load.p2);
    }
    // Added after the subcircuits, whose nodes are put after those of this circuit.
    let last = b.c.instantiate_part(Named("last", Ammeter));
    b.c.connect(last.p, b.load.p1);
    let end = b.c.instantiate_part(Resistor0603::new("1k"));
    b.c.connect(last.n, end.p1);
    b.c.connect(end.p2, b.load.p2);
    let deck = deck(&b.c);
    assert_eq!(deck.current(&last), deck.current("/last"));
    assert_eq!(deck.current(&b.vin), deck.current("V1"));
    for inner in [sub, board] {
        let nodes = inner.leaked.lock().unwrap().clone().unwrap();
        assert_eq!(
            deck.device_parameter(&nodes, "p"),
            Err(ProbeError::PartInSubcircuit)
        );
    }
    assert!(deck.device_parameter("/sub/r", "p").is_ok());
}

#[test]
fn test_part_after_vary_and_reordering() {
    let b = bench();
    let netlist = spice_netlist(&b.c);
    let variation = Variation::new().with("/R#1", Parameter::Value, Adjustment::Factor(1.01));
    let varied = netlist.vary(&variation).deck();
    assert_eq!(varied.current(&b.vin), netlist.deck().current("V1"));

    // The components are public and can be reordered or removed.
    let mut netlist = b.c.build(&()).to_netlist().unwrap();
    netlist.components.reverse();
    // Reversing also moves the indices of the pins on the nets.
    let last = netlist.components.len() - 1;
    for node in netlist.nets.iter_mut().flat_map(|net| &mut net.nodes) {
        node.component = last - node.component;
    }
    let deck = netlist.to_spice().unwrap().deck();
    assert_eq!(deck.current(&b.vin), deck.current("V1"));
    assert_eq!(
        deck.device_parameter(&b.load, "p"),
        deck.device_parameter("R1", "p")
    );
}

/// A part left out of the simulation has no element.
#[test]
fn test_part_without_elements() {
    let mut b = bench();
    let connector = b.c.instantiate_part(Named(
        "connector",
        CustomPart {
            spice: None,
            ..CustomPart::valid()
        },
    ));
    b.c.connect(connector["1"], b.load.p1);
    let netlist = b.c.build(&()).to_netlist().unwrap();
    let options = SpiceOptions::new().exclude_unsupported();
    let deck = netlist.to_spice_with(&options).unwrap().deck();
    assert!(matches!(
        deck.device_parameter(&connector, "p"),
        Err(ProbeError::UnknownElement { name, .. }) if name == "/connector"
    ));
    assert_eq!(deck.current(&b.vin), deck.current("V1"));
}

/// Its place in the circuit is not known: it is an error, whatever the netlist.
#[test]
fn test_part_without_pins() {
    let mut b = bench();
    let bare = b.c.instantiate_part(CustomPart {
        pin_ids: vec![],
        ..CustomPart::valid()
    });
    assert_eq!(
        deck(&bench().c).device_parameter(&bare, "p"),
        Err(ProbeError::PartWithoutPins)
    );
}

#[test]
fn test_messages() {
    let message = |error: ProbeError| error.to_string();
    assert!(message(ProbeError::PartInSubcircuit).contains("instance path"));
    assert!(message(ProbeError::PartWithoutPins).contains("instance path"));
    assert!(message(ProbeError::PartAddedLater).contains("after the circuit"));
}
