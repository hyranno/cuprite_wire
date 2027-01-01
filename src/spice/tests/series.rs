//! Resistances and inductances in series with pins ([`SpiceNetlist::with_series`]).

use crate::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    parts::PartExt,
    spice::{
        IndependentSource, ModelSource, PartPinError, Series, SpiceElement, SpiceNetlist,
        SpiceOptions, SpicePartInfo, Waveform,
        analysis::{Ac, Noise, Op, ProbeError, Tran},
        devices::{Capacitor, Inductor, Resistor},
        power::PowerBudget,
        stress::{Quantity, Ratings, StressCheck},
        variation::Parameter,
    },
    subcircuit::{ProbePoint, SubcircuitGenerator},
    test_parts::{CustomPart, spice_netlist},
};

#[track_caller]
fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-3 * expected.abs(),
        "{actual} is not {expected}"
    );
}

/// The lines of `netlist` that it does not have in common with `base`.
fn new_lines(netlist: &SpiceNetlist, base: &SpiceNetlist) -> Vec<String> {
    let base = base.to_string();
    let lines = netlist.to_string();
    (lines.lines())
        .filter(|line| !base.lines().any(|other| other == *line))
        .map(str::to_string)
        .collect()
}

/// A sense resistor of 10 mΩ and a load of 1 Ω in series. The points are the pin of the sense resistor
/// at the load, and a node that is no pin.
#[derive(Debug, Clone)]
struct Sense;

impl SubcircuitGenerator for Sense {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = [ProbePoint; 2];

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        [top, bottom]: [Node; 2],
    ) -> [ProbePoint; 2] {
        let ratings = Ratings::new().power(0.5).voltage(1.0);
        let sense = Resistor0603::new("10m").with_ratings(ratings);
        let sense = c.instantiate_part(Named("r_sense", sense));
        let load = c.instantiate_part(Named("load", Resistor0603::new("1")));
        c.connect(top, sense.p1);
        c.connect(sense.p2, load.p1);
        c.label(load.p1, NetLabel::local("MID"));
        c.connect(load.p2, bottom);
        [sense.p2.into(), top.into()]
    }
}

/// `Sense` as `cc` on 1 V.
fn sense_bench() -> (CircuitBuilder, [ProbePoint; 2]) {
    let mut c = CircuitBuilder::new();
    let ([top, bottom], points) = c.instantiate_probed(Named("cc", Sense));
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(1.0)));
    c.connect(vin.p, top);
    c.connect(vin.n, bottom);
    c.label(vin.n, NetLabel::global("GND"));
    (c, points)
}

#[test]
fn test_lines() {
    let mut c = CircuitBuilder::new();
    let r = c.instantiate_part(Resistor0603::new("50"));
    let x = c.instantiate_part(Resistor0603::new("50"));
    c.connect(r.p1, x.p1);
    c.label(r.p1, NetLabel::global("VCC"));
    c.connect(r.p2, x.p2);
    c.label(r.p2, NetLabel::global("GND"));
    let base = spice_netlist(&c);
    let both = Series::inductance(5e-9).with_resistance(0.02);
    let added = base.with_series(r.p1, both).unwrap();
    assert_eq!(
        new_lines(&added, &base),
        [
            "R1 R1_1_pin 0 50",
            "Rseries_R1_1 VCC R1_1_series 0.02",
            "Lseries_R1_1 R1_1_series R1_1_pin 5e-9",
        ]
    );
    // The ways to give the pin.
    let by_reference = &r.p1;
    for same in [
        base.with_series(by_reference, both),
        base.with_series((&r, "1"), both),
        base.with_series(("/R#1", String::from("1")), both),
    ] {
        assert_eq!(same.unwrap(), added);
    }
    // One more, at the ground, with a value changed afterwards.
    let more = (added.with_series(x.p2, Series::resistance(1.0)).unwrap())
        .with_changed(&x, Parameter::Value, 60.0)
        .unwrap();
    assert_eq!(
        new_lines(&more, &added),
        ["R2 VCC R2_2_pin 60", "Rseries_R2_2 0 R2_2_pin 1"]
    );
    // The netlist it is made from stays as it was.
    assert_eq!(base, spice_netlist(&c));
}

