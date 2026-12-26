//! The violations ERC reports, and their messages.

use std::{borrow::Cow, fmt};

use super::Severity;
#[cfg(doc)]
use super::{ErcMark, ErcRule, PinMap, check_subcircuit};
use crate::{
    error::{CircuitWarningKind, Diagnostic},
    parts::PinType,
    subcircuit::port_expression,
};

/// A pin in an ERC message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErcPin {
    /// A pin of a part.
    Part {
        /// The reference designator of the part, e.g. `R1`.
        ref_name: String,
        /// The pin ID (the KiCad pin number).
        pin_id: String,
        /// The electrical type of the pin.
        pin_type: PinType,
    },
    /// A virtual pin ([`ErcMark::VirtualPin`]).
    Virtual {
        /// The name of the virtual pin.
        name: String,
        /// The type ERC sees the pin as.
        pin_type: PinType,
    },
}

impl ErcPin {
    /// The electrical type of the pin.
    pub fn pin_type(&self) -> PinType {
        match self {
            ErcPin::Part { pin_type, .. } | ErcPin::Virtual { pin_type, .. } => *pin_type,
        }
    }
}

impl fmt::Display for ErcPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErcPin::Part {
                ref_name,
                pin_id,
                pin_type,
            } => write!(f, "{ref_name}.{pin_id} ({pin_type})"),
            ErcPin::Virtual { name, pin_type } => write!(f, "virtual pin {name:?} ({pin_type})"),
        }
    }
}

/// What an ERC violation is about. Each variant but [`ErcViolationKind::Netlist`] corresponds to
/// the [`ErcRule`] of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErcViolationKind {
    /// [`ErcRule::PinToPin`]: two pins whose types conflict in the [`PinMap`]. Traced to `pin`,
    /// with a note at `other`.
    PinToPin {
        /// The name of the net.
        net: String,
        /// The reported pin.
        pin: ErcPin,
        /// The conflicting pin of the highest severity.
        other: ErcPin,
    },
    /// [`ErcRule::PinNotConnected`]. Traced to the pin.
    PinNotConnected {
        /// The name of the net.
        net: String,
        /// The only pin of the net.
        pin: ErcPin,
    },
    /// [`ErcRule::PinNotDriven`]. Traced to the pin.
    PinNotDriven {
        /// The name of the net.
        net: String,
        /// The input pin without a driver.
        pin: ErcPin,
    },
    /// [`ErcRule::PowerPinNotDriven`]. Traced to the pin.
    PowerPinNotDriven {
        /// The name of the net.
        net: String,
        /// A `power_in` pin of the net.
        pin: ErcPin,
    },
    /// [`ErcRule::NoConnectConnected`]. Traced to the no-connect mark, with a note at each pin.
    NoConnectConnected {
        /// The name of the net.
        net: String,
        /// The pins on the net.
        pins: Vec<ErcPin>,
    },
    /// [`ErcRule::NoConnectDangling`]. Traced to the mark.
    NoConnectDangling,
    /// [`ErcRule::VirtualPinDangling`]. Traced to the mark.
    VirtualPinDangling {
        /// The name of the virtual pin.
        name: String,
    },
    /// [`ErcRule::SimilarNetNames`]. Traced to the net `name`, with a note at the net `other`.
    SimilarNetNames {
        /// The reported net name.
        name: String,
        /// The first net name that differs from it only in case.
        other: String,
    },
    /// [`ErcRule::LabelSinglePin`]. Traced to the label, with a note at the pin.
    LabelSinglePin {
        /// The name of the net.
        net: String,
        /// The only pin of the net.
        pin: ErcPin,
    },
    /// [`ErcRule::GroundPinNotGround`]. Traced to the part.
    GroundPinNotGround {
        /// The name of the net the pin is on.
        net: String,
        /// The power pin.
        pin: ErcPin,
        /// The name of the pin.
        pin_name: String,
    },
    /// [`ErcRule::MissingUnit`]. Traced to the part.
    MissingUnit {
        /// The reference designator of the part.
        ref_name: String,
        /// The names of the units that are not placed (`A`, `B`, ...).
        units: Vec<String>,
    },
    /// [`ErcRule::MissingPowerPin`]. Traced to the part.
    MissingPowerPin {
        /// The reference designator of the part.
        ref_name: String,
        /// The names of the units that are not placed and have such pins, counting the common pins.
        units: Vec<String>,
    },
    /// [`ErcRule::MissingInputPin`]. Traced to the part.
    MissingInputPin {
        /// The reference designator of the part.
        ref_name: String,
        /// The names of the units that are not placed and have such pins, counting the common pins.
        units: Vec<String>,
    },
    /// [`ErcRule::MissingBidiPin`]. Traced to the part.
    MissingBidiPin {
        /// The reference designator of the part.
        ref_name: String,
        /// The names of the units that are not placed and have such pins, counting the common pins.
        units: Vec<String>,
    },
    /// [`ErcRule::BoardPortNotConnected`]. Traced to the board.
    BoardPortNotConnected {
        /// The name of the net.
        net: String,
        /// The name of the board ([`Board::name`](crate::circuit::Board::name)).
        board: String,
        /// The names of the interface values ([`Interface::names`](crate::subcircuit::Interface::names))
        /// on the net: several if they are connected on the board. The names in an array are
        /// indices from 0 (`index [0]`, or `leds[0]` for `leds.0`, in the message), not the pin
        /// numbers of a connector.
        ports: Vec<String>,
        /// The pins on the net, all of them on the board: those of connectors (references starting
        /// with `J`) first. The message lists them by part, the first few parts and pins of each.
        pins: Vec<ErcPin>,
    },
    /// [`ErcRule::NoDcPath`]. Traced to the part of the first pin, with a note at the next few others.
    NoDcPath {
        /// The name of the net.
        net: String,
        /// The pins on the net. If they are all of one capacitor, its pins are connected to each
        /// other and to nothing else.
        pins: Vec<ErcPin>,
    },
    /// [`ErcRule::BoardNetNamesDiffer`]. Traced to the label giving the first of `names`, with a
    /// note at each other.
    BoardNetNamesDiffer {
        /// The name of the net.
        net: String,
        /// The names the boards give the net, sorted: one for the boards that have a name in common.
        names: Vec<String>,
    },
    /// A warning of the netlist conversion ([`ErcRule::MultipleNetNames`] or [`ErcRule::LabelOnlyNet`]).
    Netlist(CircuitWarningKind),
}

