//! Simulations with string commands, and their errors and warnings.

use super::{PSPICE_WINDOW, rc_filter_bench};
use crate::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, ModelSource, SimOptions, Simulator, SpiceDeck, SpiceElement,
        SpicePartInfo, Waveform, analysis::Tran,
    },
    test_parts::{self, CustomPart, OpAmp, Resistor, deck_of, simulation_error_message},
};

on_each_simulator!(
    simulate_ac,
    simulate_transient,
    simulate_operating_point,
    simulate_subcircuit_model,
    simulate_pspice_model,
    simulation_error,
    aborted_transient_error,
    retry_until_convergence,
    warnings_of_floating_nodes,
    warnings_of_unknown_initial_condition,
);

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

/// A deck whose source switches whenever the output crosses 0.5 V, which ngspice cannot step over
/// with its default tolerances.
fn chattering_deck() -> SpiceDeck {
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
    deck_of(&circuit)
}

/// A transient analysis that stops in the middle (`Timestep too small`) is an error, although
/// ngspice prints no `Error` line and exits with 0.
fn aborted_transient_error(simulator: &dyn Simulator) {
    let deck = chattering_deck().control(["tran 1u 1m", "wrdata fb.txt v(FB)"]);
    let error = simulator.run(&deck).unwrap_err();
    assert!(error.is_convergence());
    let error = simulation_error_message(error);
    assert!(error.contains("simulation(s) aborted"), "{error}");
}

/// A deck that does not converge runs again with the options given until it does.
fn retry_until_convergence(simulator: &dyn Simulator) {
    let deck = chattering_deck();
    let fb = deck.voltage("FB").unwrap();
    let tran = Tran::new(1e-6, 1e-3).probe(&fb);
    let deck = deck.analysis(&tran);
    let more_iterations = SimOptions::new().itl4(20);
    let loose = SimOptions::new().vntol(1.0).abstol(1.0);
    let sim = simulator
        .run_retrying(&deck, &[more_iterations.clone(), loose.clone()])
        .unwrap();
    assert_eq!(sim.retry_options(), Some(&loose));
    let time = sim.result(&tran).unwrap().scale().last().copied().unwrap();
    assert!((time - 1e-3).abs() < 1e-9, "{time}");

    let error = simulator
        .run_retrying(&deck, std::slice::from_ref(&more_iterations))
        .unwrap_err();
    assert!(error.is_convergence());
    let error = simulation_error_message(error);
    assert!(error.contains(&more_iterations.to_string()), "{error}");

    // A deck that converges is run once, as it is.
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0))).control(["op"]);
    let sim = simulator.run_retrying(&deck, &[loose]).unwrap();
    assert_eq!(sim.retry_options(), None);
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

/// A measurement whose name starts with `error` is a value, not an error of ngspice.
#[test]
fn test_measurement_named_error() {
    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)))
        .control(["tran 10u 2m uic", r#"meas tran error_max MAX v("/OUT")"#]);
    let sim = deck.run().unwrap();
    assert!((sim.expect_value("error_max") - 1.0).abs() < 0.2);
}
