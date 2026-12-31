//! Values that move together ([`SpiceNetlist::with_matching`]).

use std::convert::Infallible;

use crate::{
    basic::{DualOpAmpSoic8, OpAmpSot23, Resistor0603},
    circuit::{CircuitBuilder, Named, Node, PinNodes},
    naming::{NetLabel, is_within},
    parts::{Part, PartExt},
    spice::{
        IndependentSource, ModelSource, SimulationError, SpiceDeck, SpiceElement, SpiceNetlist,
        SpicePartInfo,
        analysis::{Op, ProbeError},
        variation::{
            Adjustment, Distribution, MatchingError, Parameter, Samples, Tolerance, Variation,
        },
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, Resistor, spice_netlist},
};

/// A difference amplifier of gain 1 with four resistors `r1` to `r4` of 1 %.
#[derive(Debug, Clone)]
struct DifferenceAmp;

impl SubcircuitGenerator for DifferenceAmp {
    type Options = ();
    type Interface = [Node; 3];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _: &(),
        c: &mut CircuitBuilder,
        [input, supply, out]: [Node; 3],
    ) {
        let [r1, r2, r3, r4] = ["r1", "r2", "r3", "r4"].map(|name| {
            let r = Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0));
            c.instantiate_part(Named(name, r))
        });
        let u = c.instantiate_part(Named("u", OpAmpSot23::new("X")));
        // Both inputs together: the output is the error.
        c.connect(input, r1.p1);
        c.connect(input, r3.p1);
        c.connect(r1.p2, u.in_n);
        c.connect(r2.p1, u.in_n);
        c.connect(r2.p2, u.out);
        c.connect(r3.p2, u.in_p);
        c.connect(r4.p1, u.in_p);
        c.label(r4.p2, NetLabel::global("GND"));
        c.label(u.vee, NetLabel::global("GND"));
        c.connect(u.vcc, supply);
        c.connect(u.out, out);
    }
}

/// Two amplifiers, `/a` and `/b`, with 1 V in common at the inputs.
fn amplifiers() -> SpiceNetlist {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(1.0)));
    let vcc = c.instantiate_part(Named("vcc", IndependentSource::voltage(5.0)));
    c.label(vin.n, NetLabel::global("GND"));
    c.label(vcc.n, NetLabel::global("GND"));
    for (name, label) in [("a", "OUTA"), ("b", "OUTB")] {
        let [input, supply, out] = c.instantiate_subcircuit(Named(name, DifferenceAmp));
        c.connect(input, vin.p);
        c.connect(supply, vcc.p);
        c.label(out, NetLabel::global(label));
    }
    spice_netlist(&c)
}

const MATCHING: f64 = 0.025;

fn matched(netlist: &SpiceNetlist, amp: &str) -> SpiceNetlist {
    let resistors = (1..=4).map(|i| format!("/{amp}/r{i}"));
    (netlist.with_matching(Tolerance::percent(MATCHING), resistors)).unwrap()
}

/// Only the tolerances of the amplifier `/a`.
fn only_a(netlist: &SpiceNetlist) -> SpiceNetlist {
    netlist.retain_tolerances(|t| is_within(&t.instance, "/a"))
}

fn common_mode_gain(deck: SpiceDeck) -> Result<f64, SimulationError> {
    let out = deck.voltage("OUTA").unwrap();
    let op = Op::new().probe(&out);
    Ok(deck.analysis(&op).run()?.result(&op)?.get(&out).unwrap())
}

/// The lowest and the highest common-mode gain.
fn range(netlist: &SpiceNetlist, samples: &Samples) -> (f64, f64) {
    let stats = (samples.run(netlist, common_mode_gain).unwrap()).stats(|gain| *gain);
    (stats.min(), stats.max())
}

fn factor(variation: &Variation, instance: &str, parameter: &Parameter) -> f64 {
    match variation.get(instance, parameter) {
        Some(Adjustment::Factor(factor)) => factor,
        other => panic!("{instance}: {other:?}"),
    }
}

