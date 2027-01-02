//! Tests of the warnings of the export.

use crate::{
    circuit::CircuitBuilder,
    error::{CircuitErrorKind, CircuitWarningKind},
    kicad::{KicadPartInfo, KicadPinInfo},
    naming::NetLabel,
    parts::{Part, PartExt, PinType},
    spice::{ModelSource, SpiceElement, SpiceOptions, SpicePartInfo, variation::Tolerance},
    test_parts::{self, Capacitor, CustomPart, Resistor},
};

/// A dual comparator simulated as one subcircuit with all eight pins.
fn simulated_dual_comparator() -> CustomPart {
    CustomPart {
        spice: Some(SpicePartInfo::element(SpiceElement::new(
            'X',
            ["1", "2", "3", "4", "5", "6", "7", "8"],
            "lm393",
        ))),
        ..test_parts::dual_comparator()
    }
}

#[test]
fn test_floating_pins_of_unplaced_units() {
    let mut circuit = CircuitBuilder::new();
    let part = circuit.shared_part(simulated_dual_comparator());
    let a = circuit.place_unit(&part, 1);
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(a["out"], r["1"]);
    circuit.label(a["4"], NetLabel::global("GND"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    assert!(netlist.warnings.is_empty());
    let spice = netlist.to_spice().unwrap();
    let warnings: Vec<_> = spice.warnings().iter().map(|w| w.to_string()).collect();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].starts_with(
            "warning: part U1 has units that are not placed, whose pins float in the SPICE netlist: B\n"
        ),
        "{warnings:?}"
    );
    let denied = spice.clone().deny_warnings().unwrap_err();
    assert_eq!(denied.warnings, spice.warnings());
    assert_eq!(
        denied.to_string(),
        format!(
            "there are warnings, which are denied here:\n{}",
            warnings[0]
        )
    );
    // The pins are still written: the model has them.
    assert!(spice.to_string().contains("XU1 "), "{spice}");

    // With every unit placed, nothing floats that ERC does not report.
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(simulated_dual_comparator());
    circuit.label(u["4"], NetLabel::global("GND"));
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    assert_eq!(spice.warnings(), []);
    assert_eq!(spice.clone().deny_warnings(), Ok(spice));
}

/// The warnings of the SPICE netlist of `part` (a two-terminal part) from `IN` to `GND`.
fn warnings_of(part: impl crate::circuit::IntoPart) -> Vec<CircuitWarningKind> {
    let mut circuit = CircuitBuilder::new();
    let nodes = circuit.instantiate_part(part);
    circuit.label(nodes["1"], NetLabel::local("IN"));
    circuit.label(nodes["2"], NetLabel::global("GND"));
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    spice.warnings().iter().map(|w| w.kind.clone()).collect()
}

#[test]
fn test_simulated_value_differs() {
    let differs = |ref_name: &str, value: &str, simulated: &str| {
        vec![CircuitWarningKind::SimulatedValueDiffers {
            ref_name: ref_name.into(),
            value: value.into(),
            simulated: simulated.into(),
        }]
    };
    let resistor = || Resistor("10k");
    assert_eq!(
        warnings_of(resistor().with_value("22k")),
        differs("R1", "22k", "10k")
    );
    let boxed: Box<dyn Part> = Box::new(Capacitor("100n").with_value("1uF"));
    assert_eq!(warnings_of(boxed), differs("C1", "1uF", "100n"));

    // The same value written in another way, or one that is not a number.
    assert_eq!(warnings_of(resistor()), []);
    for value in ["10k", "10000", "10kΩ", "10k 1%", "PTC"] {
        assert_eq!(warnings_of(resistor().with_value(value)), [], "{value}");
    }
    // What is simulated is given for the instance (here a capacitor with a DC bias).
    let biased = SpicePartInfo::element(SpiceElement::new('C', ["1", "2"], "6u"));
    assert_eq!(
        warnings_of(Capacitor("1u").with_value("10u").with_spice(biased)),
        []
    );
    assert_eq!(
        warnings_of(
            resistor()
                .with_value("22k")
                .with_spice_params([("R", "22k")])
        ),
        []
    );

    // Of several elements, the one with the value of the part.
    let with_series_resistance = |value: &'static str| CustomPart {
        spice: Some(SpicePartInfo::elements([
            SpiceElement::new('C', ["1", "2"], "10u").with_suffix("A"),
            SpiceElement::new('R', ["1", "2"], "1Meg").with_suffix("B"),
        ])),
        value,
        ..CustomPart::valid()
    };
    let kinds = warnings_of(with_series_resistance("10u").with_value("22u"));
    assert!(
        matches!(
            kinds.as_slice(),
            [CircuitWarningKind::SimulatedValueDiffers { simulated, .. }] if simulated == "10u"
        ),
        "{kinds:?}"
    );
    // Not known which element the value belongs to.
    assert_eq!(
        warnings_of(with_series_resistance("MLCC").with_value("22u")),
        []
    );
}

