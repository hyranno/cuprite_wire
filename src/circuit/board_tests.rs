//! Tests of boards ([`CircuitBuilder::instantiate_board`]): their boundary in the whole circuit, and
//! the circuit of each ([`BuiltCircuit::boards`]).

use crate::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{BuiltCircuit, CircuitBuilder, Named, Node, SharedPart},
    erc::{ErcPin, ErcReport, ErcRule, ErcSettings, ErcViolationKind, Severity},
    error::{CircuitErrorKind, CircuitWarningKind},
    kicad::{BomOptions, KicadNetlist, KicadPartInfo, KicadPinInfo},
    naming::NetLabel,
    netlist::Netlist,
    parts::PinType,
    subcircuit::{Interface, SubcircuitGenerator},
    test_parts::{CustomPart, dual_comparator},
};

/// A supply: its outputs are `VCC` (a local label) and `GND` (a global one).
#[derive(Debug, Clone)]
struct Supply;

impl SubcircuitGenerator for Supply {
    type Options = ();
    /// The supply and the ground.
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [vout, gnd]: [Node; 2]) {
        let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
        c.connect(r["1"], vout);
        c.connect(r["2"], gnd);
        c.label(vout, NetLabel::local("VCC"));
        c.label(gnd, NetLabel::global("GND"));
        c.power_flag(vout);
        c.power_flag(gnd);
    }
}

/// A load on `VCC` and `GND`, which something else must drive.
#[derive(Debug, Clone)]
struct Load;

impl SubcircuitGenerator for Load {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [vin, gnd]: [Node; 2]) {
        let r = c.instantiate_part(Named("r", Resistor0603::new("2k")));
        c.connect(r["1"], vin);
        c.connect(r["2"], gnd);
        c.label(vin, NetLabel::local("VCC"));
        c.label(gnd, NetLabel::global("GND"));
        c.virtual_pin(vin, PinType::PowerIn, "in");
        c.virtual_pin(gnd, PinType::PowerIn, "gnd");
    }
}

fn netlist(c: &CircuitBuilder) -> Netlist {
    c.build(&()).to_netlist().unwrap()
}

/// The pins (`/supply/r.1`) of each net, by the net name.
fn nets(netlist: &Netlist) -> Vec<(&str, Vec<String>)> {
    netlist
        .nets
        .iter()
        .map(|net| {
            let pins = net.nodes.iter().map(|node| {
                let component = &netlist.components[node.component];
                format!("{}.{}", component.instance_path(), node.pin_id)
            });
            (net.name.as_str(), pins.collect())
        })
        .collect()
}

fn expected<'a>(nets: &[(&'a str, &[&str])]) -> Vec<(&'a str, Vec<String>)> {
    nets.iter()
        .map(|&(name, pins)| (name, pins.iter().map(|pin| pin.to_string()).collect()))
        .collect()
}

fn summary(report: &ErcReport) -> Vec<(Severity, String)> {
    report
        .violations
        .iter()
        .map(|v| (v.severity, v.kind().to_string()))
        .collect()
}

fn error_kinds(circuit: &BuiltCircuit) -> Vec<CircuitErrorKind> {
    circuit.errors().iter().map(|e| e.kind.clone()).collect()
}

/// A supply board and a load board, connected by the first `wires` nodes of their interfaces.
fn supply_and_load(wires: usize) -> CircuitBuilder {
    let mut c = CircuitBuilder::new();
    let supply = c.instantiate_board(Named("supply", Supply));
    let load = c.instantiate_board(Named("load", Load));
    for i in 0..wires {
        c.connect(supply[i], load[i]);
    }
    c
}

/// A missing ground wire between boards is found although both have a global label `GND`.
#[test]
fn test_missing_ground_wire_is_reported() {
    let wired = netlist(&supply_and_load(2));
    assert_eq!(
        nets(&wired),
        expected(&[
            ("/load/VCC", &["/supply/r.1", "/load/r.1"]),
            ("load:GND", &["/supply/r.2", "/load/r.2"]),
        ])
    );
    // Each board has its own names for the nets.
    wired.erc(&ErcSettings::default()).assert_clean();

    let unwired = netlist(&supply_and_load(1));
    assert_eq!(
        nets(&unwired),
        expected(&[
            ("/load/VCC", &["/supply/r.1", "/load/r.1"]),
            ("load:GND", &["/load/r.2"]),
            ("supply:GND", &["/supply/r.2"]),
        ])
    );
    let report = unwired.erc(&ErcSettings::default());
    assert!(
        summary(&report)
            .iter()
            .any(|(severity, message)| *severity == Severity::Error
                && message.contains("load:GND")
                && message.contains("not driven")),
        "{report}"
    );
}

/// The same generator as a subcircuit of one board: its global labels are those of the board.
#[test]
fn test_subcircuits_of_one_board_share_global_labels() {
    let mut c = CircuitBuilder::new();
    let supply = c.instantiate_subcircuit(Named("supply", Supply));
    let load = c.instantiate_subcircuit(Named("load", Load));
    c.connect(supply[0], load[0]);
    assert_eq!(
        nets(&netlist(&c))[1],
        expected(&[("GND", &["/supply/r.2", "/load/r.2"])])[0]
    );
}

