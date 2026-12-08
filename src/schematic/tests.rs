use super::*;
use crate::{
    basic::DualOpAmpSoic8,
    circuit::{CircuitBuilder, Named},
    kicad::KicadPinInfo,
    parts::PartExt,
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
            ("vss:V-", Direction::Input),
            ("in_p:+", Direction::Input),
            ("in_n:-", Direction::Input),
            ("vdd:V+", Direction::Input),
        ]
    );
    assert_eq!(u.ports[0].bit, u.ports[3].bit);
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
            vec![("C", "3"), ("B", "1"), ("E", "2")],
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
            let (name, _) = schematic.ports.iter().find(|(_, b)| *b == bit).unwrap();
            name.trim_start_matches("/N").to_string()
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
    // A diode or transistor without a telling symbol name is not inferred from KiCad.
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
        [("vss:V-", Direction::Input), ("vdd:V+", Direction::Input)]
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
            .map(|(name, _)| name.as_str())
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