#[test]
fn test_names_in_use() {
    let mut c = CircuitBuilder::new();
    let r = c.instantiate_part(Resistor0603::new("50"));
    let element = SpiceElement::new('R', ["1", "2"], "1");
    let other = c.instantiate_part(CustomPart {
        ref_prefix: "Rseries_R1_",
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    });
    c.label(r.p1, NetLabel::global("r1_1_PIN"));
    c.connect(r.p1, other["1"]);
    c.connect(r.p2, other["2"]);
    c.label(r.p2, NetLabel::global("GND"));
    let base = spice_netlist(&c);
    let added = base.with_series(r.p1, Series::resistance(2.0)).unwrap();
    assert_eq!(
        new_lines(&added, &base),
        ["R1 R1_1_pin_ 0 50", "Rseries_R1_1_ r1_1_PIN R1_1_pin_ 2"]
    );
}

#[test]
fn test_in_subcircuit() {
    let (c, points) = sense_bench();
    let base = spice_netlist(&c);
    let series = Series::resistance(5e-3);
    let added = base.with_series(("/cc/r_sense", "2"), series).unwrap();
    assert_eq!(added, base.with_series(points[0], series).unwrap());
    let by_reference = &points[0];
    assert_eq!(added, base.with_series(by_reference, series).unwrap());

    let deck = added.clone().deck();
    let pin = deck.voltage_at_pin(points[0]).unwrap();
    let net = deck.voltage("/cc/MID").unwrap();
    assert_eq!(deck.voltage(points[0]).unwrap(), net);
    let stress = StressCheck::new(&added).unwrap();
    let op = Op::new().probe(&pin).probe(&net).probes(stress.probes());
    let result = deck.analysis(&op).run().unwrap().result(&op).unwrap();
    let amps = 1.0 / 1.015;
    assert_close(result.get(&net).unwrap(), amps);
    assert_close(result.get(&pin).unwrap(), 1.0 - 10e-3 * amps);
    // The ratings are of the part, without what is in series.
    let report = stress.report_op(&result).unwrap();
    let of_part = |quantity| report.get("/cc/r_sense", quantity).unwrap().value;
    assert_close(of_part(Quantity::Voltage), 10e-3 * amps);
    assert_close(of_part(Quantity::Power), 10e-3 * amps * amps);
}

/// Without something in series, the voltage at the pin is that of the net.
#[test]
fn test_voltage_at_pin() {
    let (c, points) = sense_bench();
    let deck = spice_netlist(&c).deck();
    assert_eq!(
        deck.voltage_at_pin(points[0]).unwrap(),
        deck.voltage("/cc/MID").unwrap()
    );
    assert_eq!(
        deck.voltage_at_pin(("/cc/load", "2")),
        Err(PartPinError::Probe(ProbeError::Ground("GND".into())))
    );
    assert_eq!(deck.voltage_at_pin(points[1]), Err(PartPinError::NotAPin));
}

#[test]
fn test_node_at_pin() {
    let (c, points) = sense_bench();
    let base = spice_netlist(&c);
    let net = base.node("/cc/MID").unwrap();
    assert_eq!(base.node_at_pin(points[0]), Ok(net));
    assert_eq!(base.node_at_pin(("/cc/load", "2")), Ok("0"));

    let added = (base.with_series(points[0], Series::resistance(1.0))).unwrap();
    let inner = added.node_at_pin(points[0]).unwrap();
    assert_ne!(inner, net);
    // The pin may be a value that does not live as long as the node.
    let pin = (String::from("/cc/r_sense"), String::from("2"));
    assert_eq!(added.node_at_pin(pin), Ok(inner));
    assert_eq!(added.node(points[0]), Ok(net));
    assert_eq!(added.node_at_pin(("/cc/load", "1")), Ok(net));

    assert_eq!(added.node_at_pin(points[1]), Err(PartPinError::NotAPin));
    assert!(matches!(
        added.node_at_pin(("/cc/load", "3")),
        Err(PartPinError::UnknownPin { .. })
    ));
    assert!(matches!(
        added.node_at_pin(("/cc/missing", "1")),
        Err(PartPinError::UnknownPart { .. })
    ));
}

