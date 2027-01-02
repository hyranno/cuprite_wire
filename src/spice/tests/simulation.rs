//! Simulations with string commands, and their errors and warnings.

use super::{PSPICE_WINDOW, chattering_circuit, rc_filter_bench};
use crate::{
    circuit::{CircuitBuilder, Named},
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, ModelSource, SimOptions, Simulation, SimulationError,
        Simulator, SpiceElement, SpiceOptions, SpicePartInfo, Waveform,
        analysis::{Ac, Dc, Noise, Op, Tran},
        devices::{Behavioral, SwitchModel, VoltageSwitch},
    },
    test_parts::{Capacitor, CustomPart, OpAmp, Resistor, deck_of, simulation_error_message},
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
    retry_on_warnings,
    ignored_trtol,
    melting_fuse,
    warnings_of_floating_nodes,
    locations_of_warnings,
    location_of_error,
    warnings_of_unknown_initial_condition,
    warnings_of_switches_in_small_signal_analyses,
    warnings_of_switches_in_models,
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
        width: f64::INFINITY,
        period: f64::INFINITY,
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

/// A transient analysis that stops in the middle (`Timestep too small`) is an error, although
/// ngspice prints no `Error` line and exits with 0.
fn aborted_transient_error(simulator: &dyn Simulator) {
    let deck = deck_of(&chattering_circuit()).control(["tran 1u 1m", "wrdata fb.txt v(FB)"]);
    let error = simulator.run(&deck).unwrap_err();
    assert!(error.is_convergence());
    let error = simulation_error_message(error);
    assert!(error.contains("simulation(s) aborted"), "{error}");
}

