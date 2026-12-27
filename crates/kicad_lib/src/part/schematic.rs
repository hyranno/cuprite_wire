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
}

/// The drawing symbol of a diode with the pins `A` and `K`, or of a transistor with `B`, `C` and `E`.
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
