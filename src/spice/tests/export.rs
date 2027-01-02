//! Tests of the exported netlists and the errors of the export.

use super::{check_golden, errors_of, rc_filter_bench};
use crate::{
    circuit::{CircuitBuilder, Named, Node, PartNodes},
    error::{CircuitErrorKind, CircuitWarningKind},
    naming::NetLabel,
    parts::PartExt,
    spice::{
        IndependentSource, ModelSource, SpiceElement, SpiceOptions, SpicePartInfo,
        analysis::ProbeError,
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{
        self, CustomPart, IDEAL_OPAMP, MultiGndIc, OpAmp, RcStage, Resistor, rc_filter,
        spice_netlist,
    },
};

#[test]
fn test_golden_rc_filter() {
    let netlist = spice_netlist(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ))
    .with_title("rc_filter");
    check_golden("rc_filter_bench.cir", &netlist);
    assert_eq!(netlist.node("/OUT"), Ok("/OUT"));
    assert_eq!(netlist.node("GND"), Ok("0"));
    assert_eq!(
        netlist.node("/nothing"),
        Err(ProbeError::UnknownNet("/nothing".into()))
    );
}

/// Parts without SPICE information are left out on request, and listed. Other mistakes stay errors.
#[test]
fn test_exclude_unsupported() {
    let unsupported = || CustomPart {
        spice: None,
        ..CustomPart::valid()
    };
    let mut circuit = rc_filter_bench(IndependentSource::voltage(1.0));
    for name in ["led", "button"] {
        let part = circuit.instantiate_part(Named(name, unsupported()));
        circuit.label(part["1"], NetLabel::local("OUT"));
        circuit.label(part["2"], NetLabel::global("GND"));
    }
    // Excluded by its own type: not in the list.
    let connector = Resistor("1k").with_spice(SpicePartInfo::Excluded);
    let connector = circuit.instantiate_part(connector);
    circuit.label(connector["1"], NetLabel::local("OUT"));
    circuit.label(connector["2"], NetLabel::global("GND"));

    let options = SpiceOptions::new().exclude_unsupported();
    let netlist = circuit.build(&()).to_netlist().unwrap();
    assert_eq!(netlist.to_spice().unwrap_err().errors.len(), 2);
    let spice = netlist.to_spice_with(&options).unwrap();
    let excluded: Vec<_> = (spice.excluded().iter())
        .map(|part| (part.instance.as_str(), part.ref_name.as_str()))
        .collect();
    assert_eq!(excluded, [("/button", "X2"), ("/led", "X1")]);
    assert_eq!(spice.warnings(), []);
    let bench = rc_filter_bench(IndependentSource::voltage(1.0));
    let bench = spice_netlist(&bench);
    assert_eq!(spice.to_string(), bench.to_string());
    assert_eq!(bench.excluded(), []);

    let wrong = CustomPart {
        spice: Some(SpicePartInfo::element(SpiceElement::new(
            'X',
            ["1", "2"],
            "a;b",
        ))),
        ..CustomPart::valid()
    };
    let part = circuit.instantiate_part(wrong);
    circuit.label(part["1"], NetLabel::local("OUT"));
    circuit.label(part["2"], NetLabel::global("GND"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let errors = netlist.to_spice_with(&options).unwrap_err().errors;
    assert!(
        matches!(
            errors.as_slice(),
            [error] if matches!(error.kind, CircuitErrorKind::InvalidSpiceElement { .. })
        ),
        "{errors:?}"
    );
}

/// Node names in subcircuits (including an automatic instance name with `#`), and parts excluded
/// from the simulation.
#[test]
fn test_golden_hierarchy() {
    let mut circuit = CircuitBuilder::new();
    let first = circuit.instantiate_subcircuit(Named("stage1", RcStage));
    let second = circuit.instantiate_subcircuit(RcStage);
    circuit.connect(first[1], second[0]);
    let v = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.connect(v[IndependentSource::P], first[0]);
    circuit.label(v[IndependentSource::P], NetLabel::local("IN"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let connector = circuit.instantiate_part(Named(
        "connector",
        CustomPart {
            ref_prefix: "J",
            spice: Some(SpicePartInfo::Excluded),
            ..CustomPart::valid()
        },
    ));
    circuit.connect(connector["1"], second[1]);
    circuit.label(connector["2"], NetLabel::global("GND"));
    let netlist = spice_netlist(&circuit);
    check_golden("hierarchy_bench.cir", &netlist);

    // Elements by the instance paths of their parts.
    let deck = netlist.deck();
    assert_eq!(deck.current("/V#1").unwrap().expression(), "i(V1)");
    assert_eq!(deck.source("/V#1").unwrap().element(), "V1");
    assert!(deck.current("/stage1/C#1").is_err());
    assert!(deck.current("/connector").is_err());
    assert!(
        deck.current("/v#1").is_err(),
        "instance paths are case-sensitive"
    );
}

/// A divider of two resistors whose middle has the simulation alias `MID`. Node 0: top, node 1:
/// bottom.
#[derive(Debug, Clone)]
struct AliasedDivider;

impl crate::subcircuit::SubcircuitGenerator for AliasedDivider {
    type Options = ();
    type Interface = [crate::circuit::Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder<()>,
        interface: Self::Interface,
    ) {
        let [top, bottom] = interface;
        let upper = circuit.instantiate_part(Resistor("1k"));
        let lower = circuit.instantiate_part(Resistor("3k"));
        circuit.connect(top, upper["1"]);
        circuit.connect(upper["2"], lower["1"]);
        circuit.connect(lower["2"], bottom);
        circuit.sim_alias(lower["1"], "MID");
    }
}

/// Simulation aliases name nets for the probes only, and must not name another net.
#[test]
fn test_sim_aliases() {
    let mut circuit = CircuitBuilder::new();
    let divider = circuit.instantiate_subcircuit(Named("div", AliasedDivider));
    let v = circuit.instantiate_part(IndependentSource::voltage(4.0));
    circuit.connect(v[IndependentSource::P], divider[0]);
    circuit.label(divider[0], NetLabel::local("IN"));
    circuit.sim_alias(divider[0], "TOP");
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    circuit.connect(divider[1], v[IndependentSource::N]);
    let netlist = circuit.build(&()).to_netlist().unwrap();
    // The alias does not name the net.
    let mid = netlist
        .nets
        .iter()
        .find(|net| net.sim_aliases.iter().any(|a| a.net_name() == "/div/MID"))
        .unwrap();
    assert_eq!(mid.name, "Net-(R1-Pad2)");
    assert!(!mid.labeled);
    let spice = netlist.to_spice().unwrap();
    assert_eq!(spice.node("/div/MID"), Ok("Net-_R1-Pad2_"));
    assert_eq!(spice.node("/TOP"), Ok("/IN"));
    let deck = spice.deck();
    assert_eq!(
        deck.voltage("/div/MID").unwrap().expression(),
        r#"v("Net-_R1-Pad2_")"#
    );
    assert!(deck.clone().initial_condition("/div/MID", 1.0).is_ok());

    // An alias naming another net, and the same alias on two nets.
    let mut colliding = circuit.clone();
    colliding.sim_alias(v[IndependentSource::N], "IN");
    colliding.sim_alias(v[IndependentSource::N], "TOP");
    let errors = colliding
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap_err()
        .errors;
    let kinds: Vec<_> = errors.into_iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            CircuitErrorKind::SimAliasCollision {
                alias: "/IN".into(),
                net: "GND".into(),
                other: "/IN".into(),
            },
            CircuitErrorKind::SimAliasCollision {
                alias: "/TOP".into(),
                net: "GND".into(),
                other: "/IN".into(),
            },
        ]
    );
}

/// Markup in the pin names giving unnamed nets their names becomes text, and the names it merges
/// collide.
#[test]
fn test_markup_node_names() {
    use crate::{kicad::KicadPinInfo, parts::PinType};
    let mut kicad = test_parts::two_pin_kicad_info("Custom:Footprint", "Custom:Symbol");
    kicad.pins = [("1", "~{CS}"), ("2", "~{SYNC}/~{RESET}")]
        .into_iter()
        .map(|(id, name)| {
            let pin = KicadPinInfo::new(id, Some(name), PinType::Input);
            (id.to_string(), pin)
        })
        .collect();
    let mut circuit = CircuitBuilder::new();
    let adc = circuit.instantiate_part(CustomPart {
        kicad: Some(kicad),
        ..CustomPart::valid()
    });
    let v = circuit.instantiate_part(IndependentSource::voltage(1.0));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(v[IndependentSource::P], adc["1"]);
    circuit.connect(r["1"], adc["2"]);
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let spice = spice_netlist(&circuit);
    assert_eq!(spice.node("Net-(X1-~{CS})"), Ok("Net-_X1-_CS_"));
    assert_eq!(
        spice.node("Net-(X1-~{SYNC}{slash}~{RESET})"),
        Ok("Net-_X1-_SYNC/_RESET_")
    );

    let load = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(load["1"], v[IndependentSource::N]);
    circuit.label(load["2"], NetLabel::global("Net-_X1-_CS_"));
    let kinds: Vec<_> = circuit
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap_err()
        .errors
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![CircuitErrorKind::SpiceNodeCollision {
            name: "Net-_X1-_CS_".into(),
            other: "Net-(X1-~{CS})".into(),
            node: "Net-_X1-_CS_".into(),
        }]
    );
}

/// A dual op-amp written as two elements sharing an inline model, an included model library,
/// and unused pins.
#[derive(Debug, Clone)]
struct DualOpAmp;

impl crate::parts::Part for DualOpAmp {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "U".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        [
            "out_a", "in_n_a", "in_p_a", "vss", "in_p_b", "in_n_b", "out_b", "vdd", "nc",
        ]
        .map(String::from)
        .to_vec()
    }
    fn value(&self) -> String {
        "DualOpAmp".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let unit = |suffix, inp, inn, out| {
            SpiceElement::new('X', [inp, inn, "vdd", "vss", out], "ideal_opamp")
                .with_suffix(suffix)
                .with_model(ModelSource::inline("ideal_opamp", IDEAL_OPAMP))
                .with_model(ModelSource::include(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/models/unused.lib"
                )))
        };
        Some(
            SpicePartInfo::elements([
                unit("A", "in_p_a", "in_n_a", "out_a"),
                unit("B", "in_p_b", "in_n_b", "out_b"),
            ])
            .with_unused_pins(["nc"]),
        )
    }
}

