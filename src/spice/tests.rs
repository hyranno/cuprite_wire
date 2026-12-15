//! Export and simulation tests of whole circuits.
//!
//! The simulation tests run the `ngspice` program, which the devcontainer provides.

use crate::{
    circuit::{CircuitBuilder, Named},
    naming::NetLabel,
    spice::IndependentSource,
    test_parts::{self, rc_filter},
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

/// A window comparator written for PSpice (`IF` and `&` work only in ngspice's PSpice mode).
const PSPICE_WINDOW: &str = ".SUBCKT WINDOW IN OUT
E1 OUT 0 VALUE = { IF(V(IN) > 1 & V(IN) < 2, 5, 0) }
.ENDS WINDOW
";
