use super::*;
use crate::{
    basic::{Capacitor0603, DiodeSod123, DualOpAmpSoic8, Inductor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    kicad::KicadPinInfo,
    parts::PartExt,
    subcircuit::{Interface, SubcircuitGenerator},
    test_parts::{self, Capacitor, CustomPart, OpAmp, Resistor},
};

fn schematic(circuit: &CircuitBuilder) -> Schematic {
    circuit.build(&()).to_netlist().unwrap().to_schematic()
}

fn cell<'a>(schematic: &'a Schematic, name: &str) -> &'a Cell {
    schematic
        .cells
        .iter()
        .find(|cell| cell.name == name)
        .unwrap_or_else(|| panic!("no cell {name}"))
}

/// The supply cells, as (type, name).
fn supplies(schematic: &Schematic) -> Vec<(&str, &str)> {
    schematic
        .cells
        .iter()
        .filter(|cell| cell.name.starts_with("#PWR"))
        .map(|cell| (cell.cell_type.as_str(), cell.attributes[0].1.as_str()))
        .collect()
}

#[test]
fn test_golden_rc_filter() {
    let schematic = schematic(&test_parts::rc_filter());
    test_parts::check_golden("rc_filter_schematic.json", &schematic.to_string());
}

/// Two-terminal parts get their symbol, ports in the order of the SPICE nodes from the top.
#[test]
fn test_two_terminal_symbols() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let c = circuit.instantiate_part(Named("c", Capacitor("1u")));
    circuit.connect(r["2"], c["1"]);
    let schematic = schematic(&circuit);
    let r = cell(&schematic, "R1");
    assert_eq!(r.cell_type, "r_v");
    assert_eq!(
        r.ports
            .iter()
            .map(|port| (port.name.as_str(), port.direction))
            .collect::<Vec<_>>(),
        [("A", Direction::Input), ("B", Direction::Output)]
    );
    assert_eq!(r.attributes, [("value", "10k".to_string())]);
    let c = cell(&schematic, "C1");
    assert_eq!(c.cell_type, "c_v");
    // R1 pin 2 and C1 pin 1 share a net.
    assert_eq!(r.ports[1].bit, c.ports[0].bit);
    assert_ne!(r.ports[0].bit, c.ports[1].bit);
}

/// Ports as (name, direction).
fn ports(cell: &Cell) -> Vec<(&str, Direction)> {
    cell.ports
        .iter()
        .map(|port| (port.name.as_str(), port.direction))
        .collect()
}

/// Parts without symbols are boxes named by their reference, outputs on the right.
#[test]
fn test_box() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(OpAmp.with_schematic_symbols([]));
    circuit.connect(u["out"], u["in_n"]);
    let schematic = schematic(&circuit);
    let u = cell(&schematic, "U1");
    assert_eq!(u.cell_type, "U1");
    let ports: Vec<_> = u
        .ports
        .iter()
        .map(|port| (port.name.as_str(), port.direction))
        .collect();
    assert_eq!(
        ports,
        [
            ("out:OUT", Direction::Output),
            ("vdd:V+", Direction::Input),
            ("in_p:+", Direction::Input),
            ("in_n:-", Direction::Input),
            ("vss:V-", Direction::Input),
        ]
    );
    assert_eq!(u.ports[0].bit, u.ports[3].bit);
}

