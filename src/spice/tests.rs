//! Export and simulation tests of whole circuits.
//!
//! The simulation tests run the `ngspice` program, which the devcontainer provides.

use crate::{
    circuit::{CircuitBuilder, Named},
    error::CircuitErrorKind,
    naming::NetLabel,
    spice::{IndependentSource, SpiceElement, SpicePartInfo},
    test_parts::{self, Capacitor, CustomPart, Resistor, rc_filter},
};

/// Defines a module per test function, with a test running it on each [`Simulator`]:
/// `cli` ([`Ngspice`]) and, with the `shared-ngspice` feature, `shared` ([`SharedNgspice`]).
/// The backends must give the same results.
///
/// [`SharedNgspice`]: crate::spice::SharedNgspice
macro_rules! on_each_simulator {
    ($($name:ident),* $(,)?) => {$(
        mod $name {
            #[test]
            fn cli() {
                super::$name(&crate::spice::Ngspice::default());
            }

            #[cfg(feature = "shared-ngspice")]
            #[test]
            fn shared() {
                super::$name(&crate::spice::SharedNgspice::default());
            }
        }
    )*};
}
#[cfg(feature = "ibis")]
pub(crate) use on_each_simulator;

mod analysis;
mod devices;
mod digital;
mod export;
mod library;
#[cfg(feature = "shared-ngspice")]
mod shared;
mod simulation;
mod warnings;

fn check_golden(name: &str, text: &impl ToString) {
    test_parts::check_golden(name, &text.to_string());
}

/// [`rc_filter`] driven by a voltage source on `IN`.
pub(super) fn rc_filter_bench(source: IndependentSource) -> CircuitBuilder {
    let mut circuit = rc_filter();
    let v = circuit.instantiate_part(Named("source", source));
    circuit.label(v[IndependentSource::P], NetLabel::local("IN"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    circuit
}

/// The errors of the SPICE netlist of `part` (with the pins `1` and `2`) from `IN` to `GND`.
fn errors_of(part: impl crate::circuit::IntoPart) -> Vec<String> {
    let mut circuit = CircuitBuilder::new();
    let nodes = circuit.instantiate_part(part);
    circuit.label(nodes["1"], NetLabel::local("IN"));
    circuit.label(nodes["2"], NetLabel::global("GND"));
    match circuit.build(&()).to_netlist().unwrap().to_spice() {
        Ok(_) => Vec::new(),
        // Without the part in error, nothing is on the ground.
        Err(errors) => (errors.errors.iter().map(|e| &e.kind))
            .filter(|kind| **kind != CircuitErrorKind::GroundMissing)
            .map(|kind| kind.to_string())
            .collect(),
    }
}

/// A window comparator written for PSpice (`IF` and `&` work only in ngspice's PSpice mode).
const PSPICE_WINDOW: &str = ".SUBCKT WINDOW IN OUT
E1 OUT 0 VALUE = { IF(V(IN) > 1 & V(IN) < 2, 5, 0) }
.ENDS WINDOW
";

/// A circuit whose source switches whenever the output crosses 0.5 V, which ngspice cannot step over
/// with its default tolerances.
pub(super) fn chattering_circuit() -> CircuitBuilder {
    let element = SpiceElement::new(
        'B',
        ["1", "2"],
        "V = time < 0.2m ? 0.4 : (v(FB) > 0.5 ? 0 : 1)",
    );
    let mut circuit = CircuitBuilder::new();
    let source = circuit.instantiate_part(CustomPart {
        ref_prefix: "B",
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    });
    let r = circuit.instantiate_part(Resistor("1k"));
    let c = circuit.instantiate_part(Capacitor("1n"));
    circuit.connect(source["1"], r["1"]);
    circuit.connect(r["2"], c["1"]);
    circuit.label(c["1"], NetLabel::global("FB"));
    circuit.label(source["2"], NetLabel::global("GND"));
    circuit.label(c["2"], NetLabel::global("GND"));
    circuit
}
