//! Tests of the `ngspice` shared library against the program.

use super::rc_filter_bench;
use crate::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{IndependentSource, SpiceElement, SpicePartInfo},
    test_parts::{CustomPart, Resistor, deck_of, simulation_error_message},
};

/// The stop times of the transient analyses, in the order they run.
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

/// The shared library gives the same table and printed values as the CLI, and its run directory
/// holds both forms of the deck.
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

/// After an error ngspice cannot recover from (a syntax error in an expression), the library is
/// loaded again and the next run succeeds.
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

/// `.save none` keeps one point per vector (the library's way to run long co-simulations in
/// bounded memory), and does not carry over to the next run: ngspice never clears it, but the
/// library is unloaded after each run.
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
