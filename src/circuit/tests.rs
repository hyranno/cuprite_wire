use itertools::Itertools;
use petgraph::graph::NodeIndex;
use std::collections::{HashMap, HashSet};

use crate::{parts::Part, subcircuit::SubcircuitGenerator};

use super::*;

/// `(reference, pin ID)` of the part pin at each node.
fn pins_by_node(circuit: &BuiltCircuit) -> HashMap<NodeIndex, (String, String)> {
    circuit
        .parts
        .iter()
        .zip(&circuit.ref_names)
        .flat_map(|(part, ref_name)| {
            part.pin_mapping
                .iter()
                .map(|(pin_id, &node)| (node, (ref_name.clone(), pin_id.clone())))
        })
        .collect()
}

/// The part pins (`U1.pin1`) of each net with any, sorted.
fn connected_pin_names(circuit: &BuiltCircuit) -> Vec<Vec<String>> {
    let pins = pins_by_node(circuit);
    circuit
        .connected_nodes()
        .into_iter()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| pins.get(node))
                .map(|(ref_name, pin_id)| format!("{ref_name}.{pin_id}"))
                .sorted()
                .collect::<Vec<_>>()
        })
        .filter(|pins| !pins.is_empty())
        .sorted()
        .collect()
}

/// The paths of the parts, in order.
fn paths(circuit: &BuiltCircuit) -> Vec<String> {
    circuit
        .parts
        .iter()
        .map(|part| part.path.to_string())
        .collect()
}

/// The names reported as invalid, in order.
fn invalid_names(circuit: &BuiltCircuit) -> Vec<String> {
    circuit
        .errors()
        .iter()
        .filter_map(|error| match &error.kind {
            CircuitErrorKind::InvalidName { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// The lines of the locations of `trace`.
fn lines(trace: &Trace) -> Vec<u32> {
    trace.0.iter().map(|loc| loc.line()).collect()
}

#[derive(Debug, Clone)]
struct TestPart;
struct TestPartPins {
    pub pin1: Node,
    pub pin2: Node,
}
impl Part for TestPart {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "U".to_string()
    }

    fn pin_ids(&self) -> Vec<String> {
        vec!["pin1".to_string(), "pin2".to_string()]
    }

    fn value(&self) -> String {
        "test".to_string()
    }
}
impl TestPart {
    #[track_caller]
    fn instantiate(circuit: &mut CircuitBuilder) -> TestPartPins {
        let pins = circuit.instantiate_part(TestPart);
        TestPartPins {
            pin1: pins["pin1"],
            pin2: pins["pin2"],
        }
    }
}

// Subcircuit containing two parts connected in parallel
#[derive(Debug, Clone)]
struct TestSubcircuitGenerator1;
struct TestSubcircuitGenerator1Pins {
    pub pin1: Node,
    pub pin2: Node,
}
impl SubcircuitGenerator for TestSubcircuitGenerator1 {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let [node1, node2] = interface;
        let part1_pins = TestPart::instantiate(circuit);
        let part2_pins = TestPart::instantiate(circuit);

        circuit.connect(node1, part1_pins.pin1);
        circuit.connect(part1_pins.pin2, node2);
        circuit.connect(node1, part2_pins.pin1);
        circuit.connect(part2_pins.pin2, node2);
    }
}
impl TestSubcircuitGenerator1 {
    #[track_caller]
    fn instantiate(circuit: &mut CircuitBuilder) -> TestSubcircuitGenerator1Pins {
        let [pin1, pin2] = circuit.instantiate_subcircuit(TestSubcircuitGenerator1);
        TestSubcircuitGenerator1Pins { pin1, pin2 }
    }
}

// Subcircuit containing a part and an instance of the first subcircuit connected in series
#[derive(Debug, Clone)]
struct TestSubcircuitGenerator2;
#[allow(dead_code)]
struct TestSubcircuitGenerator2Pins {
    pub pin1: Node,
    pub pin2: Node,
}
impl SubcircuitGenerator for TestSubcircuitGenerator2 {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let [node1, node2] = interface;
        let subcircuit_pins = TestSubcircuitGenerator1::instantiate(circuit);
        let part_pins = TestPart::instantiate(circuit);
        circuit.connect(node1, subcircuit_pins.pin1);
        circuit.connect(subcircuit_pins.pin2, part_pins.pin1);
        circuit.connect(part_pins.pin2, node2);
    }
}
impl TestSubcircuitGenerator2 {
    #[track_caller]
    fn instantiate(circuit: &mut CircuitBuilder) -> TestSubcircuitGenerator2Pins {
        let [pin1, pin2] = circuit.instantiate_subcircuit(TestSubcircuitGenerator2);
        TestSubcircuitGenerator2Pins { pin1, pin2 }
    }
}

#[derive(Debug)]
struct BuildOptions {
    part_count: usize,
}

#[derive(Debug)]
struct NestedOptions {
    part_count: usize,
}

#[derive(Debug)]
struct LeafOptions {
    part_count: usize,
}

#[derive(Debug, Clone)]
struct NestedOptionsGenerator;

impl SubcircuitGenerator for NestedOptionsGenerator {
    type Options = NestedOptions;
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let [first, second] = interface;
        let [inner_first, inner_second] = circuit.instantiate_subcircuit(
            LeafOptionsGenerator.with_options(|options: &NestedOptions| LeafOptions {
                part_count: options.part_count,
            }),
        );
        circuit.connect(first, inner_first);
        circuit.connect(second, inner_second);
    }
}

