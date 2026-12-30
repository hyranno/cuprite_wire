//! Parameters of the `.model` of a part ([`PartExt::with_model_params`]), their tolerances and changes.

use crate::{
    circuit::{CircuitBuilder, Named},
    error::CircuitErrorKind,
    naming::NetLabel,
    parts::{Overridden, Part, PartExt},
    spice::{
        IndependentSource, ModelDevice, ModelSource, Ngspice, SpiceDeck, SpiceDialect,
        SpiceElement, SpiceNetlist, SpicePartInfo,
        analysis::Op,
        temp_dir::TempDir,
        variation::{Adjustment, Parameter, Samples, Tolerance, Variation},
    },
    test_parts::CustomPart,
};

/// Two VDMOS models, that of `PVD` with a continuation line.
const LIBRARY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/crates/kicad_lib/tests/fixtures/models/mos.lib"
);

fn named(name: &str) -> Parameter {
    Parameter::Named(name.into())
}

/// A part with `elements` on the pins `1` and `2`.
fn part(elements: impl IntoIterator<Item = SpiceElement>) -> Overridden {
    CustomPart::valid().with_spice(SpicePartInfo::elements(elements))
}

fn diode(name: &str) -> SpiceElement {
    SpiceElement::new('D', ["1", "2"], name)
}

/// A diode with a model written in place.
fn inline_diode() -> Overridden {
    part([diode("dm").with_model(ModelSource::inline("dm", ".model dm D(Is=1n N=1)"))])
}

/// The voltage of `NVD` (`Vto=3`) at 1 mA with its gate on its drain. It changes as much as `Vto`.
const NOMINAL: f64 = 2.775;

/// A MOSFET with its drain, source and gate on the pins `1`, `2` and `3`.
fn mosfet(element: SpiceElement) -> Overridden {
    let part = CustomPart {
        pin_ids: vec!["1", "2", "3"],
        ..CustomPart::valid()
    };
    part.with_spice(SpicePartInfo::element(element))
}

fn included_mosfet() -> Overridden {
    let element = SpiceElement::new('M', ["1", "3", "2"], "NVD");
    mosfet(element.with_model(ModelSource::include(LIBRARY)))
}

fn library_mosfet() -> Overridden {
    let pins = [("1", "D"), ("3", "G"), ("2", "S")];
    let element = SpiceElement::from_library(LIBRARY, "NVD", pins);
    mosfet(element.with_model_device(ModelDevice::Nmos))
}

/// `parts` as `/p0`, `/p1`, ..., each with 1 mA from its net `N0`, `N1`, ... to the ground.
fn circuit(parts: impl IntoIterator<Item = Overridden>) -> CircuitBuilder {
    let mut c = CircuitBuilder::new();
    for (i, part) in parts.into_iter().enumerate() {
        let has_gate = part.pin_ids().len() == 3;
        let part = c.instantiate_part(Named(&format!("p{i}"), part));
        let source = c.instantiate_part(IndependentSource::current(1e-3));
        c.connect(source.n, part["1"]);
        if has_gate {
            c.connect(part["1"], part["3"]);
        }
        c.connect(source.p, part["2"]);
        c.label(part["1"], NetLabel::global(format!("N{i}")));
        c.label(part["2"], NetLabel::global("GND"));
    }
    c
}

fn netlist(parts: impl IntoIterator<Item = Overridden>) -> SpiceNetlist {
    (circuit(parts).build(&()).to_netlist().unwrap())
        .to_spice()
        .unwrap()
}

fn error(part: Overridden) -> CircuitErrorKind {
    let netlist = circuit([part]).build(&()).to_netlist().unwrap();
    let mut errors = netlist.to_spice().unwrap_err().errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    errors.remove(0).kind
}

/// The lines of `netlist` that start with `start`.
fn lines(netlist: &SpiceNetlist, start: &str) -> Vec<String> {
    (netlist.to_string().lines())
        .filter(|line| line.starts_with(start))
        .map(str::to_string)
        .collect()
}

