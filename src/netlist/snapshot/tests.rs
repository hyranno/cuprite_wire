use super::*;
use crate::{
    circuit::{CircuitBuilder, Named},
    naming::NetLabel,
    parts::PartExt,
    test_parts::{Capacitor, Resistor, check_golden, dual_comparator, rc_filter},
};

fn snapshot(circuit: &CircuitBuilder) -> NetlistSnapshot {
    circuit.build(&()).to_netlist().unwrap().snapshot()
}

/// The RC filter with a second resistor `r2` from `OUT` to `GND`, instantiated first so that
/// the references of the filter shift.
fn rc_filter_with_load() -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let load = circuit.instantiate_part(Named("r2", Resistor("100k")));
    circuit.label(load["1"], NetLabel::local("OUT"));
    circuit.label(load["2"], NetLabel::global("GND"));
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let c = circuit.instantiate_part(Named("c", Capacitor("100n")));
    circuit.label(r["1"], NetLabel::local("IN"));
    circuit.connect(r["2"], c["1"]);
    circuit.label(c["1"], NetLabel::local("OUT"));
    circuit.label(c["2"], NetLabel::global("GND"));
    circuit
}

#[test]
fn test_golden() {
    check_golden("rc_filter.snapshot", &snapshot(&rc_filter()).to_string());
}

/// The pins of units that are not placed are left out, and so are the nets with only such pins.
#[test]
fn test_unplaced_units() {
    let pins = |units: &[u32]| {
        let mut circuit = CircuitBuilder::new();
        let u = circuit.shared_part(Named("u", dual_comparator()));
        for &unit in units {
            circuit.place_unit(&u, unit);
        }
        let snapshot = snapshot(&circuit);
        assert_eq!(snapshot.components.len(), 1);
        assert!(snapshot.nets.iter().all(|net| !net.pins.is_empty()));
        let mut pins: Vec<_> = snapshot.nets.iter().flat_map(|net| &net.pins).collect();
        pins.sort();
        pins.iter().map(|p| p.pin.clone()).collect::<Vec<_>>()
    };
    assert_eq!(pins(&[2]), ["4", "5", "6", "7", "8"]);
    assert_eq!(pins(&[1, 2]).len(), 8);
}

#[test]
fn test_round_trip() {
    let mut circuit = rc_filter();
    let odd = circuit.instantiate_part(Named(
        "odd name",
        Resistor("1k")
            .with_field("Note", "say \"hi\"\\")
            .with_field("Empty", "")
            .dnp(),
    ));
    circuit.label(odd["1"], NetLabel::local("#hash net"));
    let snapshot = snapshot(&circuit);
    let text = snapshot.to_string();
    assert!(text.contains("component \"/odd name\" R2\n"), "{text}");
    assert!(
        text.contains("  field:Note \"say \\\"hi\\\"\\\\\"\n"),
        "{text}"
    );
    assert!(
        text.contains("  field:Empty\n  dnp\n") || text.contains("  dnp\n"),
        "{text}"
    );
    assert!(text.contains("net \"/#hash net\"\n"), "{text}");
    assert_eq!(NetlistSnapshot::parse(&text).unwrap(), snapshot);
    // Line ends, blank lines, comments and indentation do not matter.
    let crlf = text
        .replace('\n', "\r\n")
        .replace("\r\n\r\n", "\r\n# comment\r\n\r\n")
        .replace("\r\n  ", "\r\n\t ");
    assert_eq!(NetlistSnapshot::parse(&crlf).unwrap(), snapshot);
}