#[derive(Debug, Clone)]
struct LeafOptionsGenerator;

impl SubcircuitGenerator for LeafOptionsGenerator {
    type Options = LeafOptions;
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        _interface: Self::Interface,
    ) {
        for _ in 0..options.part_count {
            circuit.instantiate_part(TestPart);
        }
    }
}

#[test]
fn test_generator_specific_options_expand_recursively() {
    let mut circuit = CircuitBuilder::<BuildOptions>::new();
    circuit.instantiate_subcircuit(NestedOptionsGenerator.with_options(
        |options: &BuildOptions| NestedOptions {
            part_count: options.part_count,
        },
    ));

    let one_part = circuit.build(&BuildOptions { part_count: 1 });
    let three_parts = circuit.build(&BuildOptions { part_count: 3 });

    assert_eq!(one_part.parts.len(), 1);
    assert_eq!(three_parts.parts.len(), 3);
    assert_eq!(circuit.subcircuits.len(), 1);
}

#[test]
fn test_expand_subcircuits() {
    let mut circuit = CircuitBuilder::new();
    let _subcircuit_pins2 = TestSubcircuitGenerator2::instantiate(&mut circuit);
    // Before expansion: only the 2 outer nodes of the `TestSubcircuitGenerator2` instance.
    assert_eq!(circuit.nets.node_count(), 2);
    let circuit = circuit.build(&());
    // 1 part inside `TestSubcircuitGenerator2` and 2 inside its `TestSubcircuitGenerator1`.
    assert_eq!(circuit.parts.len(), 3);
    // Nodes: the 2 outer ones; 4 inside `TestSubcircuitGenerator2` (the outer nodes of its
    // `TestSubcircuitGenerator1` instance and the pins of its part); 4 inside
    // `TestSubcircuitGenerator1` (the pins of its two parts). Interface nodes are not copied.
    assert_eq!(circuit.nets.node_count(), 2 + 4 + 4);
    // Edges: the 3 connections in `TestSubcircuitGenerator2` and the 4 in
    // `TestSubcircuitGenerator1`.
    assert_eq!(circuit.nets.edge_count(), 3 + 4);
}

#[test]
fn test_pins_by_node() {
    let mut circuit = CircuitBuilder::new();
    let _subcircuit_pins2 = TestSubcircuitGenerator2::instantiate(&mut circuit);
    let circuit = circuit.build(&());

    let expected: HashMap<_, _> = [
        (4, "U1", "pin1"),
        (5, "U1", "pin2"),
        (6, "U2", "pin1"),
        (7, "U2", "pin2"),
        (8, "U3", "pin1"),
        (9, "U3", "pin2"),
    ]
    .into_iter()
    .map(|(node, ref_name, pin_id)| {
        (
            NodeIndex::new(node),
            (ref_name.to_string(), pin_id.to_string()),
        )
    })
    .collect();
    assert_eq!(pins_by_node(&circuit), expected);
}

