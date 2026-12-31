//! Simulations with typed analyses, and the measurements of their results.

use super::rc_filter_bench;
use crate::{
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, ModelSource, Simulator, SpiceElement, SpicePartInfo, Waveform,
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, RcStage, Resistor, deck_of, simulation_error_message},
};

on_each_simulator!(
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
    typed_two_frequencies,
    typed_transient_phasors,
    typed_transient_thd,
    typed_ac_measurements,
    typed_noise,
    noise_by_part,
    noise_of_parts_with_similar_names,
    single_pulse_and_step,
    short_edge_late_in_an_analysis,
    noise_input_without_ac,
    ac_without_source,
    transfer_of_zero,
    ground_wire_between_boards,
    elements_on_boards,
);

/// A board with a 4 ohm resistor between its supply and its global `GND`.
#[derive(Debug, Clone)]
struct LoadBoard;

impl SubcircuitGenerator for LoadBoard {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), circuit: &mut CircuitBuilder, [vin, gnd]: [Node; 2]) {
        let r = circuit.instantiate_part(Resistor("4"));
        circuit.connect(r["1"], vin);
        circuit.connect(r["2"], gnd);
        circuit.label(vin, NetLabel::global("+5V"));
        circuit.label(gnd, NetLabel::global("GND"));
    }
}

/// The `GND` of a board is not the ground, so the resistance of its ground wire has a voltage
/// drop. ngspice reads the names of global labels on boards (`load:GND`) in each analysis.
fn ground_wire_between_boards(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Ac, Noise, Op, Tran};
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(Named("v", IndependentSource::voltage(5.0).with_ac(1.0)));
    let [vin, gnd] = circuit.instantiate_board(Named("load", LoadBoard));
    let wire = circuit.instantiate_part(Resistor("1"));
    circuit.connect(v[IndependentSource::P], vin);
    circuit.connect(gnd, wire["1"]);
    circuit.connect(wire["2"], v[IndependentSource::N]);
    circuit.label(wire["2"], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    assert_eq!(deck.netlist().node("GND"), Ok("0"));
    assert_eq!(deck.netlist().node("load:GND"), Ok("load:GND"));

    let drop = deck.voltage("load:GND").unwrap();
    let across = deck.voltage_between("load:+5V", "load:GND").unwrap();
    let op = Op::new().probes([drop.clone(), across.clone()]);
    let ac = Ac::decade(1, 10.0, 100.0).probe(&drop);
    let tran = Tran::new(1e-6, 1e-5).probe(&across);
    let noise = Noise::decade(&drop, &deck.source("/v").unwrap(), 1, 10.0, 100.0);
    let deck = deck
        .analysis(&op)
        .analysis(&ac)
        .analysis(&tran)
        .analysis(&noise);
    let sim = simulator.run(&deck).unwrap();
    let result = sim.result(&op).unwrap();
    assert!((result.get(&drop).unwrap() - 1.0).abs() < 1e-6);
    assert!((result.get(&across).unwrap() - 4.0).abs() < 1e-6);
    let gain = sim.result(&ac).unwrap().get(&drop).unwrap()[0].norm();
    assert!((gain - 0.2).abs() < 1e-6, "{gain}");
    let v = sim.result(&tran).unwrap().get(&across).unwrap()[0];
    assert!((v - 4.0).abs() < 1e-6, "{v}");
    // sqrt(4 k T R) of 4 ohm and 1 ohm in parallel.
    let density = sim.result(&noise).unwrap().output_density()[0];
    let expected = (4.0 * 1.380649e-23 * 300.15 * 0.8_f64).sqrt();
    assert!((density / expected - 1.0).abs() < 1e-3, "{density}");
}