/// A part with `pins` (pin ID and pad, name, type) of the KiCad symbol `symbol`, without SPICE.
fn kicad_part(symbol: &str, pins: &[(&'static str, &str, PinType)]) -> CustomPart {
    let mut info = test_parts::two_pin_kicad_info("Package_SO:SOIC-8", symbol);
    info.pins = (pins.iter())
        .map(|&(pin, name, pin_type)| {
            let pin_info = KicadPinInfo::new(pin, Some(name), pin_type);
            (pin.to_string(), pin_info)
        })
        .collect();
    CustomPart {
        pin_ids: pins.iter().map(|&(pin, ..)| pin).collect(),
        kicad: Some(info),
        spice: None,
        ..CustomPart::valid()
    }
}

/// The pins of a box are grouped by type and name, in the order of the part in each group, and named
/// without the markup of KiCad.
#[test]
fn test_box_pin_order() {
    use PinType::{Bidirectional, Input, Output, Passive, PowerIn, PowerOut};
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(kicad_part(
        "MCU:X",
        &[
            ("1", "GND", PowerIn),
            ("2", "PA0", Bidirectional),
            ("3", "XTAL", Passive),
            ("4", "TX", Output),
            ("5", "V_{CCA}", PowerIn),
            ("6", "~{RESET}", Input),
            ("7", "GND", Passive),
            ("8", "PA1{slash}SDA", Bidirectional),
            ("9", "VDD", PowerIn),
            ("10", "VREG", PowerOut),
            ("11", "VS-", PowerIn),
        ],
    ));
    // A connector keeps the order of its pins, whatever they are connected to.
    let j = circuit.instantiate_part(kicad_part(
        "Connector:Conn",
        &[("1", "Pin_1", Passive), ("2", "Pin_2", Passive)],
    ));
    circuit.label(j["1"], NetLabel::global("GND"));
    circuit.label(j["2"], NetLabel::global("+5V"));
    let schematic = schematic(&circuit);
    let side = |name: &str, side: Direction| -> Vec<String> {
        (ports(cell(&schematic, name)).into_iter())
            .filter(|(_, direction)| *direction == side)
            .map(|(name, _)| name.to_string())
            .collect()
    };
    assert_eq!(
        side("X1", Direction::Input),
        [
            "5:VCCA", "9:VDD", "6:~RESET", "3:XTAL", "1:GND", "7:GND", "11:VS-"
        ]
    );
    assert_eq!(
        side("X1", Direction::Output),
        ["10:VREG", "4:TX", "2:PA0", "8:PA1/SDA"]
    );
    assert_eq!(side("X2", Direction::Input), ["1:Pin_1", "2:Pin_2"]);
}

/// Without a SPICE element that tells what a part is, the name of its symbol in `Device` does.
#[test]
fn test_device_library() {
    let part = |symbol: &str, names: [&str; 2]| {
        let [a, b] = names;
        kicad_part(
            symbol,
            &[("2", b, PinType::Passive), ("1", a, PinType::Passive)],
        )
    };
    for (symbol, names, cell_type, top) in [
        ("Device:R", ["", ""], "r_v", "1"),
        ("Device:R_Small_US", ["", ""], "r_v", "1"),
        ("Device:C_Polarized", ["", ""], "c_v", "1"),
        ("Device:L", ["1", "2"], "l_v", "1"),
        ("Device:Crystal", ["1", "2"], "xtal", "1"),
        ("Device:D_Zener", ["K", "A"], "d_v", "2"),
        // No symbol of the skin is one of these.
        ("Device:D_TVS", ["A1", "A2"], "X1", "2:A2"),
        ("Device:FerriteBead", ["", ""], "X1", "2"),
        ("Device:RFShield", ["", ""], "X1", "2"),
        ("Other:R", ["", ""], "X1", "2"),
    ] {
        let mut circuit = CircuitBuilder::new();
        let x = circuit.instantiate_part(part(symbol, names));
        circuit.label(x["1"], NetLabel::local("1"));
        circuit.label(x["2"], NetLabel::local("2"));
        let schematic = schematic(&circuit);
        let x = cell(&schematic, "X1");
        assert_eq!(x.cell_type, cell_type, "{symbol}");
        if x.is_box() {
            assert_eq!(x.ports[0].name, top, "{symbol}");
        } else {
            let flag = (schematic.ports.iter()).find(|port| port.bit == x.ports[0].bit);
            assert_eq!(flag.unwrap().name, format!("/{top}"), "{symbol}");
        }
    }
    // A crystal with its case on two more pins is a box.
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(kicad_part(
        "Device:Crystal_GND24",
        &["1", "2", "3", "4"].map(|pin| (pin, pin, PinType::Passive)),
    ));
    assert!(cell(&schematic(&circuit), "X1").is_box());
    // A resistor left out of the simulation is still one.
    let mut circuit = CircuitBuilder::new();
    let excluded = Resistor("10k").with_spice(crate::spice::SpicePartInfo::Excluded);
    circuit.instantiate_part(excluded);
    assert_eq!(cell(&schematic(&circuit), "R1").cell_type, "r_v");
}

/// A small MCU with what a drawing marks: pins on both sides of the box, a part that is not populated,
/// pins left open, and a bus between two boxes. `cargo xtask schematic` draws it with the renderers.
#[test]
fn test_golden_marks() {
    use PinType::{Bidirectional, Input, Output, Passive, PowerIn};
    let mut circuit = CircuitBuilder::new();
    let mcu = circuit.instantiate_part(kicad_part(
        "MCU:X",
        &[
            ("1", "GND", PowerIn),
            ("2", "VDD", PowerIn),
            ("3", "SDA", Bidirectional),
            ("4", "~{RESET}", Input),
            ("5", "PA0", Bidirectional),
            ("6", "PA1", Bidirectional),
            ("7", "TX", Output),
            ("8", "V_{CCA}", PowerIn),
        ],
    ));
    let sensor = circuit.instantiate_part(kicad_part(
        "Sensor:X",
        &[
            ("1", "SDA", Bidirectional),
            ("2", "V+", PowerIn),
            ("3", "GND", PowerIn),
            ("4", "~{INT}", Output),
        ],
    ));
    let crystal = circuit.instantiate_part(kicad_part(
        "Device:Crystal",
        &[("1", "1", Passive), ("2", "2", Passive)],
    ));
    let pull_up = circuit.instantiate_part(
        Resistor("10k")
            .with_spice(crate::spice::SpicePartInfo::Excluded)
            .dnp(),
    );
    let amp = circuit.instantiate_part(OpAmp);
    for pin in [mcu["2"], mcu["8"], sensor["2"], pull_up["1"], amp["vdd"]] {
        circuit.label(pin, NetLabel::global("+3V3"));
    }
    for pin in [mcu["1"], sensor["3"], amp["vss"]] {
        circuit.label(pin, NetLabel::global("GND"));
    }
    circuit.connect(mcu["3"], sensor["1"]);
    circuit.connect(mcu["3"], pull_up["2"]);
    circuit.connect(mcu["5"], crystal["1"]);
    circuit.connect(mcu["6"], crystal["2"]);
    circuit.connect(mcu["7"], amp["in_p"]);
    circuit.label(mcu["4"], NetLabel::global("~{RESET}"));
    for pin in [sensor["4"], amp["in_n"], amp["out"]] {
        circuit.no_connect(pin);
    }
    test_parts::check_golden("marks_schematic.json", &schematic(&circuit).to_string());
}

/// A connector with two outputs on the right and two pins of one net on the left, each net with a flag: the
/// smallest box found that both renderers fail to lay out with the skins as they are.
#[test]
fn test_golden_two_sided_box() {
    use PinType::{Bidirectional, Passive};
    let mut circuit = CircuitBuilder::new();
    let usb = circuit.instantiate_part(kicad_part(
        "Connector:X",
        &[
            ("B4", "VBUS", Passive),
            ("B6", "D+", Bidirectional),
            ("B7", "D-", Bidirectional),
            ("B9", "VBUS", Passive),
        ],
    ));
    circuit.connect(usb["B4"], usb["B9"]);
    for (pin, net) in [("B4", "BUS"), ("B6", "DP"), ("B7", "DN")] {
        circuit.label(usb[pin], NetLabel::global(net));
    }
    let schematic = schematic(&circuit);
    test_parts::check_golden("two_sided_box_schematic.json", &schematic.to_string());
}

/// The drawing of `circuit` with the symbols of MOSFETs.
fn with_mosfets(circuit: &CircuitBuilder) -> Schematic {
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let skin = r#"<s:alias val="q_nmos"/><s:alias val="q_pmos"/>"#;
    let options = SchematicOptions::new().mosfet_symbols(skin).unwrap();
    netlist.to_schematic_with(&options).unwrap()
}

/// A skin without the symbols, which would draw the MOSFETs without their references, is an error.
#[test]
fn test_skin_without_mosfets() {
    let missing = |skin: &str| {
        let error = SchematicOptions::new().mosfet_symbols(skin).unwrap_err();
        assert!(error.to_string().contains("cargo cuprite skin"), "{error}");
        error.missing
    };
    let npn = r#"<s:alias val="q_npn"/>"#;
    assert_eq!(missing(npn), ["q_nmos", "q_pmos"]);
    assert_eq!(missing(r#"<s:alias val="q_nmos"/>"#), ["q_pmos"]);
}

/// The pins of a power MOSFET with three pads for the source.
const POWER_MOSFET: [(&str, &str, PinType); 5] = [
    ("1", "S", PinType::Passive),
    ("2", "S", PinType::Passive),
    ("3", "S", PinType::Passive),
    ("4", "G", PinType::Input),
    ("5", "D", PinType::Passive),
];

/// A half bridge of a P-channel and an N-channel MOSFET. `cargo xtask schematic` draws it with the renderers.
#[test]
fn test_golden_mosfets() {
    let mut circuit = CircuitBuilder::new();
    let high = circuit.instantiate_part(kicad_part("Device:Q_PMOS_SSSGD", &POWER_MOSFET));
    let low = circuit.instantiate_part(kicad_part("Device:Q_NMOS_SSSGD", &POWER_MOSFET));
    let pull_up = circuit.instantiate_part(Resistor("10k"));
    let pull_down = circuit.instantiate_part(Resistor("10k"));
    for pin in [high["1"], high["2"], high["3"], pull_up["1"]] {
        circuit.label(pin, NetLabel::global("+12V"));
    }
    for pin in [low["1"], low["2"], low["3"], pull_down["2"]] {
        circuit.label(pin, NetLabel::global("GND"));
    }
    circuit.connect(high["4"], pull_up["2"]);
    circuit.connect(low["4"], pull_down["1"]);
    circuit.connect(high["5"], low["5"]);
    circuit.label(high["4"], NetLabel::global("HIGH"));
    circuit.label(low["4"], NetLabel::global("LOW"));
    circuit.label(low["5"], NetLabel::global("OUT"));
    let drawing = with_mosfets(&circuit);
    test_parts::check_golden("mosfets_schematic.json", &drawing.to_string());
    // One symbol for the three pads of each source.
    assert_eq!(supplies(&drawing).len(), 4);
    let without = schematic(&circuit);
    assert_eq!(cell(&without, "X1").cell_type, "X1");
    assert_eq!(cell(&without, "X1").ports.len(), 5);
    assert_eq!(supplies(&without).len(), 8);
}

/// A pad of a MOSFET that is on another net than the other pads of its terminal, or open, is not hidden: the
/// MOSFET is a box. One left open on purpose is not drawn.
#[test]
fn test_split_pads_of_mosfet() {
    let drawn = |connect: &dyn Fn(&mut CircuitBuilder, [Node; 3])| {
        let mut circuit = CircuitBuilder::new();
        let q = circuit.instantiate_part(kicad_part("Device:Q_NMOS_SSSGD", &POWER_MOSFET));
        connect(&mut circuit, [q["1"], q["2"], q["3"]]);
        let drawing = with_mosfets(&circuit);
        assert_eq!(drawing.cells.len(), 1);
        drawing.cells[0].cell_type.clone()
    };
    let joined = drawn(&|c, [a, b, d]| {
        c.connect(a, b);
        c.connect(b, d);
    });
    assert_eq!(joined, "q_nmos");
    assert_eq!(drawn(&|c, [a, b, _]| c.connect(a, b)), "X1");
    let marked = drawn(&|c, [a, b, d]| {
        c.connect(a, b);
        c.no_connect(d);
    });
    assert_eq!(marked, "q_nmos");
}

/// The symbol names and pins that are not of an enhancement-mode MOSFET.
#[test]
fn test_no_mosfets() {
    use PinType::Passive;
    let gsd = [
        ("1", "G", Passive),
        ("2", "S", Passive),
        ("3", "D", Passive),
    ];
    let bulk = [&gsd[..], &[("4", "B", Passive)]].concat();
    for (symbol, pins) in [
        ("Device:Q_NMOS_Depletion_GSD", &gsd[..]),
        ("Device:Q_NJFET_GSD", &gsd),
        ("Transistor_FET:2N7002", &gsd),
        ("Device:Q_NMOS_GSDB", &bulk),
    ] {
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(kicad_part(symbol, pins));
        assert_eq!(with_mosfets(&circuit).cells[0].cell_type, "X1", "{symbol}");
    }
}

/// A part simulated as one MOSFET is drawn as it if the part tells its polarity and the bulk is on the source.
#[test]
fn test_simulated_mosfets() {
    use crate::spice::{ModelDevice, ModelSource, SpiceElement, SpicePartInfo};
    let drawn = |element: SpiceElement| {
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(CustomPart {
            pin_ids: vec!["g", "s", "d"],
            kicad: None,
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        });
        let netlist = circuit.build(&()).to_netlist().unwrap();
        symbol::symbols_of(&netlist.components[0])
    };
    let inline = |nodes: &[&str], text: &str| {
        let element = SpiceElement::new('M', nodes.iter().copied(), "MX");
        element.with_model(ModelSource::inline("MX", text))
    };
    let nmos = [SchematicSymbol::nmos("d", "g", "s")];
    let pmos = [SchematicSymbol::pmos("d", "g", "s")];
    assert_eq!(
        drawn(inline(&["d", "g", "s", "s"], ".model MX NMOS\n")),
        nmos
    );
    assert_eq!(
        drawn(inline(&["d", "g", "s"], ".model MX VDMOS(pchan)\n")),
        pmos
    );
    assert_eq!(drawn(inline(&["d", "g", "s", "d"], ".model MX NMOS\n")), []);
    for ports in [["G", "S", "D"], ["2", "3", "1"]] {
        let ports = ["g", "s", "d"].into_iter().zip(ports);
        let element = SpiceElement::from_library("/m.lib", "MX", ports);
        assert_eq!(drawn(element.with_model_device(ModelDevice::Nmos)), nmos);
    }
}

/// A part simulated as one bipolar transistor is drawn as it if the part tells whether it is an NPN or a
/// PNP: by the device of a library, or a `.model` written into the deck.
#[test]
fn test_simulated_transistors() {
    use crate::spice::{ModelDevice, ModelSource, SpiceElement, SpicePartInfo};
    let drawn = |element: SpiceElement| {
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(CustomPart {
            pin_ids: vec!["b", "e", "c"],
            kicad: None,
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        });
        cell(&schematic(&circuit), "X1").cell_type.clone()
    };
    let inline = |name: &str, text: &str| {
        SpiceElement::new('Q', ["c", "b", "e"], "QX 2").with_model(ModelSource::inline(name, text))
    };
    let library = |device| {
        let ports = [("b", "B"), ("e", "E"), ("c", "C")];
        SpiceElement::from_library("/m.lib", "QX", ports).with_model_device(device)
    };
    assert_eq!(drawn(inline("qx", ".model qx npn(bf=100)\n")), "q_npn");
    assert_eq!(drawn(inline("QX", ".model QX PNP\n+ (BF=100)")), "q_pnp");
    assert_eq!(drawn(library(ModelDevice::Npn)), "q_npn");
    assert_eq!(drawn(library(ModelDevice::Pnp)), "q_pnp");
    // Not known, or not the model of the element.
    let unknown = SpiceElement::new('Q', ["c", "b", "e"], "QX");
    assert_eq!(drawn(unknown), "X1");
    assert_eq!(drawn(inline("QY", ".model QY NPN")), "X1");
}

/// The terminals of a transistor of a library are told by the ports, in any order.
#[test]
fn test_transistor_terminals() {
    use crate::spice::{ModelDevice, SpiceElement, SpicePartInfo};
    for ports in [["B", "E", "C"], ["2", "3", "1"]] {
        let ports = ["b", "e", "c"].into_iter().zip(ports);
        let element =
            SpiceElement::from_library("/m.lib", "QX", ports).with_model_device(ModelDevice::Npn);
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(CustomPart {
            pin_ids: vec!["b", "e", "c"],
            kicad: None,
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        });
        let netlist = circuit.build(&()).to_netlist().unwrap();
        assert_eq!(
            symbol::symbols_of(&netlist.components[0]),
            [SchematicSymbol::npn("c", "b", "e")]
        );
    }
}

/// `DNP` is after the reference, on symbols and boxes.
#[test]
fn test_dnp() {
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(Resistor("10k").dnp());
    circuit.instantiate_part(OpAmp.with_schematic_symbols([]).dnp());
    circuit.instantiate_part(DualOpAmpSoic8::new("LM358").dnp());
    assert_eq!(
        cells(&schematic(&circuit)),
        [
            ("R1 DNP", "r_v"),
            ("U1 DNP", "U1 DNP"),
            ("U2A DNP", "op"),
            ("U2B DNP", "op"),
        ]
    );
}

/// A pin left open on purpose is marked: in its name on a box, with a flag on a symbol.
#[test]
fn test_no_connect() {
    let mut circuit = CircuitBuilder::new();
    let boxed = circuit.instantiate_part(OpAmp.with_schematic_symbols([]));
    let symbol = circuit.instantiate_part(OpAmp);
    circuit.no_connect(boxed["out"]);
    circuit.no_connect(symbol["out"]);
    circuit.no_connect(symbol["in_n"]);
    // Not alone on its net: not left open, which ERC reports.
    circuit.connect(boxed["in_p"], symbol["in_p"]);
    circuit.no_connect(boxed["in_p"]);
    // A label of the same name keeps it.
    circuit.label(boxed["in_n"], NetLabel::global("NC"));
    let schematic = schematic(&circuit);
    let names: Vec<_> = (ports(cell(&schematic, "U1")).into_iter())
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        ["out:OUT (NC)", "vdd:V+", "in_p:+", "in_n:-", "vss:V-"]
    );
    let flag_of = |unit: &str, port: &str| {
        let ports = &cell(&schematic, unit).ports;
        let bit = ports.iter().find(|p| p.name == port).unwrap().bit;
        let flag = schematic.ports.iter().find(|flag| flag.bit == bit);
        flag.map(|flag| flag.name.as_str())
    };
    assert_eq!(flag_of("U1", "out:OUT (NC)"), None);
    assert_eq!(flag_of("U1", "in_n:-"), Some("NC"));
    let mut marks = [flag_of("U2", "OUT"), flag_of("U2", "-")];
    marks.sort();
    assert_eq!(marks, [Some("NC_2"), Some("NC_3")]);
    assert_eq!(flag_of("U2", "+"), None);
    assert_eq!(schematic.ports.len(), 3);
}

/// The names of nets are written without the markup of KiCad.
#[test]
fn test_net_name_markup() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::global("V_{CC}"));
    circuit.power_flag(r["1"]);
    circuit.label(r["2"], NetLabel::local("~{CS}"));
    let schematic = schematic(&circuit);
    assert_eq!(supplies(&schematic), [("vcc", "VCC")]);
    assert_eq!(flags(&schematic), [("/~CS", Direction::Output)]);
}

/// An op-amp is inferred from the KiCad pins, with its supplies.
#[test]
fn test_op_amp() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(OpAmp);
    circuit.connect(u["out"], u["in_n"]);
    let schematic = schematic(&circuit);
    let u = cell(&schematic, "U1");
    assert_eq!(u.cell_type, "op");
    assert_eq!(
        ports(u),
        [
            ("+", Direction::Input),
            ("-", Direction::Input),
            ("OUT", Direction::Output),
            ("VCC", Direction::Input),
            ("VEE", Direction::Output),
        ]
    );
    assert_eq!(u.ports[1].bit, u.ports[2].bit);
}

