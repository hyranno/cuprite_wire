//! The symbols of the analog skin a part is drawn with, given by the part or inferred.

use std::collections::BTreeSet;

use super::Direction;
use crate::{
    kicad::{KicadPartInfo, KicadPinInfo},
    naming::{natural_cmp, plain_text},
    netlist::Component,
    parts::{PartPins, PinType},
    spice::{ModelDevice, SpicePartInfo},
};

/// A symbol of the analog skin of netlistsvg, with the pin IDs of the part on its terminals.
///
/// A part is drawn with the symbols of [`Part::schematic_symbols`](crate::parts::Part::schematic_symbols)
/// (or [`PartExt::with_schematic_symbols`](crate::parts::PartExt::with_schematic_symbols)), one
/// cell for each, and a box with the pins on none of them. Without them, the symbols are inferred
/// (see [the module](crate::schematic)).
///
/// The two-terminal symbols are vertical, the first terminal on top.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchematicSymbol {
    /// A resistor (`r_v`): the pins on top and at the bottom.
    Resistor([String; 2]),
    /// A capacitor (`c_v`): the pins on top and at the bottom.
    Capacitor([String; 2]),
    /// An inductor (`l_v`): the pins on top and at the bottom.
    Inductor([String; 2]),
    /// A crystal (`xtal`): the pins on the left and on the right.
    Crystal([String; 2]),
    /// A diode (`d_v`), the anode on top.
    Diode {
        /// The anode.
        anode: String,
        /// The cathode.
        cathode: String,
    },
    /// An LED (`d_led_v`), the anode on top.
    Led {
        /// The anode.
        anode: String,
        /// The cathode.
        cathode: String,
    },
    /// A Schottky diode (`d_sk_v`), the anode on top.
    Schottky {
        /// The anode.
        anode: String,
        /// The cathode.
        cathode: String,
    },
    /// A voltage source (`v`), the positive terminal on top.
    VoltageSource {
        /// The positive terminal.
        positive: String,
        /// The negative terminal.
        negative: String,
    },
    /// A current source (`i`), the positive terminal on top. The terminals are those of SPICE: a
    /// positive current flows from the positive terminal through the source to the negative one,
    /// so it comes out of the negative terminal into the circuit. The symbol has no arrow.
    CurrentSource {
        /// The positive terminal.
        positive: String,
        /// The negative terminal.
        negative: String,
    },
    /// An NPN transistor (`q_npn`): the collector on top, the base on the left, the emitter at
    /// the bottom.
    Npn {
        /// The collector.
        collector: String,
        /// The base.
        base: String,
        /// The emitter.
        emitter: String,
    },
    /// A PNP transistor (`q_pnp`): the emitter on top, the base on the left, the collector at
    /// the bottom.
    Pnp {
        /// The collector.
        collector: String,
        /// The base.
        base: String,
        /// The emitter.
        emitter: String,
    },
    /// An N-channel MOSFET (`q_nmos`): the drain on top, the gate on the left, the source at the bottom.
    ///
    /// The skins of the renderers have no symbol of a MOSFET, so it is a box unless a
    /// skin with one is given to [`SchematicOptions::mosfet_symbols`](super::SchematicOptions::mosfet_symbols).
    Nmos {
        /// The drain.
        drain: String,
        /// The gate.
        gate: String,
        /// The source.
        source: String,
    },
    /// A P-channel MOSFET (`q_pmos`): the source on top, the gate on the left, the drain at the bottom.
    /// It is a box where an [N-channel one](SchematicSymbol::Nmos) is.
    Pmos {
        /// The drain.
        drain: String,
        /// The gate.
        gate: String,
        /// The source.
        source: String,
    },
    /// An op-amp (`op`): the inputs on the left, the output on the right, the supplies on top
    /// and at the bottom.
    OpAmp {
        /// The non-inverting input.
        non_inverting: String,
        /// The inverting input.
        inverting: String,
        /// The output.
        output: String,
        /// The positive supply, if drawn on this symbol.
        positive_supply: Option<String>,
        /// The negative supply, if drawn on this symbol.
        negative_supply: Option<String>,
    },
}

