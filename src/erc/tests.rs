use super::*;
use crate::{
    basic::{OpAmpSot23, Resistor0603},
    circuit::{CircuitBuilder, Named, Node, SharedPart},
    error::CircuitErrorKind,
    kicad::{KicadPartInfo, KicadPinInfo},
    naming::NetLabel,
    parts::Part,
    subcircuit::{Interface, SubcircuitGenerator},
    test_parts::{CustomPart, rc_filter},
};

fn erc_with<B>(circuit: &CircuitBuilder<B>, options: &B, settings: &ErcSettings) -> ErcReport {
    circuit.build(options).to_netlist().unwrap().erc(settings)
}

fn erc(circuit: &CircuitBuilder) -> ErcReport {
    erc_with(circuit, &(), &ErcSettings::default())
}

fn summary(report: &ErcReport) -> Vec<(Severity, String)> {
    report
        .violations
        .iter()
        .map(|v| (v.severity, v.kind().to_string()))
        .collect()
}

fn error(message: &str) -> (Severity, String) {
    (Severity::Error, message.to_string())
}

fn warning(message: &str) -> (Severity, String) {
    (Severity::Warning, message.to_string())
}

/// A voltage follower.
#[derive(Debug, Clone)]
struct Follower;

#[derive(Interface)]
struct FollowerPorts<T = Node> {
    input: T,
    output: T,
    vcc: T,
    gnd: T,
}

impl SubcircuitGenerator for Follower {
    type Options = ();
    type Interface = FollowerPorts;

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder,
        interface: Self::Interface,
    ) {
        let FollowerPorts {
            input,
            output,
            vcc,
            gnd,
        } = interface;
        let u = circuit.instantiate_part(Named("u", OpAmpSot23::new("OPA")));
        let load = circuit.instantiate_part(Named("load", Resistor0603::new("10k")));
        circuit.connect(input, u["in_p"]);
        circuit.connect(output, u["out"]);
        circuit.connect(u["out"], u["in_n"]);
        circuit.connect(u["out"], load["1"]);
        circuit.connect(load["2"], gnd);
        circuit.connect(u["vcc"], vcc);
        circuit.connect(u["vee"], gnd);
    }
}

/// A [`Follower`] with labeled supplies (`VCC` / `GND`) and its input driven from outside.
fn follower_circuit(power_flags: bool) -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let FollowerPorts {
        input,
        output,
        vcc,
        gnd,
    } = circuit.instantiate_subcircuit(Named("f", Follower));
    circuit.virtual_pin(input, PinType::Output, "signal");
    circuit.label(output, NetLabel::global("OUT"));
    circuit.label(vcc, NetLabel::global("VCC"));
    circuit.label(gnd, NetLabel::global("GND"));
    if power_flags {
        circuit.power_flag(vcc);
        circuit.power_flag(gnd);
    }
    circuit
}

#[test]
fn test_clean_circuit() {
    erc(&follower_circuit(true)).assert_clean();
}

#[test]
fn test_power_pins_need_a_power_flag() {
    let report = erc(&follower_circuit(false));
    assert_eq!(
        summary(&report),
        vec![
            error(
                "net \"GND\": U1.vee (power_in) is not driven by any power_out pin (add a `power_flag` if it is powered from outside)"
            ),
            error(
                "net \"VCC\": U1.vcc (power_in) is not driven by any power_out pin (add a `power_flag` if it is powered from outside)"
            ),
            warning("label \"VCC\" is connected only to U1.vcc (power_in)"),
        ]
    );
    // The trace goes through the subcircuit instantiation to the part.
    assert_eq!(report.violations[0].diagnostic.trace.0.len(), 2);
}

#[test]
fn test_label_single_pin() {
    // A labeled pin is reported as such instead of as not connected.
    let report = erc(&rc_filter());
    assert_eq!(
        summary(&report),
        vec![
            warning("label \"/IN\" is connected only to R1.1 (passive)"),
            warning("label \"GND\" is connected only to C1.2 (passive)"),
        ]
    );
    // Traced to the label, with a note at the pin.
    let diagnostic = &report.violations[0].diagnostic;
    assert_eq!(diagnostic.trace.0[0].line(), 29);
    assert_eq!(diagnostic.notes[0].message, "R1.1 (passive) is here");
    assert_eq!(diagnostic.notes[0].trace.0[0].line(), 27);

    // A no-connect mark or an allow mark silences it.
    let mut circuit = CircuitBuilder::new();
    let r = circuit.instantiate_part(Resistor0603::new("1k"));
    circuit.label(r["1"], NetLabel::global("A"));
    circuit.label(r["2"], NetLabel::global("B"));
    circuit.no_connect(r["1"]);
    assert_eq!(
        summary(&erc(&circuit)),
        vec![warning("label \"B\" is connected only to R1.2 (passive)")]
    );
    circuit.erc_allow(r["2"], ErcRule::LabelSinglePin);
    erc(&circuit).assert_clean();
}

