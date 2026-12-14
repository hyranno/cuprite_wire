//! Export and simulation tests of whole circuits.
//!
//! The simulation tests run the `ngspice` program, which the devcontainer provides.

use crate::{
    circuit::{CircuitBuilder, Named},
    error::{CircuitErrorKind, CircuitWarningKind},
    naming::NetLabel,
    parts::{Part, PartExt},
    spice::{
        Ammeter, IndependentSource, ModelSource, Simulator, SpiceElement, SpiceOptions,
        SpicePartInfo, Waveform,
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics, Pull,
        },
        variation::Tolerance,
    },
    test_parts::{
        self, Capacitor, CustomPart, IDEAL_OPAMP, Line, LineDeck, MultiGndIc, OpAmp, RcStage,
        Resistor, deck_of, rc_filter, simulation_error_message, spice_netlist,
    },
};

/// Defines a module per test function, with a test running it on each [`Simulator`]:
/// `cli` ([`Ngspice`]) and, with the `shared-ngspice` feature, `shared` ([`SharedNgspice`]).
/// The backends must give the same results.
///
/// [`SharedNgspice`]: crate::spice::SharedNgspice
macro_rules! on_each_simulator {
    ($($name:ident),* $(,)?) => {$(
        mod $name {
            #[test]
            fn cli() {
                super::$name(&crate::spice::Ngspice::default());
            }

            #[cfg(feature = "shared-ngspice")]
            #[test]
            fn shared() {
                super::$name(&crate::spice::SharedNgspice::default());
            }
        }
    )*};
}
#[cfg(feature = "ibis")]
pub(crate) use on_each_simulator;

on_each_simulator!(
    simulate_ac,
    simulate_transient,
    simulate_operating_point,
    simulate_subcircuit_model,
    simulate_pspice_model,
    simulation_error,
    aborted_transient_error,
    simulate_digital_rc_load,
    simulate_open_drain,
    simulate_uart,
    typed_analyses,
    typed_measurements,
    pwl_cascade,
    typed_operating_point,
    typed_transient_options,
    typed_initial_conditions,
    simulator_settings,
    optran_without_control,
    typed_result_errors,
    typed_ac_probes,
    typed_ac_phase,
    typed_ac_measurements,
    typed_noise,
    noise_input_without_ac,
    simulate_devices,
    simulate_coupled_inductors,
    simulate_instance_params,
    warnings_of_floating_nodes,
    warnings_of_unknown_initial_condition,
    ac_without_source,
);

fn check_golden(name: &str, text: &impl ToString) {
    test_parts::check_golden(name, &text.to_string());
}

