//! Tests of the models of libraries read when the SPICE netlist is made.

use std::{fs, path::PathBuf};

use super::errors_of;
use crate::{
    circuit::CircuitBuilder,
    error::CircuitWarningKind,
    naming::NetLabel,
    parts::PartExt,
    spice::{
        IndependentSource, ModelDevice, ModelLibrary, SpiceElement, SpiceNetlist, SpicePartInfo,
        analysis::Op, temp_dir::TempDir,
    },
    test_parts::CustomPart,
};

/// A divider whose ports are not in the order of the pins, with a default that is not simulated
/// unless it is overridden, in a library that includes another one.
const DIVIDER: &str = "* divider\n.include \"parts/inner.lib\"\n\
    .subckt Divider COM TOP PARAMS: K=0.5\nXI TOP COM INNER K={K}\n.ends\n\
    .model DX D(Is=1e-14)\n.model NX NPN(Bf=100)\n";
const INNER: &str = ".subckt INNER A B PARAMS: K=1\nR1 A B {1k*K}\n.ends\n";

/// A library that does not exist.
const MISSING: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/nonexistent/amp.lib");

/// A library in a new directory.
fn library(text: &str) -> (TempDir, String) {
    let dir = TempDir::new("library").unwrap();
    fs::create_dir(dir.path().join("parts")).unwrap();
    fs::write(dir.path().join("parts/inner.lib"), INNER).unwrap();
    let path = dir.path().join("models.lib");
    fs::write(&path, text).unwrap();
    let path = path.to_str().unwrap().to_string();
    (dir, path)
}

fn part(element: SpiceElement) -> CustomPart {
    CustomPart {
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    }
}

fn divider(library: impl Into<ModelLibrary>) -> SpiceElement {
    SpiceElement::from_library(library, "DIVIDER", [("1", "top"), ("2", "COM")])
}

/// The SPICE netlist of `part` with 1 V from its pin `1` to its pin `2` on the ground.
fn bench(part: impl crate::circuit::IntoPart) -> SpiceNetlist {
    let mut circuit = CircuitBuilder::new();
    let nodes = circuit.instantiate_part(part);
    circuit.label(nodes["1"], NetLabel::local("IN"));
    circuit.label(nodes["2"], NetLabel::global("GND"));
    let v = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.connect(v[IndependentSource::P], nodes["1"]);
    circuit.connect(v[IndependentSource::N], nodes["2"]);
    let netlist = circuit.build(&()).to_netlist().unwrap();
    netlist.to_spice().unwrap()
}

fn has_line(netlist: &SpiceNetlist, line: &str) {
    let text = netlist.to_string();
    assert!(text.lines().any(|l| l == line), "{line:?} in:\n{text}");
}

#[test]
fn test_ports_by_name() {
    let (_dir, path) = library(DIVIDER);
    let netlist = bench(part(divider(path.as_str())));
    // In the order of the `.subckt` line, with the name as defined.
    has_line(&netlist, "X1 0 /IN Divider");
    let included = crate::spice::spice_path(std::path::Path::new(&path));
    has_line(&netlist, &format!(".include \"{included}\""));
    assert_eq!(netlist.ngbehavior(), None);

    // The parameters given for an instance are kept, and checked against the library.
    let params = |name: &str| part(divider(path.as_str())).with_spice_params([(name, "2")]);
    has_line(&bench(params("k")), "X1 0 /IN Divider k=2");
    assert_eq!(
        errors_of(params("gain")),
        ["X1: the subcircuit Divider has no parameter \"gain\" (its parameters are K)"]
    );
    let given =
        SpiceElement::from_library(path.as_str(), " divider  K=3", [("1", "TOP"), ("2", "COM")]);
    has_line(&bench(part(given)), "X1 0 /IN Divider K=3");
}

