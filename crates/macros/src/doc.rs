//! The documentation of the generated parts.

use cuprite_wire_kicad_lib::{
    deferred::DeferredLibrary,
    ibis_part::IbisLibrary,
    part::{KicadDef, ParamConstant, PartDef},
    sim::{ElementDef, Elements, SpiceDef, ibis::IbisDef},
};

/// The documentation of the constant of a parameter: the models that have it, with their defaults.
pub(crate) fn param_doc(constant: &ParamConstant) -> String {
    let models: Vec<String> = (constant.models.iter())
        .map(|(model, default)| match default {
            Some(default) => format!("`{model}` (`{default}` by default)"),
            None => format!("`{model}`"),
        })
        .collect();
    format!(
        "The SPICE parameter `{}` of {}, for `PartExt::with_spice_params` and `with_param_tolerance`.",
        constant.param,
        list(&models)
    )
}

/// Documentation appended to the user's: where the part comes from, its pins and its model.
pub(crate) fn doc_lines(part: &PartDef) -> Vec<String> {
    let elements: &[ElementDef] = match &part.spice {
        SpiceDef::Elements(Elements { elements, .. }) => elements,
        _ => &[],
    };
    let doc = PartDoc {
        part,
        models: elements.iter().filter(|e| e.info.is_some()).collect(),
        ibis: match &part.spice {
            SpiceDef::Ibis(def) => Some(def.as_ref()),
            _ => None,
        },
        lines: vec![String::new()],
    };
    doc.write()
}

/// The documentation of a part, as [`doc_lines`] writes it.
struct PartDoc<'a> {
    part: &'a PartDef,
    /// The elements with a model from a library.
    models: Vec<&'a ElementDef>,
    ibis: Option<&'a IbisDef>,
    lines: Vec<String>,
}

