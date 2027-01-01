//! Describe electronic circuits in Rust, test them with ERC and SPICE simulations, and hand them to
//! the KiCad 9 or 10 PCB editor (pcbnew) as a netlist.
//!
//! ```
//! use cuprite_wire::{
//!     basic::{Capacitor0603, OpAmpSot23, Resistor0603},
//!     circuit::{CircuitBuilder, Named},
//! };
//!
//! // An RC low-pass filter followed by a voltage follower.
//! let mut c: CircuitBuilder = CircuitBuilder::new();
//! let r1 = c.instantiate_part(Named("r1", Resistor0603::new("10k")));
//! let c1 = c.instantiate_part(Named("c1", Capacitor0603::new("100n")));
//! let amp = c.instantiate_part(Named("amp", OpAmpSot23::new("LMV321")));
//! c.connect(r1.p2, c1.p1);
//! c.connect(r1.p2, amp.in_p);
//! c.connect(amp.out, amp.in_n);
//! ```
//!
//! A circuit is described with a [`circuit::CircuitBuilder`], built
//! ([`circuit::CircuitBuilder::build`]) and converted into a [`netlist::Netlist`]
//! ([`circuit::BuiltCircuit::to_netlist`]), which is exported to KiCad
//! ([`netlist::Netlist::to_kicad`]), to SPICE ([`netlist::Netlist::to_spice`]), drawn as a
//! schematic ([`netlist::Netlist::to_schematic`]) or checked by ERC ([`netlist::Netlist::erc`]).
//!
//! # Guides
//!
//! | Guide | Contents |
//! |---|---|
//! | [Getting started](https://github.com/hyranno/cuprite_wire/blob/main/doc/getting_started.md) | from an empty project to a netlist in pcbnew: parts, a subcircuit, its ERC and SPICE tests, the board and its snapshot |
//! | [Describing circuits](https://github.com/hyranno/cuprite_wire/blob/main/doc/circuits.md) | parts, labels, subcircuits, errors ([`circuit`], [`parts`], [`subcircuit`]) |
//! | [Circuits of several boards](https://github.com/hyranno/cuprite_wire/blob/main/doc/boards.md) | boards, the wiring between them, its ERC and simulation, a netlist per board ([`circuit::CircuitBuilder::instantiate_board`], [`circuit::Board`]) |
//! | [Exporting a KiCad netlist](https://github.com/hyranno/cuprite_wire/blob/main/doc/kicad_netlist_usage.md) | the netlist for pcbnew and the bill of materials ([`kicad`]) |
//! | [Bringing a circuit into pcbnew](https://github.com/hyranno/cuprite_wire/blob/main/doc/pcbnew.md) | footprint libraries, importing again after a change, checking the board, `cargo cuprite` |
//! | [Drawing a schematic](https://github.com/hyranno/cuprite_wire/blob/main/doc/schematic.md) | the circuit as an SVG drawn by netlist2svg, its symbols ([`schematic`]) |
//! | [Generating parts from KiCad libraries](https://github.com/hyranno/cuprite_wire/blob/main/doc/kicad_part_macro.md) | [`kicad_part!`] and [`basic`] |
//! | [Parts from SPICE models](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_part_macro.md) | [`spice_part!`], the `sim` block, dialects |
//! | [Vendor models](https://github.com/hyranno/cuprite_wire/blob/main/doc/vendor_models.md) | SPICE and IBIS models that may not be redistributed: sharing and publishing parts that use them, `cargo cuprite` |
//! | [Pins of IBIS models](https://github.com/hyranno/cuprite_wire/blob/main/doc/ibis_part_macro.md) | `ibis_part!` (feature `ibis`): the pins of IBIS models, checked at compile time |
//! | [Exporting a SPICE netlist and simulating](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_netlist_usage.md) | test benches and ngspice ([`spice`]) |
//! | [Verifying a circuit in tests](https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md) | measuring waveforms, frequency responses and noise ([`spice::measure`]), standard values ([`values`]), tolerances, corners and Monte Carlo, limits of several metrics ([`spice::variation`]), ratings and stress ([`spice::stress`]), netlist snapshots ([`netlist::snapshot`]), the power budget of a board and the life of its battery ([`spice::power`]) |
//! | [Simulating I/O buffers with IBIS models](https://github.com/hyranno/cuprite_wire/blob/main/doc/ibis.md) | signal integrity with IBIS models (`spice::ibis`, feature `ibis`), [`spice::TransmissionLine`] |
//! | [Co-simulation with Rust models](https://github.com/hyranno/cuprite_wire/blob/main/doc/cosimulation.md) | microcontroller models driving the circuit (`spice::cosim`, feature `shared-ngspice`), XSPICE `d_cosim` ([`spice::xspice`]) |
//! | [Running firmware with a circuit](https://github.com/hyranno/cuprite_wire/blob/main/doc/firmware.md) | firmware written with `embedded-hal` (`cuprite_wire_embedded_hal`), in C or on an RTOS (`spice::cosim::FirmwareProcess`, feature `shared-ngspice`) |
//! | [Co-simulation in a browser](https://github.com/hyranno/cuprite_wire/blob/main/doc/web.md) | a co-simulation running in a web page (`cuprite_wire_web`, `wasm32-unknown-emscripten`) |
//! | [Electrical rules check](https://github.com/hyranno/cuprite_wire/blob/main/doc/erc.md) | [`erc`] |
//!
//! Existing open-hardware boards rewritten with this crate, and compared with their KiCad schematics, are in
//! [cuprite_wire_demos](https://github.com/hyranno/cuprite_wire_demos).

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::format_push_string
)]

pub mod basic;
pub mod circuit;
pub mod erc;
pub mod error;
pub mod kicad;
pub mod naming;
pub mod netlist;
pub mod parts;
pub mod schematic;
mod sexpr;
pub mod spice;
pub mod subcircuit;
pub mod trace;
mod uncompared;
pub mod values;

#[cfg(test)]
mod test_parts;

// Lets the code generated by `kicad_part!` / `spice_part!` refer to `::cuprite_wire` inside this crate too.
extern crate self as cuprite_wire;

pub use cuprite_wire_macros::{kicad_part, spice_part};

/// The IBIS reader [`cuprite_wire_ibis`], for the parts of [`spice::ibis`].
#[cfg(feature = "ibis")]
pub use cuprite_wire_ibis as ibis;
#[cfg(feature = "ibis")]
pub use cuprite_wire_macros::ibis_part;