/// [`rc_filter`] driven by a voltage source on `IN`.
fn rc_filter_bench(source: IndependentSource) -> CircuitBuilder {
    let mut circuit = rc_filter();
    let v = circuit.instantiate_part(Named("source", source));
    circuit.label(v[IndependentSource::P], NetLabel::local("IN"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    circuit
}

#[test]
fn test_golden_rc_filter() {
    let netlist = spice_netlist(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ))
    .with_title("rc_filter");
    check_golden("rc_filter_bench.cir", &netlist);
    assert_eq!(netlist.node("/OUT"), Some("/OUT"));
    assert_eq!(netlist.node("GND"), Some("0"));
    assert_eq!(netlist.node("/nothing"), None);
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
    assert_eq!(spice.node("/div/MID"), Some("Net-_R1-Pad2_"));
    assert_eq!(spice.node("/TOP"), Some("/IN"));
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
    assert_eq!(spice.node("Net-(X1-~{CS})"), Some("Net-_X1-_CS_"));
    assert_eq!(
        spice.node("Net-(X1-~{SYNC}{slash}~{RESET})"),
        Some("Net-_X1-_SYNC/_RESET_")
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
    assert_eq!(spice.node("AGND"), Some("0"));
    assert_eq!(spice.node("GND"), Some("0"));
    // Not the same net name: converted as usual, and colliding with `AGND` is not reported.
    assert_eq!(spice.node("agnd"), Some("agnd"));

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
    assert_eq!(spice.node("/AGND"), Some("0"));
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

/// The stop times of the transient analyses, in the order they run.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_transient_stops() {
    let deck = || deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    assert_eq!(deck().transient_stops(), []);
    assert_eq!(
        deck().directive(".tran 1u 2m").transient_stops(),
        [Some(2e-3)]
    );
    let with_control = deck()
        .directive(".TRAN 1u 2m 0 1u uic")
        .control(["op", "tran 10n 5u\nTran 1n $stop", "run"])
        .analysis(&crate::spice::analysis::Tran::new(1e-3, 1.5));
    assert_eq!(
        with_control.transient_stops(),
        [Some(5e-6), None, Some(2e-3), Some(1.5)]
    );
    // Without control commands, `optran` is followed by `run`.
    let with_optran = deck()
        .directive(".tran 1u 3m")
        .optran(crate::spice::options::Optran::new(1e-6, 1e-5));
    assert_eq!(with_optran.transient_stops(), [Some(3e-3)]);
}

// Simulations.

/// The -3 dB frequency of the RC filter is 1 / (2 pi R C).
fn simulate_ac(simulator: &dyn Simulator) {
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ))
    .control([
        "ac dec 50 1 100k",
        r#"meas ac f3db WHEN vdb("/OUT")=-3"#,
        r#"wrdata ac.txt vdb("/OUT") vp("/OUT")"#,
    ]);
    let sim = simulator.run(&deck).unwrap();
    let expected = 1.0 / (2.0 * std::f64::consts::PI * 10e3 * 100e-9);
    let f3db = sim.expect_value("f3db");
    assert!(
        (f3db / expected - 1.0).abs() < 0.01,
        "f3db = {f3db}, expected {expected}"
    );
    let table = sim.table("ac.txt").unwrap();
    assert_eq!(
        table.names(),
        ["frequency", r#"vdb("/OUT")"#, r#"vp("/OUT")"#]
    );
    let gain_at_10k = table.interpolate(r#"vdb("/OUT")"#, 10e3).unwrap();
    // One decade above the corner: about -36 dB (20 log10(1 / sqrt(1 + (10k/159)^2))).
    assert!((gain_at_10k + 36.0).abs() < 0.2, "{gain_at_10k}");
}

/// The step response of the RC filter reaches 63.2% after one time constant (1 ms).
fn simulate_transient(simulator: &dyn Simulator) {
    let step = Waveform::Pulse {
        initial: 0.0,
        pulsed: 1.0,
        delay: 0.0,
        rise: 1e-9,
        fall: 1e-9,
        width: 1.0,
        period: 2.0,
    };
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_waveform(step),
    ))
    .control(["tran 10u 5m", r#"wrdata tran.txt v("/OUT")"#]);
    let sim = simulator.run(&deck).unwrap();
    let table = sim.table("tran.txt").unwrap();
    // ngspice writes the header without the quotes: `v(/OUT)`.
    assert_eq!(table.names(), ["time", "v(/OUT)"]);
    let v = table.interpolate(r#"v("/OUT")"#, 1e-3).unwrap();
    assert!((v - 0.632).abs() < 0.005, "v(1ms) = {v}");
}

/// A divider with an ammeter: the operating point gives the node voltage and the current.
fn simulate_operating_point(simulator: &dyn Simulator) {
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(10.0));
    let meter = circuit.instantiate_part(Ammeter);
    let top = circuit.instantiate_part(Resistor("1k"));
    let bottom = circuit.instantiate_part(Resistor("3k"));
    circuit.connect(v[IndependentSource::P], meter[Ammeter::P]);
    circuit.connect(meter[Ammeter::N], top["1"]);
    circuit.connect(top["2"], bottom["1"]);
    circuit.label(bottom["1"], NetLabel::local("MID"));
    circuit.label(bottom["2"], NetLabel::global("GND"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit).control([
        "op",
        r#"let mid = v("/MID")"#,
        "let current = i(VM1)",
        "print mid current",
    ]);
    let sim = simulator.run(&deck).unwrap();
    assert!(
        (sim.expect_value("mid") - 7.5).abs() < 1e-6,
        "{}",
        sim.log()
    );
    assert!(
        (sim.expect_value("current") - 2.5e-3).abs() < 1e-9,
        "{}",
        sim.log()
    );
}

/// A non-inverting amplifier with the op-amp's inline subcircuit model: gain 1 + 9k / 1k.
fn simulate_subcircuit_model(simulator: &dyn Simulator) {
    let mut circuit = CircuitBuilder::new();
    let amp = circuit.instantiate_part(OpAmp);
    let feedback = circuit.instantiate_part(Resistor("9k"));
    let ground = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(amp["out"], feedback["1"]);
    circuit.connect(feedback["2"], amp["in_n"]);
    circuit.connect(amp["in_n"], ground["1"]);
    circuit.label(ground["2"], NetLabel::global("GND"));
    circuit.label(amp["out"], NetLabel::local("OUT"));
    let input = circuit.instantiate_part(IndependentSource::voltage(0.1));
    circuit.connect(input[IndependentSource::P], amp["in_p"]);
    circuit.label(input[IndependentSource::N], NetLabel::global("GND"));
    let supply = circuit.instantiate_part(IndependentSource::voltage(5.0));
    circuit.connect(supply[IndependentSource::P], amp["vdd"]);
    circuit.connect(supply[IndependentSource::N], amp["vss"]);
    circuit.label(supply[IndependentSource::N], NetLabel::global("GND"));

    let deck = deck_of(&circuit).control(["op", r#"let out = v("/OUT")"#, "print out"]);
    let sim = simulator.run(&deck).unwrap();
    let out = sim.expect_value("out");
    assert!((out - 1.0).abs() < 1e-3, "out = {out}");
}

/// A window comparator written for PSpice (`IF` and `&` work only in ngspice's PSpice mode).
const PSPICE_WINDOW: &str = ".SUBCKT WINDOW IN OUT
E1 OUT 0 VALUE = { IF(V(IN) > 1 & V(IN) < 2, 5, 0) }
.ENDS WINDOW
";

/// A model marked as PSpice makes the deck run in ngspice's PSpice mode.
fn simulate_pspice_model(simulator: &dyn Simulator) {
    let deck = |model: ModelSource| {
        let mut circuit = CircuitBuilder::new();
        let window = circuit.instantiate_part(CustomPart {
            value: "custom",
            ref_prefix: "U",
            pin_ids: vec!["in", "out"],
            internal_connections: vec![],
            global_labels: vec![],
            unit_pins: vec![],
            kicad: None,
            spice: Some(SpicePartInfo::element(
                SpiceElement::new('X', ["in", "out"], "WINDOW").with_model(model),
            )),
        });
        let input = circuit.instantiate_part(IndependentSource::voltage(1.5));
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(input[IndependentSource::P], window["in"]);
        circuit.connect(window["out"], load["1"]);
        circuit.label(window["out"], NetLabel::local("OUT"));
        circuit.label(input[IndependentSource::N], NetLabel::global("GND"));
        circuit.label(load["2"], NetLabel::global("GND"));
        deck_of(&circuit).control(["op", r#"let out = v("/OUT")"#, "print out"])
    };
    let pspice = deck(ModelSource::inline("WINDOW", PSPICE_WINDOW).pspice());
    // Inline models need the mode for the whole deck (`a`), not only for included files.
    assert_eq!(pspice.netlist().ngbehavior(), Some("psa"));
    let text = pspice.to_string();
    assert!(
        text.starts_with(".title cuprite_wire\n* requires: set ngbehavior=psa (.spiceinit)\n"),
        "{text}"
    );
    let sim = simulator.run(&pspice).unwrap();
    assert!(
        (sim.expect_value("out") - 5.0).abs() < 1e-6,
        "{}",
        sim.log()
    );
    assert_eq!(
        std::fs::read_to_string(sim.dir().join(".spiceinit")).unwrap(),
        "set ngbehavior=psa\n"
    );

    let ngspice = deck(ModelSource::inline("WINDOW", PSPICE_WINDOW));
    assert_eq!(ngspice.netlist().ngbehavior(), None);
    assert!(!ngspice.to_string().contains("requires"));
    // The default mode does not read the PSpice syntax.
    let error = simulation_error_message(simulator.run(&ngspice).unwrap_err());
    assert!(error.contains("ngspice reported an error"), "{error}");
}

#[test]
fn test_run_dir_always_has_spiceinit() {
    // Without a `.spiceinit` in the run directory, the CLI would read the user's `~/.spiceinit`.
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    assert_eq!(deck.netlist().ngbehavior(), None);
    let dir = crate::spice::simulation::prepare_run_dir(&deck).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join(".spiceinit")).unwrap(),
        "unset ngbehavior\n"
    );
}

/// A deck that ngspice rejects is reported with its log.
fn simulation_error(simulator: &dyn Simulator) {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .control(["op", r#"wrdata x.txt v("/nothing")"#]);
    let error = simulation_error_message(simulator.run(&deck).unwrap_err());
    assert!(error.contains("no such vector"), "{error}");
}

/// A transient analysis that stops in the middle (`Timestep too small`) is an error, although
/// ngspice prints no `Error` line and exits with 0.
fn aborted_transient_error(simulator: &dyn Simulator) {
    // The source switches whenever the output crosses 0.5 V, which ngspice cannot step over.
    let element = SpiceElement::new(
        'B',
        ["1", "2"],
        "V = time < 0.2m ? 0.4 : (v(FB) > 0.5 ? 0 : 1)",
    );
    let mut circuit = CircuitBuilder::new();
    let source = circuit.instantiate_part(CustomPart {
        ref_prefix: "B",
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    });
    let r = circuit.instantiate_part(Resistor("1k"));
    let c = circuit.instantiate_part(test_parts::Capacitor("1n"));
    circuit.connect(source["1"], r["1"]);
    circuit.connect(r["2"], c["1"]);
    circuit.label(c["1"], NetLabel::global("FB"));
    circuit.label(source["2"], NetLabel::global("GND"));
    circuit.label(c["2"], NetLabel::global("GND"));
    let deck = deck_of(&circuit).control(["tran 1u 1m", "wrdata fb.txt v(FB)"]);
    let error = simulation_error_message(simulator.run(&deck).unwrap_err());
    assert!(error.contains("simulation(s) aborted"), "{error}");
}

/// A file no command wrote is reported with its name.
#[test]
fn test_missing_table() {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0))).control(["op"]);
    let error = deck.run().unwrap().table("missing.txt").unwrap_err();
    assert!(
        matches!(&error, crate::spice::SimulationError::Table { file, .. } if file == "missing.txt"),
        "{error}"
    );
    assert!(
        error.to_string().starts_with("cannot read missing.txt: "),
        "{error}"
    );
}

#[test]
fn test_parts_without_spice_model_mix_with_kicad() {
    // The same circuit exports to both formats, and the SPICE node names follow the KiCad net names.
    let circuit = rc_filter_bench(IndependentSource::voltage(1.0));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let spice = netlist.to_spice().unwrap();
    for net in &netlist.nets {
        assert!(spice.node(&net.name).is_some(), "{}", net.name);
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

/// A [`DigitalDriver`] and a [`DigitalLoad`] on the line `/LINE`, simulated for `stop` seconds.
fn simulate_line(
    simulator: &dyn Simulator,
    driver: DigitalDriver,
    load: DigitalLoad,
    step: f64,
    stop: f64,
) -> Line {
    let mut circuit = CircuitBuilder::new();
    let driver = circuit.instantiate_part(driver);
    let load = circuit.instantiate_part(load);
    circuit.connect(driver[DigitalDriver::OUT], load[DigitalLoad::IN]);
    circuit.label(driver[DigitalDriver::OUT], NetLabel::local("LINE"));
    circuit.label(driver[DigitalDriver::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = LineDeck::new(&circuit, step, stop);
    deck.read(&simulator.run(&deck.deck).unwrap())
}

/// A driver with 1 kohm output resistance into 1 nF: the rise follows the time constant (1 us),
/// and the input reads `High` when it crosses 70 % of 3.3 V.
fn simulate_digital_rc_load(simulator: &dyn Simulator) {
    let output = OutputCharacteristics::cmos(3.3).with_resistance(1e3);
    let input = InputCharacteristics::cmos(3.3).with_capacitance(1e-9);
    let sent = DigitalSequence::new(Level::Low).at(1e-6, Level::High);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(output, sent),
        DigitalLoad::new(input.clone()),
        10e-9,
        6e-6,
    );
    let v = line.at(2e-6);
    assert!((v - 3.3 * 0.632).abs() < 0.02, "v(2us) = {v}");
    let read = input.decode(line.time(), line.volts());
    assert_eq!(read.initial(), Level::Low);
    let [(t, Level::High)] = read.events() else {
        panic!("{read:?}");
    };
    // 1 us + ln(1 / 0.3) us
    assert!((t - 2.204e-6).abs() < 10e-9, "{t}");
}

/// An open-drain output with a 10 kohm pull-up and 100 pF: released (`HiZ`) at 1 us, it rises
/// with the time constant of the pull-up (1 us); pulled low again at 5 us, it falls at once.
fn simulate_open_drain(simulator: &dyn Simulator) {
    let output = OutputCharacteristics::cmos(3.3);
    let input = InputCharacteristics::cmos(3.3)
        .with_capacitance(100e-12)
        .with_pull(Pull::up(3.3, 10e3));
    let sent = DigitalSequence::new(Level::Low)
        .at(1e-6, Level::HiZ)
        .at(5e-6, Level::Low);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(output, sent),
        DigitalLoad::new(input.clone()),
        10e-9,
        6e-6,
    );
    let at = |t| line.at(t);
    // Driven low through 50 ohm against the pull-up.
    assert!(
        (at(0.5e-6) - 3.3 * 50.0 / 10_050.0).abs() < 1e-3,
        "{}",
        at(0.5e-6)
    );
    assert!((at(2e-6) - 3.3 * 0.632).abs() < 0.03, "{}", at(2e-6));
    assert!((at(4.9e-6) - 3.3).abs() < 0.1, "{}", at(4.9e-6));
    assert!(at(5.1e-6) < 0.05, "{}", at(5.1e-6));
    let read = input.decode(line.time(), line.volts());
    let [(rise, Level::High), (fall, Level::Low)] = read.events() else {
        panic!("{read:?}");
    };
    assert!((rise - 2.204e-6).abs() < 30e-9, "{rise}");
    assert!((fall - 5e-6).abs() < 20e-9, "{fall}");
}

/// UART frames read back at the middle of each bit.
fn simulate_uart(simulator: &dyn Simulator) {
    let baud = 115_200.0;
    let sent = DigitalSequence::new(Level::High).uart(10e-6, baud, b"cuprite!");
    let input = InputCharacteristics::cmos(3.3);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(OutputCharacteristics::cmos(3.3), sent.clone()),
        DigitalLoad::new(input.clone()),
        100e-9,
        sent.end_time() + 20e-6,
    );
    let read = input.decode(line.time(), line.volts());
    for bit in 0..80 {
        let t = 10e-6 + (bit as f64 + 0.5) / baud;
        assert_eq!(read.level_at(t), sent.level_at(t), "bit {bit}");
    }
    assert_eq!(read.events().len(), sent.events().len());
}

/// A run without an error of ngspice, but with the warnings of nodes without a DC path to ground.
fn warnings_of_floating_nodes(simulator: &dyn Simulator) {
    use crate::{spice::analysis::Op, test_parts::Capacitor};
    // Two capacitors in series, and a current source into a capacitor.
    let mut series = CircuitBuilder::new();
    let v = series.instantiate_part(IndependentSource::voltage(1.0));
    let c1 = series.instantiate_part(Capacitor("1n"));
    let c2 = series.instantiate_part(Capacitor("1n"));
    series.connect(v[IndependentSource::P], c1["1"]);
    series.connect(c1["2"], c2["1"]);
    series.label(c2["1"], NetLabel::local("MID"));
    series.label(c2["2"], NetLabel::global("GND"));
    series.label(v[IndependentSource::N], NetLabel::global("GND"));

    let mut charged = CircuitBuilder::new();
    let i = charged.instantiate_part(IndependentSource::current(1e-3));
    let c = charged.instantiate_part(Capacitor("1u"));
    charged.connect(i[IndependentSource::N], c["1"]);
    charged.label(c["1"], NetLabel::local("MID"));
    charged.label(c["2"], NetLabel::global("GND"));
    charged.label(i[IndependentSource::P], NetLabel::global("GND"));

    for circuit in [series, charged] {
        let deck = deck_of(&circuit);
        let op = Op::new().probe(&deck.voltage("/MID").unwrap());
        let sim = simulator.run(&deck.analysis(&op)).unwrap();
        let about_node = |w: &&String| w.to_ascii_lowercase().contains("/mid");
        let warnings = sim.warnings();
        assert_eq!(
            warnings.iter().filter(about_node).count(),
            1,
            "{warnings:?}"
        );
    }

    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let op = Op::new().probe(&deck.voltage("/OUT").unwrap());
    let sim = simulator.run(&deck.analysis(&op)).unwrap();
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());
}

/// ngspice ignores a `.ic` directive on an unknown node, with a warning.
fn warnings_of_unknown_initial_condition(simulator: &dyn Simulator) {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .directive(".ic v(nosuch)=1")
        .control(["tran 10u 1m"]);
    let sim = simulator.run(&deck).unwrap();
    let [warning] = sim.warnings() else {
        panic!("{:?}", sim.warnings());
    };
    assert!(warning.contains("nosuch"), "{warning}");
    assert!(warning.contains(".ic v(nosuch)=1"), "{warning}");
}

/// Without a source with an AC value ngspice gives 0 everywhere; the measurements say why.
fn ac_without_source(simulator: &dyn Simulator) {
    use crate::spice::analysis::Ac;
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let (input, out) = (deck.voltage("/IN").unwrap(), deck.voltage("/OUT").unwrap());
    let ac = Ac::decade(5, 10.0, 1e3).probes([input.clone(), out.clone()]);
    let sim = simulator.run(&deck.analysis(&ac)).unwrap();
    let result = sim.result(&ac).unwrap();
    assert!(result.get(&out).unwrap().iter().all(|v| v.norm() == 0.0));
    for response in [result.response(&out), result.transfer(&out, &input)] {
        let error = response.unwrap_err().to_string();
        assert!(error.contains("with_ac"), "{error}");
    }
}

/// The shared library gives the same table and printed values as the CLI, and its run directory
/// holds both forms of the deck.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_shared_library_matches_cli() {
    use crate::spice::{Ngspice, SharedNgspice};
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0))).control([
        "op",
        r#"print v("/OUT")"#,
        "tran 10u 2m uic",
        r#"wrdata tran.txt v("/OUT")"#,
        r#"meas tran half WHEN v("/OUT")=0.5"#,
    ]);
    let cli = Ngspice::default().run(&deck).unwrap();
    let shared = SharedNgspice::default().run(&deck).unwrap();
    assert_eq!(
        shared.table("tran.txt").unwrap(),
        cli.table("tran.txt").unwrap()
    );
    assert_eq!(shared.value("half"), cli.value("half"));
    assert!(shared.value("half").is_some(), "{}", shared.log());
    assert_eq!(shared.value("v(/out)"), Some(1.0), "{}", shared.log());
    assert_eq!(
        std::fs::read_to_string(shared.dir().join("deck.cir")).unwrap(),
        deck.to_string()
    );
    let library_deck = std::fs::read_to_string(shared.dir().join("shared.cir")).unwrap();
    let tran = shared.dir().join("tran.txt");
    assert!(
        library_deck.contains(&format!(
            r#"wrdata {} v("/OUT")"#,
            crate::spice::spice_path(&tran)
        )),
        "{library_deck}"
    );
    assert!(!library_deck.contains("quit"), "{library_deck}");
}