#[test]
fn test_dnp_simulated() {
    let dnp = || Resistor("10k").dnp();
    assert_eq!(
        warnings_of(dnp()),
        [CircuitWarningKind::DnpSimulated {
            ref_name: "R1".into()
        }]
    );
    // A description given for the instance keeps the part on purpose.
    let spice = Resistor("10k").spice().unwrap();
    assert_eq!(warnings_of(dnp().with_spice(spice)), []);

    // An excluded part is not simulated.
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("10k"));
    let excluded = circuit.instantiate_part(dnp().with_spice(SpicePartInfo::Excluded));
    circuit.connect(r["1"], excluded["1"]);
    circuit.connect(r["2"], excluded["2"]);
    circuit.label(r["2"], NetLabel::global("GND"));
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    assert_eq!(spice.warnings(), []);
    assert!(!spice.to_string().contains("R2"), "{spice}");
}

/// A part with one `device` element with the arguments `args`.
fn element_part(device: char, args: &str) -> CustomPart {
    CustomPart {
        spice: Some(SpicePartInfo::element(SpiceElement::new(
            device,
            ["1", "2"],
            args,
        ))),
        ..CustomPart::valid()
    }
}

/// A tolerance on the DC value of a source with a waveform does not vary the transient analysis.
#[test]
fn test_tolerance_not_in_transient() {
    let tolerance = Tolerance::percent(5.0);
    for (args, waveform) in [
        ("DC 5 SIN(0 1 1k)", "SIN"),
        ("DC 5 AC 1 pulse (0 1 0 1n 1n 1u 2u)", "PULSE"),
        ("5 PWL(0 0 1 1)", "PWL"),
    ] {
        assert_eq!(
            warnings_of(element_part('V', args).with_tolerance(tolerance)),
            [CircuitWarningKind::ToleranceNotInTransient {
                ref_name: "X1".into(),
                waveform: waveform.into()
            }],
            "{args}"
        );
        // Without the tolerance.
        assert_eq!(warnings_of(element_part('V', args)), [], "{args}");
    }
    // The DC value is used, also with noise added to it.
    for args in ["DC 5", "5 AC 1", "DC 5 TRNOISE(1m 1n 0 0)"] {
        let part = element_part('I', args).with_tolerance(tolerance);
        assert_eq!(warnings_of(part), [], "{args}");
    }
}

/// A parameter that gives the value in place of the first one, as ngspice reads the element.
#[test]
fn test_tolerance_on_overridden_value() {
    let accepted = |device: char, args: &str| {
        let mut circuit = CircuitBuilder::new();
        let part = element_part(device, args).with_tolerance(Tolerance::percent(1.0));
        let nodes = circuit.instantiate_part(part);
        circuit.label(nodes["1"], NetLabel::local("IN"));
        circuit.label(nodes["2"], NetLabel::global("GND"));
        let result = circuit.build(&()).to_netlist().unwrap().to_spice();
        if let Err(errors) = &result {
            let kinds: Vec<_> = errors.errors.iter().map(|e| &e.kind).collect();
            assert!(
                matches!(kinds[..], [CircuitErrorKind::InvalidTolerance { .. }]),
                "{kinds:?}"
            );
        }
        result.is_ok()
    };
    for (device, args) in [
        ('R', "1k r=2k"),
        ('R', "1k r 2k"),
        ('R', "1k resistance = 2k"),
        ('C', "1n tc1=0.1 C=2n"),
        ('L', "1u inductance=2u"),
        ('V', "DC 5 dc=6"),
        ('V', "DC 0 AC 1"),
        ('R', "0"),
    ] {
        assert!(!accepted(device, args), "{device} {args}");
    }
    for (device, args) in [
        ('R', "1k"),
        ('R', "1k tc1=0.1 tc2=0"),
        // A model named like the parameter.
        ('R', "1k R"),
        ('R', "1k R tc1=0.1"),
        ('V', "DC 5 AC 1"),
        ('V', "5 dc=6"),
    ] {
        assert!(accepted(device, args), "{device} {args}");
    }
}