/// The common-mode gain of matched resistors is that of the matching, not of the tolerance.
#[test]
fn test_common_mode_gain() {
    let independent = only_a(&amplifiers());
    let netlist = only_a(&matched(&amplifiers(), "a"));
    let (_, loose) = range(&independent, &Samples::corners(&independent));
    let corners = Samples::corners(&netlist);
    assert_eq!(corners.len(), 32);
    let (low, high) = range(&netlist, &corners);
    assert!((0.019..0.021).contains(&loose), "{loose}");
    assert!((0.00049..0.00051).contains(&high), "{high}");

    // The same by hand.
    let by_hand = (0..32).map(|bits: u32| {
        let end = |i: u32, percent: f64| {
            let sign = if bits >> i & 1 == 1 { 1.0 } else { -1.0 };
            1.0 + sign * percent / 100.0
        };
        (0..4).fold(Variation::new(), |v, i| {
            let factor = end(4, 1.0) * end(i, MATCHING);
            v.with(format!("/a/r{}", i + 1), Parameter::Value, factor)
        })
    });
    let hand = range(&independent, &Samples::from_variations(by_hand));
    assert!((hand.0 - low).abs() < 1e-9 && (hand.1 - high).abs() < 1e-9);

    // 1 + 2 * 5 + 2 samples instead of 32 have the same extremes.
    let results = Samples::nominal()
        .chain(Samples::one_at_a_time(&netlist))
        .run_with_worst_corners(&netlist, common_mode_gain, &[&|gain| *gain])
        .unwrap();
    assert_eq!(results.len(), 13);
    let stats = results.stats(|gain| *gain);
    assert!((stats.min() - low).abs() < 1e-9 && (stats.max() - high).abs() < 1e-9);

    let (random_low, random_high) = range(&netlist, &Samples::monte_carlo(&netlist, 30, 1));
    assert!(low <= random_low && random_high <= high);
}

/// The sum of the resistances of `/a`, which depends on what they have in common.
fn sum(deck: SpiceDeck) -> Result<f64, Infallible> {
    let text = deck.to_string();
    let values = text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let name = words.next()?;
        ["R1", "R2", "R3", "R4"].contains(&name).then_some(())?;
        crate::spice::value::parse_spice_number(words.last()?)
    });
    // The model of the op-amp has an `R1` of its own, of 100 MΩ.
    Ok(values.filter(|value| *value < 1e6).sum())
}

#[test]
fn test_worst_corners_have_the_common_part() {
    let netlist = only_a(&matched(&amplifiers(), "a"));
    let results = Samples::nominal()
        .chain(Samples::one_at_a_time(&netlist))
        .run_with_worst_corners(&netlist, sum, &[&|sum| *sum])
        .unwrap();
    let stats = results.stats(|sum| *sum);
    let all = (Samples::corners(&netlist).run(&netlist, sum).unwrap()).stats(|sum| *sum);
    assert!((stats.min() - all.min()).abs() < 1e-6 && (stats.max() - all.max()).abs() < 1e-6);
    let highest = 40e3 * 1.01 * 1.00025;
    assert!(
        (stats.max() - highest).abs() < 1e-3,
        "{} {highest}",
        stats.max()
    );

    let sensitivities = results.sensitivities(|sum| *sum);
    assert_eq!(sensitivities.len(), 5);
    let common = &sensitivities[0];
    assert_eq!(common.instance, "/a/r1");
    assert_eq!(common.in_common.len(), 4);
    assert!(
        (common.to_string()).starts_with(
            "/a/r1 value, /a/r2 value, /a/r3 value, /a/r4 value in common ×0.99 / ×1.01: "
        ),
        "{common}"
    );
    let own = sensitivities.iter().find(|s| s.in_common.is_empty());
    let own = own.unwrap().to_string();
    assert!(own.contains(" value ×0.99975 / ×1.00025: "), "{own}");
}

/// Two instances of a subcircuit with a call each are independent, and other draws stay as they were.
#[test]
fn test_draws() {
    let plain = amplifiers();
    let one = matched(&plain, "a");
    let both = matched(&one, "b");
    let [plain, one, both_samples] =
        [&plain, &one, &both].map(|netlist| Samples::monte_carlo(netlist, 20, 7));
    let of = |sample: &crate::spice::variation::Sample, instance: &str| {
        factor(sample.variation(), instance, &Parameter::Value)
    };
    for ((plain, one), both) in plain.iter().zip(&one).zip(&both_samples) {
        assert_eq!(of(plain, "/b/r1"), of(one, "/b/r1"));
        assert_eq!(of(one, "/a/r1"), of(both, "/a/r1"));
        for amp in ["a", "b"] {
            let ratio = of(both, &format!("/{amp}/r1")) / of(both, &format!("/{amp}/r2"));
            assert!((ratio - 1.0).abs() < 0.0005001, "{ratio}");
        }
    }
    let apart = |s| (of(s, "/a/r1") / of(s, "/b/r1") - 1.0f64).abs() > 0.002;
    assert!(both_samples.iter().any(apart));

    // The order of the values has no effect, nor have tolerances that are left out.
    let reversed = (1..=4).rev().map(|i| format!("/a/r{i}"));
    let reversed = (amplifiers().with_matching(Tolerance::percent(MATCHING), reversed)).unwrap();
    assert_eq!(Samples::monte_carlo(&reversed, 20, 7), one);
    let part = both.retain_tolerances(|t| t.instance == "/a/r3");
    let part = Samples::monte_carlo(&part, 20, 7);
    for (part, both) in part.iter().zip(&both_samples) {
        assert_eq!(of(part, "/a/r3"), of(both, "/a/r3"));
    }
    // What is left of `/a` is one value and what it had in common.
    let left = both.retain_tolerances(|t| t.instance == "/a/r3");
    assert_eq!(Samples::one_at_a_time(&left).len(), 4);
    let results = Samples::nominal()
        .chain(Samples::one_at_a_time(&left))
        .run(&left, sum)
        .unwrap();
    assert_eq!(results.sensitivities(|sum| *sum).len(), 2);
}

