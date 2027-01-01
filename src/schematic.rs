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
//! // netlist2svg circuit.json --skin analog.svg -o circuit.svg
//! # Ok(())
//! # }
//! ```
//!
//! Each component is drawn with its [`SchematicSymbol`]s, one cell for each, and a box with the
//! pins on none of them (outputs and bidirectional pins on the right, the other pins on the left).
//! A part gives them with
//! [`Part::schematic_symbols`](crate::parts::Part::schematic_symbols), an instance with
//! [`PartExt::with_schematic_symbols`](crate::parts::PartExt::with_schematic_symbols); otherwise
//! they are inferred:
//! - op-amps, one for each KiCad unit with an input pin `+`, an input pin `-` and an output pin,
//!   with the power input pins `V+` and `V-` on each; the unit may have further pins, such as those for the
//!   offset, but no other output or supply, and none for a gain or a reference;
//! - an LED or Schottky diode with KiCad pins `A` and `K` whose symbol name starts with `LED` or
//!   contains `Schottky`, an NPN or PNP transistor with pins `B`, `C` and `E` whose symbol name
//!   contains `NPN` or `PNP`;
//! - a part simulated as a single resistor, capacitor, inductor, diode, voltage source or current
//!   source, in the order of its SPICE nodes from the top, or as a single bipolar transistor that the
//!   part tells to be an NPN or a PNP ([`SpiceElement::with_model_device`](crate::spice::SpiceElement::with_model_device),
//!   or a `.model` written into the deck);
//! - any other part with two pins whose KiCad symbol is a resistor, capacitor, inductor, crystal or diode of
//!   the library `Device` or of [`crate::basic`] (`R`, `C_Polarized`, `D_Zener`, ...), such as one excluded
//!   from the simulation or simulated as several elements.
//!
//! A MOSFET is drawn with a symbol only with [`SchematicOptions::mosfet_symbols`], as the skins of the renderers
//! have none; it is inferred likewise, from pins `D`, `G` and `S` and a symbol name with `NMOS` or `PMOS`, or from
//! its simulation.
//!
//! `kicad_part!` gives the symbols of the transistors and diodes that only the library tells, such as `BC547`,
//! which is derived from `Q_NPN_CBE`, and `1N4148`.
//!
//! A part that is not populated has `DNP` after its reference, and a pin with a
//! [no-connect mark](crate::circuit::CircuitBuilder::no_connect) has `(NC)` after its name on a box, or
//! a flag `NC` on a symbol. Of a part with symbols, the pins on none of them that are left open with such a
//! mark, or by their type `no_connect`, are not drawn. The markup of KiCad is written as plain text
//! (`~{RESET}` as `~RESET`).
//!
//! The nets of power supplies (a global label with a power-like name, or a power pin or
//! power flag on the net) get a supply or ground symbol at each pin instead of wires. The other
//! nets with a label are named by a flag.
//!
//! As in KiCad, the units of a shared part that are not placed
//! ([`Component::unplaced_units`]) are not drawn, and the others keep their letters.
//!
//! A large circuit is easier to read one subcircuit at a time: [`Netlist::to_schematic_with`]
//! with [`SchematicOptions::subcircuit`] draws a subcircuit instance alone, with flags named
//! after its interface values. See
//! [the guide](https://github.com/hyranno/cuprite_wire/blob/main/doc/schematic.md) (installing
//! and running the renderers) and
//! [the behavior of netlistsvg](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/netlistsvg.md).

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt, io,
};

use crate::{
    erc::ErcMark,
    kicad::{part::non_empty, unit_letters},
    naming::{NetLabel, natural_cmp, plain_text},
    netlist::{Component, Net, NetNode, Netlist, choose_label},
    parts::PinType,
};

mod symbol;

pub use symbol::SchematicSymbol;
use symbol::symbols_of;

/// A circuit drawing, written as a Yosys JSON netlist with [`Schematic::write`] or `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schematic {
    /// Flags naming nets: labeled nets and, in a drawing of a subcircuit, the nets crossing its
    /// boundary.
    ports: Vec<CellPort>,
    cells: Vec<Cell>,
}