/// A deck that does not converge runs again with the options given until it does.
fn retry_until_convergence(simulator: &dyn Simulator) {
    let deck = deck_of(&chattering_circuit());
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

/// Two capacitors in series, with `/MID` between them, which nothing gives a DC voltage.
fn floating_middle() -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(Named("vin", IndependentSource::voltage(1.0)));
    let c1 = circuit.instantiate_part(Named("c1", Capacitor("1n")));
    let c2 = circuit.instantiate_part(Named("c2", Capacitor("1n")));
    circuit.connect(v[IndependentSource::P], c1["1"]);
    circuit.connect(c1["2"], c2["1"]);
    circuit.label(c2["1"], NetLabel::local("MID"));
    circuit.label(c2["2"], NetLabel::global("GND"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    circuit
}

/// A run with warnings is repeated if the caller asks for it.
fn retry_on_warnings(simulator: &dyn Simulator) {
    let deck = deck_of(&floating_middle()).control(["op"]);
    let has_warnings = |result: &Result<Simulation, SimulationError>| {
        result.as_ref().is_ok_and(|sim| !sim.warnings().is_empty())
    };
    let no_gmin = SimOptions::new().other("gminsteps", "0");
    let shunt = SimOptions::new().rshunt(1e12);
    let sim = deck
        .run_retrying_if(&[no_gmin.clone(), shunt.clone()], has_warnings, |deck| {
            simulator.run(deck)
        })
        .unwrap();
    assert_eq!(sim.retry_options(), Some(&shunt));
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());

    // Without a better result, that of the deck as it is.
    let mut runs = 0;
    let sim = deck
        .run_retrying_if(&[no_gmin], has_warnings, |deck| {
            runs += 1;
            simulator.run(deck)
        })
        .unwrap();
    assert_eq!(runs, 2);
    assert_eq!(sim.retry_options(), None);
    let gmin = |w: &String| w.contains("gmin stepping failed");
    assert!(sim.warnings().iter().any(gmin), "{:?}", sim.warnings());
}

/// `trtol` changes the time steps, unless the circuit has an XSPICE device: then a warning tells it,
/// and `set xtrtol` works.
fn ignored_trtol(simulator: &dyn Simulator) {
    let run = |lines: &[&str], trtol: Option<f64>, commands: &[&str]| {
        let mut circuit = CircuitBuilder::new();
        let pulse = Waveform::Pulse {
            initial: 0.0,
            pulsed: 1.0,
            delay: 0.0,
            rise: 1e-6,
            fall: 1e-6,
            width: 0.5e-3,
            period: 1e-3,
        };
        let v = circuit.instantiate_part(IndependentSource::voltage(0.0).with_waveform(pulse));
        let filter = ["R1 in out 1k", "C1 out gnd 50n"];
        let lines = filter.iter().chain(lines).copied();
        let u = circuit.instantiate_part(Behavioral::new(["in", "out", "gnd"], lines));
        circuit.connect(v[IndependentSource::P], u["in"]);
        circuit.label(u["out"], NetLabel::global("OUT"));
        for node in [v[IndependentSource::N], u["gnd"]] {
            circuit.label(node, NetLabel::global("GND"));
        }
        let deck = deck_of(&circuit);
        let out = deck.voltage("OUT").unwrap();
        let tran = Tran::new(10e-6, 5e-3).with_max_step(1e-3).probe(&out);
        let options = trtol.map_or_else(SimOptions::new, |value| SimOptions::new().trtol(value));
        let deck = deck
            .options(options)
            .control(commands.iter().copied())
            .analysis(&tran);
        let sim = simulator.run(&deck).unwrap();
        let points = sim.result(&tran).unwrap().scale().len();
        (points, sim.warnings().to_vec())
    };
    let (default, _) = run(&[], None, &[]);
    let (loose, warnings) = run(&[], Some(50.0), &[]);
    assert!(loose < default, "{loose} {default}");
    assert!(warnings.is_empty(), "{warnings:?}");

    let gain = [
        "A1 %v(out) %v(x) amp",
        ".model amp gain(gain=2)",
        "R2 x gnd 1k",
    ];
    let (reduced, warnings) = run(&gain, Some(50.0), &[]);
    assert!(reduced > default, "{reduced} {default}");
    assert!(
        matches!(&warnings[..], [w] if w.contains("set xtrtol")),
        "{warnings:?}"
    );
    // Not for the default value, which nobody asked for.
    let (_, warnings) = run(&gain, None, &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    let (set, warnings) = run(&gain, Some(50.0), &["set xtrtol=50"]);
    assert!(set < default, "{set} {default}");
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// The fuse of `doc/spice_netlist_usage.md` section 3.2 carries the load, and opens at an overload.
fn melting_fuse(simulator: &dyn Simulator) {
    let lines = [
        "VI p f 0",
        "BH 0 h I=I(VI)*I(VI)",
        "CH h 0 1",
        "RH h 0 1",
        "BM 0 m I=V(h) > {i2t} || V(m) > 10m ? 1 : 0",
        "CM m 0 1m",
        "RM m 0 1g",
        "BF f n V=I(BF)*5m*10**(9*min(1, max(0, V(m))))",
    ];
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(48.0));
    let wire = circuit.instantiate_part(Behavioral::new(["a", "b"], ["R1 a c 10m", "L1 c b 1u"]));
    let fuse = circuit.instantiate_part(Behavioral::new(["p", "n"], lines).with_param("i2t", "50"));
    let load = [
        "R1 p n 9.6",
        "C1 p n 100u",
        "B1 p n I=V(p,n)*(time > 5m ? 2 : 0)",
    ];
    let load = circuit.instantiate_part(Behavioral::new(["p", "n"], load));
    circuit.connect(v[IndependentSource::P], wire["a"]);
    circuit.connect(wire["b"], fuse["p"]);
    circuit.connect(fuse["n"], load["p"]);
    circuit.label(load["p"], NetLabel::global("LOAD"));
    for node in [v[IndependentSource::N], load["n"]] {
        circuit.label(node, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit);
    let out = deck.voltage("LOAD").unwrap();
    let tran = Tran::new(10e-6, 20e-3).probe(&out);
    let sim = simulator.run(&deck.analysis(&tran)).unwrap();
    let result = sim.result(&tran).unwrap();
    let voltages = result.get(&out).unwrap();
    let before = result.scale().iter().position(|&t| t > 4e-3).unwrap();
    assert!(voltages[before] > 47.0, "{}", voltages[before]);
    assert!(voltages.last().unwrap().abs() < 0.01, "{voltages:?}");
}

/// The nodes in the warnings are found in the circuit: a net with its parts, also those left out of
/// the simulation, and a node inside a model.
fn locations_of_warnings(simulator: &dyn Simulator) {
    let locations = |circuit: &CircuitBuilder| -> Vec<String> {
        let netlist = circuit.build(&()).to_netlist().unwrap();
        let options = SpiceOptions::new().exclude_unsupported();
        let deck = netlist.to_spice_with(&options).unwrap().deck();
        let sim = simulator.run(&deck.control(["op"])).unwrap();
        sim.warning_nodes().iter().map(|n| n.to_string()).collect()
    };
    let mut circuit = floating_middle();
    let part = CustomPart {
        spice: None,
        ..CustomPart::valid()
    };
    let module = circuit.instantiate_part(Named("module", part));
    circuit.label(module["1"], NetLabel::local("MID"));
    circuit.label(module["2"], NetLabel::global("GND"));
    assert_eq!(
        locations(&circuit),
        [
            "the node \"/mid\" is the net \"/MID\": pin 2 of C1 (/c1), pin 1 of C2 (/c2), \
             pin 1 of X1 (/module, not simulated)"
        ]
    );

    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(1.0));
    let lines = ["C1 a mid 1n", "C2 mid b 1n"];
    let u = circuit.instantiate_part(Named("model", Behavioral::new(["a", "b"], lines)));
    circuit.connect(v[IndependentSource::P], u["a"]);
    circuit.label(u["b"], NetLabel::global("GND"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let [location] = locations(&circuit).try_into().unwrap();
    assert!(
        location.ends_with(".mid\" belongs to B1 (/model)"),
        "{location}"
    );
}

/// The message of an error tells the parts that did not converge: two sources in parallel.
fn location_of_error(simulator: &dyn Simulator) {
    let mut circuit = CircuitBuilder::new();
    for (name, volts) in [("first", 1.0), ("second", 2.0)] {
        let v = circuit.instantiate_part(Named(name, IndependentSource::voltage(volts)));
        circuit.label(v[IndependentSource::P], NetLabel::local("OUT"));
        circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    }
    let error = simulator
        .run(&deck_of(&circuit).control(["op"]))
        .unwrap_err();
    let error = simulation_error_message(error);
    let summary = error.split_once("\nlog:").unwrap().0;
    // Which of the two ngspice names is its choice.
    let named = [
        "the node \"v1#branch\" belongs to V1 (/first)",
        "the node \"v2#branch\" belongs to V2 (/second)",
    ];
    assert!(named.iter().any(|n| summary.contains(n)), "{summary}");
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
    // A current source into a capacitor.
    let mut charged = CircuitBuilder::new();
    let i = charged.instantiate_part(IndependentSource::current(1e-3));
    let c = charged.instantiate_part(Capacitor("1u"));
    charged.connect(i[IndependentSource::N], c["1"]);
    charged.label(c["1"], NetLabel::local("MID"));
    charged.label(c["2"], NetLabel::global("GND"));
    charged.label(i[IndependentSource::P], NetLabel::global("GND"));

    for circuit in [floating_middle(), charged] {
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
        let (warnings, nodes) = (warnings.to_vec(), sim.warning_nodes().to_vec());
        assert!(!nodes.is_empty());
        let error = sim.deny_warnings().unwrap_err();
        assert!(!error.is_convergence());
        let message = error.to_string();
        for part in (warnings.iter().cloned()).chain(nodes.iter().map(ToString::to_string)) {
            assert!(message.contains(&part), "{message}");
        }
        let SimulationError::Warnings {
            warnings: denied,
            nodes: denied_nodes,
        } = error
        else {
            panic!("{error:?}");
        };
        assert_eq!((denied, denied_nodes), (warnings, nodes));
    }

    let deck = deck_of(&rc_filter_bench(IndependentSource::voltage(1.0)));
    let op = Op::new().probe(&deck.voltage("/OUT").unwrap());
    let sim = simulator.run(&deck.analysis(&op)).unwrap();
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());
    sim.deny_warnings().unwrap().result(&op).unwrap();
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

/// A divider of 1 k and `switch` (pins `p`, `n`, `cp`, `cn`), closed by a control of 5 V, with 1 k in
/// parallel to it, driven by a source with an AC value.
fn switch_bench(switch: impl crate::circuit::IntoPart) -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let source = circuit.instantiate_part(IndependentSource::voltage(1.0).with_ac(1.0));
    let control = circuit.instantiate_part(IndependentSource::voltage(5.0));
    let series = circuit.instantiate_part(Resistor("1k"));
    let load = circuit.instantiate_part(Resistor("1k"));
    let switch = circuit.instantiate_part(switch);
    circuit.connect(source[IndependentSource::P], series["1"]);
    circuit.connect(series["2"], load["1"]);
    circuit.connect(series["2"], switch["p"]);
    circuit.connect(control[IndependentSource::P], switch["cp"]);
    circuit.label(load["1"], NetLabel::global("OUT"));
    for node in [
        source[IndependentSource::N],
        control[IndependentSource::N],
        load["2"],
        switch["n"],
        switch["cn"],
    ] {
        circuit.label(node, NetLabel::global("GND"));
    }
    circuit
}

/// ngspice takes a closed switch as open in `ac`, which is a warning, only if there are both.
fn warnings_of_switches_in_small_signal_analyses(simulator: &dyn Simulator) {
    let closed = VoltageSwitch::new(SwitchModel::new(2.5, 1.0, 1e9));
    let deck = || deck_of(&switch_bench(closed));
    let sim = simulator
        .run(&deck().control(["op", "print v(OUT)", "ac lin 1 1k 1k", "print vm(OUT)"]))
        .unwrap();
    // Wrong by a factor of 500: the reason for the warning. If ngspice comes to give the small-signal
    // gain of a closed switch, the warning is to go.
    assert!(sim.expect_value("v(OUT)") < 1.1e-3, "{}", sim.log());
    assert!(sim.expect_value("vm(OUT)") > 0.49, "{}", sim.log());
    let warning = |analyses: &str| {
        format!(
            "ngspice takes a switch as open in {analyses}, also if it is closed at the operating \
             point: s1"
        )
    };
    assert_eq!(sim.warnings(), [warning("`ac`")]);

    let warnings =
        |deck: crate::spice::SpiceDeck| simulator.run(&deck).unwrap().warnings().to_vec();
    // The typed analyses, and the commands in capitals.
    let out = deck().voltage("OUT").unwrap();
    let source = deck().source("V1").unwrap();
    let ac = Ac::decade(1, 10.0, 100.0).probe(&out);
    let noise = Noise::decade(&out, &source, 1, 10.0, 100.0);
    assert_eq!(
        warnings(deck().analysis(&ac).analysis(&noise).analysis(&Op::new())),
        [warning("`ac` and `noise`")]
    );
    assert_eq!(
        warnings(deck().control(["AC lin 1 1k 1k"])),
        [warning("`ac`")]
    );
    // Directives, at a `run` command and without a control block.
    let directive = || {
        deck()
            .directive(".ac lin 1 1k 1k")
            .directive(".print ac vm(OUT)")
    };
    assert_eq!(warnings(directive().control(["run"])), [warning("`ac`")]);
    assert_eq!(warnings(directive()), [warning("`ac`")]);

    // Not in other analyses, nor in a circuit without switches.
    assert_eq!(warnings(directive().control(["op"])), [""; 0]);
    let dc = Dc::new(&source, 0.0, 1.0, 1.0).probe(&out);
    assert_eq!(
        warnings(deck().analysis(&dc).control(["tran 1u 10u"])),
        [""; 0]
    );
    let filter = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ));
    assert_eq!(warnings(filter.control(["ac lin 1 1k 1k"])), [""; 0]);
}

/// The switches in the models of the parts count, also those in a library, but not those a
/// library has in other models, nor a PSpice `VSWITCH`, whose state ngspice keeps.
fn warnings_of_switches_in_models(simulator: &dyn Simulator) {
    let dir = crate::spice::temp_dir::TempDir::new("models").unwrap();
    let path = dir.join("switches.lib");
    std::fs::write(
        &path,
        ".subckt plain p n cp cn\n\
         R1 p n 1k\n\
         .ends\n\
         .subckt native p n cp cn\n\
         S1 p n cp cn\n+ m\n\
         .model m SW(vt=2.5 ron=1 roff=1e9)\n\
         .ends\n",
    )
    .unwrap();
    let pspice = "\
        .subckt pspice p n cp cn\n\
        S1 p n cp cn m\n\
        .model m VSWITCH(Von=3 Voff=2 Ron=1 Roff=1e9)\n\
        .ends";
    let run = |name: &str, model: ModelSource| {
        let part = CustomPart {
            pin_ids: vec!["p", "n", "cp", "cn"],
            spice: Some(SpicePartInfo::element(
                SpiceElement::new('X', ["p", "n", "cp", "cn"], name).with_model(model),
            )),
            ..CustomPart::valid()
        };
        let deck = deck_of(&switch_bench(part)).control(["ac lin 1 1k 1k", "print vm(OUT)"]);
        let sim = simulator.run(&deck).unwrap();
        (sim.expect_value("vm(OUT)"), sim.warnings().to_vec())
    };
    assert_eq!(run("plain", ModelSource::include(&path)).1, [""; 0]);
    let (gain, warnings) = run("native", ModelSource::include(&path));
    assert!(gain > 0.49, "{gain}");
    assert!(
        matches!(&warnings[..], [warning] if warning.ends_with("operating point: s.x1.s1")),
        "{warnings:?}"
    );
    let (gain, warnings) = run("pspice", ModelSource::inline("pspice", pspice).pspice());
    assert!(gain < 1.1e-3, "{gain}");
    assert_eq!(warnings, [""; 0]);
}