/// A part with power pins named `VCC`, `GND` and `AGND`, and a passive `GND` pin.
fn ground_pins_part() -> CustomPart {
    let pins = [
        ("vcc", "1", "VCC", PinType::PowerIn),
        ("gnd", "2", "GND", PinType::PowerIn),
        ("agnd", "3", "AGND", PinType::PowerIn),
        ("shield", "4", "GND", PinType::Passive),
    ];
    CustomPart {
        value: "custom",
        ref_prefix: "U",
        pin_ids: pins.iter().map(|pin| pin.0).collect(),
        internal_connections: vec![],
        global_labels: vec![],
        unit_pins: vec![],
        kicad: Some(KicadPartInfo {
            pins: pins
                .into_iter()
                .map(|(id, pad, name, pin_type)| {
                    (id.to_string(), KicadPinInfo::new(pad, Some(name), pin_type))
                })
                .collect(),
            ..Default::default()
        }),
        spice: None,
    }
}

#[test]
fn test_ground_pin_not_ground() {
    let build = |ground: &str| {
        let mut circuit = CircuitBuilder::new();
        let u = circuit.instantiate_part(ground_pins_part());
        circuit.label(u["vcc"], NetLabel::global("VCC"));
        circuit.power_flag(u["vcc"]);
        circuit.label(u["gnd"], NetLabel::global(ground));
        circuit.power_flag(u["gnd"]);
        // The passive pin is not checked.
        circuit.connect(u["agnd"], u["vcc"]);
        circuit.connect(u["shield"], u["vcc"]);
        (circuit, u)
    };
    let (mut circuit, u) = build("GND");
    let report = erc(&circuit);
    assert_eq!(
        summary(&report),
        vec![warning(
            "ground pin \"AGND\" U1.agnd (power_in) is on net \"VCC\", which is not a ground net, while another power pin of the part is on one"
        )]
    );
    circuit.erc_allow(u["agnd"], ErcRule::GroundPinNotGround);
    erc(&circuit).assert_clean();
    // Nothing is reported if no power pin of the part is on a ground net.
    erc(&build("0V").0).assert_clean();
}

/// A part with a passive pin named `A`, which names an unlabeled net before a pin named `GND`.
fn named_pin_part() -> CustomPart {
    CustomPart {
        value: "custom",
        ref_prefix: "J",
        pin_ids: vec!["a"],
        internal_connections: vec![],
        global_labels: vec![],
        unit_pins: vec![],
        kicad: Some(KicadPartInfo {
            pins: [(
                "a".to_string(),
                KicadPinInfo::new("1", Some("A"), PinType::Passive),
            )]
            .into(),
            ..Default::default()
        }),
        spice: None,
    }
}

/// A part with isolated grounds: `gnd` on a port, `agnd` on the global label `AGND`.
#[derive(Debug, Clone)]
struct IsolatedGrounds;

#[derive(Interface)]
struct IsolatedGroundsPorts<T = Node> {
    vcc: T,
    gnd: T,
    iso: T,
}

impl SubcircuitGenerator for IsolatedGrounds {
    type Options = ();
    type Interface = IsolatedGroundsPorts;

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder,
        ports: Self::Interface,
    ) {
        let u = circuit.instantiate_part(ground_pins_part());
        circuit.connect(u["vcc"], ports.vcc);
        circuit.connect(u["gnd"], ports.gnd);
        let j = circuit.instantiate_part(named_pin_part());
        circuit.connect(j["a"], ports.gnd);
        circuit.connect(u["shield"], ports.iso);
        circuit.label(u["agnd"], NetLabel::global("AGND"));
        circuit.power_flag(u["agnd"]);
    }
}

#[test]
fn test_ground_port() {
    let settings = ErcSettings::default();
    let ports = IsolatedGroundsPorts {
        vcc: Some(PinType::PowerOut),
        gnd: Some(PinType::PowerOut),
        iso: Some(PinType::Passive),
    };
    // The port named `gnd` makes its net a ground net.
    check_subcircuit(&IsolatedGrounds, &(), &ports, &settings)
        .unwrap()
        .assert_clean();

    // A virtual pin with a ground name in the whole circuit, too.
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(ground_pins_part());
    circuit.label(u["vcc"], NetLabel::global("VCC"));
    circuit.power_flag(u["vcc"]);
    circuit.label(u["agnd"], NetLabel::global("AGND"));
    circuit.power_flag(u["agnd"]);
    circuit.connect(u["shield"], u["agnd"]);
    let j = circuit.instantiate_part(named_pin_part());
    circuit.connect(j["a"], u["gnd"]);
    circuit.virtual_pin(u["gnd"], PinType::PowerOut, "isolated VSS");
    erc(&circuit).assert_clean();

    // Other names are not.
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(ground_pins_part());
    circuit.label(u["vcc"], NetLabel::global("VCC"));
    circuit.power_flag(u["vcc"]);
    circuit.label(u["agnd"], NetLabel::global("AGND"));
    circuit.power_flag(u["agnd"]);
    circuit.connect(u["shield"], u["agnd"]);
    let j = circuit.instantiate_part(named_pin_part());
    circuit.connect(j["a"], u["gnd"]);
    circuit.virtual_pin(u["gnd"], PinType::PowerOut, "isolated supply");
    assert_eq!(
        summary(&erc(&circuit)),
        vec![warning(
            "ground pin \"GND\" U1.gnd (power_in) is on net \"Net-(J1-A)\", which is not a ground net, while another power pin of the part is on one"
        )]
    );
}