/// The voltages of the nets `N0`, `N1`, ... and the warnings of ngspice.
fn simulate(netlist: &SpiceNetlist, count: usize) -> (Vec<f64>, Vec<String>) {
    let deck = netlist.clone().deck();
    let nets: Vec<_> = (0..count)
        .map(|i| deck.voltage(format!("N{i}")).unwrap())
        .collect();
    let op = nets.iter().fold(Op::new(), |op, net| op.probe(net));
    let sim = Ngspice::default().run(&deck.analysis(&op)).unwrap();
    let result = sim.result(&op).unwrap();
    let voltages = nets.iter().map(|net| result.get(net).unwrap()).collect();
    (voltages, sim.warnings().to_vec())
}

fn assert_near(voltages: &[f64], expected: &[f64]) {
    assert_eq!(voltages.len(), expected.len());
    for (v, e) in voltages.iter().zip(expected) {
        assert!((v - e).abs() < 0.03, "{voltages:?} instead of {expected:?}");
    }
}

#[test]
fn test_inline_model() {
    let netlist = netlist([
        inline_diode(),
        inline_diode().with_model_params([("IS", "1u"), ("Rs", "100")]),
        inline_diode()
            .with_model_params([("Is", "5n"), ("Rs", "100")])
            .with_model_params([("is", "1u")]),
    ]);
    // The parts with the same parameters share the copy, and the other one keeps the model.
    let models = lines(&netlist, ".model");
    let [original, copy] = &models[..] else {
        panic!("{models:?}")
    };
    assert_eq!(original, ".model dm D(Is=1n N=1)");
    let name = copy.split(' ').nth(1).unwrap();
    // The name does not change between versions and platforms.
    assert_eq!(copy, &format!(".model {name} D(Is=1u N=1 Rs=100)"));
    assert_eq!(name.len(), "dm_".len() + 8);
    let elements = lines(&netlist, "D");
    let named: Vec<bool> = elements.iter().map(|line| line.ends_with(name)).collect();
    assert_eq!(named, [false, true, true], "{elements:?}");
    let (voltages, warnings) = simulate(&netlist, 3);
    assert_near(&voltages, &[0.357, 0.279, 0.279]);
    assert_eq!(warnings, [""; 0]);
}

#[test]
fn test_library_model() {
    let parts = [
        included_mosfet(),
        included_mosfet().with_model_params([("vto", "2.5")]),
        library_mosfet().with_model_params([("vto", "2.5")]),
    ];
    let netlist = netlist(parts);
    let models = lines(&netlist, ".model");
    assert_eq!(models.len(), 1, "{models:?}");
    assert!(
        models[0].ends_with(" VDMOS(Rd=10m Rs=5m Vto=2.5 Kp=20)"),
        "{models:?}"
    );
    let (voltages, warnings) = simulate(&netlist, 3);
    assert_near(&voltages, &[NOMINAL, NOMINAL - 0.5, NOMINAL - 0.5]);
    assert_eq!(warnings, [""; 0]);
}

/// ngspice ignores a parameter that the type of the model does not have, and warns about it.
#[test]
fn test_unknown_parameter() {
    let netlist = netlist([included_mosfet().with_model_params([("Vtoo", "2.5")])]);
    let (voltages, warnings) = simulate(&netlist, 1);
    assert_near(&voltages, &[NOMINAL]);
    assert!(
        warnings.len() == 1 && warnings[0].contains("unrecognized parameter (vtoo)"),
        "{warnings:?}"
    );
}

/// The copy keeps the dialect only if it needs it, as an inline model sets the mode of the deck.
#[test]
fn test_dialect() {
    let with = |params: &str| {
        let text = format!(".model dm D({params})");
        let source = ModelSource::inline("dm", text).pspice();
        let netlist =
            netlist([part([diode("dm").with_model(source)]).with_model_params([("N", "1")])]);
        assert_eq!(netlist.ngbehavior(), Some("psa"));
        netlist
    };
    with("Is=1n");

    let dir = TempDir::new("model_dialect").unwrap();
    let file = dir.path().join("diode.lib");
    let mode = |params: &str| {
        std::fs::write(&file, format!(".model dm D({params})\n")).unwrap();
        let source = ModelSource::include(&file).pspice();
        let netlist =
            netlist([part([diode("dm").with_model(source)]).with_model_params([("Rs", "1")])]);
        (netlist.ngbehavior(), simulate(&netlist, 1).0[0])
    };
    let plain = mode("Is=1n");
    // Read only in the PSpice mode.
    let translated = mode("Is={IF(1>0,1n,1u)}");
    assert_eq!((plain.0, translated.0), (Some("ps"), Some("psa")));
    assert_near(&[plain.1, translated.1], &[0.358, 0.358]);
}