/// The model in the library is read for the nodes `GND` that ngspice misreads.
#[test]
fn test_gnd_of_library() {
    let (_dir, path) = library(
        ".subckt SUB A GND\nXI A GND INNER2\nXG A M SUB2\n.ends\n.subckt SUB2 A GND\nR1 A GND 1k\n.ends\n.subckt INNER2 A B\nCD A GND 1p\nR1 A B 1k\n.ends\n",
    );
    let sub = |pins| part(SpiceElement::from_library(path.as_str(), "sub", pins));
    let warnings: Vec<_> = (bench(sub([("1", "A"), ("2", "GND")])).warnings().iter())
        .map(|warning| warning.kind.clone())
        .collect();
    assert_eq!(
        warnings,
        [
            CircuitWarningKind::FloatingGnd {
                model: "SUB".into(),
                elements: vec!["CD".into()],
            },
            CircuitWarningKind::InnerGndPort {
                model: "SUB".into(),
                element: "XG".into(),
                subcircuit: "SUB2".into(),
                node: "M".into(),
            },
        ]
    );
    let errors = errors_of(sub([("2", "A"), ("1", "GND")]));
    assert!(
        matches!(errors.as_slice(), [error] if error.starts_with(
            "X1: pin \"1\" on the net \"/IN\" is the port \"GND\" of the SPICE subcircuit SUB"
        )),
        "{errors:?}"
    );
}

#[test]
fn test_simulate() {
    let (_dir, path) = library(DIVIDER);
    let netlist = bench(part(divider(path)).with_spice_params([("K", "4")]));
    let deck = netlist.deck();
    let current = deck.current("/V#1").unwrap();
    let op = Op::new().probe(&current);
    let result = deck.analysis(&op).run().unwrap().result(&op).unwrap();
    let value = result.get(&current).unwrap();
    assert!((value.abs() - 0.25e-3).abs() < 1e-9, "{value}");
}

#[test]
fn test_device_of_model() {
    let (_dir, path) = library(DIVIDER);
    // The cathode first.
    let diode = || SpiceElement::from_library(path.as_str(), "dx", [("2", "K"), ("1", "A")]);
    has_line(
        &bench(part(diode().with_model_device(ModelDevice::Diode))),
        "DX1 /IN 0 DX",
    );
    let errors = errors_of(part(diode()));
    assert!(
        matches!(errors.as_slice(), [e] if e.ends_with("(give it with `device: D`, or `SpiceElement::with_model_device(ModelDevice::Diode)`)")),
        "{errors:?}"
    );
    // The letter alone does not tell the device.
    let with_letter = |mut element: SpiceElement| {
        element.device = 'D';
        element
    };
    assert_eq!(errors_of(part(with_letter(diode()))), errors);
    let errors = errors_of(part(with_letter(divider(path.as_str()))));
    assert!(
        matches!(errors.as_slice(), [e] if e.contains("it is a subcircuit")),
        "{errors:?}"
    );
    // The symbol in a schematic does not depend on the order of the pins, nor needs the file.
    let schematic = |element| {
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(part(element));
        let netlist = circuit.build(&()).to_netlist().unwrap();
        netlist.to_schematic().to_string()
    };
    let missing = SpiceElement::from_library(MISSING, "dx", [("2", "K"), ("1", "A")]);
    assert_eq!(
        schematic(missing.with_model_device(ModelDevice::Diode)),
        schematic(SpiceElement::new('D', ["1", "2"], "DX"))
    );
}

/// The letter of the element is the same for both polarities, so only the device tells them apart.
#[test]
fn test_polarity_of_model() {
    use ModelDevice::{Diode, Njfet, Nmos, Npn, Pjfet, Pmos, Pnp};
    let (_dir, path) = library(
        ".model d D\n.model npn NPN\n.model pnp PNP\n.model nmos NMOS\n.model pmos PMOS\n\
         .model vdn VDMOS(Kp=1)\n.model vdp VDMOS(Kp=1 pchan)\n.model njf NJF\n.model pjf PJF\n",
    );
    let element = |name: &str, device: ModelDevice| {
        let terminals: &[&str] = match name {
            "d" => &["A", "K"],
            "npn" | "pnp" => &["C", "B", "E"],
            "nmos" | "pmos" => &["D", "G", "S", "B"],
            _ => &["D", "G", "S"],
        };
        let pins = ["1", "2", "3", "4"]
            .into_iter()
            .zip(terminals.iter().copied());
        SpiceElement::from_library(path.as_str(), name, pins).with_model_device(device)
    };
    let part = |element: SpiceElement| CustomPart {
        pin_ids: ["1", "2", "3", "4"][..element.nodes.len()].to_vec(),
        ..part(element)
    };
    for (name, device, other) in [
        ("npn", Npn, Pnp),
        ("pnp", Pnp, Npn),
        ("nmos", Nmos, Pmos),
        ("pmos", Pmos, Nmos),
        ("vdn", Nmos, Pmos),
        ("vdp", Pmos, Nmos),
        ("njf", Njfet, Pjfet),
        ("pjf", Pjfet, Njfet),
        ("d", Diode, Npn),
    ] {
        bench(part(element(name, device)));
        let errors = errors_of(part(element(name, other)));
        let expected = format!(
            "use `device: {}`, not {} (`SpiceElement::with_model_device` in a hand-written part)",
            device.name(),
            other.name()
        );
        assert!(
            matches!(errors.as_slice(), [e] if e.ends_with(&expected)),
            "{expected:?} in {errors:?}"
        );
    }

    let (_dir, path) = library(DIVIDER);
    let errors = errors_of(part(divider(path.as_str()).with_model_device(Npn)));
    assert!(
        matches!(errors.as_slice(), [e] if e.contains("is not a .model; leave out `device`")),
        "{errors:?}"
    );
}