#[test]
fn test_global_labels_of_instances_of_a_board() {
    let mut c = CircuitBuilder::new();
    c.instantiate_board(Load);
    c.instantiate_board(Load);
    assert_eq!(
        nets(&netlist(&c)),
        expected(&[
            ("/Load#1/VCC", &["/Load#1/r.1"]),
            ("/Load#2/VCC", &["/Load#2/r.1"]),
            ("Load#1:GND", &["/Load#1/r.2"]),
            ("Load#2:GND", &["/Load#2/r.2"]),
        ])
    );
}

/// A board with a subcircuit and a part with a global label of its own.
#[derive(Debug, Clone)]
struct Nested;

impl SubcircuitGenerator for Nested {
    type Options = ();
    type Interface = [Node; 0];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
        c.instantiate_subcircuit(Named("inner", Load));
        c.instantiate_part(Named(
            "ic",
            CustomPart {
                global_labels: vec![("1", "GND")],
                ..CustomPart::valid()
            },
        ));
    }
}

/// Global labels connect across the subcircuits of a board, also those that parts give to their
/// pins, and not to the circuit around the board or to other boards. Boards may be in a subcircuit.
#[test]
fn test_global_labels_stay_on_the_board() {
    #[derive(Debug, Clone)]
    struct Rack;
    impl SubcircuitGenerator for Rack {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
            c.instantiate_board(Named("a", Nested));
            c.instantiate_board(Named("b", Nested));
            // Outside the boards.
            c.instantiate_subcircuit(Named("panel", Load));
        }
    }
    let mut c = CircuitBuilder::new();
    c.instantiate_subcircuit(Named("rack", Rack));
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    c.label(r["1"], NetLabel::global("GND"));
    c.label(r["2"], NetLabel::local("X"));
    let netlist = netlist(&c);
    let grounds: Vec<_> = nets(&netlist)
        .into_iter()
        .filter(|(name, _)| name.contains("GND"))
        .collect();
    assert_eq!(
        grounds,
        expected(&[
            ("GND", &["/r.1", "/rack/panel/r.2"]),
            ("rack/a:GND", &["/rack/a/ic.1", "/rack/a/inner/r.2"]),
            ("rack/b:GND", &["/rack/b/ic.1", "/rack/b/inner/r.2"]),
        ])
    );
}

/// A global label outside the boards names the net, whatever the boards are called.
#[test]
fn test_label_outside_the_boards_names_the_net() {
    #[derive(Debug, Clone)]
    struct Bench;
    impl SubcircuitGenerator for Bench {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [gnd]: [Node; 1]) {
            c.label(gnd, NetLabel::global("GND"));
        }
    }
    let mut c = CircuitBuilder::new();
    let board = c.instantiate_board(Named("A", Load));
    let [gnd] = c.instantiate_subcircuit(Bench);
    c.connect(board[1], gnd);
    let netlist = netlist(&c);
    assert_eq!(netlist.nets[1].name, "GND");
    assert_eq!(netlist.nets[1].label_names(), ["A:GND", "GND"]);
    assert_eq!(netlist.warnings, []);
}

/// Names of a net on one board are compared with each other, not with those on other boards.
#[test]
fn test_multiple_names_on_one_board() {
    #[derive(Debug, Clone)]
    struct TwoNames;
    impl SubcircuitGenerator for TwoNames {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [vin, gnd]: [Node; 2]) {
            let load = c.instantiate_subcircuit(Named("load", Load));
            c.connect(load[0], vin);
            c.connect(load[1], gnd);
            c.label(gnd, NetLabel::global("PGND"));
        }
    }
    let mut c = CircuitBuilder::new();
    let a = c.instantiate_board(Named("a", Load));
    let z = c.instantiate_board(Named("z", TwoNames));
    c.connect(a[1], z[1]);
    let warnings: Vec<_> = netlist(&c).warnings.into_iter().map(|w| w.kind).collect();
    assert_eq!(
        warnings,
        [CircuitWarningKind::MultipleNetNames {
            used: "a:GND".to_string(),
            others: vec!["z:GND".to_string(), "z:PGND".to_string()],
        }]
    );
}

/// Ground nets are recognized by the names on the boards, without the names of the boards.
#[test]
fn test_ground_nets_of_boards() {
    /// An IC with two ground pins on different nets: the first labeled with the name, the second
    /// not a ground net.
    #[derive(Debug, Clone)]
    struct Ic(&'static str);
    impl SubcircuitGenerator for Ic {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [gnd]: [Node; 1]) {
            let pin = |number, name| KicadPinInfo::new(number, Some(name), PinType::PowerIn);
            let kicad = KicadPartInfo {
                pins: [
                    ("1".to_string(), pin("1", "VSS")),
                    ("2".to_string(), pin("2", "AGND")),
                ]
                .into(),
                ..Default::default()
            };
            let u = c.instantiate_part(CustomPart {
                kicad: Some(kicad),
                ..CustomPart::valid()
            });
            c.connect(u["1"], gnd);
            c.label(u["1"], NetLabel::global(self.0));
            c.label(u["2"], NetLabel::global("VCC"));
            c.power_flag(u["1"]);
            c.power_flag(u["2"]);
        }
    }
    let ground_pins = |c: &CircuitBuilder| {
        let report = netlist(c).erc(&ErcSettings::default());
        summary(&report)
            .iter()
            .filter(|(_, message)| message.starts_with("ground pin \"AGND\""))
            .count()
    };
    let one_board = |board: &str, ground| {
        let mut c = CircuitBuilder::new();
        c.instantiate_board(Named(board, Ic(ground)));
        ground_pins(&c)
    };
    // `VSS` is matched whole, so not as `main:VSS`.
    assert_eq!(one_board("main", "VSS"), 1);
    assert_eq!(one_board("main", "0V"), 0);
    // Not a ground net for the name of the board, which would also hide the pin on `VCC`.
    assert_eq!(one_board("GND_board", "0V"), 0);
    assert_eq!(one_board("GND_board", "VSS"), 1);
    // The net is named `a:0V`, and is a ground net on `b`.
    let mut c = CircuitBuilder::new();
    let a = c.instantiate_board(Named("a", Ic("0V")));
    let b = c.instantiate_board(Named("b", Ic("VSS")));
    c.connect(a[0], b[0]);
    assert_eq!(ground_pins(&c), 2);
}