/// The copy of a model that ngspice translates for its type or parameters keeps the dialect of the
/// library.
#[test]
fn test_dialect_of_translated_models() {
    let dir = TempDir::new("translated_models").unwrap();
    let file = dir.path().join("models.lib");
    let library = |text: &str| {
        std::fs::write(&file, text).unwrap();
        ModelSource::include(&file)
    };
    // The ideal diode of LTspice: 0.4 V and 100 ohms at 1 mA.
    let source =
        library(".model dm D(Ron=1 Roff=1G Vfwd=0.4)\n").with_dialect(SpiceDialect::Ltspice);
    let ideal = part([diode("dm").with_model(source)]).with_model_params([("Ron", "100")]);
    let ideal = netlist([ideal]);
    assert_eq!(ideal.ngbehavior(), Some("lta"));
    let (voltages, warnings) = simulate(&ideal, 1);
    assert_near(&voltages, &[0.5]);
    assert_eq!(warnings, [""; 0]);

    // The switch of PSpice, closed by its own voltage through 1 kohm.
    let source = library(".model sw VSWITCH(Ron=1 Roff=1G Von=-1 Voff=-2)\n").pspice();
    let switch = SpiceElement::new('S', ["1", "2", "1", "2"], "sw").with_model(source);
    let switch = netlist([part([switch]).with_model_params([("Ron", "300")])]);
    assert_eq!(switch.ngbehavior(), Some("psa"));
    assert_near(&simulate(&switch, 1).0, &[0.3]);
}

#[test]
fn test_errors() {
    let message = |part: Overridden| match error(part) {
        CircuitErrorKind::InvalidModelParams { ref_name, reason } => {
            assert!(!ref_name.is_empty());
            reason
        }
        other => panic!("{other:?}"),
    };
    let set = |part: Overridden| message(part.with_model_params([("Is", "1u")]));

    let text = ".subckt s a b\nR1 a b 1k\n.ends";
    let element = SpiceElement::new('X', ["1", "2"], "s");
    let reason = set(part([element.with_model(ModelSource::inline("s", text))]));
    assert!(reason.contains("the subcircuit s"), "{reason}");
    assert!(reason.contains("with_spice_params"), "{reason}");

    let reason = set(part([SpiceElement::new('R', ["1", "2"], "1k")]));
    assert!(reason.contains("none of its SPICE elements"), "{reason}");

    let reason = set(part([diode("dm")]));
    assert!(
        reason.contains("no definition of its model \"dm\""),
        "{reason}"
    );

    let library = |name: &str| part([diode(name).with_model(ModelSource::include(LIBRARY))]);
    let reason = set(library("NVDD"));
    assert!(reason.contains("similar names: NVD"), "{reason}");

    let missing = ModelSource::include(LIBRARY.replace("mos.lib", "none.lib"));
    let reason = set(part([diode("dm").with_model(missing)]));
    assert!(reason.contains("not found"), "{reason}");
}

/// The elements without a model stay as they are, but not all of them may be.
#[test]
fn test_part_with_elements_without_model() {
    let source = ModelSource::inline("rm", ".model rm R(tc1=0)");
    let netlist = netlist([part([
        SpiceElement::new('R', ["1", "2"], "1k rm").with_model(source),
        SpiceElement::new('C', ["1", "2"], "1n").with_suffix("A"),
    ])
    .with_model_params([("tc1", "1m")])]);
    let resistor = &lines(&netlist, "R")[0];
    assert!(resistor.contains(" 1k rm_"), "{resistor}");
    assert!(lines(&netlist, "C")[0].ends_with(" 1n"));
}

