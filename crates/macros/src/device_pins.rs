//! `#[derive(DevicePins)]`: the pins of a co-simulated device as a struct with a field for each.

use std::collections::HashMap;

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprLit, Field, Fields, Lit, Type, ext::IdentExt,
    spanned::Spanned,
};

pub fn derive(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => &fields.named,
            _ => return Err(not_supported(input)),
        },
        _ => return Err(not_supported(input)),
    };
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(
            input.generics.params.span(),
            "a struct of `DevicePins` cannot have generic parameters",
        ));
    }

    let (cosim, node) = (cosim(), node());
    let mut names = Names::default();
    let mut index = 0;
    let (mut node_fields, mut nodes, mut constants, mut adds) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for field in fields {
        let pin = Pin::of(field)?;
        names.add(&pin)?;
        let code = pin.code(index);
        index += pin.ids.len();
        node_fields.push(code.node_field);
        nodes.push(code.node);
        constants.push(code.constant);
        adds.push(code.add);
    }

    let vis = &input.vis;
    let nodes_name = format_ident!("{name}Nodes");
    let doc = format!(
        " The nodes of the pins of a device made from [`{name}`], as \
         `CircuitBuilder::instantiate_part` returns them. The names of the pins index it too."
    );
    Ok(quote! {
        ::cuprite_wire::__pin_nodes! {
            @struct ::cuprite_wire::circuit::PartNodes;
            #[doc = #doc]
            #vis struct #nodes_name {
                #(#node_fields)*
                /// The reference of the voltages of the pins.
                gnd: #node,
            }
        }

        impl ::cuprite_wire::circuit::PinNodes for #nodes_name {
            #[track_caller]
            fn from_nodes(nodes: ::cuprite_wire::circuit::PartNodes) -> Self {
                Self {
                    #(#nodes)*
                    gnd: nodes[#cosim::CosimDevice::GND],
                    __nodes: nodes,
                }
            }

            fn nodes(&self) -> &::cuprite_wire::circuit::PartNodes {
                &self.__nodes
            }
        }

        #[allow(dead_code)]
        impl #name {
            #(#constants)*
        }

        impl #cosim::DevicePins for #name {
            type Nodes = #nodes_name;

            #[track_caller]
            fn add_pins(self, mut device: #cosim::CosimDevice) -> #cosim::CosimDevice {
                #(#adds)*
                device
            }
        }
    })
}

fn cosim() -> TokenStream {
    quote!(::cuprite_wire::spice::cosim)
}

fn node() -> TokenStream {
    quote!(::cuprite_wire::circuit::Node)
}

/// What is generated for a field.
struct PinCode {
    /// The field of the struct of the nodes.
    node_field: TokenStream,
    /// The value of that field, from `nodes`.
    node: TokenStream,
    /// The constant with the name, or the names, of the pins.
    constant: TokenStream,
    /// The statement that adds the pins to `device`.
    add: TokenStream,
}

/// A field: a pin, or the pins of a bus.
struct Pin<'a> {
    field: &'a Field,
    ident: &'a Ident,
    /// The name of the field, without `r#`.
    text: String,
    /// The type of the characteristics of each pin.
    characteristics: &'a Type,
    is_array: bool,
    /// The names of the pins.
    ids: Vec<String>,
}

impl<'a> Pin<'a> {
    fn of(field: &'a Field) -> syn::Result<Self> {
        let ident = field.ident.as_ref().expect("named field");
        let text = ident.unraw().to_string();
        if !text.is_ascii() {
            return Err(syn::Error::new(
                ident.span(),
                "the name of a pin may only contain ASCII letters, digits and `_`",
            ));
        }
        let ty = ungrouped(&field.ty);
        let (characteristics, is_array, ids) = match ty {
            Type::Array(array) => {
                let len = length(&array.len)?;
                let ids = (0..len).map(|bit| format!("{text}{bit}")).collect();
                (ungrouped(&array.elem), true, ids)
            }
            _ => (ty, false, vec![text.clone()]),
        };
        Ok(Pin {
            field,
            ident,
            text,
            characteristics,
            is_array,
            ids,
        })
    }

    /// The code of the field, whose first pin has the `index` among those of the device.
    fn code(&self, index: usize) -> PinCode {
        if self.is_array {
            self.array_code(index)
        } else {
            self.single_code(index)
        }
    }

