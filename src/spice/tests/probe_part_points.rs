//! Parts inside a subcircuit given by a [`ProbePart`].

use crate::{
    basic::Resistor0603,
    circuit::{CircuitBuilder, Named, Node},
    error::CircuitErrorKind,
    naming::NetLabel,
    parts::{Part, PartExt},
    spice::{
        Ammeter, IndependentSource, Series, SpiceDeck, SpiceOptions,
        analysis::{Noise, Op, ProbeError, Tran},
        power::PowerBudget,
        stress::{Quantity, Ratings, StressCheck},
        variation::{Parameter, Tolerance},
    },
    subcircuit::{ProbePart, ProbePoint, ProbePoints, SubcircuitGenerator},
    test_parts::{CustomPart, spice_netlist},
};

/// A bias source, a resistor of the given value and an ammeter in series.
#[derive(Debug, Clone)]
struct Branch(&'static str);

#[derive(ProbePoints, Debug, Clone, Copy, PartialEq)]
struct BranchProbes {
    bias: ProbePart<IndependentSource>,
    top: ProbePoint,
    r: ProbePart<Resistor0603>,
    meter: ProbePart<Ammeter>,
    /// The resistor again, without the type of the part.
    any: ProbePart,
}

impl SubcircuitGenerator for Branch {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = BranchProbes;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        [top, bottom]: [Node; 2],
    ) -> BranchProbes {
        let bias = c.instantiate_part(Named("bias", IndependentSource::voltage(0.0).with_ac(1.0)));
        // The type of the part is the same with a name and overrides.
        let r = Resistor0603::new(self.0)
            .with_ratings(Ratings::new().power(0.1))
            .with_tolerance(Tolerance::percent(1.0));
        let r = c.instantiate_part(Named("r", r));
        let meter = c.instantiate_part(Named("meter", Ammeter));
        c.connect(top, bias.p);
        c.connect(bias.n, r.p1);
        c.connect(r.p2, meter.p);
        c.connect(meter.n, bottom);
        BranchProbes {
            bias: (&bias).into(),
            top: r.p1.into(),
            r: (&r).into(),
            meter: (&meter).into(),
            any: (&r).into(),
        }
    }
}

/// Two branches in parallel, and a resistor of its own.
#[derive(Debug, Clone)]
struct Pair;

#[derive(ProbePoints, Debug, Clone, Copy)]
struct PairProbes {
    own: ProbePart<Resistor0603>,
    branches: [BranchProbes; 2],
}

impl SubcircuitGenerator for Pair {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = PairProbes;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        [top, bottom]: [Node; 2],
    ) -> PairProbes {
        let branches = [("a", "1k"), ("b", "2k")].map(|(name, value)| {
            let (ports, points) = c.instantiate_probed(Named(name, Branch(value)));
            c.connect(ports[0], top);
            c.connect(ports[1], bottom);
            points
        });
        let own = c.instantiate_part(Named("own", Resistor0603::new("10k")));
        c.connect(own.p1, top);
        c.connect(own.p2, bottom);
        PairProbes {
            own: (&own).into(),
            branches,
        }
    }
}

/// `Pair` as `left` and `right` on 2 V; `right` is a board if `board`.
fn bench(board: bool) -> (CircuitBuilder, [PairProbes; 2]) {
    let mut c = CircuitBuilder::new();
    let (left, left_points) = c.instantiate_probed(Named("left", Pair));
    let right = Named("right", Pair);
    let (right, right_points) = match board {
        true => c.instantiate_probed_board(right),
        false => c.instantiate_probed(right),
    };
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(2.0)));
    for ports in [left, right] {
        c.connect(vin.p, ports[0]);
        c.connect(vin.n, ports[1]);
    }
    c.label(vin.n, NetLabel::global("GND"));
    (c, [left_points, right_points])
}

fn deck(c: &CircuitBuilder) -> SpiceDeck {
    spice_netlist(c).deck()
}

#[track_caller]
fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-3 * expected.abs(),
        "{actual} is not {expected}"
    );
}