/// A deck without a control block runs the analyses of its dot directives in both backends.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_shared_library_runs_dot_analyses() {
    use crate::spice::{Ngspice, SharedNgspice};
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .directive(".tran 10u 2m uic")
        .directive(".meas tran half WHEN v(/OUT)=0.5");
    let cli = Ngspice::default().run(&deck).unwrap();
    let shared = SharedNgspice::default().run(&deck).unwrap();
    assert!(cli.value("half").is_some(), "{}", cli.log());
    assert_eq!(shared.value("half"), cli.value("half"), "{}", shared.log());
}

/// `write` without a file writes `rawspice.raw` in the run directory, not in the working
/// directory of the process.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_shared_library_writes_default_raw_file() {
    use crate::spice::SharedNgspice;
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0))).control(["op", "write"]);
    let shared = SharedNgspice::default().run(&deck).unwrap();
    assert!(
        shared.dir().join("rawspice.raw").is_file(),
        "{}",
        shared.log()
    );
}

/// A measurement whose name starts with `error` is a value, not an error of ngspice.
#[test]
fn test_measurement_named_error() {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .control(["tran 10u 2m uic", r#"meas tran error_max MAX v("/OUT")"#]);
    let sim = deck.run().unwrap();
    assert!((sim.expect_value("error_max") - 1.0).abs() < 0.2);
}

/// After an error ngspice cannot recover from (a syntax error in an expression), the library is
/// loaded again and the next run succeeds.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_shared_library_recovers() {
    use crate::spice::SharedNgspice;
    let simulator = SharedNgspice::default();
    let deck = |args: &str| {
        let mut circuit = CircuitBuilder::new();
        let element = SpiceElement::new('B', ["1", "2"], args);
        let source = circuit.instantiate_part(CustomPart {
            ref_prefix: "B",
            spice: Some(SpicePartInfo::element(element)),
            ..CustomPart::valid()
        });
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(source["1"], load["1"]);
        circuit.label(source["1"], NetLabel::local("OUT"));
        circuit.label(source["2"], NetLabel::global("GND"));
        circuit.label(load["2"], NetLabel::global("GND"));
        deck_of(&circuit).control(["op", r#"let out = v("/OUT")"#, "print out"])
    };
    let error = simulation_error_message(simulator.run(&deck("V = { 1 + * 2 }")).unwrap_err());
    assert!(error.contains("cannot recover"), "{error}");
    let sim = simulator.run(&deck("V = { 1 + 2 }")).unwrap();
    assert_eq!(sim.expect_value("out"), 3.0);
}

/// A driver whose `gnd` is 1 V above the ground drives relative to it.
#[test]
fn test_digital_driver_reference() {
    let mut circuit = CircuitBuilder::new();
    let sequence = DigitalSequence::new(Level::Low).at(1e-6, Level::High);
    let driver = circuit.instantiate_part(DigitalDriver::new(
        OutputCharacteristics::cmos(3.3),
        sequence,
    ));
    let load = circuit.instantiate_part(Resistor("1meg"));
    let offset = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.connect(driver[DigitalDriver::OUT], load["1"]);
    circuit.label(driver[DigitalDriver::OUT], NetLabel::local("LINE"));
    circuit.label(driver[DigitalDriver::GND], NetLabel::local("VSS"));
    circuit.label(load["2"], NetLabel::local("VSS"));
    circuit.label(offset[IndependentSource::P], NetLabel::local("VSS"));
    circuit.label(offset[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit).control([
        "tran 10n 2u",
        r#"let low = v("/LINE")[1]"#,
        r#"let high = v("/LINE")[length(time) - 1]"#,
        "print low high",
    ]);
    let sim = deck.run().unwrap();
    assert!(
        (sim.expect_value("low") - 1.0).abs() < 1e-3,
        "{}",
        sim.log()
    );
    assert!(
        (sim.expect_value("high") - 4.3).abs() < 1e-3,
        "{}",
        sim.log()
    );
}

/// The measurements of [`crate::spice::measure`] on the RC filter (tau = 1 ms) driven by a pulse
/// from 1 ms to 6 ms, against the solution: the edges between 10 % and 90 % take ln 9 tau, 50 % is
/// reached ln 2 tau after the input, and the capacitor takes the charge C (1 - exp(-5)).
fn typed_measurements(simulator: &dyn Simulator) {
    use crate::spice::{
        analysis::{Dc, Tran},
        measure::{Levels, Threshold},
    };
    let tau = 1e-3;
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_waveform(Waveform::Pulse {
            initial: 0.0,
            pulsed: 1.0,
            delay: 1e-3,
            rise: 1e-9,
            fall: 1e-9,
            width: 5e-3,
            period: 1.0,
        }),
    ));
    let (input, out) = (deck.voltage("/IN").unwrap(), deck.voltage("/OUT").unwrap());
    let current = deck.current("V1").unwrap();
    let tran = Tran::new(10e-6, 12e-3).probes([input.clone(), out.clone(), current.clone()]);
    // Sweeping down: the scale decreases.
    let dc = Dc::new(&deck.source("V1").unwrap(), 1.0, 0.0, -0.5).probe(&out);
    let sim = simulator.run(&deck.analysis(&tran).analysis(&dc)).unwrap();
    let result = sim.result(&tran).unwrap();
    let near = |what: &str, actual: Option<f64>, expected: f64| {
        let actual = actual.unwrap_or_else(|| panic!("{what}: none"));
        assert!(
            (actual - expected).abs() < expected.abs() * 0.01,
            "{what}: {actual}, expected {expected}"
        );
    };

    let signal = result.signal(&out).unwrap();
    let edges = Levels::absolute(0.1, 0.9);
    near("rise", signal.rise_time(edges), 9f64.ln() * tau);
    near("fall", signal.fall_time(edges), 9f64.ln() * tau);
    let delay = result.signal(&input).unwrap().delay(
        Threshold::rising(0.5),
        &signal,
        Threshold::rising(0.5),
    );
    near("delay", delay, 2f64.ln() * tau);
    let pulse = signal.window(1e-3..6e-3).unwrap();
    let settled = 1.0 - (-5.0f64).exp();
    near("final", Some(pulse.final_value()), settled);
    near("max", Some(signal.max().value), settled);
    near("max at", Some(signal.max().at), 6e-3);
    // Within 1 % of 1 V after ln 100 tau.
    near(
        "settling",
        pulse.settling_time(1.0, 0.01),
        100f64.ln() * tau,
    );
    assert_eq!(pulse.overshoot(1.0), Some(0.0));
    // The current flows out of the source's positive pin, so its charge is negative.
    let charge = result
        .signal(&current)
        .unwrap()
        .window(1e-3..6e-3)
        .unwrap()
        .integral();
    near("charge", Some(charge), -100e-9 * settled);

    let Err(crate::spice::SimulationError::Analysis(reason)) =
        sim.result(&dc).unwrap().signal(&out)
    else {
        panic!("a decreasing scale is measured");
    };
    assert!(reason.contains("decreases from 1 to 0.5"), "{reason}");
}

/// The thermal noise of the RC filter: √(4kTR) at the input at any temperature, and kT/C at the
/// output over the whole band, as ngspice integrates it.
fn typed_noise(simulator: &dyn Simulator) {
    use crate::spice::analysis::Noise;
    const BOLTZMANN: f64 = 1.380649e-23;
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ))
    .temperature(125.0);
    let out = deck.voltage("/OUT").unwrap();
    let source = deck.source("V1").unwrap();
    let noise = Noise::decade(&out, &source, 20, 0.01, 100e6);
    // Across the resistor: the noise of the output, the other way around.
    let across = Noise::linear(
        &deck.voltage_between("/IN", "/OUT").unwrap(),
        &source,
        3,
        1.0,
        3.0,
    );
    let deck = deck
        .analysis(&noise)
        .control(["setplot next", "print onoise_total"])
        .analysis(&across);
    let sim = simulator.run(&deck).unwrap();
    let result = sim.result(&noise).unwrap();
    let kt = BOLTZMANN * (125.0 + 273.15);
    let near = |what: &str, actual: f64, expected: f64, tolerance: f64| {
        assert!(
            ((actual - expected) / expected).abs() < tolerance,
            "{what}: {actual}, expected {expected}"
        );
    };
    let resistor = (4.0 * kt * 10e3).sqrt();
    for (f, density) in result.frequency().iter().zip(result.input_density()) {
        near(&format!("input at {f} Hz"), *density, resistor, 1e-4);
    }
    // Low-pass at 1 / (2π RC) = 159 Hz.
    let corner = 1.0 / (std::f64::consts::TAU * 1e-3);
    let at = |f: f64| resistor / (1.0 + (f / corner).powi(2)).sqrt();
    near(
        "output at 1 kHz",
        result.output_density_at(1e3).unwrap(),
        at(1e3),
        1e-3,
    );
    let total = result.integrated_output(..).unwrap();
    near("kT/C", total, (kt / 100e-9).sqrt(), 1e-3);
    near(
        "onoise_total",
        total,
        sim.expect_value("onoise_total"),
        1e-6,
    );
    // Below the corner, the noise is nearly white.
    near(
        "band",
        result.integrated_output(1.0..10.0).unwrap(),
        resistor * 3.0,
        1e-3,
    );

    let across = sim.result(&across).unwrap();
    near("across", across.output_density()[0], at(1.0), 1e-4);
}

