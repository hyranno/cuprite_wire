//! A part whose units are placed in different subcircuits: the four comparators of a quad
//! comparator (`Comparator:LM339`), one in each channel of an over-voltage detector, like the
//! units of a KiCad symbol placed on the sheet of each channel.
//!
//! ```text
//! J1 SENSE1 --> [channel 1: RC filter, unit A] --+
//! J1 SENSE2 --> [channel 2: RC filter, unit B] --+-- open collectors --> J1 FAULT_N (pulled up)
//! J1 SENSE3 --> [channel 3: RC filter, unit C] --+
//! J1 SENSE4 --> [channel 4: RC filter, unit D] --+
//!                  ^ threshold: +5V / 2
//! ```
//!
//! The board has the comparator (`CircuitBuilder::shared_part`) and places its power unit; each
//! channel places its own unit (`CircuitBuilder::place_unit`). The netlist has one component, U1.
//!
//! Run `cargo run --example comparator_bank --features kicad-libraries > comparator_bank.net`,
//! and `cargo test --example comparator_bank --features kicad-libraries`. The symbols come from
//! the KiCad libraries (`KICAD10_SYMBOL_DIR`, ... or `/usr/share/kicad`). See `doc/circuits.md`
//! section 3.

use std::{io, process::ExitCode};

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node, SharedPart},
    erc::ErcSettings,
    kicad_part,
    naming::NetLabel,
    subcircuit::{Interface, SubcircuitGenerator},
};

kicad_part! {
    /// A quad comparator with open-collector outputs. Units 1 to 4 are the comparators, whose
    /// outputs have no pin name: their roles are named by the pins of unit 1, and the other
    /// units take them by position. Unit 5 is the supply.
    pub struct Lm339 {
        symbol: "Comparator:LM339",
        footprint: "Package_SO:SOIC-14_3.9x8.7mm_P1.27mm",
        pins: { "3" => "vcc", "12" => "gnd" },
        unit_pins: { "2" => "out", "4" => "in_n", "5" => "in_p" },
        spice: none,
    }
}

kicad_part! {
    /// A 1x07 pin header: +5V, GND, the four sense inputs and the fault output.
    pub struct Header1x07 {
        symbol: "Connector_Generic:Conn_01x07",
        footprint: "Connector_PinHeader_2.54mm:PinHeader_1x07_P2.54mm_Vertical",
    }
}

/// The number of channels, one per comparator of the LM339.
const CHANNELS: u32 = 4;

/// The nodes a [`Channel`] is connected by.
#[derive(Interface)]
pub struct ChannelPorts<T = Node> {
    pub sense: T,
    pub threshold: T,
    pub fault: T,
    pub gnd: T,
}

/// One channel: the sense input filtered by an RC low-pass, compared with the threshold by one
/// unit of the board's comparator. The open-collector output pulls `fault` low while the input is
/// above the threshold.
#[derive(Debug, Clone)]
pub struct Channel {
    /// The board's comparator, whose unit `unit` this channel places.
    pub comparator: SharedPart,
    pub unit: u32,
}

impl SubcircuitGenerator for Channel {
    type Options = ();
    type Interface = ChannelPorts;

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: ChannelPorts) {
        let r = c.instantiate_part(Named("r_filter", Resistor0603::new("10k")));
        let cap = c.instantiate_part(Named("c_filter", Capacitor0603::new("100n")));
        c.connect(ports.sense, r["1"]);
        c.connect(r["2"], cap["1"]);
        c.connect(cap["2"], ports.gnd);

        // The nodes of this unit's pins, by role, and of the common pins (none for the LM339).
        let u = c.place_unit(&self.comparator, self.unit);
        c.connect(u["in_n"], r["2"]);
        c.connect(u["in_p"], ports.threshold);
        c.connect(u["out"], ports.fault);
    }
}