/// `part` as `/part` between the nets `A` and `GND`, and the resistor `/other` without a tolerance.
fn netlist_of(part: impl Part) -> SpiceNetlist {
    let mut c = CircuitBuilder::new();
    let part = c.instantiate_part(Named("part", part));
    let other = c.instantiate_part(Named("other", Resistor("1k")));
    for nodes in [part.nodes(), other.nodes()] {
        c.label(nodes["1"], NetLabel::global("A"));
        c.label(nodes["2"], NetLabel::global("GND"));
    }
    spice_netlist(&c)
}

fn named(name: &str) -> Parameter {
    Parameter::Named(name.into())
}

/// The resistors of an array in one part.
#[test]
fn test_parameters_of_one_part() {
    let model = ".subckt array a b params: r1=10k r2=20k\nR1 a b {r1}\nR2 a b {r2}\n.ends";
    let element = SpiceElement::new('X', ["1", "2"], "array r1=10k r2=20k")
        .with_model(ModelSource::inline("array", model));
    let one = Tolerance::percent(1.0);
    let array = CustomPart::valid()
        .with_spice(SpicePartInfo::element(element))
        .with_param_tolerance("r1", one)
        .with_param_tolerance("r2", one);
    let netlist = netlist_of(array);
    // Names match case-insensitively.
    let values = [("/part", named("R1")), ("/part", named("r2"))];
    let matched = (netlist.with_matching(Tolerance::percent(0.1), values)).unwrap();
    let corners = Samples::corners(&matched);
    assert_eq!(corners.len(), 8);
    let highest = corners.get(7).unwrap().deck(&matched).to_string();
    assert!(
        highest.contains(" array r1=10110.1 r2=20220.2\n"),
        "{highest}"
    );
}