/// The input source of a noise analysis needs an AC value.
fn noise_input_without_ac(simulator: &dyn Simulator) {
    use crate::spice::analysis::Noise;
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(0.0)));
    let noise = Noise::decade(
        &deck.voltage("/OUT").unwrap(),
        &deck.source("V1").unwrap(),
        1,
        1.0,
        10.0,
    );
    let error = simulation_error_message(simulator.run(&deck.analysis(&noise)).unwrap_err());
    assert!(error.contains("has no AC value"), "{error}");
}

/// Typed analyses mixed with string commands in one deck, read without file or column names.
fn typed_analyses(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Ac, Dc, Tran};
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0)
            .with_ac(1.0)
            .with_waveform(Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: 0.0,
                rise: 1e-9,
                fall: 1e-9,
                width: 1.0,
                period: 2.0,
            }),
    ));
    let out = deck.voltage("/OUT").unwrap();
    let across = deck.voltage_between("/IN", "/OUT").unwrap();
    let current = deck.current("V1").unwrap();
    let tran = Tran::new(10e-6, 5e-3).probes([out.clone(), across.clone(), current.clone()]);
    let ac = Ac::decade(50, 1.0, 100e3).probes([out.clone(), current.clone()]);
    let dc = Dc::new(&deck.source("V1").unwrap(), 0.0, 2.0, 0.5).probe(&out);
    let deck = deck
        .analysis(&tran)
        .analysis(&ac)
        // `meas ... WHEN` takes a vector or `vdb(<node>)`, not an expression like `db(v(...))`.
        .control([r#"meas ac f3db WHEN vdb("/OUT")=-3"#])
        .analysis(&dc);
    let sim = simulator.run(&deck).unwrap();

    let t = sim.result(&tran).unwrap();
    let v = t.interpolate(&out, 1e-3).unwrap().unwrap();
    assert!((v - 0.632).abs() < 0.01, "{v}");
    let vr = t.interpolate(&across, 1e-3).unwrap().unwrap();
    assert!((v + vr - 1.0).abs() < 1e-3, "{v} + {vr}");
    let i = t.interpolate(&current, 1e-3).unwrap().unwrap();
    // The current flows out of the positive pin of the source: -(1 - v) / 10k.
    assert!((i + (1.0 - v) / 10e3).abs() < 1e-6, "{i}");

    let a = sim.result(&ac).unwrap();
    let index = a.frequency().iter().position(|&f| f >= 10e3).unwrap();
    let gain = a.get(&out).unwrap()[index].db();
    assert!((gain + 36.0).abs() < 0.2, "{gain}");
    assert!(a.get(&across).is_err());
    let f3db = sim.expect_value("f3db");
    assert!((f3db - 159.15).abs() < 2.0, "{f3db}");

    let d = sim.result(&dc).unwrap();
    assert_eq!(d.scale(), [0.0, 0.5, 1.0, 1.5, 2.0]);
    assert_eq!(d.get(&out).unwrap(), d.scale());

    // An analysis of another deck.
    assert!(matches!(
        sim.result(&Tran::new(10e-6, 5e-3).probe(&out)),
        Err(crate::spice::SimulationError::Analysis(_))
    ));
}

/// The result of one deck drives a source of another as a simplified PWL waveform.
fn pwl_cascade(simulator: &dyn Simulator) {
    use crate::spice::analysis::Tran;
    let pulse = Waveform::Pulse {
        initial: 0.0,
        pulsed: 1.0,
        delay: 0.2e-3,
        rise: 1e-6,
        fall: 1e-6,
        width: 1e-3,
        period: 2e-3,
    };
    let upstream = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_waveform(pulse),
    ));
    let up_out = upstream.voltage("/OUT").unwrap();
    let up_tran = Tran::new(1e-6, 4e-3).probe(&up_out);
    let up = simulator
        .run(&upstream.analysis(&up_tran))
        .unwrap()
        .result(&up_tran)
        .unwrap();
    let tolerance = 1e-3;
    let pwl = up.pwl(&up_out, tolerance).unwrap();
    let Waveform::Pwl(points) = &pwl else {
        unreachable!()
    };
    assert!(
        points.len() * 10 < up.scale().len(),
        "{} of {}",
        points.len(),
        up.scale().len()
    );

    let downstream = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_waveform(pwl.clone()),
    ));
    let down_in = downstream.voltage("/IN").unwrap();
    let down_tran = Tran::new(1e-6, 4e-3).probe(&down_in);
    let down = simulator
        .run(&downstream.analysis(&down_tran))
        .unwrap()
        .result(&down_tran)
        .unwrap();
    for (&t, &v) in up.scale().iter().zip(up.get(&up_out).unwrap()) {
        let driven = down.interpolate(&down_in, t).unwrap().unwrap();
        // The tolerance, and the interpolation between the time points of the second deck.
        assert!((driven - v).abs() < 2.0 * tolerance, "{t}: {driven} vs {v}");
    }
}

