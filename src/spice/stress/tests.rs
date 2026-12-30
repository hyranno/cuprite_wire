use super::*;
use crate::{
    basic::{Capacitor0603, DiodeSod123, Inductor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node, PartNodes},
    error::CircuitErrorKind,
    naming::NetLabel,
    parts::{Part, PartExt},
    spice::{
        IndependentSource, SpiceElement, SpicePartInfo, Waveform,
        analysis::{Dc, Op, Tran},
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{Capacitor, Resistor, spice_netlist},
};

pub(super) fn close(actual: f64, expected: f64, relative: f64) -> bool {
    (actual / expected - 1.0).abs() < relative
}

/// `source` from `IN` to `GND`, then two 100 Ω 0603 resistors in series, `/r1` from `IN` to `MID`
/// and `/r2` from `MID` to `GND`.
fn divider(source: IndependentSource) -> SpiceNetlist {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", source));
    let r1 = c.instantiate_part(Named("r1", Resistor0603::new("100")));
    let r2 = c.instantiate_part(Named("r2", Resistor0603::new("100")));
    c.connect(v[IndependentSource::P], r1["1"]);
    c.connect(r1["2"], r2["1"]);
    c.label(v[IndependentSource::P], NetLabel::global("IN"));
    c.label(r1["2"], NetLabel::global("MID"));
    c.label(r2["2"], NetLabel::global("GND"));
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    spice_netlist(&c)
}

#[test]
fn test_ratings() {
    let ratings = Ratings::new().power(0.1).voltage(75.0);
    assert_eq!(ratings.get(Quantity::Power), Some(0.1));
    assert_eq!(ratings.get(Quantity::Current), None);
    assert_eq!(ratings.to_string(), "0.1 W, 75 V");
    assert_eq!(Ratings::new().to_string(), "no ratings");
    let merged = ratings.merged(Ratings::new().power(0.25).current(1.0));
    assert_eq!(
        merged,
        Ratings::new().power(0.25).voltage(75.0).current(1.0)
    );
    assert_eq!(
        Ratings::new().current(0.5).rms_current(0.2).to_string(),
        "0.5 A, 0.2 A RMS"
    );
    let panics = |f: fn()| std::panic::catch_unwind(f).is_err();
    assert!(panics(|| {
        let _ = Ratings::new().power(0.0);
    }));
    assert!(panics(|| {
        let _ = Ratings::new().voltage(-1.0);
    }));
    assert!(panics(|| {
        let _ = Ratings::new().current(f64::NAN);
    }));
}

/// The ratings of a type, replaced per quantity by those of the instance.
#[test]
fn test_ratings_of_parts() {
    let ratings = |part: &dyn crate::parts::Part| match part.spice() {
        Some(SpicePartInfo::Elements { ratings, .. }) => ratings,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        ratings(&Resistor0603::new("1k")),
        Ratings::new().power(0.1).voltage(75.0)
    );
    let part = Resistor0603::new("1k")
        .with_ratings(Ratings::new().power(0.25))
        .with_ratings(Ratings::new().current(0.5));
    assert_eq!(
        ratings(&part),
        Ratings::new().power(0.25).voltage(75.0).current(0.5)
    );
    assert_eq!(ratings(&Resistor("1k")), Ratings::new());
}

/// A resistor array, which is two resistors with the pins `1`-`4` and `2`-`3`, the second with ten
/// times the resistance of the first.
#[derive(Debug, Clone)]
struct Array;

impl Part for Array {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "RN".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        ["1", "2", "3", "4"].map(String::from).into()
    }
    fn value(&self) -> String {
        "100".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::elements([
            SpiceElement::new('R', ["1", "4"], "100").with_suffix("a"),
            SpiceElement::new('R', ["2", "3"], "1k").with_suffix("b"),
        ]))
    }
}