#[test]
fn test_ground_names() {
    for name in [
        "GND",
        "agnd",
        "/sub/GND_A",
        "EARTH",
        "Earth_1",
        "VSS",
        "vssa",
    ] {
        assert!(is_ground_name(name), "{name}");
    }
    for name in ["0V", "/sub/EARTH", "VSSD", "VCC", "VEE"] {
        assert!(!is_ground_name(name), "{name}");
    }
}

#[test]
fn test_conflicting_outputs() {
    let mut circuit = follower_circuit(true);
    let u = circuit.instantiate_part(OpAmpSot23::new("OPA"));
    circuit.label(u["out"], NetLabel::global("OUT"));
    circuit.connect(u["out"], u["in_n"]);
    circuit.label(u["in_p"], NetLabel::global("OUT"));
    circuit.label(u["vcc"], NetLabel::global("VCC"));
    circuit.label(u["vee"], NetLabel::global("GND"));
    let report = erc(&circuit);
    assert_eq!(
        summary(&report),
        vec![error(
            "net \"OUT\": pins of type output and output are connected: U1.out (output) and U2.out (output)"
        )]
    );
    let notes = &report.violations[0].diagnostic.notes;
    assert_eq!(notes[0].message, "U2.out (output) is here");

    // The pin map can allow it.
    let mut settings = ErcSettings::default();
    settings
        .pin_map
        .set(PinType::Output, PinType::Output, Severity::Ignore);
    erc_with(&circuit, &(), &settings).assert_clean();

    // The severity of the rule caps that of the pin map.
    let settings = ErcSettings::default().with_severity(ErcRule::PinToPin, Severity::Warning);
    let report = erc_with(&circuit, &(), &settings);
    assert_eq!(report.warnings().count(), 1);
    report.assert_no_errors();
    let settings = settings.with_severity(ErcRule::PinToPin, Severity::Ignore);
    erc_with(&circuit, &(), &settings).assert_clean();

    // The net can allow it.
    circuit.erc_allow(u["out"], ErcRule::PinToPin);
    erc(&circuit).assert_clean();
}

#[test]
fn test_overlapping_internal_connections() {
    // Output pins 4, 5 and ep connected inside the part by two overlapping groups.
    let pins = [
        ("4", PinType::Output),
        ("5", PinType::Output),
        ("ep", PinType::Output),
        ("in", PinType::Input),
    ];
    let part = CustomPart {
        value: "custom",
        ref_prefix: "U",
        pin_ids: pins.iter().map(|pin| pin.0).collect(),
        internal_connections: vec![vec!["4", "5"], vec!["4", "ep"]],
        global_labels: vec![],
        unit_pins: vec![],
        kicad: Some(KicadPartInfo {
            pins: pins
                .into_iter()
                .enumerate()
                .map(|(i, (id, pin_type))| {
                    let pad = (i + 1).to_string();
                    (id.to_string(), KicadPinInfo::new(pad, None, pin_type))
                })
                .collect(),
            ..Default::default()
        }),
        spice: None,
    };
    let mut circuit = CircuitBuilder::new();
    let u = circuit.instantiate_part(part);
    circuit.connect(u["in"], u["5"]);
    // The three pins are one stack, so they neither conflict nor count as several drivers.
    erc(&circuit).assert_clean();
}

/// A resistor whose second pin is left open on purpose. Node 0: the first pin.
#[derive(Debug, Clone)]
struct OpenResistor;

impl SubcircuitGenerator for OpenResistor {
    type Options = ();
    type Interface = [Node; 1];

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder,
        interface: Self::Interface,
    ) {
        let r = circuit.instantiate_part(Named("r", Resistor0603::new("1k")));
        circuit.connect(interface[0], r["1"]);
        circuit.erc_allow(r["2"], ErcRule::PinNotConnected);
    }
}

#[test]
fn test_allow() {
    let mut circuit = CircuitBuilder::new();
    let [a] = circuit.instantiate_subcircuit(Named("a", OpenResistor));
    let [b] = circuit.instantiate_subcircuit(Named("b", OpenResistor));
    // Allowing another rule has no effect.
    circuit.erc_allow(a, ErcRule::PinNotDriven);
    // The marks inside the subcircuits allow only the nets they are on.
    assert_eq!(
        summary(&erc(&circuit)),
        vec![
            error("net \"unconnected-(R1-Pad1)\": R1.1 (passive) is not connected to anything"),
            error("net \"unconnected-(R2-Pad1)\": R2.1 (passive) is not connected to anything"),
        ]
    );
    circuit.connect(a, b);
    erc(&circuit).assert_clean();
    // Nothing is reported for a mark without violations, or on a net without part pins.
    let node = circuit.add_node();
    circuit.erc_allow(node, ErcRule::NoConnectDangling);
    erc(&circuit).assert_clean();

    // The marks apply to a subcircuit checked alone too.
    let report = check_subcircuit(&OpenResistor, &(), &[None], &ErcSettings::default()).unwrap();
    assert_eq!(
        summary(&report),
        vec![error(
            "net \"unconnected-(R1-Pad1)\": R1.1 (passive) is not connected to anything"
        )]
    );
}

