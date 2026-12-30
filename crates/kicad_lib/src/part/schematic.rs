//! What a part made from a KiCad symbol is drawn as, told by what only the library has: the symbol
//! it is derived from, `Sim.Device` and the keywords.

use super::PinDef;
use crate::{
    naming::LibId,
    sim::{ElementDef, Elements, SpiceDef},
    symbol::Symbol,
};

/// The symbol a part is drawn with, with pin IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchematicSymbolDef {
    Diode {
        anode: String,
        cathode: String,
    },
    Schottky {
        anode: String,
        cathode: String,
    },
    Npn {
        collector: String,
        base: String,
        emitter: String,
    },
    Pnp {
        collector: String,
        base: String,
        emitter: String,
    },
    Nmos {
        drain: String,
        gate: String,
        source: String,
    },
    Pmos {
        drain: String,
        gate: String,
        source: String,
    },
}

/// The drawing symbol of a diode with the pins `A` and `K`, of a transistor with `B`, `C` and `E`, or of a
/// [`mosfet`].
///
/// `None` where `cuprite_wire::schematic` infers it from the netlist, by the name of the symbol or the
/// element it is simulated as: the drawing symbols of a part come before those inferred.
pub(super) fn schematic_symbol(
    symbol_id: &LibId,
    symbol: &Symbol,
    pins: &[PinDef],
    spice: &SpiceDef,
) -> Option<SchematicSymbolDef> {
    let pin = |name: &str| {
        let mut named = pins.iter().filter(|pin| pin.name.as_deref() == Some(name));
        named.next().map(|pin| pin.id.clone())
    };
    if let Some(mosfet) = mosfet(symbol, pins) {
        return Some(mosfet);
    }
    let sim_device = symbol.property("Sim.Device").unwrap_or_default();
    match pins.len() {
        2 => {
            let (anode, cathode) = (pin("A")?, pin("K")?);
            if symbol.name.starts_with("LED") || symbol.name.contains("Schottky") {
                return None;
            }
            // Another element, or a diode the other way round, is drawn as it is simulated.
            let element = match spice {
                SpiceDef::Elements(Elements { elements, .. }) => match elements.as_slice() {
                    [element] if "RCLDVI".contains(element.device) => Some(element),
                    _ => None,
                },
                _ => None,
            };
            if element.is_some_and(|element| !is_diode_from(element, &anode)) {
                return None;
            }
            let is_diode = element.is_some()
                || sim_device == "D"
                || (symbol_id.library() == "Diode" && !is_diac(symbol));
            let property = |name| symbol.property(name).unwrap_or_default();
            let (keywords, description) = (property("ki_keywords"), property("Description"));
            if !is_diode {
                None
            } else if [&*symbol.base_name, keywords, description]
                .iter()
                .any(|text| text.contains("Schottky"))
            {
                Some(SchematicSymbolDef::Schottky { anode, cathode })
            } else {
                Some(SchematicSymbolDef::Diode { anode, cathode })
            }
        }
        3 => {
            let (collector, base, emitter) = (pin("C")?, pin("B")?, pin("E")?);
            let polarity = |text: &str| (text.contains("NPN"), text.contains("PNP"));
            if polarity(&symbol.name) != (false, false) {
                return None;
            }
            let npn = match (sim_device, polarity(&symbol.base_name)) {
                ("NPN", _) => true,
                ("PNP", _) => false,
                (_, (true, false)) => true,
                (_, (false, true)) => false,
                _ => return None,
            };
            Some(if npn {
                SchematicSymbolDef::Npn {
                    collector,
                    base,
                    emitter,
                }
            } else {
                SchematicSymbolDef::Pnp {
                    collector,
                    base,
                    emitter,
                }
            })
        }
        _ => None,
    }
}

/// The enhancement-mode MOSFET of a symbol with one pin `G` and all others named `D` or `S`, of which power
/// MOSFETs have several. `Sim.Device`, or the names, the keywords and the description, tell its polarity: many are
/// derived from another part (`AO3401A` from `TP0610T`).
fn mosfet(symbol: &Symbol, pins: &[PinDef]) -> Option<SchematicSymbolDef> {
    let named = |name: &str| -> Vec<&PinDef> {
        let of_name = |pin: &&PinDef| pin.name.as_deref() == Some(name);
        pins.iter().filter(of_name).collect()
    };
    let (drains, gates, sources) = (named("D"), named("G"), named("S"));
    if gates.len() != 1 || drains.len() + 1 + sources.len() != pins.len() {
        return None;
    }
    let id = |pins: &[&PinDef]| pins.first().map(|pin| pin.id.clone());
    let (drain, gate, source) = (id(&drains)?, id(&gates)?, id(&sources)?);
    let property = |name| symbol.property(name).unwrap_or_default();
    let is_n_channel = match property("Sim.Device") {
        "NMOS" => true,
        "PMOS" => false,
        _ => {
            let text = [
                &*symbol.name,
                &*symbol.base_name,
                property("ki_keywords"),
                property("Description"),
            ]
            .join(" ")
            .to_ascii_uppercase();
            // Junction FETs have the same pins, and depletion-mode MOSFETs another symbol.
            if !text.contains("MOS") || text.contains("JFET") || text.contains("DEPL") {
                return None;
            }
            match (is_channel(&text, 'N'), is_channel(&text, 'P')) {
                (true, false) => true,
                (false, true) => false,
                _ => return None,
            }
        }
    };
    Some(if is_n_channel {
        SchematicSymbolDef::Nmos {
            drain,
            gate,
            source,
        }
    } else {
        SchematicSymbolDef::Pmos {
            drain,
            gate,
            source,
        }
    })
}