/// The skin types of the MOSFETs.
pub(super) const MOSFET_TYPES: [&str; 2] = ["q_nmos", "q_pmos"];

impl SchematicSymbol {
    /// A resistor between `top` and `bottom`.
    pub fn resistor(top: impl Into<String>, bottom: impl Into<String>) -> Self {
        SchematicSymbol::Resistor([top.into(), bottom.into()])
    }

    /// A capacitor between `top` and `bottom`.
    pub fn capacitor(top: impl Into<String>, bottom: impl Into<String>) -> Self {
        SchematicSymbol::Capacitor([top.into(), bottom.into()])
    }

    /// An inductor between `top` and `bottom`.
    pub fn inductor(top: impl Into<String>, bottom: impl Into<String>) -> Self {
        SchematicSymbol::Inductor([top.into(), bottom.into()])
    }

    /// A crystal between `left` and `right`.
    pub fn crystal(left: impl Into<String>, right: impl Into<String>) -> Self {
        SchematicSymbol::Crystal([left.into(), right.into()])
    }

    /// A diode.
    pub fn diode(anode: impl Into<String>, cathode: impl Into<String>) -> Self {
        SchematicSymbol::Diode {
            anode: anode.into(),
            cathode: cathode.into(),
        }
    }

    /// An LED.
    pub fn led(anode: impl Into<String>, cathode: impl Into<String>) -> Self {
        SchematicSymbol::Led {
            anode: anode.into(),
            cathode: cathode.into(),
        }
    }

    /// A Schottky diode.
    pub fn schottky(anode: impl Into<String>, cathode: impl Into<String>) -> Self {
        SchematicSymbol::Schottky {
            anode: anode.into(),
            cathode: cathode.into(),
        }
    }

    /// A voltage source.
    pub fn voltage_source(positive: impl Into<String>, negative: impl Into<String>) -> Self {
        SchematicSymbol::VoltageSource {
            positive: positive.into(),
            negative: negative.into(),
        }
    }

    /// A current source; its current flows from `positive` through the source to `negative`, as in
    /// SPICE.
    pub fn current_source(positive: impl Into<String>, negative: impl Into<String>) -> Self {
        SchematicSymbol::CurrentSource {
            positive: positive.into(),
            negative: negative.into(),
        }
    }

    /// An NPN transistor.
    pub fn npn(
        collector: impl Into<String>,
        base: impl Into<String>,
        emitter: impl Into<String>,
    ) -> Self {
        SchematicSymbol::Npn {
            collector: collector.into(),
            base: base.into(),
            emitter: emitter.into(),
        }
    }

    /// A PNP transistor.
    pub fn pnp(
        collector: impl Into<String>,
        base: impl Into<String>,
        emitter: impl Into<String>,
    ) -> Self {
        SchematicSymbol::Pnp {
            collector: collector.into(),
            base: base.into(),
            emitter: emitter.into(),
        }
    }

    /// An N-channel MOSFET, drawn with
    /// [`SchematicOptions::mosfet_symbols`](super::SchematicOptions::mosfet_symbols). Of several pads of a
    /// terminal, give one: the others are left out if they have the same name and are on the same net.
    pub fn nmos(
        drain: impl Into<String>,
        gate: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        SchematicSymbol::Nmos {
            drain: drain.into(),
            gate: gate.into(),
            source: source.into(),
        }
    }

    /// A P-channel MOSFET, like [an N-channel one](SchematicSymbol::nmos).
    pub fn pmos(
        drain: impl Into<String>,
        gate: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        SchematicSymbol::Pmos {
            drain: drain.into(),
            gate: gate.into(),
            source: source.into(),
        }
    }