#[test]
fn test_allow_net_name_rules() {
    let mut circuit = follower_circuit(true);
    let r = circuit.instantiate_part(Resistor0603::new("1k"));
    circuit.connect(r["1"], r["2"]);
    circuit.label(r["1"], NetLabel::global("out"));
    circuit.label(r["2"], NetLabel::local("SIG"));
    assert_eq!(
        summary(&erc(&circuit)),
        vec![
            warning("net names \"out\" and \"OUT\" differ only in case"),
            warning("net \"out\" is also named \"/SIG\""),
        ]
    );
    circuit.erc_allow(r["1"], ErcRule::SimilarNetNames);
    circuit.erc_allow(r["1"], ErcRule::MultipleNetNames);
    erc(&circuit).assert_clean();

    // Either net of similar names allows it.
    let mut circuit = follower_circuit(true);
    let r = circuit.instantiate_part(Resistor0603::new("1k"));
    circuit.connect(r["1"], r["2"]);
    circuit.label(r["1"], NetLabel::global("out"));
    let output = circuit.add_node();
    circuit.label(output, NetLabel::global("OUT"));
    circuit.erc_allow(output, ErcRule::SimilarNetNames);
    erc(&circuit).assert_clean();
}

#[test]
fn test_no_connect_marks() {
    let mut circuit = CircuitBuilder::new();
    let r1 = circuit.instantiate_part(Resistor0603::new("1k"));
    let r2 = circuit.instantiate_part(Resistor0603::new("1k"));
    circuit.connect(r1["2"], r2["1"]);
    circuit.no_connect(r1["1"]);
    circuit.no_connect(r2["1"]);
    let dangling = circuit.add_node();
    circuit.no_connect(dangling);
    let report = erc(&circuit);
    assert_eq!(
        summary(&report),
        vec![
            warning(
                "net \"Net-(R1-Pad2)\" is marked no-connect but connects R1.2 (passive), R2.1 (passive)"
            ),
            error("net \"unconnected-(R2-Pad2)\": R2.2 (passive) is not connected to anything"),
            warning("no-connect mark is not on any pin"),
        ]
    );
}

#[test]
fn test_dangling_virtual_pin_and_label() {
    let mut circuit = follower_circuit(true);
    let node = circuit.add_node();
    circuit.virtual_pin(node, PinType::Input, "probe");
    let node = circuit.add_node();
    circuit.label(node, NetLabel::local("NOWHERE"));
    assert_eq!(
        summary(&erc(&circuit)),
        vec![
            warning("virtual pin \"probe\" is not connected to any part pin"),
            warning("net \"/NOWHERE\" has no part pins"),
        ]
    );
}

#[test]
fn test_allow_on_nets_without_part_pins() {
    let mut circuit = follower_circuit(true);
    let probe = circuit.add_node();
    circuit.virtual_pin(probe, PinType::Input, "probe");
    let label = circuit.add_node();
    circuit.label(label, NetLabel::local("NOWHERE"));
    circuit.no_connect(label);
    // Each mark allows only its own rule on its own net.
    circuit.erc_allow(probe, ErcRule::VirtualPinDangling);
    circuit.erc_allow(label, ErcRule::NoConnectDangling);
    assert_eq!(
        summary(&erc(&circuit)),
        vec![warning("net \"/NOWHERE\" has no part pins")]
    );
    circuit.erc_allow(label, ErcRule::LabelOnlyNet);
    erc(&circuit).assert_clean();
}

#[test]
fn test_similar_net_names() {
    let mut circuit = follower_circuit(true);
    let r = circuit.instantiate_part(Resistor0603::new("1k"));
    circuit.label(r["1"], NetLabel::global("out"));
    circuit.label(r["2"], NetLabel::global("GND"));
    let report = erc(&circuit);
    assert_eq!(
        summary(&report),
        vec![
            warning("label \"out\" is connected only to R1.1 (passive)"),
            warning("net names \"out\" and \"OUT\" differ only in case"),
        ]
    );
}

#[test]
fn test_severities() {
    let report = erc(&rc_filter());
    assert_eq!(report.warnings().count(), 2);
    report.assert_no_errors();

    let settings = ErcSettings::default().with_severity(ErcRule::LabelSinglePin, Severity::Error);
    let report = erc_with(&rc_filter(), &(), &settings);
    assert!(report.has_errors());
    assert_eq!(report.errors().count(), 2);

    let settings = settings.with_severity(ErcRule::LabelSinglePin, Severity::Ignore);
    erc_with(&rc_filter(), &(), &settings).assert_clean();
}