/// How [`Netlist::to_schematic_with`] draws a netlist. The default is what
/// [`Netlist::to_schematic`] does: the whole circuit, flat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchematicOptions {
    /// The path of the subcircuit instance to draw alone, as in [`Component::path`] (`/amp/` for
    /// the instance `amp` at the root, `/amp/stage#1/` for `stage#1` in it; the last `/` may be
    /// left out). `None` (or `/`) draws the whole circuit. A path the circuit does not have is an
    /// [`UnknownSubcircuitError`].
    pub subcircuit: Option<String>,
    /// Whether to draw MOSFETs with symbols: set with a skin that has them.
    mosfet_symbols: bool,
}

impl SchematicOptions {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Draws only the subcircuit instance at `path` (see [`SchematicOptions::subcircuit`]).
    #[must_use]
    pub fn subcircuit(mut self, path: impl Into<String>) -> Self {
        self.subcircuit = Some(path.into());
        self
    }

    /// Draws MOSFETs with symbols ([`SchematicSymbol::Nmos`], [`SchematicSymbol::Pmos`]) rather than as boxes.
    ///
    /// `skin` is the text of the skin the SVG is drawn with. The skins of the renderers have no such symbols;
    /// `cargo cuprite skin` makes one that has. Give the renderer the same skin: with one without the symbols it
    /// draws the MOSFETs as boxes labeled `q_nmos` or `q_pmos`, without their references.
    ///
    /// # Errors
    /// `skin` does not have the symbols.
    pub fn mosfet_symbols(mut self, skin: &str) -> Result<Self, MissingSkinSymbolsError> {
        let missing: Vec<&'static str> = (symbol::MOSFET_TYPES.into_iter())
            .filter(|name| !skin.contains(&format!("val=\"{name}\"")))
            .collect();
        if !missing.is_empty() {
            return Err(MissingSkinSymbolsError { missing });
        }
        self.mosfet_symbols = true;
        Ok(self)
    }

    /// The path of the drawn subcircuit, `/…/` (`/` for the whole circuit).
    fn scope(&self) -> String {
        let path = self.subcircuit.as_deref().unwrap_or("/");
        let path = path.trim_end_matches('/');
        let path = path.strip_prefix('/').unwrap_or(path);
        if path.is_empty() {
            "/".to_string()
        } else {
            format!("/{path}/")
        }
    }
}

/// The skin given to [`SchematicOptions::mosfet_symbols`] does not have the symbols of MOSFETs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MissingSkinSymbolsError {
    /// The types of the symbols the skin does not have (`q_nmos`, `q_pmos`).
    pub missing: Vec<&'static str>,
}

impl fmt::Display for MissingSkinSymbolsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the skin has no symbol {}: make one with `cargo cuprite skin <skin> <output>`, and draw with it",
            self.missing.join(", ")
        )
    }
}

impl std::error::Error for MissingSkinSymbolsError {}

/// [`SchematicOptions::subcircuit`] is not a subcircuit instance of the circuit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnknownSubcircuitError {
    /// The path that was not found, as `/…/`.
    pub path: String,
    /// The paths of the subcircuit instances of the circuit, sorted.
    pub known: Vec<String>,
}

impl fmt::Display for UnknownSubcircuitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the circuit has no subcircuit `{}` ", self.path)?;
        if self.known.is_empty() {
            f.write_str("(it has no subcircuits)")
        } else {
            write!(f, "(subcircuits: {})", self.known.join(", "))
        }
    }
}