/// The pins of a single op-amp with those for the offset (`trim`) and one without a connection (`nc`).
const TRIMMED_OP_AMP: [(&str, &str, PinType); 8] = [
    ("trim1", "VOS", PinType::Input),
    ("in_n", "-", PinType::Input),
    ("in_p", "+", PinType::Input),
    ("vee", "V-", PinType::PowerIn),
    ("nc", "NC", PinType::NoConnect),
    ("out", "", PinType::Output),
    ("vcc", "V+", PinType::PowerIn),
    ("trim2", "VOS", PinType::Input),
];

/// The names of the ports of the cell `name`.
fn port_names(schematic: &Schematic, name: &str) -> Vec<String> {
    (ports(cell(schematic, name)).into_iter())
        .map(|(name, _)| name.to_string())
        .collect()
}

/// An op-amp may have further pins. Those left open on purpose are not drawn; a box has the others.
#[test]
fn test_op_amp_with_further_pins() {
    let draw = |symbols: Option<SchematicSymbol>,
                connect: &dyn Fn(&mut CircuitBuilder, &[Node])| {
        let part = kicad_part("Amplifier_Operational:OP07", &TRIMMED_OP_AMP);
        let mut circuit = CircuitBuilder::new();
        let u = match symbols {
            Some(symbol) => circuit.instantiate_part(part.with_schematic_symbols([symbol])),
            None => circuit.instantiate_part(part.with_value("OP07")),
        };
        connect(&mut circuit, &[u["trim1"], u["trim2"], u["nc"]]);
        schematic(&circuit)
    };
    let given = || SchematicSymbol::op_amp_with_supplies("in_p", "in_n", "out", "vcc", "vee");
    for symbols in [None, Some(given())] {
        let open = draw(symbols.clone(), &|circuit, pins| {
            circuit.no_connect(pins[0]);
            circuit.no_connect(pins[1]);
        });
        assert_eq!(cells(&open), [("X1", "op")]);
        assert_eq!(port_names(&open, "X1"), ["+", "-", "OUT", "VCC", "VEE"]);
        assert_eq!(flags(&open), []);

        // Forgotten pins are seen, and those with a mark beside them are not.
        let forgotten = draw(symbols.clone(), &|circuit, pins| {
            circuit.no_connect(pins[0]);
        });
        assert_eq!(cells(&forgotten), [("X1A", "op"), ("X1B", "X1B")]);
        assert_eq!(port_names(&forgotten, "X1B"), ["trim2:VOS"]);

        // So are the connected ones, also one that is not to be, and one whose net has a name.
        let connected = draw(symbols, &|circuit, pins| {
            let r = circuit.instantiate_part(Resistor("10k"));
            circuit.connect(r["1"], pins[2]);
            circuit.no_connect(pins[0]);
            circuit.label(pins[0], NetLabel::local("TRIM"));
            circuit.no_connect(pins[1]);
        });
        assert_eq!(port_names(&connected, "X1B"), ["trim1:VOS (NC)", "nc:NC"]);
    }
}