#[test]
fn test_golden_multi_element() {
    let mut circuit = CircuitBuilder::new();
    let dual = circuit.instantiate_part(DualOpAmp);
    let single = circuit.instantiate_part(OpAmp);
    for (from, to) in [("out_a", "in_n_a"), ("out_b", "in_n_b")] {
        circuit.connect(dual[from], dual[to]);
    }
    circuit.connect(dual["out_a"], dual["in_p_b"]);
    circuit.connect(dual["out_b"], single["in_p"]);
    circuit.connect(single["out"], single["in_n"]);
    circuit.label(dual["in_p_a"], NetLabel::local("IN"));
    circuit.label(single["out"], NetLabel::local("OUT"));
    for (pin, net) in [("vdd", "+5V"), ("vss", "GND")] {
        circuit.label(dual[pin], NetLabel::global(net));
        circuit.label(single[pin], NetLabel::global(net));
    }
    check_golden("multi_element.cir", &spice_netlist(&circuit));
}

#[test]
fn test_spice_errors_are_collected() {
    let mut circuit = CircuitBuilder::new();
    let valid = CustomPart::valid;
    let spice = |element: SpiceElement| Some(SpicePartInfo::element(element));
    let parts = [
        // X1: no SPICE information.
        CustomPart {
            spice: None,
            ..valid()
        },
        // X2: invalid arguments.
        CustomPart {
            spice: spice(SpiceElement::new('X', ["1", "2"], "a;b")),
            ..valid()
        },
        // X3: pin 2 is not used.
        CustomPart {
            spice: spice(SpiceElement::new('X', ["1"], "m")),
            ..valid()
        },
        // X4, X5: the same model defined differently.
        CustomPart {
            spice: spice(
                SpiceElement::new('X', ["1", "2"], "m")
                    .with_model(ModelSource::inline("M", ".model M D")),
            ),
            ..valid()
        },
        CustomPart {
            spice: spice(
                SpiceElement::new('X', ["1", "2"], "m")
                    .with_model(ModelSource::inline("m", ".model m R")),
            ),
            ..valid()
        },
        // XX1 and Xx1: element names differing only in case.
        CustomPart {
            ref_prefix: "XX",
            ..valid()
        },
        CustomPart {
            ref_prefix: "Xx",
            ..valid()
        },
    ];
    for (i, part) in parts.into_iter().enumerate() {
        let pins = circuit.instantiate_part(part);
        circuit.label(pins["1"], NetLabel::global("GND"));
        circuit.label(pins["2"], NetLabel::local(format!("n{i}")));
    }
    // Nets merged or broken by ngspice.
    for name in ["A", "a", "é"] {
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.label(r["1"], NetLabel::local(name));
        circuit.label(r["2"], NetLabel::global("GND"));
    }
    let u = circuit.instantiate_part(MultiGndIc);
    circuit.label(u["io"], NetLabel::local("n0"));

    let netlist = circuit.build(&()).to_netlist().unwrap();
    let errors = netlist.to_spice().unwrap_err().errors;
    let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            CircuitErrorKind::SpiceUnsupported {
                ref_name: "U1".into()
            },
            CircuitErrorKind::SpiceUnsupported {
                ref_name: "X1".into()
            },
            CircuitErrorKind::InvalidSpiceElement {
                ref_name: "X2".into(),
                reason: "arguments \"a;b\" contain a comment character (';' or '$')".into(),
            },
            CircuitErrorKind::SpicePinUnmapped {
                ref_name: "X3".into(),
                pin_id: "2".into(),
            },
            CircuitErrorKind::SpiceModelConflict { name: "m".into() },
            CircuitErrorKind::SpiceNodeCollision {
                name: "/a".into(),
                other: "/A".into(),
                node: "/a".into(),
            },
            CircuitErrorKind::InvalidSpiceNodeName {
                name: "/é".into(),
                reason: "'é' is not ASCII (ngspice replaces it, which can merge nets)".into(),
            },
            CircuitErrorKind::SpiceElementCollision {
                name: "Xx1".into(),
                other: "XX1".into(),
            },
        ]
    );
    // Duplicates point at both places.
    assert!(errors[4..].iter().all(|e| e.trace.innermost().is_some()));
    assert_eq!(errors[4].notes.len(), 1);
}