impl std::error::Error for UnknownSubcircuitError {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    name: String,
    /// A skin symbol (`r_v`, `gnd`, ...) or, for a box, the reference shown on it.
    cell_type: String,
    ports: Vec<CellPort>,
    attributes: Vec<(&'static str, String)>,
}

impl Cell {
    /// Whether the cell is a box, whose type is its name, rather than a symbol.
    fn is_box(&self) -> bool {
        self.cell_type == self.name
    }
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

/// The supply a net is drawn as, if any: a net named by a global label that has a power-like name,
/// a power pin or a power flag. The kind is that of the name on its board (`GND`), and the name drawn
/// is that of the net, which tells the boards apart (`supply:GND`), as their supplies are different
/// nets.
fn supply_of(net: &Net, components: &[Component]) -> Option<(Supply, String)> {
    let labels: Vec<_> = net.labels.iter().collect();
    let NetLabel::Global(name) = &choose_label(&labels)?.label else {
        return None;
    };
    let is_power = |pin_type: PinType| matches!(pin_type, PinType::PowerIn | PinType::PowerOut);
    let power_pin = net.nodes.iter().any(|node| {
        let component = &components[node.component];
        component.is_pin_placed(&node.pin_id) && is_power(component.pin_type(&node.pin_id))
    });
    let power_flag = net.marks.iter().any(
        |mark| matches!(&mark.mark, ErcMark::VirtualPin { pin_type, .. } if is_power(*pin_type)),
    );
    (is_supply_name(name) || power_pin || power_flag)
        .then(|| (Supply::of_name(name), plain_text(&net.name)))
}

/// The KiCad name of a pin as plain text, `None` if it has none (it is empty or `~`).
fn pin_name(component: &Component, pin_id: &str) -> Option<String> {
    non_empty(&component.kicad.as_ref()?.pins.get(pin_id)?.name).map(plain_text)
}

/// The name of a pin of a box: `<pin ID>:<KiCad pin name>`, or the pin ID if the pin has no name
/// or the name is the ID.
fn box_pin_name(component: &Component, pin_id: &str) -> String {
    match pin_name(component, pin_id) {
        Some(name) if name != pin_id => format!("{pin_id}:{name}"),
        _ => pin_id.to_string(),
    }
}

/// The side of a box a pin is on, and its group there from the top: on the right the power outputs, the
/// other outputs and the bidirectional pins, on the left the supplies, the inputs, the other pins and
/// the grounds. A group keeps the order of the part.
///
/// Only the type and the name of the pin count, not its net: a connector keeps the order of its pins.
fn box_place(component: &Component, pin_id: &str) -> (Direction, u32) {
    let name = pin_name(component, pin_id).unwrap_or_default();
    let supply_group = || match Supply::of_name(&name) {
        // `V-` and `VS-` are names of pins, not of nets.
        Supply::Positive if !name.ends_with('-') => 0,
        _ => 3,
    };
    match component.pin_type(pin_id) {
        PinType::PowerOut => (Direction::Output, 0),
        PinType::Output | PinType::TriState => (Direction::Output, 1),
        PinType::Bidirectional => (Direction::Output, 2),
        PinType::PowerIn => (Direction::Input, supply_group()),
        PinType::Input => (Direction::Input, 1),
        // KiCad's symbols make the further pins of a supply passive.
        PinType::Passive if is_supply_name(&name) => (Direction::Input, supply_group()),
        _ => (Direction::Input, 2),
    }
}

/// Whether `pin_type` drives a net: a subcircuit boundary with such a pin inside is drawn as an
/// output of the drawing.
fn is_output(pin_type: PinType) -> bool {
    matches!(
        pin_type,
        PinType::Output | PinType::PowerOut | PinType::TriState
    )
}

/// The name of the flag of a net in the drawing of the subcircuit at `scope`, if it has one: the
/// name of the subcircuit's interface value for a net crossing the boundary (or the net name if
/// it crosses through a global label), the name of the label for a labeled net, relative to the
/// subcircuit for a local one.
fn flag_name(net: &Net, scope: &str, crosses: bool) -> Option<String> {
    let interface_name = net
        .interface_ports
        .iter()
        .find(|port| port.instance.to_string() == scope)
        .map(|port| port.name.clone());
    if scope != "/"
        && let Some(name) = interface_name
    {
        return Some(name);
    }
    if net.labeled {
        let name = net.name.strip_prefix(scope).filter(|_| scope != "/");
        return Some(name.unwrap_or(&net.name).to_string());
    }
    crosses.then(|| net.name.clone())
}

/// Makes `name` unique among `names` by appending `_2`, `_3`, ...
fn unique_name(name: String, names: &mut HashSet<String>) -> String {
    let mut unique = name.clone();
    let mut n = 1;
    while !names.insert(unique.clone()) {
        n += 1;
        unique = format!("{name}_{n}");
    }
    unique
}

impl Netlist {
    /// Draws the netlist as a [`Schematic`] (see [the module](crate::schematic)).
    pub fn to_schematic(&self) -> Schematic {
        self.draw("/", false)
    }

