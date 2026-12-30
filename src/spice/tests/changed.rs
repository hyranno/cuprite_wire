//! Values set for a simulation ([`SpiceNetlist::with_changed`], [`SpiceNetlist::with_changed_by`]).

use crate::{
    basic::{OpAmpSot23, Resistor0603},
    circuit::{CircuitBuilder, Named},
    error::CircuitWarningKind,
    naming::NetLabel,
    parts::{Part, PartExt},
    spice::{
        IndependentSource, ModelSource, Ngspice, SpiceElement, SpiceNetlist, SpicePartInfo,
        Waveform,
        analysis::{Op, ProbeError},
        temp_dir::TempDir,
        variation::{Adjustment, ChangeError, Parameter, Samples, Tolerance, Variation},
    },
    test_parts::{CustomPart, RcStage, Resistor, spice_netlist},
};

fn named(name: &str) -> Parameter {
    Parameter::Named(name.into())
}

/// `part` as `/part` between the nets `A` and `GND`.
fn netlist_of(part: impl Part) -> SpiceNetlist {
    let mut c = CircuitBuilder::new();
    let part = c.instantiate_part(Named("part", part));
    let nodes = crate::circuit::PinNodes::nodes(&part);
    c.label(nodes["1"], NetLabel::global("A"));
    c.label(nodes["2"], NetLabel::global("GND"));
    spice_netlist(&c)
}