#[test]
fn test_nested_board() {
    #[derive(Debug, Clone)]
    struct Outer;
    impl SubcircuitGenerator for Outer {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: [Node; 2]) {
            let inner = c.instantiate_board(Named("inner", Load));
            c.connect(inner[0], ports[0]);
            c.connect(inner[1], ports[1]);
        }
    }
    let mut c = CircuitBuilder::new();
    let line = line!() + 1;
    c.instantiate_board(Named("outer", Outer));
    let built = c.build(&());
    assert_eq!(
        error_kinds(&built),
        [CircuitErrorKind::NestedBoard {
            board: "inner".to_string(),
            outer: "outer".to_string(),
        }]
    );
    let error = &built.errors()[0];
    assert_eq!(error.trace.0.len(), 2);
    assert_eq!(error.trace.0[0].line(), line);
    assert_eq!(
        error.to_string().lines().next().unwrap(),
        "error: the board \"inner\" is inside the board \"outer\""
    );

    // The same generator as a subcircuit has a board in it.
    let mut c = CircuitBuilder::new();
    c.instantiate_subcircuit(Named("outer", Outer));
    assert_eq!(error_kinds(&c.build(&())), []);
}

/// Places a unit of `part`.
#[derive(Debug, Clone)]
struct Channel {
    part: SharedPart,
    unit: u32,
}

impl SubcircuitGenerator for Channel {
    type Options = ();
    type Interface = [Node; 0];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
        c.place_unit(&self.part, self.unit);
    }
}

#[test]
fn test_shared_part_across_boards() {
    let mut c = CircuitBuilder::new();
    let part = c.shared_part(Named("U_CMP", dual_comparator()));
    c.instantiate_subcircuit(Channel {
        part: part.clone(),
        unit: 1,
    });
    c.instantiate_board(Named("load", Channel { part, unit: 2 }));
    let built = c.build(&());
    assert_eq!(
        error_kinds(&built),
        [CircuitErrorKind::SharedPartAcrossBoards {
            part: "U_CMP".to_string(),
            unit: 2,
            board: "load".to_string(),
        }]
    );
    assert_eq!(
        built.errors()[0].to_string().lines().next().unwrap(),
        "error: unit 2 of the shared part \"U_CMP\" is placed on the board \"load\", which does not have the part"
    );
}

/// A part shared by the subcircuits of one board is on that board.
#[test]
fn test_shared_part_on_a_board() {
    #[derive(Debug, Clone)]
    struct Window;
    impl SubcircuitGenerator for Window {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
            let part = c.shared_part(dual_comparator());
            for unit in 1..=2 {
                c.instantiate_subcircuit(Channel {
                    part: part.clone(),
                    unit,
                });
            }
        }
    }
    let mut c = CircuitBuilder::new();
    c.instantiate_board(Window);
    c.instantiate_board(Window);
    let built = c.build(&());
    assert_eq!(error_kinds(&built), []);
    assert_eq!(built.to_netlist().unwrap().components.len(), 2);
}

/// A board with parts in and out of a subcircuit, of several prefixes.
#[derive(Debug, Clone)]
struct Panel;

impl SubcircuitGenerator for Panel {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [vin, gnd]: [Node; 2]) {
        let c1 = c.instantiate_part(Capacitor0603::new("100n"));
        let r = c.instantiate_part(Named("sense", Resistor0603::new("1")));
        // An unnamed net.
        c.connect(c1["1"], r["1"]);
        c.connect(c1["2"], gnd);
        for _ in 0..2 {
            let [load_in, load_gnd] = c.instantiate_subcircuit(Load);
            c.connect(load_in, vin);
            c.connect(load_gnd, gnd);
        }
        c.connect(r["2"], vin);
        c.instantiate_part(Resistor0603::new("10k"));
    }
}

/// The circuit of `board` described without another circuit around it.
fn standalone(
    board: impl SubcircuitGenerator<Options = (), Interface = [Node; 2]>,
) -> BuiltCircuit {
    let mut c = CircuitBuilder::new();
    let ports = [c.add_node(), c.add_node()];
    board.construct_subcircuit(&(), &mut c, ports);
    c.build(&())
}