#[test]
fn test_part_nodes_follow_the_pin_order() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::CustomPart {
        pin_ids: vec!["10", "2", "1", "2"],
        internal_connections: vec![vec!["2", "2"]],
        ..crate::test_parts::CustomPart::valid()
    });

    assert_eq!(u.ids().collect::<Vec<_>>(), ["10", "2", "1"]);
    assert_eq!(u.len(), 3);
    let name = "10".to_string();
    assert_eq!(u[&name], u["10"]);
    assert_eq!(u.get("1"), Some(u["1"]));
    assert_eq!(u.get("3"), None);
    assert_ne!(u["1"], u["2"]);
    let pairs: Vec<_> = (&u).into_iter().collect();
    assert_eq!(pairs, u.iter().collect::<Vec<_>>());
}

#[test]
#[should_panic(expected = "the part has no pin `3` (pins: 1, 2)")]
fn test_part_nodes_panic_on_an_unknown_pin() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::CustomPart::valid());
    let _ = u["3"];
}

#[test]
fn test_unit_nodes() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::dual_comparator());
    assert_eq!(u.units().len(), 2);
    let b = u.unit(2);
    assert_eq!(b.unit(), 2);
    assert_eq!(b["out"], u["7"]);
    assert_eq!(b["in_p"], u["5"]);
    assert_eq!(b[&"in_n".to_string()], u["6"]);
    // The common pins, under their pin IDs.
    assert_eq!(b["4"], u["4"]);
    assert_eq!(u.unit(1)["8"], u["8"]);
    assert_eq!(u.unit(1)["out"], u["1"]);
    assert_eq!(
        b.keys().collect::<Vec<_>>(),
        ["in_n", "in_p", "out", "4", "8"]
    );
    assert_eq!(b.len(), 5);
    assert_eq!(b.get("1"), None);
    assert_eq!(
        b.iter().collect::<Vec<_>>(),
        b.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(u.get_unit(0), None);
    assert_eq!(u.get_unit(3), None);
    assert_eq!(u.get_unit(1), Some(u.unit(1)));
}

/// Unknown and repeated pins of the units are left out of the nodes (and reported by
/// `to_netlist`), and a role wins over a common pin with the same ID.
#[test]
fn test_unit_nodes_of_invalid_units() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::CustomPart {
        pin_ids: vec!["1", "2", "3"],
        unit_pins: vec![vec![("a", "1"), ("b", "9"), ("3", "2")], vec![("a", "1")]],
        kicad: None,
        ..crate::test_parts::CustomPart::valid()
    });
    assert_eq!(u.unit(1).keys().collect::<Vec<_>>(), ["3", "a"]);
    assert_eq!(u.unit(1)["3"], u["2"]);
    assert_eq!(u.unit(2).keys().collect::<Vec<_>>(), ["3"]);
}

#[test]
#[should_panic(expected = "unit 2 of the part has no pin `x` (pins: in_n, in_p, out, 4, 8)")]
fn test_unit_nodes_panic_on_an_unknown_role() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::dual_comparator());
    let _ = u.unit(2)["x"];
}

#[test]
#[should_panic(expected = "the part has no unit 3 (units: 1 to 2)")]
fn test_part_nodes_panic_on_an_unknown_unit() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::dual_comparator());
    let _ = u.unit(3);
}

#[test]
#[should_panic(expected = "the part has no unit 1 (it has no units)")]
fn test_part_nodes_panic_on_a_unit_of_a_part_without_units() {
    let mut circuit = CircuitBuilder::<()>::new();
    let u = circuit.instantiate_part(crate::test_parts::CustomPart::valid());
    let _ = u.unit(1);
}

#[test]
fn test_refs_are_numbered_in_the_order_of_the_parts() {
    let mut circuit = CircuitBuilder::new();
    TestPart::instantiate(&mut circuit);
    let _subcircuit_pins = TestSubcircuitGenerator2::instantiate(&mut circuit);
    circuit.instantiate_part(crate::test_parts::CustomPart {
        ref_prefix: "R",
        ..crate::test_parts::CustomPart::valid()
    });
    TestPart::instantiate(&mut circuit);

    let circuit = circuit.build(&());

    // The parts of the top level come first, then those of each subcircuit instance.
    assert_eq!(circuit.ref_names, ["U1", "R1", "U2", "U3", "U4", "U5"]);
}

#[test]
fn test_connected_nodes() {
    let mut circuit = CircuitBuilder::new();
    let _subcircuit_pins2 = TestSubcircuitGenerator2::instantiate(&mut circuit);
    let circuit = circuit.build(&());

    assert_eq!(
        connected_pin_names(&circuit),
        vec![
            vec!["U1.pin1", "U2.pin2", "U3.pin2"],
            vec!["U1.pin2"],
            vec!["U2.pin1", "U3.pin1"],
        ]
    );
}

