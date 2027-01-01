//! Probes given by a [`ProbePoint`] of a subcircuit, and lists of [`AnyNet`].

use crate::{
    basic::Resistor0603,
    circuit::{CircuitBuilder, Named, Node},
    erc::ErcSettings,
    error::CircuitErrorKind,
    naming::NetLabel,
    spice::{IndependentSource, analysis::AnyNet},
    subcircuit::{ProbePoint, ProbePoints, SubcircuitGenerator},
};

/// A divider whose middle is a probe point.
#[derive(Debug, Clone)]
struct Divider;

impl SubcircuitGenerator for Divider {
    type Options = u32;
    type Interface = [Node; 2];
    type ProbePoints = [ProbePoint; 1];

    fn construct_subcircuit(
        &self,
        kiloohms: &u32,
        c: &mut CircuitBuilder<u32>,
        [top, bottom]: [Node; 2],
    ) -> [ProbePoint; 1] {
        let upper = c.instantiate_part(Resistor0603::new(format!("{kiloohms}k")));
        let lower = c.instantiate_part(Resistor0603::new("1k"));
        c.connect(upper.p1, top);
        c.connect(upper.p2, lower.p1);
        c.connect(lower.p2, bottom);
        [lower.p1.into()]
    }
}

/// Two dividers in series, with the points of both, a point of its own on the net of its interface,
/// and one on a node without parts.
#[derive(Debug, Clone)]
struct Chain;

#[derive(ProbePoints)]
struct ChainProbes {
    between: ProbePoint,
    dividers: [[ProbePoint; 1]; 2],
    unused: ProbePoint,
}

impl SubcircuitGenerator for Chain {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ChainProbes;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        [top, bottom]: [Node; 2],
    ) -> ChainProbes {
        let (first, first_points) =
            c.instantiate_probed(Named("first", Divider.with_options(|_: &()| 1)));
        let (second, second_points) =
            c.instantiate_probed(Named("second", Divider.with_options(|_: &()| 2)));
        c.connect(top, first[0]);
        c.connect(first[1], second[0]);
        c.connect(second[1], bottom);
        ChainProbes {
            between: first[1].into(),
            dividers: [first_points, second_points],
            unused: c.add_node().into(),
        }
    }
}

/// `Chain` as `chain` on 5 V, connected to the interface that `instantiate` returns.
fn bench<R>(
    instantiate: impl FnOnce(&mut CircuitBuilder) -> ([Node; 2], R),
) -> (CircuitBuilder, R) {
    let mut c = CircuitBuilder::new();
    let (ports, result) = instantiate(&mut c);
    let vin = c.instantiate_part(IndependentSource::voltage(5.0));
    c.connect(vin.p, ports[0]);
    c.connect(vin.n, ports[1]);
    c.label(vin.n, NetLabel::global("GND"));
    (c, result)
}

#[test]
fn test_points_of_nested_subcircuits() {
    let (c, points) = bench(|c| c.instantiate_probed(Named("chain", Chain)));
    let deck = c
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck();
    let [[first], [second]] = points.dividers;
    // By reference, as from an iterator over the points.
    for point in &points.dividers[0] {
        assert_eq!(deck.voltage(point), deck.voltage(first));
    }
    for (point, net) in [
        (first, "Net-(R1-Pad2)"),
        (points.between, "Net-(R2-Pad2)"),
        (second, "Net-(R3-Pad2)"),
    ] {
        assert_eq!(deck.voltage(point), deck.voltage(net));
        assert_eq!(deck.netlist().node(point), deck.netlist().node(net));
        assert!(deck.netlist().node(point).is_ok());
    }
    assert_eq!(
        deck.voltage(points.unused),
        Err(crate::spice::analysis::ProbeError::NodeWithoutPins)
    );
    // Nodes, points and names in one list.
    let nets: [AnyNet; 3] = [first.into(), "Net-(R2-Pad2)".into(), points.between.into()];
    let probes: Vec<_> = nets.iter().map(|net| deck.voltage(net).unwrap()).collect();
    assert_ne!(probes[0], probes[1]);
    assert_eq!(probes[1], probes[2]);
}

/// The netlist, ERC and the snapshot are the same with and without the points.
#[test]
fn test_points_change_no_output() {
    let (probed, _) = bench(|c| c.instantiate_probed(Named("chain", Chain)));
    let (plain, ()) = bench(|c| (c.instantiate_subcircuit(Named("chain", Chain)), ()));
    let [probed, plain] = [probed, plain].map(|c| {
        let netlist = c.build(&()).to_netlist().unwrap();
        (
            netlist.snapshot().to_string(),
            netlist.erc(&ErcSettings::default()).violations.len(),
            netlist.to_spice().unwrap().to_string(),
            netlist
                .nets
                .iter()
                .map(|net| net.name.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(probed, plain);
}

/// A point made from a node of the circuit around the subcircuit.
#[test]
fn test_point_of_another_circuit() {
    #[derive(Debug, Clone)]
    struct Wrong(Node);
    impl SubcircuitGenerator for Wrong {
        type Options = ();
        type Interface = ();
        type ProbePoints = [ProbePoint; 1];

        fn construct_subcircuit(&self, _: &(), _: &mut CircuitBuilder, (): ()) -> [ProbePoint; 1] {
            [self.0.into()]
        }
    }
    let mut c = CircuitBuilder::new();
    let node = c.add_node();
    c.instantiate_probed(Wrong(node));
    let errors = c.build(&()).errors().to_vec();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind, CircuitErrorKind::ForeignNode);
}

/// The points of a board, whose own netlist has nothing of them.
#[test]
fn test_points_of_a_board() {
    let (c, points) = bench(|c| c.instantiate_probed_board(Named("chain", Chain)));
    let built = c.build(&());
    let deck = built.to_netlist().unwrap().to_spice().unwrap().deck();
    let between = deck.voltage("Net-(chain/R2-Pad2)");
    assert!(between.is_ok());
    assert_eq!(deck.voltage(points.between), between);
    let board = built.boards()[0].circuit().to_netlist().unwrap();
    assert_eq!(board.nets.len(), 5);
}