/// Element names on boards differ for boards whose names differ, or are reported.
#[test]
fn test_element_names_on_boards() {
    #[derive(Debug, Clone)]
    struct Board;
    impl SubcircuitGenerator for Board {
        type Options = ();
        type Interface = [Node; 0];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, _: [Node; 0]) {
            let r = circuit.instantiate_part(Resistor("1k"));
            circuit.label(r["1"], NetLabel::local("A"));
            circuit.label(r["2"], NetLabel::local("B"));
        }
    }
    let spice = |boards: [&str; 2]| {
        let mut circuit = CircuitBuilder::new();
        for board in boards {
            circuit.instantiate_board(Named(board, Board));
        }
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.label(r["1"], NetLabel::global("GND"));
        circuit.label(r["2"], NetLabel::local("C"));
        circuit.build(&()).to_netlist().unwrap().to_spice()
    };
    let netlist = spice(["x", "Rx"]).unwrap().to_string();
    for name in ["R1 ", "Rx:R1 ", "RRx:R1 "] {
        assert!(netlist.lines().any(|l| l.starts_with(name)), "{netlist}");
    }
    let errors = spice(["a b", "a-b"]).unwrap_err().errors;
    assert!(
        errors[0]
            .to_string()
            .contains("two SPICE elements are named")
    );
    let kinds: Vec<_> = errors.into_iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [CircuitErrorKind::SpiceElementCollision {
            name: "Ra_b:R1".into(),
            other: "Ra_b:R1".into(),
        }]
    );
}

