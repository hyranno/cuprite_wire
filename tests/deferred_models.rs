//! Parts whose SPICE library is read when the SPICE netlist is made (`library: deferred("...")`): with
//! a library that is missing, and with the same one that is there.

mod common;

use common::strings;
use cuprite_wire::{
    circuit::{CircuitBuilder, IntoPart},
    error::CircuitErrorKind,
    kicad_part,
    naming::NetLabel,
    netlist::Netlist,
    parts::{Part, PartExt},
    spice::{
        IndependentSource, ModelDevice, ModelLibrary, SpiceElement, SpicePartInfo, analysis::Op,
    },
    spice_part,
};

/// The parts with the models in the directory `$dir`. cargo sets `CARGO_MANIFEST_DIR` for the
/// compiler and for the tests.
macro_rules! parts {
    ($module:ident, $vsup:literal, $clamp:literal) => {
        mod $module {
            use super::*;

            kicad_part! {
                pub struct Vsup {
                    symbol: "test:VSUP",
                    pins: { "6" => "reset_n" },
                    sim: {
                        library: deferred($vsup),
                        name: "VSUP01",
                        pins: { "1" => "CTR", "2" => "CTS", "3" => "GND", "4" => "VDD", "5" => "SENSE", "6" => "RESET_B" },
                        params: { "VTH" => "0.6" },
                        dialect: pspice,
                    },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                    footprint_dir: "crates/kicad_lib/tests/fixtures/footprints",
                }
            }

            spice_part! {
                pub struct Clamp {
                    library: deferred($clamp),
                    name: "clamp",
                    device: D,
                }
            }

            spice_part! {
                pub struct Supervisor {
                    library: deferred($vsup),
                    name: "VSUP01",
                    ports: ["VDD", "GND", "SENSE", "RESET_B", "CTR", "CTS"],
                    pins: { "RESET_B" => "reset_n" },
                }
            }
        }
    };
}

parts!(
    missing,
    "${CUPRITE_WIRE_TEST_UNSET}/vsup01.lib",
    "${CUPRITE_WIRE_TEST_UNSET}/clamp.lib"
);
parts!(
    present,
    "${CARGO_MANIFEST_DIR}/crates/kicad_lib/tests/fixtures/models/vsup01.lib",
    "${CARGO_MANIFEST_DIR}/crates/kicad_lib/tests/fixtures/models/clamp.lib"
);

/// A supervisor with its supply at its input `sense`, and a clamp.
fn bench(vsup: impl IntoPart, [sense, reset]: [&str; 2], clamp: impl IntoPart) -> Netlist {
    let mut circuit = CircuitBuilder::new();
    let vsup = circuit.instantiate_part(vsup);
    let clamp = circuit.instantiate_part(clamp);
    let v = circuit.instantiate_part(IndependentSource::voltage(3.3));
    let pins = if sense == "5" {
        ["1", "2", "3", "4"]
    } else {
        ["CTR", "CTS", "GND", "VDD"]
    };
    let [ctr, cts, gnd, vdd] = pins.map(|pin| vsup[pin]);
    circuit.label(gnd, NetLabel::global("GND"));
    circuit.label(vdd, NetLabel::local("VDD"));
    circuit.label(vsup[reset], NetLabel::local("RESET"));
    circuit.label(ctr, NetLabel::local("CTR"));
    circuit.label(cts, NetLabel::local("CTS"));
    circuit.connect(vsup[sense], vdd);
    circuit.connect(clamp["K"], vdd);
    circuit.connect(clamp["A"], gnd);
    circuit.connect(v[IndependentSource::P], vdd);
    circuit.connect(v[IndependentSource::N], gnd);
    circuit.build(&()).to_netlist().unwrap()
}