#[derive(Debug, Clone)]
struct TracedSubcircuitGenerator;
static TRACED_PART_LINE: std::sync::Mutex<u32> = std::sync::Mutex::new(0);
impl SubcircuitGenerator for TracedSubcircuitGenerator {
    type Options = ();
    type Interface = ();
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        _interface: Self::Interface,
    ) {
        let line = line!() + 1;
        circuit.instantiate_part(TestPart);
        *TRACED_PART_LINE.lock().unwrap() = line;
    }
}

#[test]
fn test_traces_follow_subcircuit_instantiations() {
    let mut circuit = CircuitBuilder::new();
    let part_line = line!() + 1;
    let _ = TestPart::instantiate(&mut circuit);
    let subcircuit_line = line!() + 1;
    circuit.instantiate_subcircuit(TracedSubcircuitGenerator);
    let node_line = line!() + 1;
    let node = circuit.add_node();
    let circuit = circuit.build(&());

    assert!(
        circuit
            .parts
            .iter()
            .all(|part| part.trace.0.iter().all(|loc| loc.file() == file!()))
    );
    assert_eq!(lines(&circuit.parts[0].trace), vec![part_line]);
    assert_eq!(
        lines(&circuit.parts[1].trace),
        vec![subcircuit_line, *TRACED_PART_LINE.lock().unwrap()]
    );
    assert_eq!(lines(&circuit.nets[node.index()].trace), vec![node_line]);
    // Pin nodes of a part inside the subcircuit carry the subcircuit trace too.
    let inner_pin = circuit.parts[1].pin_mapping["pin1"];
    assert_eq!(
        lines(&circuit.nets[inner_pin].trace),
        lines(&circuit.parts[1].trace)
    );
}

#[derive(Debug, Clone)]
struct MultiGndPart;
impl Part for MultiGndPart {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "U".to_string()
    }

    fn pin_ids(&self) -> Vec<String> {
        ["VCC", "GND1", "GND2", "GND3"].map(String::from).to_vec()
    }

    fn value(&self) -> String {
        "multi_gnd".to_string()
    }

    fn internal_connections(&self) -> Vec<Vec<String>> {
        vec![
            ["GND1", "GND2", "GND3", "unknown"]
                .map(String::from)
                .to_vec(),
        ]
    }
}

#[test]
fn test_internal_connections_are_connected() {
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(MultiGndPart);
    let circuit = circuit.build(&());

    assert_eq!(
        connected_pin_names(&circuit),
        vec![vec!["U1.GND1", "U1.GND2", "U1.GND3"], vec!["U1.VCC"]]
    );
}

#[derive(Debug, Clone)]
struct LabeledSubcircuitGenerator;
impl SubcircuitGenerator for LabeledSubcircuitGenerator {
    type Options = ();
    type Interface = [Node; 1];
    type ProbePoints = ();

    // Interface node 0 is labeled "IN" inside; a part pin is labeled "OUT" (local)
    // and "VCC" (global).
    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let [input] = interface;
        circuit.label(input, NetLabel::local("IN"));
        let pins = TestPart::instantiate(circuit);
        circuit.connect(input, pins.pin1);
        circuit.label(pins.pin2, NetLabel::local("OUT"));
        let pins = TestPart::instantiate(circuit);
        circuit.label(pins.pin1, NetLabel::global("VCC"));
    }
}

#[test]
fn test_labels_connect_nets() {
    let mut circuit = CircuitBuilder::new();
    // U1 is the top-level part; U2, U3 / U4, U5 are inside the subcircuits.
    let left = circuit.instantiate_subcircuit(Named("left", LabeledSubcircuitGenerator));
    circuit.instantiate_subcircuit(Named("right", LabeledSubcircuitGenerator));
    let u5 = TestPart::instantiate(&mut circuit);
    circuit.label(u5.pin1, NetLabel::global("VCC"));
    circuit.label(u5.pin2, NetLabel::local("OUT"));
    circuit.label(left[0], NetLabel::local("A"));
    let circuit = circuit.build(&());

    assert_eq!(
        connected_pin_names(&circuit),
        vec![
            vec!["U1.pin1", "U3.pin1", "U5.pin1"],
            vec!["U1.pin2"],
            vec!["U2.pin1"],
            vec!["U2.pin2"],
            vec!["U3.pin2"],
            vec!["U4.pin1"],
            vec!["U4.pin2"],
            vec!["U5.pin2"],
        ]
    );

    assert_eq!(
        paths(&circuit),
        vec!["/", "/left/", "/left/", "/right/", "/right/"]
    );

    // The outer node of the interface has both the outer and the inner label.
    let names: Vec<_> = circuit.nets[left[0].index()]
        .labels
        .iter()
        .map(NodeLabel::net_name)
        .collect();
    assert_eq!(names, vec!["/A", "/left/IN"]);
}