#[test]
fn test_parse_errors() {
    let error = |text: &str| NetlistSnapshot::parse(text).unwrap_err().to_string();
    let header = format!("{HEADER}\n");
    assert_eq!(
        error("component /r R1\n"),
        format!("line 1: the first line is not `{HEADER}`")
    );
    assert_eq!(
        error(&format!("{header}  value 1k\n")),
        "line 2: unexpected line `value 1k`"
    );
    assert_eq!(
        error(&format!(
            "{header}component /r R1\n  value 1k\n  value 2k\n"
        )),
        "line 4: the property `value` is given twice"
    );
    assert_eq!(
        error(&format!("{header}net \"/OUT\n")),
        "line 2: a quoted text is not closed"
    );
    assert_eq!(
        error(&format!("{header}net a\"b\n")),
        "line 2: `\"` in a bare text"
    );
    assert_eq!(
        error(&format!("{header}net /A\n  /r 1\nnet /B\n  /r 1\n")),
        "the pin `/r 1` is given twice"
    );
    assert_eq!(
        error(&format!("{header}component /r R1\ncomponent /r R2\n")),
        "the component `/r` is given twice"
    );
}

#[test]
fn test_net_classes() {
    let with_classes = |input: &[&str], output: &[&str]| {
        let mut circuit = CircuitBuilder::new();
        let r = circuit.instantiate_part(Named("r", Resistor("10k")));
        circuit.label(r["1"], NetLabel::local("IN"));
        circuit.label(r["2"], NetLabel::local("OUT"));
        for (pin, classes) in [("1", input), ("2", output)] {
            for class in classes {
                circuit.net_class(r[pin], *class);
            }
        }
        snapshot(&circuit)
    };
    let old = with_classes(&["HV"], &[]);
    let new = with_classes(&[], &["USB D", "HV"]);
    let text = new.to_string();
    let block = "net /OUT\n  class HV\n  class \"USB D\"\n  /r 2\n";
    assert!(text.contains(block), "{text}");
    assert_eq!(NetlistSnapshot::parse(&text).unwrap(), new);
    let twice = text.replace("\"USB D\"", "HV");
    let error = NetlistSnapshot::parse(&twice).unwrap_err().to_string();
    assert!(
        error.ends_with("the net class `HV` is given twice"),
        "{error}"
    );

    assert!(new.diff(&new).is_empty());
    assert_eq!(
        old.diff(&new).to_string(),
        "~ net /IN class: HV -> (none)\n~ net /OUT class: (none) -> HV, \"USB D\""
    );
    let added = NetlistSnapshot::default().diff(&old);
    assert_eq!(added.changed_classes.len(), 1);
    assert_eq!(added.changed_classes[0].net, "/IN");
}

#[test]
fn test_same_circuit() {
    let diff = snapshot(&rc_filter()).diff(&snapshot(&rc_filter()));
    assert!(diff.is_empty());
    assert_eq!(diff.to_string(), "no changes");
}

#[test]
fn test_diff() {
    let old = snapshot(&rc_filter());
    let new = snapshot(&rc_filter_with_load());
    let diff = old.diff(&new);
    assert_eq!(diff.added.len(), 1);
    assert_eq!(diff.added[0].path, "/r2");
    // The references shifted: R1 is the load now.
    assert_eq!(diff.changed.len(), 1);
    assert_eq!(
        (
            diff.changed[0].old_ref.as_str(),
            diff.changed[0].new_ref.as_str()
        ),
        ("R1", "R2")
    );
    assert!(diff.renamed_nets.is_empty());
    assert_eq!(
        diff.to_string(),
        "\
+ component /r2 (R1) value 100k, footprint Resistor_SMD:R_0603_1608Metric, symbol Device:R
    1: /OUT
    2: GND
only the reference, or an automatic net name, changed:
~ component /r (R1 -> R2)"
    );
    let back = new.diff(&old);
    assert_eq!(back.removed.len(), 1);
    assert_eq!(back.moved_pins.len(), 2);
    assert!(back.to_string().starts_with("- component /r2 (R1)"));
}