#[test]
fn test_check_subcircuit() {
    let settings = ErcSettings::default();
    let mut ports = FollowerPorts {
        input: Some(PinType::Output),
        output: Some(PinType::Input),
        vcc: Some(PinType::PowerOut),
        gnd: Some(PinType::PowerOut),
    };
    check_subcircuit(&Follower, &(), &ports, &settings)
        .unwrap()
        .assert_clean();

    // Without a driver for the input.
    ports.input = None;
    let report = check_subcircuit(&Follower, &(), &ports, &settings).unwrap();
    assert_eq!(
        summary(&report),
        vec![
            error(
                "net \"unconnected-(U1-+-Pad3)\": input pin U1.in_p (input) is not driven by any output pin"
            ),
            error("net \"unconnected-(U1-+-Pad3)\": U1.in_p (input) is not connected to anything"),
        ]
    );
    // A port of the wrong type.
    ports.input = Some(PinType::Output);
    ports.output = Some(PinType::Output);
    let report = check_subcircuit(&Follower, &(), &ports, &settings).unwrap();
    assert_eq!(
        summary(&report),
        vec![error(
            "net \"Net-(U1--)\": pins of type output and output are connected: U1.out (output) and virtual pin \"port output\" (output)"
        )]
    );
    // The virtual pin points at the caller.
    let trace = &report.violations[0].diagnostic.notes[0].trace;
    assert_eq!(trace.0.len(), 1);
    assert_eq!(trace.0[0].file(), file!());
}

#[test]
fn test_display() {
    let report = erc(&rc_filter());
    // The source files are written with `\\` on Windows.
    let text = report.to_string().replace('\\', "/");
    assert!(
        text.starts_with(
            "warning: label \"/IN\" is connected only to R1.1 (passive)\n  at src/test_parts.rs:"
        ),
        "{text}"
    );
}