    fn array_code(&self, index: usize) -> PinCode {
        let (cosim, node) = (cosim(), node());
        let Pin { ident, ids, .. } = self;
        let (docs, constant, direction) = (self.docs(), self.constant(), self.direction());
        let len = ids.len();
        let indices = index..index + len;
        PinCode {
            node_field: quote!(#(#docs)* #ident: [#node; #len],),
            node: quote!(#ident: [#(nodes[#ids]),*],),
            constant: quote! {
                #(#docs)*
                pub const #constant: [#cosim::DevicePin<#direction>; #len] =
                    [#(#cosim::DevicePin::new(#ids, #indices)),*];
            },
            add: quote! {
                for (pin, id) in ::core::iter::Iterator::zip(
                    ::core::iter::IntoIterator::into_iter(self.#ident),
                    [#(#ids),*],
                ) {
                    device = #cosim::PinCharacteristics::add_to(pin, device, id);
                }
            },
        }
    }

    fn single_code(&self, index: usize) -> PinCode {
        let (cosim, node) = (cosim(), node());
        let Pin { ident, text, .. } = self;
        let (docs, constant, direction) = (self.docs(), self.constant(), self.direction());
        PinCode {
            node_field: quote!(#(#docs)* #ident: #node,),
            node: quote!(#ident: nodes[#text],),
            constant: quote! {
                #(#docs)*
                pub const #constant: #cosim::DevicePin<#direction> =
                    #cosim::DevicePin::new(#text, #index);
            },
            add: quote! {
                device = #cosim::PinCharacteristics::add_to(self.#ident, device, #text);
            },
        }
    }

    /// The name of the constant.
    fn constant(&self) -> Ident {
        Ident::new(&self.text.to_ascii_uppercase(), self.ident.span())
    }

    /// The type of the direction of each pin.
    fn direction(&self) -> TokenStream {
        let cosim = cosim();
        let characteristics = self.characteristics;
        quote!(<#characteristics as #cosim::PinCharacteristics>::Direction)
    }

    /// The documentation of the field, or what the pin is without one.
    fn docs(&self) -> Vec<TokenStream> {
        let is_doc = |attr: &&Attribute| attr.path().is_ident("doc");
        let docs: Vec<TokenStream> = (self.field.attrs.iter().filter(is_doc))
            .map(|attr| quote!(#attr))
            .collect();
        if !docs.is_empty() {
            return docs;
        }
        let doc = match (self.ids.first(), self.ids.last()) {
            (Some(first), Some(last)) if first != last => {
                format!(" The pins `{first}` to `{last}`.")
            }
            _ => format!(" The pin `{}`.", self.ids[0]),
        };
        vec![quote!(#[doc = #doc])]
    }
}

/// The names taken so far.
#[derive(Default)]
struct Names {
    /// The fields by the names of their pins in lowercase, since SPICE takes no notice of the case.
    pins: HashMap<String, String>,
    /// The fields by the names of their constants.
    constants: HashMap<String, String>,
}

impl Names {
    fn add(&mut self, pin: &Pin<'_>) -> syn::Result<()> {
        let error = |message: String| Err(syn::Error::new(pin.ident.span(), message));
        for id in &pin.ids {
            let key = id.to_ascii_lowercase();
            // As `CosimDevice` does, which cannot tell it before the program runs.
            if key == "gnd" {
                return error("every device has the pin `gnd`: leave it out".into());
            }
            if key == "ref" {
                return error(format!("the pin name `{id}` is reserved"));
            }
            if let Some(other) = self.pins.insert(key, pin.text.clone()) {
                return error(format!(
                    "the pin `{id}` is also that of the field `{other}` (upper and lower case are the \
                     same in SPICE)"
                ));
            }
        }
        let constant = pin.text.to_ascii_uppercase();
        if let Some(other) = self.constants.insert(constant.clone(), pin.text.clone()) {
            return error(format!(
                "the constant `{constant}` is also that of the field `{other}`"
            ));
        }
        Ok(())
    }
}

/// The type without the group that a `$ty:ty` of a `macro_rules!` macro is in, and parentheses.
fn ungrouped(ty: &Type) -> &Type {
    match ty {
        Type::Group(group) => ungrouped(&group.elem),
        Type::Paren(paren) => ungrouped(&paren.elem),
        _ => ty,
    }
}

fn length(len: &Expr) -> syn::Result<usize> {
    let literal = match len {
        Expr::Group(group) => return length(&group.expr),
        Expr::Lit(ExprLit {
            lit: Lit::Int(literal),
            ..
        }) => literal.base10_parse()?,
        _ => 0,
    };
    if literal == 0 {
        return Err(syn::Error::new(
            len.span(),
            "the number of the pins of a bus must be a positive literal, as it gives them their names",
        ));
    }
    Ok(literal)
}

fn not_supported(input: &DeriveInput) -> syn::Error {
    syn::Error::new(
        input.ident.span(),
        "`DevicePins` can only be derived for a struct with named fields",
    )
}