/// A capacitor at the node behind an inductance in series is the same as with the inductor in the circuit.
#[test]
fn test_directive_at_pin() {
    /// 50 Ω from the source to a load of 1 kΩ, which is behind 1 µH and has 100 pF in parallel if `by_hand`.
    fn bench(by_hand: bool) -> (SpiceNetlist, Node) {
        let mut c = CircuitBuilder::new();
        let source = c.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
        let feed = c.instantiate_part(Resistor::new(50.0));
        let load = c.instantiate_part(Resistor::new(1e3));
        c.connect(source.p, feed.p);
        if by_hand {
            let l = c.instantiate_part(Inductor::new(1e-6));
            let stray = c.instantiate_part(Capacitor::new(100e-12));
            c.connect(feed.n, l.p);
            c.connect(l.n, load.p);
            c.connect(stray.p, load.p);
            c.connect(stray.n, source.n);
        } else {
            c.connect(feed.n, load.p);
        }
        c.connect(load.n, source.n);
        c.label(source.n, NetLabel::global("GND"));
        (spice_netlist(&c), load.p)
    }
    let gains = |netlist: SpiceNetlist, pin, directive: Option<String>| {
        let mut deck = netlist.deck();
        if let Some(line) = directive {
            deck = deck.directive(line);
        }
        let probe = deck.voltage_at_pin(pin).unwrap();
        let ac = Ac::decade(10, 1e5, 1e9).probe(&probe);
        let result = deck.analysis(&ac).run().unwrap().result(&ac).unwrap();
        let values = result.get(&probe).unwrap().iter();
        values.map(|v| v.norm()).collect::<Vec<f64>>()
    };
    let (ideal, pin) = bench(false);
    let added = ideal.with_series(pin, Series::inductance(1e-6)).unwrap();
    let stray = format!("Cx {} 0 100p", added.node_at_pin(pin).unwrap());
    let actual = gains(added, pin, Some(stray));
    let (by_hand, pin) = bench(true);
    let expected = gains(by_hand, pin, None);
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(&expected) {
        assert_close(*actual, *expected);
    }
    // The resonance at 16 MHz is there.
    assert!(actual.iter().any(|gain| *gain > 1.5), "{actual:?}");
}

/// A 5 V rail with a step of the load, and a capacitor behind an inductance of 5 nH if `by_hand`. Returns the node
/// of the rail and the pin of the capacitor.
fn decoupling(by_hand: bool) -> (SpiceNetlist, [Node; 2]) {
    let mut c = CircuitBuilder::new();
    let supply = c.instantiate_part(IndependentSource::voltage(5.0));
    let feed = c.instantiate_part(Resistor0603::new("100m"));
    let cap = c.instantiate_part(Capacitor0603::new("1u"));
    let step = Waveform::Pulse {
        initial: 0.0,
        pulsed: 1.0,
        delay: 1e-6,
        rise: 10e-9,
        fall: 10e-9,
        width: 20e-9,
        period: 1e-4,
    };
    let load = c.instantiate_part(IndependentSource::current(0.0).with_waveform(step));
    c.connect(supply.p, feed.p1);
    c.connect(feed.p2, load.p);
    c.label(load.p, NetLabel::local("VCC"));
    if by_hand {
        let l = c.instantiate_part(CustomPart {
            ref_prefix: "L",
            spice: Some(SpicePartInfo::element(SpiceElement::new(
                'L',
                ["1", "2"],
                "5n",
            ))),
            ..CustomPart::valid()
        });
        c.connect(load.p, l["1"]);
        c.connect(l["2"], cap.p1);
    } else {
        c.connect(load.p, cap.p1);
    }
    for node in [supply.n, cap.p2, load.n] {
        c.label(node, NetLabel::global("GND"));
    }
    (spice_netlist(&c), [load.p, cap.p1])
}