#[test]
fn test_missing_library() {
    // Everything but the SPICE netlist is made without the files; all that are missing are reported.
    let mut circuit = CircuitBuilder::new();
    let paths = [MISSING, "${CUPRITE_WIRE_TEST_UNSET}/amp.lib"];
    for path in paths {
        let nodes = circuit.instantiate_part(part(divider(path)));
        circuit.label(nodes["1"], NetLabel::local("IN"));
        circuit.label(nodes["2"], NetLabel::global("GND"));
    }
    let netlist = circuit.build(&()).to_netlist().unwrap();
    assert!(netlist.to_kicad().is_ok());
    let errors = netlist.to_spice().unwrap_err().errors;
    let errors: Vec<String> = errors.iter().map(|e| e.kind.to_string()).collect();
    assert_eq!(
        errors,
        [
            format!(
                "X1: the library {MISSING:?} of the SPICE model DIVIDER is missing: there is no file \
                 {MISSING}"
            ),
            "X2: the library \"${CUPRITE_WIRE_TEST_UNSET}/amp.lib\" of the SPICE model DIVIDER is \
             missing: environment variable CUPRITE_WIRE_TEST_UNSET in \
             \"${CUPRITE_WIRE_TEST_UNSET}/amp.lib\" is not set"
                .to_string(),
        ]
    );
}

/// The units of a part with the same problem report it once; other parts and models are other problems.
#[test]
fn test_problem_of_several_elements() {
    let (_dir, path) = library(DIVIDER);
    let two = |library: &str, names: [&str; 2]| {
        let element = |name, suffix| {
            SpiceElement::from_library(library, name, [("1", "TOP"), ("2", "COM")])
                .with_suffix(suffix)
        };
        CustomPart {
            spice: Some(SpicePartInfo::elements([
                element(names[0], "A"),
                element(names[1], "B"),
            ])),
            ..CustomPart::valid()
        }
    };
    assert_eq!(errors_of(two(MISSING, ["AMP", "AMP"])).len(), 1);
    assert_eq!(errors_of(two(&path, ["AMP", "AMP"])).len(), 1);
    assert_eq!(errors_of(two(MISSING, ["AMP", "BUFFER"])).len(), 2);

    let mut circuit = CircuitBuilder::new();
    for _ in 0..2 {
        let nodes = circuit.instantiate_part(two(MISSING, ["AMP", "AMP"]));
        circuit.label(nodes["1"], NetLabel::local("IN"));
        circuit.label(nodes["2"], NetLabel::global("GND"));
    }
    let errors = circuit.build(&()).to_netlist().unwrap().to_spice();
    let errors = errors.unwrap_err().errors;
    let errors: Vec<String> = errors.iter().map(|e| e.kind.to_string()).collect();
    assert!(
        matches!(errors.as_slice(), [a, b] if a.starts_with("X1: ") && b.starts_with("X2: ")),
        "{errors:?}"
    );
}