/// Offsets are added.
#[test]
fn test_absolute() {
    let offset = Tolerance::absolute(-5e-3, 5e-3);
    let mut c = CircuitBuilder::new();
    let [vos1, vos2] = [DualOpAmpSoic8::PARAM_VOS1, DualOpAmpSoic8::PARAM_VOS2];
    let amp = DualOpAmpSoic8::new("X")
        .with_spice_params([(vos1, "0"), (vos2, "0")])
        .with_param_tolerance(vos1, offset)
        .with_param_tolerance(vos2, offset);
    let amp = c.instantiate_part(amp);
    for (_, node) in amp.nodes().iter() {
        c.label(node, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let values = [(&amp, named(vos1)), (&amp, named(vos2))];
    let matched = (netlist.with_matching(Tolerance::absolute(-1e-3, 1e-3), values)).unwrap();
    let corners = Samples::corners(&matched);
    let highest = corners.get(7).unwrap().variation().iter().next().unwrap().2;
    assert!(
        matches!(highest, Adjustment::Offset(offset) if (offset - 6e-3).abs() < 1e-12),
        "{highest}"
    );
}

/// `/r0`, `/r1`, ... of 1 kΩ with the tolerances.
fn resistors(tolerances: &[Tolerance]) -> SpiceNetlist {
    let mut c = CircuitBuilder::new();
    for (i, tolerance) in tolerances.iter().enumerate() {
        let r = Resistor("1k").with_tolerance(*tolerance);
        let r = c.instantiate_part(Named(&format!("r{i}"), r));
        c.label(r["1"], NetLabel::global("A"));
        c.label(r["2"], NetLabel::global("GND"));
    }
    spice_netlist(&c)
}

#[test]
fn test_errors() {
    let percent = Tolerance::percent;
    let netlist = resistors(&[percent(1.0), percent(1.0), percent(2.0)]);
    let error = |matching, values: &[&str]| {
        (netlist.with_matching(matching, values.iter().copied())).unwrap_err()
    };
    let small = percent(0.1);
    assert_eq!(error(small, &[]), MatchingError::TooFew);
    assert_eq!(error(small, &["/r0"]), MatchingError::TooFew);
    assert_eq!(
        error(small, &["/r0", "/amp/r1"]).to_string(),
        "no simulated part has the instance path \"/amp/r1\"; it may be one of: /r1"
    );
    assert_eq!(
        error(small, &["/r0", "/r1", "/r2"]).to_string(),
        "matched values need the same tolerance, but the value of /r0 has ±1 % and the value of /r2 has ±2 %"
    );
    assert!(matches!(
        error(small, &["/r0", "/r1", "/r0"]),
        MatchingError::AlreadyMatched { instance, .. } if instance == "/r0"
    ));
    let once = netlist.with_matching(small, ["/r0", "/r1"]).unwrap();
    assert!(matches!(
        once.with_matching(small, ["/r1", "/r2"]),
        Err(MatchingError::AlreadyMatched { instance, .. }) if instance == "/r1"
    ));
    assert_eq!(
        error(percent(1.5), &["/r0", "/r1"]).to_string(),
        "the matching ±1.5 % is wider than the tolerance ±1 % of the values, so they would differ more than \
         without it"
    );
    assert!(matches!(
        error(Tolerance::absolute(-1.0, 1.0), &["/r0", "/r1"]),
        MatchingError::DifferentKinds { .. }
    ));

    let netlist = netlist_of(Resistor("1k").with_tolerance(percent(1.0)));
    let other = netlist.with_matching(small, ["/part", "/other"]);
    assert!(matches!(
        other,
        Err(MatchingError::NoTolerance { instance, candidates, .. })
            if instance == "/other" && candidates.is_empty()
    ));
    let parameter = netlist.with_matching(small, [("/part", named("tc1"))]);
    let parameter = parameter.unwrap_err().to_string();
    assert!(
        parameter.ends_with("those of the part with one are: value"),
        "{parameter}"
    );

    // A part of another circuit.
    let mut foreign = CircuitBuilder::<()>::new();
    let r = foreign.instantiate_part(Resistor("1k"));
    assert_eq!(
        netlist.with_matching(small, [&r]).unwrap_err(),
        MatchingError::Part(ProbeError::ForeignPart)
    );
}

/// Neither a one-sided tolerance nor another distribution of the matching is a mistake.
#[test]
fn test_no_false_errors() {
    let netlist = resistors(&[Tolerance::range(0.0, 2.0); 2]);
    let gaussian = Tolerance::percent(0.1).with_distribution(Distribution::gaussian(3.0));
    assert!(netlist.with_matching(gaussian, ["/r0", "/r1"]).is_ok());
    // Exactly together.
    let exact = (netlist.with_matching(Tolerance::percent(0.0), ["/r0", "/r1"])).unwrap();
    let corners = Samples::corners(&exact);
    assert_eq!(corners.len(), 2);
    let highest = corners.get(1).unwrap().variation();
    for r in ["/r0", "/r1"] {
        assert_eq!(factor(highest, r, &Parameter::Value), 1.02);
    }
}

/// The tolerance and the matching together must not reach 0, also after a change of the value.
#[test]
fn test_reaches_zero() {
    let netlist = resistors(&[Tolerance::absolute(-900.0, 900.0); 2]);
    let wide = netlist.with_matching(Tolerance::absolute(-200.0, 200.0), ["/r0", "/r1"]);
    assert!(
        matches!(&wide, Err(MatchingError::InvalidValue { instance, .. }) if instance == "/r0"),
        "{wide:?}"
    );
    let matched =
        (netlist.with_matching(Tolerance::absolute(-50.0, 50.0), ["/r0", "/r1"])).unwrap();
    // 920 - 900 is above 0, but not 920 - 900 - 50.
    assert!(netlist.with_changed("/r0", Parameter::Value, 920.0).is_ok());
    assert!(
        matched
            .with_changed("/r0", Parameter::Value, 920.0)
            .is_err()
    );
    let changed = (matched.with_changed("/r0", Parameter::Value, 2e3)).unwrap();
    assert_eq!(Samples::corners(&changed).len(), 8);
}