#[test]
fn test_same_as_a_part_in_the_circuit() {
    // The lowest voltages of the rail and at the capacitor.
    let run = |netlist: SpiceNetlist, [rail, cap]: [Node; 2], uic: bool| {
        let mut deck = netlist.deck();
        let probes = [
            deck.voltage(rail).unwrap(),
            deck.voltage_at_pin(cap).unwrap(),
        ];
        let mut tran = Tran::new(1e-9, 3e-6)
            .with_max_step(1e-9)
            .probes(probes.clone());
        if uic {
            deck = deck.initial_condition(rail, 5.0).unwrap();
            tran = tran.with_uic();
        }
        let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
        probes.map(|probe| result.signal(&probe).unwrap().min().value)
    };
    let (ideal, nodes) = decoupling(false);
    let added = (ideal.with_series(nodes[1], Series::inductance(5e-9))).unwrap();
    let (by_hand, hand_nodes) = decoupling(true);
    let expected = run(by_hand, hand_nodes, false);
    let actual = run(added.clone(), nodes, false);
    assert_close(actual[0], expected[0]);
    assert_close(actual[1], expected[1]);
    assert!(run(ideal, nodes, false)[0] - actual[0] > 0.02);
    // The capacitor starts from the voltage given for the rail, not from 0 V.
    let with_uic = run(added, nodes, true);
    assert!(with_uic[1] > 4.8, "{with_uic:?}");
}

/// A MOSFET whose source and bulk are one pin, with the currents measured at its terminals.
#[test]
fn test_measured_terminals() {
    let element = SpiceElement::new('M', ["1", "3", "2", "2"], "nm")
        .with_model(ModelSource::inline("nm", ".model nm NMOS(vto=1 kp=1)"));
    let fet = CustomPart {
        ref_prefix: "Q",
        pin_ids: vec!["1", "2", "3"],
        ..CustomPart::valid()
    };
    let mut c = CircuitBuilder::new();
    let q = c.instantiate_part(Named("q", fet.with_spice(SpicePartInfo::element(element))));
    let supply = c.instantiate_part(IndependentSource::voltage(3.0));
    c.connect(supply.p, q["1"]);
    c.connect(supply.p, q["3"]);
    c.connect(supply.n, q["2"]);
    c.label(supply.p, NetLabel::global("VCC"));
    c.label(supply.n, NetLabel::global("GND"));
    let options = SpiceOptions::new().measure_power();
    let netlist = c.build(&()).to_netlist().unwrap();
    let base = netlist.to_spice_with(&options).unwrap();
    let added = (base.with_series(q["2"], Series::resistance(1.0)).unwrap())
        .with_series(q["1"], Series::inductance(1e-9))
        .unwrap();

    let budget = PowerBudget::new(&added).unwrap();
    let source = added.clone().deck().voltage_at_pin(q["2"]).unwrap();
    let tran = Tran::new(1e-6, 1e-4).probes(budget.probes()).probe(&source);
    let deck = added.deck();
    let result = (deck.clone().analysis(&tran).run().unwrap())
        .result(&tran)
        .unwrap();
    let report = budget.report(&result).unwrap();
    // The source is at `v`, with the current `v / 1 Ω` = (2 V - v)² / 2.
    let volts = 3.0 - 5f64.sqrt();
    assert_close(result.get(&source).unwrap()[0], volts);
    assert_close(report.supplied(), 3.0 * volts);
    assert_close(report.part(&q).unwrap().average, (3.0 - volts) * volts);
    assert_close(report.in_series(), volts * volts);
    assert!(report.unaccounted().abs() < 1e-6, "{report}");
    assert!(report.warnings().is_empty(), "{report}");
    let line = "in the resistances in series with pins";
    assert!(report.to_string().contains(line), "{report}");

    // The nodes inside the sources that measure the currents start at the voltage of the net too.
    let text = deck.initial_condition("VCC", 3.0).unwrap().to_string();
    for node in ["VCC", "Q1_1_pin", "MQ1_sense1", "MQ1_sense2"] {
        let line = format!(".ic v(\"{node}\")=3\n");
        assert!(text.contains(&line), "{line}{text}");
    }
    assert!(!text.contains("v(\"MQ1_sense3\")"), "{text}");
}