#[test]
fn test_unknown_ground_net() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::local("AGND"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let node = circuit.add_node();
    circuit.label(node, NetLabel::global("PGND"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let warnings = |name: &str| -> Vec<String> {
        let options = SpiceOptions::new().ground_net(name);
        let spice = netlist.to_spice_with(&options).unwrap();
        spice.warnings().iter().map(|w| w.to_string()).collect()
    };
    for name in ["agnd", "AGND", "/sensor/AGND"] {
        assert_eq!(
            warnings(name),
            [format!(
                "warning: no net is named {name:?}, given to `SpiceOptions::ground_net` (similar: \"/AGND\")"
            )]
        );
    }
    assert_eq!(
        warnings("DGND"),
        ["warning: no net is named \"DGND\", given to `SpiceOptions::ground_net`"]
    );
    // Known nets, also without part pins, and names that are the ground anyway.
    for name in ["/AGND", "PGND", "GND", "0"] {
        assert_eq!(warnings(name), [] as [String; 0], "{name}");
    }

    // The name of a net with another name.
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::global("ANALOG"));
    circuit.label(r["1"], NetLabel::global("VSSA"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let spice = circuit
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice_with(&SpiceOptions::new().ground_net("VSSA"))
        .unwrap();
    assert_eq!(
        spice.warnings()[0].kind,
        CircuitWarningKind::UnknownGroundNet {
            name: "VSSA".into(),
            similar: vec!["ANALOG".into()],
        }
    );
}

#[test]
fn test_misread_limit() {
    use crate::spice::devices::Behavioral;

    let names = |kinds: Vec<CircuitWarningKind>| -> Vec<String> {
        kinds
            .into_iter()
            .map(|kind| match kind {
                CircuitWarningKind::MisreadLimitFunction { name } => name,
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let clamp = |line: &str| Behavioral::new(["1", "2"], [line]);
    let misread = names(warnings_of(clamp("B1 1 2 I = LIMIT(V(1, 2), 0, 1)")));
    assert!(
        matches!(misread.as_slice(), [name] if name.starts_with("cuprite_behavioral_")),
        "{misread:?}"
    );
    for line in [
        "B1 1 2 I = min(max(V(1, 2), 0), 1)",
        // ngspice's random function.
        "R1 1 2 {limit(1k, 10)}",
    ] {
        assert_eq!(warnings_of(clamp(line)), [], "{line}");
    }

    let part = |element: SpiceElement| CustomPart {
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    };
    let source = SpiceElement::new('B', ["1", "2"], "I=limit(V(a), 0, 1)");
    assert_eq!(names(warnings_of(part(source))), ["BX1"]);

    let definition = ".subckt clamp a b\nB1 a b I = LIMIT(V(a, b), 0, 1)\n.ends";
    let model = ModelSource::inline("clamp", definition);
    let element = |model| SpiceElement::new('X', ["1", "2"], "clamp").with_model(model);
    assert_eq!(names(warnings_of(part(element(model.clone())))), ["clamp"]);
    assert_eq!(
        names(warnings_of(part(element(model.clone().ltspice())))),
        ["clamp"]
    );
    // The PSpice mode has the function, as does a deck defining it.
    assert_eq!(warnings_of(part(element(model.clone().pspice()))), []);
    let function = ModelSource::inline("limit", ".func limit(x, a, b) {min(max(x, a), b)}");
    assert_eq!(warnings_of(part(element(model).with_model(function))), []);
}

#[test]
fn test_floating_gnd() {
    let definition = ".subckt load2 a b\nR1 a b 1k\nCD a GND 4p\n.ends";
    let part = |definition: &str| {
        let element = SpiceElement::new('X', ["1", "2"], "load2");
        CustomPart {
            spice: Some(SpicePartInfo::element(
                element.with_model(ModelSource::inline("load2", definition)),
            )),
            ..CustomPart::valid()
        }
    };
    assert_eq!(
        warnings_of(part(definition)),
        [CircuitWarningKind::FloatingGnd {
            model: "load2".into(),
            elements: vec!["CD".into()],
        }]
    );
    assert_eq!(warnings_of(part(&definition.replace("GND", "gnd"))), []);
}

/// A port `GND` of a subcircuit used in a model: on an inner node, and on a port of the model.
#[test]
fn test_inner_gnd_port() {
    let inner = ModelSource::inline("inner", ".subckt inner a GND\nR1 a GND 1k\n.ends");
    let part = |node: &str, pins: [&str; 2]| {
        let outer = format!(".subckt outer a ref\nR1 a mid 1k\nX1 a {node} inner\n.ends");
        let element = SpiceElement::new('X', pins, "outer")
            .with_model(ModelSource::inline("outer", outer))
            .with_model(inner.clone());
        CustomPart {
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        }
    };
    let warning = |node: &str| CircuitWarningKind::InnerGndPort {
        model: "outer".into(),
        element: "X1".into(),
        subcircuit: "inner".into(),
        node: node.into(),
    };
    assert_eq!(warnings_of(part("mid", ["1", "2"])), [warning("mid")]);
    // `ref` is on the ground, or on `IN`.
    assert_eq!(warnings_of(part("ref", ["1", "2"])), []);
    assert_eq!(warnings_of(part("ref", ["2", "1"])), [warning("ref")]);
    assert_eq!(warnings_of(part("0", ["1", "2"])), []);
}

/// Two switches of which only the first (pins 1 and 2) is in the model.
fn half_simulated_switch() -> SpicePartInfo {
    SpicePartInfo::element(SpiceElement::new('R', ["1", "2"], "1"))
        .with_unused_pins(["3", "4", "5"])
}

/// The warnings of the SPICE netlist of a part with the pins 1 to 5, whose pins 3 to 5 have `types`.
/// The pin 1 is on `IN`, driven by a source, and each net of `nets` connects a pin to a resistor to
/// the ground.
fn warnings_of_switch(
    spice: SpicePartInfo,
    types: [PinType; 3],
    internal_connections: Vec<Vec<&'static str>>,
    nets: &[(&str, NetLabel)],
) -> Vec<CircuitWarningKind> {
    let pins = ["1", "2", "3", "4", "5"];
    let types = [PinType::Passive; 2].into_iter().chain(types);
    let kicad = KicadPartInfo {
        pins: (pins.iter().zip(types))
            .map(|(&pin, t)| (pin.to_string(), KicadPinInfo::new(pin, None, t)))
            .collect(),
        ..Default::default()
    };
    let mut circuit = CircuitBuilder::new();
    let switch = circuit.instantiate_part(CustomPart {
        pin_ids: pins.to_vec(),
        internal_connections,
        kicad: Some(kicad),
        spice: Some(spice),
        ..CustomPart::valid()
    });
    circuit.label(switch["1"], NetLabel::global("GND"));
    for (pin, net) in nets {
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(switch[*pin], load["1"]);
        circuit.label(load["1"], net.clone());
        circuit.label(load["2"], NetLabel::global("GND"));
    }
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    spice.warnings().iter().map(|w| w.kind.clone()).collect()
}

#[test]
fn test_unused_pins_connected() {
    let passive = [PinType::Passive; 3];
    let net = NetLabel::local;
    let warning = |pins: &[(&str, &str)]| {
        vec![CircuitWarningKind::UnusedPinsConnected {
            ref_name: "X1".into(),
            pins: (pins.iter())
                .map(|(pin, net)| (pin.to_string(), net.to_string()))
                .collect(),
        }]
    };
    let nets = [("3", net("A")), ("4", net("B"))];
    let warnings = warnings_of_switch(half_simulated_switch(), passive, vec![], &nets);
    assert_eq!(warnings, warning(&[("3", "/A"), ("4", "/B")]));
    assert!(
        warnings[0]
            .to_string()
            .contains("connected to simulated parts: \"3\" (net \"/A\"), \"4\" (net \"/B\")"),
        "{}",
        warnings[0]
    );

    // Those known to be missing in the model.
    let ignored = half_simulated_switch().with_ignored_pins(["4"]);
    let warnings = warnings_of_switch(ignored, passive, vec![], &nets);
    assert_eq!(warnings, warning(&[("3", "/A")]));
    // `with_ignored_pins` alone declares them too.
    let ignored = SpicePartInfo::element(SpiceElement::new('R', ["1", "2"], "1"))
        .with_ignored_pins(["3", "4", "5"]);
    assert_eq!(warnings_of_switch(ignored, passive, vec![], &nets), []);

    // Not connected, on the ground, a supply, no connection, or a pin of the model inside the part.
    let of = |types, internal, nets: &[_]| {
        warnings_of_switch(half_simulated_switch(), types, internal, nets)
    };
    assert_eq!(of(passive, vec![], &[]), []);
    assert_eq!(of(passive, vec![], &[("3", NetLabel::global("GND"))]), []);
    let types = [PinType::PowerIn, PinType::NoConnect, PinType::Passive];
    assert_eq!(of(types, vec![], &nets), []);
    assert_eq!(of(passive, vec![vec!["2", "3"]], &nets[..1]), []);
}

/// Pins that only meet parts left out of the simulation, or other pins without a model.
#[test]
fn test_unused_pins_connected_to_nothing_simulated() {
    let mut circuit = CircuitBuilder::new();
    let part = || CustomPart {
        pin_ids: vec!["1", "2", "3", "4", "5"],
        kicad: None,
        spice: Some(half_simulated_switch()),
        ..CustomPart::valid()
    };
    let (a, b) = (
        circuit.instantiate_part(part()),
        circuit.instantiate_part(part()),
    );
    let connector = circuit.instantiate_part(Resistor("0").with_spice(SpicePartInfo::Excluded));
    circuit.label(a["1"], NetLabel::global("GND"));
    circuit.connect(a["3"], b["3"]);
    circuit.connect(a["4"], connector["1"]);
    // Back to its own model.
    circuit.connect(a["5"], a["2"]);
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    assert_eq!(spice.warnings(), []);
}

/// The warnings about a resistor with the behavioral `model`, whose pin 1 is on `IN` with another resistor
/// to the ground, and whose pin 2 is on `OUT` with one more.
fn warnings_of_behavioral(
    model: impl Into<crate::spice::devices::BehavioralModel>,
) -> Vec<CircuitWarningKind> {
    let mut circuit = CircuitBuilder::new();
    let part = circuit.instantiate_part(Resistor("1k").with_behavioral(model));
    for (pin, net) in [("1", "IN"), ("2", "OUT")] {
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(part[pin], load["1"]);
        circuit.label(load["1"], NetLabel::local(net));
        circuit.label(load["2"], NetLabel::global("GND"));
    }
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    spice.warnings().iter().map(|w| w.kind.clone()).collect()
}

/// A pin that no line names, also because it is misspelled, is not in the model.
#[test]
fn test_behavioral_pin_not_named() {
    use crate::spice::devices::{Behavioral, BehavioralModel};

    let warning = [CircuitWarningKind::UnusedPinsConnected {
        ref_name: "R1".into(),
        pins: vec![("2".into(), "/OUT".into())],
    }];
    assert_eq!(warnings_of_behavioral(["R1 1 0 1k"]), warning);
    assert_eq!(warnings_of_behavioral(["R1 1 22 1k ; 2"]), warning);
    assert_eq!(warnings_of_behavioral(["R1 1 2 1k"]), []);
    assert_eq!(
        warnings_of_behavioral(vec!["R1 1 0 1k", "B1 1 0 I = 1m*V(2)"]),
        []
    );
    let model = BehavioralModel::new(["R1 1 0 1k"]).with_ignored_pins(["2"]);
    assert_eq!(warnings_of_behavioral(model), []);

    // A part of the test bench gets the warning too.
    let warnings = |part: Behavioral| {
        let mut circuit = CircuitBuilder::new();
        let part = circuit.instantiate_part(part);
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(part["out"], load["1"]);
        circuit.label(part["in"], NetLabel::global("GND"));
        circuit.label(load["2"], NetLabel::global("GND"));
        let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
        spice.warnings().len()
    };
    let misspelled = Behavioral::new(["in", "out"], ["R1 in ouT_ 1k"]);
    assert_eq!(warnings(misspelled.clone()), 1);
    assert_eq!(warnings(misspelled.with_ignored_pins(["out"])), 0);
    assert_eq!(
        warnings(Behavioral::new(["in", "out"], ["R1 IN Out 1k"])),
        0
    );
}