/// A power rating of a capacitor and a current rating of a source cannot be checked.
#[test]
fn test_invalid_ratings() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named(
        "vin",
        IndependentSource::voltage(1.0).with_ratings(Ratings::new().current(1.0)),
    ));
    let cap = c.instantiate_part(Named(
        "c",
        Capacitor("1u").with_ratings(Ratings::new().power(1.0).voltage(10.0)),
    ));
    c.connect(v[IndependentSource::P], cap["1"]);
    c.label(cap["2"], NetLabel::global("GND"));
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    let errors = c.build(&()).to_netlist().unwrap().to_spice().unwrap_err();
    let reasons: Vec<String> = errors
        .errors
        .iter()
        .map(|e| match &e.kind {
            CircuitErrorKind::InvalidRating { ref_name, reason } => format!("{ref_name}: {reason}"),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(
        reasons[1].starts_with(
            "V1: a current rating needs R, C, L, D, Q, M, J, Z, S or X elements, not V"
        ),
        "{reasons:?}"
    );
    assert!(
        reasons[0].starts_with("C1: a power rating needs R, D, Q, M, J, Z, S or X elements, not C"),
        "{reasons:?}"
    );
    let reason = check_ratings(
        &Ratings::new().rms_current(1.0),
        ['R', 'Q', 'I'].into_iter(),
    );
    assert!(
        reason.unwrap_err().starts_with(
            "an RMS current rating needs R, C, L, D, Q, M, J, Z, S or X elements, not I"
        )
    );
}

/// The ratings of a part stay when its SPICE description is replaced, as far as the new elements can be
/// checked for them.
#[test]
fn test_ratings_kept_by_with_spice() {
    use crate::error::CircuitWarningKind;

    // The ratings of the part in the netlist, and the quantities of the warnings.
    let ratings = |part: crate::parts::Overridden<_>| {
        let mut c = CircuitBuilder::new();
        let r: crate::basic::Resistor0603Nodes = c.instantiate_part(part);
        c.label(r["1"], NetLabel::global("IN"));
        c.label(r["2"], NetLabel::global("GND"));
        let netlist = spice_netlist(&c);
        let left_out: Vec<Quantity> = (netlist.warnings().iter())
            .flat_map(|warning| match &warning.kind {
                CircuitWarningKind::RatingsNotMeasured { quantities, .. } => quantities.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        (netlist.simulated_parts()[0].ratings, left_out)
    };
    let part = || Resistor0603::new("100");
    let element =
        |device, args: &str| SpicePartInfo::element(SpiceElement::new(device, ["1", "2"], args));
    let own = Ratings::new().power(0.1).voltage(75.0);
    assert_eq!(
        ratings(part().dnp().with_spice(element('R', "90"))),
        (own, vec![])
    );
    assert_eq!(
        ratings(part().with_behavioral(["R1 1 2 90"])),
        (own, vec![])
    );
    // Those of the new description and of the instance replace them.
    let spice = element('R', "90").with_ratings(Ratings::new().power(0.5));
    assert_eq!(
        ratings(part().with_spice(spice.clone())),
        (own.power(0.5), vec![])
    );
    let part_of_instance = part()
        .with_ratings(Ratings::new().power(0.25))
        .with_spice(spice);
    assert_eq!(ratings(part_of_instance), (own.power(0.25), vec![]));
    // The power of a `B` element cannot be checked.
    assert_eq!(
        ratings(part().with_spice(element('B', "I = V(IN)/90"))),
        (Ratings::new().voltage(75.0), vec![Quantity::Power])
    );
    assert_eq!(
        part().with_spice(SpicePartInfo::Excluded).spice(),
        Some(SpicePartInfo::Excluded)
    );
}

#[test]
fn test_probes_are_saved() {
    let netlist = divider(IndependentSource::voltage(10.0));
    let deck = netlist.deck();
    let power = deck.device_parameter("/r1", "p").unwrap();
    assert_eq!(power.expression(), "@R1[p]");
    let tran = Tran::new(1e-6, 1e-5).probe(&power);
    let text = deck.clone().analysis(&tran).to_string();
    assert!(
        text.contains("save all @R1[p]\ntran 1e-6 1e-5\nwrdata analysis1.txt @R1[p]\n"),
        "{text}"
    );
    let error = deck.device_parameter("/nothing", "p").unwrap_err();
    assert_eq!(
        error.to_string(),
        "no element named \"/nothing\" (give the element name, e.g. `R1`, or the instance path \
         of a part with one element, e.g. `/sub/r1`); the elements are R1 (/r1), R2 (/r2), V1 (/vin)"
    );
}

/// 10 V across two 100 Ω resistors: 50 mA, 5 V and 0.25 W each, over the 0.1 W of 0603 resistors.
#[test]
fn test_operating_point() {
    let netlist = divider(IndependentSource::voltage(10.0));
    let check = StressCheck::new(&netlist).unwrap();
    assert_eq!(check.unrated().len(), 1);
    assert_eq!(check.unrated()[0].instance, "/vin");
    let op = Op::new().probes(check.probes());
    let sim = netlist.deck().analysis(&op).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    assert_eq!(report.items().len(), 4);
    let power = report.get("/r1", Quantity::Power).unwrap();
    assert!(close(power.value, 0.25, 1e-6), "{power}");
    assert!(!power.passed());
    assert!(close(power.ratio(), 2.5, 1e-6));
    let voltage = report.get("/r2", Quantity::Voltage).unwrap();
    assert!(close(voltage.value, 5.0, 1e-6), "{voltage}");
    assert!(voltage.passed());
    assert!(!report.passed());
    assert_eq!(report.violations().count(), 2);
    // `file!()` has the path separator of the platform, as the locations do.
    let text = report.to_string();
    let expected = format!(
        "stress: 2 of 4 quantities over their limits\n\
         error: R1 (/r1): power 0.25 W is 250 % of the rating 0.1 W\n  at {}:",
        file!()
    );
    assert!(text.starts_with(&expected), "{text}");
    assert!(
        text.ends_with("\nnot checked (no ratings): V1 (/vin)"),
        "{text}"
    );
}

/// A sine of 2 V amplitude across 2 × 100 Ω: 1 V amplitude and 5 mW on average across each.
#[test]
fn test_transient_with_derating_and_window() {
    let netlist = divider(
        IndependentSource::voltage(0.0).with_waveform(Waveform::Sin {
            offset: 0.0,
            amplitude: 2.0,
            frequency: 1e3,
            delay: 0.0,
            damping: 0.0,
            phase: 0.0,
        }),
    );
    let check = StressCheck::new(&netlist)
        .unwrap()
        .derating(0.1)
        .window(1e-3..3e-3);
    let tran = Tran::new(1e-6, 3e-3).probes(check.probes());
    let sim = netlist.deck().analysis(&tran).run().unwrap();
    let result = sim.result(&tran).unwrap();
    let report = check.report(&result).unwrap();
    assert!(report.passed(), "{report}");
    let power = report.get("/r1", Quantity::Power).unwrap();
    assert!(close(power.value, 5e-3, 1e-3), "{power}");
    assert!(close(power.peak, 10e-3, 1e-3), "{power}");
    assert!(close(power.limit, 0.01, 1e-12), "{power}");
    let voltage = report.get("/r1", Quantity::Voltage).unwrap();
    assert!(close(voltage.value, 1.0, 1e-3), "{voltage}");
    let at = voltage.peak_at.unwrap();
    assert!((1e-3..=3e-3).contains(&at), "{at}");
    // The same result with less of the ratings: the average power is over 4 % of 0.1 W.
    let report = check.clone().derating(0.04).report(&result).unwrap();
    assert_eq!(report.derating(), 0.04);
    let violations: Vec<(&str, Quantity)> = report
        .violations()
        .map(|item| (item.instance.as_str(), item.quantity))
        .collect();
    assert_eq!(
        violations,
        [("/r1", Quantity::Power), ("/r2", Quantity::Power)]
    );
    let text = report.to_string();
    // Which of the equal peaks of the sine is the highest depends on the last digits.
    let at = report.get("/r1", Quantity::Power).unwrap().peak_at.unwrap();
    let expected = format!(
        "stress: 2 of 4 quantities over their limits (derating 0.04)\n\
         error: R1 (/r1): power 0.005 W on average is 5 % of the rating 0.1 W (peak 0.01 W at \
         {:.4} s), limit 0.004 W\n",
        Sig(at)
    );
    assert!(text.starts_with(&expected), "{text}");
}

/// Each point of a DC sweep is a steady state: the power is compared at its peak. Up to 5 V across
/// 2 × 100 Ω, each dissipates 62.5 mW at most, but 21 mW on average over the sweep.
#[test]
fn test_dc_sweep() {
    let netlist = divider(IndependentSource::voltage(0.0));
    let check = StressCheck::new(&netlist).unwrap().derating(0.5);
    let deck = netlist.deck();
    let dc = Dc::new(&deck.source("/vin").unwrap(), 0.0, 5.0, 0.5).probes(check.probes());
    let result = deck.analysis(&dc).run().unwrap().result(&dc).unwrap();
    let report = check.report(&result).unwrap();
    let power = report.get("/r1", Quantity::Power).unwrap();
    assert!(close(power.value, 0.0625, 1e-6), "{power}");
    assert_eq!(power.peak_at, Some(5.0));
    assert!(!power.passed());
    assert_eq!(
        power.to_string(),
        "R1 (/r1): power 0.0625 W is 62 % of the rating 0.1 W (peak 0.0625 W at the swept value 5), \
         limit 0.05 W"
    );
    assert!(check.derating(0.7).report(&result).unwrap().passed());
}

/// The RMS current is measured over the window: 10 mA of amplitude give 7.07 mA, and the peak is in
/// the report.
#[test]
fn test_rms_current() {
    let mut c = CircuitBuilder::new();
    let sine = IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 1.0, 1e3));
    let v = c.instantiate_part(Named("vin", sine));
    let ratings = Ratings::new().current(0.02).rms_current(0.005);
    let array = c.instantiate_part(Named("rn", Array.with_ratings(ratings)));
    let cap = c.instantiate_part(Named("c", Capacitor("1u").with_ratings(ratings)));
    for pin in [array["1"], array["2"], cap["1"]] {
        c.connect(v[IndependentSource::P], pin);
    }
    for pin in [v[IndependentSource::N], array["3"], array["4"], cap["2"]] {
        c.label(pin, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let check = StressCheck::new(&netlist).unwrap().window(1e-3..3e-3);
    let tran = Tran::new(1e-5, 3e-3)
        .with_max_step(1e-5)
        .probes(check.probes());
    let sim = netlist.deck().analysis(&tran).run().unwrap();
    let report = check.report(&sim.result(&tran).unwrap()).unwrap();

    // The largest of the two resistors, 10 mA and 1 mA.
    let rms = report.get("/rn", Quantity::RmsCurrent).unwrap();
    assert!(close(rms.value, 0.01 / 2f64.sqrt(), 2e-3), "{rms}");
    assert!(close(rms.peak, 0.01, 2e-3), "{rms}");
    assert!(!rms.passed());
    let text = rms.to_string();
    assert!(text.starts_with("RN1 (/rn): RMS current 0.007"), "{text}");
    assert!(
        text.contains(" A is 141 % of the rating 0.005 A (peak 0.0"),
        "{text}"
    );
    // The peak current is within its own rating.
    assert!(report.get("/rn", Quantity::Current).unwrap().passed());
    // The ripple current of the capacitor: 2π · 1 kHz · 1 µF · 1 V = 6.28 mA of amplitude.
    let ripple = report.get("/c", Quantity::RmsCurrent).unwrap();
    let expected = std::f64::consts::TAU * 1e-3 / 2f64.sqrt();
    assert!(close(ripple.value, expected, 5e-3), "{ripple}");
    assert!(ripple.passed());
}

/// At an operating point the RMS current is the magnitude of the current, and over a DC sweep its
/// peak.
#[test]
fn test_rms_current_of_steady_states() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(-1.0)));
    let ratings = Ratings::new().rms_current(0.015);
    let r = c.instantiate_part(Named("r", Resistor("100").with_ratings(ratings)));
    c.connect(v[IndependentSource::P], r["1"]);
    c.label(r["2"], NetLabel::global("GND"));
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let deck = netlist.deck();
    let check = StressCheck::new(deck.netlist()).unwrap();
    let op = Op::new().probes(check.probes());
    let dc = Dc::new(&deck.source("/vin").unwrap(), 0.0, 2.0, 0.5).probes(check.probes());
    let sim = deck.analysis(&op).analysis(&dc).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    let current = report.get("/r", Quantity::RmsCurrent).unwrap();
    assert!(close(current.value, 0.01, 1e-6), "{current}");
    let report = check.report(&sim.result(&dc).unwrap()).unwrap();
    let current = report.get("/r", Quantity::RmsCurrent).unwrap();
    assert!(close(current.value, 0.02, 1e-6), "{current}");
    assert!(!current.passed());
}