/// A part with extra pin types.
#[derive(Debug, Clone)]
struct WithExtraTypes(CustomPart, Vec<(&'static str, PinType)>);

impl Part for WithExtraTypes {
    fn ref_prefix(&self) -> String {
        self.0.ref_prefix()
    }
    fn pin_ids(&self) -> Vec<String> {
        self.0.pin_ids()
    }
    fn value(&self) -> String {
        self.0.value()
    }
    fn kicad(&self) -> Option<KicadPartInfo> {
        self.0.kicad()
    }
    fn extra_pin_types(&self) -> BTreeMap<String, PinType> {
        self.1.iter().map(|(id, t)| (id.to_string(), *t)).collect()
    }
}

#[test]
fn test_extra_pin_types() {
    // Pins without KiCad pin information get the extra types.
    let no_kicad = CustomPart {
        kicad: None,
        ..CustomPart::valid()
    };
    let driver = WithExtraTypes(no_kicad, vec![("1", PinType::Output)]);
    let mut circuit = CircuitBuilder::new();
    let a = circuit.instantiate_part(driver.clone());
    let b = circuit.instantiate_part(driver);
    circuit.connect(a["1"], b["1"]);
    circuit.label(a["1"], NetLabel::global("OUT"));
    circuit.no_connect(a["2"]);
    circuit.no_connect(b["2"]);
    let netlist = circuit.build(&()).to_netlist().unwrap();
    assert_eq!(
        netlist.components[0].pin_types,
        BTreeMap::from([("1".to_string(), PinType::Output)])
    );
    assert_eq!(
        summary(&netlist.erc(&ErcSettings::default())),
        vec![error(
            "net \"OUT\": pins of type output and output are connected: X1.1 (output) and X2.1 (output)"
        )]
    );

    // A pin with KiCad pin information keeps its type, and the extra type is reported, as is an
    // unknown pin ID.
    let both = WithExtraTypes(
        CustomPart::valid(),
        vec![("1", PinType::Output), ("x", PinType::Input)],
    );
    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(both);
    let errors = circuit.build(&()).to_netlist().unwrap_err();
    let kinds: Vec<_> = errors
        .errors
        .iter()
        .map(|error| error.kind.clone())
        .collect();
    assert_eq!(
        kinds,
        [
            CircuitErrorKind::DuplicatePinType {
                ref_name: "X1".into(),
                pin_id: "1".into()
            },
            CircuitErrorKind::UnknownPinId {
                ref_name: "X1".into(),
                pin_id: "x".into()
            },
        ]
    );
}

/// [`crate::test_parts::dual_comparator`] with typed pins: the outputs `output`, the inputs
/// `input`, and the common supply pins (4 and 8) `supply`.
fn typed_dual_comparator(output: PinType, input: PinType, supply: PinType) -> CustomPart {
    let mut part = crate::test_parts::dual_comparator();
    let info = part.kicad.as_mut().unwrap();
    for (id, pin) in &mut info.pins {
        pin.pin_type = match id.as_str() {
            "1" | "7" => output,
            "4" | "8" => supply,
            _ => input,
        };
    }
    part
}

/// A shared dual comparator with only unit 1 placed, its pins driven or read from outside.
fn one_unit_placed(part: CustomPart) -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let shared = circuit.shared_part(part);
    let u = circuit.place_unit(&shared, 1);
    circuit.virtual_pin(u["in_p"], PinType::Output, "in_p");
    circuit.virtual_pin(u["in_n"], PinType::Output, "in_n");
    circuit.virtual_pin(u["out"], PinType::Input, "out");
    circuit.power_flag(u["4"]);
    circuit.power_flag(u["8"]);
    circuit
}

#[test]
fn test_missing_units() {
    // KiCad 10 reports the unit B of a 4011 placed without it as missing_unit, missing_input_pin
    // and missing_power_pin (its supply pins are common to every unit), and not the pins of B.
    let part = typed_dual_comparator(PinType::Output, PinType::Input, PinType::PowerIn);
    assert_eq!(
        summary(&erc(&one_unit_placed(part))),
        vec![
            warning("part U1 has units that are not placed: B"),
            error("part U1 has power_in pins in units that are not placed: B"),
            warning("part U1 has input pins in units that are not placed: B"),
        ]
    );

    let part = typed_dual_comparator(PinType::Bidirectional, PinType::Passive, PinType::Passive);
    assert_eq!(
        summary(&erc(&one_unit_placed(part))),
        vec![
            warning("part U1 has units that are not placed: B"),
            warning("part U1 has bidirectional pins in units that are not placed: B"),
        ]
    );

    let part = typed_dual_comparator(PinType::Output, PinType::Input, PinType::PowerIn);
    let settings = ErcSettings::default()
        .with_severity(ErcRule::MissingUnit, Severity::Ignore)
        .with_severity(ErcRule::MissingPowerPin, Severity::Warning)
        .with_severity(ErcRule::MissingInputPin, Severity::Ignore);
    assert_eq!(
        summary(&erc_with(&one_unit_placed(part), &(), &settings)),
        vec![warning(
            "part U1 has power_in pins in units that are not placed: B"
        )]
    );
}

#[test]
fn test_placed_units_are_checked() {
    // With both units placed, the pins of unit 2 are checked as usual.
    let mut c = CircuitBuilder::new();
    let part = c.shared_part(typed_dual_comparator(
        PinType::Output,
        PinType::Input,
        PinType::PowerIn,
    ));
    let a = c.place_unit(&part, 1);
    let b = c.place_unit(&part, 2);
    c.power_flag(a["4"]);
    c.power_flag(b["8"]);
    c.virtual_pin(a["in_p"], PinType::Output, "in_p");
    c.virtual_pin(a["in_n"], PinType::Output, "in_n");
    c.virtual_pin(a["out"], PinType::Input, "out");
    assert_eq!(
        summary(&erc(&c)),
        vec![
            error(
                "net \"unconnected-(U1-Pad5)\": input pin U1.5 (input) is not driven by any output pin"
            ),
            error("net \"unconnected-(U1-Pad5)\": U1.5 (input) is not connected to anything"),
            error(
                "net \"unconnected-(U1-Pad6)\": input pin U1.6 (input) is not driven by any output pin"
            ),
            error("net \"unconnected-(U1-Pad6)\": U1.6 (input) is not connected to anything"),
            error("net \"unconnected-(U1-Pad7)\": U1.7 (output) is not connected to anything"),
        ]
    );
}

/// A channel placing unit `unit` of a dual comparator outside it: `input` on `in_p`, `threshold`
/// on `in_n` and `output` on `out`, and with `supply` the common pins 4 and 8 on `vcc` and `gnd`.
#[derive(Debug, Clone)]
struct ComparatorChannel {
    comparator: SharedPart,
    unit: u32,
    supply: bool,
}

#[derive(Interface)]
struct ComparatorChannelPorts<T = Node> {
    input: T,
    threshold: T,
    output: T,
    vcc: T,
    gnd: T,
}

impl SubcircuitGenerator for ComparatorChannel {
    type Options = ();
    type Interface = ComparatorChannelPorts;

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: ComparatorChannelPorts) {
        let u = c.place_unit(&self.comparator, self.unit);
        c.connect(u["in_p"], ports.input);
        c.connect(u["in_n"], ports.threshold);
        c.connect(u["out"], ports.output);
        if self.supply {
            c.connect(u["4"], ports.vcc);
            c.connect(u["8"], ports.gnd);
        }
    }
}

/// A shared dual comparator of a circuit of its own, for a channel checked alone.
fn outer_comparator() -> SharedPart {
    CircuitBuilder::<()>::new().shared_part(Named(
        "U_CMP",
        typed_dual_comparator(PinType::Output, PinType::Input, PinType::PowerIn),
    ))
}

