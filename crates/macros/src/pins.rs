//! The structs with a field for each pin of a part, and of its units: what
//! `CircuitBuilder::instantiate_part` returns for it.

use std::collections::BTreeSet;

use cuprite_wire_kicad_lib::part::{PartDef, PinDef, UnitDef};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};

use crate::{doc::list, input::Header};

/// The struct of the pins of a part, and those of its units.
pub struct PinStructs {
    /// The name of the struct of the part.
    pub name: Ident,
    pub items: TokenStream,
}

/// The structs `<part>Nodes` and, for each kind of unit, `<part>Unit<n>Nodes`, named after the first
/// unit of the kind.
pub fn structs(part: &PartDef, header: &Header, krate: &TokenStream) -> PinStructs {
    let vis = &header.vis;
    let type_name = &header.name;
    let name = format_ident!("{type_name}Nodes");
    let kinds = unit_kinds(&part.units);
    let unit_items = kinds.iter().map(|units| {
        let unit_name = unit_struct(type_name, units);
        let first = units[0] - 1;
        let fields = part.unit_fields[first].iter().map(|(field, role)| {
            let doc = role_doc(part, units, role);
            let field = field_ident(field);
            quote!(#[doc = #doc] #field: #role,)
        });
        let numbers: Vec<String> = units.iter().map(usize::to_string).collect();
        let numbers = list(&numbers);
        let doc = if units.len() == 1 {
            format!(
                " The nodes of the pins of unit {numbers} of a [`{type_name}`], by their roles."
            )
        } else {
            format!(
                " The nodes of the pins of one of the units {numbers} of a [`{type_name}`], by \
                 their roles."
            )
        };
        let roles = part.units[first].pins.iter().map(|(role, _)| role);
        let common = part.pins.iter().filter(|pin| pin.unit == 0);
        let keys = roles.chain(common.map(|pin| &pin.id));
        let without = without_field(keys, &part.unit_fields[first], "`unit_pins`");
        quote! {
            #krate::__pin_nodes! {
                @unit
                #[doc = #doc]
                #(#[doc = #without])*
                #vis struct #unit_name { #(#fields)* }
            }
        }
    });
    let fields = part.pin_fields.iter().map(|(field, id)| {
        let doc = format!(" {}.", pin_doc(part, pin_of(part, id)));
        let field = field_ident(field);
        quote!(#[doc = #doc] #field: #id,)
    });
    let units = (!part.units.is_empty()).then(|| {
        let units = (1..=part.units.len()).map(|unit| {
            let field = format_ident!("unit{unit}");
            let kind = (kinds.iter().find(|units| units.contains(&unit)))
                .expect("every unit is of a kind");
            let unit_name = unit_struct(type_name, kind);
            let doc = format!(" The pins of unit {unit} by their roles, and the common pins.");
            let unit = unit as u32;
            quote!(#[doc = #doc] #field: #unit_name = #unit,)
        });
        quote!(units { #(#units)* })
    });
    let doc = format!(
        " The nodes of the pins of a [`{type_name}`], as `CircuitBuilder::instantiate_part` returns \
         them. The pin IDs index it too."
    );
    let ids = part.pins.iter().map(|pin| &pin.id);
    let without = without_field(ids, &part.pin_fields, "`pins`");
    let items = quote! {
        #(#unit_items)*
        #krate::__pin_nodes! {
            #[doc = #doc]
            #(#[doc = #without])*
            #vis struct #name { #(#fields)* }
            #units
        }
    };
    PinStructs { name, items }
}

/// The numbers of the units (from 1) with the same roles, which have the same struct, so that they
/// can be in one array.
fn unit_kinds(units: &[UnitDef]) -> Vec<Vec<usize>> {
    let roles = |unit: &UnitDef| -> BTreeSet<String> {
        unit.pins.iter().map(|(role, _)| role.clone()).collect()
    };
    let mut kinds: Vec<Vec<usize>> = Vec::new();
    for (number, unit) in (1..).zip(units) {
        let same = kinds.iter_mut().find(|kind| {
            let first = &units[kind[0] - 1];
            first.roles_from == unit.roles_from && roles(first) == roles(unit)
        });
        match same {
            Some(kind) => kind.push(number),
            None => kinds.push(vec![number]),
        }
    }
    kinds
}

fn unit_struct(type_name: &Ident, units: &[usize]) -> Ident {
    format_ident!("{type_name}Unit{}Nodes", units[0])
}

fn pin_of<'a>(part: &'a PartDef, id: &str) -> &'a PinDef {
    (part.pins.iter().find(|pin| pin.id == id)).expect("fields and units have pins of the part")
}

/// What a pin is: its pad, its name in the symbol and its type, or its port.
fn pin_doc(part: &PartDef, pin: &PinDef) -> String {
    if part.kicad.is_none() {
        return format!("The port `{}` of the model", pin.pad);
    }
    let name = (pin.name.as_ref())
        .map(|name| format!(" `{name}`,"))
        .unwrap_or_default();
    format!("Pad {},{name} {}", pin.pad, pin.electrical_type.as_str())
}

/// The documentation of the role (or common pin) `role` of `units`.
fn role_doc(part: &PartDef, units: &[usize], role: &str) -> String {
    let docs: Vec<String> = units
        .iter()
        .filter_map(|&unit| {
            let (_, id) = (part.units[unit - 1].pins.iter()).find(|(name, _)| name == role)?;
            Some(format!("{} (unit {unit})", pin_doc(part, pin_of(part, id))))
        })
        .collect();
    if docs.is_empty() {
        format!(
            " {}, common to every unit.",
            pin_doc(part, pin_of(part, role))
        )
    } else {
        format!(" {}.", docs.join("; "))
    }
}

/// The paragraph about the pins of `keys` that have no field, which `option` can name.
fn without_field<'a>(
    keys: impl Iterator<Item = &'a String>,
    fields: &[(String, String)],
    option: &str,
) -> Vec<String> {
    let without: Vec<String> = keys
        .filter(|key| !fields.iter().any(|(_, with)| with == *key))
        .map(|key| format!("`{key}`"))
        .collect();
    if without.is_empty() {
        return Vec::new();
    }
    vec![
        String::new(),
        format!(
            " Pins without a field, as it cannot have their name (index with it, or give another one \
             with {option}): {}.",
            without.join(", ")
        ),
    ]
}