fn typed_operating_point(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Op, ProbeError};
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(Named("vin", IndependentSource::voltage(10.0)));
    let meter = circuit.instantiate_part(Ammeter);
    let top = circuit.instantiate_part(Resistor("1k"));
    let bottom = circuit.instantiate_part(Resistor("3k"));
    circuit.connect(v[IndependentSource::P], meter[Ammeter::P]);
    circuit.connect(meter[Ammeter::N], top["1"]);
    circuit.connect(top["2"], bottom["1"]);
    circuit.label(bottom["1"], NetLabel::local("MID"));
    circuit.label(bottom["2"], NetLabel::global("GND"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let mid = deck.voltage("/MID").unwrap();
    let current = deck.current("vm1").unwrap();
    assert_eq!(current.expression(), "i(VM1)");
    assert_eq!(deck.voltage("GND"), Err(ProbeError::Ground("GND".into())));
    assert_eq!(
        deck.voltage("/NONE"),
        Err(ProbeError::UnknownNet("/NONE".into()))
    );
    let candidates = vec![
        ("V1".to_string(), "/vin".to_string()),
        ("VM1".to_string(), "/VM#1".to_string()),
    ];
    assert_eq!(
        deck.current("R1"),
        Err(ProbeError::UnknownVoltageSource {
            name: "R1".into(),
            candidates: candidates.clone(),
        })
    );
    assert_eq!(
        deck.current("/R#1").unwrap_err().to_string(),
        "no voltage source named \"/R#1\" (give the element name, e.g. `V1`, or the instance \
         path, e.g. `/sub/vin`); the voltage sources are V1 (/vin), VM1 (/VM#1)"
    );
    assert_eq!(deck.current("/vin").unwrap().expression(), "i(V1)");
    assert_eq!(deck.current("/VM#1").unwrap(), current);
    assert_eq!(deck.source("v1").unwrap().element(), "V1");
    assert_eq!(deck.source("/vin").unwrap().element(), "V1");
    assert_eq!(
        deck.source("R1"),
        Err(ProbeError::UnknownSource {
            name: "R1".into(),
            candidates,
        })
    );
    let ground = deck.voltage_between("GND", "/MID").unwrap();
    assert_eq!(ground.expression(), r#"(-v("/MID"))"#);
    let op = Op::new().probes([mid.clone(), current.clone(), ground.clone()]);
    let sim = simulator.run(&deck.analysis(&op)).unwrap();
    let result = sim.result(&op).unwrap();
    assert!((result.get(&mid).unwrap() - 7.5).abs() < 1e-6);
    assert!((result.get(&current).unwrap() - 2.5e-3).abs() < 1e-9);
    assert!((result.get(&ground).unwrap() + 7.5).abs() < 1e-6);
}

#[test]
#[should_panic(expected = "the deck already has the analysis tran 1e-5 0.001")]
fn test_analysis_added_twice() {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let out = deck.voltage("/OUT").unwrap();
    let tran = crate::spice::analysis::Tran::new(10e-6, 1e-3).probe(&out);
    let _ = deck.analysis(&tran).analysis(&tran);
}

/// `with_uic` starts from the discharged capacitor instead of the operating point, `with_start`
/// records from its time on, and `with_max_step` makes ngspice take more points.
/// `.ic` and `.nodeset` on a net checked like a probe: the capacitor of an RC filter driven by 0 V
/// starts at 2 V and discharges.
fn typed_initial_conditions(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Op, ProbeError, Tran};
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(0.0)));
    assert_eq!(
        deck.clone().initial_condition("/NONE", 1.0).unwrap_err(),
        ProbeError::UnknownNet("/NONE".into())
    );
    assert_eq!(
        deck.clone().nodeset("GND", 1.0).unwrap_err(),
        ProbeError::Ground("GND".into())
    );
    let out = deck.voltage("/OUT").unwrap();
    let uic = Tran::new(10e-6, 2e-3).with_uic().probe(&out);
    let op = Op::new().probe(&out);
    let deck = deck
        .initial_condition("/OUT", 2.0)
        .unwrap()
        .nodeset("/OUT", 1.5)
        .unwrap();
    assert!(
        deck.to_string()
            .contains(".ic v(\"/OUT\")=2\n.nodeset v(\"/OUT\")=1.5\n"),
        "{deck}"
    );
    let sim = simulator.run(&deck.analysis(&uic).analysis(&op)).unwrap();
    let uic = sim.result(&uic).unwrap();
    let v0 = uic.get(&out).unwrap()[0];
    assert!((v0 - 2.0).abs() < 1e-3, "{v0}");
    // tau = 10k * 100n = 1 ms
    let v = uic.interpolate(&out, 1e-3).unwrap().unwrap();
    assert!((v - 2.0 * (-1.0f64).exp()).abs() < 0.02, "{v}");
    // The node set is only a guess: the operating point is 0 V.
    let v = sim.result(&op).unwrap().get(&out).unwrap();
    assert!(v.abs() < 1e-6, "{v}");
}

/// `.temp`, `.options` and `optran`, whose effects the log reports.
fn simulator_settings(simulator: &dyn Simulator) {
    use crate::spice::{
        analysis::Op,
        options::{Method, Optran, SimOptions},
    };
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let out = deck.voltage("/OUT").unwrap();
    let op = Op::new().probe(&out);
    let deck = deck
        .temperature(125.0)
        .options(SimOptions::new().method(Method::Gear).reltol(1e-4))
        .options(SimOptions::new())
        .optran(Optran::new(1e-6, 10e-3).ramp(1e-3))
        .analysis(&op);
    let text = deck.to_string();
    assert!(
        text.contains(".temp 125\n.options method=gear reltol=1e-4\n.control\n"),
        "{text}"
    );
    assert!(
        text.contains("set wr_vecnames\noptran 0 0 0 1e-6 0.01 0.001\nop\n"),
        "{text}"
    );
    let sim = simulator.run(&deck).unwrap();
    assert!(sim.log().contains("TEMP = 125.0"), "{}", sim.log());
    assert!(sim.log().contains("Transient op started"), "{}", sim.log());
    // The operating point is the end of the transient analysis: the capacitor (tau = 1 ms) has
    // settled after 9 ms (it would be at 0.1 V after 0.1 ms).
    let v = sim.result(&op).unwrap().get(&out).unwrap();
    assert!((v - 1.0).abs() < 1e-3, "{v}");
}

/// Without control commands, `optran` is followed by `run`, which runs the analyses of the
/// directives.
fn optran_without_control(simulator: &dyn Simulator) {
    use crate::spice::options::Optran;
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .directive(".op")
        .optran(Optran::new(1e-6, 100e-6));
    assert!(
        deck.to_string().contains("optran 0 0 0 1e-6 1e-4 0\nrun\n"),
        "{deck}"
    );
    let sim = simulator.run(&deck).unwrap();
    assert!(sim.log().contains("Transient op started"), "{}", sim.log());
}

fn typed_transient_options(simulator: &dyn Simulator) {
    use crate::spice::analysis::Tran;
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let out = deck.voltage("/OUT").unwrap();
    let from_op = Tran::new(10e-6, 2e-3).probe(&out);
    let uic = Tran::new(10e-6, 2e-3).with_uic().probe(&out);
    let late = Tran::new(10e-6, 2e-3)
        .with_start(1e-3)
        .with_uic()
        .probe(&out);
    let fine = Tran::new(10e-6, 2e-3)
        .with_max_step(1e-6)
        .with_uic()
        .probe(&out);
    let sim = simulator
        .run(
            &deck
                .analysis(&from_op)
                .analysis(&uic)
                .analysis(&late)
                .analysis(&fine),
        )
        .unwrap();

    let from_op = sim.result(&from_op).unwrap();
    assert!(
        from_op
            .get(&out)
            .unwrap()
            .iter()
            .all(|v| (v - 1.0).abs() < 1e-6)
    );
    let uic = sim.result(&uic).unwrap();
    // The capacitor starts discharged (ngspice gives 1e-4 V at the first point).
    let v0 = uic.get(&out).unwrap()[0];
    assert!(v0.abs() < 1e-3, "{v0}");
    let v = uic.interpolate(&out, 1e-3).unwrap().unwrap();
    assert!((v - 0.632).abs() < 0.01, "{v}");

    let late = sim.result(&late).unwrap();
    let first = late.scale()[0];
    assert!((1e-3..1.01e-3).contains(&first), "{first}");
    let v = late.interpolate(&out, 1.5e-3).unwrap().unwrap();
    assert!((v - 0.777).abs() < 0.01, "{v}");

    let fine = sim.result(&fine).unwrap();
    assert!(
        fine.scale().len() > 2 * uic.scale().len(),
        "{} points for {}",
        fine.scale().len(),
        uic.scale().len()
    );
    assert!(fine.scale().windows(2).all(|t| t[1] - t[0] <= 1.000_001e-6));
}