/// The changes of references alone, and of the net names made from them, come after the others. A
/// component with another value too is among the others, and is renumbered as well.
#[test]
fn test_renumbered() {
    let circuit = |parts: &[(&'static str, &'static str)], label: &'static str| {
        let mut circuit = CircuitBuilder::new();
        let mut last = None;
        for (name, value) in parts {
            let r = circuit.instantiate_part(Named(name, Resistor(value)));
            match last {
                Some(last) => circuit.connect(last, r["1"]),
                None => circuit.label(r["1"], NetLabel::local(label)),
            }
            last = Some(r["2"]);
        }
        snapshot(&circuit)
    };
    let old = circuit(&[("a", "1k"), ("b", "2k"), ("c", "3k")], "IN");
    let new = circuit(
        &[("new", "1"), ("a", "1k"), ("b", "2.2k"), ("c", "3k")],
        "IN",
    );
    let diff = old.diff(&new);
    let renumbered: Vec<_> = diff
        .renumbered()
        .map(|c| (c.path.as_str(), c.old_ref.as_str(), c.new_ref.as_str()))
        .collect();
    assert_eq!(
        renumbered,
        [("/a", "R1", "R2"), ("/b", "R2", "R3"), ("/c", "R3", "R4")]
    );
    assert_eq!(
        diff.to_string(),
        "\
+ component /new (R1) value 1, footprint Resistor_SMD:R_0603_1608Metric, symbol Device:R
    1: /IN
    2: Net-(R1-Pad2)
~ component /b (R2 -> R3)
    value: 2k -> 2.2k
+ net Net-(R1-Pad2)
~ pin /a 1: /IN -> Net-(R1-Pad2)
only the reference, or an automatic net name, changed:
~ component /a (R1 -> R2)
~ component /c (R3 -> R4)
~ net Net-(R1-Pad2) -> Net-(R2-Pad2)
~ net Net-(R2-Pad2) -> Net-(R3-Pad2)
~ net unconnected-(R3-Pad2) -> unconnected-(R4-Pad2)"
    );
}

#[test]
fn test_property_and_pin_changes() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let c = circuit.instantiate_part(Named("c", Capacitor("100n")));
    circuit.label(r["1"], NetLabel::local("IN"));
    circuit.connect(r["2"], c["1"]);
    circuit.label(c["1"], NetLabel::local("OUT"));
    circuit.label(c["2"], NetLabel::global("GND"));
    let old = snapshot(&circuit);

    // The capacitor is changed and moved to IN, and OUT is renamed.
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let c = circuit.instantiate_part(Named("c", Capacitor("1u").dnp().with_field("MPN", "X")));
    circuit.label(r["1"], NetLabel::local("IN"));
    circuit.label(c["1"], NetLabel::local("IN"));
    circuit.label(r["2"], NetLabel::local("FILTERED"));
    circuit.label(c["2"], NetLabel::global("GND"));
    let new = snapshot(&circuit);

    let diff = old.diff(&new);
    assert_eq!(
        diff.renamed_nets,
        [("/OUT".to_string(), "/FILTERED".to_string())]
    );
    assert_eq!(
        diff.moved_pins,
        [PinMove {
            pin: PinRef::new("/c", "1"),
            old: Some("/OUT".into()),
            new: Some("/IN".into()),
        }]
    );
    assert_eq!(
        diff.to_string(),
        "\
~ component /c (C1)
    value: 100n -> 1u
    dnp: (none) -> (set)
    field:MPN: (none) -> X
~ net /OUT -> /FILTERED
~ pin /c 1: /OUT -> /IN"
    );
}

#[test]
fn test_added_and_removed_nets() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let c = circuit.instantiate_part(Named("c", Capacitor("1n")));
    circuit.label(r["1"], NetLabel::local("A"));
    circuit.label(r["2"], NetLabel::local("B"));
    circuit.label(c["1"], NetLabel::local("B"));
    circuit.label(c["2"], NetLabel::local("E"));
    let old = snapshot(&circuit);

    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    let r2 = circuit.instantiate_part(Named("r2", Resistor("1k")));
    circuit.label(r["1"], NetLabel::local("A"));
    circuit.label(r["2"], NetLabel::local("B"));
    circuit.label(r2["1"], NetLabel::local("F"));
    circuit.label(r2["2"], NetLabel::local("A"));
    let new = snapshot(&circuit);

    let diff = old.diff(&new);
    assert!(diff.renamed_nets.is_empty());
    assert_eq!(diff.added_nets, ["/F"]);
    assert_eq!(diff.removed_nets, ["/E"]);
    assert_eq!(diff.moved_pins.len(), 4, "{:?}", diff.moved_pins);
    assert_eq!(
        diff.to_string(),
        "\
+ component /r2 (R2) value 1k, footprint Resistor_SMD:R_0603_1608Metric, symbol Device:R
    1: /F
    2: /A
- component /c (C1) value 1n, footprint Capacitor_SMD:C_0603_1608Metric, symbol Device:C
    1: /B
    2: /E
+ net /F
- net /E"
    );
}

