//! Uses the parts of another crate without their models, and then with them.

use std::{fs, path::PathBuf};

use cuprite_wire::{
    circuit::CircuitBuilder,
    erc::ErcSettings,
    naming::NetLabel,
    netlist::Netlist,
    parts::Part,
    spice::{ExternalLibrary, IndependentSource, ModelLibrary, SpiceElement, SpicePartInfo},
};
use external_parts::{Clamp, Supervisor, Vsup};

const CLAMP: &str = "e388a7416678794c7e6aaaa6c203b02103d9b17e005dc42022cd35042d9d136f";

/// A supervisor on a supply of 3.3 V, with a clamp.
fn bench(vsup: impl Part, pins: [&str; 6]) -> Netlist {
    let mut circuit = CircuitBuilder::new();
    let vsup = circuit.instantiate_part(vsup);
    let clamp = circuit.instantiate_part(Clamp::new());
    let v = circuit.instantiate_part(IndependentSource::voltage(3.3));
    let [ctr, cts, gnd, vdd, sense, reset] = pins.map(|pin| vsup[pin]);
    for (node, name) in [(ctr, "CTR"), (cts, "CTS"), (vdd, "VDD"), (reset, "RESET")] {
        circuit.label(node, NetLabel::local(name));
    }
    circuit.label(gnd, NetLabel::global("GND"));
    circuit.connect(sense, vdd);
    circuit.connect(clamp["K"], vdd);
    circuit.connect(clamp["A"], gnd);
    circuit.connect(v[IndependentSource::P], vdd);
    circuit.connect(v[IndependentSource::N], gnd);
    circuit.build(&()).to_netlist().unwrap()
}

fn errors(netlist: &Netlist) -> Vec<String> {
    let errors = netlist.to_spice().unwrap_err().errors;
    errors.iter().map(|e| e.kind.to_string()).collect()
}

/// The only test of this binary, as it sets an environment variable.
#[test]
fn test_external_models() {
    let dir = std::env::temp_dir().join(format!("cuprite_external_parts_{}", std::process::id()));
    // SAFETY: no other thread reads the environment.
    unsafe { std::env::set_var("CUPRITE_WIRE_MODELS_DIR", &dir) };

    // The declaration is part of the element, whether it is in Cargo.toml or in the macro.
    let clamp = ExternalLibrary::new([("clamp.lib", CLAMP)]).with_page("https://example.com/clamp");
    let expected = SpiceElement::from_library(clamp.clone(), "clamp", [("A", "A"), ("K", "K")]);
    assert_eq!(
        Clamp::new().spice(),
        Some(SpicePartInfo::element(expected.with_device('D')))
    );
    let library = |part: &dyn Part| -> ModelLibrary {
        let Some(SpicePartInfo::Elements { elements, .. }) = part.spice() else {
            panic!();
        };
        elements[0].library.clone().unwrap().library
    };
    let vsup = library(&Vsup::new());
    assert_eq!(vsup.path(), library(&Supervisor::new()).path());
    let vsup = vsup.declaration().unwrap().clone();
    assert_eq!(vsup.page(), Some("https://example.com/vsup01"));

    // The KiCad netlist and ERC need no model, and the netlist is the same on every machine.
    let mut circuit = CircuitBuilder::new();
    let nodes = circuit.instantiate_part(Vsup::new());
    circuit.connect(nodes["4"], nodes["5"]);
    let circuit = circuit.build(&());
    let netlist = circuit.to_netlist().unwrap();
    // The pins that are not connected.
    assert!(netlist.erc(&ErcSettings::default()).has_errors());
    let text = netlist.to_kicad().unwrap().to_string();
    let path = format!("${{CUPRITE_WIRE_MODELS_DIR}}/{}/vsup01.lib", vsup.key());
    assert!(text.contains(&path), "{text}");

    // The SPICE netlist does: every part says what is missing.
    let of_symbol = bench(Vsup::new(), ["1", "2", "3", "4", "5", "reset_n"]);
    let of_model = bench(
        Supervisor::new(),
        ["CTR", "CTS", "GND", "VDD", "SENSE", "RESET_B"],
    );
    let missing = errors(&of_symbol);
    let files = |library: &ExternalLibrary| dir.join(library.key());
    let clamp_message = format!(
        "D1: the library {:?} of the SPICE model clamp is missing: there is no clamp.lib in {}; get \
         it from the page https://example.com/clamp, and put it there",
        clamp.path(),
        files(&clamp).display()
    );
    assert_eq!(missing.len(), 2, "{missing:?}");
    assert!(missing.contains(&clamp_message), "{missing:?}");
    assert!(
        missing[1].ends_with(
            "get it from https://example.com/vsup01.zip (see https://example.com/vsup01), and put it there"
        ),
        "{missing:?}"
    );

    // With the files, without compiling again.
    let models = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/kicad_lib/tests/fixtures/models");
    for library in [&clamp, &vsup] {
        fs::create_dir_all(files(library)).unwrap();
        for (name, _) in library.files() {
            fs::copy(models.join(name), files(library).join(name)).unwrap();
        }
    }
    for netlist in [&of_symbol, &of_model] {
        let spice = netlist.to_spice().unwrap();
        let text = spice.to_string();
        assert!(
            text.contains(" /CTR /CTS 0 /RESET /VDD /VDD VSUP01"),
            "{text}"
        );
        assert_eq!(spice.ngbehavior(), Some("ps"));
    }

    // Never a model other than the one declared.
    fs::write(files(&clamp).join("clamp.lib"), ".model clamp D\n").unwrap();
    let changed = errors(&of_symbol);
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(
        changed[0].contains("cannot be used: the files in") && changed[0].contains(CLAMP),
        "{changed:?}"
    );
    fs::remove_dir_all(&dir).unwrap();
}