    /// Draws the netlist as a [`Schematic`] with `options`: the whole circuit, or a subcircuit
    /// instance alone.
    ///
    /// A subcircuit is drawn with the components in it (and in the subcircuits inside it). The
    /// nets connected to its interface are named by flags with the names of the interface values
    /// (the names of the fields of the interface struct); a flag is an output of the drawing if an
    /// output pin inside drives the net, an input (driving the wires from it) otherwise. The layout
    /// places the flags anywhere around the drawing.
    ///
    /// # Errors
    /// The circuit has no subcircuit instance at the path
    /// ([`SchematicOptions::subcircuit`]). An instance without parts whose interface is connected to
    /// no part either is not in the netlist, so it is an error too.
    pub fn to_schematic_with(
        &self,
        options: &SchematicOptions,
    ) -> Result<Schematic, UnknownSubcircuitError> {
        let scope = options.scope();
        if scope != "/" {
            let known = self.subcircuit_paths();
            if !known.contains(&scope) {
                return Err(UnknownSubcircuitError { path: scope, known });
            }
        }
        Ok(self.draw(&scope, options.mosfet_symbols))
    }

    /// The paths of the subcircuit instances, sorted, as [`SchematicOptions::subcircuit`] takes them
    /// (`/amp/`, `/amp/stage#1/`), e.g. to draw each of them without a list of their names:
    ///
    /// ```no_run
    /// # use cuprite_wire::{circuit::CircuitBuilder, schematic::SchematicOptions};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let netlist = CircuitBuilder::new().build(&()).to_netlist()?;
    /// for path in netlist.subcircuit_paths() {
    ///     let options = SchematicOptions::new().subcircuit(&path);
    ///     let file = path.trim_matches('/').replace('/', "-");
    ///     std::fs::write(format!("{file}.json"), netlist.to_schematic_with(&options)?.to_string())?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The whole circuit (`/`) is not among them, nor an instance without parts whose interface is connected
    /// to no part, which is not in the netlist. The boards of a circuit are.
    pub fn subcircuit_paths(&self) -> Vec<String> {
        let of_components = self.components.iter().map(|component| &component.path);
        let of_ports = self
            .nets
            .iter()
            .flat_map(|net| &net.interface_ports)
            .map(|port| &port.instance);
        let paths: BTreeSet<String> = of_components
            .chain(of_ports)
            .flat_map(|path| {
                // The separators are not escaped, so each ends the path of an instance.
                let path = path.to_string();
                let ends: Vec<usize> = path.match_indices('/').skip(1).map(|(i, _)| i).collect();
                ends.into_iter().map(move |end| path[..=end].to_string())
            })
            .collect();
        let mut paths: Vec<String> = paths.into_iter().collect();
        paths.sort_by(|a, b| natural_cmp(a, b));
        paths
    }