#[test]
fn test_variable() {
    // Set by cargo for the tests.
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&target).unwrap();
    let dir = TempDir::new_in(&target, "library").unwrap();
    fs::write(
        dir.path().join("d.lib"),
        ".subckt DIVIDER TOP COM\nR1 TOP COM 1\n.ends\n",
    )
    .unwrap();
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    let library = format!("${{CARGO_MANIFEST_DIR}}/target/{name}/d.lib");
    has_line(&bench(part(divider(library))), "X1 /IN 0 DIVIDER");
}

/// The only error of `element`, without what it is about.
fn error(element: SpiceElement) -> String {
    let errors = errors_of(part(element));
    let [error] = errors.as_slice() else {
        panic!("{errors:?}");
    };
    let (_, reason) = error.split_once(" cannot be used: ").expect(error);
    reason.to_string()
}

#[test]
fn test_invalid_models() {
    let (_dir, path) = library(DIVIDER);
    let map = |pins: [(&'static str, &'static str); 2]| {
        SpiceElement::from_library(path.as_str(), "divider", pins)
    };
    assert!(
        error(divider("models/amp.lib")).starts_with("the path models/amp.lib is not absolute")
    );
    let unknown = SpiceElement::from_library(path.as_str(), "DIVIDE", [("1", "TOP"), ("2", "COM")]);
    assert!(error(unknown).contains("Divider"), "similar names");
    assert!(
        error(map([("1", "TOP"), ("2", "GND")]))
            .contains("has no port \"GND\"; its ports are COM TOP")
    );
    assert!(error(map([("1", "TOP"), ("2", "TOP")])).contains("port TOP is mapped twice"));
    let mut uneven = divider(path.as_str());
    uneven.nodes.push("1".into());
    assert_eq!(
        errors_of(part(uneven)),
        ["X1: 3 nodes for 2 ports of the library model"]
    );
    // A port without a pin.
    let pin = CustomPart {
        spice: Some(
            SpicePartInfo::element(SpiceElement::from_library(
                path.as_str(),
                "divider",
                [("1", "TOP")],
            ))
            .with_unused_pins(["2"]),
        ),
        ..CustomPart::valid()
    };
    let errors = errors_of(pin);
    assert!(
        errors[0].contains("no pin is mapped to the ports COM"),
        "{errors:?}"
    );
    // A missing file that the library includes.
    let (_dir, path) = library(".include \"missing.lib\"\n.subckt DIVIDER TOP COM\n.ends\n");
    assert!(error(divider(path)).contains("missing.lib"));
}

#[test]
fn test_dialects() {
    let limit = ".subckt DIVIDER TOP COM\nB1 TOP COM I = LIMIT(V(TOP,COM), 0, 1)\n.ends\n";
    let (_dir, path) = library(limit);
    assert_eq!(bench(part(divider(path.as_str()))).ngbehavior(), Some("ps"));
    let given = ModelLibrary::new(path.as_str()).ngspice();
    let message = error(divider(given));
    // The options of the API and of the macros.
    let pspice = "use `dialect: pspice` (`ModelLibrary::pspice` for a `SpiceElement`)";
    assert!(message.contains(pspice), "{message}");

    let (_dir, path) = library(".LIB \"parts/inner.lib\"\n.subckt DIVIDER TOP COM\n.ends\n");
    let message = error(divider(ModelLibrary::new(path).ngspice()));
    assert!(message.ends_with(pspice), "{message}");

    let model = ".subckt DIVIDER TOP COM\nA1 %v[TOP] %v[COM] src\n\
        .model src filesource(file=\"data.txt\")\n.ends\n";
    let (dir, path) = library(model);
    fs::write(dir.path().join("data.txt"), "0 0\n").unwrap();
    let message = error(divider(path));
    assert!(
        message.contains("write an absolute path in the library"),
        "{message}"
    );
    assert!(!message.contains("sim_model"), "{message}");
}

/// A part with several elements resolves each of them.
#[test]
fn test_several_elements() {
    let (_dir, path) = library(DIVIDER);
    let two = CustomPart {
        spice: Some(SpicePartInfo::elements([
            divider(path.as_str()).with_suffix("A"),
            SpiceElement::from_library(path.as_str(), "INNER", [("2", "B"), ("1", "A")])
                .with_suffix("B"),
        ])),
        ..CustomPart::valid()
    };
    let netlist = bench(two);
    has_line(&netlist, "X1A 0 /IN Divider");
    has_line(&netlist, "X1B /IN 0 INNER");
}