#[test]
fn test_label_removed() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    circuit.label(r["1"], NetLabel::local("A"));
    circuit.label(r["2"], NetLabel::local("B"));
    let old = snapshot(&circuit);
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Named("r", Resistor("10k")));
    circuit.label(r["1"], NetLabel::local("A"));
    let new = snapshot(&circuit);

    // The net of pin 2 has the same pins, and is named after the pin now.
    let diff = old.diff(&new);
    let unconnected = new.net_of(&PinRef::new("/r", "2")).unwrap().to_string();
    assert!(unconnected.starts_with("unconnected-"), "{unconnected}");
    assert_eq!(diff.renamed_nets, [("/B".to_string(), unconnected)]);
    assert!(diff.moved_pins.is_empty());
}

/// A directory for the snapshots of the test `name`, not created yet.
fn temp_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "cuprite_wire_snapshot_{name}_{}",
        std::process::id()
    ))
}

/// The message of the panic of `f`.
fn message(f: &dyn Fn()) -> String {
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_err();
    payload.downcast_ref::<String>().unwrap().clone()
}

#[test]
fn test_assert_matches() {
    let dir = temp_dir("assert_matches");
    let path = dir.join("rc.snapshot");
    let expected = snapshot(&rc_filter());
    assert!(message(&|| expected.assert_matches(&path)).contains("is missing"));

    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, expected.to_string().replace('\n', "\r\n")).unwrap();
    expected.assert_matches(&path);

    let changed = snapshot(&rc_filter_with_load());
    let text = message(&|| changed.assert_matches(&path));
    assert!(text.contains(UPDATE_ENV), "{text}");
    assert!(text.ends_with("~ component /r (R1 -> R2)"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Fields in another order are not a difference, but an update writes the new order.
#[test]
fn test_property_order() {
    let with_fields = |fields: &[(&str, &str)]| {
        let mut circuit = CircuitBuilder::new();
        let mut part = Resistor("10k").with_field("Z", "0");
        for (name, value) in fields {
            part = part.with_field(*name, *value);
        }
        let r = circuit.instantiate_part(Named("r", part));
        circuit.label(r["1"], NetLabel::local("A"));
        circuit.label(r["2"], NetLabel::local("B"));
        snapshot(&circuit)
    };
    let old = with_fields(&[("A", "x"), ("B", "y")]);
    let new = with_fields(&[("B", "y"), ("A", "x")]);
    assert_ne!(old, new);
    assert!(old.diff(&new).is_empty());

    let dir = temp_dir("property_order");
    let path = dir.join("r.snapshot");
    old.check_file(&path, true);
    new.check_file(&path, false);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old.to_string());

    // The values swapped are a difference.
    let swapped = with_fields(&[("B", "x"), ("A", "y")]);
    let text = message(&|| swapped.check_file(&path, false));
    assert!(text.contains("field:A: x -> y"), "{text}");

    new.check_file(&path, true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), new.to_string());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A snapshot that could not be read back is reported and not written.
#[test]
fn test_duplicate_field() {
    let mut twice = snapshot(&rc_filter());
    for value in ["x", "y"] {
        let property = ("field:MPN".to_string(), value.to_string());
        twice.components[0].properties.push(property);
    }
    let dir = temp_dir("duplicate_field");
    for update in [false, true] {
        let text = message(&|| twice.check_file(&dir.join("rc.snapshot"), update));
        assert!(
            text.contains("the property `field:MPN` is given twice"),
            "{text}"
        );
    }
    assert!(!dir.exists());
}