    /// An op-amp without supply pins (e.g. a unit of a dual op-amp whose supplies are drawn
    /// elsewhere).
    pub fn op_amp(
        non_inverting: impl Into<String>,
        inverting: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        SchematicSymbol::OpAmp {
            non_inverting: non_inverting.into(),
            inverting: inverting.into(),
            output: output.into(),
            positive_supply: None,
            negative_supply: None,
        }
    }

    /// An op-amp with its supply pins.
    pub fn op_amp_with_supplies(
        non_inverting: impl Into<String>,
        inverting: impl Into<String>,
        output: impl Into<String>,
        positive_supply: impl Into<String>,
        negative_supply: impl Into<String>,
    ) -> Self {
        SchematicSymbol::OpAmp {
            non_inverting: non_inverting.into(),
            inverting: inverting.into(),
            output: output.into(),
            positive_supply: Some(positive_supply.into()),
            negative_supply: Some(negative_supply.into()),
        }
    }

    /// The pin IDs on the symbol.
    pub fn pins(&self) -> Vec<&str> {
        self.ports().into_iter().map(|(_, pin, _)| pin).collect()
    }

    /// The pin IDs the symbol is not drawn without: all but the supplies of an op-amp, which may be
    /// in a unit of their own.
    pub(super) fn required_pins(&self) -> Vec<&str> {
        let mut ports = self.ports();
        if let SchematicSymbol::OpAmp { .. } = self {
            ports.retain(|(port, _, _)| !["VCC", "VEE"].contains(port));
        }
        ports.into_iter().map(|(_, pin, _)| pin).collect()
    }

    /// Whether the symbol is one of a MOSFET, which only a skin of `cargo cuprite skin` has.
    pub(super) fn is_mosfet(&self) -> bool {
        matches!(
            self,
            SchematicSymbol::Nmos { .. } | SchematicSymbol::Pmos { .. }
        )
    }

    /// The skin type of the symbol.
    pub(super) fn cell_type(&self) -> &'static str {
        match self {
            SchematicSymbol::Resistor(_) => "r_v",
            SchematicSymbol::Capacitor(_) => "c_v",
            SchematicSymbol::Inductor(_) => "l_v",
            SchematicSymbol::Crystal(_) => "xtal",
            SchematicSymbol::Diode { .. } => "d_v",
            SchematicSymbol::Led { .. } => "d_led_v",
            SchematicSymbol::Schottky { .. } => "d_sk_v",
            SchematicSymbol::VoltageSource { .. } => "v",
            SchematicSymbol::CurrentSource { .. } => "i",
            SchematicSymbol::Npn { .. } => "q_npn",
            SchematicSymbol::Pnp { .. } => "q_pnp",
            SchematicSymbol::Nmos { .. } => "q_nmos",
            SchematicSymbol::Pmos { .. } => "q_pmos",
            SchematicSymbol::OpAmp { .. } => "op",
        }
    }

    /// The ports of the skin symbol, as (port, pin ID, direction): a port on top or on the left
    /// is an input, one at the bottom or on the right an output.
    pub(super) fn ports(&self) -> Vec<(&'static str, &str, Direction)> {
        use Direction::{Input, Output};
        match self {
            SchematicSymbol::Resistor([a, b])
            | SchematicSymbol::Capacitor([a, b])
            | SchematicSymbol::Inductor([a, b])
            | SchematicSymbol::Crystal([a, b]) => vec![("A", a.as_str(), Input), ("B", b, Output)],
            SchematicSymbol::Diode { anode, cathode }
            | SchematicSymbol::Led { anode, cathode }
            | SchematicSymbol::Schottky { anode, cathode } => {
                vec![("+", anode.as_str(), Input), ("-", cathode, Output)]
            }
            SchematicSymbol::VoltageSource { positive, negative }
            | SchematicSymbol::CurrentSource { positive, negative } => {
                vec![("+", positive.as_str(), Input), ("-", negative, Output)]
            }
            SchematicSymbol::Npn {
                collector,
                base,
                emitter,
            } => vec![
                ("C", collector.as_str(), Input),
                ("B", base, Input),
                ("E", emitter, Output),
            ],
            // The skins have the arrow of the emitter at the port on top, though they name it `C`.
            SchematicSymbol::Pnp {
                collector,
                base,
                emitter,
            } => vec![
                ("C", emitter.as_str(), Input),
                ("B", base, Input),
                ("E", collector, Output),
            ],
            SchematicSymbol::Nmos {
                drain,
                gate,
                source,
            } => vec![
                ("D", drain.as_str(), Input),
                ("G", gate, Input),
                ("S", source, Output),
            ],
            SchematicSymbol::Pmos {
                drain,
                gate,
                source,
            } => vec![
                ("S", source.as_str(), Input),
                ("G", gate, Input),
                ("D", drain, Output),
            ],
            SchematicSymbol::OpAmp {
                non_inverting,
                inverting,
                output,
                positive_supply,
                negative_supply,
            } => {
                let mut ports = vec![
                    ("+", non_inverting.as_str(), Input),
                    ("-", inverting.as_str(), Input),
                    ("OUT", output.as_str(), Output),
                ];
                if let Some(pin) = positive_supply {
                    ports.push(("VCC", pin, Input));
                }
                if let Some(pin) = negative_supply {
                    ports.push(("VEE", pin, Output));
                }
                ports
            }
        }
    }
}

