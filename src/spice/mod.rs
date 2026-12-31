//! SPICE-specific part information, netlist export and simulation with ngspice.
//!
//! See the guide [Exporting a SPICE netlist and simulating](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_netlist_usage.md).

pub mod analysis;
pub mod cases;
#[cfg(feature = "shared-ngspice")]
pub mod cosim;
pub mod deck;
pub mod devices;
pub mod digital;
mod element_power;
#[cfg(feature = "ibis")]
pub mod ibis;
mod library;
pub mod location;
pub mod measure;
mod model;
pub mod netlist;
pub mod options;
pub mod part;
pub mod power;
mod retry;
mod run_limit;
#[cfg(feature = "shared-ngspice")]
pub mod shared;
pub mod simulation;
pub mod sources;
pub mod stress;
mod subcircuit;
mod switches;
mod temp_dir;
mod terminals;
pub mod value;
pub mod variation;
pub mod xspice;

pub use cases::{CaseError, run_cases, run_cases_named};
pub use cuprite_wire_kicad_lib::deferred::ExternalLibrary;
pub use deck::SpiceDeck;
pub use library::{LibraryModel, ModelDevice, ModelLibrary};
pub use location::NodeLocation;
pub use netlist::{
    ExcludedPart, GROUND, PartPinError, PartPinRef, Series, SpiceNetlist, SpiceOptions,
    spice_node_name,
};
pub use options::SimOptions;
pub use part::{ModelSource, SpiceDialect, SpiceElement, SpicePartInfo, SpiceProblem};
#[cfg(feature = "shared-ngspice")]
pub use shared::SharedNgspice;
pub use simulation::{Ngspice, Simulation, SimulationError, Simulator, Table};
pub use sources::{Ammeter, IndependentSource, SourceKind, TransmissionLine, Waveform};
pub use value::{spice_number, spice_value};

#[cfg(test)]
mod tests;

pub(crate) use cuprite_wire_kicad_lib::spice_lib::spice_path;