/// The circuit of each board gives what its generator gives alone: references, names and UUIDs.
#[test]
fn test_outputs_of_boards_are_those_of_the_boards_alone() {
    let mut c = CircuitBuilder::new();
    // Numbered outside the boards only.
    c.instantiate_part(Named("wire", Resistor0603::new("0")));
    let supply = c.instantiate_board(Named("supply", Supply));
    for name in ["a", "b"] {
        let panel = c.instantiate_board(Named(name, Panel));
        c.connect(panel[0], supply[0]);
        c.connect(panel[1], supply[1]);
    }
    let built = c.build(&());
    let names: Vec<_> = built.boards().iter().map(|board| board.name()).collect();
    assert_eq!(names, ["supply", "a", "b"]);

    let alone = [standalone(Supply), standalone(Panel), standalone(Panel)];
    for (board, alone) in built.boards().iter().zip(&alone) {
        assert!(board.circuit().boards().is_empty());
        let board = board.circuit().to_netlist().unwrap();
        let alone = alone.to_netlist().unwrap();
        let (kicad, alone_kicad) = (board.to_kicad().unwrap(), alone.to_kicad().unwrap());
        assert_eq!(kicad.to_string(), alone_kicad.to_string());
        let bom = |netlist: &KicadNetlist| netlist.bom(&BomOptions::default()).to_string();
        assert_eq!(bom(&kicad), bom(&alone_kicad));
        assert_eq!(board.snapshot(), alone.snapshot());
        assert_eq!(
            board.to_schematic().to_string(),
            alone.to_schematic().to_string()
        );
    }
}

/// The reference of a part in the whole circuit is the one on its board, after the board.
#[test]
fn test_references_of_boards() {
    #[derive(Debug, Clone)]
    struct Rack;
    impl SubcircuitGenerator for Rack {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
            c.instantiate_part(Named("shunt", Resistor0603::new("1m")));
            c.instantiate_board(Named("a/b", Panel));
        }
    }
    let mut c = CircuitBuilder::new();
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    c.label(r["1"], NetLabel::global("X"));
    let line = line!() + 1;
    c.instantiate_subcircuit(Named("rack", Rack));
    let built = c.build(&());
    let whole = built.to_netlist().unwrap();
    let components = |netlist: &Netlist| -> Vec<(String, String)> {
        let components = netlist.components.iter();
        components
            .map(|c| (c.instance_path(), c.ref_name.clone()))
            .collect()
    };
    let expected = |parts: &[(&str, &str)]| -> Vec<(String, String)> {
        parts
            .iter()
            .map(|&(path, ref_name)| (path.to_string(), ref_name.to_string()))
            .collect()
    };
    assert_eq!(
        components(&whole),
        expected(&[
            ("/r", "R1"),
            ("/rack/shunt", "R2"),
            ("/rack/a{slash}b/C#1", "rack/a{slash}b/C1"),
            ("/rack/a{slash}b/sense", "rack/a{slash}b/R1"),
            ("/rack/a{slash}b/R#1", "rack/a{slash}b/R2"),
            ("/rack/a{slash}b/Load#1/r", "rack/a{slash}b/R3"),
            ("/rack/a{slash}b/Load#2/r", "rack/a{slash}b/R4"),
        ])
    );
    let [board] = built.boards() else {
        panic!("{:?}", built.boards());
    };
    assert_eq!(board.name(), "rack/a{slash}b");
    assert_eq!(board.trace().0.len(), 2);
    assert_eq!(board.trace().0[0].line(), line);
    let on_board: Vec<_> = whole.components.iter().map(|c| c.board.as_ref()).collect();
    assert_eq!(on_board[..3], [None, None, Some(board.path())]);
    assert_eq!(
        components(&board.circuit().to_netlist().unwrap()),
        expected(&[
            ("/C#1", "C1"),
            ("/sense", "R1"),
            ("/R#1", "R2"),
            ("/Load#1/r", "R3"),
            ("/Load#2/r", "R4"),
        ])
    );

    // Nets without labels are named after the references.
    let has_net = |name: &str| whole.nets.iter().any(|net| net.name == name);
    assert!(
        has_net("Net-(rack/a{slash}b/C1-Pad1)"),
        "{:?}",
        nets(&whole)
    );
    // The snapshot is read back.
    let snapshot = whole.snapshot();
    assert_eq!(snapshot.to_string().parse(), Ok(snapshot));
}

/// A KiCad netlist with the parts of several boards is an error.
#[test]
fn test_kicad_netlist_of_the_whole_circuit() {
    let errors = netlist(&supply_and_load(2)).to_kicad().unwrap_err();
    let [error] = errors.errors.as_slice() else {
        panic!("{errors}");
    };
    assert_eq!(
        error.kind,
        CircuitErrorKind::KicadNetlistOfBoards {
            boards: vec!["supply".to_string(), "load".to_string()],
        }
    );
    assert_eq!(error.notes.len(), 1);
    let text = error.to_string();
    assert_eq!(
        text.lines().next().unwrap(),
        "error: a KiCad netlist is that of one board, but the circuit has the boards supply, load; \
         convert the circuit of each (`BuiltCircuit::boards`)"
    );
    assert!(text.contains("note: the board \"load\" is here"), "{text}");

    // Also of a single board: its references and UUIDs would not be those of the board.
    let mut c = CircuitBuilder::new();
    c.instantiate_board(Load);
    assert!(netlist(&c).to_kicad().is_err());
}

