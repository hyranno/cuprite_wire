//! A product of three boards, described as one circuit: a supply board and two lamp boards of the
//! same design, connected by cables.
//!
//! ```text
//!                         +--> J2 ==cable== J1 [lamp1: LEDs, supply monitor]
//! 9 V --> J1 [supply: 5 V]
//!                         +--> J3 ==cable== J1 [lamp2: the same board]
//! ```
//!
//! The whole circuit is checked with ERC and simulated with the resistance of the cables; each
//! board has a KiCad netlist of its own. See `doc/boards.md`.
//!
//! Run `cargo run --example supply_and_lamps --features kicad-libraries -- <directory>` to check
//! the product and write `supply.net` and `lamp.net` into the directory, and
//! `cargo test --example supply_and_lamps --features kicad-libraries` (the tests need ngspice).
//! The connectors and the regulator come from the KiCad libraries (`KICAD10_SYMBOL_DIR`, ... or
//! `/usr/share/kicad`).

mod lamp;
mod parts;
mod supply;

use std::{fs::File, path::PathBuf, process::ExitCode};

use cuprite_wire::{
    circuit::{CircuitBuilder, Named},
    erc::ErcSettings,
};

use crate::{
    lamp::{Lamp, LampPins},
    supply::{Supply, SupplyPins},
};

/// The boards, each lamp board connected by `cable`, which is given the pins of the connector on
/// the supply board and those on the lamp board. Returns the circuit and the interface of the
/// supply board.
fn boards(
    cable: impl Fn(&mut CircuitBuilder, &LampPins, &LampPins),
) -> (CircuitBuilder, SupplyPins) {
    let mut c = CircuitBuilder::new();
    let supply = c.instantiate_board(Named("supply", Supply));
    for (n, output) in (1..).zip(&supply.outputs) {
        let lamp = c.instantiate_board(Named(&format!("lamp{n}"), Lamp));
        cable(&mut c, output, &lamp);
    }
    (c, supply)
}

/// The product as ERC checks it: the boards connected by `cable`, and what is outside at the input
/// connector of the supply board.
fn product(cable: impl Fn(&mut CircuitBuilder, &LampPins, &LampPins)) -> CircuitBuilder {
    let (mut c, supply) = boards(cable);
    // The 9 V adapter, on VIN and GND. The monitors are for a meter, and nothing is there.
    c.power_flag(supply.input.vin);
    c.power_flag(supply.input.gnd);
    c
}

/// A cable with each pin connected to the same pin at the other end.
fn straight(c: &mut CircuitBuilder, supply: &LampPins, lamp: &LampPins) {
    c.connect_interface(supply, lamp);
}