#[test]
fn test_unused_names_still_connect() {
    let mut circuit = CircuitBuilder::new();
    let u1 = TestPart::instantiate(&mut circuit);
    let u2 = TestPart::instantiate(&mut circuit);
    circuit.label(u1.pin1, NetLabel::local("ALPHA"));
    circuit.label(u1.pin1, NetLabel::local("ZED"));
    circuit.label(u2.pin1, NetLabel::local("ZED"));
    let circuit = circuit.build(&());
    assert_eq!(
        connected_pin_names(&circuit),
        vec![vec!["U1.pin1", "U2.pin1"], vec!["U1.pin2"], vec!["U2.pin2"]]
    );
}

#[test]
fn test_automatic_subcircuit_names() {
    let mut circuit = CircuitBuilder::new();
    TestSubcircuitGenerator2::instantiate(&mut circuit);
    TestSubcircuitGenerator1::instantiate(&mut circuit);
    TestSubcircuitGenerator2::instantiate(&mut circuit);
    let circuit = circuit.build(&());
    assert_eq!(
        paths(&circuit),
        vec![
            "/TestSubcircuitGenerator2#1/",
            "/TestSubcircuitGenerator2#1/TestSubcircuitGenerator1#1/",
            "/TestSubcircuitGenerator2#1/TestSubcircuitGenerator1#1/",
            "/TestSubcircuitGenerator1#1/",
            "/TestSubcircuitGenerator1#1/",
            "/TestSubcircuitGenerator2#2/",
            "/TestSubcircuitGenerator2#2/TestSubcircuitGenerator1#1/",
            "/TestSubcircuitGenerator2#2/TestSubcircuitGenerator1#1/",
        ]
    );
}

#[derive(Debug, Clone)]
struct BadNamesGenerator;
static BAD_NAME_LINES: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
impl SubcircuitGenerator for BadNamesGenerator {
    type Options = ();
    type Interface = ();
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        _interface: Self::Interface,
    ) {
        let first = line!() + 1;
        circuit.instantiate_subcircuit(Named("a", TestSubcircuitGenerator1));
        let second = line!() + 1;
        circuit.instantiate_subcircuit(Named("a", TestSubcircuitGenerator1));
        let hash = line!() + 1;
        circuit.instantiate_subcircuit(Named("b#1", TestSubcircuitGenerator1));
        let node = circuit.add_node();
        let label = line!() + 1;
        circuit.label(node, NetLabel::local(""));
        *BAD_NAME_LINES.lock().unwrap() = vec![first, second, hash, label];
    }
}

#[test]
fn test_invalid_names_are_reported_with_traces() {
    let mut circuit = CircuitBuilder::new();
    let outer = line!() + 1;
    circuit.instantiate_subcircuit(BadNamesGenerator);
    let circuit = circuit.build(&());
    let [first, second, hash, label] = BAD_NAME_LINES.lock().unwrap()[..] else {
        panic!()
    };
    let errors = circuit.errors();
    assert_eq!(errors.len(), 3);
    assert_eq!(
        errors[0].kind,
        CircuitErrorKind::DuplicateInstanceName { name: "a".into() }
    );
    assert_eq!(lines(&errors[0].trace), vec![outer, second]);
    assert_eq!(lines(&errors[0].notes[0].trace), vec![outer, first]);
    assert!(matches!(&errors[1].kind, CircuitErrorKind::InvalidName { name, .. } if name == "b#1"));
    assert_eq!(lines(&errors[1].trace), vec![outer, hash]);
    assert!(
        matches!(&errors[2].kind, CircuitErrorKind::InvalidName { name, .. } if name.is_empty())
    );
    assert_eq!(lines(&errors[2].trace), vec![outer, label]);
}