impl PartDoc<'_> {
    fn write(mut self) -> Vec<String> {
        match &self.part.kicad {
            Some(kicad) => self.kicad(kicad),
            None => self.spice_model(),
        }
        if let Some(def) = self.ibis {
            let source = &def.source;
            let inner = source.inner();
            let (version, read) = match &def.part.library {
                IbisLibrary::File { ibis_ver, .. } => (
                    format!(" (IBIS {ibis_ver})"),
                    "The file is read again by `new`.",
                ),
                IbisLibrary::Deferred(_) => (
                    String::new(),
                    "The file is read when the SPICE netlist is made and may be missing until then.",
                ),
            };
            self.paragraph(format!(
                "IBIS model: {} of the pin `{}` of the component `{}` in `{}`{version}, \
                 simulated by `{}`. {read}",
                inner.description,
                source.pin,
                def.part.component,
                def.part.library.path(),
                inner.name,
            ));
            if let Some(sources) = def.part.library.deferred().and_then(where_to_get) {
                self.paragraph(sources);
            }
        }
        for element in self.models.clone() {
            self.model(element);
        }
        self.lines
            .into_iter()
            .map(|line| format!(" {line}"))
            .collect()
    }

    /// Adds a line after an empty one.
    fn paragraph(&mut self, line: String) {
        self.lines.push(String::new());
        self.lines.push(line);
    }

    /// The ports of the pin in the models.
    fn ports_of(&self, id: &str) -> String {
        if let Some(def) = self.ibis {
            let ports = def.source.kicad_pins();
            return def
                .nodes
                .iter()
                .position(|node| node == id)
                .map(|i| format!("`{}`", ports[i]))
                .unwrap_or_default();
        }
        let ports: Vec<String> = self
            .models
            .iter()
            .filter_map(|element| element.port_of(id, |port| format!("`{}`", escape(port))))
            .collect();
        ports.join(", ")
    }

    /// A part made from a KiCad symbol: the symbol and its pins.
    fn kicad(&mut self, kicad: &KicadDef) {
        let part = self.part;
        let footprint = kicad
            .footprint
            .as_ref()
            .map_or("no footprint".to_string(), |id| format!("footprint `{id}`"));
        self.lines.push(format!(
            "Generated from the KiCad symbol `{}` with {footprint}.",
            kicad.symbol
        ));
        if let Some(description) = &kicad.description {
            self.paragraph(format!(
                "Symbol description: {}",
                description.replace('\n', " ")
            ));
        }
        if let Some(datasheet) = &kicad.datasheet {
            self.paragraph(format!("Datasheet: <{datasheet}>"));
        }
        let port_column = !self.models.is_empty() || self.ibis.is_some();
        let role_column = !part.units.is_empty();
        self.paragraph(format!(
            "| Pin ID | Pad | Name | Type | Unit |{}{}",
            if role_column { " Role |" } else { "" },
            if port_column { " SPICE port |" } else { "" }
        ));
        self.lines.push(format!(
            "|---|---|---|---|---|{}{}",
            if role_column { "---|" } else { "" },
            if port_column { "---|" } else { "" }
        ));
        for pin in &part.pins {
            let unit = if pin.unit == 0 {
                "-".to_string()
            } else {
                pin.unit.to_string()
            };
            let role = if role_column {
                let role = part
                    .units
                    .iter()
                    .flat_map(|unit| &unit.pins)
                    .find(|(_, id)| *id == pin.id)
                    .map_or(String::new(), |(role, _)| format!("`{}`", escape(role)));
                format!(" {role} |")
            } else {
                String::new()
            };
            let port = if port_column {
                format!(" {} |", self.ports_of(&pin.id))
            } else {
                String::new()
            };
            self.lines.push(format!(
                "| `{}` | {} | {} | {} | {} |{role}{port}",
                escape(&pin.id),
                escape(&pin.pad),
                pin.name
                    .as_deref()
                    .map_or("".into(), |n| format!("`{}`", escape(n))),
                pin.electrical_type.as_str(),
                unit
            ));
        }
        self.unit_roles();
        let corrected: Vec<String> = (part.pins.iter())
            .filter_map(|pin| {
                let symbol_type = pin.symbol_type?.as_str();
                Some(format!("`{}` ({symbol_type})", escape(&pin.id)))
            })
            .collect();
        if !corrected.is_empty() {
            self.paragraph(format!(
                "Pins whose type is given by `pin_types`, with that of the symbol: {}.",
                corrected.join(", ")
            ));
        }
        let moved: Vec<String> = (part.pins.iter())
            .filter_map(|pin| {
                let number = pin.symbol_pin.as_deref()?;
                Some(format!("`{}` ({})", escape(&pin.id), escape(number)))
            })
            .collect();
        if !moved.is_empty() {
            self.paragraph(format!(
                "Pins whose pad is given by `pads`, with their number in the symbol: {}.",
                moved.join(", ")
            ));
        }
        if !part.global_labels.is_empty() {
            let labels: Vec<String> = part
                .global_labels
                .iter()
                .map(|(id, net)| format!("`{}` to `{}`", escape(id), escape(net)))
                .collect();
            self.paragraph(format!(
                "Hidden power input pins, connected to global nets as in KiCad: {}.",
                labels.join(", ")
            ));
        }
    }

    /// Which units take the roles of which, for `unit(n)` of the instantiated part.
    fn unit_roles(&mut self) {
        let units = &self.part.units;
        if units.is_empty() {
            return;
        }
        let mut sentences = Vec::new();
        for (reference, unit) in (1u32..).zip(units) {
            if unit.roles_from != reference {
                continue;
            }
            let followers: Vec<String> = (1u32..)
                .zip(units)
                .filter(|(n, u)| u.roles_from == reference && *n != reference)
                .map(|(n, _)| n.to_string())
                .collect();
            if !followers.is_empty() {
                let (noun, verb) = if followers.len() == 1 {
                    ("Unit", "has")
                } else {
                    ("Units", "have")
                };
                sentences.push(format!(
                    "{noun} {} {verb} the roles of unit {reference}, by the positions of the pins.",
                    list(&followers),
                ));
            }
        }
        let mut text =
            "The roles name the nodes of a unit (`unit1`, `PartNodes::unit`); the pins without \
                        a unit are in every unit, under their pin IDs."
                .to_string();
        for sentence in sentences {
            text.push(' ');
            text.push_str(&sentence);
        }
        self.paragraph(text);
    }

    /// A part made from a SPICE model: its pins.
    fn spice_model(&mut self) {
        self.lines.push(
            "Generated from a SPICE model, for simulation only (`kicad()` returns `None`).".into(),
        );
        self.paragraph("| Pin ID | Port |".into());
        self.lines.push("|---|---|".into());
        for pin in &self.part.pins {
            let line = format!("| `{}` | {} |", escape(&pin.id), self.ports_of(&pin.id));
            self.lines.push(line);
        }
    }

    /// A model from a library.
    fn model(&mut self, element: &ElementDef) {
        let info = element.info.as_ref().unwrap();
        let deferred = element.deferred();
        let kind = match &info.model_type {
            Some(model_type) => format!("`.model` of type `{model_type}`"),
            None if element.device != 'X' => format!("`.model` of a `{}`", info.sim_device),
            None => "`.subckt`".to_string(),
        };
        let suffix = if element.suffix.is_empty() {
            String::new()
        } else {
            format!(" (element {})", element.suffix)
        };
        self.paragraph(format!(
            "SPICE model{suffix}: {kind} `{}` in `{}`{}.",
            info.name,
            info.path.display(),
            if deferred.is_some() {
                ", which is read when the SPICE netlist is made and may be missing until then"
            } else {
                ""
            }
        ));
        if let Some(sources) = deferred.and_then(|(library, _)| where_to_get(library)) {
            self.paragraph(sources);
        }
        self.paragraph(format!(
            "Dialect: {} ({}).",
            info.dialect.as_str(),
            info.dialect_reason
        ));
        if !info.params.is_empty() {
            let params: Vec<String> = info
                .params
                .iter()
                .map(|(k, v)| format!("`{k}={v}`"))
                .collect();
            self.paragraph(format!("Parameters and defaults: {}.", params.join(", ")));
        }
    }
}

