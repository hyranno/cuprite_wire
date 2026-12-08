//! Schematic drawings: a [`Netlist`] as a Yosys JSON netlist for
//! [netlist2svg](https://github.com/johnnycubides/netlist2svg) (or the original
//! [netlistsvg](https://github.com/nturley/netlistsvg)) with its analog skin, which lays the
//! circuit out and draws it as an SVG.
//!
//! ```no_run
//! # use cuprite_wire::circuit::CircuitBuilder;
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let circuit = CircuitBuilder::new();
//! let schematic = circuit.build(&()).to_netlist()?.to_schematic();
//! std::fs::write("circuit.json", schematic.to_string())?;
//! // netlist2svg circuit.json --skin <netlist2svg>/skin/analog.svg -o circuit.svg
//! # Ok(())
//! # }
//! ```
//!
//! Each component is a cell. A part simulated as a single resistor, capacitor, inductor, diode,
//! voltage source or current source is drawn with its symbol, in the order of its SPICE nodes from
//! the top; any other part is a box with its pins, outputs on the right and the other pins on the
//! left. The nets of power supplies (a global label with a power-like name, or a power pin or
//! power flag on the net) get a supply or ground symbol at each pin instead of wires. The other
//! nets with a label are named by a flag. See
//! [the behavior of netlistsvg](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/netlistsvg.md).

use std::{
    collections::{BTreeSet, HashMap},
    fmt, io,
};

use crate::{
    erc::ErcMark,
    naming::NetLabel,
    netlist::{Component, Net, Netlist},
    parts::PinType,
    spice::SpicePartInfo,
};

/// A circuit drawing, written as a Yosys JSON netlist with [`Schematic::write`] or `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schematic {
    /// Flags naming labeled nets: (net name, bit).
    ports: Vec<(String, u32)>,
    cells: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    name: String,
    /// A skin symbol (`r_v`, `gnd`, ...) or, for a box, the reference shown on it.
    cell_type: String,
    ports: Vec<CellPort>,
    attributes: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CellPort {
    name: String,
    direction: Direction,
    bit: u32,
}

/// The direction netlistsvg gives a port: it draws wires from outputs to inputs, and ports
/// without one are dropped when the symbol has ports on its sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Direction::Input => "input",
            Direction::Output => "output",
        }
    }
}

/// The symbol of a supply net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Supply {
    Ground,
    Positive,
    Negative,
}

impl Supply {
    fn cell_type(self) -> &'static str {
        match self {
            Supply::Ground => "gnd",
            Supply::Positive => "vcc",
            Supply::Negative => "vee",
        }
    }

    /// Ground for names with `GND`, `0` and `VSS…`; negative for `-…` and `VEE…`.
    fn of_name(name: &str) -> Supply {
        let upper = name.to_ascii_uppercase();
        if upper == "0" || upper.contains("GND") || upper.starts_with("VSS") {
            Supply::Ground
        } else if upper.starts_with('-') || upper.starts_with("VEE") {
            Supply::Negative
        } else {
            Supply::Positive
        }
    }
}

/// Whether a global label name looks like a supply: `+…`, `-…`, `0`, `…GND…`, `VCC…`, `VDD…`,
/// `VSS…`, `VEE…` or `VBAT…`.
fn is_supply_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with(['+', '-'])
        || upper == "0"
        || upper.contains("GND")
        || ["VCC", "VDD", "VSS", "VEE", "VBAT"]
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

/// The supply a net is drawn as, if any: a net with a global label that has a power-like name,
/// a power pin or a power flag.
fn supply_of(net: &Net, components: &[Component]) -> Option<(Supply, String)> {
    let name = net.labels.iter().find_map(|label| match &label.label {
        NetLabel::Global(name) => Some(name.clone()),
        NetLabel::Local(_) => None,
    })?;
    let is_power = |pin_type: PinType| matches!(pin_type, PinType::PowerIn | PinType::PowerOut);
    let power_pin = net.nodes.iter().any(|node| {
        components[node.component]
            .pin_types
            .get(&node.pin_id)
            .is_some_and(|&pin_type| is_power(pin_type))
    });
    let power_flag = net.marks.iter().any(
        |mark| matches!(&mark.mark, ErcMark::VirtualPin { pin_type, .. } if is_power(*pin_type)),
    );
    (is_supply_name(&name) || power_pin || power_flag).then(|| (Supply::of_name(&name), name))
}