#[test]
#[should_panic(expected = "a parameter name may only contain")]
fn test_invalid_name() {
    let _ = inline_diode().with_model_params([("I s", "1")]);
}

/// The tolerance of a parameter of a model in a library, of parts that share the model.
#[test]
fn test_tolerance() {
    let toleranced =
        || library_mosfet().with_param_tolerance("VTO", Tolerance::absolute(-1.0, 0.5));
    let netlist = netlist([toleranced(), toleranced(), included_mosfet()]);
    let (voltages, _) = simulate(&netlist, 3);
    assert_near(&voltages, &[NOMINAL; 3]);

    let variation = Variation::new().with("/p1", named("vto"), Adjustment::Offset(-1.0));
    let varied = netlist.vary(&variation);
    let (voltages, warnings) = simulate(&varied, 3);
    assert_near(&voltages, &[NOMINAL, NOMINAL - 1.0, NOMINAL]);
    assert_eq!(warnings, [""; 0]);
    assert_eq!(netlist.vary(&Variation::new()), netlist);

    let corners = Samples::corners(&netlist);
    let results = corners.run(&netlist, |deck: SpiceDeck| {
        let net = deck.voltage("N0").unwrap();
        let op = Op::new().probe(&net);
        let sim = Ngspice::default().run(&deck.analysis(&op))?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(sim.result(&op)?.get(&net)?)
    });
    let stats = results.unwrap().stats(|v| *v);
    assert_near(&[stats.min(), stats.max()], &[NOMINAL - 1.0, NOMINAL + 0.5]);
}

/// Two parameters of one model, one of them set for the part.
#[test]
fn test_tolerances_of_two_parameters() {
    let part = inline_diode()
        .with_model_params([("Rs", "100")])
        .with_param_tolerance("Rs", Tolerance::percent(50.0))
        .with_param_tolerance("Is", Tolerance::percent(50.0));
    let variation = Variation::new()
        .with("/p0", named("Rs"), 1.5)
        .with("/p0", named("Is"), 0.5);
    let varied = netlist([part]).vary(&variation);
    let element = &lines(&varied, "D")[0];
    let name = element.rsplit(' ').next().unwrap();
    // Named after the model of the part, not after the copy.
    assert_eq!(name.len(), "dm_".len() + 8);
    let model = &lines(&varied, &format!(".model {name} "))[0];
    assert!(model.ends_with(" N=1 Rs=150)"), "{model}");
    assert!(!model.contains("Is=1n"), "{model}");
}

#[test]
fn test_tolerance_errors() {
    let reason = |part: Overridden| match error(part) {
        CircuitErrorKind::InvalidTolerance { reason, .. } => reason,
        other => panic!("{other:?}"),
    };
    let tolerance = Tolerance::percent(1.0);
    let missing = reason(included_mosfet().with_param_tolerance("Cgs", tolerance));
    assert!(missing.contains("with_model_params"), "{missing}");
    let expression = (inline_diode().with_model_params([("Is", "{2*1n}")]))
        .with_param_tolerance("Is", tolerance);
    assert!(reason(expression).contains("is not a number"));
    let unknown = part([diode("none").with_model(ModelSource::include(LIBRARY))]);
    let unknown = reason(unknown.with_param_tolerance("Is", tolerance));
    assert!(unknown.contains("no .subckt or .model named"), "{unknown}");
}

#[test]
fn test_with_changed() {
    let netlist = netlist([inline_diode(), inline_diode()]);
    let changed = netlist.with_changed("/p1", named("IS"), 1e-6).unwrap();
    let (voltages, _) = simulate(&changed, 2);
    assert_near(&voltages, &[0.357, 0.179]);
    let error = changed.with_changed("/p1", named("Isx"), 1.0).unwrap_err();
    assert!(error.to_string().ends_with("are: Is, N"), "{error}");
}