#[test]
fn test_transient_command() {
    use crate::spice::analysis::{AnalysisCommand, Tran};
    let tran = Tran::new(10e-6, 2e-3);
    assert_eq!(tran.command(), "tran 1e-5 0.002");
    assert_eq!(tran.clone().with_uic().command(), "tran 1e-5 0.002 uic");
    assert_eq!(
        tran.clone().with_start(1e-3).command(),
        "tran 1e-5 0.002 0.001"
    );
    assert_eq!(
        tran.clone().with_max_step(1e-6).with_uic().command(),
        "tran 1e-5 0.002 0 1e-6 uic"
    );
    assert_eq!(
        tran.clone().with_max_step(1e-6).with_start(1e-3).command(),
        "tran 1e-5 0.002 0.001 1e-6"
    );
    // A changed analysis is another analysis.
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0))).analysis(&tran);
    assert!(deck.analyses().contains(&tran));
    assert!(!deck.analyses().contains(&tran.clone().with_uic()));
}

/// The errors reading a typed result: an analysis without probes, a probe the analysis does not
/// record, and an output file overwritten with other columns.
fn typed_result_errors(simulator: &dyn Simulator) {
    use crate::spice::{
        SimulationError,
        analysis::{Dc, Op, Tran},
    };
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let out = deck.voltage("/OUT").unwrap();
    let input = deck.voltage("/IN").unwrap();
    let bare = Op::new();
    let op = Op::new().probe(&out);
    let dc = Dc::new(&deck.source("V1").unwrap(), 0.0, 1.0, 0.5).probe(&out);
    let tran = Tran::new(10e-6, 1e-3).probe(&out);
    let deck = deck
        .analysis(&bare)
        .analysis(&op)
        .analysis(&dc)
        .analysis(&tran)
        // Overwrites the output of `tran` with two probes.
        .control([format!("wrdata analysis4.txt {out} {input}")]);
    let sim = simulator.run(&deck).unwrap();

    let message = |error: SimulationError| error.to_string();
    assert_eq!(
        message(sim.result(&bare).unwrap_err()),
        "cannot read the result of op: the analysis has no probes"
    );
    let op = sim.result(&op).unwrap();
    assert!((op.get(&out).unwrap() - 1.0).abs() < 1e-6);
    assert_eq!(
        message(op.get(&input).unwrap_err()),
        r#"cannot read the result of the analysis: v("/IN") is not one of its probes"#
    );
    let dc = sim.result(&dc).unwrap();
    assert!(matches!(dc.get(&input), Err(SimulationError::Analysis(_))));
    assert!(matches!(
        dc.interpolate(&input, 0.5),
        Err(SimulationError::Analysis(_))
    ));
    assert_eq!(dc.interpolate(&out, 0.25).unwrap(), Some(0.25));
    assert_eq!(dc.interpolate(&out, 2.0).unwrap(), None);
    match sim.result(&tran) {
        Err(SimulationError::Table { file, reason }) => {
            assert_eq!(file, "analysis4.txt");
            assert_eq!(reason, "3 columns for 2 (the scale and the probes)");
        }
        other => panic!("{other:?}"),
    }
}

/// The values of the voltage across the resistor and the current of the source in an AC analysis,
/// and the phase in degrees.
fn typed_ac_probes(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Ac, Complex};
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ));
    let out = deck.voltage("/OUT").unwrap();
    let across = deck.voltage_between("/IN", "/OUT").unwrap();
    let current = deck.current("V1").unwrap();
    let ac = Ac::decade(10, 10.0, 10e3).probes([out.clone(), across.clone(), current.clone()]);
    let sim = simulator.run(&deck.analysis(&ac)).unwrap();
    let a = sim.result(&ac).unwrap();
    assert_eq!(a.frequency().len(), 31);
    // `wrdata` writes 9 significant digits.
    let close = |x: Complex, y: Complex| (x.re - y.re).hypot(x.im - y.im) < 1e-8 * y.norm();
    for (i, &f) in a.frequency().iter().enumerate() {
        // H = 1 / (1 + jωRC) with RC = 1 ms.
        let wrc = std::f64::consts::TAU * f * 1e-3;
        let denominator = 1.0 + wrc * wrc;
        let expected = Complex {
            re: 1.0 / denominator,
            im: -wrc / denominator,
        };
        let v = a.get(&out).unwrap()[i];
        assert!(close(v, expected), "{f}: {v:?} for {expected:?}");
        let vr = a.get(&across).unwrap()[i];
        assert!(close(
            Complex {
                re: v.re + vr.re,
                im: v.im + vr.im
            },
            Complex { re: 1.0, im: 0.0 }
        ));
        // The current flows out of the positive pin of the source: -vr / 10k.
        let current = a.get(&current).unwrap()[i];
        let expected = Complex {
            re: -vr.re / 10e3,
            im: -vr.im / 10e3,
        };
        assert!(
            close(current, expected),
            "{f}: {current:?} for {expected:?}"
        );
        assert!((v.phase_degrees() + wrc.atan().to_degrees()).abs() < 1e-6);
    }
}

/// The phases and the group delay of three RC stages (whose phase goes down to -3π/2) match
/// `vp()`, `cph()` and `group_delay()` of ngspice.
fn typed_ac_phase(simulator: &dyn Simulator) {
    use crate::spice::analysis::Ac;
    let mut circuit = CircuitBuilder::new();
    let stages =
        ["s1", "s2", "s3"].map(|name| circuit.instantiate_subcircuit(Named(name, RcStage)));
    circuit.connect(stages[0][1], stages[1][0]);
    circuit.connect(stages[1][1], stages[2][0]);
    let v = circuit.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
    circuit.connect(v[IndependentSource::P], stages[0][0]);
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let out = deck.voltage("/s3/OUT").unwrap();
    let ac = Ac::decade(50, 1.0, 100e3).probe(&out);
    let deck = deck.analysis(&ac).control([format!(
        r#"wrdata ngspice_phase.txt vp("/s3/OUT") cph({out}) group_delay({out})"#
    )]);
    let sim = simulator.run(&deck).unwrap();
    let a = sim.result(&ac).unwrap();
    let table = sim.table("ngspice_phase.txt").unwrap();
    let column = |i: usize| table.column(&table.names()[i]).unwrap();
    assert_eq!(column(0), a.frequency());

    let values = a.get(&out).unwrap();
    for (value, vp) in values.iter().zip(column(1)) {
        assert!((value.phase() - vp).abs() < 1e-6, "{value:?}: {vp}");
    }
    let phase = a.continuous_phase(&out).unwrap();
    for (phase, cph) in phase.iter().zip(column(2)) {
        assert!((phase - cph).abs() < 1e-6, "{phase}: {cph}");
    }
    let last = *phase.last().unwrap();
    assert!(last < -std::f64::consts::PI, "{last}");

    // The group delay goes from 6 ms (RC of 1 ms each: R1C1 + R2C2 + R3C3 + R1C2 + R1C3 + R2C3)
    // down to nearly 0 as the phase settles at -3π/2.
    let delay = a.group_delay(&out).unwrap();
    assert!((delay[0] - 6e-3).abs() < 1e-5, "{}", delay[0]);
    assert!(
        delay.last().unwrap().abs() < 1e-7,
        "{}",
        delay.last().unwrap()
    );
    // ngspice differs at the ends, where it takes a difference of lower order.
    let n = delay.len();
    for (i, (delay, ngspice)) in delay.iter().zip(column(3)).enumerate().take(n - 1).skip(1) {
        assert!(
            (delay - ngspice).abs() < 1e-2 * ngspice.abs() + 1e-9,
            "{}: {delay} for {ngspice}",
            a.frequency()[i]
        );
    }
}