impl fmt::Display for ErcViolationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErcViolationKind::PinToPin { net, pin, other } => write!(
                f,
                "net {net:?}: pins of type {} and {} are connected: {pin} and {other}",
                pin.pin_type(),
                other.pin_type()
            ),
            ErcViolationKind::PinNotConnected { net, pin } => {
                write!(f, "net {net:?}: {pin} is not connected to anything")
            }
            ErcViolationKind::PinNotDriven { net, pin } => {
                write!(
                    f,
                    "net {net:?}: input pin {pin} is not driven by any output pin"
                )
            }
            ErcViolationKind::PowerPinNotDriven { net, pin } => write!(
                f,
                "net {net:?}: {pin} is not driven by any power_out pin (add a `power_flag` if it is powered from outside)"
            ),
            ErcViolationKind::NoConnectConnected { net, pins } => {
                let pins: Vec<_> = pins.iter().map(ToString::to_string).collect();
                write!(
                    f,
                    "net {net:?} is marked no-connect but connects {}",
                    pins.join(", ")
                )
            }
            ErcViolationKind::NoConnectDangling => write!(f, "no-connect mark is not on any pin"),
            ErcViolationKind::VirtualPinDangling { name } => {
                write!(f, "virtual pin {name:?} is not connected to any part pin")
            }
            ErcViolationKind::SimilarNetNames { name, other } => {
                write!(f, "net names {name:?} and {other:?} differ only in case")
            }
            ErcViolationKind::LabelSinglePin { net, pin } => {
                write!(f, "label {net:?} is connected only to {pin}")
            }
            ErcViolationKind::GroundPinNotGround { net, pin, pin_name } => write!(
                f,
                "ground pin {pin_name:?} {pin} is on net {net:?}, which is not a ground net, while another power pin of the part is on one"
            ),
            ErcViolationKind::MissingUnit { ref_name, units } => {
                write!(
                    f,
                    "part {ref_name} has units that are not placed: {}",
                    units.join(", ")
                )
            }
            ErcViolationKind::MissingPowerPin { ref_name, units } => write!(
                f,
                "part {ref_name} has power_in pins in units that are not placed: {}",
                units.join(", ")
            ),
            ErcViolationKind::MissingInputPin { ref_name, units } => write!(
                f,
                "part {ref_name} has input pins in units that are not placed: {}",
                units.join(", ")
            ),
            ErcViolationKind::MissingBidiPin { ref_name, units } => write!(
                f,
                "part {ref_name} has bidirectional pins in units that are not placed: {}",
                units.join(", ")
            ),
            ErcViolationKind::BoardPortNotConnected {
                net,
                board,
                ports,
                pins,
            } => {
                write!(
                    f,
                    "net {net:?}: the interface of the board {board:?} is not connected to anything outside the board: {}; its pins on the board: ",
                    port_names(ports)
                )?;
                write_pins_by_part(f, pins)
            }
            ErcViolationKind::NoDcPath { net, pins } => {
                if let Some(ref_name) = only_part(pins) {
                    return write!(
                        f,
                        "net {net:?} only connects the pins of the capacitor {ref_name} to each other"
                    );
                }
                write!(
                    f,
                    "net {net:?} connects only capacitors, so nothing sets its DC voltage: "
                )?;
                write_pins_by_part(f, pins)
            }
            ErcViolationKind::BoardNetNamesDiffer { net, names } => {
                let names: Vec<_> = names.iter().map(|name| format!("{name:?}")).collect();
                write!(
                    f,
                    "net {net:?} connects boards that name it differently: {}",
                    names.join(", ")
                )
            }
            ErcViolationKind::Netlist(kind) => kind.fmt(f),
        }
    }
}