/// A unit with another output or supply, or a pin for a gain or a reference, is no op-amp.
#[test]
fn test_amplifiers_that_are_no_op_amps() {
    for (name, pin_type, is_op_amp) in [
        ("~{SHDN}", PinType::Input, true),
        ("COMP", PinType::Input, true),
        ("RESET", PinType::Input, true),
        ("V-", PinType::Passive, true),
        ("Ref", PinType::Passive, false),
        ("V_{REF}", PinType::Input, false),
        ("Rg", PinType::Passive, false),
        ("R1", PinType::Passive, false),
        ("GAIN", PinType::Input, false),
        ("GND", PinType::Input, false),
        ("VCC", PinType::PowerIn, false),
        ("~{Q}", PinType::Output, false),
        ("+", PinType::Input, false),
    ] {
        let mut pins = TRIMMED_OP_AMP.to_vec();
        pins[0] = ("trim1", name, pin_type);
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(kicad_part("Amplifier:X", &pins));
        let expected = if is_op_amp { "op" } else { "X1" };
        assert_eq!(cells(&schematic(&circuit))[0].1, expected, "{name}");
    }
}

/// A part is drawn even if all its placed pins are left open and on no drawn symbol.
#[test]
fn test_open_pins_of_a_unit_placed_alone() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.shared_part(DualOpAmpSoic8::new("LM358"));
    for (_, node) in &circuit.place_unit(&u, 3) {
        circuit.no_connect(node);
    }
    assert_eq!(cells(&schematic(&circuit)), [("U1C", "U1C")]);
}

