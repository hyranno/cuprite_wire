//! A single-supply analog front end for a sensor, in front of an ADC: a board described with
//! subcircuits, each tested alone with ERC and SPICE, and exported to pcbnew.
//!
//! ```text
//! J1 IN --> [preamp: AC coupling, x11] --> [filter: 2nd-order low-pass, 1.1 kHz] --> J1 OUT
//!                    ^                               ^
//!                    +----------- [bias: VREF = +5V / 2]
//! ```
//!
//! Run `cargo run --example sensor_frontend > sensor_frontend.net` to check the board with ERC
//! and write its KiCad netlist, `cargo run --example sensor_frontend -- --bom > bom.csv` to write
//! its bill of materials instead (`-- --close-values` to list values that might be merged),
//! `cargo run --example sensor_frontend -- --schematic > board.json` to write a drawing of the
//! board for netlist2svg (`--schematic /preamp/` for a subcircuit alone), and
//! `cargo test --example sensor_frontend` to test the subcircuits. See
//! `examples/sensor_frontend/README.md`.

mod bias;
mod close_values;
mod filter;
mod parts;
mod preamp;
mod stage;

#[cfg(test)]
mod bench;

use std::{io, process::ExitCode};

use cuprite_wire::{
    circuit::{CircuitBuilder, Named},
    erc::ErcSettings,
    kicad::BomOptions,
    naming::NetLabel,
    schematic::SchematicOptions,
};

use crate::{
    bias::MidSupply,
    close_values::{E12_NEIGHBORS, close_values},
    filter::LowPass,
    parts::Header1x04,
    preamp::Preamp,
};

/// The whole board.
fn board() -> CircuitBuilder {
    let mut board = CircuitBuilder::new();

    // J1: 1 = +5V, 2 = GND, 3 = sensor signal, 4 = filtered output to the ADC.
    let j1 = board.instantiate_part(Named("j1", Header1x04::new()));
    let vcc = j1["1"];
    let gnd = j1["2"];
    board.label(vcc, NetLabel::global("+5V"));
    board.label(gnd, NetLabel::global("GND"));
    board.label(j1["3"], NetLabel::local("IN"));
    board.label(j1["4"], NetLabel::local("OUT"));
    // The supply comes in through the connector's passive pins: flag it for ERC, as with
    // KiCad's PWR_FLAG.
    board.power_flag(vcc);
    board.power_flag(gnd);

    let bias = board.instantiate_subcircuit(Named("bias", MidSupply));
    let preamp = board.instantiate_subcircuit(Named("preamp", Preamp::default()));
    let filter = board.instantiate_subcircuit(Named("filter", LowPass));
    for (stage_vcc, stage_gnd) in [
        (bias.vcc, bias.gnd),
        (preamp.vcc, preamp.gnd),
        (filter.vcc, filter.gnd),
    ] {
        board.connect(stage_vcc, vcc);
        board.connect(stage_gnd, gnd);
    }
    board.label(bias.vref, NetLabel::local("VREF"));
    board.connect(preamp.vref, bias.vref);
    board.connect(filter.vref, bias.vref);

    board.connect(j1["3"], preamp.input);
    board.connect(preamp.output, filter.input);
    board.label(preamp.output, NetLabel::local("AMP"));
    board.connect(filter.output, j1["4"]);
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(at) = args.iter().position(|arg| arg == "--schematic") {
        // The whole board, or the subcircuit instance whose path follows (`/preamp/`).
        let mut options = SchematicOptions::new();
        if let Some(path) = args.get(at + 1) {
            options = options.subcircuit(path);
        }
        netlist
            .to_schematic_with(&options)?
            .write(&mut io::stdout().lock())?;
        return Ok(ExitCode::SUCCESS);
    }
    let kicad = netlist
        .to_kicad()?
        .with_source("examples/sensor_frontend/main.rs");
    if args.iter().any(|arg| arg == "--bom") {
        kicad
            .bom(&BomOptions::default())
            .write(&mut io::stdout().lock())?;
    } else if args.iter().any(|arg| arg == "--close-values") {
        // Suggestions, not errors: the tests tell whether the circuit works with another value.
        let suggestions = close_values(&kicad.bom(&BomOptions::default()), E12_NEIGHBORS);
        for suggestion in &suggestions {
            println!("{suggestion}");
        }
        println!("{} kinds of parts could be saved", suggestions.len());
    } else {
        kicad.write(&mut io::stdout().lock())?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cuprite_wire::values::{ESeries, parse_value};

    /// The board as a whole: the subcircuits are connected consistently.
    #[test]
    fn board_erc() {
        board()
            .build(&())
            .to_netlist()
            .unwrap()
            .erc(&ErcSettings::default())
            .assert_clean();
    }

    /// The board exports to KiCad: every part has a footprint with its pads.
    #[test]
    fn board_netlist() {
        let netlist = board().build(&()).to_netlist().unwrap();
        let mut out = Vec::new();
        netlist.to_kicad().unwrap().write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r#"(footprint "sensor_frontend:PinHeader_1x04_P2.54mm_Vertical")"#));
        assert!(text.contains(r#"(footprint "cuprite_basic:SOT-23-5")"#));
    }

    /// The bill of materials groups the parts by value and footprint.
    #[test]
    fn board_bom() {
        let netlist = board().build(&()).to_netlist().unwrap();
        let bom = netlist.to_kicad().unwrap().bom(&BomOptions::default());
        let text = bom.to_string();
        assert!(text.starts_with("\"Refs\",\"Value\",\"Footprint\",\"Qty\",\"DNP\"\n"));
        assert!(text.contains("\"U1-U3\",\"OPAMP_RRIO\",\"cuprite_basic:SOT-23-5\",\"3\",\"\"\n"));
    }

    /// Every resistor and capacitor of the board has a value of E12, to be found in stock.
    #[test]
    fn board_values() {
        let netlist = board().build(&()).to_netlist().unwrap();
        for component in &netlist.components {
            if component.ref_name.starts_with(['R', 'C']) {
                let value = component.part.value();
                let number = parse_value(&value).unwrap();
                assert!(
                    ESeries::E12.contains(number),
                    "{} ({}): {value} is not in E12",
                    component.ref_name,
                    component.instance_path()
                );
            }
        }
    }

    /// The board matches its committed snapshot, `board.snapshot`: a change of a part or a
    /// connection fails until the snapshot is updated, and the update shows in the diff of the
    /// pull request. After an intended change, run
    /// `CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test --example sensor_frontend board_snapshot`.
    #[test]
    fn board_snapshot() {
        let netlist = board().build(&()).to_netlist().unwrap();
        netlist.snapshot().assert_matches(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/sensor_frontend/board.snapshot"
        ));
    }

    /// The drawing of a subcircuit names its interface: the op-amp of the preamp is drawn with its
    /// symbol, and the nets crossing the boundary are flags named after the fields of
    /// `StagePorts`.
    #[test]
    fn preamp_schematic() {
        let netlist = board().build(&()).to_netlist().unwrap();
        let json = netlist
            .to_schematic_with(&SchematicOptions::new().subcircuit("/preamp/"))
            .unwrap()
            .to_string();
        assert!(json.contains(r#""type": "op""#));
        for port in ["input", "output", "vref"] {
            assert!(json.contains(&format!(r#""{port}": {{"#)), "{port}");
        }
    }
}
