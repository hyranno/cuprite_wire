//! The structs with a field for each pin of a part, and of its units: what
//! `CircuitBuilder::instantiate_part` returns for it.

use std::collections::BTreeSet;

use cuprite_wire_kicad_lib::part::{PartDef, PinDef, UnitDef};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};

use crate::{input::Header, list};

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