/// Whether `text`, in upper case, has a word like `NMOS`, `N-MOSFET` or `N-CHANNEL` for the `polarity` `N`.
/// `SIPMOS` is a brand.
fn is_channel(text: &str, polarity: char) -> bool {
    text.match_indices(polarity).any(|(i, _)| {
        let rest = &text[i + 1..];
        let rest = rest.strip_prefix(['-', ' ']).unwrap_or(rest);
        !text[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
            && (rest.starts_with("MOS") || rest.starts_with("CH"))
    })
}

/// Whether `element` is a diode with the pin `anode` on its anode. The nodes of a library read later are in
/// the order given, with their ports.
fn is_diode_from(element: &ElementDef, anode: &str) -> bool {
    let anode_first = element.nodes.first().is_some_and(|node| node == anode);
    let port = element.port_of(anode, str::to_string);
    element.device == 'D'
        && port.map_or(anode_first, |port| {
            port.eq_ignore_ascii_case("A") || port == "1"
        })
}

/// Whether `symbol` is a DIAC, which has no anode and no cathode, though KiCad names its pins so.
fn is_diac(symbol: &Symbol) -> bool {
    let keywords = symbol.property("ki_keywords").unwrap_or_default();
    keywords.contains("DIAC")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        sim::Args,
        spice_lib::Dialect,
        symbol::{ElectricalType, SymbolLib},
        test_util::strings,
    };

    /// The drawing symbol of the symbol `name` of a library `library` with `symbols`.
    fn drawn(
        library: &str,
        symbols: &str,
        name: &str,
        spice: &SpiceDef,
    ) -> Option<SchematicSymbolDef> {
        let text = format!("(kicad_symbol_lib {symbols})");
        let symbol = SymbolLib::parse(&text).unwrap().symbol(name).unwrap();
        let pins: Vec<PinDef> = (symbol.pins.iter())
            .map(|pin| PinDef {
                id: pin.number.clone(),
                pad: pin.number.clone(),
                symbol_pin: None,
                name: pin.name.clone(),
                electrical_type: ElectricalType::Passive,
                symbol_type: None,
                unit: pin.unit,
            })
            .collect();
        let id = LibId::new(library, name).unwrap();
        schematic_symbol(&id, &symbol, &pins, spice)
    }

    /// A symbol `name` with `pins` from the pad 1 and `properties`.
    fn symbol(name: &str, pins: &[&str], properties: &[(&str, &str)]) -> String {
        let properties: String = (properties.iter())
            .map(|(name, value)| format!("(property {name:?} {value:?})"))
            .collect();
        let pins: String = (pins.iter().enumerate())
            .map(|(i, pin)| {
                let number = i + 1;
                format!("(pin passive line (at {i} 0 0) (name {pin:?}) (number \"{number}\"))")
            })
            .collect();
        format!("(symbol {name:?} {properties} (symbol \"{name}_1_1\" {pins}))")
    }

    fn element(device: char, nodes: &[&str]) -> SpiceDef {
        SpiceDef::Elements(Elements {
            elements: vec![ElementDef {
                device,
                suffix: String::new(),
                nodes: strings(nodes),
                args: Args::Fixed("M".into()),
                models: Vec::new(),
                dialect: Dialect::Ngspice,
                info: None,
            }],
            unused_pins: Vec::new(),
            ignored_pins: Vec::new(),
        })
    }

    fn diode() -> Option<SchematicSymbolDef> {
        let (anode, cathode) = ("2".into(), "1".into());
        Some(SchematicSymbolDef::Diode { anode, cathode })
    }

    fn schottky() -> Option<SchematicSymbolDef> {
        let (anode, cathode) = ("2".into(), "1".into());
        Some(SchematicSymbolDef::Schottky { anode, cathode })
    }

    #[test]
    fn test_diodes() {
        let none = SpiceDef::Unsupported;
        let of = |library, properties: &[(&str, &str)]| {
            drawn(library, &symbol("X1", &["K", "A"], properties), "X1", &none)
        };
        // By the library or `Sim.Device`.
        assert_eq!(of("Diode", &[]), diode());
        assert_eq!(of("My_Parts", &[("Sim.Device", "D")]), diode());
        assert_eq!(of("Sensor_Optical", &[]), None);
        assert_eq!(of("Diode", &[("ki_keywords", "AC diode DIAC")]), None);
        for name in ["ki_keywords", "Description"] {
            assert_eq!(of("Diode", &[(name, "a Schottky diode")]), schottky());
        }
        // Not a diode by its pins.
        for pins in [&["A1", "A2"][..], &["K", "A", "A"]] {
            assert_eq!(drawn("Diode", &symbol("X1", pins, &[]), "X1", &none), None);
        }
        // Told by its name in the netlist.
        for name in ["LED_X", "D_Schottky_X"] {
            let symbols = symbol(name, &["K", "A"], &[]);
            assert_eq!(drawn("Diode", &symbols, name, &none), None);
        }
    }

    /// A Schottky diode is drawn as one also if it is simulated as a diode; a part simulated as another
    /// element that has a symbol, or as a diode the other way round, is drawn as the element.
    #[test]
    fn test_simulated_diodes() {
        let symbols = symbol("X1", &["K", "A"], &[("ki_keywords", "Schottky")]);
        let of = |spice| drawn("Diode", &symbols, "X1", &spice);
        assert_eq!(of(element('D', &["2", "1"])), schottky());
        let plain = symbol("X1", &["K", "A"], &[]);
        let simulated = element('D', &["2", "1"]);
        assert_eq!(drawn("Lib", &plain, "X1", &simulated), diode());
        assert_eq!(of(element('D', &["1", "2"])), None);
        assert_eq!(of(element('V', &["2", "1"])), None);
        assert_eq!(of(element('X', &["1", "2"])), schottky());
    }

    /// The polarity and the pins of a MOSFET, by what its library says; the first of several pads.
    #[test]
    fn test_mosfets() {
        let of = |pins: &[&str], properties: &[(&str, &str)]| {
            let drawn = drawn(
                "Lib",
                &symbol("X1", pins, properties),
                "X1",
                &SpiceDef::Unsupported,
            );
            match drawn? {
                SchematicSymbolDef::Nmos {
                    drain,
                    gate,
                    source,
                } => Some(format!("N {drain}{gate}{source}")),
                SchematicSymbolDef::Pmos {
                    drain,
                    gate,
                    source,
                } => Some(format!("P {drain}{gate}{source}")),
                other => panic!("{other:?}"),
            }
        };
        let n = Some("N 312".to_string());
        let p = Some("P 312".to_string());
        let gsd = ["G", "S", "D"];
        let described = |text| of(&gsd, &[("Description", text)]);
        assert_eq!(of(&gsd, &[("Sim.Device", "NMOS")]), n);
        assert_eq!(of(&gsd, &[("Sim.Device", "PMOS")]), p);
        assert_eq!(of(&gsd, &[("ki_keywords", "N-Channel MOSFET")]), n);
        assert_eq!(described("SIPMOS Transistor, N-Channel MOSFET"), n);
        assert_eq!(described("HexFET P-MOS Power MOSFET"), p);
        for text in [
            "",
            "N-Channel JFET, not a MOSFET",
            "N-Channel FET",
            "Depletion-mode N-channel MOSFET",
            "N-channel and P-channel MOSFET",
            "a MOSFET",
        ] {
            assert_eq!(described(text), None, "{text}");
        }
        let nmos = [("Description", "NMOS")];
        let power = of(&["S", "S", "S", "G", "D"], &nmos);
        assert_eq!(power, Some("N 541".to_string()));
        for pins in [
            &["G", "S"][..],
            &["G", "S", "D", "B"],
            &["G", "S", "D", "G"],
        ] {
            assert_eq!(of(pins, &nmos), None);
        }
    }

    #[test]
    fn test_transistors() {
        let of = |base: &str, properties: &[(&str, &str)]| {
            let symbols = symbol(base, &["C", "B", "E"], properties)
                + &format!("(symbol \"BC1\" (extends {base:?}))");
            drawn("Lib", &symbols, "BC1", &SpiceDef::Unsupported)
        };
        let (collector, base, emitter) = ("1".to_string(), "2".to_string(), "3".to_string());
        let npn = Some(SchematicSymbolDef::Npn {
            collector: collector.clone(),
            base: base.clone(),
            emitter: emitter.clone(),
        });
        let pnp = Some(SchematicSymbolDef::Pnp {
            collector,
            base,
            emitter,
        });
        assert_eq!(of("Q_NPN_CBE", &[]), npn);
        assert_eq!(of("Q_PNP_CBE", &[]), pnp);
        assert_eq!(of("BC0", &[("Sim.Device", "NPN")]), npn);
        assert_eq!(of("BC0", &[("Sim.Device", "PNP")]), pnp);
        assert_eq!(of("Q_NPN_PNP", &[]), None);
        assert_eq!(of("BC0", &[]), None);
        // Told by its name in the netlist, and a dual transistor.
        let none = SpiceDef::Unsupported;
        let symbols = symbol("Q_NPN_CBE", &["C", "B", "E"], &[]);
        assert_eq!(drawn("Lib", &symbols, "Q_NPN_CBE", &none), None);
        let symbols = symbol("Q_NPN_X", &["C", "B", "E", "C", "B", "E"], &[])
            + "(symbol \"BC1\" (extends \"Q_NPN_X\"))";
        assert_eq!(drawn("Lib", &symbols, "BC1", &none), None);
    }
}