    /// Draws the subcircuit instance at the path `scope` (`/` for the whole circuit), MOSFETs with symbols if
    /// `mosfet_symbols`.
    fn draw(&self, scope: &str, mosfet_symbols: bool) -> Schematic {
        let inside: Vec<bool> = self
            .components
            .iter()
            .map(|component| component.path.to_string().starts_with(scope))
            .collect();
        let mut drawing = Drawing::default();
        // The pins with a no-connect mark that are alone on their net, as in KiCad's netlist.
        let mut no_connects = HashSet::new();
        // The pins left open on purpose, by a mark or by their type, that no flag or supply is connected to.
        let mut unused = HashSet::new();
        // The net of each pin: a supply net has a bit for each of its pins.
        let mut nets = HashMap::new();
        for (net_index, net) in self.nets.iter().enumerate() {
            let (nodes, outside): (Vec<_>, Vec<_>) = net
                .nodes
                .iter()
                .filter(|node| self.components[node.component].is_pin_placed(&node.pin_id))
                .partition(|node| inside[node.component]);
            if nodes.is_empty() {
                continue;
            }
            nets.extend((nodes.iter()).map(|n| ((n.component, n.pin_id.as_str()), net_index)));
            let alone = outside.is_empty() && nodes.len() == 1;
            let no_connect = alone && net.marks.iter().any(|mark| mark.mark == ErcMark::NoConnect);
            if no_connect {
                no_connects.insert((nodes[0].component, nodes[0].pin_id.as_str()));
            }
            if let Some((supply, name)) = supply_of(net, &self.components) {
                drawing.add_supply_net(&nodes, supply, &name);
            } else {
                let crosses = !outside.is_empty()
                    || (scope != "/"
                        && net
                            .interface_ports
                            .iter()
                            .any(|port| port.instance.to_string() == scope));
                let flag = flag_name(net, scope, crosses).map(|name| {
                    let name = plain_text(&name);
                    let driven = nodes.iter().any(|node| {
                        is_output(self.components[node.component].pin_type(&node.pin_id))
                    });
                    Flag {
                        name,
                        crosses,
                        driven,
                    }
                });
                let (component, pin_id) = (nodes[0].component, nodes[0].pin_id.as_str());
                let is_unused = no_connect
                    || (alone && self.components[component].pin_type(pin_id) == PinType::NoConnect);
                if is_unused && flag.is_none() {
                    unused.insert((component, pin_id));
                }
                drawing.add_net(&nodes, flag, no_connect);
            }
        }
        let mut cells = Vec::new();
        for (index, component) in self.components.iter().enumerate() {
            if inside[index] {
                let bit = |pin_id: &str| drawing.pin_bits.get(&(index, pin_id)).copied();
                let no_connect = |pin_id: &str| no_connects.contains(&(index, pin_id));
                let is_unused = |pin_id: &str| unused.contains(&(index, pin_id));
                let net = |pin_id: &str| nets.get(&(index, pin_id)).copied();
                let mut symbols = symbols_of(component);
                if !mosfet_symbols {
                    symbols.retain(|symbol| !symbol.is_mosfet());
                }
                let further_pads = further_pads(component, &mut symbols, net, is_unused);
                let is_left_out = |pin_id: &str| is_unused(pin_id) || further_pads.contains(pin_id);
                cells.extend(component_cells(
                    component,
                    &symbols,
                    bit,
                    no_connect,
                    is_left_out,
                ));
            }
        }
        drawing.finish(cells)
    }
}

/// The flag of a net.
struct Flag {
    name: String,
    /// Whether the net crosses the boundary of the drawing.
    crosses: bool,
    /// Whether an output pin in the drawing drives the net.
    driven: bool,
}

/// The nets of a [`Schematic`] being drawn. A net is a bit in the connections of the cells,
/// numbered from 2 as Yosys does.
#[derive(Default)]
struct Drawing<'a> {
    bit_count: u32,
    /// The bit of each pin, by the index of the component and the pin ID.
    pin_bits: HashMap<(usize, &'a str), u32>,
    /// Flags, with whether the net crosses the boundary of the drawing.
    flags: Vec<(bool, CellPort)>,
    /// The nets without a flag whose only pin has a no-connect mark.
    no_connects: Vec<u32>,
    /// The supply symbols, each with a bit of its own.
    supplies: Vec<SupplySymbol>,
}

/// A supply symbol, at one pin.
#[derive(Clone)]
struct SupplySymbol {
    supply: Supply,
    /// The name of the net.
    name: String,
    bit: u32,
}

impl SupplySymbol {
    /// The cell of the symbol, the `number`-th from 1.
    fn cell(self, number: usize) -> Cell {
        Cell {
            // `#` is not allowed in references.
            name: format!("#PWR{number}"),
            cell_type: self.supply.cell_type().to_string(),
            ports: vec![CellPort {
                name: "A".to_string(),
                direction: match self.supply {
                    Supply::Positive => Direction::Output,
                    Supply::Ground | Supply::Negative => Direction::Input,
                },
                bit: self.bit,
            }],
            attributes: vec![("name", self.name)],
        }
    }
}

impl<'a> Drawing<'a> {
    fn new_bit(&mut self) -> u32 {
        self.bit_count += 1;
        self.bit_count + 1
    }