#[test]
fn test_check_subcircuit_with_an_outer_shared_part() {
    let settings = ErcSettings::default();
    let mut channel = ComparatorChannel {
        comparator: outer_comparator(),
        unit: 2,
        supply: false,
    };
    let mut ports = ComparatorChannelPorts {
        input: Some(PinType::Output),
        threshold: Some(PinType::Output),
        output: Some(PinType::Input),
        vcc: None,
        gnd: None,
    };
    // The part stands in the channel: unit 1 is placed outside, and so are the supply pins,
    // which the channel does not connect.
    check_subcircuit(&channel, &(), &ports, &settings)
        .unwrap()
        .assert_clean();

    // The pins of the placed unit are checked.
    ports.input = None;
    let report = check_subcircuit(&channel, &(), &ports, &settings).unwrap();
    assert_eq!(
        summary(&report),
        vec![
            error(
                "net \"unconnected-(U1-Pad5)\": input pin U1.5 (input) is not driven by any output pin"
            ),
            error("net \"unconnected-(U1-Pad5)\": U1.5 (input) is not connected to anything"),
        ]
    );
    // The violation points at the placement.
    let trace = &report.violations[0].diagnostic.trace;
    assert_eq!(trace.0.last().unwrap().file(), file!());

    // The common pins that the channel connects are checked too.
    ports.input = Some(PinType::Output);
    channel.supply = true;
    let report = check_subcircuit(&channel, &(), &ports, &settings).unwrap();
    assert_eq!(
        summary(&report),
        vec![
            error(
                "net \"unconnected-(U1-Pad4)\": U1.4 (power_in) is not driven by any power_out pin (add a `power_flag` if it is powered from outside)"
            ),
            error("net \"unconnected-(U1-Pad4)\": U1.4 (power_in) is not connected to anything"),
            error(
                "net \"unconnected-(U1-Pad8)\": U1.8 (power_in) is not driven by any power_out pin (add a `power_flag` if it is powered from outside)"
            ),
            error("net \"unconnected-(U1-Pad8)\": U1.8 (power_in) is not connected to anything"),
        ]
    );
    ports.vcc = Some(PinType::PowerOut);
    ports.gnd = Some(PinType::PowerOut);
    check_subcircuit(&channel, &(), &ports, &settings)
        .unwrap()
        .assert_clean();
}

/// Two channels with the units of one comparator, checked alone.
#[derive(Debug, Clone)]
struct TwoChannels(SharedPart);

impl SubcircuitGenerator for TwoChannels {
    type Options = ();
    type Interface = [Node; 3];

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [a, b, out]: [Node; 3]) {
        for (unit, input) in [(1, a), (2, b)] {
            let channel = c.instantiate_subcircuit(ComparatorChannel {
                comparator: self.0.clone(),
                unit,
                supply: false,
            });
            c.connect(channel.input, input);
            c.connect(channel.threshold, input);
            c.connect(channel.output, out);
        }
    }
}

#[test]
fn test_check_subcircuit_with_units_placed_in_its_subcircuits() {
    // Both placements connect to one stand-in.
    let ports = [Some(PinType::Output), Some(PinType::Output), None];
    let report = check_subcircuit(
        &TwoChannels(outer_comparator()),
        &(),
        &ports,
        &ErcSettings::default(),
    )
    .unwrap();
    assert_eq!(
        summary(&report),
        vec![error(
            "net \"Net-(U1-Pad1)\": pins of type output and output are connected: U1.1 (output) and U1.7 (output)"
        )]
    );
}

/// A header with the pins `+5V`, `GND`, `GND`, and a short between the supply and the ground if
/// `shorted`.
#[derive(Debug, Clone)]
struct TwoGroundPins {
    shorted: bool,
}

impl SubcircuitGenerator for TwoGroundPins {
    type Options = ();
    type Interface = [Node; 3];

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [vcc, gnd, gnd2]: [Node; 3]) {
        let r = c.instantiate_part(Resistor0603::new("1k"));
        c.connect(r["1"], vcc);
        c.connect(r["2"], gnd);
        c.connect(gnd, gnd2);
        if self.shorted {
            c.connect(vcc, gnd);
        }
    }
}

/// Several ports on one net: one of them is the source. Declaring each a `PowerOut` is a conflict
/// like that of a supply shorted to the ground, which must be reported.
#[test]
fn test_check_subcircuit_with_ports_on_one_net() {
    let source = Some(PinType::PowerOut);
    let passive = Some(PinType::Passive);
    let conflicts = |shorted: bool, ports: [Option<PinType>; 3]| {
        let settings = ErcSettings::default();
        let report = check_subcircuit(&TwoGroundPins { shorted }, &(), &ports, &settings).unwrap();
        for violation in &report.violations {
            assert!(
                matches!(violation.kind(), ErcViolationKind::PinToPin { .. }),
                "{report}"
            );
        }
        report.violations.len()
    };
    assert_eq!(conflicts(false, [source, source, passive]), 0);
    assert_eq!(conflicts(false, [source, source, source]), 1);
    assert_eq!(conflicts(true, [source, source, passive]), 1);
}

/// A part with the outputs 1 and 2 (`X1`).
fn two_outputs() -> CustomPart {
    let mut part = CustomPart::valid();
    for pin in part.kicad.as_mut().unwrap().pins.values_mut() {
        pin.pin_type = PinType::Output;
    }
    part
}

fn unused(report: &ErcReport) -> Vec<String> {
    (report.unused_allowances.iter())
        .map(|unused| unused.to_string().lines().next().unwrap().to_string())
        .collect()
}