/// Only the selected parts are recorded and reported, with the number of the others.
#[test]
fn test_for_parts() {
    let netlist = divider(IndependentSource::voltage(10.0));
    let check = StressCheck::for_parts(&netlist, |part| part == "/r2").unwrap();
    assert_eq!(check.left_out(), 2);
    assert!(check.unrated().is_empty());
    let probes: Vec<String> = check
        .probes()
        .map(|probe| probe.expression().to_string())
        .collect();
    assert_eq!(probes, ["v(\"MID\")", "@R2[p]"]);
    let op = Op::new().probes(check.probes());
    let sim = netlist.clone().deck().analysis(&op).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    assert_eq!(report.left_out(), 2);
    assert_eq!(report.items().len(), 2);
    assert!(report.get("/r1", Quantity::Power).is_none());
    let text = report.to_string();
    assert!(
        text.ends_with("\nnot checked (left out): 2 parts"),
        "{text}"
    );

    // A part without ratings is listed only when it is selected.
    let check = StressCheck::for_parts(&netlist, |part| part != "/r1").unwrap();
    assert_eq!((check.unrated().len(), check.left_out()), (1, 1));
    let report = check.report_op(&{
        let op = Op::new().probes(check.probes());
        netlist
            .clone()
            .deck()
            .analysis(&op)
            .run()
            .unwrap()
            .result(&op)
            .unwrap()
    });
    let text = report.unwrap().to_string();
    assert!(
        text.ends_with("\nnot checked (no ratings): V1 (/vin)\nnot checked (left out): 1 part"),
        "{text}"
    );
    assert_eq!(StressCheck::new(&netlist).unwrap().left_out(), 0);
}

