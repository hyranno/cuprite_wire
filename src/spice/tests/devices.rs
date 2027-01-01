//! Simulations of the devices of [`crate::spice::devices`] and of parameters set per instance.

use super::PSPICE_WINDOW;
use crate::{
    circuit::{CircuitBuilder, Named},
    naming::NetLabel,
    spice::{IndependentSource, ModelSource, Simulator, SpiceElement, SpicePartInfo},
    test_parts::{self, CustomPart, Resistor, deck_of},
};

on_each_simulator!(
    simulate_devices,
    simulate_passives,
    simulate_coupled_inductors,
    simulate_instance_params,
    simulate_misread_names,
);

/// The ideal parts have their values, tolerances and initial conditions in ngspice, and do not change the
/// references of a circuit under test.
fn simulate_passives(simulator: &dyn Simulator) {
    use crate::{
        basic::Resistor0603,
        parts::PartExt,
        spice::{
            analysis::{Op, Tran},
            devices::{Capacitor, Inductor, Resistor},
            variation::Parameter,
        },
    };
    let close = |actual: f64, expected: f64| {
        assert!(
            (actual - expected).abs() < 2e-3 * expected.abs(),
            "{actual} is not {expected}"
        );
    };
    let mut c = CircuitBuilder::new();
    let source = c.instantiate_part(IndependentSource::voltage(3.0));
    let upper = c.instantiate_part(Resistor::new(1e3));
    let under_test = c.instantiate_part(Named("under_test", Resistor0603::new("2k")));
    c.connect(source.p, upper.p);
    c.connect(upper.n, under_test.p1);
    // An RC and an RL circuit of 1 ms that discharge from 2 V and 20 mA.
    let cap = c.instantiate_part(Capacitor::new(1e-6).with_spice_params([("ic", "2")]));
    let r_cap = c.instantiate_part(Resistor::new(1e3));
    c.connect(cap.p, r_cap.p);
    let coil = c.instantiate_part(Inductor::new(0.1).with_spice_params([("ic", "20m")]));
    let r_coil = c.instantiate_part(Resistor::new(100.0));
    c.connect(coil.p, r_coil.p);
    for node in [source.n, under_test.p2, cap.n, r_cap.n, coil.n, r_coil.n] {
        c.label(node, NetLabel::global("GND"));
    }
    let netlist = c.build(&()).to_netlist().unwrap();
    let references: Vec<&str> = (netlist.components.iter())
        .map(|component| component.ref_name.as_str())
        .collect();
    for reference in ["R1", "RIDEAL1", "RIDEAL3", "CIDEAL1", "LIDEAL1"] {
        assert!(references.contains(&reference), "{references:?}");
    }

    let spice = netlist.to_spice().unwrap();
    let divided = |spice: crate::spice::SpiceNetlist| {
        let deck = spice.deck();
        let out = deck.voltage(upper.n).unwrap();
        let current = deck.device_parameter(&upper, "i").unwrap();
        let op = Op::new().probe(&out).probe(&current);
        let result = (simulator.run(&deck.analysis(&op)).unwrap())
            .result(&op)
            .unwrap();
        [&out, &current].map(|probe| result.get(probe).unwrap())
    };
    let [volts, amperes] = divided(spice.clone());
    close(volts, 2.0);
    close(amperes, 1e-3);
    let changed = spice.with_changed(&upper, Parameter::Value, 2e3).unwrap();
    close(divided(changed)[0], 1.5);

    let deck = spice.deck();
    let probes = [cap.p, coil.p].map(|node| deck.voltage(node).unwrap());
    let tran = (Tran::new(1e-6, 1e-3).with_max_step(1e-6).with_uic()).probes(probes.clone());
    let result = (simulator.run(&deck.analysis(&tran)).unwrap())
        .result(&tran)
        .unwrap();
    let [cap, coil] = probes.map(|probe| result.signal(&probe).unwrap().final_value());
    let decay = (-1f64).exp();
    close(cap, 2.0 * decay);
    // The current from `p` to `n` comes out of the resistor.
    close(coil, -2.0 * decay);
}

/// The stray coupling of two inductors added as a `K` line, as `doc/spice_netlist_usage.md`
/// section 3.6 shows, and the same coupling inside a [`Behavioral`](crate::spice::devices::Behavioral).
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
        .map(|name| deck.voltage(format!("/{name}")).unwrap())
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

/// Nets named as functions and variables of ngspice can be read by the expression of a `B` source.
/// If a new version of ngspice misreads another name, `spice_node_name` must change it too.
fn simulate_misread_names(simulator: &dyn Simulator) {
    use crate::spice::{analysis::Op, devices::Behavioral};
    let names = "limit temper gauss agauss unif aunif time pi e min max abs sin hertz boltz c kelvin \
                 echarge ln log u if pwl pow table v i temp tnom planck nint sgn uramp ddt yes no \
                 true false";
    let mut c = CircuitBuilder::new();
    let mut nets = Vec::new();
    for (i, name) in names.split_whitespace().enumerate() {
        let value = 1.0 + i as f64;
        let source = c.instantiate_part(IndependentSource::voltage(value));
        let double = Behavioral::new(["a", "o"], ["B1 o 0 V = max(V(a), 0) + V(a)", "R1 o 0 1k"]);
        let double = c.instantiate_part(double);
        c.label(
            source[IndependentSource::P],
            NetLabel::local(name.to_uppercase()),
        );
        c.label(source[IndependentSource::N], NetLabel::global("GND"));
        c.connect(source[IndependentSource::P], double["a"]);
        c.label(double["o"], NetLabel::local(format!("OUT{i}")));
        nets.push((name, format!("/OUT{i}"), 2.0 * value));
    }
    let deck = deck_of(&c);
    let probes: Vec<_> = nets
        .iter()
        .map(|(_, net, _)| deck.voltage(net).unwrap())
        .collect();
    let op = Op::new().probes(probes.clone());
    let sim = simulator.run(&deck.analysis(&op)).unwrap();
    let result = sim.result(&op).unwrap();
    for ((name, _, expected), probe) in nets.iter().zip(&probes) {
        let value = result.get(probe).unwrap();
        assert!((value - expected).abs() < 1e-6, "{name}: {value}");
    }
}