/// `name` as an identifier, raw (`r#in`) if it is a keyword in any edition.
fn field_ident(name: &str) -> Ident {
    const KEYWORDS: &[&str] = &[
        "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do",
        "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
        "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe",
        "unsized", "use", "virtual", "where", "while", "yield",
    ];
    if KEYWORDS.contains(&name) {
        Ident::new_raw(name, Span::call_site())
    } else {
        Ident::new(name, Span::call_site())
    }
}

#[cfg(test)]
mod tests {
    use cuprite_wire_kicad_lib::{
        part::KicadDef,
        sim::{SpiceDef, Value},
        symbol::ElectricalType,
    };
    use proc_macro2::TokenTree;

    use super::*;

    /// A pin `id` on the pad `pad`, named `name` in the symbol.
    fn pin(id: &str, pad: &str, name: Option<&str>, unit: u32) -> PinDef {
        PinDef {
            id: id.into(),
            pad: pad.into(),
            symbol_pin: None,
            name: name.map(Into::into),
            electrical_type: ElectricalType::Passive,
            symbol_type: None,
            unit,
        }
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        let owned = |&(a, b): &(&str, &str)| (a.to_string(), b.to_string());
        pairs.iter().map(owned).collect()
    }

    fn part(pins: Vec<PinDef>, pin_fields: &[(&str, &str)]) -> PartDef {
        PartDef {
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
            pins,
            internal_connections: Vec::new(),
            global_labels: Vec::new(),
            spice: SpiceDef::Unsupported,
            pin_constants: Vec::new(),
            param_constants: Vec::new(),
            pin_fields: pairs(pin_fields),
            units: Vec::new(),
            unit_fields: Vec::new(),
            schematic_symbol: None,
        }
    }

    /// The structs and fields made for `part` (named `Part`), each with the lines of its documentation.
    fn docs(part: &PartDef) -> Vec<(String, Vec<String>)> {
        let header = syn::parse_str("pub struct Part").unwrap();
        let mut docs = Vec::new();
        collect_docs(structs(part, &header, &quote!(krate)).items, &mut docs);
        docs
    }