#[test]
#[should_panic(
    expected = "no part is selected for the stress check; the simulated parts are /r1, /r2, /vin"
)]
fn test_for_parts_without_a_part() {
    let netlist = divider(IndependentSource::voltage(10.0));
    let _ = StressCheck::for_parts(&netlist, |part| part == "/r3");
}

/// Only the selected quantities are recorded and reported, with the number of the others.
#[test]
fn test_for_quantities() {
    let ratings = Ratings::new().rms_current(0.02).power(1.0).voltage(10.0);
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    let r = c.instantiate_part(Named("r", Resistor("100").with_ratings(ratings)));
    let d = c.instantiate_part(Named("d", DiodeSod123::new("1N4148").with_ratings(ratings)));
    c.connect(v[IndependentSource::P], r["1"]);
    c.connect(r["2"], d[DiodeSod123::A]);
    c.label(r["1"], NetLabel::global("IN"));
    c.label(r["2"], NetLabel::global("MID"));
    for pin in [d[DiodeSod123::K], v[IndependentSource::N]] {
        c.label(pin, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let check = || StressCheck::new(&netlist).unwrap();
    let rms = check()
        .for_quantities(|q| q == Quantity::RmsCurrent)
        .derating(2.5);
    let others = check().for_quantities(|q| q != Quantity::RmsCurrent);
    // Only what the quantities left need is recorded.
    let probes = |check: &StressCheck| -> Vec<String> {
        (check.probes())
            .map(|probe| probe.expression().to_string())
            .collect()
    };
    assert_eq!(probes(&rms), ["@D1[id]", "@R1[i]"]);
    assert!(!probes(&others).contains(&"@R1[i]".to_string()));

    // Both in one run: the values are those of the whole check.
    let all = check();
    let tran = Tran::new(1e-6, 1e-4)
        .probes(rms.probes())
        .probes(others.probes())
        .probes(all.probes());
    let sim = netlist.clone().deck().analysis(&tran).run().unwrap();
    let result = sim.result(&tran).unwrap();
    let [rms, others, all] = [rms, others, all].map(|check| check.report(&result).unwrap());
    assert_eq!(rms.items().len(), 2);
    assert_eq!(rms.items().len() + others.items().len(), all.items().len());
    for item in rms.items().iter().chain(others.items()) {
        let whole = all.get(&item.instance, item.quantity).unwrap();
        assert_eq!((item.value, item.peak), (whole.value, whole.peak), "{item}");
    }
    // 42 mA is over 20 mA, and within 2.5 times as much.
    assert!(!all.passed());
    assert!(rms.passed(), "{rms}");
    assert!(others.passed(), "{others}");
    assert_eq!(all.left_out_quantities().count(), 0);
    let left_out: Vec<_> = others.left_out_quantities().collect();
    assert_eq!(left_out, [(Quantity::RmsCurrent, 2)]);
    let text = others.to_string();
    assert!(
        text.ends_with("\nnot checked (left out): RMS current of 2 parts"),
        "{text}"
    );

    // With the parts left out, and quantities left out one after the other.
    let one = StressCheck::for_parts(&netlist, |part| part == "/r")
        .unwrap()
        .for_quantities(|q| q != Quantity::RmsCurrent)
        .for_quantities(|q| q != Quantity::Power);
    assert_eq!(probes(&one), ["v(\"IN\")", "v(\"MID\")"]);
    let left_out: Vec<_> = one.left_out_quantities().collect();
    assert_eq!(left_out, [(Quantity::Power, 1), (Quantity::RmsCurrent, 1)]);
    let text = one.report(&result).unwrap().to_string();
    assert!(
        text.ends_with("\nnot checked (left out): 2 parts, power of 1 part, RMS current of 1 part"),
        "{text}"
    );
}

#[test]
#[should_panic(
    expected = "no rating is selected for the stress check; the quantities with a rating are: \
                power, voltage"
)]
fn test_for_quantities_without_a_rating() {
    let netlist = divider(IndependentSource::voltage(10.0));
    let _ = StressCheck::new(&netlist)
        .unwrap()
        .for_quantities(|quantity| quantity == Quantity::RmsCurrent);
}