/// The line of the element `name`.
fn line(netlist: &SpiceNetlist, name: &str) -> String {
    let text = netlist.to_string();
    (text.lines())
        .find(|line| line.starts_with(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no {name} in {text}"))
        .to_string()
}

fn element(device: char, args: &str) -> SpiceElement {
    SpiceElement::new(device, ["1", "2"], args)
}

/// A subcircuit of a resistor with the parameters `r` and `tc`.
fn subcircuit(args: &str) -> crate::parts::Overridden {
    let text = ".subckt load a b params: r=1k tc=0\nR1 a b {r} tc1={tc}\n.ends";
    let element = element('X', args).with_model(ModelSource::inline("load", text));
    CustomPart::valid().with_spice(SpicePartInfo::element(element))
}

fn message(netlist: &SpiceNetlist, parameter: Parameter, value: f64) -> String {
    (netlist.with_changed("/part", parameter, value))
        .unwrap_err()
        .to_string()
}

#[test]
fn test_value_without_tolerance() {
    let mut c = CircuitBuilder::new();
    let source = c.instantiate_part(Named("vin", IndependentSource::voltage(10.0)));
    let top = c.instantiate_part(Resistor0603::new("2.2k"));
    let bottom = c.instantiate_part(Resistor0603::new("1k"));
    c.connect(source.p, top.p1);
    c.connect(top.p2, bottom.p1);
    c.connect(bottom.p2, source.n);
    c.label(source.n, NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let changed = (netlist.with_changed(&top, Parameter::Value, 9e3).unwrap())
        .with_changed("/vin", Parameter::Value, -5.0)
        .unwrap();
    assert!(line(&changed, "R1").ends_with(" 9000"));
    assert!(line(&changed, "V1").ends_with(" DC -5"));
    assert_eq!(line(&changed, "R2"), line(&netlist, "R2"));
    assert_eq!(changed.warnings(), []);

    let deck = changed.deck();
    let out = deck.voltage(bottom.p1).unwrap();
    let op = Op::new().probe(&out);
    let sim = Ngspice::default().run(&deck.analysis(&op)).unwrap();
    let v = sim.result(&op).unwrap().get(&out).unwrap();
    assert!((v + 0.5).abs() < 1e-6, "{v}");
}

#[test]
fn test_part_in_subcircuit() {
    let mut c = CircuitBuilder::new();
    let [a, _] = c.instantiate_subcircuit(Named("stage", RcStage));
    c.label(a, NetLabel::global("IN"));
    let netlist = spice_netlist(&c);
    let changed = netlist
        .with_changed("/stage/R#1", Parameter::Value, 47.0)
        .unwrap();
    assert!(line(&changed, "R1").ends_with(" 47"));
}

/// A parameter on the element line, and those that keep the default of the `.subckt`.
#[test]
fn test_parameters() {
    let netlist = netlist_of(subcircuit("load r=2k"));
    let changed = (netlist.with_changed("/part", named("R"), 3e3).unwrap())
        .with_changed("/part", named("TC"), 1e-3)
        .unwrap();
    assert_eq!(line(&changed, "X1"), "X1 A 0 load r=3000 tc=0.001");
    // The added parameter is changed again, not added twice.
    let again = changed.with_changed("/part", named("tc"), -2.0).unwrap();
    assert_eq!(line(&again, "X1"), "X1 A 0 load r=3000 tc=-2");
    // The parameter that gives the value.
    let part = Resistor("1k").with_spice_params([("r", "2k")]);
    let changed = netlist_of(part)
        .with_changed("/part", named("r"), 5.0)
        .unwrap();
    assert_eq!(line(&changed, "R1"), "R1 A 0 1k r=5");
}

/// ngspice uses the last of several values of a parameter.
#[test]
fn test_parameter_given_twice() {
    let part = subcircuit("load r=1k r=2k").with_param_tolerance("r", Tolerance::percent(10.0));
    let netlist = netlist_of(part);
    let changed = netlist.with_changed("/part", named("r"), 3e3).unwrap();
    assert_eq!(line(&changed, "X1"), "X1 A 0 load r=1k r=3000");
    let varied = netlist.vary(&Variation::new().with("/part", named("r"), 1.1));
    assert_eq!(line(&varied, "X1"), "X1 A 0 load r=1k r=2200");
}

/// The constants of the macros name the parameters of an included or inline model.
#[test]
fn test_parameter_of_op_amp() {
    let mut c = CircuitBuilder::new();
    let amp = c.instantiate_part(OpAmpSot23::new("LMV321"));
    let supply = c.instantiate_part(IndependentSource::voltage(5.0));
    let nodes = crate::circuit::PinNodes::nodes(&amp);
    for pin in OpAmpSot23::new("LMV321").pin_ids() {
        c.connect(nodes[pin.as_str()], supply.p);
    }
    c.label(supply.n, NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let changed = netlist
        .with_changed(&amp, named(OpAmpSot23::PARAM_VOS), 5e-3)
        .unwrap();
    assert!(line(&changed, "XU1").ends_with(" vos=0.005"));
}

/// The new value is written to every element, as an adjustment is.
#[test]
fn test_every_element() {
    let part = CustomPart::valid().with_spice(SpicePartInfo::elements([
        element('R', "1k").with_suffix("A"),
        element('C', "1n ic=2").with_suffix("B"),
    ]));
    let netlist = netlist_of(part);
    let changed = netlist
        .with_changed("/part", Parameter::Value, 2.0)
        .unwrap();
    assert_eq!(line(&changed, "RX1A"), "RX1A A 0 2");
    assert_eq!(line(&changed, "CX1B"), "CX1B A 0 2 ic=2");
    // A parameter of one of them is not one of the part.
    let error = message(&netlist, named("ic"), 1.0);
    assert!(
        error.ends_with("those that can be changed are: value"),
        "{error}"
    );
}

/// The new value is made from that of each element.
#[test]
fn test_changed_by() {
    let part = CustomPart::valid().with_spice(SpicePartInfo::elements([
        element('R', "1k").with_suffix("A"),
        element('R', "2.2k").with_suffix("B"),
    ]));
    let changed = netlist_of(part)
        .with_changed_by("/part", Parameter::Value, |r| 1.5 * r)
        .unwrap();
    assert_eq!(line(&changed, "RX1A"), "RX1A A 0 1500");
    assert_eq!(line(&changed, "RX1B"), "RX1B A 0 3300");

    let netlist = netlist_of(Resistor("1k"));
    let error = |change: fn(f64) -> f64| {
        (netlist.with_changed_by("/part", Parameter::Value, change))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(|r| r - 2e3),
        "the value of /part cannot be changed to -1000: the value of an R, C or L element must be \
         positive"
    );
    assert_eq!(
        error(|r| r / 0.0),
        "the value of /part cannot be changed to inf: it must be finite"
    );
}

/// A parameter that is not set starts from its default in the `.subckt`, in the deck or in a library.
#[test]
fn test_changed_by_from_default() {
    let change = |netlist: &SpiceNetlist, name: &str| {
        netlist.with_changed_by("/part", named(name), |value| 2.0 * value + 1.0)
    };
    let inline = netlist_of(subcircuit("load tc=3"));
    let changed = change(&change(&inline, "R").unwrap(), "tc").unwrap();
    assert_eq!(line(&changed, "X1"), "X1 A 0 load tc=7 r=2001");

    let dir = TempDir::new("changed_default").unwrap();
    let path = dir.join("load.lib");
    let text = ".subckt load a b params: r=1k s={2*r}\n.param t=5\nR1 a b {r+s+t}\n.ends\n";
    std::fs::write(&path, text).unwrap();
    let library = |params: &[&str]| {
        let element = element('X', "load").with_model(ModelSource::include(&path));
        let element = element.with_declared_params(params.iter().copied());
        netlist_of(CustomPart::valid().with_spice(SpicePartInfo::element(element)))
    };
    let netlist = library(&["r", "s", "t", "u"]);
    assert_eq!(
        line(&change(&netlist, "r").unwrap(), "X1"),
        "X1 A 0 load r=2001"
    );
    assert_eq!(
        line(&change(&netlist, "t").unwrap(), "X1"),
        "X1 A 0 load t=11"
    );
    let error = change(&netlist, "s").unwrap_err().to_string();
    assert!(error.contains("\"{2*r}\" is not a number"), "{error}");
    let error = change(&netlist, "u").unwrap_err().to_string();
    assert!(error.contains("default of its subcircuit"), "{error}");
}

/// The tolerance is one of the new value.
#[test]
fn test_tolerance_of_new_value() {
    let netlist = netlist_of(Resistor("2.2k").with_tolerance(Tolerance::percent(10.0)));
    let changed = netlist
        .with_changed("/part", Parameter::Value, 1e3)
        .unwrap();
    assert!(changed.tolerances().eq(netlist.tolerances()));
    let values: Vec<String> = Samples::corners(&changed)
        .iter()
        .map(|sample| line(sample.deck(&changed).netlist(), "R1"))
        .collect();
    assert!(values.contains(&"R1 A 0 900".to_string()), "{values:?}");
    assert!(values.contains(&"R1 A 0 1100".to_string()), "{values:?}");

    // A tolerance on a parameter, from 0 on.
    let part = subcircuit("load tc=0").with_param_tolerance("tc", Tolerance::absolute(-1.0, 1.0));
    let changed = netlist_of(part)
        .with_changed("/part", named("tc"), 3.0)
        .unwrap()
        .vary(&Variation::new().with("/part", named("tc"), Adjustment::Offset(0.5)));
    assert_eq!(line(&changed, "X1"), "X1 A 0 load tc=3.5");
}

#[test]
fn test_tolerance_that_does_not_fit() {
    let netlist = netlist_of(Resistor("2k").with_tolerance(Tolerance::absolute(-1e3, 1e3)));
    assert_eq!(
        message(&netlist, Parameter::Value, 500.0),
        "the value of /part cannot be changed to 500: with its tolerance of ±1000, it is 500 and \
         would become -500 with -1000: the value of an R, C or L element must not reach 0 or \
         change its sign"
    );
    let part = subcircuit("load r=1k").with_param_tolerance("r", Tolerance::percent(1.0));
    let error = message(&netlist_of(part), named("r"), 0.0);
    assert!(error.contains("the tolerance has no effect"), "{error}");
}

#[test]
fn test_invalid_values() {
    let netlist = netlist_of(Resistor("1k").with_spice_params([("tc1", "0")]));
    for (value, text) in [(0.0, "0"), (-1.0, "-1")] {
        assert_eq!(
            message(&netlist, Parameter::Value, value),
            format!(
                "the value of /part cannot be changed to {text}: the value of an R, C or L \
                 element must be positive"
            )
        );
    }
    assert_eq!(
        message(&netlist, named("tc1"), f64::NAN),
        "the tc1 of /part cannot be changed to NaN: it must be finite"
    );
    // Other parameters take any sign.
    assert!(netlist.with_changed("/part", named("tc1"), -1e-3).is_ok());
}

#[test]
fn test_no_such_value() {
    let netlist = netlist_of(subcircuit("load r=2k"));
    assert_eq!(
        message(&netlist, named("esr"), 0.5),
        "the esr of /part cannot be changed: its element sets no `esr=...`, and no such parameter \
         of its model is known (set it with `PartExt::with_spice_params` if there is one); those \
         that can be changed are: r, tc"
    );
    assert_eq!(
        message(&netlist, Parameter::Value, 0.5),
        "the value of /part cannot be changed: only an R, C, L, V or I element has a value, not X \
         (change a named parameter); those that can be changed are: r, tc"
    );
    // Not added a second time where the form is not read.
    let error = message(&netlist_of(subcircuit("load r = 2k")), named("r"), 1.0);
    assert!(error.ends_with("that can be changed are: tc"), "{error}");
    // ngspice does not use the first value.
    let part = Resistor("1k").with_spice_params([("r", "2k")]);
    assert_eq!(
        message(&netlist_of(part), Parameter::Value, 5.0),
        "the value of /part cannot be changed: the parameter \"r\" gives the value that ngspice \
         uses, so changing the first value has no effect (change `Parameter::Named(\"r\".into())`); \
         those that can be changed are: r"
    );
    assert_eq!(
        message(&netlist_of(Resistor("{x}")), Parameter::Value, 5.0),
        "the value of /part cannot be changed: \"{x}\" is not a number, so it cannot be changed; \
         the part has no value that can be changed"
    );
}

#[test]
fn test_no_such_part() {
    let mut c = CircuitBuilder::new();
    let [a, _] = c.instantiate_subcircuit(Named("stage", RcStage));
    c.label(a, NetLabel::global("IN"));
    let netlist = spice_netlist(&c);
    let candidates = |name: &str| match netlist.with_changed(name, Parameter::Value, 1.0) {
        Err(ChangeError::UnknownPart { candidates, .. }) => candidates,
        other => panic!("{other:?}"),
    };
    // Another path, a reference, and neither.
    assert_eq!(candidates("/R#1"), ["/stage/R#1"]);
    assert_eq!(candidates("c1"), ["/stage/C#1"]);
    assert_eq!(candidates("/x"), ["/stage/C#1", "/stage/R#1"]);
    assert_eq!(
        netlist
            .with_changed("R1", Parameter::Value, 1.0)
            .unwrap_err()
            .to_string(),
        "no simulated part has the instance path \"R1\"; it may be one of: /stage/R#1"
    );
    // A part of another circuit, and one added later.
    let other = CircuitBuilder::<()>::new().instantiate_part(Resistor("1k"));
    assert_eq!(
        netlist.with_changed(&other, Parameter::Value, 1.0),
        Err(ChangeError::Part(ProbeError::ForeignPart))
    );
    let later = c.instantiate_part(Resistor("1k"));
    assert_eq!(
        netlist.with_changed(&later, Parameter::Value, 1.0),
        Err(ChangeError::Part(ProbeError::PartAddedLater))
    );
}

#[test]
fn test_source_with_waveform() {
    let sine = Waveform::sin(0.0, 1.0, 1e3);
    let mut c = CircuitBuilder::new();
    let source = IndependentSource::voltage(1.0).with_waveform(sine);
    let source = c.instantiate_part(source);
    let load = c.instantiate_part(Resistor("1k"));
    c.connect(source.p, load["1"]);
    c.connect(source.n, load["2"]);
    c.label(source.n, NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    assert_eq!(netlist.warnings(), []);
    let changed = (netlist
        .with_changed(&source, Parameter::Value, 2.0)
        .unwrap())
    .with_changed(&source, Parameter::Value, 3.0)
    .unwrap();
    let kinds: Vec<_> = changed.warnings().iter().map(|w| w.kind.clone()).collect();
    assert_eq!(
        kinds,
        [CircuitWarningKind::ChangeNotInTransient {
            ref_name: "V1".into(),
            waveform: "SIN".into(),
        }]
    );
}
