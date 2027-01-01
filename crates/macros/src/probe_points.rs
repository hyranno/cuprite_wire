//! `#[derive(ProbePoints)]`: the nets and parts of a subcircuit that tests probe, as a struct.

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::{Data, DeriveInput, Fields, spanned::Spanned};

pub fn derive(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => &fields.named,
            _ => return Err(not_supported(input)),
        },
        _ => return Err(not_supported(input)),
    };
    let (mut stand_ins, mut add_nodes) = (Vec::new(), Vec::new());
    for field in fields {
        let (ident, ty) = (&field.ident, &field.ty);
        // At the type, where the compiler then reports a field that is no point. The names are those of this
        // code, also if a `macro_rules!` macro wrote the type.
        let span = Span::call_site().located_at(ty.span());
        stand_ins.push(quote_spanned! {span=>
            #ident: <#ty as ::cuprite_wire::subcircuit::ProbePoints>::stand_ins(source)
        });
        add_nodes.push(quote_spanned! {span=>
            <#ty as ::cuprite_wire::subcircuit::ProbePoints>::add_nodes(&self.#ident, nodes);
        });
    }
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::cuprite_wire::subcircuit::ProbePoints for #name #ty_generics #where_clause {
            // The fields are evaluated in this order.
            fn stand_ins(source: &mut ::cuprite_wire::subcircuit::StandIns<'_>) -> Self {
                Self { #( #stand_ins, )* }
            }

            fn add_nodes(&self, nodes: &mut ::cuprite_wire::subcircuit::PointNodes) {
                #( #add_nodes )*
            }
        }
    })
}

fn not_supported(input: &DeriveInput) -> syn::Error {
    syn::Error::new(
        input.ident.span(),
        "`ProbePoints` can only be derived for a struct with named fields, \
         e.g. `struct Probes { fb: ProbePoint, r_out: ProbePart<Resistor0603> }`",
    )
}