/// The points are the same parts as their names, in each instance.
#[test]
fn test_points_and_names() {
    for board in [false, true] {
        let (c, points) = bench(board);
        let deck = deck(&c);
        for (pair, points) in ["left", "right"].into_iter().zip(&points) {
            let own = deck.device_parameter(points.own, "i");
            assert!(own.is_ok(), "{own:?}");
            assert_eq!(own, deck.device_parameter(format!("/{pair}/own"), "i"));
            for (branch, points) in ["a", "b"].into_iter().zip(&points.branches) {
                let path = |part: &str| format!("/{pair}/{branch}/{part}");
                let r = deck.device_parameter(path("r"), "i");
                assert!(r.is_ok(), "{r:?}");
                assert_eq!(deck.device_parameter(points.r, "i"), r);
                assert_eq!(deck.device_parameter(points.any, "i"), r);
                // By reference, as from an iterator.
                let (by_ref, meter_ref, bias_ref) = (&points.r, &points.meter, &points.bias);
                assert_eq!(deck.device_parameter(by_ref, "i"), r);
                let meter = deck.current(path("meter"));
                assert!(meter.is_ok(), "{meter:?}");
                assert_eq!(deck.current(points.meter), meter);
                assert_eq!(deck.current(meter_ref), meter);
                assert_eq!(deck.current(points.bias), deck.current(path("bias")));
                assert_eq!(deck.current(bias_ref), deck.current(points.bias));
                let source = deck.source(path("bias"));
                assert!(source.is_ok(), "{source:?}");
                assert_eq!(deck.source(points.bias), source);
                assert_eq!(deck.source(bias_ref), source);
                // The net between them, among the parts.
                assert!(deck.voltage(points.top).is_ok());
            }
        }
    }
}

/// Everything that takes a part takes a point.
#[test]
fn test_simulated_points() {
    let (c, [_, points]) = bench(false);
    let [a, b] = points.branches;
    let netlist = spice_netlist(&c)
        .with_changed(b.r, Parameter::Value, 4e3)
        .unwrap();
    let pin = Series::resistance(1e-3);
    assert_eq!(
        netlist.with_series((a.r, "1"), pin).unwrap(),
        netlist.with_series(("/right/a/r", "1"), pin).unwrap()
    );
    let matching = Tolerance::percent(0.1);
    assert_eq!(
        netlist.with_matching(matching, [a.r, b.r]).unwrap(),
        (netlist.with_matching(matching, ["/right/a/r", "/right/b/r"])).unwrap()
    );

    let deck = netlist.clone().deck();
    let currents = [a.meter, b.meter].map(|meter| deck.current(meter).unwrap());
    let check = StressCheck::new(&netlist).unwrap();
    let budget = PowerBudget::new(&netlist).unwrap();
    let op = Op::new().probes(currents.iter().cloned().chain(check.probes()));
    let tran = Tran::new(1e-6, 1e-4).probes(budget.probes());
    let output = deck.voltage(a.top).unwrap();
    let source = deck.source(a.bias).unwrap();
    let noise = Noise::decade(&output, &source, 1, 10.0, 1e3).by_part();
    let deck = deck.analysis(&op).analysis(&tran).analysis(&noise);
    let simulation = deck.run().unwrap();
    let noise = simulation.result(&noise).unwrap();
    assert_eq!(
        noise.contribution(a.r, ..).unwrap(),
        noise.contribution("/right/a/r", ..).unwrap()
    );
    let result = simulation.result(&op).unwrap();
    assert_close(result.get(&currents[0]).unwrap(), 2e-3);
    assert_close(result.get(&currents[1]).unwrap(), 0.5e-3);
    let report = check.report_op(&result).unwrap();
    for (point, power) in [(a.r, 4e-3), (b.r, 1e-3)] {
        assert_close(report.get(point, Quantity::Power).unwrap().value, power);
    }
    let report = budget.report(&simulation.result(&tran).unwrap()).unwrap();
    assert_close(report.part(a.r).unwrap().average, 4e-3);
}

/// A list of points that are different parts.
#[test]
fn test_list_of_different_parts() {
    let (c, [points, _]) = bench(false);
    let deck = deck(&c);
    let [a, _] = points.branches;
    let parts: [ProbePart; 2] = [a.r.into(), points.own.into()];
    assert_ne!(parts[0], parts[1]);
    assert_eq!(
        parts.map(|part| deck.device_parameter(part, "p").unwrap()),
        ["/left/a/r", "/left/own"].map(|part| deck.device_parameter(part, "p").unwrap())
    );
}