/// The skin symbol of a component and its ports from the top, as pin IDs: for a part simulated
/// as one two-terminal element whose nodes are all its pins.
fn symbol_of(component: &Component) -> Option<(&'static str, [&'static str; 2], Vec<String>)> {
    let Some(SpicePartInfo::Elements { elements, .. }) = component.part.spice() else {
        return None;
    };
    let [element] = elements.as_slice() else {
        return None;
    };
    let pins: BTreeSet<&str> = component.pins.ids().iter().map(String::as_str).collect();
    let nodes: BTreeSet<&str> = element.nodes.iter().map(String::as_str).collect();
    if element.nodes.len() != 2 || nodes != pins || pins.len() != 2 {
        return None;
    }
    let (cell_type, ports) = match element.device.to_ascii_uppercase() {
        'R' => ("r_v", ["A", "B"]),
        'C' => ("c_v", ["A", "B"]),
        'L' => ("l_v", ["A", "B"]),
        'D' => ("d_v", ["+", "-"]),
        'V' => ("v", ["+", "-"]),
        'I' => ("i", ["+", "-"]),
        _ => return None,
    };
    Some((cell_type, ports, element.nodes.clone()))
}

/// The name of a pin of a box: `<pin ID>:<KiCad pin name>`, or the pin ID if the pin has no name
/// (or `~`) or the name is the ID.
fn box_pin_name(component: &Component, pin_id: &str) -> String {
    let name = component
        .part
        .kicad()
        .and_then(|info| info.pins.get(pin_id)?.name.clone());
    match name {
        Some(name) if name != "~" && name != pin_id => format!("{pin_id}:{name}"),
        _ => pin_id.to_string(),
    }
}

impl Netlist {
    /// Draws the netlist as a [`Schematic`] (see [the module](crate::schematic)).
    pub fn to_schematic(&self) -> Schematic {
        let mut next_bit = 2;
        let mut new_bit = || {
            next_bit += 1;
            next_bit - 1
        };
        let mut pin_bits: HashMap<(usize, &str), u32> = HashMap::new();
        let mut ports = Vec::new();
        let mut supply_cells = Vec::new();
        for net in &self.nets {
            if let Some((supply, name)) = supply_of(net, &self.components) {
                for node in &net.nodes {
                    let bit = new_bit();
                    pin_bits.insert((node.component, &node.pin_id), bit);
                    supply_cells.push(Cell {
                        // `#` is not allowed in references.
                        name: format!("#PWR{}", supply_cells.len() + 1),
                        cell_type: supply.cell_type().to_string(),
                        ports: vec![CellPort {
                            name: "A".to_string(),
                            direction: match supply {
                                Supply::Positive => Direction::Output,
                                Supply::Ground | Supply::Negative => Direction::Input,
                            },
                            bit,
                        }],
                        attributes: vec![("name", name.clone())],
                    });
                }
            } else {
                let bit = new_bit();
                for node in &net.nodes {
                    pin_bits.insert((node.component, &node.pin_id), bit);
                }
                if net.labeled {
                    ports.push((net.name.clone(), bit));
                }
            }
        }
        let mut cells: Vec<Cell> = self
            .components
            .iter()
            .enumerate()
            .map(|(index, component)| {
                // Every pin is on a net; a pin missing from them is left out.
                let bit = |pin_id: &str| pin_bits.get(&(index, pin_id)).copied();
                let (cell_type, ports) = match symbol_of(component) {
                    Some((cell_type, names, nodes)) => (
                        cell_type.to_string(),
                        names
                            .iter()
                            .zip(&nodes)
                            .zip([Direction::Input, Direction::Output])
                            .filter_map(|((name, pin_id), direction)| {
                                Some(CellPort {
                                    name: name.to_string(),
                                    direction,
                                    bit: bit(pin_id)?,
                                })
                            })
                            .collect(),
                    ),
                    None => (
                        component.ref_name.clone(),
                        component
                            .pins
                            .ids()
                            .iter()
                            .filter_map(|pin_id| {
                                Some(CellPort {
                                    name: box_pin_name(component, pin_id),
                                    direction: match component.pin_types.get(pin_id) {
                                        Some(
                                            PinType::Output | PinType::PowerOut | PinType::TriState,
                                        ) => Direction::Output,
                                        _ => Direction::Input,
                                    },
                                    bit: bit(pin_id)?,
                                })
                            })
                            .collect(),
                    ),
                };
                Cell {
                    name: component.ref_name.clone(),
                    cell_type,
                    ports,
                    attributes: vec![("value", component.part.value())],
                }
            })
            .collect();
        cells.extend(supply_cells);
        Schematic { ports, cells }
    }
}