#[test]
fn test_escape_sequences_in_names_are_rejected() {
    // `I/O` and `I{slash}O` would otherwise become the same net, and the parts `a/b` and
    // `a{slash}b` would get the same UUID.
    let mut circuit = CircuitBuilder::<()>::new();
    let a = circuit.instantiate_part(Named("a/b", TestPart));
    let b = circuit.instantiate_part(Named("a{slash}b", TestPart));
    circuit.label(a["pin1"], NetLabel::global("I/O"));
    circuit.label(b["pin1"], NetLabel::global("I{slash}O"));
    let invalid = invalid_names(&circuit.build(&()));
    assert_eq!(invalid, ["a{slash}b", "I{slash}O"]);
}

#[test]
fn test_invalid_ref_prefixes_and_base_names_are_rejected() {
    #[derive(Debug, Clone)]
    struct Based(&'static str);
    impl SubcircuitGenerator for Based {
        type Options = ();
        type Interface = ();
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), _: &mut CircuitBuilder<()>, _: ()) {}
        fn base_name(&self) -> String {
            self.0.into()
        }
    }
    let mut circuit = CircuitBuilder::<()>::new();
    for prefix in ["U1", "", "R 1", "U?", "#PWR", "a/b", "{x}", "Q"] {
        circuit.instantiate_part(crate::test_parts::CustomPart {
            ref_prefix: prefix,
            ..crate::test_parts::CustomPart::valid()
        });
    }
    circuit.instantiate_subcircuit(Based("{slash}"));
    circuit.instantiate_subcircuit(Based("a#1"));
    circuit.instantiate_subcircuit(Based(""));
    // Only used for automatic names.
    circuit.instantiate_subcircuit(Named("named", Based("{x}")));
    circuit.instantiate_subcircuit(Based("Stage2"));
    let invalid = invalid_names(&circuit.build(&()));
    assert_eq!(
        invalid,
        [
            "U1", "", "R 1", "U?", "#PWR", "a/b", "{x}", "{slash}", "a#1", ""
        ]
    );
}

#[derive(Debug, Clone)]
struct NamedPartsGenerator {
    reversed: bool,
}
impl SubcircuitGenerator for NamedPartsGenerator {
    type Options = ();
    type Interface = ();
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        _interface: Self::Interface,
    ) {
        let mut names = vec!["first", "second"];
        if self.reversed {
            names.reverse();
        }
        for name in names {
            circuit.instantiate_part(Named(name, TestPart));
        }
        circuit.instantiate_part(TestPart);
        circuit.instantiate_part(MultiGndPart);
    }
}

fn uuids_by_name(circuit: &BuiltCircuit) -> HashMap<String, uuid::Uuid> {
    circuit
        .parts
        .iter()
        .map(|part| (format!("{}{}", part.path, part.name), part.uuid()))
        .collect()
}

#[test]
fn test_part_uuids_are_stable() {
    let build = |reversed: bool, extra_part: bool| {
        let mut circuit = CircuitBuilder::new();
        if extra_part {
            circuit.instantiate_part(MultiGndPart);
        }
        circuit.instantiate_subcircuit(Named("sub", NamedPartsGenerator { reversed }));
        circuit.build(&())
    };

    let base = build(false, false);
    let reordered = build(true, false);
    let names: Vec<_> = uuids_by_name(&base).into_keys().sorted().collect();
    assert_eq!(
        names,
        vec!["/sub/U#1", "/sub/U#2", "/sub/first", "/sub/second"]
    );
    // Reordering explicitly named parts keeps every UUID even though the references change.
    assert_eq!(uuids_by_name(&base), uuids_by_name(&reordered));
    let ref_of = |circuit: &BuiltCircuit, name: &str| {
        let index = circuit.parts.iter().position(|part| part.name == name);
        circuit.ref_names[index.unwrap()].clone()
    };
    assert_eq!(ref_of(&base, "first"), "U1");
    assert_eq!(ref_of(&reordered, "first"), "U2");

    // Adding a part outside the subcircuit does not change the UUIDs inside it.
    let extended = build(false, true);
    let mut extended_uuids = uuids_by_name(&extended);
    extended_uuids.remove("/U#1");
    assert_eq!(uuids_by_name(&base), extended_uuids);

    let all: HashSet<_> = uuids_by_name(&extended).into_values().collect();
    assert_eq!(all.len(), extended.parts.len());
}