/// The errors of a board are also those of its circuit.
#[test]
fn test_errors_on_a_board() {
    #[derive(Debug, Clone)]
    struct Twice;
    impl SubcircuitGenerator for Twice {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, _: [Node; 0]) {
            c.instantiate_board(Named("inner", Load));
        }
    }
    let mut c = CircuitBuilder::new();
    c.instantiate_board(Named("outer", Twice));
    c.instantiate_board(Named("load", Load));
    let built = c.build(&());
    let [outer, load] = built.boards() else {
        panic!("{:?}", built.boards());
    };
    assert_eq!(error_kinds(outer.circuit()), error_kinds(&built));
    assert_eq!(error_kinds(outer.circuit()).len(), 1);
    assert_eq!(error_kinds(load.circuit()), []);
}

/// A board with `(interface value, label)`s, each on a resistor pin, and the interface values
/// `tied` connected to each other on the board.
#[derive(Debug, Clone)]
struct Ports {
    labels: Vec<(usize, NetLabel)>,
    tied: Option<[usize; 2]>,
}

impl Ports {
    fn new(labels: impl IntoIterator<Item = (usize, NetLabel)>) -> Self {
        Ports {
            labels: labels.into_iter().collect(),
            tied: None,
        }
    }
}

impl SubcircuitGenerator for Ports {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: [Node; 2]) {
        // Two pins on each, so that the rules about single pins do not apply.
        for name in ["r1", "r2"] {
            let r = c.instantiate_part(Named(name, Resistor0603::new("1k")));
            c.connect(r["1"], ports[0]);
            c.connect(r["2"], ports[1]);
        }
        for (port, label) in &self.labels {
            c.label(ports[*port], label.clone());
        }
        if let Some([a, b]) = self.tied {
            c.connect(ports[a], ports[b]);
        }
    }
}

/// The violations of the rules about boards.
fn board_violations(c: &CircuitBuilder) -> Vec<ErcViolationKind> {
    let report = netlist(c).erc(&ErcSettings::default());
    let violations = report.violations.iter().map(|v| v.kind().clone());
    violations
        .filter(|kind| {
            matches!(
                kind,
                ErcViolationKind::BoardPortNotConnected { .. }
                    | ErcViolationKind::BoardNetNamesDiffer { .. }
            )
        })
        .collect()
}

/// `pins` are passive pins (`x/R1.2`).
fn not_connected(net: &str, board: &str, ports: &[&str], pins: &[&str]) -> ErcViolationKind {
    ErcViolationKind::BoardPortNotConnected {
        net: net.to_string(),
        board: board.to_string(),
        ports: ports.iter().map(|port| port.to_string()).collect(),
        pins: pins
            .iter()
            .map(|pin| {
                let (ref_name, pin_id) = pin.split_once('.').unwrap();
                ErcPin::Part {
                    ref_name: ref_name.to_string(),
                    pin_id: pin_id.to_string(),
                    pin_type: PinType::Passive,
                }
            })
            .collect(),
    }
}

fn names_differ(net: &str, names: &[&str]) -> ErcViolationKind {
    ErcViolationKind::BoardNetNamesDiffer {
        net: net.to_string(),
        names: names.iter().map(|name| name.to_string()).collect(),
    }
}

#[test]
fn test_board_port_not_connected() {
    let ports = || Ports::new([(0, NetLabel::global("A")), (1, NetLabel::global("B"))]);
    let mut c = CircuitBuilder::new();
    let line = line!() + 1;
    let x = c.instantiate_board(Named("x", ports()));
    let r = c.instantiate_part(Resistor0603::new("1k"));
    // A part outside the boards is a connection.
    c.connect(x[0], r["1"]);
    assert_eq!(
        board_violations(&c),
        [not_connected("x:B", "x", &["1"], &["x/R1.2", "x/R2.2"])]
    );
    let report = netlist(&c).erc(&ErcSettings::default());
    let violation = report
        .violations
        .iter()
        .find(|v| matches!(v.kind(), ErcViolationKind::BoardPortNotConnected { .. }))
        .unwrap();
    assert_eq!(violation.severity, Severity::Warning);
    assert_eq!(violation.diagnostic.trace.0[0].line(), line);
    assert_eq!(
        violation.kind().to_string(),
        "net \"x:B\": the interface of the board \"x\" is not connected to anything outside the board: index [1]; \
         its pins on the board: x/R1: 2; x/R2: 2"
    );

    // A label is not a connection, and a pin of the test bench is.
    let mut labeled = c.clone();
    labeled.label(x[1], NetLabel::global("OUT"));
    assert_eq!(
        board_violations(&labeled),
        [not_connected("OUT", "x", &["1"], &["x/R1.2", "x/R2.2"])]
    );
    let mut bench = c.clone();
    bench.virtual_pin(x[1], PinType::Input, "load");
    assert_eq!(board_violations(&bench), []);
    // So is another board.
    let y = c.instantiate_board(Named("y", ports()));
    c.connect(x[0], y[0]);
    c.connect(x[1], y[1]);
    assert_eq!(board_violations(&c), []);
}