/// The board with the channels `1..=channels`.
fn board(channels: u32) -> CircuitBuilder {
    let mut board = CircuitBuilder::new();

    // J1: 1 = +5V, 2 = GND, 3 to 6 = SENSE1 to SENSE4, 7 = FAULT_N.
    let j1 = board.instantiate_part(Named("j1", Header1x07::new()));
    let vcc = j1["1"];
    let gnd = j1["2"];
    board.label(vcc, NetLabel::global("+5V"));
    board.label(gnd, NetLabel::global("GND"));
    // The supply comes in through the connector's passive pins: flag it for ERC, as with
    // KiCad's PWR_FLAG.
    board.power_flag(vcc);
    board.power_flag(gnd);
    let fault = j1["7"];
    board.label(fault, NetLabel::local("FAULT_N"));

    // The comparator belongs to the board; its units are placed by the channels.
    let comparator = board.shared_part(Named("comparator", Lm339::new()));
    let power = board.place_unit(&comparator, 5);
    board.connect(power["vcc"], vcc);
    board.connect(power["gnd"], gnd);
    let decoupling = board.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
    board.connect(decoupling["1"], vcc);
    board.connect(decoupling["2"], gnd);

    // The threshold, +5V / 2, and the pull-up of the wired-OR fault output.
    let upper = board.instantiate_part(Named("r_upper", Resistor0603::new("100k")));
    let lower = board.instantiate_part(Named("r_lower", Resistor0603::new("100k")));
    let threshold = upper["2"];
    board.connect(upper["1"], vcc);
    board.connect(lower["1"], threshold);
    board.connect(lower["2"], gnd);
    board.label(threshold, NetLabel::local("THRESHOLD"));
    let pull_up = board.instantiate_part(Named("r_pull_up", Resistor0603::new("10k")));
    board.connect(pull_up["1"], vcc);
    board.connect(pull_up["2"], fault);

    for unit in 1..=channels {
        let channel = board.instantiate_subcircuit(Named(
            &format!("channel{unit}"),
            Channel {
                comparator: comparator.clone(),
                unit,
            },
        ));
        let sense = j1[&(unit + 2).to_string()];
        board.label(sense, NetLabel::local(format!("SENSE{unit}")));
        board.connect(channel.sense, sense);
        board.connect(channel.threshold, threshold);
        board.connect(channel.fault, fault);
        board.connect(channel.gnd, gnd);
    }
    board
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let netlist = board(CHANNELS).build(&()).to_netlist()?;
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
        .with_source("examples/comparator_bank.rs")
        .write(&mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        erc::{ErcViolationKind, check_subcircuit},
        parts::PinType,
    };

    use super::*;

    /// The board passes ERC.
    #[test]
    fn board_erc() {
        board(CHANNELS)
            .build(&())
            .to_netlist()
            .unwrap()
            .erc(&ErcSettings::default())
            .assert_clean();
    }

    /// A channel passes ERC alone. The comparator belongs to the board, so the test gives it one
    /// of its own; `check_subcircuit` checks it as a part of the channel, with only the unit
    /// the channel places.
    #[test]
    fn channel_erc() {
        let comparator = CircuitBuilder::<()>::new().shared_part(Lm339::new());
        let channel = Channel {
            comparator,
            unit: 2,
        };
        // The board's sense connector pin, threshold divider and pull-up are passive.
        let ports = ChannelPorts {
            sense: Some(PinType::Passive),
            threshold: Some(PinType::Passive),
            fault: Some(PinType::Passive),
            gnd: Some(PinType::PowerOut),
        };
        check_subcircuit(&channel, &(), &ports, &ErcSettings::default())
            .unwrap()
            .assert_clean();
    }

    /// The comparator is one component with all its units, whose pins are on the nets of the
    /// channels that placed them: the output of unit 3 (pin 13) is on `FAULT_N`.
    #[test]
    fn one_component() {
        let netlist = board(CHANNELS).build(&()).to_netlist().unwrap();
        let comparators: Vec<_> = netlist
            .components
            .iter()
            .filter(|component| component.ref_name.starts_with('U'))
            .collect();
        assert_eq!(comparators.len(), 1);
        assert!(comparators[0].unplaced_units().is_empty());

        let mut out = Vec::new();
        netlist.to_kicad().unwrap().write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let fault = text
            .split("(net ")
            .find(|net| net.contains("FAULT_N"))
            .unwrap();
        assert!(fault.contains(r#"(node (ref "U1") (pin "13")"#), "{fault}");
    }

    /// With a channel left out, its unit is not placed: ERC reports it, as KiCad does, and its
    /// pins are not reported as not connected (the connector's pin 6 is).
    #[test]
    fn missing_unit() {
        let report = board(CHANNELS - 1)
            .build(&())
            .to_netlist()
            .unwrap()
            .erc(&ErcSettings::default());
        let missing: Vec<_> = report
            .violations
            .iter()
            .filter_map(|violation| match violation.kind() {
                ErcViolationKind::MissingUnit { ref_name, units } => Some((ref_name, units)),
                _ => None,
            })
            .collect();
        assert_eq!(
            missing,
            [(&"U1".to_string(), &vec!["D".to_string()])],
            "{report}"
        );
    }
}