// A part between the interface nodes 0 (`pin1`) and 1 (`pin2`).
#[derive(Debug, Clone)]
struct InterfaceGenerator;
impl SubcircuitGenerator for InterfaceGenerator {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let [first, second] = interface;
        let part = TestPart::instantiate(circuit);
        circuit.connect(first, part.pin1);
        circuit.connect(second, part.pin2);
    }
}

#[test]
fn test_foreign_nodes_are_reported() {
    /// Uses a node of the circuit around it.
    #[derive(Debug, Clone)]
    struct UsesOuterNode(Node);
    impl SubcircuitGenerator for UsesOuterNode {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, [inner]: [Node; 1]) {
            circuit.connect(inner, self.0);
            circuit.label(self.0, NetLabel::local("X"));
        }
    }

    let mut circuit = CircuitBuilder::new();
    let outer = circuit.add_node();
    circuit.instantiate_subcircuit(UsesOuterNode(outer));
    // A clone shares the nodes.
    let mut clone = circuit.clone();
    clone.no_connect(outer);
    assert!(clone.errors.is_empty());
    let other = CircuitBuilder::<()>::new().add_node();
    let other_line = line!() + 1;
    circuit.no_connect(other);

    let built = circuit.build(&());
    assert!(
        built
            .errors()
            .iter()
            .all(|error| matches!(error.kind, CircuitErrorKind::ForeignNode))
    );
    assert_eq!(built.errors().len(), 3);
    assert_eq!(lines(&built.errors()[0].trace), vec![other_line]);
    // The uses are ignored: the inner node is not connected to the outer one, nor labeled.
    assert!(built.nets.node_weights().all(|node| node.labels.is_empty()));
    assert_eq!(built.nets.edge_count(), 0);
}

#[test]
fn test_nodes_created_after_cloning_are_foreign_to_the_other_builder() {
    let mut circuit = CircuitBuilder::<()>::new();
    let shared = circuit.add_node();
    let mut clone = circuit.clone();
    let mut grandchild = clone.clone();
    let original_node = circuit.add_node();
    let clone_node = clone.add_node();
    // Nodes made before cloning belong to every descendant.
    grandchild.no_connect(shared);
    assert!(grandchild.errors.is_empty());

    let clone_line = line!() + 1;
    circuit.connect(shared, clone_node);
    let original_line = line!() + 1;
    clone.label(original_node, NetLabel::local("X"));
    let grandchild_line = line!() + 1;
    grandchild.no_connect(clone_node);

    for (builder, line) in [
        (&circuit, clone_line),
        (&clone, original_line),
        (&grandchild, grandchild_line),
    ] {
        let built = builder.build(&());
        assert_eq!(built.errors().len(), 1, "{:?}", built.errors());
        assert!(matches!(
            built.errors()[0].kind,
            CircuitErrorKind::ForeignNode
        ));
        assert_eq!(lines(&built.errors()[0].trace), vec![line]);
        assert_eq!(built.nets.edge_count(), 0);
        assert!(built.nets.node_weights().all(|node| node.labels.is_empty()));
    }
}

/// The pin connected to `node` through the net it belongs to.
fn pin_on(circuit: &BuiltCircuit, node: Node) -> String {
    let pins = pins_by_node(circuit);
    let net = circuit
        .connected_nodes()
        .into_iter()
        .find(|net| net.contains(&node.index()))
        .unwrap();
    let mut ids: Vec<_> = net
        .iter()
        .filter_map(|node| pins.get(node))
        .map(|(_, pin_id)| pin_id.clone())
        .collect();
    assert_eq!(ids.len(), 1, "{ids:?}");
    ids.pop().unwrap()
}

#[test]
fn test_instantiate_subcircuit_keeps_the_order_of_an_array() {
    let mut circuit = CircuitBuilder::new();
    let [first, second] = circuit.instantiate_subcircuit(InterfaceGenerator);
    let [named_first, named_second] =
        circuit.instantiate_subcircuit(Named("b", InterfaceGenerator));
    let names: Vec<_> = circuit
        .subcircuits
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["InterfaceGenerator#1", "b"]);
    let circuit = circuit.build(&());
    assert_eq!(pin_on(&circuit, first), "pin1");
    assert_eq!(pin_on(&circuit, second), "pin2");
    assert_eq!(pin_on(&circuit, named_first), "pin1");
    assert_eq!(pin_on(&circuit, named_second), "pin2");
}