/// Element names made from the reference prefixes of two resistors, whose nets have labels.
#[test]
fn test_element_names_of_prefixes() {
    use crate::parts::PartExt;
    let spice = |prefixes: [&str; 2]| {
        let mut circuit = CircuitBuilder::new();
        for prefix in prefixes {
            let r = circuit.instantiate_part(Resistor("1k").with_ref_prefix(prefix));
            circuit.label(r["1"], NetLabel::global("GND"));
            circuit.label(r["2"], NetLabel::global("A"));
        }
        circuit.build(&()).to_netlist().unwrap().to_spice()
    };
    for c in ['"', '\'', ')', ',', ';', '='] {
        let error = spice(["R", &format!("R{c}")]).unwrap_err();
        let [error] = &error.errors[..] else {
            panic!("{error}");
        };
        let CircuitErrorKind::InvalidSpiceElementName { name, .. } = &error.kind else {
            panic!("{error}");
        };
        assert_eq!(*name, format!("R{c}1"));
        assert!(error.trace.innermost().is_some());
        assert!(error.to_string().contains("another reference prefix"));
    }
    // ngspice simulates these.
    for prefix in ["RS", "SW", "R$", "R%", "R.", "R:", "R_"] {
        assert!(spice(["R", prefix]).is_ok(), "{prefix}");
    }

    // The letter of the device is added to `SW1`.
    let errors = spice(["SW", "RSW"]).unwrap_err().errors;
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].kind,
        CircuitErrorKind::SpiceElementCollision {
            name: "RSW1".into(),
            other: "RSW1".into(),
        }
    );
    let message = errors[0].to_string();
    assert!(
        message.contains("give the parts other reference prefixes"),
        "{message}"
    );
}