/// The model of a library is copied for the part that is changed, also if it has a copy already.
#[test]
fn test_with_changed_library_model() {
    let netlist = netlist([
        included_mosfet(),
        included_mosfet().with_model_params([("Vto", "2.5")]),
        library_mosfet(),
        included_mosfet(),
    ]);
    let changed = (0..3).fold(netlist.clone(), |netlist, i| {
        let part = format!("/p{i}");
        netlist.with_changed(&*part, named("vto"), 2.0).unwrap()
    });
    let (voltages, warnings) = simulate(&changed, 4);
    let low = NOMINAL - 1.0;
    assert_near(&voltages, &[low, low, low, NOMINAL]);
    assert_eq!(warnings, [""; 0]);
    let elements = lines(&changed, "M");
    let name = |i: usize| elements[i].rsplit(' ').next().unwrap();
    assert_eq!(name(0), name(1));
    assert_eq!(name(0).len(), "NVD_".len() + 8);
    assert_eq!(name(3), "NVD");
    // The parameters of the library are known after it is read.
    let error = netlist.with_changed("/p0", named("Vtoo"), 2.0).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("with_model_params"), "{error}");
    assert!(error.ends_with("are: Rd, Rs, Vto, Kp"), "{error}");
}

/// A difference to the value in the library, and in a copy with another value.
#[test]
fn test_with_changed_by_library_model() {
    let netlist = netlist([
        included_mosfet(),
        included_mosfet().with_model_params([("Vto", "2.5")]),
        library_mosfet().with_param_tolerance("Vto", Tolerance::absolute(-1.0, 0.5)),
    ]);
    let changed = (0..3).fold(netlist, |netlist, i| {
        let part = format!("/p{i}");
        let change = |vto| vto + 1.0;
        (netlist.with_changed_by(&*part, named("Vto"), change)).unwrap()
    });
    let voltages = [NOMINAL + 1.0, NOMINAL + 0.5, NOMINAL + 1.0];
    assert_near(&simulate(&changed, 3).0, &voltages);
    // The tolerance is one of the new value.
    let variation = Variation::new().with("/p2", named("Vto"), Adjustment::Offset(-1.0));
    let varied = changed.vary(&variation);
    assert_near(
        &simulate(&varied, 3).0,
        &[voltages[0], voltages[1], NOMINAL],
    );
}

/// The library is read for the change only, and it may be gone then.
#[test]
fn test_with_changed_missing_library() {
    let dir = TempDir::new("changed_library").unwrap();
    let path = dir.join("d.lib");
    std::fs::write(&path, ".model dm D(Is=1n)\n").unwrap();
    let source = ModelSource::include(&path);
    let netlist = netlist([part([diode("dm").with_model(source)])]);
    std::fs::remove_file(&path).unwrap();
    let error = netlist.with_changed("/p0", named("Is"), 1e-6).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("its `.model` cannot be read: "), "{error}");
}

/// Only a copy that needs the dialect of the library sets the mode for the whole deck.
#[test]
fn test_with_changed_dialect() {
    let dir = TempDir::new("changed_dialect").unwrap();
    let path = dir.join("d.lib");
    std::fs::write(
        &path,
        ".model dm D(Is=1n N=1)\n.model ideal D(Ron=10 Roff=1G Vfwd=0.4)\n",
    )
    .unwrap();
    for (name, parameter) in [("dm", "N"), ("ideal", "Ron")] {
        let source = || ModelSource::include(&path).with_dialect(SpiceDialect::Ltspice);
        let element = || part([diode(name).with_model(source())]);
        let changed = netlist([element()])
            .with_changed_by("/p0", named(parameter), |value| 2.0 * value)
            .unwrap();
        // As if it had been set for the part.
        let value = if name == "dm" { "2" } else { "20" };
        let set = netlist([element().with_model_params([(parameter, value)])]);
        assert_eq!(changed.ngbehavior(), set.ngbehavior(), "{name}");
        assert_eq!(lines(&changed, "D"), lines(&set, "D"));
    }
}

/// A parameter in the arguments of the element comes before one of the model.
#[test]
fn test_argument_before_model() {
    let source = ModelSource::inline("rm", ".model rm R(tc1=1)");
    let element = SpiceElement::new('R', ["1", "2"], "1k rm tc1=2").with_model(source);
    let changed = (netlist([part([element])]).with_changed("/p0", named("tc1"), 3.0)).unwrap();
    assert!(lines(&changed, "R")[0].ends_with(" 1k rm tc1=3"));
}