/// Where to get a library, for the documentation, if it is declared.
pub(crate) fn where_to_get(library: &DeferredLibrary) -> Option<String> {
    let library = library.external()?;
    let link = |label: &str, url: Option<&str>| url.map(|url| format!("{label} <{url}>"));
    let sources: Vec<String> = [
        link("download", library.url()),
        link("page", library.page()),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(format!("Where to get it: {}.", sources.join(", ")))
}

/// `1`, `1 and 2`, `1, 2 and 3`.
pub(crate) fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Escapes `|` in a table cell.
pub(crate) fn escape(text: &str) -> String {
    text.replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use cuprite_wire_kicad_lib::{part::PinDef, sim::Value, symbol::ElectricalType};

    use super::*;

    /// `|` in any cell of the pin table is escaped, so it does not split the cell.
    #[test]
    fn test_doc_pin_table_escapes_pipes() {
        let part = PartDef {
            kicad: Some(KicadDef {
                symbol: "lib:PART".parse().unwrap(),
                footprint: None,
                fields: Vec::new(),
                exclude_from_bom: false,
                exclude_from_board: false,
                description: None,
                datasheet: None,
                units: Vec::new(),
            }),
            ref_prefix: "U".into(),
            value: Value::Fixed("PART".into()),
            pins: vec![PinDef {
                id: "a|b".into(),
                pad: "1|2".into(),
                symbol_pin: Some("3|4".into()),
                name: Some("c|d".into()),
                electrical_type: ElectricalType::PowerIn,
                symbol_type: Some(ElectricalType::Passive),
                unit: 0,
            }],
            internal_connections: Vec::new(),
            global_labels: Vec::new(),
            spice: SpiceDef::Unsupported,
            pin_constants: Vec::new(),
            param_constants: Vec::new(),
            pin_fields: Vec::new(),
            unit_fields: Vec::new(),
            schematic_symbol: None,
            units: Vec::new(),
        };
        let lines = doc_lines(&part);
        let [.., row, _, corrected, _, moved] = lines.as_slice() else {
            panic!("{lines:?}");
        };
        assert_eq!(row, r" | `a\|b` | 1\|2 | `c\|d` | power_in | - |");
        assert_eq!(
            corrected,
            r" Pins whose type is given by `pin_types`, with that of the symbol: `a\|b` (passive)."
        );
        assert_eq!(
            moved,
            r" Pins whose pad is given by `pads`, with their number in the symbol: `a\|b` (3\|4)."
        );
    }

    /// A part with units has a column of roles, and says which units take the roles of which.
    #[test]
    fn test_doc_unit_roles() {
        use cuprite_wire_kicad_lib::part::UnitDef;
        let pin = |id: &str, unit| PinDef {
            id: id.into(),
            pad: id.into(),
            symbol_pin: None,
            name: None,
            electrical_type: ElectricalType::Passive,
            symbol_type: None,
            unit,
        };
        let unit = |pins: &[(&str, &str)], roles_from| UnitDef {
            pins: pins
                .iter()
                .map(|&(role, id)| (role.to_string(), id.to_string()))
                .collect(),
            roles_from,
        };
        let part = PartDef {
            kicad: Some(KicadDef {
                symbol: "lib:PART".parse().unwrap(),
                footprint: None,
                fields: Vec::new(),
                exclude_from_bom: false,
                exclude_from_board: false,
                description: None,
                datasheet: None,
                units: vec!["A".into(), "B".into(), "C".into(), "D".into()],
            }),
            ref_prefix: "U".into(),
            value: Value::Fixed("PART".into()),
            pins: vec![
                pin("1", 1),
                pin("2", 2),
                pin("3", 3),
                pin("4", 4),
                pin("5", 0),
            ],
            internal_connections: Vec::new(),
            global_labels: Vec::new(),
            spice: SpiceDef::Unsupported,
            pin_constants: Vec::new(),
            param_constants: Vec::new(),
            pin_fields: Vec::new(),
            unit_fields: Vec::new(),
            schematic_symbol: None,
            units: vec![
                unit(&[("x", "1")], 1),
                unit(&[("x", "2")], 1),
                unit(&[("x", "3")], 1),
                unit(&[("4", "4")], 4),
            ],
        };
        let lines = doc_lines(&part);
        let lines: Vec<&str> = lines.iter().map(|line| line.trim()).collect();
        assert_eq!(
            lines[3..],
            [
                "| Pin ID | Pad | Name | Type | Unit | Role |",
                "|---|---|---|---|---|---|",
                "| `1` | 1 |  | passive | 1 | `x` |",
                "| `2` | 2 |  | passive | 2 | `x` |",
                "| `3` | 3 |  | passive | 3 | `x` |",
                "| `4` | 4 |  | passive | 4 | `4` |",
                "| `5` | 5 |  | passive | - |  |",
                "",
                "The roles name the nodes of a unit (`unit1`, `PartNodes::unit`); the pins without a unit \
                 are in every unit, under their pin IDs. Units 2 and 3 have the roles of unit 1, \
                 by the positions of the pins.",
            ]
        );
    }
}