    fn collect_docs(tokens: TokenStream, docs: &mut Vec<(String, Vec<String>)>) {
        let mut lines = Vec::new();
        for token in tokens {
            match token {
                TokenTree::Group(group) => {
                    match syn::parse2::<syn::MetaNameValue>(group.stream()) {
                        Ok(doc) if doc.path.is_ident("doc") => {
                            let value = doc.value;
                            let line: syn::LitStr = syn::parse2(quote!(#value)).unwrap();
                            lines.push(line.value());
                        }
                        _ => collect_docs(group.stream(), docs),
                    }
                }
                TokenTree::Ident(ident)
                    if !lines.is_empty() && ident != "pub" && ident != "struct" =>
                {
                    docs.push((ident.to_string(), std::mem::take(&mut lines)));
                }
                _ => {}
            }
        }
    }

    fn assert_docs(part: &PartDef, expected: &[(&str, &[&str])]) {
        let docs = docs(part);
        let docs: Vec<(&str, Vec<&str>)> = docs
            .iter()
            .map(|(item, lines)| (item.as_str(), lines.iter().map(String::as_str).collect()))
            .collect();
        let expected: Vec<(&str, Vec<&str>)> = expected
            .iter()
            .map(|&(item, lines)| (item, lines.to_vec()))
            .collect();
        assert_eq!(docs, expected);
    }

    const PART_DOC: &str = " The nodes of the pins of a [`Part`], as \
                            `CircuitBuilder::instantiate_part` returns them. The pin IDs index it too.";

    /// The field of a pin tells its pad, name and type; the pins without a field are listed.
    #[test]
    fn test_pin_docs() {
        let mut part = part(
            vec![
                pin("in", "3", Some("IN"), 0),
                pin("1", "1", None, 0),
                pin("OUT+", "2", Some("OUT+"), 0),
                pin("OUT-", "4", Some("OUT-"), 0),
            ],
            &[("in", "in"), ("p1", "1")],
        );
        part.pins[0].electrical_type = ElectricalType::PowerIn;
        assert_docs(
            &part,
            &[
                (
                    "PartNodes",
                    &[
                        PART_DOC,
                        "",
                        " Pins without a field, as it cannot have their name (index with it, or give \
                         another one with `pins`): `OUT+`, `OUT-`.",
                    ],
                ),
                ("r#in", &[" Pad 3, `IN`, power_in."]),
                ("p1", &[" Pad 1, passive."]),
            ],
        );
    }

    /// The pins of a part made from a SPICE model are ports, not pads.
    #[test]
    fn test_port_docs() {
        let mut part = part(vec![pin("out", "VOUT", None, 0)], &[("out", "out")]);
        part.kicad = None;
        assert_docs(
            &part,
            &[
                ("PartNodes", &[PART_DOC]),
                ("out", &[" The port `VOUT` of the model."]),
            ],
        );
    }

    /// Units with the same roles share a struct, whose fields tell the pin of each unit; the common
    /// pins are in every unit, and the roles without a field are listed.
    #[test]
    fn test_unit_docs() {
        let mut part = part(
            vec![
                pin("1", "1", Some("A"), 1),
                pin("2", "2", Some("+"), 1),
                pin("3", "3", Some("B"), 2),
                pin("4", "4", Some("+"), 2),
                pin("5", "5", Some("EN"), 3),
                pin("vcc", "8", Some("VCC"), 0),
            ],
            &[("vcc", "vcc")],
        );
        let unit = |pins: &[(&str, &str)], roles_from| UnitDef {
            pins: pairs(pins),
            roles_from,
        };
        part.units = vec![
            unit(&[("x", "1"), ("+", "2")], 1),
            unit(&[("x", "3"), ("+", "4")], 1),
            unit(&[("en", "5")], 3),
        ];
        let fields = pairs(&[("x", "x"), ("vcc", "vcc")]);
        part.unit_fields = vec![
            fields.clone(),
            fields,
            pairs(&[("en", "en"), ("vcc", "vcc")]),
        ];
        let vcc = " Pad 8, `VCC`, passive, common to every unit.";
        assert_docs(
            &part,
            &[
                (
                    "PartUnit1Nodes",
                    &[
                        " The nodes of the pins of one of the units 1 and 2 of a [`Part`], by their \
                         roles.",
                        "",
                        " Pins without a field, as it cannot have their name (index with it, or give \
                         another one with `unit_pins`): `+`.",
                    ],
                ),
                (
                    "x",
                    &[" Pad 1, `A`, passive (unit 1); Pad 3, `B`, passive (unit 2)."],
                ),
                ("vcc", &[vcc]),
                (
                    "PartUnit3Nodes",
                    &[" The nodes of the pins of unit 3 of a [`Part`], by their roles."],
                ),
                ("en", &[" Pad 5, `EN`, passive (unit 3)."]),
                ("vcc", &[vcc]),
                (
                    "PartNodes",
                    &[
                        PART_DOC,
                        "",
                        " Pins without a field, as it cannot have their name (index with it, or give \
                         another one with `pins`): `1`, `2`, `3`, `4`, `5`.",
                    ],
                ),
                ("vcc", &[" Pad 8, `VCC`, passive."]),
                (
                    "unit1",
                    &[" The pins of unit 1 by their roles, and the common pins."],
                ),
                (
                    "unit2",
                    &[" The pins of unit 2 by their roles, and the common pins."],
                ),
                (
                    "unit3",
                    &[" The pins of unit 3 by their roles, and the common pins."],
                ),
            ],
        );
    }

    /// Units are of one kind if they take their roles from the same unit and have all of the same ones.
    #[test]
    fn test_unit_kinds() {
        let unit = |roles: &[&str], roles_from| UnitDef {
            pins: roles
                .iter()
                .map(|role| (role.to_string(), String::new()))
                .collect(),
            roles_from,
        };
        let units = [
            unit(&["x", "y"], 1),
            unit(&["x"], 1),
            unit(&["y", "x"], 1),
            unit(&["x", "y"], 4),
        ];
        assert_eq!(unit_kinds(&units), [vec![1, 3], vec![2], vec![4]]);
    }
}