/// The power of a diode is its current times its voltage; its current and voltage are checked.
#[test]
fn test_diode() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(5.0)));
    let r = c.instantiate_part(Named("r", Resistor("100")));
    let d = c.instantiate_part(Named("d", DiodeSod123::new("1N4148")));
    c.connect(v[IndependentSource::P], r["1"]);
    c.connect(r["2"], d[DiodeSod123::A]);
    c.label(r["2"], NetLabel::global("A"));
    c.label(d[DiodeSod123::K], NetLabel::global("GND"));
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let deck = netlist.deck();
    let check = StressCheck::new(deck.netlist()).unwrap();
    let a = deck.voltage("A").unwrap();
    let op = Op::new().probes(check.probes()).probe(&a);
    let result = deck.analysis(&op).run().unwrap().result(&op).unwrap();
    let report = check.report_op(&result).unwrap();
    let vd = result.get(&a).unwrap();
    let current = report.get("/d", Quantity::Current).unwrap().value;
    assert!(close(current, (5.0 - vd) / 100.0, 1e-6), "{current}");
    let power = report.get("/d", Quantity::Power).unwrap().value;
    assert!(close(power, current * vd, 1e-6), "{power}");
    assert!(close(
        report.get("/d", Quantity::Voltage).unwrap().value,
        vd,
        1e-6
    ));
    // The test resistor has no ratings.
    assert_eq!(report.unrated().len(), 2);
}