#[test]
fn test_ground_is_required() {
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::local("A"));
    circuit.label(r["2"], NetLabel::local("GND"));
    circuit.label(r["2"], NetLabel::local("B"));
    let errors = circuit
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap_err();
    let kinds: Vec<_> = errors.errors.iter().map(|e| e.kind.clone()).collect();
    assert_eq!(kinds, vec![CircuitErrorKind::GroundMissing]);
    // The warnings of the netlist are kept.
    let warnings: Vec<_> = errors.warnings.iter().map(|w| w.kind.clone()).collect();
    assert_eq!(
        warnings,
        vec![CircuitWarningKind::MultipleNetNames {
            used: "/B".into(),
            others: vec!["/GND".into()],
        }]
    );
}

/// Nets added by `SpiceOptions::ground_net` become the ground, also next to `GND`, by their exact
/// net names.
#[test]
fn test_extra_ground_nets() {
    let mut circuit = CircuitBuilder::new();
    let source = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.label(source[IndependentSource::P], NetLabel::local("IN"));
    circuit.label(source[IndependentSource::N], NetLabel::global("AGND"));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(r["1"], source[IndependentSource::P]);
    circuit.label(r["2"], NetLabel::global("GND"));
    let load = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(load["1"], source[IndependentSource::P]);
    circuit.label(load["2"], NetLabel::global("agnd"));
    let netlist = circuit.build(&()).to_netlist().unwrap();

    let spice = netlist
        .to_spice_with(&SpiceOptions::new().ground_net("AGND"))
        .unwrap();
    assert_eq!(spice.node("AGND"), Ok("0"));
    assert_eq!(spice.node("GND"), Ok("0"));
    // Not the same net name: converted as usual, and colliding with `AGND` is not reported.
    assert_eq!(spice.node("agnd"), Ok("agnd"));

    // Without the option, `AGND` and `agnd` collide.
    let kinds: Vec<_> = netlist
        .to_spice()
        .unwrap_err()
        .errors
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![CircuitErrorKind::SpiceNodeCollision {
            name: "agnd".into(),
            other: "AGND".into(),
            node: "agnd".into(),
        }]
    );

    // An extra ground alone is enough.
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::local("A"));
    circuit.label(r["2"], NetLabel::local("AGND"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let spice = netlist
        .to_spice_with(&SpiceOptions::new().ground_net("/AGND"))
        .unwrap();
    assert_eq!(spice.node("/AGND"), Ok("0"));
}

#[test]
fn test_deck() {
    let deck = spice_netlist(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .with_title("deck")
        .deck()
        .directive(".options reltol=1e-4")
        .control(["op", "print all"]);
    check_golden("deck.cir", &deck);
}

#[test]
fn test_parts_without_spice_model_mix_with_kicad() {
    // The same circuit exports to both formats, and the SPICE node names follow the KiCad net names.
    let circuit = rc_filter_bench(IndependentSource::voltage(1.0));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let spice = netlist.to_spice().unwrap();
    for net in &netlist.nets {
        assert!(spice.node(&net.name).is_ok(), "{}", net.name);
    }
    // The source has no KiCad information.
    assert!(netlist.to_kicad().is_err());
    // The plain filter has both.
    let netlist = rc_filter().build(&()).to_netlist().unwrap();
    assert!(netlist.to_kicad().is_ok());
}

/// A circuit exported to both formats, for comparing the SPICE output with KiCad's
/// (`tools/compare_kicad_cli_netlist.py --spice tests/golden/kicad_pair.net`): node names from
/// labels with characters KiCad replaces, unnamed and unconnected nets, subcircuits with named and
/// automatic instance names, a subcircuit model, and a part excluded from the simulation.
#[test]
fn test_golden_kicad_pair() {
    let mut circuit = CircuitBuilder::new();
    let first = circuit.instantiate_subcircuit(Named("stage1", RcStage));
    let second = circuit.instantiate_subcircuit(RcStage);
    let r_in = circuit.instantiate_part(Named("input", Resistor("100")));
    circuit.label(r_in["1"], NetLabel::local("I/O"));
    // An unnamed net between two parts in the root.
    let r_mid = circuit.instantiate_part(Named("mid", Resistor("220")));
    circuit.connect(r_in["2"], r_mid["1"]);
    circuit.connect(r_mid["2"], first[0]);
    circuit.connect(first[1], second[0]);
    let amp = circuit.instantiate_part(Named("amp", OpAmp));
    circuit.connect(amp["in_p"], second[1]);
    circuit.connect(amp["out"], amp["in_n"]);
    circuit.label(amp["out"], NetLabel::local("a(b) c"));
    circuit.label(amp["vdd"], NetLabel::global("+5V"));
    circuit.label(amp["vss"], NetLabel::global("GND"));
    // An unconnected pin.
    let r_open = circuit.instantiate_part(Named("open", Resistor("1Meg")));
    circuit.connect(r_open["1"], amp["out"]);
    let connector = circuit.instantiate_part(Named(
        "connector",
        CustomPart {
            ref_prefix: "J",
            spice: Some(SpicePartInfo::Excluded),
            ..CustomPart::valid()
        },
    ));
    circuit.connect(connector["1"], amp["out"]);
    circuit.label(connector["2"], NetLabel::global("GND"));

    let netlist = circuit.build(&()).to_netlist().unwrap();
    let mut kicad = Vec::new();
    netlist
        .to_kicad()
        .unwrap()
        .with_source("kicad_pair")
        .write(&mut kicad)
        .unwrap();
    test_parts::check_golden("kicad_pair.net", &String::from_utf8(kicad).unwrap());
    check_golden(
        "kicad_pair.cir",
        &netlist.to_spice().unwrap().with_title("kicad_pair"),
    );
}

#[test]
fn test_unknown_spice_params() {
    use crate::spice::devices::Behavioral;

    let fuse =
        || Behavioral::new(["1", "2"], ["R1 1 2 {rr}", ".param rr=1k"]).with_param("topen", "1");
    // Case-insensitive, defined in the body, and the number of parallel instances.
    for known in ["TOPEN", "rr", "m"] {
        assert_eq!(
            errors_of(fuse().with_spice_params([(known, "2")])),
            [] as [String; 0],
            "{known}"
        );
    }
    let errors = errors_of(fuse().with_spice_params([("topn", "2"), ("rr", "2k")]));
    assert!(
        matches!(errors.as_slice(), [e] if e.ends_with(
            "has no parameter \"topn\" (its parameters are topen, rr)"
        )),
        "{errors:?}"
    );

    let element = |args: &str| SpiceElement::new('X', ["1", "2"], args);
    let errors = |element: SpiceElement| {
        errors_of(CustomPart {
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        })
    };
    let inline = ModelSource::inline(
        "s",
        ".subckt S a b\n+ PARAMS: A=1\n+ B = 2\nR1 a b {A*B}\n.ends",
    );
    assert_eq!(
        errors(element("s PARAMS: a={1 + 1} b=3 c=4").with_model(inline.clone())),
        ["X1: the subcircuit s has no parameter \"c\" (its parameters are A, B)"]
    );
    let none = ModelSource::inline("none", ".subckt none a b\nR1 a b 1k\n.ends");
    assert_eq!(
        errors(element("none x=1 m=2").with_model(none)),
        ["X1: the subcircuit none has no parameter \"x\" (it has none)"]
    );
    // An included library is checked only with its parameters declared.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/models/s.lib");
    let library = element("s c=4").with_model(ModelSource::include(path));
    assert_eq!(errors(library.clone()), [] as [String; 0]);
    assert_eq!(
        errors(library.with_declared_params(["A"])),
        ["X1: the subcircuit s has no parameter \"c\" (its parameters are A)"]
    );
    // Nor is a definition that is not in the models of the element or cannot be read.
    for text in [".subckt other a b\n.ends", ".subckt s a b"] {
        let model = ModelSource::inline("s", text);
        assert_eq!(
            errors(element("s c=4").with_model(model)),
            [] as [String; 0]
        );
    }
    // Other elements have instance parameters of their own.
    assert_eq!(
        errors_of(Resistor("1k").with_spice_params([("tc1", "0.1")])),
        [] as [String; 0]
    );
}

/// A port named `GND` (in any case) must be on the ground, also one made it by an option.
#[test]
fn test_gnd_port_not_grounded() {
    let to_spice = |header: &str, declared: Option<[&str; 2]>, options: &SpiceOptions| {
        let model = match declared {
            Some(_) => ModelSource::include(concat!(env!("CARGO_MANIFEST_DIR"), "/p.lib")),
            None => ModelSource::inline("p", format!("{header}\nR1 in GND 1k\n.ends")),
        };
        let mut element = SpiceElement::new('X', ["1", "2"], "p").with_model(model);
        if let Some(ports) = declared {
            element = element.with_declared_ports(ports);
        }
        let mut circuit = CircuitBuilder::new();
        let part = circuit.instantiate_part(CustomPart {
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        });
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.label(part["2"], NetLabel::global("AGND"));
        circuit.connect(part["1"], r["1"]);
        circuit.label(r["2"], NetLabel::global("GND"));
        let netlist = circuit.build(&()).to_netlist().unwrap();
        match netlist.to_spice_with(options) {
            Ok(_) => vec![],
            Err(errors) => errors.errors.into_iter().map(|e| e.kind).collect(),
        }
    };
    let error = |port: &str| CircuitErrorKind::GndPortNotGrounded {
        ref_name: "X1".into(),
        pin_id: "2".into(),
        net: "AGND".into(),
        subcircuit: "p".into(),
        port: port.into(),
    };
    let default = SpiceOptions::new();
    for (header, port) in [
        (".subckt p in GND", "GND"),
        (".subckt p in gnd", "gnd"),
        (".SUBCKT P in Gnd PARAMS: x=1", "Gnd"),
    ] {
        assert_eq!(to_spice(header, None, &default), [error(port)], "{header}");
        let grounded = SpiceOptions::new().ground_net("AGND");
        assert_eq!(to_spice(header, None, &grounded), [], "{header}");
    }
    assert_eq!(to_spice(".subckt p in ref", None, &default), []);
    assert_eq!(to_spice("", Some(["in", "GND"]), &default), [error("GND")]);
    assert_eq!(to_spice("", Some(["in", "ref"]), &default), []);
}

/// A pin named `GND` can be a port of a behavioral model if it is on the ground.
#[test]
fn test_behavioral_gnd_pin() {
    use crate::spice::devices::Behavioral;

    let errors = |net: &str| {
        let mut circuit = CircuitBuilder::new();
        let fan = circuit.instantiate_part(Behavioral::new(["pwr", "GND"], ["R1 pwr GND 100"]));
        let r = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(fan["pwr"], r["1"]);
        circuit.label(fan["GND"], NetLabel::global(net));
        circuit.label(r["2"], NetLabel::global("GND"));
        match circuit.build(&()).to_netlist().unwrap().to_spice() {
            Ok(spice) => {
                assert_eq!(spice.warnings().len(), 0);
                vec![]
            }
            Err(errors) => errors.errors.into_iter().map(|e| e.kind).collect(),
        }
    };
    assert_eq!(errors("GND"), []);
    let errors = errors("AGND");
    assert!(
        matches!(&errors[..], [CircuitErrorKind::GndPortNotGrounded { pin_id, .. }] if pin_id == "GND"),
        "{errors:?}"
    );
}