/// The boards to make, with the files of their netlists. `lamp2` is the same board as `lamp1`.
const DESIGNS: [(&str, &str); 2] = [("supply", "supply.net"), ("lamp1", "lamp.net")];

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let Some(directory) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("give the directory to write the netlists of the boards to");
        return Ok(ExitCode::FAILURE);
    };
    let product = product(straight).build(&());
    let report = product.to_netlist()?.erc(&ErcSettings::default());
    if !report.is_clean() {
        eprintln!("{report}");
    }
    if report.has_errors() {
        eprintln!("ERC failed; the netlists are not written");
        return Ok(ExitCode::FAILURE);
    }
    for board in product.boards() {
        let name = board.name();
        let Some((_, file)) = DESIGNS.iter().find(|(design, _)| *design == name) else {
            continue;
        };
        board
            .circuit()
            .to_netlist()?
            .to_kicad()?
            .with_source("examples/supply_and_lamps/main.rs")
            .write(&mut File::create(directory.join(file))?)?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        basic::Resistor0603,
        erc::{ErcReport, ErcViolationKind, check_subcircuit},
        naming::NetLabel,
        netlist::Netlist,
        parts::PinType,
        spice::{IndependentSource, analysis::Op},
    };

    use super::*;

    fn erc(product: &CircuitBuilder) -> ErcReport {
        let netlist = product.build(&()).to_netlist().unwrap();
        netlist.erc(&ErcSettings::default())
    }

    #[test]
    fn product_erc() {
        erc(&product(straight)).assert_clean();
    }

    /// Both boards call the net `GND`, but without the ground wires it is two nets: ERC reports
    /// the ground pins of the connectors that are connected to nothing.
    #[test]
    fn missing_ground_wires() {
        let report = erc(&product(|c, supply, lamp| {
            c.connect_pin_map(supply, lamp, [(1, 1), (4, 4)]);
        }));
        let boards: Vec<_> = report
            .violations
            .iter()
            .filter_map(|violation| match violation.kind() {
                ErcViolationKind::BoardPortNotConnected { board, .. } => Some(board.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(boards, ["lamp1", "lamp2"], "{report}");
    }

    /// A cable with the connector of one end turned round puts 5 V on the monitor: ERC reports the
    /// nets that the boards have different names for.
    #[test]
    fn reversed_cable() {
        let report = erc(&product(|c, supply, lamp| {
            c.connect_pin_map(supply, lamp, (1..=4).map(|pin| (pin, 5 - pin)));
        }));
        assert!(
            report.violations.iter().any(|violation| matches!(
                violation.kind(),
                ErcViolationKind::BoardNetNamesDiffer { names, .. }
                    if names.iter().any(|name| name == "supply:+5V")
                        && names.iter().any(|name| name.ends_with("/MONITOR"))
            )),
            "{report}"
        );
    }

    /// The lamp board passes ERC alone, its connector given what the cable brings.
    #[test]
    fn lamp_erc() {
        let supplied = Some(PinType::PowerOut);
        let ports = [
            supplied,
            supplied,
            Some(PinType::Passive),
            Some(PinType::Input),
        ];
        check_subcircuit(&Lamp, &(), &ports, &ErcSettings::default())
            .unwrap()
            .assert_clean();
    }

    /// The netlist of the board `name` alone.
    fn board(name: &str) -> Netlist {
        let product = product(straight).build(&());
        let board = product.boards().iter().find(|board| board.name() == name);
        board.unwrap().circuit().to_netlist().unwrap()
    }

    /// Each design matches its committed snapshot. After an intended change, run
    /// `CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test --example supply_and_lamps --features
    /// kicad-libraries board_snapshots` and commit the snapshots with the change.
    #[test]
    fn board_snapshots() {
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/supply_and_lamps");
        for (name, file) in [("supply", "supply.snapshot"), ("lamp1", "lamp.snapshot")] {
            let snapshot = board(name).snapshot();
            snapshot.assert_matches(format!("{directory}/{file}"));
        }
    }

    /// The lamp boards are one design to make twice: their netlists are the same file.
    #[test]
    fn lamps_are_one_design() {
        let [lamp1, lamp2] = ["lamp1", "lamp2"].map(|name| {
            let mut netlist = Vec::new();
            let kicad = board(name).to_kicad().unwrap();
            kicad.write(&mut netlist).unwrap();
            String::from_utf8(netlist).unwrap()
        });
        assert_eq!(lamp1, lamp2);
    }

    /// The voltages at `lamp1` with cables whose wires have `resistance` ohms each: across the
    /// board, and what its monitor gives at the connector J1 of the supply board, times two.
    fn lamp_voltage(resistance: f64) -> (f64, f64) {
        // Simulation only: the wires are on no board, and the whole circuit is never exported to
        // KiCad, so it does not matter that the resistors have a footprint.
        let (mut c, supply) = boards(|c, supply, lamp| {
            for (&from, &to) in supply.iter().zip(lamp) {
                let wire = c.instantiate_part(Resistor0603::new(resistance.to_string()));
                c.connect(from, wire["1"]);
                c.connect(wire["2"], to);
            }
        });
        let adapter = c.instantiate_part(Named("adapter", IndependentSource::voltage(9.0)));
        c.connect(adapter[IndependentSource::P], supply.input.vin);
        c.connect(adapter[IndependentSource::N], supply.input.gnd);
        // The voltages are relative to the ground of the supply board.
        c.label(supply.input.gnd, NetLabel::global("GND"));

        let netlist = c.build(&()).to_netlist().unwrap();
        let deck = netlist.to_spice().unwrap().deck();
        let across = deck.voltage_between("lamp1:+5V", "lamp1:GND").unwrap();
        let monitor = deck.voltage("/supply/output1/MONITOR").unwrap();
        let op = Op::new().probes([across.clone(), monitor.clone()]);
        let simulation = deck.analysis(&op).run().unwrap();
        let result = simulation.result(&op).unwrap();
        (
            result.get(&across).unwrap(),
            2.0 * result.get(&monitor).unwrap(),
        )
    }

    /// The wires of a thin 2 m cable take some voltage from the lamp: a wire for +5V, and two in
    /// parallel for GND. The monitor shows only a third of the loss, as the drop on the ground wires
    /// raises it: the grounds of the boards are connected by the wires only.
    #[test]
    fn cable_resistance() {
        let (short, _) = lamp_voltage(0.001);
        let (long, monitor) = lamp_voltage(0.5);
        let (loss, seen) = (short - long, short - monitor);
        assert!((0.02..0.1).contains(&loss), "{loss}");
        assert!((seen / loss - 1.0 / 3.0).abs() < 0.02, "{seen} of {loss}");
    }
}