/// A 1k / 1u RC stage of rated parts, the capacitor rated 1 V.
#[derive(Debug, Clone)]
struct RatedStage;

impl SubcircuitGenerator for RatedStage {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder<()>,
        interface: Self::Interface,
    ) {
        let [input, output] = interface;
        let r = circuit.instantiate_part(Named("r", Resistor0603::new("1k")));
        let c = circuit.instantiate_part(Named(
            "c",
            Capacitor0603::new("1u").with_ratings(Ratings::new().voltage(1.0)),
        ));
        circuit.connect(input, r["1"]);
        circuit.connect(r["2"], output);
        circuit.connect(output, c["1"]);
        circuit.label(c["2"], NetLabel::global("GND"));
    }
}

/// A part in a subcircuit, and a part whose nodes are both the ground.
#[test]
fn test_subcircuit() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(2.0)));
    let [input, _] = c.instantiate_subcircuit(Named("stage", RatedStage));
    let bypass = c.instantiate_part(Named("c", Capacitor0603::new("100n")));
    c.connect(v[IndependentSource::P], input);
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    c.label(bypass["1"], NetLabel::global("GND"));
    c.label(bypass["2"], NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let check = StressCheck::new(&netlist).unwrap();
    let op = Op::new().probes(check.probes());
    let sim = netlist.deck().analysis(&op).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    let instances: Vec<(&str, Quantity)> = report
        .items()
        .iter()
        .map(|item| (item.instance.as_str(), item.quantity))
        .collect();
    assert_eq!(
        instances,
        [
            ("/c", Quantity::Voltage),
            ("/stage/c", Quantity::Voltage),
            ("/stage/r", Quantity::Power),
            ("/stage/r", Quantity::Voltage),
        ]
    );
    assert_eq!(report.get("/c", Quantity::Voltage).unwrap().value, 0.0);
    // The capacitor is charged to 2 V, over its rating of 1 V.
    let violations: Vec<&str> = report.violations().map(|i| i.instance.as_str()).collect();
    assert_eq!(violations, ["/stage/c"]);
}