/// ngspice reads the names of the elements on boards (`Rload_1:R1`) in the probes and as the
/// input of a noise analysis.
fn elements_on_boards(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Dc, Noise, Op, Tran};
    #[derive(Debug, Clone)]
    struct SupplyBoard;
    impl SubcircuitGenerator for SupplyBoard {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();
        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [out, gnd]: [Node; 2]) {
            let v = c.instantiate_part(Named("v", IndependentSource::voltage(8.0).with_ac(1.0)));
            let r = c.instantiate_part(Named("r", Resistor("4")));
            c.connect(v[IndependentSource::P], r["1"]);
            c.connect(r["2"], out);
            c.connect(v[IndependentSource::N], gnd);
        }
    }
    let mut circuit = CircuitBuilder::new();
    let [vout, gnd] = circuit.instantiate_board(Named("bench supply", SupplyBoard));
    // `LoadBoard#1`
    let [vin, load_gnd] = circuit.instantiate_board(LoadBoard);
    circuit.connect(vout, vin);
    circuit.connect(gnd, load_gnd);
    circuit.label(gnd, NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let text = deck.netlist().to_string();
    for name in ["Vbench_supply:V1 ", "Rbench_supply:R1 ", "RLoadBoard_1:R1 "] {
        assert!(text.lines().any(|line| line.starts_with(name)), "{text}");
    }

    let current = deck.current("/bench supply/v").unwrap();
    let power = deck.device_parameter("/LoadBoard#1/R#1", "p").unwrap();
    let out = deck.voltage("LoadBoard#1:+5V").unwrap();
    let source = deck.source("/bench supply/v").unwrap();
    let op = Op::new().probes([current.clone(), power.clone()]);
    let tran = Tran::new(1e-6, 1e-5).probes([current.clone(), power.clone()]);
    let dc = Dc::new(&source, 8.0, 16.0, 8.0).probe(&power);
    let noise = Noise::decade(&out, &source, 1, 10.0, 100.0);
    let deck = deck
        .analysis(&op)
        .analysis(&tran)
        .analysis(&dc)
        .analysis(&noise);
    let sim = simulator.run(&deck).unwrap();
    let result = sim.result(&op).unwrap();
    assert!((result.get(&current).unwrap() + 1.0).abs() < 1e-6);
    assert!((result.get(&power).unwrap() - 4.0).abs() < 1e-6);
    let result = sim.result(&tran).unwrap();
    assert!((result.get(&current).unwrap()[1] + 1.0).abs() < 1e-6);
    assert!((result.get(&power).unwrap()[1] - 4.0).abs() < 1e-6);
    let swept = sim.result(&dc).unwrap().get(&power).unwrap()[1];
    assert!((swept - 16.0).abs() < 1e-5, "{swept}");
    // sqrt(4 k T R) of 4 ohm and 4 ohm in parallel.
    let density = sim.result(&noise).unwrap().output_density()[0];
    let expected = (4.0 * 1.380649e-23 * 300.15 * 2.0_f64).sqrt();
    assert!((density / expected - 1.0).abs() < 1e-3, "{density}");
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
    let error = result.max_transfer(&out, &input).unwrap_err().to_string();
    assert!(error.contains("with_ac"), "{error}");
}