/// The names of the values of an interface in a message: those of an array, its indices, are written
/// `index [0], [1]`, as they would be taken for the numbers of the pins next to them.
fn port_names(names: &[String]) -> String {
    let is_index = |name: &String| name.bytes().all(|byte| byte.is_ascii_digit());
    let ports: Vec<_> = names.iter().map(|name| port_expression(name)).collect();
    let ports = ports.join(", ");
    if names.iter().all(is_index) {
        format!("index {ports}")
    } else {
        ports
    }
}

/// The reference of the part that all of `pins` are on, if they are on one.
fn only_part(pins: &[ErcPin]) -> Option<&str> {
    let mut parts = pins.iter().map(|pin| match pin {
        ErcPin::Part { ref_name, .. } => Some(ref_name.as_str()),
        ErcPin::Virtual { .. } => None,
    });
    let first = parts.next()??;
    parts.all(|part| part == Some(first)).then_some(first)
}

/// Writes `pins` by part (`J1: 1, 2; C1: 2`), in the order the parts come first, and how many more
/// there are: a ground may have a hundred. A part with many pins does not push out the others.
fn write_pins_by_part(f: &mut fmt::Formatter<'_>, pins: &[ErcPin]) -> fmt::Result {
    const PARTS: usize = 6;
    const PINS_OF_PART: usize = 6;
    // Without pin IDs for a virtual pin, which is on no part.
    let mut parts = Vec::<(Cow<'_, str>, Vec<&str>)>::new();
    for pin in pins {
        match pin {
            ErcPin::Part {
                ref_name, pin_id, ..
            } => match parts.iter_mut().find(|(name, _)| name == ref_name) {
                Some((_, ids)) => ids.push(pin_id),
                None => parts.push((Cow::Borrowed(ref_name), vec![pin_id])),
            },
            ErcPin::Virtual { .. } => parts.push((Cow::Owned(pin.to_string()), Vec::new())),
        }
    }
    let (shown, hidden) = parts.split_at(parts.len().min(PARTS));
    for (k, (name, ids)) in shown.iter().enumerate() {
        let separator = if k == 0 { "" } else { "; " };
        write!(f, "{separator}{name}")?;
        if ids.is_empty() {
            continue;
        }
        let (first, rest) = ids.split_at(ids.len().min(PINS_OF_PART));
        write!(f, ": {}", first.join(", "))?;
        if !rest.is_empty() {
            write!(f, " and {} more", rest.len())?;
        }
    }
    match hidden.iter().map(|(_, ids)| ids.len().max(1)).sum() {
        0 => Ok(()),
        1 => f.write_str("; and 1 other pin"),
        more => write!(f, "; and {more} other pins"),
    }
}

/// A violation found by ERC.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErcViolation {
    /// [`Severity::Warning`] or [`Severity::Error`]; ignored violations are not reported.
    pub severity: Severity,
    /// What the violation is. It is traced to where a part was instantiated (or a mark or label
    /// attached), and has notes at the other pins, at the connections of the pins, and with the
    /// ports of the subcircuit that the net is ([`check_subcircuit`]).
    pub diagnostic: Diagnostic<ErcViolationKind>,
}

impl ErcViolation {
    /// What the violation is about.
    pub fn kind(&self) -> &ErcViolationKind {
        &self.diagnostic.kind
    }
}

impl fmt::Display for ErcViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning | Severity::Ignore => "warning",
        };
        self.diagnostic.fmt_with_severity(f, severity)
    }
}