/// The netlist and the snapshot are the same with and without the points.
#[test]
fn test_points_change_no_output() {
    let output = |probed: bool| {
        let mut c = CircuitBuilder::new();
        let pair = Named("pair", Pair);
        let ports = match probed {
            true => c.instantiate_probed(pair).0,
            false => c.instantiate_subcircuit(pair),
        };
        c.label(ports[0], NetLabel::global("VCC"));
        c.label(ports[1], NetLabel::global("GND"));
        let netlist = c.build(&()).to_netlist().unwrap();
        let spice = netlist.to_spice().unwrap().to_string();
        (netlist.snapshot().to_string(), spice)
    };
    assert_eq!(output(true), output(false));
}

/// Parts whose type is not known, and one without pins, which cannot be found.
#[derive(Debug, Clone)]
struct Others;

#[derive(ProbePoints)]
struct OthersProbes {
    boxed: [ProbePart; 1],
    bare: ProbePart<CustomPart>,
}

impl SubcircuitGenerator for Others {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = OthersProbes;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        [top, bottom]: [Node; 2],
    ) -> OthersProbes {
        let boxed: Box<dyn Part> = Box::new(Resistor0603::new("1k"));
        let boxed = c.instantiate_part(Named("boxed", boxed));
        c.connect(boxed["1"], top);
        c.connect(boxed["2"], bottom);
        let bare = c.instantiate_part(CustomPart {
            pin_ids: vec![],
            kicad: None,
            spice: None,
            ..CustomPart::valid()
        });
        OthersProbes {
            boxed: [(&boxed).into()],
            bare: (&bare).into(),
        }
    }
}

#[test]
fn test_parts_without_type_or_pins() {
    let mut c = CircuitBuilder::new();
    let (ports, points) = c.instantiate_probed(Named("others", Others));
    c.label(ports[0], NetLabel::global("VCC"));
    c.label(ports[1], NetLabel::global("GND"));
    let options = SpiceOptions::new().exclude_unsupported();
    let netlist = c.build(&()).to_netlist().unwrap();
    let deck = netlist.to_spice_with(&options).unwrap().deck();
    let boxed = deck.device_parameter(points.boxed[0], "p");
    assert!(boxed.is_ok(), "{boxed:?}");
    assert_eq!(boxed, deck.device_parameter("/others/boxed", "p"));
    assert_eq!(
        deck.device_parameter(points.bare, "p"),
        Err(ProbeError::PartWithoutPins)
    );
}

#[test]
fn test_points_of_another_circuit() {
    let (c, _) = bench(false);
    let (_, [other, _]) = bench(false);
    assert_eq!(
        deck(&c).device_parameter(other.own, "p"),
        Err(ProbeError::ForeignPart)
    );
}

/// A part of the circuit around the subcircuit is an error of the circuit, like a node of it.
#[test]
fn test_point_from_another_circuit() {
    #[derive(Debug, Clone)]
    struct Wrong(ProbePart<Ammeter>);
    impl SubcircuitGenerator for Wrong {
        type Options = ();
        type Interface = ();
        type ProbePoints = ProbePart<Ammeter>;

        fn construct_subcircuit(
            &self,
            _: &(),
            _: &mut CircuitBuilder,
            (): (),
        ) -> ProbePart<Ammeter> {
            self.0
        }
    }
    let mut c = CircuitBuilder::new();
    let outer = c.instantiate_part(Ammeter);
    c.instantiate_probed(Wrong((&outer).into()));
    let errors = c.build(&()).errors().to_vec();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind, CircuitErrorKind::ForeignNode);
}

/// A struct generic over the part, and one whose types a `macro_rules!` macro passes on.
#[test]
fn test_derived_for_other_structs() {
    #[derive(ProbePoints)]
    struct Generic<P: Part> {
        part: ProbePart<P>,
    }
    macro_rules! points {
        ($name:ident { $($field:ident: $ty:ty,)* }) => {
            #[derive(ProbePoints)]
            struct $name { $($field: $ty,)* }
        };
    }
    points!(Made { r#in: ProbePoint, generic: [Generic<Ammeter>; 2], });

    let mut c = CircuitBuilder::<()>::new();
    let (made, nodes) = crate::subcircuit::stand_ins::<Made>(|| c.add_node());
    assert_eq!(nodes.len(), 3);
    let parts = made.generic.map(|generic| generic.part.pin().unwrap());
    assert_eq!(
        [made.r#in.node(), parts[0], parts[1]].map(Node::index),
        nodes[..]
    );
}