/// Another simulation of a basic part does not change its drawing.
#[test]
fn test_basic_parts_with_another_simulation() {
    macro_rules! check {
        ($part:expr, $cell:literal, $cell_type:literal, [$a:literal, $b:literal]) => {
            let lines = [concat!("R1 ", $a, " x 1"), concat!("R2 x ", $b, " 1")];
            let mut circuit = CircuitBuilder::new();
            let x = circuit.instantiate_part($part);
            circuit.label(x[$a], NetLabel::local("A"));
            circuit.label(x[$b], NetLabel::local("B"));
            let expected = schematic(&circuit);
            assert_eq!(cells(&expected), [($cell, $cell_type)]);

            let mut circuit = CircuitBuilder::new();
            let x = circuit.instantiate_part($part.with_behavioral(lines));
            circuit.label(x[$a], NetLabel::local("A"));
            circuit.label(x[$b], NetLabel::local("B"));
            assert_eq!(schematic(&circuit), expected);
        };
    }
    check!(Resistor0603::new("10k"), "R1", "r_v", ["1", "2"]);
    check!(Capacitor0603::new("100n"), "C1", "c_v", ["1", "2"]);
    check!(Inductor0603::new("10u"), "L1", "l_v", ["1", "2"]);
    check!(DiodeSod123::new("1N4148W"), "D1", "d_v", ["a", "k"]);
}

/// Each unit of a dual op-amp is a cell, with the supplies of the power unit.
#[test]
fn test_op_amp_units() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(DualOpAmpSoic8::new("LM358"));
    circuit.connect(u["out_a"], u["in_n_a"]);
    let schematic = schematic(&circuit);
    let names: Vec<_> = schematic
        .cells
        .iter()
        .map(|cell| cell.name.as_str())
        .collect();
    assert_eq!(names, ["U1A", "U1B"]);
    let (a, b) = (cell(&schematic, "U1A"), cell(&schematic, "U1B"));
    assert_eq!((a.cell_type.as_str(), b.cell_type.as_str()), ("op", "op"));
    assert_eq!(a.ports[1].bit, a.ports[2].bit);
    assert_ne!(a.ports[0].bit, b.ports[0].bit);
    // Both draw the shared supply pins.
    assert_eq!(a.ports[3..], b.ports[3..]);
}

/// A supply pin drawn on several cells gets a supply symbol on each.
#[test]
fn test_shared_supply_pins() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(DualOpAmpSoic8::new("LM358"));
    circuit.label(u["vcc"], NetLabel::global("+5V"));
    circuit.label(u["vee"], NetLabel::global("GND"));
    let schematic = schematic(&circuit);
    assert_eq!(
        supplies(&schematic),
        [
            ("vcc", "+5V"),
            ("gnd", "GND"),
            ("vcc", "+5V"),
            ("gnd", "GND")
        ]
    );
    let (a, b) = (cell(&schematic, "U1A"), cell(&schematic, "U1B"));
    let bits: BTreeSet<u32> = a.ports[3..]
        .iter()
        .chain(&b.ports[3..])
        .map(|port| port.bit)
        .collect();
    assert_eq!(bits.len(), 4);
    for supply in schematic
        .cells
        .iter()
        .filter(|cell| cell.name.starts_with("#PWR"))
    {
        assert!(bits.contains(&supply.ports[0].bit));
    }
}

