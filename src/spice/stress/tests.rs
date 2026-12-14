use super::*;
use crate::{
    basic::{Capacitor0603, DiodeSod123, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    error::CircuitErrorKind,
    naming::NetLabel,
    parts::PartExt,
    spice::{
        IndependentSource, SpicePartInfo, Waveform,
        analysis::{Dc, Op, Tran},
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{Capacitor, Resistor, spice_netlist},
};

fn close(actual: f64, expected: f64, relative: f64) -> bool {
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

/// A power rating of a part without R or D elements, and a current rating of one without R, C, L
/// or D elements, cannot be checked.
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
        reasons[1].starts_with("V1: a current rating needs R, C, L or D elements, not V"),
        "{reasons:?}"
    );
    assert!(
        reasons[0].starts_with("C1: a power rating needs R or D elements, not C"),
        "{reasons:?}"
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
    assert!(
        text.starts_with(
            "stress: 2 of 4 quantities over their limits (derating 0.04)\n\
             error: R1 (/r1): power 0.005 W on average is 5 % of the rating 0.1 W (peak 0.01 W \
             at 0.00125 s), limit 0.004 W\n"
        ),
        "{text}"
    );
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