/// The probes that cannot be made.
#[test]
fn test_probe_errors() {
    use crate::spice::analysis::ProbeError;
    let mut circuit = rc_filter_bench(IndependentSource::voltage(1.0));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.label(r["1"], NetLabel::local("a$b"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    assert_eq!(
        deck.voltage_between("GND", "GND"),
        Err(ProbeError::Ground("GND".into()))
    );
    assert_eq!(
        deck.voltage_between("/OUT", "/NONE"),
        Err(ProbeError::UnknownNet("/NONE".into()))
    );
    assert_eq!(
        deck.voltage_between("/NONE", "GND"),
        Err(ProbeError::UnknownNet("/NONE".into()))
    );
    assert_eq!(
        deck.voltage_between("/IN", "/OUT").unwrap().expression(),
        r#"v("/IN")-v("/OUT")"#
    );
    let unsupported = ProbeError::UnsupportedNode {
        net: "/a$b".into(),
        node: "/a$b".into(),
    };
    assert_eq!(deck.voltage("/a$b"), Err(unsupported.clone()));
    assert_eq!(deck.voltage_between("/OUT", "/a$b"), Err(unsupported));
}

/// `.save none` keeps one point per vector (the library's way to run long co-simulations in
/// bounded memory), and does not carry over to the next run: ngspice never clears it, but the
/// library is unloaded after each run.
#[cfg(feature = "shared-ngspice")]
#[test]
fn test_shared_library_save_none() {
    use crate::spice::SharedNgspice;
    let simulator = SharedNgspice::default();
    let bench = || deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let none = bench().directive(".save none").control([
        "tran 10u 2m uic",
        "let points = length(time)",
        // The last (and only) point; a vector of one point is a scalar, which cannot be indexed.
        r#"let last = v("/OUT")"#,
        "print points last",
    ]);
    let none = simulator.run(&none).unwrap();
    assert_eq!(none.expect_value("points"), 1.0, "{}", none.log());
    // The RC filter (1 ms) at 2 ms.
    let expected = 1.0 - (-2.0f64).exp();
    assert!(
        (none.expect_value("last") - expected).abs() < 0.01,
        "{}",
        none.log()
    );
    let all = bench().control([
        "tran 10u 2m uic",
        "let points = length(time)",
        "print points",
    ]);
    let all = simulator.run(&all).unwrap();
    assert!(all.expect_value("points") > 100.0, "{}", all.log());
}

/// The stray coupling of two inductors added as a `K` line, as `doc/spice_netlist_usage.md`
/// section 3 shows, and the same coupling inside a [`Behavioral`](crate::spice::devices::Behavioral).
fn simulate_coupled_inductors(simulator: &dyn Simulator) {
    use crate::{
        basic::Inductor0603,
        spice::{analysis::Ac, devices::Behavioral},
    };
    let mut c = CircuitBuilder::new();
    let source = c.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
    let r_source = c.instantiate_part(Resistor("50"));
    c.connect(source[IndependentSource::P], r_source["1"]);
    let l_noisy = c.instantiate_part(Named("l_noisy", Inductor0603::new("10u")));
    let l_quiet = c.instantiate_part(Named("l_quiet", Inductor0603::new("10u")));
    let pair = c.instantiate_part(Behavioral::new(
        ["a", "b", "ref"],
        ["L1 a ref 10u", "L2 b ref 10u", "K1 L1 L2 0.05"],
    ));
    c.connect(r_source["2"], l_noisy["1"]);
    c.connect(r_source["2"], pair["a"]);
    c.label(l_noisy["1"], NetLabel::local("NOISY"));
    for (node, name) in [(l_quiet["1"], "QUIET"), (pair["b"], "PAIR")] {
        let load = c.instantiate_part(Resistor("1meg"));
        c.connect(node, load["1"]);
        c.label(node, NetLabel::local(name));
        c.label(load["2"], NetLabel::global("GND"));
    }
    for node in [
        source[IndependentSource::N],
        l_noisy["2"],
        l_quiet["2"],
        pair["ref"],
    ] {
        c.label(node, NetLabel::global("GND"));
    }

    let netlist = c.build(&()).to_netlist().unwrap();
    let reference = |path: &str| {
        let mut components = netlist.components.iter();
        let component = components.find(|c| c.instance_path() == path);
        component.unwrap().ref_name.clone()
    };
    let coupling = format!(
        "K1 {} {} 0.05",
        reference("/l_noisy"),
        reference("/l_quiet")
    );
    let deck = netlist.to_spice().unwrap().deck();
    let nets = ["/NOISY", "/QUIET", "/PAIR"].map(|net| deck.voltage(net).unwrap());
    let ac = Ac::decade(1, 1e6, 1e6).probes(nets.clone());
    let magnitudes = |deck| {
        let result = simulator.run(&deck).unwrap().result(&ac).unwrap();
        nets.each_ref()
            .map(|net| result.get(net).unwrap()[0].norm())
    };

    // Without the line, the inductors are not coupled.
    let [_, quiet, _] = magnitudes(deck.clone().analysis(&ac));
    assert!(quiet < 1e-9, "{quiet}");
    let [noisy, quiet, pair] = magnitudes(deck.clone().directive(coupling).analysis(&ac));
    assert!((quiet / noisy - 0.05).abs() < 1e-4, "{quiet} / {noisy}");
    assert!((pair / noisy - 0.05).abs() < 1e-4, "{pair} / {noisy}");

    // An inductor that does not exist is an error, not an ignored line.
    let error = simulator
        .run(&deck.directive("K1 L1 L99 0.05").analysis(&ac))
        .unwrap_err();
    assert!(
        error.to_string().contains("non-existent inductor"),
        "{error}"
    );
}

/// The devices of [`crate::spice::devices`] around a 2 V source on `IN`, each with a load of
/// 1 kΩ to the ground on its output.
fn simulate_devices(simulator: &dyn Simulator) {
    use crate::{
        parts::{Part, PartExt},
        spice::{
            analysis::Op,
            devices::{
                Behavioral, ControlledSource, Diode, DiodeModel, SwitchModel, VoltageSwitch,
                VoltageSwitchSpdt,
            },
        },
    };
    let mut c = CircuitBuilder::new();
    let gnd = || NetLabel::global("GND");
    let input = c.instantiate_part(IndependentSource::voltage(2.0));
    c.label(input[IndependentSource::P], NetLabel::local("IN"));
    c.label(input[IndependentSource::N], gnd());
    // A load of 1k from the net `name` to the ground.
    let load = |c: &mut CircuitBuilder, node, name: &str| {
        let r = c.instantiate_part(Resistor("1k"));
        c.connect(node, r["1"]);
        c.label(r["1"], NetLabel::local(name));
        c.label(r["2"], gnd());
    };
    // A 1k resistor from `IN` to `node`, which the control current of F and H flows through.
    let feed = |c: &mut CircuitBuilder, node| {
        let r = c.instantiate_part(Resistor("1k"));
        c.label(r["1"], NetLabel::local("IN"));
        c.connect(r["2"], node);
    };

    for (name, source) in [
        ("E", ControlledSource::vcvs(3.0)),
        ("G", ControlledSource::vccs(1e-3)),
        ("F", ControlledSource::cccs(10.0)),
        ("H", ControlledSource::ccvs(500.0)),
    ] {
        let s = c.instantiate_part(source);
        if matches!(name, "E" | "H") {
            load(&mut c, s[ControlledSource::P], name);
            c.label(s[ControlledSource::N], gnd());
        } else {
            // The current flows from `p` through the source into the load at `n`.
            load(&mut c, s[ControlledSource::N], name);
            c.label(s[ControlledSource::P], gnd());
        }
        if matches!(name, "E" | "G") {
            c.label(s[ControlledSource::CP], NetLabel::local("IN"));
        } else {
            feed(&mut c, s[ControlledSource::CP]);
        }
        c.label(s[ControlledSource::CN], gnd());
    }

    for (name, threshold) in [("ON", 1.0), ("OFF", 3.0)] {
        let s = c.instantiate_part(VoltageSwitch::new(
            SwitchModel::new(threshold, 1.0, 1e9).with_hysteresis(0.1),
        ));
        feed(&mut c, s[VoltageSwitch::P]);
        c.label(s[VoltageSwitch::P], NetLabel::local(name));
        c.label(s[VoltageSwitch::N], gnd());
        c.label(s[VoltageSwitch::CP], NetLabel::local("IN"));
        c.label(s[VoltageSwitch::CN], gnd());
    }
    let spdt = c.instantiate_part(VoltageSwitchSpdt::new(SwitchModel::new(1.0, 1.0, 1e9)));
    c.label(spdt[VoltageSwitchSpdt::COM], NetLabel::local("IN"));
    load(&mut c, spdt[VoltageSwitchSpdt::NO], "NO");
    load(&mut c, spdt[VoltageSwitchSpdt::NC], "NC");
    c.label(spdt[VoltageSwitchSpdt::CP], NetLabel::local("IN"));
    c.label(spdt[VoltageSwitchSpdt::CN], gnd());

    let diode_model = DiodeModel::new()
        .saturation_current(1e-12)
        .emission_coefficient(1.5);
    let diode = c.instantiate_part(Diode::new(diode_model.clone()));
    c.label(diode[Diode::A], NetLabel::local("IN"));
    load(&mut c, diode[Diode::K], "D");
    // The same model for a part with KiCad information.
    let led = c.instantiate_part(
        test_parts::Resistor("LED")
            .with_spice(SpicePartInfo::element(diode_model.element("1", "2"))),
    );
    c.label(led["1"], NetLabel::local("IN"));
    load(&mut c, led["2"], "LED");

    let buffer = Behavioral::new(["inp", "out", "ref"], ["B1 out ref V = {k} * V(inp, ref)"])
        .with_param("k", "2");
    assert_eq!(buffer.ref_prefix(), "B");
    for (name, part) in [
        ("B2", buffer.clone().into_overridden()),
        ("B3", buffer.with_spice_params([("k", "3")])),
    ] {
        let b = c.instantiate_part(part);
        c.label(b["inp"], NetLabel::local("IN"));
        c.label(b["ref"], gnd());
        load(&mut c, b["out"], name);
    }

    let deck = deck_of(&c);
    let text = deck.to_string();
    // The definitions are written once.
    assert_eq!(text.matches(".model cuprite_d_").count(), 1, "{text}");
    assert_eq!(
        text.matches(".subckt cuprite_behavioral_").count(),
        1,
        "{text}"
    );
    let names = [
        "E", "G", "F", "H", "ON", "OFF", "NO", "NC", "D", "LED", "B2", "B3",
    ];
    let probes: Vec<_> = names
        .iter()
        .map(|name| deck.voltage(&format!("/{name}")).unwrap())
        .collect();
    let op = Op::new().probes(probes.clone());
    let sim = simulator.run(&deck.analysis(&op)).unwrap();
    let result = sim.result(&op).unwrap();
    let value = |name: &str| {
        let i = names.iter().position(|n| *n == name).unwrap();
        result.get(&probes[i]).unwrap()
    };
    // The diode: I = IS (exp(V / (N VT)) - 1) = (2 - V) / 1k, solved by Newton's method.
    let vt = 1.380_649e-23 * 300.15 / 1.602_176_634e-19;
    let mut vd: f64 = 0.6;
    for _ in 0..50 {
        let f = 1e-12 * ((vd / (1.5 * vt)).exp() - 1.0) - (2.0 - vd) / 1e3;
        let df = 1e-12 / (1.5 * vt) * (vd / (1.5 * vt)).exp() + 1e-3;
        vd -= f / df;
    }
    let expected = [
        ("E", 6.0),
        ("G", 2.0),
        ("F", 20.0),
        ("H", 1.0),
        ("ON", 2.0 / 1001.0),
        ("OFF", 2.0 * 1e9 / (1e9 + 1e3)),
        ("NO", 2.0 * 1e3 / 1001.0),
        ("NC", 2.0 * 1e3 / (1e9 + 1e3)),
        ("D", 2.0 - vd),
        ("LED", 2.0 - vd),
        ("B2", 4.0),
        ("B3", 6.0),
    ];
    for (name, expected) in expected {
        let value = value(name);
        // ngspice's physical constants differ from the CODATA ones in the last digits.
        let tolerance = if name.contains('D') { 1e-4 } else { 1e-6 };
        assert!(
            (value - expected).abs() < tolerance * expected.abs().max(1.0),
            "{name}: {value} vs {expected}\n{}",
            sim.log()
        );
    }
}

/// [`PartExt::with_spice_params`](crate::parts::PartExt::with_spice_params) sets the time a
/// behavioral fuse opens per instance, also in ngspice's PSpice mode.
fn simulate_instance_params(simulator: &dyn Simulator) {
    use crate::{
        parts::PartExt,
        spice::{analysis::Tran, devices::Behavioral},
    };
    let fuse = Behavioral::new(
        ["a", "b"],
        ["B1 a b I = time > {topen} ? 0 : V(a, b) / 0.01"],
    )
    .with_param("topen", "1");
    for pspice in [false, true] {
        let mut c = CircuitBuilder::new();
        let source = c.instantiate_part(IndependentSource::voltage(1.0));
        c.label(source[IndependentSource::N], NetLabel::global("GND"));
        for (name, topen) in [("EARLY", "100u"), ("LATE", "300u")] {
            let f = c.instantiate_part(fuse.clone().with_spice_params([("topen", topen)]));
            let r = c.instantiate_part(Resistor("1k"));
            c.connect(source[IndependentSource::P], f["a"]);
            c.connect(f["b"], r["1"]);
            c.label(r["1"], NetLabel::local(name));
            c.label(r["2"], NetLabel::global("GND"));
        }
        if pspice {
            // Any PSpice model makes the deck run in the PSpice mode.
            let window = c.instantiate_part(CustomPart {
                value: "custom",
                ref_prefix: "U",
                pin_ids: vec!["in", "out"],
                internal_connections: vec![],
                global_labels: vec![],
                unit_pins: vec![],
                kicad: None,
                spice: Some(SpicePartInfo::element(
                    SpiceElement::new('X', ["in", "out"], "WINDOW")
                        .with_model(ModelSource::inline("WINDOW", PSPICE_WINDOW).pspice()),
                )),
            });
            let load = c.instantiate_part(Resistor("1k"));
            c.connect(window["in"], source[IndependentSource::P]);
            c.connect(window["out"], load["1"]);
            c.label(load["2"], NetLabel::global("GND"));
        }
        let deck = deck_of(&c);
        assert_eq!(deck.netlist().ngbehavior().is_some(), pspice);
        let early = deck.voltage("/EARLY").unwrap();
        let late = deck.voltage("/LATE").unwrap();
        let tran = Tran::new(1e-6, 400e-6).probes([early.clone(), late.clone()]);
        let sim = simulator.run(&deck.analysis(&tran)).unwrap();
        let result = sim.result(&tran).unwrap();
        let at = |probe, t| result.interpolate(probe, t).unwrap().unwrap();
        let closed = 1e3 / (1e3 + 0.01);
        for (t, early_v, late_v) in [
            (50e-6, closed, closed),
            (200e-6, 0.0, closed),
            (350e-6, 0.0, 0.0),
        ] {
            assert!(
                (at(&early, t) - early_v).abs() < 1e-6,
                "{pspice} {t}: {}",
                at(&early, t)
            );
            assert!(
                (at(&late, t) - late_v).abs() < 1e-6,
                "{pspice} {t}: {}",
                at(&late, t)
            );
        }
    }
}

/// The frequency response of the RC filter (1 ms): the cutoff against the analytic value and
/// `meas ... WHEN vdb()` of ngspice, the gain and phase between the frequencies.
fn typed_ac_measurements(simulator: &dyn Simulator) {
    use crate::spice::{
        analysis::Ac,
        measure::{Reference, Threshold},
    };
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(2.0),
    ));
    let (input, out) = (deck.voltage("/IN").unwrap(), deck.voltage("/OUT").unwrap());
    let ac = Ac::decade(50, 1.0, 100e3).probes([input.clone(), out.clone()]);
    let linear = Ac::linear(11, 0.0, 1e3).probe(&out);
    let deck = deck
        .analysis(&ac)
        .control([r#"meas ac f3db WHEN vdb("/OUT")=3.0103"#])
        .analysis(&linear);
    let sim = simulator.run(&deck).unwrap();
    let a = sim.result(&ac).unwrap();
    let fc = 1.0 / (std::f64::consts::TAU * 1e-3);

    // The source has an AC magnitude of 2: the response of OUT is 6 dB above the transfer.
    let h = a.transfer(&out, &input).unwrap();
    let band = h.band(Reference::Lowest, 10.0 * 2f64.log10()).unwrap();
    let cutoff = band.high.unwrap();
    assert!((cutoff - fc).abs() < 1e-3 * fc, "{cutoff} for {fc}");
    let response = a.response(&out).unwrap();
    let f3db = sim.expect_value("f3db");
    let crossing = response.db_crossings(Threshold::falling(3.0103));
    assert_eq!(crossing.len(), 1);
    // ngspice interpolates linearly on the frequency, not its logarithm.
    assert!(
        (crossing[0] - f3db).abs() < 1e-3 * fc,
        "{crossing:?}: {f3db}"
    );
    // The band is measured from the gain at 1 Hz, 0.0002 dB below that at 0 Hz.
    assert!(
        (crossing[0] - cutoff).abs() < 1e-4 * fc,
        "{crossing:?}: {cutoff}"
    );

    // Between the frequencies of the analysis.
    for f in [3.0, 250.0, 7.7e3] {
        let wrc = f / fc;
        let gain = h.gain_at(f).unwrap();
        let expected = -10.0 * (1.0 + wrc * wrc).log10();
        assert!((gain.db - expected).abs() < 1e-3, "{f}: {gain:?}");
        let phase = -wrc.atan().to_degrees();
        assert!((gain.phase_degrees() - phase).abs() < 0.05, "{f}: {gain:?}");
        let out = response.gain_at(f).unwrap();
        assert!((out.db - gain.db - 20.0 * 2f64.log10()).abs() < 1e-6);
    }
    assert_eq!(h.gain_at(200e3), None);

    // A linear analysis from 0 has no logarithmic scale.
    let Err(crate::spice::SimulationError::Analysis(reason)) =
        sim.result(&linear).unwrap().response(&out)
    else {
        panic!("a frequency of 0 is measured");
    };
    assert!(reason.contains("start the analysis above 0"), "{reason}");
}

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
    // The pins are still written: the model has them.
    assert!(spice.to_string().contains("XU1 "), "{spice}");

    // With every unit placed, nothing floats that ERC does not report.
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(simulated_dual_comparator());
    circuit.label(u["4"], NetLabel::global("GND"));
    let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    assert_eq!(spice.warnings(), []);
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

/// The errors of the SPICE netlist of `part` (with the pins `1` and `2`) from `IN` to `GND`.
fn errors_of(part: impl crate::circuit::IntoPart) -> Vec<String> {
    let mut circuit = CircuitBuilder::new();
    let nodes = circuit.instantiate_part(part);
    circuit.label(nodes["1"], NetLabel::local("IN"));
    circuit.label(nodes["2"], NetLabel::global("GND"));
    match circuit.build(&()).to_netlist().unwrap().to_spice() {
        Ok(_) => Vec::new(),
        // Without the part in error, nothing is on the ground.
        Err(errors) => (errors.errors.iter().map(|e| &e.kind))
            .filter(|kind| **kind != CircuitErrorKind::GroundMissing)
            .map(|kind| kind.to_string())
            .collect(),
    }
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