#[test]
fn test_locate() {
    let (c, points) = sense_bench();
    let series = Series::inductance(1e-9).with_resistance(1.0);
    let netlist = spice_netlist(&c).with_series(points[0], series).unwrap();
    let element = netlist.to_string();
    let element = (element
        .lines()
        .find(|line| line.starts_with("Lseries"))
        .unwrap())
    .split(' ')
    .map(str::to_lowercase)
    .collect::<Vec<_>>();
    let branch = format!("{}#branch", element[0]);
    for node in [&element[0], &branch, &element[1], &element[2]] {
        let location = netlist.locate(node).unwrap_or_else(|| panic!("{node}"));
        assert_eq!(location.net, None);
        let text = location.to_string();
        assert!(text.contains("belongs to pin 2 of R"), "{text}");
        assert!(text.contains("(/cc/r_sense)"), "{text}");
    }
    let net = netlist.locate("/cc/mid").unwrap();
    assert_eq!(net.net.as_deref(), Some("/cc/MID"));
}

/// The noise of an added resistance is under the name of its element.
#[test]
fn test_noise_by_part() {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
    let [upper, lower] = ["1k", "1k"].map(|value| c.instantiate_part(Resistor0603::new(value)));
    c.connect(vin.p, upper.p1);
    c.connect(upper.p2, lower.p1);
    c.connect(lower.p2, vin.n);
    c.label(vin.n, NetLabel::global("GND"));
    let deck = (spice_netlist(&c).with_series(upper.p1, Series::resistance(1e3)))
        .unwrap()
        .deck();
    let output = deck.voltage(lower.p1).unwrap();
    let source = deck.source(&vin).unwrap();
    let noise = Noise::decade(&output, &source, 1, 1e3, 1e4).by_part();
    let result = deck.analysis(&noise).run().unwrap().result(&noise).unwrap();
    let parts = format!("{result:?}");
    assert!(parts.to_lowercase().contains("rseries_r1_1"), "{parts}");
}

#[test]
fn test_errors() {
    let (mut c, points) = sense_bench();
    let netlist = spice_netlist(&c);
    let series = Series::inductance(1e-9);
    let fails = |pin: (&str, &str)| netlist.with_series(pin, series).unwrap_err();

    assert_eq!(
        netlist.with_series(points[1], series),
        Err(PartPinError::NotAPin)
    );
    assert_eq!(
        fails(("/r_sense", "2")),
        PartPinError::UnknownPart {
            name: "/r_sense".into(),
            candidates: vec!["/cc/r_sense".into()],
        }
    );
    assert_eq!(
        fails(("/cc/r_sense", "3")),
        PartPinError::UnknownPin {
            instance: "/cc/r_sense".into(),
            pin: "3".into(),
            candidates: vec!["1".into(), "2".into()],
        }
    );
    let once = netlist.with_series(points[0], series).unwrap();
    assert_eq!(
        once.with_series(("/cc/r_sense", "2"), series),
        Err(PartPinError::AlreadyAdded {
            instance: "/cc/r_sense".into(),
            pin: "2".into(),
        })
    );

    let later = c.instantiate_part(Resistor0603::new("1"));
    assert_eq!(
        netlist.with_series(later.p1, series),
        Err(PartPinError::Probe(ProbeError::NodeAddedLater))
    );
    let other = CircuitBuilder::<()>::new().instantiate_part(Resistor0603::new("1"));
    assert_eq!(
        netlist.with_series(other.p1, series),
        Err(PartPinError::Probe(ProbeError::ForeignNode))
    );
    assert_eq!(
        netlist.with_series((&other, "1"), series),
        Err(PartPinError::Probe(ProbeError::ForeignPart))
    );
}