/// The message names the pins by part, those of connectors first and only a few others, and writes a
/// field name as it is.
#[test]
fn test_pins_of_a_board_port_not_connected() {
    #[derive(Debug, Clone, Interface)]
    struct GroundPorts<T = Node> {
        gnd: T,
    }
    #[derive(Debug, Clone)]
    struct Grounds(usize);
    impl SubcircuitGenerator for Grounds {
        type Options = ();
        type Interface = GroundPorts;
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: GroundPorts) {
            for _ in 0..self.0 {
                let r = c.instantiate_part(Resistor0603::new("1k"));
                c.connect(r["1"], ports.gnd);
            }
            let j = c.instantiate_part(CustomPart {
                ref_prefix: "J",
                ..CustomPart::valid()
            });
            c.connect(j["2"], ports.gnd);
            c.virtual_pin(ports.gnd, PinType::Input, "probe");
        }
    }
    let violation = |resistors: usize| {
        let mut c = CircuitBuilder::new();
        c.instantiate_board(Named("x", Grounds(resistors)));
        let [violation] = board_violations(&c).try_into().unwrap();
        violation
    };
    let message = |kind: &ErcViolationKind| {
        let text = kind.to_string();
        text.split_once("outside the board: ")
            .unwrap()
            .1
            .to_string()
    };
    assert_eq!(
        message(&violation(1)),
        "gnd; its pins on the board: x/J1: 2; x/R1: 1; virtual pin \"probe\" (input)"
    );
    let many = violation(10);
    assert_eq!(
        message(&many),
        "gnd; its pins on the board: x/J1: 2; x/R1: 1; x/R2: 1; x/R3: 1; x/R4: 1; x/R5: 1; \
         and 6 other pins"
    );
    // A connector with many pins leaves room for the next one.
    let pins =
        |part: &'static str, count: usize| (1..=count).map(move |pin| format!("{part}.{pin}"));
    let pins: Vec<_> = pins("x/J3", 8).chain(pins("x/J4", 6)).collect();
    let pins: Vec<_> = pins.iter().map(String::as_str).collect();
    assert_eq!(
        message(&not_connected("x:GND", "x", &["gnd"], &pins)),
        "gnd; its pins on the board: x/J3: 1, 2, 3, 4, 5, 6 and 2 more; x/J4: 1, 2, 3, 4, 5, 6"
    );
    // The field has them all.
    assert!(
        matches!(&many, ErcViolationKind::BoardPortNotConnected { pins, .. } if pins.len() == 12)
    );
}

/// An interface value that is connected to nothing on its board is the end of a wire, not a
/// connection.
#[test]
fn test_wire_to_a_board_port_without_pins() {
    /// A board with a resistor pin, a virtual pin and nothing on the values of its interface.
    #[derive(Debug, Clone)]
    struct Partial;
    impl SubcircuitGenerator for Partial {
        type Options = ();
        type Interface = [Node; 3];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: [Node; 3]) {
            let r = c.instantiate_part(Resistor0603::new("1k"));
            c.connect(r["1"], ports[0]);
            c.virtual_pin(ports[1], PinType::Input, "probe");
            c.label(ports[2], NetLabel::global("NC"));
        }
    }
    let wired_to = |port: usize| {
        let mut c = CircuitBuilder::new();
        let x = c.instantiate_board(Named("x", Ports::new([(0, NetLabel::global("SIG"))])));
        let y = c.instantiate_board(Named("y", Partial));
        c.no_connect(x[1]);
        for other in (0..2).filter(|other| *other != port) {
            c.no_connect(y[other]);
        }
        c.connect(x[0], y[port]);
        (c, x, y)
    };
    let of_x = |c: &CircuitBuilder| -> Vec<ErcViolationKind> {
        let mut kinds = board_violations(c);
        kinds.retain(|kind| matches!(kind, ErcViolationKind::BoardPortNotConnected { .. }));
        kinds
    };
    assert_eq!(of_x(&wired_to(0).0), []);
    assert_eq!(of_x(&wired_to(1).0), []);
    let (mut c, x, y) = wired_to(2);
    assert_eq!(
        of_x(&c),
        [not_connected("x:SIG", "x", &["0"], &["x/R1.1", "x/R2.1"])]
    );
    // Not used in this product.
    let mut unused = c.clone();
    unused.no_connect(x[0]);
    assert_eq!(of_x(&unused), []);
    // A third board with a pin is a connection.
    let z = c.instantiate_board(Named("z", Partial));
    c.connect(y[2], z[0]);
    assert_eq!(of_x(&c), []);
}

/// Interface values connected on the board are reported together, and a wire between two nets of
/// one board is a connection of both.
#[test]
fn test_ports_of_one_board_on_a_net() {
    let mut c = CircuitBuilder::new();
    c.instantiate_board(Named(
        "x",
        Ports {
            labels: vec![(0, NetLabel::global("A"))],
            tied: Some([0, 1]),
        },
    ));
    assert_eq!(
        board_violations(&c),
        [not_connected(
            "x:A",
            "x",
            &["0", "1"],
            &["x/R1.1", "x/R1.2", "x/R2.1", "x/R2.2"]
        )]
    );

    let mut c = CircuitBuilder::new();
    let x = c.instantiate_board(Named("x", Ports::new([])));
    c.connect(x[0], x[1]);
    assert_eq!(board_violations(&c), []);
}

/// Only the interfaces of boards are checked, also of those inside a subcircuit.
#[test]
fn test_ports_of_a_board_in_a_subcircuit() {
    #[derive(Debug, Clone)]
    struct Rack;
    impl SubcircuitGenerator for Rack {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: [Node; 2]) {
            let x = c.instantiate_board(Named("x", Ports::new([(0, NetLabel::local("A"))])));
            let inner = c.instantiate_subcircuit(Named("inner", Ports::new([])));
            c.connect(x[0], ports[0]);
            c.connect(x[1], inner[1]);
        }
    }
    let mut c = CircuitBuilder::new();
    c.instantiate_subcircuit(Named("rack", Rack));
    // The interface of the rack has nothing on it.
    assert_eq!(
        board_violations(&c),
        [not_connected(
            "/rack/x/A",
            "rack/x",
            &["0"],
            &["rack/x/R1.1", "rack/x/R2.1"]
        )]
    );
}