/// A part with its model as lines is measured at its pins, also at one named `GND`: 10 V on 100 Ω.
#[test]
fn test_stress_of_behavioral() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(10.0)));
    let r = Resistor0603::new("100").with_behavioral(["R1 1 mid 40", "R2 mid 2 60"]);
    let r = c.instantiate_part(Named("r", r));
    let fan = crate::spice::devices::Behavioral::new(["pwr", "GND"], ["R1 pwr GND 100"])
        .with_ratings(Ratings::new().current(0.5));
    let fan = c.instantiate_part(Named("fan", fan));
    c.connect(v[IndependentSource::P], r.p1);
    c.connect(r.p1, fan["pwr"]);
    for pin in [v[IndependentSource::N], r.p2, fan["GND"]] {
        c.label(pin, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let check = StressCheck::new(&netlist).unwrap();
    let op = Op::new().probes(check.probes());
    let sim = netlist.deck().analysis(&op).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    let value = |part, quantity| report.get(part, quantity).unwrap().value;
    assert!(close(value("/r", Quantity::Power), 1.0, 1e-6), "{report}");
    assert!(
        close(value("/fan", Quantity::Current), 0.1, 1e-6),
        "{report}"
    );
}

/// The voltage counts the pins that the model leaves out: 12 V on the supply of an op-amp of 5.5 V whose model
/// has only its signals.
#[test]
fn test_voltage_of_pins_not_in_the_model() {
    use crate::{basic::OpAmpSot23, spice::devices::BehavioralModel};

    let lines = || BehavioralModel::new(["E1 out 0 in_p in_n 1e5"]);
    let voltage = |model: BehavioralModel, simulated: bool| {
        let mut c = CircuitBuilder::new();
        let v = c.instantiate_part(IndependentSource::voltage(12.0));
        let amp = OpAmpSot23::new("LMV321").with_behavioral(model);
        let amp = c.instantiate_part(Named("amp", amp));
        let load = c.instantiate_part(Resistor("1k"));
        if simulated {
            c.connect(amp.vcc, v.p);
        }
        c.connect(amp.in_n, amp.out);
        c.connect(amp.out, load["1"]);
        for node in [amp.vee, amp.in_p, load["2"], v.n] {
            c.label(node, NetLabel::global("GND"));
        }
        let netlist = spice_netlist(&c);
        let check = StressCheck::new(&netlist).unwrap();
        let op = Op::new().probes(check.probes());
        let sim = netlist.deck().analysis(&op).run().unwrap();
        let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
        let item = report.get(&amp, Quantity::Voltage).unwrap();
        assert_eq!(item.passed(), item.value < 5.5);
        item.value
    };
    assert!(close(voltage(lines(), true), 12.0, 1e-6));
    // That the simulation does not need the pin says nothing about its rating.
    let ignored = lines().with_ignored_pins(["vcc"]);
    assert!(close(voltage(ignored, true), 12.0, 1e-6));
    // The net of the pin has no element, so it has no voltage.
    assert!(voltage(lines(), false).abs() < 1e-3);
}

/// An inductor without a current in series with 1 A: the current takes the way through `/r1` of 400 Ω
/// at the first points of an analysis with `uic`. The report still fails, with a note.
#[test]
fn test_note_on_the_jump_of_uic() {
    let mut c = CircuitBuilder::new();
    let source = c.instantiate_part(Named("iin", IndependentSource::current(1.0)));
    let rated = |ratings| Resistor0603::new("400").with_ratings(ratings);
    let r1 = c.instantiate_part(Named("r1", rated(Ratings::new().power(1e3))));
    let coil = Inductor0603::new("10u")
        .with_behavioral(["L1 1 a 10u", "R1 a 2 1"])
        .with_ratings(Ratings::new().current(10.0));
    let l1 = c.instantiate_part(Named("l1", coil));
    c.connect(source[IndependentSource::N], r1["1"]);
    c.connect(r1["1"], l1["1"]);
    for gnd in [source[IndependentSource::P], r1["2"], l1["2"]] {
        c.label(gnd, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let report = |tran: Tran, check: StressCheck| {
        let tran = tran.probes(check.probes());
        let sim = netlist.clone().deck().analysis(&tran).run().unwrap();
        check.report(&sim.result(&tran).unwrap()).unwrap()
    };
    let check = StressCheck::new(&netlist).unwrap();
    let tran = || Tran::new(1e-6, 1e-3).with_uic();
    let note = "\nnote: over the limit only before ";

    let jump = report(tran(), check.clone());
    let voltage = jump.get("/r1", Quantity::Voltage).unwrap();
    assert!(!voltage.passed() && voltage.value > 200.0, "{voltage}");
    assert_eq!(jump.to_string().matches(note).count(), 1, "{jump}");

    // Without these points, or without `uic`, the voltage is that of the circuit.
    let window = report(tran(), check.clone().window(1e-6..));
    assert!(window.passed(), "{window}");
    let settled = report(Tran::new(1e-6, 1e-3), check.clone());
    assert!(settled.passed(), "{settled}");

    // An excess that lasts has no note.
    let lasting = report(tran(), check.derating(1e-9));
    assert!(!lasting.passed());
    assert!(!lasting.to_string().contains(note), "{lasting}");
}

/// Only a short excess at the start is a jump.
#[test]
fn test_initial_jump_end() {
    let end = |values: &[f64]| {
        let mut points: Vec<(f64, f64)> = (values.iter().enumerate())
            .map(|(i, &value)| (i as f64 * 1e-9, value))
            .collect();
        points.push((1e-3, 0.0));
        let (scale, values) = points.into_iter().unzip();
        initial_jump_end(&Signal::new(scale, values).unwrap(), 1.0)
    };
    assert_eq!(end(&[5.0, 2.0, 0.5, 0.6]), Some(2e-9));
    assert_eq!(end(&[0.5, 2.0, 0.5]), None);
    assert_eq!(end(&[5.0, 0.5, 2.0, 0.5]), None);
    assert_eq!(end(&[5.0; 11]), None);
    // Few points, but the whole time.
    assert_eq!(end(&[5.0]), None);
}