/// LEDs, Schottky diodes and transistors are inferred from the KiCad symbol and pin names.
#[test]
fn test_kicad_symbols() {
    let two_pin = |symbol: &str| {
        let mut info = test_parts::two_pin_kicad_info("Diode_SMD:D_SOD-123", symbol);
        for (pin, name) in [("1", "K"), ("2", "A")] {
            info.pins.get_mut(pin).unwrap().name = Some(name.to_string());
        }
        CustomPart {
            kicad: Some(info),
            ..CustomPart::valid()
        }
    };
    let three_pin = |symbol: &str| {
        let mut info = test_parts::two_pin_kicad_info("Package_TO_SOT_SMD:SOT-23", symbol);
        info.pins = [("1", "B"), ("2", "E"), ("3", "C")]
            .into_iter()
            .map(|(pin, name)| {
                let pin_info = KicadPinInfo::new(pin, Some(name), PinType::Passive);
                (pin.to_string(), pin_info)
            })
            .collect();
        CustomPart {
            pin_ids: vec!["1", "2", "3"],
            kicad: Some(info),
            spice: None,
            ..CustomPart::valid()
        }
    };
    for (part, cell_type, ports) in [
        (
            two_pin("Device:LED"),
            "d_led_v",
            vec![("+", "2"), ("-", "1")],
        ),
        (
            two_pin("Device:D_Schottky"),
            "d_sk_v",
            vec![("+", "2"), ("-", "1")],
        ),
        (
            three_pin("Device:Q_NPN_BEC"),
            "q_npn",
            vec![("C", "3"), ("B", "1"), ("E", "2")],
        ),
        (
            three_pin("Device:Q_PNP_BEC"),
            "q_pnp",
            // The skins have the emitter at the port `C`.
            vec![("C", "2"), ("B", "1"), ("E", "3")],
        ),
    ] {
        // Each pin is told by the flag of its net.
        let pin_ids = part.pin_ids.clone();
        let mut circuit = CircuitBuilder::new();
        let x = circuit.instantiate_part(part);
        for pin in pin_ids {
            circuit.label(x[pin], NetLabel::local(format!("N{pin}")));
        }
        let schematic = schematic(&circuit);
        let flag = |bit: u32| {
            let port = schematic.ports.iter().find(|port| port.bit == bit).unwrap();
            port.name.trim_start_matches("/N").to_string()
        };
        let x = cell(&schematic, "X1");
        assert_eq!(x.cell_type, cell_type);
        let actual: Vec<_> = x
            .ports
            .iter()
            .map(|port| (port.name.as_str(), flag(port.bit)))
            .collect();
        let expected: Vec<_> = ports
            .iter()
            .map(|(port, pin)| (*port, pin.to_string()))
            .collect();
        assert_eq!(actual, expected, "{cell_type}");
    }
    // A diode or transistor without a telling symbol name is not inferred from the KiCad information.
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(three_pin("Transistor_BJT:BC547"));
    assert_eq!(cell(&schematic(&circuit), "X1").cell_type, "X1");
}

/// The symbols of a part replace the inferred ones; the pins on none of them form a box.
#[test]
fn test_override() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(
        OpAmp.with_schematic_symbols([SchematicSymbol::op_amp("in_p", "in_n", "out")]),
    );
    circuit.connect(u["out"], u["in_n"]);
    let schematic = schematic(&circuit);
    let names: Vec<_> = schematic
        .cells
        .iter()
        .map(|cell| cell.name.as_str())
        .collect();
    assert_eq!(names, ["U1A", "U1B"]);
    let a = cell(&schematic, "U1A");
    assert_eq!(a.cell_type, "op");
    assert_eq!(a.ports.len(), 3);
    let b = cell(&schematic, "U1B");
    assert_eq!(b.cell_type, "U1B");
    assert_eq!(
        ports(b),
        [("vdd:V+", Direction::Input), ("vss:V-", Direction::Input)]
    );
}

/// Supply nets get a symbol at each pin; other global nets are flags.
#[test]
fn test_supplies() {
    let mut circuit = CircuitBuilder::new();
    let r1 = circuit.instantiate_part(Resistor("1k"));
    let r2 = circuit.instantiate_part(Resistor("1k"));
    let r3 = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r1["1"], NetLabel::global("+5V"));
    circuit.label(r2["1"], NetLabel::global("+5V"));
    circuit.label(r1["2"], NetLabel::global("GND"));
    circuit.label(r2["2"], NetLabel::global("-12V"));
    // A global net without a power-like name is a supply only with a power pin or flag.
    circuit.label(r3["1"], NetLabel::global("SIG"));
    circuit.label(r3["2"], NetLabel::global("RAIL"));
    circuit.power_flag(r3["2"]);
    let schematic = schematic(&circuit);
    assert_eq!(
        supplies(&schematic),
        [
            ("vcc", "+5V"),
            ("vcc", "+5V"),
            ("vee", "-12V"),
            ("gnd", "GND"),
            ("vcc", "RAIL"),
        ]
    );
    assert_eq!(
        schematic
            .ports
            .iter()
            .map(|port| port.name.as_str())
            .collect::<Vec<_>>(),
        ["SIG"]
    );
    // Each supply pin has its own bit.
    let r1 = cell(&schematic, "R1");
    let r2 = cell(&schematic, "R2");
    assert_ne!(r1.ports[0].bit, r2.ports[0].bit);
}

#[test]
fn test_supply_names() {
    for (name, supply) in [
        ("GND", Some(Supply::Ground)),
        ("AGND", Some(Supply::Ground)),
        ("0", Some(Supply::Ground)),
        ("VSS", Some(Supply::Ground)),
        ("+3V3", Some(Supply::Positive)),
        ("VCC", Some(Supply::Positive)),
        ("vdd_io", Some(Supply::Positive)),
        ("VBAT", Some(Supply::Positive)),
        ("-5V", Some(Supply::Negative)),
        ("VEE", Some(Supply::Negative)),
        ("SCL", None),
        ("OUT", None),
    ] {
        let actual = is_supply_name(name).then(|| Supply::of_name(name));
        assert_eq!(actual, supply, "{name}");
    }
}

/// The symbol has the name of the net, which is not that of the first label attached.
#[test]
fn test_supply_with_several_names() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::global("VDD"));
    circuit.label(r["1"], NetLabel::global("+5V"));
    circuit.label(r["2"], NetLabel::global("GND"));
    circuit.label(r["2"], NetLabel::global("AGND"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let names: Vec<_> = netlist.nets.iter().map(|net| net.name.as_str()).collect();
    assert_eq!(names, ["+5V", "AGND"]);
    assert_eq!(
        supplies(&netlist.to_schematic()),
        [("vcc", "+5V"), ("gnd", "AGND")]
    );
}

#[test]
fn test_json_escape() {
    assert_eq!(
        Json("a\"b\\c\nd\u{1}é").to_string(),
        "\"a\\\"b\\\\c\\nd\\u0001é\""
    );
}

#[test]
fn test_empty() {
    let schematic = schematic(&CircuitBuilder::new());
    assert_eq!(
        schematic.to_string(),
        "{\n  \"modules\": {\n    \"schematic\": {\n      \"attributes\": {\"top\": 1},\n      \
         \"ports\": {},\n      \"cells\": {}\n    }\n  }\n}\n"
    );
}

#[derive(Interface)]
struct FollowerPorts<T = Node> {
    input: T,
    output: T,
    vcc: T,
    gnd: T,
}

/// A voltage follower: an op-amp with its output labeled `MID` inside, through a resistor to
/// `output`.
#[derive(Debug, Clone)]
struct Follower;

impl SubcircuitGenerator for Follower {
    type Options = ();
    type Interface = FollowerPorts;
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder,
        ports: FollowerPorts,
    ) {
        let u = circuit.instantiate_part(OpAmp);
        let r = circuit.instantiate_part(Resistor("100"));
        circuit.connect(ports.input, u["in_p"]);
        circuit.connect(u["out"], u["in_n"]);
        circuit.connect(u["out"], r["1"]);
        circuit.label(u["out"], NetLabel::local("MID"));
        circuit.connect(r["2"], ports.output);
        circuit.connect(ports.vcc, u["vdd"]);
        circuit.connect(ports.gnd, u["vss"]);
    }
}