/// An output that an ideal model keeps at 0 has a highest transfer of 0, but no response in decibels.
fn transfer_of_zero(simulator: &dyn Simulator) {
    use crate::spice::analysis::Ac;
    let mut circuit = rc_filter_bench(IndependentSource::voltage(0.0).with_ac(2.0));
    let quiet = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.label(quiet[IndependentSource::P], NetLabel::local("QUIET"));
    circuit.label(quiet[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let [input, out, quiet] = ["/IN", "/OUT", "/QUIET"].map(|net| deck.voltage(net).unwrap());
    let ac = Ac::decade(5, 10.0, 1e3).probes([input.clone(), out.clone(), quiet.clone()]);
    let sim = simulator.run(&deck.analysis(&ac)).unwrap();
    let result = sim.result(&ac).unwrap();

    assert!(result.transfer(&quiet, &input).is_err());
    assert_eq!(result.max_transfer(&quiet, &input).unwrap().value, 0.0);
    // Nothing drives the input of this one.
    assert!(result.max_transfer(&out, &quiet).is_err());
    // A low-pass filter of 1 ms: the highest at the lowest frequency.
    let max = result.max_transfer(&out, &input).unwrap();
    let expected = 1.0 / (std::f64::consts::TAU * 10.0 * 1e-3).hypot(1.0);
    assert!((max.at - 10.0).abs() < 1e-9, "{max:?}");
    assert!((max.value - expected).abs() < 1e-6, "{max:?}");
    // The other way round, at the last one.
    let max = result.max_transfer(&input, &out).unwrap();
    let expected = (std::f64::consts::TAU * 1e3 * 1e-3).hypot(1.0);
    assert!((max.at - 1e3).abs() < 1e-6, "{max:?}");
    assert!((max.value - expected).abs() < 1e-5, "{max:?}");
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
            period: f64::INFINITY,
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

/// The voltage over time of a source with `waveform` and a resistor.
fn source_signal(
    simulator: &dyn Simulator,
    waveform: Waveform,
    tran: crate::spice::analysis::Tran,
) -> crate::spice::measure::Signal {
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(0.0).with_waveform(waveform));
    let r = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(v[IndependentSource::P], r["1"]);
    circuit.label(r["1"], NetLabel::local("IN"));
    circuit.connect(v[IndependentSource::N], r["2"]);
    circuit.label(r["2"], NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let input = deck.voltage("/IN").unwrap();
    let tran = tran.probe(&input);
    let sim = simulator.run(&deck.analysis(&tran)).unwrap();
    sim.result(&tran).unwrap().signal(&input).unwrap()
}

/// A pulse with an infinite period does not repeat, and one with an infinite width does not return,
/// also after a multiple of the times of the pulse.
fn single_pulse_and_step(simulator: &dyn Simulator) {
    use crate::spice::{analysis::Tran, measure::Threshold};
    for delay in [0.0, 1e-6] {
        for width in [2e-6, f64::INFINITY] {
            let waveform = Waveform::Pulse {
                initial: 1.0,
                pulsed: 3.0,
                delay,
                rise: 1e-7,
                fall: 1e-7,
                width,
                period: f64::INFINITY,
            };
            let signal = source_signal(simulator, waveform, Tran::new(1e-7, 50e-6));
            let rising = signal.crossings(Threshold::rising(2.0));
            let falling = signal.crossings(Threshold::falling(2.0));
            let near = |actual: f64, expected: f64| (actual - expected).abs() < 1e-9;
            assert!(
                rising.len() == 1 && near(rising[0], delay + 0.5e-7),
                "{delay} {width}: {rising:?}"
            );
            if width.is_finite() {
                assert!(
                    falling.len() == 1 && near(falling[0], delay + width + 1.5e-7),
                    "{delay} {width}: {falling:?}"
                );
            } else {
                assert_eq!(falling, [] as [f64; 0]);
            }
            assert_eq!((signal.min().value, signal.max().value), (1.0, 3.0));
            assert_eq!(
                signal.final_value(),
                if width.is_finite() { 1.0 } else { 3.0 }
            );
        }
    }
}

/// The times are read with the digits for an edge of 100 ps at 100 ms.
fn short_edge_late_in_an_analysis(simulator: &dyn Simulator) {
    use crate::spice::{analysis::Tran, measure::Levels};
    let step = Waveform::Pulse {
        initial: 0.0,
        pulsed: 1.0,
        delay: 0.1,
        rise: 100e-12,
        fall: 100e-12,
        width: f64::INFINITY,
        period: f64::INFINITY,
    };
    let signal = source_signal(simulator, step, Tran::new(1e-3, 0.101));
    let rise = signal.rise_time(Levels::absolute(0.1, 0.9)).unwrap();
    assert!((rise - 80e-12).abs() < 1e-12, "{rise}");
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

/// 10 kΩ as two resistors, one of them in a subcircuit of the model.
const LOAD_MODEL: &str = ".SUBCKT LOAD A B
R1 A B 20k
X1 A B INNER
.ENDS LOAD
.SUBCKT INNER A B
R1 A B 20k
.ENDS INNER
";

/// Each resistor at a node adds the noise current √(4kT/R), so its share of the noise power is
/// that of its conductance, also for the sum of those in a model.
fn noise_by_part(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Noise, NoiseDensityContribution};
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
    let series = circuit.instantiate_part(Resistor("10k"));
    let load = circuit.instantiate_part(Named(
        "load",
        CustomPart {
            ref_prefix: "U",
            spice: Some(SpicePartInfo::element(
                SpiceElement::new('X', ["1", "2"], "LOAD")
                    .with_model(ModelSource::inline("LOAD", LOAD_MODEL)),
            )),
            ..CustomPart::valid()
        },
    ));
    circuit.connect(v.p, series["1"]);
    circuit.connect(series["2"], load["1"]);
    circuit.label(load["1"], NetLabel::local("OUT"));
    circuit.connect(load["2"], v.n);
    circuit.label(v.n, NetLabel::global("GND"));
    let deck = deck_of(&circuit);
    let out = deck.voltage("/OUT").unwrap();
    let source = deck.source(&v).unwrap();
    let plain = Noise::decade(&out, &source, 5, 10.0, 1e3);
    let noise = plain.clone().by_part();
    let deck = deck
        // Not a part of the circuit.
        .directive("Rextra /OUT 0 5k")
        .analysis(&plain)
        .analysis(&noise);
    let sim = simulator.run(&deck).unwrap();
    let result = sim.result(&noise).unwrap();
    assert_eq!(result.total(), &sim.result(&plain).unwrap());

    let band = 20.0..500.0;
    let contributions = result.contributions(band.clone()).unwrap();
    let parts: Vec<_> = contributions.iter().map(|c| c.instance.as_str()).collect();
    assert_eq!(parts[0], "rextra");
    let near = |actual: f64, expected: f64| {
        assert!((actual / expected - 1.0).abs() < 1e-4, "{contributions:?}");
    };
    near(contributions[0].share, 0.5);
    let total = result.total().integrated_output(band.clone()).unwrap();
    near(contributions[0].rms, total * 0.5_f64.sqrt());
    assert_eq!(contributions.len(), 3);
    for part in [
        result.contribution(&series, band.clone()),
        result.contribution(&load, band.clone()),
        result.contribution("/load", band.clone()),
    ] {
        near(part.unwrap().share, 0.25);
    }
    assert!(contributions[0].to_string().ends_with(" V (50.0 %)"));

    // Between two points of the analysis. The noise of the resistor in series with the source is
    // √(4kTR) at the source, and a quarter of it at the output (10 kΩ || 5 kΩ below it).
    let at = |part: &str| result.contribution_at(part, 300.0).unwrap();
    let thermal = (4.0 * 1.380649e-23 * 300.15 * 10e3_f64).sqrt();
    near(at("/R#1").input, thermal);
    near(at("/R#1").output, thermal / 4.0);
    near(at("/load").output, thermal / 4.0);
    near(at("rextra").share, 0.5);
    let squares = |of: fn(&NoiseDensityContribution) -> f64| {
        let parts = result.contributions_at(300.0).unwrap();
        parts.iter().map(|c| of(c).powi(2)).sum::<f64>().sqrt()
    };
    let total = result.total();
    near(squares(|c| c.input), total.input_density_at(300.0).unwrap());
    near(
        squares(|c| c.output),
        total.output_density_at(300.0).unwrap(),
    );
    assert!(result.contribution_at(&v, 300.0).is_err());

    let error = result.contribution(&v, band.clone()).unwrap_err();
    assert!(
        error.to_string().contains(
            "\"/V#1\" has no source of noise in its model, or is not a part of the circuit; the \
             parts with noise are: [/R#1, /load, rextra]"
        ),
        "{error}"
    );
    assert!(result.contribution("/lod", band).is_err());
    assert!(result.contributions(1.0..500.0).is_err());
}

/// ngspice writes the thermal noise of `R1` as `onoise_r1_thermal`, which looks like the noise of an
/// element `R1_thermal`.
fn noise_of_parts_with_similar_names(simulator: &dyn Simulator) {
    use crate::spice::analysis::Noise;
    let run = |other: &str| {
        let mut circuit = CircuitBuilder::new();
        let v = circuit.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
        let top = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(v.p, top["1"]);
        circuit.label(top["2"], NetLabel::local("OUT"));
        circuit.label(v.n, NetLabel::global("GND"));
        let deck = deck_of(&circuit).directive(format!("{other} /OUT 0 3k"));
        assert!(deck.to_string().contains("\nR1 "), "{deck}");
        let out = deck.voltage(top["2"]).unwrap();
        let noise = Noise::linear(&out, &deck.source(&v).unwrap(), 2, 1.0, 10.0).by_part();
        let sim = simulator.run(&deck.analysis(&noise)).unwrap();
        let result = sim.result(&noise)?;
        Ok::<_, crate::spice::SimulationError>(result.contribution(&top, ..)?.share)
    };
    let share = run("R1_A").unwrap();
    assert!((share - 0.75).abs() < 1e-6, "{share}");
    let error = run("R1_thermal").unwrap_err().to_string();
    assert!(
        error.contains("two vectors onoise_r1_thermal") && error.contains("rename one"),
        "{error}"
    );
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
                width: f64::INFINITY,
                period: f64::INFINITY,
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
        text.contains("set numdgt=15\noptran 0 0 0 1e-6 0.01 0.001\nop\n"),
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

/// `with_uic` starts from the discharged capacitor instead of the operating point, `with_start`
/// records from its time on, and `with_max_step` makes ngspice take more points.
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

/// An analysis at 2 frequencies has both, which `ac lin 2` of ngspice does not.
fn typed_two_frequencies(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Ac, Noise};
    let deck = deck_of(&rc_filter_bench(
        IndependentSource::voltage(0.0).with_ac(1.0),
    ));
    let out = deck.voltage("/OUT").unwrap();
    let ac = |points, start, stop| Ac::linear(points, start, stop).probe(&out);
    let analyses = [
        ac(2, 100.0, 300.0),
        ac(3, 100.0, 300.0),
        ac(2, 0.0, 100.0),
        ac(2, 100.0, 100.0),
    ];
    let noise = Noise::linear(&out, &deck.source("V1").unwrap(), 2, 100.0, 300.0);
    let deck = (analyses.iter()).fold(deck.clone(), |deck, analysis| deck.analysis(analysis));
    let sim = simulator.run(&deck.analysis(&noise)).unwrap();
    let results = analyses.map(|analysis| sim.result(&analysis).unwrap());
    let frequencies = results.each_ref().map(|result| result.frequency());
    assert_eq!(frequencies[0], [100.0, 300.0]);
    assert_eq!(frequencies[1], [100.0, 200.0, 300.0]);
    assert_eq!(frequencies[2], [0.0, 100.0]);
    assert_eq!(frequencies[3], [100.0]);
    // The values belong to their frequencies.
    let [two, three] = [0, 1].map(|i| results[i].get(&out).unwrap());
    assert_eq!(two, [three[0], three[2]]);
    assert!(results[0].response(&out).is_ok());
    assert_eq!(sim.result(&noise).unwrap().frequency(), [100.0, 300.0]);
}

/// The ratio of the phasors of a transient analysis is the transfer function of the AC analysis:
/// the RC filter (1 ms) driven by two sines on an offset, after the start-up.
fn typed_transient_phasors(simulator: &dyn Simulator) {
    use crate::spice::analysis::{Ac, Tran};
    for frequency in [100.0, 1e3] {
        let period = 1.0 / frequency;
        let deck = deck_of(&rc_filter_bench(
            IndependentSource::voltage(0.0)
                .with_waveform(Waveform::sin(2.0, 0.5, frequency))
                .with_ac(1.0),
        ));
        let (input, out) = (deck.voltage("/IN").unwrap(), deck.voltage("/OUT").unwrap());
        let tran = Tran::new(period / 100.0, 10e-3 + 4.5 * period)
            .with_max_step(period / 100.0)
            .probes([input.clone(), out.clone()]);
        let ac = Ac::linear(2, frequency, 2.0 * frequency).probe(&out);
        let sim = simulator.run(&deck.analysis(&tran).analysis(&ac)).unwrap();
        let result = sim.result(&tran).unwrap();
        let phasor = |probe| {
            let signal = result.signal(probe).unwrap().window(10e-3..).unwrap();
            signal.phasor(frequency).unwrap()
        };
        let input = phasor(&input);
        assert!((input.norm() - 0.5).abs() < 1e-3, "{input:?}");
        assert!((input.phase_degrees() + 90.0).abs() < 0.05, "{input:?}");
        let h = phasor(&out) / input;
        let expected = sim.result(&ac).unwrap().get(&out).unwrap()[0];
        assert!(
            (h - expected).norm() < 2e-3 * expected.norm(),
            "{frequency}: {h:?} for {expected:?}"
        );
    }
}

/// The THD of a linear circuit is 0 but for the steps of the simulator, and that of a clipped sine is
/// the theoretical one. Neither signal ends at a whole period.
fn typed_transient_thd(simulator: &dyn Simulator) {
    use crate::spice::analysis::Tran;
    let sine = IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 1.0, 1e3));
    let thd = |circuit: &CircuitBuilder, net: &str, harmonics| {
        let deck = deck_of(circuit);
        let out = deck.voltage(net).unwrap();
        let tran = Tran::new(10e-6, 13.6e-3).with_start(10e-3).probe(&out);
        let sim = simulator.run(&deck.analysis(&tran)).unwrap();
        let signal = sim.result(&tran).unwrap().signal(&out).unwrap();
        signal.thd(1e3, harmonics)
    };
    let linear = rc_filter_bench(sine.clone());
    let floor = thd(&linear, "/OUT", 10).unwrap();
    assert!(floor < 1e-4, "{floor}");
    let too_few_points = thd(&linear, "/OUT", 11).unwrap_err().to_string();
    assert!(too_few_points.contains("needs steps"), "{too_few_points}");

    let clip = SpiceElement::new('B', ["1", "2"], "V = max(min(v(IN), 0.5), -0.5)");
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(Named("v", sine));
    let b = circuit.instantiate_part(CustomPart {
        ref_prefix: "B",
        spice: Some(SpicePartInfo::element(clip)),
        ..CustomPart::valid()
    });
    let load = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(b["1"], load["1"]);
    circuit.connect(b["2"], load["2"]);
    circuit.connect(b["2"], v[IndependentSource::N]);
    circuit.label(v[IndependentSource::P], NetLabel::global("IN"));
    circuit.label(b["1"], NetLabel::global("OUT"));
    circuit.label(b["2"], NetLabel::global("GND"));
    // The Fourier coefficients of a sine of 1 clipped at sin(angle), without the factor 2 / pi.
    let angle = 0.5f64.asin();
    let harmonic = |n: f64| {
        ((n - 1.0) * angle).sin() / (n - 1.0) - ((n + 1.0) * angle).sin() / (n + 1.0)
            + 2.0 * 0.5 * (n * angle).cos() / n
    };
    let fundamental = angle + 0.5 * angle.cos();
    let squares: f64 = [3.0, 5.0, 7.0, 9.0]
        .map(|n| harmonic(n).powi(2))
        .iter()
        .sum();
    let expected = squares.sqrt() / fundamental;
    let clipped = thd(&circuit, "OUT", 10).unwrap();
    assert!(
        (clipped - expected).abs() < 0.01 * expected,
        "{clipped} for {expected}"
    );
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