/// The netlist of a part with the pins 1 to 3 on the nets `A`, `B` and `GND`, and the error for each pin.
fn pin_errors(part: CustomPart, info: SpicePartInfo) -> [Option<PartPinError>; 3] {
    let part = CustomPart {
        pin_ids: vec!["1", "2", "3"],
        ..part
    };
    let mut c = CircuitBuilder::new();
    let x = c.instantiate_part(Named("x", part.with_spice(info)));
    for (pin, net) in [("1", "A"), ("2", "B"), ("3", "GND")] {
        c.label(x[pin], NetLabel::global(net));
    }
    let netlist = spice_netlist(&c);
    ["1", "2", "3"].map(|pin| {
        let result = netlist.with_series(x[pin], Series::resistance(1.0));
        result.err()
    })
}

#[test]
fn test_pin_without_effect() {
    // A pin that the model does not have.
    let info = SpicePartInfo::element(SpiceElement::new('R', ["1", "3"], "1k"));
    let not_modeled = pin_errors(CustomPart::valid(), info.with_unused_pins(["2"]));
    assert_eq!(
        not_modeled,
        [
            None,
            Some(PartPinError::NotModeled {
                instance: "/x".into(),
                pin: "2".into(),
                candidates: vec!["1".into(), "3".into()],
            }),
            None
        ]
    );

    // A port named `GND`, and one that the model connects to such a port of another subcircuit.
    let gnd = Some(PartPinError::GndPort {
        instance: "/x".into(),
        pin: "3".into(),
    });
    let own = ".subckt load a b gnd\nR1 a gnd 1k\nR2 b gnd 1k\n.ends";
    let inner = ".subckt load a b ref\nR1 a b 1k\nX1 b ref half\n.ends\n\
                 .subckt half in GND\nR1 in GND 1k\n.ends";
    for text in [own, inner] {
        let element = SpiceElement::new('X', ["1", "2", "3"], "load")
            .with_model(ModelSource::inline("load", text));
        let errors = pin_errors(CustomPart::valid(), SpicePartInfo::element(element));
        assert_eq!(errors, [None, None, gnd.clone()], "{text}");
    }
}

/// Pins that the part connects inside are on one net.
#[test]
fn test_bypassed() {
    let element = SpiceElement::new('R', ["1", "2"], "1k");
    let part = CustomPart {
        pin_ids: vec!["1", "2", "3"],
        internal_connections: vec![vec!["2", "3"]],
        ..CustomPart::valid()
    };
    let mut c = CircuitBuilder::new();
    let info = SpicePartInfo::element(element).with_ignored_pins(["3"]);
    let x = c.instantiate_part(Named("x", part.with_spice(info)));
    c.label(x["1"], NetLabel::global("A"));
    c.label(x["2"], NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let series = Series::resistance(1.0);
    assert!(netlist.with_series(x["1"], series).is_ok());
    assert_eq!(
        netlist.with_series(x["2"], series),
        Err(PartPinError::Bypassed {
            instance: "/x".into(),
            pin: "2".into(),
            others: vec!["3".into()],
        })
    );
}

#[test]
fn test_error_messages() {
    let message = |error: PartPinError| error.to_string();
    let (instance, pin) = (|| "/u1".to_string(), || "5".to_string());
    assert!(message(PartPinError::PinInSubcircuit).contains("(\"/sub/r1\", \"1\")"));
    assert!(message(PartPinError::NotAPin).contains("`c1.p1`"));
    let no_parts = PartPinError::UnknownPart {
        name: instance(),
        candidates: Vec::new(),
    };
    assert!(message(no_parts).ends_with("; the netlist has no simulated part"));
    let bypassed = PartPinError::Bypassed {
        instance: instance(),
        pin: pin(),
        others: vec!["6".into(), "7".into()],
    };
    assert!(message(bypassed).starts_with("/u1 connects the pin \"5\" to 6, 7 inside"));
    let gnd = PartPinError::GndPort {
        instance: instance(),
        pin: pin(),
    };
    assert!(message(gnd).contains("port named `GND`"));
}

#[test]
#[should_panic(expected = "the resistance in series with a pin must be finite and positive: 0")]
fn test_zero_resistance() {
    let _ = Series::inductance(1e-9).with_resistance(0.0);
}

#[test]
#[should_panic(expected = "the inductance in series with a pin must be finite and positive: NaN")]
fn test_inductance_not_a_number() {
    let _ = Series::inductance(f64::NAN);
}
