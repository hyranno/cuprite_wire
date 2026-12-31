use super::*;
use crate::{
    basic::{Capacitor0603, DiodeSod123, Resistor0603},
    circuit::{CircuitBuilder, Named, Node, PinNodes},
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, SpiceDeck, SpiceElement, SpiceOptions, SpicePartInfo, Waveform,
        analysis::{Dc, Tran},
        devices::Behavioral,
    },
    subcircuit::SubcircuitGenerator,
    test_parts::CustomPart,
};

#[track_caller]
fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-3 * expected.abs() + 1e-12,
        "{actual} is not {expected}"
    );
}

fn deck(c: &CircuitBuilder, options: &SpiceOptions) -> SpiceDeck {
    let netlist = c.clone().build(&()).to_netlist().unwrap();
    netlist.to_spice_with(options).unwrap().deck()
}

fn measured(c: &CircuitBuilder) -> SpiceDeck {
    deck(c, &SpiceOptions::new().measure_power())
}

fn run(deck: &SpiceDeck, budget: &PowerBudget, stop: f64) -> PowerReport {
    let tran = Tran::new(stop / 100.0, stop).probes(budget.probes());
    let result = deck
        .clone()
        .analysis(&tran)
        .run()
        .unwrap()
        .result(&tran)
        .unwrap();
    budget.report(&result).unwrap()
}

fn report(c: &CircuitBuilder, stop: f64) -> PowerReport {
    let deck = measured(c);
    run(&deck, &PowerBudget::new(deck.netlist()).unwrap(), stop)
}

/// A circuit with its ground, to put parts between a net and it.
struct Bench(CircuitBuilder, Node);

impl Bench {
    fn new() -> Self {
        let mut c = CircuitBuilder::new();
        let r = c.instantiate_part(Named("ground", Resistor0603::new("1")));
        c.connect(r.p1, r.p2);
        c.label(r.p1, NetLabel::global("GND"));
        Bench(c, r.p1)
    }
}

/// Every kind of element that ngspice tells the current of, against the hand calculation; the sum
/// over all of them is 0.
#[test]
fn test_elements() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    c.connect(vin.n, gnd);
    let two = |device, args: &str| CustomPart {
        pin_ids: vec!["1", "2"],
        kicad: None,
        spice: Some(SpicePartInfo::element(SpiceElement::new(
            device,
            ["1", "2"],
            args,
        ))),
        ..CustomPart::valid()
    };
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    c.connect(r.p1, vin.p);
    c.connect(r.p2, gnd);
    let i = c.instantiate_part(Named("i", IndependentSource::current(1e-3)));
    c.connect(i.p, vin.p);
    c.connect(i.n, gnd);
    let b = c.instantiate_part(Named("b", two('B', "I=2m")));
    let g = c.instantiate_part(Named(
        "g",
        CustomPart {
            pin_ids: vec!["1", "2"],
            kicad: None,
            spice: Some(SpicePartInfo::element(SpiceElement::new(
                'G',
                ["1", "2", "1", "2"],
                "1m",
            ))),
            ..CustomPart::valid()
        },
    ));
    for part in [b.nodes(), g.nodes()] {
        c.connect(part["1"], vin.p);
        c.connect(part["2"], gnd);
    }
    let v = c.instantiate_part(Named("bv", two('B', "V=3")));
    let load = c.instantiate_part(Named("load", Resistor0603::new("1k")));
    c.connect(v["1"], load.p1);
    c.connect(v["2"], gnd);
    c.connect(load.p2, gnd);
    let x = c.instantiate_part(Named("x", Behavioral::new(["a", "b"], ["R1 a b 500"])));
    c.connect(x["a"], vin.p);
    c.connect(x["b"], gnd);
    let d = c.instantiate_part(Named("d", DiodeSod123::new("D")));
    let rd = c.instantiate_part(Named("rd", Resistor0603::new("1k")));
    c.connect(rd.p1, vin.p);
    c.connect(rd.p2, d.a);
    c.connect(d.k, gnd);

    let report = report(&c, 1e-3);
    let power = |name: &str| report.part(name).unwrap().average;
    assert_close(power("/r"), 25e-3);
    assert_close(power("/i"), 5e-3);
    assert_close(power("/b"), 10e-3);
    assert_close(power("/g"), 25e-3);
    assert_close(power("/bv"), -9e-3);
    assert_close(power("/load"), 9e-3);
    assert_close(power("/x"), 50e-3);
    assert!((0.5e-3..5e-3).contains(&power("/d")), "{report}");
    let supply = report.supply(&vin).unwrap();
    assert_close(supply.average_power, -power("/vin"));
    assert_close(supply.average_current, supply.average_power / 5.0);
    assert_close(supply.charge, supply.average_current * 1e-3);
    assert_close(report.supplied(), supply.average_power + 9e-3);
    assert!(
        report.unaccounted().abs() < 1e-4 * report.supplied(),
        "{report}"
    );
    assert!(report.warnings().is_empty(), "{report}");
    assert_eq!(report.supply("V1").unwrap(), supply);
    assert_close(report.part(&r).unwrap().share, 25e-3 / report.supplied());
    // A current source has no `i(...)`.
    assert!(matches!(
        report.supply(&i),
        Err(ProbeError::UnknownVoltageSource { candidates, .. }) if candidates.len() == 1
    ));
}