/// A no-connect mark outside the board is about its interface, not about the net on the board:
/// the pins on it may be several, and still need a driver.
#[test]
fn test_no_connect_on_a_board_port() {
    /// A net with `pins` pins, and a supply pin if `powered`. The mark is on the board if `marked`.
    #[derive(Debug, Clone)]
    struct Aux {
        pins: usize,
        powered: bool,
        marked: bool,
    }
    impl SubcircuitGenerator for Aux {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [aux]: [Node; 1]) {
            for _ in 0..self.pins {
                let r = c.instantiate_part(Resistor0603::new("1k"));
                c.connect(r["1"], aux);
                c.no_connect(r["2"]);
            }
            if self.powered {
                c.virtual_pin(aux, PinType::PowerIn, "supply");
            }
            if self.marked {
                c.no_connect(aux);
            }
        }
    }
    let rules = |pins, powered, marked| -> Vec<&'static str> {
        let mut c = CircuitBuilder::new();
        let [aux] = c.instantiate_board(Aux {
            pins,
            powered,
            marked,
        });
        if !marked {
            c.no_connect(aux);
        }
        let report = netlist(&c).erc(&ErcSettings::default());
        let rules = report.violations.iter().map(|v| match v.kind() {
            ErcViolationKind::NoConnectConnected { .. } => "connected",
            ErcViolationKind::PowerPinNotDriven { .. } => "not driven",
            kind => panic!("{kind}"),
        });
        rules.collect()
    };
    assert_eq!(rules(2, false, false), [""; 0]);
    assert_eq!(rules(2, true, false), ["not driven"]);
    // A single floating pin is what the mark says, as in KiCad.
    assert_eq!(rules(1, false, false), [""; 0]);
    assert_eq!(rules(1, true, false), [""; 0]);
    // The mark of the board itself is about its net.
    assert_eq!(rules(2, false, true), ["connected"]);

    // Connected to another board, the mark is wrong.
    let mut c = CircuitBuilder::new();
    let x = c.instantiate_board(Named("x", Ports::new([])));
    let y = c.instantiate_board(Named("y", Ports::new([])));
    for i in 0..2 {
        c.connect(x[i], y[i]);
    }
    c.no_connect(x[0]);
    let report = netlist(&c).erc(&ErcSettings::default());
    assert!(
        matches!(
            report.violations[0].kind(),
            ErcViolationKind::NoConnectConnected { .. }
        ),
        "{report}"
    );
}

/// Connects the boards by both values of their interfaces, the second named `GND` on each.
fn wired_boards<const N: usize>(names: [&[NetLabel]; N]) -> (CircuitBuilder, Node) {
    let mut c = CircuitBuilder::new();
    let mut first: Option<[Node; 2]> = None;
    for (i, labels) in names.into_iter().enumerate() {
        let labels = labels.iter().map(|label| (0, label.clone()));
        let board = Ports::new(labels.chain([(1, NetLabel::global("GND"))]));
        let name = format!("b{i}");
        let ports = c.instantiate_board(Named(&name, board));
        let first = *first.get_or_insert(ports);
        if i > 0 {
            c.connect(first[0], ports[0]);
            c.connect(first[1], ports[1]);
        }
    }
    (c, first.unwrap()[0])
}

#[test]
fn test_boards_naming_a_net_differently() {
    let global = |name: &str| NetLabel::global(name);
    let local = |name: &str| NetLabel::local(name);
    let violations = |names: [&[NetLabel]; 2]| board_violations(&wired_boards(names).0);
    // Global or local, the name is the same.
    assert_eq!(violations([&[global("SDA")], &[local("SDA")]]), []);
    // A board without a name for the net cannot be compared.
    assert_eq!(violations([&[global("SDA")], &[]]), []);
    assert_eq!(
        violations([&[global("SDA")], &[local("SCL")]]),
        [names_differ("b0:SDA", &["/b1/SCL", "b0:SDA"])]
    );
    // Any common name is enough.
    assert_eq!(
        violations([&[global("SDA"), local("D")], &[global("D"), local("X")]]),
        []
    );

    // Three boards: a name in common with one of them, also through a board with two names.
    let (c, _) = wired_boards([&[global("A")], &[global("B")], &[global("A")]]);
    assert_eq!(
        board_violations(&c),
        [names_differ("b0:A", &["b0:A", "b1:B"])]
    );
    let (c, _) = wired_boards([&[global("A")], &[global("B")], &[global("A"), global("B")]]);
    assert_eq!(board_violations(&c), []);

    // Names outside the boards are not compared.
    let (mut c, node) = wired_boards([&[global("A")], &[global("A")]]);
    c.label(node, global("WIRE"));
    assert_eq!(board_violations(&c), []);
}

