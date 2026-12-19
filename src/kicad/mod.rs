//! KiCad-specific part information, netlist export and bill of materials.
//!
//! See the guide [Exporting a KiCad netlist](https://github.com/hyranno/cuprite_wire/blob/main/doc/kicad_netlist_usage.md).

pub mod bom;
pub mod close_values;
pub mod netlist;
pub mod part;

pub use bom::{BomColumn, BomField, BomGrouping, BomOptions, BomRow, BomWarning, KicadBom};
pub use close_values::{CloseValue, CloseValueOptions, Combination, Connection, ValueUse};
pub use netlist::KicadNetlist;
pub use part::{
    KicadPartInfo, KicadPinInfo, LibId, LibIdError, PartFlags, PinInfoProblem, unit_letters,
};
