use super::*;
use crate::{
    circuit::{CircuitBuilder, Named},
    test_parts::{self, Capacitor, OpAmp, Resistor},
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

/// Other parts are boxes named by their reference, outputs on the right.
#[test]
fn test_box() {
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(OpAmp);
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