#[test]
fn test_generated_elements() {
    let library = ModelLibrary::new("${CUPRITE_WIRE_TEST_UNSET}/vsup01.lib").pspice();
    let ports = [
        ("1", "CTR"),
        ("2", "CTS"),
        ("3", "GND"),
        ("4", "VDD"),
        ("5", "SENSE"),
        ("reset_n", "RESET_B"),
    ];
    assert_eq!(
        missing::Vsup::new().spice(),
        Some(SpicePartInfo::element(SpiceElement::from_library(
            library,
            "VSUP01 VTH=0.6",
            ports
        )))
    );
    // The library is not read, there or not: the constants are those of `params`.
    assert_eq!(missing::Vsup::PARAM_VTH, "VTH");
    // As the path is written, so that the netlist is the same everywhere.
    let fields = missing::Vsup::new().kicad().unwrap().fields;
    assert!(fields.contains(&(
        "Sim.Library".to_string(),
        "${CUPRITE_WIRE_TEST_UNSET}/vsup01.lib".to_string()
    )));
    let clamp = missing::Clamp::new();
    assert_eq!(clamp.ref_prefix(), "D");
    assert_eq!(clamp.value(), "clamp");
    assert_eq!(
        clamp.spice(),
        Some(SpicePartInfo::element(
            SpiceElement::from_library(
                "${CUPRITE_WIRE_TEST_UNSET}/clamp.lib",
                "clamp",
                [("A", "A"), ("K", "K")]
            )
            .with_model_device(ModelDevice::Diode)
        ))
    );
    assert_eq!(
        missing::Supervisor::new().pin_ids(),
        strings(&["VDD", "GND", "SENSE", "reset_n", "CTR", "CTS"])
    );
}

/// The element has the device given, and not only its letter, for `to_spice` to check.
#[test]
fn test_generated_devices() {
    macro_rules! check {
        ($($device:ident => $expected:ident [$($terminal:literal),*],)*) => {$({
            spice_part! {
                struct Device {
                    library: deferred("${CUPRITE_WIRE_TEST_UNSET}/device.lib"),
                    name: "model",
                    device: $device,
                    ports: [$($terminal),*],
                }
            }
            let element = SpiceElement::from_library(
                "${CUPRITE_WIRE_TEST_UNSET}/device.lib",
                "model",
                [$(($terminal, $terminal)),*],
            );
            let device = ModelDevice::$expected;
            assert_eq!(device.name(), stringify!($device));
            assert_eq!(
                Device::new().spice(),
                Some(SpicePartInfo::element(element.with_model_device(device)))
            );
        })*};
    }
    check! {
        D => Diode ["A", "K"],
        NPN => Npn ["C", "B", "E"],
        PNP => Pnp ["C", "B", "E"],
        NMOS => Nmos ["D", "G", "S"],
        PMOS => Pmos ["D", "G", "S"],
        NJFET => Njfet ["D", "G", "S"],
        PJFET => Pjfet ["D", "G", "S"],
    }
}

/// Only the SPICE netlist needs the library.
#[test]
fn test_missing_library() {
    let netlist = bench(
        missing::Vsup::new(),
        ["5", "reset_n"],
        missing::Clamp::new(),
    );
    netlist.to_schematic().to_string();
    let errors = netlist.to_spice().unwrap_err().errors;
    let missing: Vec<&str> = errors
        .iter()
        .filter_map(|e| match &e.kind {
            CircuitErrorKind::SpiceLibraryMissing { model, .. } => Some(model.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(missing, ["clamp", "VSUP01"]);

    let mut circuit = CircuitBuilder::new();
    circuit.instantiate_part(missing::Vsup::new());
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let text = netlist.to_kicad().unwrap().to_string();
    assert!(text.contains("${CUPRITE_WIRE_TEST_UNSET}/vsup01.lib"));
}

#[test]
fn test_present_library() {
    let of_symbol = bench(
        present::Vsup::new().with_spice_params([(present::Vsup::PARAM_VTH, "0.5")]),
        ["5", "reset_n"],
        present::Clamp::new(),
    );
    let of_model = bench(
        present::Supervisor::new(),
        ["SENSE", "reset_n"],
        present::Clamp::new(),
    );
    for netlist in [of_symbol, of_model] {
        let spice = netlist.to_spice().unwrap();
        let text = spice.to_string();
        // In the order of the `.subckt` line, and the anode first.
        assert!(
            text.contains(" /CTR /CTS 0 /RESET /VDD /VDD VSUP01"),
            "{text}"
        );
        assert!(text.contains("\nD1 0 /VDD clamp\n"), "{text}");
        assert_eq!(spice.ngbehavior(), Some("ps"));
        let deck = spice.deck();
        let reset = deck.voltage("/RESET").unwrap();
        let op = Op::new().probe(&reset);
        let result = deck.analysis(&op).run().unwrap().result(&op).unwrap();
        let value = result.get(&reset).unwrap();
        assert!((value - 3.3).abs() < 0.01, "{value}");
    }
}