#[derive(crate::subcircuit::Interface)]
struct Crossed<T = Node> {
    to_pin2: T,
    to_pin1: T,
}

// A part with its pins connected to the fields named after them.
#[derive(Debug, Clone)]
struct CrossedGenerator;
impl SubcircuitGenerator for CrossedGenerator {
    type Options = ();
    type Interface = Crossed;
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) {
        let part = TestPart::instantiate(circuit);
        circuit.connect(interface.to_pin1, part.pin1);
        circuit.connect(interface.to_pin2, part.pin2);
    }
}

#[test]
fn test_instantiate_subcircuit_with_a_derived_interface() {
    let mut circuit = CircuitBuilder::new();
    let ports = circuit.instantiate_subcircuit(CrossedGenerator);
    let circuit = circuit.build(&());
    assert_eq!(pin_on(&circuit, ports.to_pin1), "pin1");
    assert_eq!(pin_on(&circuit, ports.to_pin2), "pin2");
}

/// `instantiate_connected` connects the pins given and leaves the others.
#[test]
fn test_instantiate_connected() {
    use crate::{basic::DiodeSod123, test_parts::Resistor};
    let mut c: CircuitBuilder = CircuitBuilder::new();
    let [input, out] = [c.add_node(), c.add_node()];
    c.label(input, NetLabel::global("IN"));
    c.label(out, NetLabel::global("OUT"));
    let r = c.instantiate_connected(Named("r", Resistor("1k")), [("2", out), ("1", input)]);
    let pins = [(DiodeSod123::A, r["2"])];
    let d = c.instantiate_connected(DiodeSod123::new("1N4148W"), pins);
    c.label(d.k, NetLabel::global("K"));
    // The nodes returned are those of the type of the part; names from run time are taken too.
    c.instantiate_connected(Resistor("1k"), [(String::from("1"), d.k)]);
    let netlist = c.build(&()).to_netlist().unwrap();
    let pins = |net: &str| {
        let net = netlist.nets.iter().find(|n| n.name == net).unwrap();
        let mut pins: Vec<String> = (net.nodes.iter())
            .map(|node| {
                format!(
                    "{}.{}",
                    netlist.components[node.component].ref_name, node.pin_id
                )
            })
            .collect();
        pins.sort();
        pins
    };
    assert_eq!(pins("IN"), ["R1.1"]);
    assert_eq!(pins("OUT"), ["D1.a", "R1.2"]);
    assert_eq!(pins("K"), ["D1.k", "R2.1"]);
}

/// The errors of `instantiate_connected` point at its call, also from a helper with `#[track_caller]`.
#[test]
fn test_instantiate_connected_locations() {
    use crate::test_parts::Resistor;
    #[track_caller]
    fn between(c: &mut CircuitBuilder, name: &str, a: Node, b: Node) {
        c.instantiate_connected(Named(name, Resistor("1k")), [("1", a), ("2", b)]);
    }
    let mut c: CircuitBuilder = CircuitBuilder::new();
    let foreign = CircuitBuilder::<()>::new().add_node();
    let node = c.add_node();
    let line = line!() + 1;
    c.instantiate_connected(Resistor("1k"), [("1", node), ("1", foreign)]);
    c.instantiate_connected(Resistor("1k"), [("1", foreign)]);
    between(&mut c, "r", node, node);
    between(&mut c, "r", node, node);
    let built = c.build(&());
    let errors: Vec<_> = (built.errors().iter())
        .map(|error| (error.trace.0[0].line(), error.kind.clone()))
        .collect();
    let twice = CircuitErrorKind::PinGivenTwice {
        name: "R#1".into(),
        pin_id: "1".into(),
    };
    let duplicate = CircuitErrorKind::DuplicateInstanceName { name: "r".into() };
    assert_eq!(
        errors,
        [
            // The second node is not looked at.
            (line, twice),
            (line + 1, CircuitErrorKind::ForeignNode),
            (line + 3, duplicate),
        ]
    );
    // What ERC shows as the place of a pin and of its connection.
    for part in &built.parts {
        let info = &built.nets[part.pin_mapping["1"]];
        assert!((line..line + 4).contains(&info.trace.0[0].line()));
        for connection in &info.connections {
            assert_eq!(connection.0[0].line(), info.trace.0[0].line());
        }
    }
}