#[test]
fn test_allowed_pins() {
    let mut c = CircuitBuilder::new();
    let gnd = c.add_node();
    c.label(gnd, NetLabel::global("GND"));
    c.power_flag(gnd);
    let u = c.instantiate_part(two_outputs());
    for pin in ["1", "2"] {
        c.connect(u[pin], gnd);
        c.erc_allow_pin(u[pin], ErcRule::PinToPin);
    }
    let report = erc(&c);
    report.assert_clean();
    assert_eq!(unused(&report), [""; 0]);

    // The output of another part shorted to the ground is reported, once.
    let other = c.instantiate_part(two_outputs());
    c.connect(other["1"], gnd);
    c.no_connect(other["2"]);
    assert_eq!(
        summary(&erc(&c)),
        [error(
            "net \"GND\": pins of type output and output are connected: X2.1 (output) and X1.1 (output)"
        )]
    );
}

#[test]
fn test_unused_allowances() {
    let mut c = CircuitBuilder::new();
    let r = c.instantiate_part(Resistor0603::new("1k"));
    c.connect(r["1"], r["2"]);
    c.erc_allow_pin(r["1"], ErcRule::PinNotConnected);
    c.erc_allow(r["2"], ErcRule::PinToPin);
    let alone = c.instantiate_part(Resistor0603::new("1k"));
    c.erc_allow_pin(alone["1"], ErcRule::PinNotConnected);
    c.erc_allow(alone["2"], ErcRule::PinNotConnected);
    let label = c.add_node();
    c.label(label, NetLabel::global("SPARE"));
    c.erc_allow(label, ErcRule::NoConnectDangling);
    c.erc_allow(label, ErcRule::LabelOnlyNet);
    let report = erc(&c);
    // They are not violations.
    report.assert_clean();
    assert_eq!(
        unused(&report),
        [
            "net \"Net-(R1-Pad1)\": PinToPin is allowed but not violated",
            "net \"Net-(R1-Pad1)\": PinNotConnected is allowed for R1.1 (passive) but not violated",
            "net \"SPARE\": NoConnectDangling is allowed but not violated",
        ]
    );
    let trace = &report.unused_allowances[0].trace;
    assert_eq!(trace.0[0].file(), file!());
}

#[test]
fn test_allowed_ground_pin() {
    let mut part = CustomPart::valid();
    let info = part.kicad.as_mut().unwrap();
    for pin in info.pins.values_mut() {
        pin.pin_type = PinType::PowerIn;
        pin.name = Some("GND".into());
    }
    let mut c = CircuitBuilder::new();
    let u = c.instantiate_part(part);
    for (pin, net) in [("1", "GND"), ("2", "SENSE")] {
        c.label(u[pin], NetLabel::global(net));
        c.power_flag(u[pin]);
    }
    assert_eq!(erc(&c).violations.len(), 1);
    c.erc_allow_pin(u["2"], ErcRule::GroundPinNotGround);
    let report = erc(&c);
    report.assert_clean();
    assert_eq!(unused(&report), [""; 0]);
}

/// The allowance of a pin of a placed unit is one of the pin of the part, in the subcircuit alone
/// and in the circuit around it.
#[derive(Debug, Clone)]
struct GroundedUnit(SharedPart);

impl SubcircuitGenerator for GroundedUnit {
    type Options = ();
    type Interface = [Node; 1];

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [gnd]: [Node; 1]) {
        let u = c.place_unit(&self.0, 1);
        for pin in ["in_p", "in_n", "out"] {
            c.connect(u[pin], gnd);
        }
        c.erc_allow_pin(u["out"], ErcRule::PinToPin);
    }
}

#[test]
fn test_allowed_pin_of_a_placed_unit() {
    let ports = [Some(PinType::PowerOut)];
    let generator = GroundedUnit(outer_comparator());
    let report = check_subcircuit(&generator, &(), &ports, &ErcSettings::default()).unwrap();
    report.assert_clean();
    assert_eq!(unused(&report), [""; 0]);

    let mut c = CircuitBuilder::new();
    let part = typed_dual_comparator(PinType::Output, PinType::Input, PinType::Passive);
    let shared = c.shared_part(part);
    let [gnd] = c.instantiate_subcircuit(GroundedUnit(shared));
    c.power_flag(gnd);
    let settings = ErcSettings::default()
        .with_severity(ErcRule::MissingUnit, Severity::Ignore)
        .with_severity(ErcRule::MissingInputPin, Severity::Ignore)
        .with_severity(ErcRule::PinNotConnected, Severity::Ignore);
    let report = erc_with(&c, &(), &settings);
    report.assert_clean();
    assert_eq!(unused(&report), [""; 0]);
}

#[test]
fn test_wrong_pin_allowances() {
    let mut c = CircuitBuilder::<()>::new();
    let r = c.instantiate_part(Resistor0603::new("1k"));
    let node = c.add_node();
    c.connect(node, r["1"]);
    c.erc_allow_pin(node, ErcRule::PinToPin);
    c.erc_allow_pin(r["1"], ErcRule::SimilarNetNames);
    let built = c.build(&());
    let kinds: Vec<_> = built.errors().iter().map(|e| e.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            CircuitErrorKind::AllowanceNotOnPin {
                rule: ErcRule::PinToPin
            },
            CircuitErrorKind::RuleNotAboutPins {
                rule: ErcRule::SimilarNetNames
            },
        ]
    );
}
