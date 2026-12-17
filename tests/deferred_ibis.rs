//! Parts whose IBIS file is read when the program runs (`library: deferred("...")`): with a file that is
//! missing, and with the same one that is there.

mod common;

use common::strings;
use cuprite_wire::{
    circuit::CircuitBuilder,
    error::CircuitErrorKind,
    ibis::Corner,
    ibis_part, kicad_part,
    naming::NetLabel,
    netlist::Netlist,
    parts::Part,
    spice::{
        IndependentSource, SpicePartInfo,
        digital::{DigitalSequence, Level},
        ibis::{
            IbisBuffer, IbisBufferError, IbisDiffBuffer, IbisDiffDriver, IbisDriver, IbisReceiver,
            IbisSeries, read_file, read_library,
        },
    },
};

const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/crates/kicad_lib/tests/fixtures/models/kicad_ibis.ibs"
);

/// The parts with the files `$board` and `$chip`. cargo sets `CARGO_MANIFEST_DIR` for the compiler and
/// for the tests.
macro_rules! parts {
    ($module:ident, $board:literal, $chip:literal) => {
        mod $module {
            use super::*;

            kicad_part! {
                pub struct Tx {
                    symbol: "test:IBIS_LEGACY",
                    footprint: none,
                    pins: { "2" => "out" },
                    ibis: {
                        library: deferred($board),
                        component: "Board",
                        pin: "5",
                        model: "out_3s",
                        driver: true,
                    },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                }
            }

            kicad_part! {
                pub struct Rx {
                    symbol: "test:IBIS_LEGACY",
                    footprint: none,
                    ibis: { library: deferred($board), component: "Board", pin: "2" },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                }
            }

            kicad_part! {
                pub struct DiffTx {
                    symbol: "test:IBIS_LEGACY_DIFF",
                    footprint: none,
                    ibis: {
                        library: deferred($board),
                        component: "Board",
                        pin: "4",
                        diff: true,
                        driver: true,
                    },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                }
            }

            kicad_part! {
                pub struct DiffRx {
                    symbol: "test:IBIS_LEGACY_DIFF",
                    footprint: none,
                    ibis: { library: deferred($board), component: "Board", pin: "3", diff: true },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                }
            }

            kicad_part! {
                /// An output that cannot release the pin.
                pub struct PushPull {
                    symbol: "test:IBIS_LEGACY",
                    footprint: none,
                    ibis: { library: deferred($board), component: "Board", pin: "8", driver: true },
                    symbol_dir: "crates/kicad_lib/tests/fixtures/symbols",
                }
            }

            ibis_part! {
                pub struct Chip {
                    library: deferred($chip),
                    component: "Chip",
                    pins: { tx => "3", io => { pin: "4", model: "in_cmos" } },
                    diff_pins: { rx => "2" },
                    series: { term => ["7", "8"] },
                }
            }
        }
    };
}

parts!(
    missing,
    "${CUPRITE_WIRE_TEST_UNSET}/kicad_ibis.ibs",
    "${CUPRITE_WIRE_TEST_UNSET}/ibis_part.ibs"
);
parts!(
    present,
    "${CARGO_MANIFEST_DIR}/crates/kicad_lib/tests/fixtures/models/kicad_ibis.ibs",
    "${CARGO_MANIFEST_DIR}/crates/kicad_lib/tests/fixtures/models/ibis_part.ibs"
);

/// A circuit with a source, whose ground does not depend on the parts under test.
fn grounded() -> CircuitBuilder {
    let mut circuit = CircuitBuilder::new();
    let source = circuit.instantiate_part(IndependentSource::voltage(3.3));
    circuit.label(source[IndependentSource::P], NetLabel::local("VDD"));
    circuit.label(source[IndependentSource::N], NetLabel::global("GND"));
    circuit
}

/// A driver, its line and a receiver.
fn link(tx: impl Part, rx: impl Part) -> Netlist {
    let mut circuit = grounded();
    let tx = circuit.instantiate_part(tx);
    let rx = circuit.instantiate_part(rx);
    circuit.connect(tx["out"], rx["2"]);
    circuit.label(tx["out"], NetLabel::local("LINE"));
    circuit.label(tx["1"], NetLabel::global("GND"));
    circuit.label(rx["1"], NetLabel::global("GND"));
    circuit.build(&()).to_netlist().unwrap()
}

fn sequence() -> DigitalSequence {
    DigitalSequence::new(Level::Low).at(1e-9, Level::High)
}

/// Only the SPICE netlist needs the file.
#[test]
fn test_missing_file() {
    let netlist = link(
        missing::Tx::new(Corner::Typ, sequence()),
        missing::Rx::new(Corner::Typ),
    );
    let schematic = netlist.to_schematic().to_string();
    let with_file = link(
        present::Tx::new(Corner::Typ, sequence()),
        present::Rx::new(Corner::Typ),
    );
    assert_eq!(schematic, with_file.to_schematic().to_string());
    let errors = netlist.to_spice().unwrap_err().errors;
    let mut models: Vec<&str> = errors
        .iter()
        .map(|e| match &e.kind {
            CircuitErrorKind::SpiceLibraryMissing {
                model,
                library,
                reason,
                ..
            } => {
                assert_eq!(library, "${CUPRITE_WIRE_TEST_UNSET}/kicad_ibis.ibs");
                assert!(reason.contains("CUPRITE_WIRE_TEST_UNSET"), "{reason}");
                model.as_str()
            }
            other => panic!("{other}"),
        })
        .collect();
    models.sort_unstable();
    assert_eq!(models, ["Board pin 2", "Board pin 5"]);

    // The KiCad netlist has the path as it is written.
    for fields in [
        missing::DiffTx::new(Corner::Typ, sequence()).kicad(),
        missing::DiffRx::new(Corner::Typ).kicad(),
    ]
    .map(|info| info.unwrap().fields)
    {
        let library = fields.iter().find(|(name, _)| name == "Sim.Library");
        assert_eq!(
            library.unwrap().1,
            "${CUPRITE_WIRE_TEST_UNSET}/kicad_ibis.ibs"
        );
    }
}

