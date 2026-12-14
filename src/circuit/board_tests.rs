//! Tests of boards ([`CircuitBuilder::instantiate_board`]): their boundary in the whole circuit, and
//! the circuit of each ([`BuiltCircuit::boards`]).

use crate::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{BuiltCircuit, CircuitBuilder, Named, Node, SharedPart},
    erc::{ErcReport, ErcSettings, Severity},
    error::{CircuitErrorKind, CircuitWarningKind},
    kicad::{BomOptions, KicadNetlist, KicadPartInfo, KicadPinInfo},
    naming::NetLabel,
    netlist::Netlist,
    parts::PinType,
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, dual_comparator},
};

/// A supply: its outputs are `VCC` (a local label) and `GND` (a global one).
#[derive(Debug, Clone)]
struct Supply;

impl SubcircuitGenerator for Supply {
    type Options = ();
    /// The supply and the ground.
    type Interface = [Node; 2];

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