/// The symbols of a component: the part's own, or inferred from its KiCad information, from its SPICE
/// description, or from the name of its KiCad symbol if the simulation does not tell what it is.
pub(super) fn symbols_of(component: &Component) -> Vec<SchematicSymbol> {
    if let Some(symbols) = component.part.schematic_symbols() {
        return symbols;
    }
    if let Some(symbols) = component
        .kicad
        .as_ref()
        .and_then(|info| from_kicad(info, &component.pins))
    {
        return symbols;
    }
    from_spice(component)
        .or_else(|| from_device_library(component.kicad.as_ref()?, &component.pins))
        .into_iter()
        .collect()
}

/// The symbols inferred from the KiCad information: op-amps, LEDs, Schottky diodes,
/// transistors and MOSFETs.
fn from_kicad(info: &KicadPartInfo, pins: &PartPins) -> Option<Vec<SchematicSymbol>> {
    let pins: Vec<_> = pins
        .ids()
        .iter()
        .filter_map(|pin_id| {
            let pin = info.pins.get(pin_id)?;
            Some((pin_id.as_str(), pin.name.as_deref().unwrap_or(""), pin))
        })
        .collect();
    let op_amps = op_amps(&pins);
    if !op_amps.is_empty() {
        return Some(op_amps);
    }
    let symbol_name = info.lib_source.as_ref().map_or("", |lib_id| lib_id.name());
    let pin = |name: &str| {
        pins.iter()
            .find(|(_, pin_name, _)| *pin_name == name)
            .map(|(id, _, _)| *id)
    };
    if let Some(mosfet) = mosfet(symbol_name, &pins) {
        return Some(vec![mosfet]);
    }
    let symbol = match pins.len() {
        2 => {
            let (anode, cathode) = (pin("A")?, pin("K")?);
            if symbol_name.starts_with("LED") {
                SchematicSymbol::led(anode, cathode)
            } else if symbol_name.contains("Schottky") {
                SchematicSymbol::schottky(anode, cathode)
            } else {
                return None;
            }
        }
        3 => {
            let (c, b, e) = (pin("C")?, pin("B")?, pin("E")?);
            if symbol_name.contains("NPN") {
                SchematicSymbol::npn(c, b, e)
            } else if symbol_name.contains("PNP") {
                SchematicSymbol::pnp(c, b, e)
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vec![symbol])
}

/// The MOSFET of a part whose symbol name contains `NMOS` or `PMOS` (`Q_NMOS_GSD`), with one pin `G` and all
/// others named `D` or `S`: power MOSFETs have several pads for these. `kicad_part!` tells the MOSFETs with other
/// names. A depletion-mode MOSFET has another symbol.
fn mosfet(symbol_name: &str, pins: &[(&str, &str, &KicadPinInfo)]) -> Option<SchematicSymbol> {
    let first = |name: &str| {
        let mut named = pins.iter().filter(|(_, pin_name, _)| *pin_name == name);
        named.next().map(|(id, _, _)| *id)
    };
    let (drain, gate, source) = (first("D")?, first("G")?, first("S")?);
    let count = |names: &[&str]| pins.iter().filter(|(_, n, _)| names.contains(n)).count();
    if count(&["G"]) != 1 || count(&["D", "G", "S"]) != pins.len() {
        return None;
    }
    match (symbol_name.contains("NMOS"), symbol_name.contains("PMOS")) {
        _ if symbol_name.contains("Depletion") => None,
        (true, false) => Some(SchematicSymbol::nmos(drain, gate, source)),
        (false, true) => Some(SchematicSymbol::pmos(drain, gate, source)),
        _ => None,
    }
}

/// The symbol of a part with two pins whose KiCad symbol is `R`, `C`, `L`, `D` or `Crystal` of the library
/// `Device` or of the basic library, or a variant of it (`C_Polarized`, `D_Zener`). The pads are in the
/// order 1, 2 from the top,
/// as in KiCad, where the positive pin of a polarized capacitor is 1; a diode has its anode on top.
fn from_device_library(info: &KicadPartInfo, pins: &PartPins) -> Option<SchematicSymbol> {
    let lib_id = info.lib_source.as_ref()?;
    if !["Device", "cuprite_basic"].contains(&lib_id.library()) {
        return None;
    }
    let mut pins: Vec<_> = (pins.ids().iter())
        .map(|pin_id| Some((pin_id.as_str(), info.pins.get(pin_id)?)))
        .collect::<Option<_>>()?;
    pins.sort_by(|(_, a), (_, b)| natural_cmp(&a.pad, &b.pad));
    let [(first, _), (second, _)] = pins[..] else {
        return None;
    };
    let pin = |name: &str| {
        let mut named = (pins.iter()).filter(|(_, pin)| pin.name.as_deref() == Some(name));
        named.next().map(|(id, _)| *id)
    };
    let name = lib_id.name();
    Some(match name.split_once('_').map_or(name, |(kind, _)| kind) {
        "R" => SchematicSymbol::resistor(first, second),
        "C" => SchematicSymbol::capacitor(first, second),
        "L" => SchematicSymbol::inductor(first, second),
        "Crystal" => SchematicSymbol::crystal(first, second),
        "D" => SchematicSymbol::diode(pin("A")?, pin("K")?),
        _ => return None,
    })
}

/// Whether a unit with this pin, besides the inputs and the output, is not to be drawn as an op-amp: another
/// output or supply, or a pin that sets the gain or the reference of the output, as an instrumentation
/// amplifier has. An op-amp may have pins for the offset, the compensation or the shutdown.
fn is_not_of_op_amp(name: &str, pin_type: PinType) -> bool {
    if matches!(
        pin_type,
        PinType::Output | PinType::PowerIn | PinType::PowerOut
    ) {
        return true;
    }
    let name = plain_text(name).to_ascii_uppercase();
    let is_resistor = (name.strip_prefix('R'))
        .is_some_and(|number| number.starts_with(|c: char| c.is_ascii_digit()));
    is_resistor
        || ["REF", "VREF", "RG", "GAIN", "GND"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The op-amps of a part, one for each unit with one input `+`, one input `-` and one output,
/// besides the supply pins: power inputs named `V+` and `V-`, which are drawn on each of them. The unit may
/// have further pins, but none of [`is_not_of_op_amp`].
fn op_amps(pins: &[(&str, &str, &KicadPinInfo)]) -> Vec<SchematicSymbol> {
    let supply = |name: &str| {
        pins.iter()
            .find(|(_, pin_name, pin)| *pin_name == name && pin.pin_type == PinType::PowerIn)
            .map(|(id, _, _)| *id)
    };
    let (positive_supply, negative_supply) = (supply("V+"), supply("V-"));
    let signal: Vec<_> = pins
        .iter()
        .filter(|(id, _, _)| Some(*id) != positive_supply && Some(*id) != negative_supply)
        .collect();
    let units: BTreeSet<u32> = signal.iter().map(|(_, _, pin)| pin.unit).collect();
    units
        .into_iter()
        .filter_map(|unit| {
            let unit_pins: Vec<_> = signal
                .iter()
                .filter(|(_, _, pin)| pin.unit == unit)
                .collect();
            // The only pin that is `f`.
            let single = |f: &dyn Fn(&str, PinType) -> bool| {
                let mut found = (unit_pins.iter()).filter(|(_, name, pin)| f(name, pin.pin_type));
                let (id, _, _) = found.next()?;
                found.next().is_none().then_some(*id)
            };
            let non_inverting = single(&|name, t| name == "+" && t == PinType::Input)?;
            let inverting = single(&|name, t| name == "-" && t == PinType::Input)?;
            let output = single(&|_, t| t == PinType::Output)?;
            let mut further = (unit_pins.iter())
                .filter(|(id, _, _)| ![non_inverting, inverting, output].contains(id));
            if further.any(|(_, name, pin)| is_not_of_op_amp(name, pin.pin_type)) {
                return None;
            }
            Some(SchematicSymbol::OpAmp {
                non_inverting: non_inverting.to_string(),
                inverting: inverting.to_string(),
                output: output.to_string(),
                positive_supply: positive_supply.map(str::to_string),
                negative_supply: negative_supply.map(str::to_string),
            })
        })
        .collect()
}

/// The symbol of a part simulated as one element whose nodes are all its pins: a two-terminal element,
/// or a bipolar transistor or MOSFET whose `.model` the part has.
fn from_spice(component: &Component) -> Option<SchematicSymbol> {
    let Some(SpicePartInfo::Elements { elements, .. }) = component.part.spice() else {
        return None;
    };
    let [element] = elements.as_slice() else {
        return None;
    };
    let pins: BTreeSet<&str> = component.pins.ids().iter().map(String::as_str).collect();
    let nodes: BTreeSet<&str> = element.nodes.iter().map(String::as_str).collect();
    let in_terminal_order = element.nodes_by_terminal();
    if nodes != pins {
        return None;
    }
    let device = element.device.to_ascii_uppercase();
    // The bulk of a MOSFET is drawn on its source, so it must be there; a VDMOS has none.
    if device == 'M'
        && let [drain, gate, source, bulk @ ..] = in_terminal_order.as_slice()
        && pins.len() == 3
        && bulk.iter().all(|bulk| bulk == source)
    {
        return match element.model_device()? {
            ModelDevice::Nmos => Some(SchematicSymbol::nmos(drain, gate, source)),
            ModelDevice::Pmos => Some(SchematicSymbol::pmos(drain, gate, source)),
            _ => None,
        };
    }
    if pins.len() != in_terminal_order.len() {
        return None;
    }
    let (top, bottom) = match in_terminal_order.as_slice() {
        [top, bottom] => (top, bottom),
        [collector, base, emitter] if device == 'Q' => {
            return match element.model_device()? {
                ModelDevice::Npn => Some(SchematicSymbol::npn(collector, base, emitter)),
                ModelDevice::Pnp => Some(SchematicSymbol::pnp(collector, base, emitter)),
                _ => None,
            };
        }
        _ => return None,
    };
    Some(match device {
        'R' => SchematicSymbol::resistor(top, bottom),
        'C' => SchematicSymbol::capacitor(top, bottom),
        'L' => SchematicSymbol::inductor(top, bottom),
        'D' => SchematicSymbol::diode(top, bottom),
        'V' => SchematicSymbol::voltage_source(top, bottom),
        'I' => SchematicSymbol::current_source(top, bottom),
        _ => return None,
    })
}