/// Two followers `a` and `b` in a chain, the input of `a` from a resistor, the supplies global.
fn two_followers() -> Netlist {
    let mut circuit = CircuitBuilder::new();
    let a = circuit.instantiate_subcircuit(Named("a", Follower));
    let b = circuit.instantiate_subcircuit(Named("b", Follower));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(r["2"], a.input);
    circuit.connect(a.output, b.input);
    for ports in [&a, &b] {
        circuit.label(ports.vcc, NetLabel::global("+5V"));
        circuit.label(ports.gnd, NetLabel::global("GND"));
    }
    circuit.label(r["1"], NetLabel::global("+5V"));
    circuit.build(&()).to_netlist().unwrap()
}

/// Flags as (name, direction).
fn flags(schematic: &Schematic) -> Vec<(&str, Direction)> {
    schematic
        .ports
        .iter()
        .map(|port| (port.name.as_str(), port.direction))
        .collect()
}

/// A subcircuit is drawn alone, its interface as flags named after the interface values.
#[test]
fn test_subcircuit() {
    let netlist = two_followers();
    let draw = |path: &str| netlist.to_schematic_with(&SchematicOptions::new().subcircuit(path));
    let schematic = draw("/a/").unwrap();
    test_parts::check_golden("follower_schematic.json", &schematic.to_string());
    let mut names: Vec<_> = schematic
        .cells
        .iter()
        .filter(|cell| !cell.name.starts_with("#PWR"))
        .map(|cell| cell.name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["R2", "U1"]);
    // The output is driven through a resistor (a passive pin), so it is an input of the
    // drawing; the label inside is named relative to the subcircuit.
    let mut actual = flags(&schematic);
    actual.sort_by_key(|&(name, _)| name);
    assert_eq!(
        actual,
        [
            ("MID", Direction::Output),
            ("input", Direction::Input),
            ("output", Direction::Input),
        ]
    );
    // The supplies are symbols, not flags.
    assert_eq!(supplies(&schematic), [("vcc", "+5V"), ("gnd", "GND")]);
    // The path may be written without the slashes.
    for path in ["a", "/a", "a/"] {
        assert_eq!(draw(path).unwrap(), schematic, "{path}");
    }
    // The whole circuit is drawn flat, the labels named by their net names.
    let whole = draw("/").unwrap();
    assert_eq!(whole, netlist.to_schematic());
    assert_eq!(
        flags(&whole),
        [("/a/MID", Direction::Output), ("/b/MID", Direction::Output)]
    );
    // An unknown path is an error, which lists the known ones.
    let error = draw("c").unwrap_err();
    assert_eq!(
        error.to_string(),
        "the circuit has no subcircuit `/c/` (subcircuits: /a/, /b/)"
    );
    let flat = test_parts::rc_filter().build(&()).to_netlist().unwrap();
    let error = flat
        .to_schematic_with(&SchematicOptions::new().subcircuit("/a/"))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the circuit has no subcircuit `/a/` (it has no subcircuits)"
    );
}

/// The names and types of the cells, without the supplies.
fn cells(schematic: &Schematic) -> Vec<(&str, &str)> {
    schematic
        .cells
        .iter()
        .filter(|cell| !cell.name.starts_with("#PWR"))
        .map(|cell| (cell.name.as_str(), cell.cell_type.as_str()))
        .collect()
}

/// Units that are not placed are not drawn, and the others keep their letters.
#[test]
fn test_unplaced_units() {
    // The drawing of a dual op-amp (unit 3 has the supplies) with `units` placed, labels on the
    // supplies if unit 3 is.
    let draw = |units: &[u32]| {
        let mut circuit = CircuitBuilder::new();
        let u = circuit.shared_part(DualOpAmpSoic8::new("LM358"));
        for &unit in units {
            let nodes = circuit.place_unit(&u, unit);
            if unit == 3 {
                for (key, node) in &nodes {
                    circuit.label(node, NetLabel::global(format!("V{key}")));
                }
            } else {
                circuit.label(nodes["out"], NetLabel::local(format!("OUT{unit}")));
                circuit.connect(nodes["out"], nodes["in_n"]);
            }
        }
        schematic(&circuit)
    };
    let all = draw(&[1, 2, 3]);
    assert_eq!(cells(&all), [("U1A", "op"), ("U1B", "op")]);
    assert_eq!(cell(&all, "U1A").ports.len(), 5);
    assert_eq!(supplies(&all).len(), 4);

    let a = draw(&[1, 3]);
    assert_eq!(cells(&a), [("U1A", "op")]);
    assert_eq!(flags(&a), [("/OUT1", Direction::Output)]);
    assert_eq!(supplies(&a).len(), 2);
    assert_eq!(cells(&draw(&[2, 3])), [("U1B", "op")]);

    // Without the supply unit, the op-amp is drawn without its supplies.
    let b = draw(&[2]);
    assert_eq!(cells(&b), [("U1B", "op")]);
    assert_eq!(
        ports(cell(&b, "U1B")),
        [
            ("+", Direction::Input),
            ("-", Direction::Input),
            ("OUT", Direction::Output),
        ]
    );
    assert_eq!(supplies(&b), []);

    // The supply unit alone is a box, with the letter after the op-amps.
    let power = draw(&[3]);
    assert_eq!(cells(&power), [("U1C", "U1C")]);
    assert_eq!(cell(&power, "U1C").ports.len(), 2);
    assert_eq!(cells(&draw(&[])), []);
}

/// A part drawn as one box has only its placed pins.
#[test]
fn test_unplaced_units_of_a_box() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.shared_part(test_parts::dual_comparator());
    circuit.place_unit(&u, 2);
    let schematic = schematic(&circuit);
    assert_eq!(cells(&schematic), [("U1", "U1")]);
    let pins: Vec<_> = ports(cell(&schematic, "U1"))
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(pins, ["4", "5", "6", "7", "8"]);
}