#[test]
fn test_missing_buffers() {
    let missing = |error: IbisBufferError| match error {
        IbisBufferError::Missing { library, .. } => library,
        other => panic!("{other}"),
    };
    let board = "${CUPRITE_WIRE_TEST_UNSET}/kicad_ibis.ibs";
    let chip = "${CUPRITE_WIRE_TEST_UNSET}/ibis_part.ibs";
    let rx = missing::Rx::new(Corner::Typ);
    assert_eq!(missing(rx.buffer().unwrap_err()), board);
    assert_eq!(missing::Rx::library().path(), board);
    assert_eq!(missing(missing::Chip::file().unwrap_err()), chip);
    assert_eq!(missing(missing::Chip::tx(Corner::Typ).unwrap_err()), chip);
    assert_eq!(missing(missing::Chip::rx(Corner::Typ).unwrap_err()), chip);
    assert_eq!(missing(missing::Chip::term(Corner::Typ).unwrap_err()), chip);
    assert_eq!(missing::Chip::COMPONENT, "Chip");
    assert_eq!(missing(read_library(chip).unwrap_err()), chip);
    // A relative path can never be found reliably.
    let relative = read_library("models/ibis_part.ibs").unwrap_err();
    assert!(relative.to_string().contains("not absolute"), "{relative}");
}

#[test]
fn test_present_file() {
    let elements = |info: Option<SpicePartInfo>| match info {
        Some(SpicePartInfo::Elements { elements, .. }) => elements,
        other => panic!("{other:?}"),
    };
    let file = read_file(PATH).unwrap();
    let of_pin = |pin| IbisBuffer::of_pin(&file, "Board", pin, Corner::Max).unwrap();

    let tx = present::Tx::new(Corner::Max, sequence());
    let buffer = IbisBuffer::of_pin_model(&file, "Board", "5", "out_3s", Corner::Max).unwrap();
    assert_eq!(tx.buffer().unwrap(), buffer);
    assert_eq!(tx.sequence(), &sequence());
    let mut expected = elements(IbisDriver::new(buffer, sequence()).spice());
    expected[0].nodes = strings(&["out", "1"]);
    assert_eq!(elements(tx.spice()), expected);

    let mut expected = elements(IbisReceiver::new(of_pin("2")).spice());
    expected[0].nodes = strings(&["2", "1"]);
    assert_eq!(elements(present::Rx::new(Corner::Max).spice()), expected);

    let pair = IbisDiffBuffer::of_pin(&file, "Board", "3", Corner::Max).unwrap();
    let mut expected = elements(IbisDiffDriver::new(pair.clone(), sequence()).spice());
    expected[0].nodes = strings(&["2", "3", "1"]);
    let diff = present::DiffTx::new(Corner::Max, sequence());
    assert_eq!(elements(diff.spice()), expected);
    let rx = present::DiffRx::new(Corner::Max);
    assert_eq!(rx.buffer().unwrap(), pair);

    let chip = present::Chip::file().unwrap();
    assert!(std::ptr::eq(chip, present::Chip::file().unwrap()));
    assert_eq!(
        present::Chip::io(Corner::Min).unwrap(),
        IbisBuffer::of_pin_model(chip, "Chip", "4", "in_cmos", Corner::Min).unwrap()
    );
    assert_eq!(
        present::Chip::term(Corner::Min).unwrap(),
        IbisSeries::of_pins(chip, "Chip", "7", "8", Corner::Min).unwrap()
    );

    let spice = link(tx, present::Rx::new(Corner::Max)).to_spice();
    assert!(spice.is_ok(), "{:?}", spice.err());
}

/// `new` does not know the model, so a level it cannot drive is an error of the SPICE netlist.
#[test]
fn test_level_not_driven() {
    let mut circuit = grounded();
    let released = DigitalSequence::new(Level::HiZ);
    assert_eq!(
        missing::PushPull::new(Corner::Typ, released.clone()).sequence(),
        &released
    );
    let tx = circuit.instantiate_part(present::PushPull::new(Corner::Typ, released));
    circuit.label(tx["1"], NetLabel::global("GND"));
    circuit.label(tx["2"], NetLabel::local("LINE"));
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let errors = netlist.to_spice().unwrap_err().errors;
    assert_eq!(errors.len(), 1);
    let CircuitErrorKind::InvalidSpiceModel { model, reason, .. } = &errors[0].kind else {
        panic!("{}", errors[0]);
    };
    assert_eq!(model, "Board pin 8");
    assert_eq!(reason, "the IBIS model `out_pp` (Output) cannot drive HiZ");
}