impl Schematic {
    /// Writes the Yosys JSON netlist.
    ///
    /// # Errors
    /// The errors of `writer`.
    pub fn write(&self, writer: &mut impl io::Write) -> io::Result<()> {
        write!(writer, "{self}")
    }
}

/// A JSON string.
struct Json<'a>(&'a str);

impl fmt::Display for Json<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"")?;
        for c in self.0.chars() {
            match c {
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                '\n' => f.write_str("\\n")?,
                '\r' => f.write_str("\\r")?,
                '\t' => f.write_str("\\t")?,
                c if u32::from(c) < 0x20 => write!(f, "\\u{:04x}", u32::from(c))?,
                c => write!(f, "{c}")?,
            }
        }
        f.write_str("\"")
    }
}

/// Writes `items` as the members of a JSON object, one per line after `indent`.
fn write_members<T>(
    f: &mut fmt::Formatter<'_>,
    indent: &str,
    items: &[T],
    mut member: impl FnMut(&mut fmt::Formatter<'_>, &T) -> fmt::Result,
) -> fmt::Result {
    if items.is_empty() {
        return f.write_str("{}");
    }
    f.write_str("{")?;
    for (i, item) in items.iter().enumerate() {
        f.write_str(if i == 0 { "\n" } else { ",\n" })?;
        f.write_str(indent)?;
        member(f, item)?;
    }
    write!(f, "\n{}}}", &indent[2..])
}

/// Writes `items` as a JSON object on one line.
fn write_inline<T>(
    f: &mut fmt::Formatter<'_>,
    items: &[T],
    mut member: impl FnMut(&mut fmt::Formatter<'_>, &T) -> fmt::Result,
) -> fmt::Result {
    f.write_str("{")?;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        member(f, item)?;
    }
    f.write_str("}")
}

impl fmt::Display for Schematic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{\n  \"modules\": {\n    \"schematic\": {\n")?;
        f.write_str("      \"attributes\": {\"top\": 1},\n      \"ports\": ")?;
        write_members(f, "        ", &self.ports, |f, (name, bit)| {
            write!(
                f,
                "{}: {{\"direction\": \"output\", \"bits\": [{bit}]}}",
                Json(name)
            )
        })?;
        f.write_str(",\n      \"cells\": ")?;
        write_members(f, "        ", &self.cells, |f, cell| {
            write!(
                f,
                "{}: {{\"type\": {}, ",
                Json(&cell.name),
                Json(&cell.cell_type)
            )?;
            f.write_str("\"port_directions\": ")?;
            write_inline(f, &cell.ports, |f, port| {
                write!(f, "{}: \"{}\"", Json(&port.name), port.direction.as_str())
            })?;
            f.write_str(", \"connections\": ")?;
            write_inline(f, &cell.ports, |f, port| {
                write!(f, "{}: [{}]", Json(&port.name), port.bit)
            })?;
            f.write_str(", \"attributes\": ")?;
            write_inline(f, &cell.attributes, |f, (key, value)| {
                write!(f, "{}: {}", Json(key), Json(value))
            })?;
            f.write_str("}")
        })?;
        f.write_str("\n    }\n  }\n}\n")
    }
}

#[cfg(test)]
mod tests;