/// A subcircuit is known by the parts inside it, at any depth, or by its interface.
#[test]
fn test_subcircuit_paths() {
    /// No parts of its own: a wire, and a resistor one level down.
    #[derive(Debug, Clone)]
    struct Wire {
        nested: bool,
    }

    impl SubcircuitGenerator for Wire {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, ports: [Node; 2]) {
            circuit.connect(ports[0], ports[1]);
            if self.nested {
                let inner = circuit.instantiate_subcircuit(Named("inner", Follower));
                circuit.connect(inner.input, ports[0]);
            }
        }
    }

    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    let wire = circuit.instantiate_subcircuit(Named("wire", Wire { nested: false }));
    circuit.connect(wire[0], r["1"]);
    circuit.instantiate_subcircuit(Named("outer", Wire { nested: true }));
    // A name with a separator, and one of each kind of order.
    for name in ["a/b", "n10", "n9"] {
        circuit.instantiate_subcircuit(Named(name, Wire { nested: true }));
    }
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let draw = |path: &str| netlist.to_schematic_with(&SchematicOptions::new().subcircuit(path));
    assert_eq!(cells(&draw("wire").unwrap()), []);
    assert_eq!(cells(&draw("outer").unwrap()).len(), 2);
    let paths = netlist.subcircuit_paths();
    assert_eq!(
        paths,
        [
            "/a{slash}b/",
            "/a{slash}b/inner/",
            "/n9/",
            "/n9/inner/",
            "/n10/",
            "/n10/inner/",
            "/outer/",
            "/outer/inner/",
            "/wire/"
        ]
    );
    for path in &paths {
        assert!(draw(path).is_ok(), "{path}");
    }
    assert_eq!(draw("inner").unwrap_err().known, paths);
}

/// A net driven from inside is an output of the drawing; flags get unique names, those of the
/// interface first.
#[test]
fn test_subcircuit_output_flag() {
    #[derive(Debug, Clone)]
    struct Buffer;

    impl SubcircuitGenerator for Buffer {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, ports: [Node; 2]) {
            let u = circuit.instantiate_part(OpAmp);
            circuit.connect(ports[0], u["in_p"]);
            circuit.connect(u["out"], u["in_n"]);
            circuit.connect(u["out"], ports[1]);
            // A global label that is not a supply, with the name of an interface value.
            let r = circuit.instantiate_part(Resistor("1k"));
            circuit.connect(u["out"], r["1"]);
            circuit.label(r["2"], NetLabel::global("1"));
        }
    }

    let mut circuit = CircuitBuilder::new();
    let [input, output] = circuit.instantiate_subcircuit(Named("buf", Buffer));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(input, r["1"]);
    circuit.connect(output, r["2"]);
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let schematic = netlist
        .to_schematic_with(&SchematicOptions::new().subcircuit("buf"))
        .unwrap();
    let mut actual = flags(&schematic);
    actual.sort_by_key(|&(name, _)| name);
    assert_eq!(
        actual,
        [
            ("0", Direction::Input),
            ("1", Direction::Output),
            ("1_2", Direction::Output),
        ]
    );
    // The interface value `1` (driven by the op-amp) keeps its name.
    let u = cell(&schematic, "U1");
    let out = u.ports.iter().find(|port| port.name == "OUT").unwrap();
    let flag = schematic
        .ports
        .iter()
        .find(|port| port.name == "1")
        .unwrap();
    assert_eq!(flag.bit, out.bit);
}

/// Nets record the interface values of the instances they connect to, nested ones included.
#[test]
fn test_interface_ports() {
    #[derive(Debug, Clone)]
    struct Outer;

    impl SubcircuitGenerator for Outer {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, ports: [Node; 1]) {
            let inner = circuit.instantiate_subcircuit(Named("inner", Follower));
            circuit.connect(ports[0], inner.input);
        }
    }

    let mut circuit = CircuitBuilder::new();
    let [input] = circuit.instantiate_subcircuit(Named("outer", Outer));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(input, r["1"]);
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let net = netlist
        .nets
        .iter()
        .find(|net| {
            net.nodes.iter().any(|node| {
                netlist.components[node.component].ref_name == "R1" && node.pin_id == "1"
            })
        })
        .unwrap();
    let ports: Vec<_> = net
        .interface_ports
        .iter()
        .map(|port| (port.instance.to_string(), port.name.as_str()))
        .collect();
    assert_eq!(
        ports,
        [
            ("/outer/".to_string(), "0"),
            ("/outer/inner/".to_string(), "input"),
        ]
    );
    let schematic = netlist
        .to_schematic_with(&SchematicOptions::new().subcircuit("/outer/inner/"))
        .unwrap();
    assert!(flags(&schematic).contains(&("input", Direction::Input)));
}

/// The supplies of boards are different nets, so the symbols in the whole circuit tell them apart.
#[test]
fn test_supplies_of_boards() {
    #[derive(Debug, Clone)]
    struct Powered;
    impl SubcircuitGenerator for Powered {
        type Options = ();
        type Interface = [Node; 1];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [gnd]: [Node; 1]) {
            let r = c.instantiate_part(Named("r", Resistor("1k")));
            c.label(r["1"], NetLabel::global("+5V"));
            c.label(gnd, NetLabel::global("GND"));
            c.connect(r["2"], gnd);
        }
    }
    let mut c = CircuitBuilder::new();
    let [a] = c.instantiate_board(Named("a", Powered));
    let [b] = c.instantiate_board(Named("b", Powered));
    let sorted = |c: &CircuitBuilder| {
        let schematic = schematic(c);
        let mut supplies: Vec<(String, String)> = (supplies(&schematic).into_iter())
            .map(|(cell_type, name)| (cell_type.to_string(), name.to_string()))
            .collect();
        supplies.sort();
        supplies
    };
    let expected = |names: [(&str, &str); 4]| names.map(|(t, n)| (t.to_string(), n.to_string()));
    assert_eq!(
        sorted(&c),
        expected([
            ("gnd", "a:GND"),
            ("gnd", "b:GND"),
            ("vcc", "a:+5V"),
            ("vcc", "b:+5V")
        ])
    );
    // Connected, they are one net with one name; a name outside the boards comes first.
    c.connect(b, a);
    assert_eq!(
        sorted(&c),
        expected([
            ("gnd", "a:GND"),
            ("gnd", "a:GND"),
            ("vcc", "a:+5V"),
            ("vcc", "b:+5V")
        ])
    );
    c.label(b, NetLabel::global("GND"));
    assert_eq!(
        sorted(&c),
        expected([
            ("gnd", "GND"),
            ("gnd", "GND"),
            ("vcc", "a:+5V"),
            ("vcc", "b:+5V")
        ])
    );
    // The drawing of a board alone has the names on the board.
    let built = c.build(&());
    let board = built.boards()[0]
        .circuit()
        .to_netlist()
        .unwrap()
        .to_schematic();
    assert_eq!(supplies(&board), [("vcc", "+5V"), ("gnd", "GND")]);
}