/// The current of a source with a waveform, whose `@i[c]` and `@i[p]` are 0 in ngspice.
#[test]
fn test_pulsed_current_source() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(3.0)));
    let load = c.instantiate_part(Named(
        "load",
        IndependentSource::current(0.0).with_waveform(Waveform::Pulse {
            initial: 0.0,
            pulsed: 10e-3,
            delay: 0.0,
            rise: 1e-6,
            fall: 1e-6,
            width: 0.249e-3,
            period: 1e-3,
        }),
    ));
    c.connect(vin.p, load.p);
    c.connect(vin.n, gnd);
    c.connect(load.n, gnd);
    let report = report(&c, 4e-3);
    let power = report.part(&load).unwrap().average;
    assert!((power / 7.5e-3 - 1.0).abs() < 0.01, "{report}");
}

/// An RC low-pass charged from 0: the window with the charging gives a warning, one after it none.
#[test]
fn test_stored_energy() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named(
        "vin",
        IndependentSource::voltage(0.0).with_waveform(Waveform::Pwl(vec![(0.0, 0.0), (1e-6, 5.0)])),
    ));
    let meter = c.instantiate_part(Named("meter", Ammeter));
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    let cap = c.instantiate_part(Named("cap", Capacitor0603::new("1u")));
    let load = c.instantiate_part(Named("load", Resistor0603::new("99k")));
    c.connect(vin.p, meter.p);
    c.connect(meter.n, r.p1);
    c.connect(r.p2, cap.p1);
    c.connect(r.p2, load.p1);
    for node in [vin.n, cap.p2, load.p2] {
        c.connect(node, gnd);
    }
    let deck = measured(&c);
    let budget = PowerBudget::new(deck.netlist()).unwrap();
    let whole = run(&deck, &budget, 20e-3);
    // Half of C V² goes into the capacitor (at 4.95 V).
    let energy = 0.5 * 1e-6 * 4.95_f64.powi(2);
    assert!(
        (whole.stored() * 20e-3 / energy - 1.0).abs() < 0.01,
        "{whole}"
    );
    assert_eq!(whole.part(&cap).unwrap().average, 0.0);
    assert!(
        matches!(whole.warnings(), [PowerWarning::Stored { watts, .. }] if *watts > 0.0),
        "{whole}"
    );
    assert!(
        whole
            .to_string()
            .contains("warning: the capacitors and inductors store")
    );
    assert!(
        run(&deck, &budget.clone().tolerance(0.9), 20e-3)
            .warnings()
            .is_empty()
    );

    let settled = run(&deck, &budget.window(15e-3..), 20e-3);
    assert!(settled.warnings().is_empty(), "{settled}");
    let supply = settled.supply(&vin).unwrap();
    assert_close(supply.average_current, 50e-6);
    assert_close(supply.duration, 5e-3);
    // 50 uA for the time of the window, then 1 uA.
    assert_close(
        supply.average_current_every(1.0, 1e-6),
        50e-6 * 5e-3 + 1e-6 * 0.995,
    );
}

/// The parts inside a subcircuit, and one named like it.
#[derive(Debug, Clone)]
struct Divider;

impl SubcircuitGenerator for Divider {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [upper, lower]: [Node; 2]) {
        let r1 = c.instantiate_part(Named("r1", Resistor0603::new("1k")));
        let r2 = c.instantiate_part(Named("r2", Resistor0603::new("4k")));
        c.connect(r1.p2, r2.p1);
        c.connect(upper, r1.p1);
        c.connect(lower, r2.p2);
    }
}

/// The table, with a subcircuit instance.
#[test]
fn test_subcircuit_and_table() {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    let [top, bottom] = c.instantiate_subcircuit(Named("sense", Divider));
    let other = c.instantiate_part(Named("sense2", Resistor0603::new("5k")));
    let tiny = c.instantiate_part(Named("tiny", Resistor0603::new("100Meg")));
    for node in [top, other.p1, tiny.p1] {
        c.connect(vin.p, node);
    }
    for node in [bottom, other.p2, tiny.p2] {
        c.connect(vin.n, node);
    }
    c.label(vin.n, NetLabel::global("GND"));
    let report = report(&c, 1e-3);
    let sense = report.subcircuit("/sense").unwrap();
    assert_eq!(sense.parts, 2);
    assert_close(sense.average, 5e-3);
    assert_close(sense.share, 0.5);
    for missing in ["/sens", "/sense2"] {
        assert!(matches!(
            report.subcircuit(missing),
            Err(ProbeError::UnknownPart { .. })
        ));
    }
    let error = report.part("/sense/r3").unwrap_err().to_string();
    assert!(error.contains("/sense/r1, /sense/r2"), "{error}");
    let table = report.to_string();
    let position = |text: &str| {
        table
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {table}"))
    };
    assert!(position("V1 (/vin), 0.002 A") < position("parts:"));
    assert!(position("(/sense2)") < position("(/sense/r2)"));
    assert!(position("(/sense/r2)") < position("(/sense/r1)"));
    assert!(position("(/sense/r1)") < position("1 part below 0.1 % each"));
    assert!(!table.contains("warning"), "{table}");
}