    /// Adds a supply net: a symbol at each of its pins `nodes`.
    fn add_supply_net(&mut self, nodes: &[&'a NetNode], supply: Supply, name: &str) {
        for node in nodes {
            let bit = self.new_bit();
            self.pin_bits.insert((node.component, &node.pin_id), bit);
            self.supplies.push(SupplySymbol {
                supply,
                name: name.to_string(),
                bit,
            });
        }
    }

    /// Adds a net wired between its pins `nodes`, with its flag. `no_connect`: its only pin has a
    /// no-connect mark.
    fn add_net(&mut self, nodes: &[&'a NetNode], flag: Option<Flag>, no_connect: bool) {
        let bit = self.new_bit();
        for node in nodes {
            self.pin_bits.insert((node.component, &node.pin_id), bit);
        }
        if let Some(flag) = flag {
            // A flag of a net crossing the boundary of the drawing is an input unless the net is
            // driven from inside; a flag of a label only names the net.
            let direction = if flag.crosses && !flag.driven {
                Direction::Input
            } else {
                Direction::Output
            };
            self.flags.push((
                flag.crosses,
                CellPort {
                    name: flag.name,
                    direction,
                    bit,
                },
            ));
        } else if no_connect {
            self.no_connects.push(bit);
        }
    }

    /// Gives the pins with a no-connect mark on a symbol of `cells` a flag `NC`: the skin has no cross, and
    /// a symbol does not show the names of its pins. On a box, the mark is in the name of the pin.
    fn flag_no_connects(&mut self, cells: &[Cell]) {
        let on_symbols: HashSet<u32> = (cells.iter().filter(|cell| !cell.is_box()))
            .flat_map(|cell| cell.ports.iter().map(|port| port.bit))
            .collect();
        for &bit in self.no_connects.iter().filter(|b| on_symbols.contains(b)) {
            self.flags.push((
                false,
                CellPort {
                    name: "NC".to_string(),
                    direction: Direction::Output,
                    bit,
                },
            ));
        }
    }

    /// Gives a supply pin on several of the `cells` (the shared supplies of op-amp units) a
    /// symbol on each, as every other supply pin has.
    fn separate_supplies(&mut self, cells: &mut [Cell]) {
        let supply_of_bit: HashMap<u32, usize> = self
            .supplies
            .iter()
            .enumerate()
            .map(|(index, symbol)| (symbol.bit, index))
            .collect();
        let mut used = HashSet::new();
        for port in cells.iter_mut().flat_map(|cell| &mut cell.ports) {
            let Some(&index) = supply_of_bit.get(&port.bit) else {
                continue;
            };
            if !used.insert(port.bit) {
                port.bit = self.new_bit();
                self.supplies.push(SupplySymbol {
                    bit: port.bit,
                    ..self.supplies[index].clone()
                });
            }
        }
    }

    /// The drawing with the `cells` of the components.
    fn finish(mut self, mut cells: Vec<Cell>) -> Schematic {
        self.separate_supplies(&mut cells);
        // The further pads of a terminal of a MOSFET are on no cell.
        let bits: HashSet<u32> = (cells.iter().flat_map(|cell| &cell.ports))
            .map(|port| port.bit)
            .collect();
        self.supplies.retain(|symbol| bits.contains(&symbol.bit));
        self.flag_no_connects(&cells);
        cells.extend((self.supplies.into_iter().zip(1..)).map(|(symbol, n)| symbol.cell(n)));
        // Flags must have unique names; those of the boundary keep theirs.
        let mut names = HashSet::new();
        for crossing in [true, false] {
            for (_, port) in (self.flags.iter_mut()).filter(|(crosses, _)| *crosses == crossing) {
                port.name = unique_name(std::mem::take(&mut port.name), &mut names);
            }
        }
        let ports = self.flags.into_iter().map(|(_, port)| port).collect();
        Schematic { ports, cells }
    }
}

/// The name of the cell `unit` (from 0) of the `count` cells of `component`. It is what every symbol
/// shows; only some show the value.
fn cell_name(component: &Component, unit: usize, count: usize) -> String {
    let dnp = (component.kicad.as_ref()).is_some_and(|info| info.flags.dnp);
    let suffix = if dnp { " DNP" } else { "" };
    match count {
        1 => format!("{}{suffix}", component.ref_name),
        _ => {
            let letters = unit_letters(unit as u32 + 1);
            format!("{}{letters}{suffix}", component.ref_name)
        }
    }
}

/// The placed pins of `component` that are not `on_drawn` symbols, in the order they are drawn on
/// its box.
fn box_pins<'a>(component: &'a Component, on_drawn: &BTreeSet<&str>) -> Vec<&'a String> {
    let mut pins: Vec<&String> = (component.pins.ids().iter())
        .filter(|pin_id| component.is_pin_placed(pin_id) && !on_drawn.contains(pin_id.as_str()))
        .collect();
    pins.sort_by_key(|pin_id| {
        let (side, group) = box_place(component, pin_id);
        (side == Direction::Input, group)
    });
    pins
}

/// The further pads of the terminals of the MOSFETs in `symbols`: the pins on no symbol with the name of a terminal
/// and on its net. The symbol stands for them.
///
/// If such a pin is on another net, the MOSFETs are taken from `symbols`, so that the box shows the mistake.
fn further_pads(
    component: &Component,
    symbols: &mut Vec<SchematicSymbol>,
    net: impl Fn(&str) -> Option<usize>,
    is_unused: impl Fn(&str) -> bool,
) -> HashSet<String> {
    let mut further = HashSet::new();
    let mut is_split = false;
    let on_symbols: HashSet<&str> = symbols.iter().flat_map(|s| s.pins()).collect();
    for terminal in (symbols.iter().filter(|s| s.is_mosfet())).flat_map(|s| s.pins()) {
        let Some(name) = pin_name(component, terminal) else {
            continue;
        };
        for pin_id in component.pins.ids() {
            if on_symbols.contains(pin_id.as_str())
                || !component.is_pin_placed(pin_id)
                || is_unused(pin_id)
                || pin_name(component, pin_id).as_ref() != Some(&name)
            {
                continue;
            }
            if net(pin_id) == net(terminal) {
                further.insert(pin_id.clone());
            } else {
                is_split = true;
            }
        }
    }
    if is_split {
        symbols.retain(|symbol| !symbol.is_mosfet());
        further.clear();
    }
    further
}

/// The cells of `component`: its `symbols`, and a box with the pins on none of them. `bit` is the
/// net of a pin: every placed pin is on one; the others have none, and are left out. `no_connect`
/// tells the pins with a no-connect mark, `is_left_out` those that need not be drawn: a part with a symbol has
/// no box for them.
fn component_cells(
    component: &Component,
    symbols: &[SchematicSymbol],
    bit: impl Fn(&str) -> Option<u32>,
    no_connect: impl Fn(&str) -> bool,
    is_left_out: impl Fn(&str) -> bool,
) -> Vec<Cell> {
    let pin_ids = component.pins.ids();
    let is_placed = |pin_id: &str| component.is_pin_placed(pin_id);
    if !pin_ids.is_empty() && !pin_ids.iter().any(|pin_id| is_placed(pin_id)) {
        return Vec::new();
    }
    // The symbols of units that are not placed are left out, but still counted in the names of
    // the others, which then keep the letters of their units.
    let drawn: Vec<(usize, &SchematicSymbol)> = symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| symbol.required_pins().into_iter().all(is_placed))
        .collect();
    let on_symbols: BTreeSet<&str> = symbols.iter().flat_map(|s| s.pins()).collect();
    let on_drawn: BTreeSet<&str> = drawn.iter().flat_map(|(_, s)| s.pins()).collect();
    let mut box_pins = box_pins(component, &on_drawn);
    // Without a drawn symbol, the part would be missing from the drawing.
    if !drawn.is_empty() {
        box_pins.retain(|pin_id| !is_left_out(pin_id));
    }
    let has_box = symbols.is_empty() || !box_pins.is_empty();
    // Whether the part has a box with every unit placed, as far as the placed ones tell.
    let has_full_box = (pin_ids.iter().map(String::as_str))
        .filter(|id| !on_symbols.contains(id))
        .any(|id| match is_placed(id) {
            true => !is_left_out(id),
            false => component.pin_type(id) != PinType::NoConnect,
        });
    let count = symbols.len() + usize::from(has_box || has_full_box);
    let name = |unit: usize| cell_name(component, unit, count);
    let attributes = vec![("value", component.part.value())];
    let port = |name: String, direction: Direction, pin_id: &str| {
        Some(CellPort {
            name,
            direction,
            bit: bit(pin_id)?,
        })
    };
    let mut cells: Vec<Cell> = drawn
        .into_iter()
        .map(|(unit, symbol)| Cell {
            name: name(unit),
            cell_type: symbol.cell_type().to_string(),
            ports: symbol
                .ports()
                .into_iter()
                .filter_map(|(name, pin_id, direction)| port(name.to_string(), direction, pin_id))
                .collect(),
            attributes: attributes.clone(),
        })
        .collect();
    if has_box {
        let name = name(symbols.len());
        cells.push(Cell {
            // The type of a box is shown on it.
            cell_type: name.clone(),
            name,
            ports: box_pins
                .into_iter()
                .filter_map(|pin_id| {
                    let mut name = box_pin_name(component, pin_id);
                    if no_connect(pin_id) {
                        name.push_str(" (NC)");
                    }
                    port(name, box_place(component, pin_id).0, pin_id)
                })
                .collect(),
            attributes,
        });
    }
    cells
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
        write_members(f, "        ", &self.ports, |f, port| {
            write!(
                f,
                "{}: {{\"direction\": \"{}\", \"bits\": [{}]}}",
                Json(&port.name),
                port.direction.as_str(),
                port.bit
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
