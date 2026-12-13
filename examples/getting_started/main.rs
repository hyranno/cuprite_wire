//! The board of `doc/getting_started.md`: a connector and a buffered low-pass filter, checked with
//! ERC and written as a KiCad netlist for pcbnew.
//!
//! ```text
//! J1 IN --> [filter: RC low-pass, 159 Hz, buffered] --> J1 OUT
//! ```
//!
//! Run `cargo run --example getting_started --features kicad-libraries > getting_started.net`, and
//! `cargo test --example getting_started --features kicad-libraries` (the tests need ngspice).
//! The connector comes from the KiCad libraries (`KICAD10_SYMBOL_DIR`, ... or `/usr/share/kicad`).

mod filter;

use std::{io, process::ExitCode};

use cuprite_wire::{
    circuit::{CircuitBuilder, Named},
    erc::ErcSettings,
    kicad_part,
    naming::NetLabel,
};

use crate::filter::BufferedLowPass;

kicad_part! {
    /// A 1x04 pin header: +5V, GND, the input and the output.
    pub struct Header1x04 {
        symbol: "Connector_Generic:Conn_01x04",
        footprint: "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical",
    }
}

/// The whole board.
fn board() -> CircuitBuilder {
    let mut board = CircuitBuilder::new();
    let j1 = board.instantiate_part(Named("j1", Header1x04::new()));
    let filter = board.instantiate_subcircuit(Named(
        "filter",
        BufferedLowPass {
            r: "10k",
            c: "100n",
        },
    ));

    board.label(j1["1"], NetLabel::global("+5V"));
    board.label(j1["2"], NetLabel::global("GND"));
    // The supply comes in through the connector's passive pins: flag it for ERC, as with
    // KiCad's PWR_FLAG.
    board.power_flag(j1["1"]);
    board.power_flag(j1["2"]);

    board.connect(j1["1"], filter.vcc);
    board.connect(j1["2"], filter.gnd);
    board.connect(j1["3"], filter.input);
    board.connect(filter.output, j1["4"]);
    board.label(j1["3"], NetLabel::local("IN"));
    board.label(j1["4"], NetLabel::local("OUT"));
    board
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let netlist = board().build(&()).to_netlist()?;
    let report = netlist.erc(&ErcSettings::default());
    if !report.is_clean() {
        eprintln!("{report}");
    }
    if report.has_errors() {
        eprintln!("ERC failed; the netlist is not written");
        return Ok(ExitCode::FAILURE);
    }
    netlist
        .to_kicad()?
        .with_source("examples/getting_started/main.rs")
        .write(&mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The board as a whole passes ERC.
    #[test]
    fn board_erc() {
        board()
            .build(&())
            .to_netlist()
            .unwrap()
            .erc(&ErcSettings::default())
            .assert_clean();
    }

    /// The board matches its committed snapshot, `board.snapshot`. After an intended change, run
    /// `CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test --example getting_started --features
    /// kicad-libraries board_snapshot` and commit the snapshot with the change.
    #[test]
    fn board_snapshot() {
        let netlist = board().build(&()).to_netlist().unwrap();
        netlist.snapshot().assert_matches(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/getting_started/board.snapshot"
        ));
    }
}