/// A circuit without power: no 0 has a sign.
#[test]
fn test_no_power() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(0.0)));
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    let cap = c.instantiate_part(Named("cap", Capacitor0603::new("1u")));
    c.connect(vin.p, r.p1);
    c.connect(r.p2, cap.p1);
    for node in [vin.n, cap.p2] {
        c.connect(node, gnd);
    }
    let report = report(&c, 1e-3);
    assert_eq!(report.unaccounted(), 0.0);
    assert!(!report.to_string().contains("-0"), "{report}");
}

/// Without `measure_power`, a part that needs it is an error, and a circuit without one is not.
#[test]
fn test_measure_power_forgotten() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    c.connect(vin.n, gnd);
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    c.connect(vin.p, r.p1);
    c.connect(r.p2, gnd);
    assert!(PowerBudget::new(deck(&c, &SpiceOptions::new()).netlist()).is_ok());
    let x = c.instantiate_part(Named("x", Behavioral::new(["a", "b"], ["R1 a b 1k"])));
    c.connect(x["a"], vin.p);
    c.connect(x["b"], gnd);
    let error = PowerBudget::new(deck(&c, &SpiceOptions::new()).netlist()).unwrap_err();
    assert_eq!(
        error,
        ProbeError::PowerNotMeasured {
            parts: vec!["/x".into()]
        }
    );
    assert!(error.to_string().contains("measure_power()"));
    assert!(PowerBudget::new(measured(&c).netlist()).is_ok());
}

/// A model that drives its output from nowhere, and a transmission line whose power is not known.
#[test]
fn test_warnings() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    c.connect(vin.n, gnd);
    let buffer = c.instantiate_part(Named(
        "buffer",
        Behavioral::new(["i", "o", "ref"], ["B1 o ref V = V(i, ref)"]),
    ));
    let load = c.instantiate_part(Named("load", Resistor0603::new("1k")));
    c.connect(buffer["i"], vin.p);
    c.connect(buffer["o"], load.p1);
    c.connect(buffer["ref"], gnd);
    c.connect(load.p2, gnd);
    let deck = measured(&c);
    let budget = PowerBudget::new(deck.netlist()).unwrap();
    let report = run(&deck, &budget, 1e-3);
    assert!(
        matches!(report.warnings(), [PowerWarning::Delivers { instance, .. }] if instance == "/buffer"),
        "{report}"
    );
    let allowed = budget.clone().allow_delivery(&buffer).unwrap();
    assert!(run(&deck, &allowed, 1e-3).warnings().is_empty());
    assert!(budget.allow_delivery("/bufer").is_err());

    let line = c.instantiate_part(Named(
        "line",
        CustomPart {
            pin_ids: vec!["1", "2"],
            kicad: None,
            spice: Some(SpicePartInfo::element(SpiceElement::new(
                'T',
                ["1", "2", "1", "2"],
                "z0=50 td=10u",
            ))),
            ..CustomPart::valid()
        },
    ));
    let series = c.instantiate_part(Named("series", Resistor0603::new("1k")));
    c.connect(vin.p, series.p1);
    c.connect(series.p2, line["1"]);
    c.connect(line["2"], gnd);
    let deck = measured(&c);
    let budget = PowerBudget::new(deck.netlist()).unwrap();
    let report = run(&deck, &budget, 1e-3);
    assert!(!report.part("/line").unwrap().measured);
    assert!(report.to_string().contains("not measured: "), "{report}");
}

#[test]
fn test_dc_sweep() {
    let Bench(mut c, gnd) = Bench::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    let r = c.instantiate_part(Named("r", Resistor0603::new("1k")));
    c.connect(vin.p, r.p1);
    c.connect(vin.n, gnd);
    c.connect(r.p2, gnd);
    let deck = measured(&c);
    let budget = PowerBudget::new(deck.netlist()).unwrap();
    let dc = Dc::new(&deck.source(&vin).unwrap(), 0.0, 5.0, 1.0).probes(budget.probes());
    let result = deck
        .clone()
        .analysis(&dc)
        .run()
        .unwrap()
        .result(&dc)
        .unwrap();
    let error = budget.report(&result).unwrap_err().to_string();
    assert!(error.contains("needs a transient analysis"), "{error}");
}

#[test]
fn test_battery_life() {
    assert_close(battery_life_hours(0.22, 1e-3), 220.0);
    let panics = |f: fn()| std::panic::catch_unwind(f).is_err();
    assert!(panics(|| {
        battery_life_hours(0.22, 0.0);
    }));
    assert!(panics(|| {
        battery_life_hours(f64::NAN, 1.0);
    }));
}