#[test]
fn test_allowed_board_rules() {
    let (mut c, node) = wired_boards([&[NetLabel::global("TX")], &[NetLabel::global("RX")]]);
    let report = netlist(&c).erc(&ErcSettings::default());
    let [violation] = report.violations.as_slice() else {
        panic!("{report}");
    };
    assert_eq!(violation.severity, Severity::Warning);
    assert_eq!(violation.diagnostic.notes.len(), 1);
    assert_eq!(
        violation.kind().to_string(),
        "net \"b0:TX\" connects boards that name it differently: \"b0:TX\", \"b1:RX\""
    );
    c.erc_allow(node, ErcRule::BoardNetNamesDiffer);
    netlist(&c).erc(&ErcSettings::default()).assert_clean();

    let mut c = CircuitBuilder::new();
    let x = c.instantiate_board(Named("x", Ports::new([])));
    for port in x {
        c.erc_allow(port, ErcRule::BoardPortNotConnected);
    }
    netlist(&c).erc(&ErcSettings::default()).assert_clean();
}

/// Of the wires with an allowance of the names that differ, swapped ones are still reported.
#[test]
fn test_allowed_board_names() {
    /// The board `lcd` (`LCD_SCL`, `LCD_SDA`) on the board `mcu` (`SCL`, `SDA`), whose pins `wires` are
    /// connected to those of `lcd`.
    fn display(wires: [usize; 2]) -> Netlist {
        let mut c = CircuitBuilder::new();
        let mut board = |name: &str, labels: [&str; 2]| {
            let labels = labels.map(NetLabel::global).into_iter().enumerate();
            c.instantiate_board(Named(name, Ports::new(labels)))
        };
        let lcd = board("lcd", ["LCD_SCL", "LCD_SDA"]);
        let mcu = board("mcu", ["SCL", "SDA"]);
        for (lcd, wire) in lcd.into_iter().zip(wires) {
            c.connect(lcd, mcu[wire]);
        }
        c.allow_board_names(lcd[0], ["LCD_SCL", "SCL"]);
        c.allow_board_names(lcd[1], ["LCD_SDA", "SDA"]);
        netlist(&c)
    }
    let report = display([0, 1]).erc(&ErcSettings::default());
    report.assert_clean();
    assert_eq!(report.unused_allowances, []);

    let report = display([1, 0]).erc(&ErcSettings::default());
    let kinds: Vec<_> = report.violations.iter().map(|v| v.kind().clone()).collect();
    assert_eq!(
        kinds,
        [
            names_differ("lcd:LCD_SCL", &["lcd:LCD_SCL", "mcu:SDA"]),
            names_differ("lcd:LCD_SDA", &["lcd:LCD_SDA", "mcu:SCL"]),
        ]
    );
    let [unused, _] = report.unused_allowances.as_slice() else {
        panic!("{:?}", report.unused_allowances);
    };
    assert_eq!(unused.rule, ErcRule::BoardNetNamesDiffer);
    assert_eq!(unused.board_names, ["LCD_SCL", "SCL"]);
    let message = unused.to_string();
    assert!(
        message.starts_with(
            "net \"lcd:LCD_SCL\": BoardNetNamesDiffer is allowed for the names \"LCD_SCL\", \"SCL\", \
             but the boards do not differ in these alone\n"
        ),
        "{message}"
    );
}

#[test]
fn test_names_that_allow_boards_to_differ() {
    let global = |name: &str| NetLabel::global(name);
    let local = |name: &str| NetLabel::local(name);
    let violations = |labels: [&[NetLabel]; 3], names: &[&str]| {
        let (mut c, node) = wired_boards(labels);
        c.allow_board_names(node, names.iter().copied());
        board_violations(&c).len()
    };
    let (a, b, d) = (global("A"), local("B"), global("D"));
    // Local or global, without the path; each of three boards needs a name of the list.
    let boards = [
        std::slice::from_ref(&a),
        std::slice::from_ref(&b),
        std::slice::from_ref(&d),
    ];
    assert_eq!(violations(boards, &["A", "B", "D"]), 0);
    assert_eq!(violations(boards, &["A", "B"]), 1);
    assert_eq!(violations(boards, &["A", "/b1/B", "D"]), 1);
    // One of the names of a board is enough, as the message has only one.
    let names = [a.clone(), local("X")];
    assert_eq!(violations([&names, boards[1], &[]], &["A", "B"]), 0);

    // Two allowances do not add up, and one that is used with `erc_allow` counts as used.
    let (mut c, node) = wired_boards(boards);
    c.allow_board_names(node, ["A", "B"]);
    c.allow_board_names(node, ["B", "D"]);
    assert_eq!(board_violations(&c).len(), 1);
    c.erc_allow(node, ErcRule::BoardNetNamesDiffer);
    c.allow_board_names(node, ["A", "B", "D"]);
    let report = netlist(&c).erc(&ErcSettings::default());
    report.assert_clean();
    assert_eq!(report.unused_allowances.len(), 2);
}

#[test]
fn test_wrong_board_names() {
    let errors = |names: &[&str]| -> Vec<String> {
        let (mut c, node) = wired_boards([&[NetLabel::global("A")], &[NetLabel::global("B")]]);
        c.allow_board_names(node, names.iter().copied());
        let errors = c.build(&()).to_netlist().unwrap_err();
        errors
            .errors
            .iter()
            .map(|error| error.kind.to_string())
            .collect()
    };
    let few = "`allow_board_names` needs the different names that the boards give the net, at least two, \
               but is given";
    assert_eq!(errors(&[]), [format!("{few} []")]);
    assert_eq!(errors(&["A", "A"]), [format!("{few} [\"A\", \"A\"]")]);
    assert_eq!(errors(&["A", ""]).len(), 1);
}
