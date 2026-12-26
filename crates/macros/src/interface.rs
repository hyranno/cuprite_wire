//! `#[derive(Interface)]`: the interface of a subcircuit as a struct generic over its fields.

use proc_macro2::{TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{
    Data, DeriveInput, Expr, Fields, GenericParam, Ident, Type, ext::IdentExt, spanned::Spanned,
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
    let param = type_param(input)?;
    let mut idents = Vec::new();
    let mut from_fn = Vec::new();
    let mut values = Vec::new();
    let mut names = Vec::new();
    for field in fields {
        let ident = field.ident.as_ref().expect("named field");
        let shape = Shape::of(&field.ty, param)?;
        let name = ident.unraw().to_string();
        idents.push(ident);
        from_fn.push(shape.construct(param));
        values.push(shape.values(param, &quote!(&self.#ident)));
        names.push(shape.names(param, &quote!(::std::string::String::from(#name))));
    }
    Ok(quote! {
        impl<#param> ::cuprite_wire::subcircuit::Interface<#param> for #name<#param> {
            type With<__CupriteValue> = #name<__CupriteValue>;

            fn from_fn(mut f: impl FnMut(usize) -> #param) -> Self {
                // The number of values made so far. The fields are evaluated in this order.
                let mut count = 0usize;
                let mut next = || {
                    let index = count;
                    count += 1;
                    f(index)
                };
                Self { #( #idents: #from_fn, )* }
            }

            fn values(&self) -> ::std::vec::Vec<&#param> {
                let mut values = ::std::vec::Vec::new();
                #( #values )*
                values
            }

            fn names() -> ::std::vec::Vec<::std::string::String> {
                let mut names = ::std::vec::Vec::new();
                #( #names )*
                names
            }
        }
    })
}

/// What the type of a field is made of.
enum Shape<'a> {
    /// The type parameter: one value.
    Value,
    /// An array of values, or of anything else a field can be. The arrays are taken apart here, as the
    /// trait is implemented only for those of values: an implementation for `[I; N]` with
    /// `I: Interface<T>` would overlap it.
    Array(Box<Shape<'a>>, &'a Expr),
    /// Another type with the parameter in it, which has to implement `Interface<T>`.
    Nested(&'a Type),
}

impl<'a> Shape<'a> {
    fn of(ty: &'a Type, param: &Ident) -> syn::Result<Self> {
        match ty {
            Type::Path(path) if path.qself.is_none() && path.path.is_ident(param) => {
                Ok(Shape::Value)
            }
            // `Group` is what a `$ty:ty` of a `macro_rules!` macro becomes.
            Type::Group(group) => Shape::of(&group.elem, param),
            Type::Paren(paren) => Shape::of(&paren.elem, param),
            Type::Array(array) => Ok(Shape::Array(
                Box::new(Shape::of(&array.elem, param)?),
                &array.len,
            )),
            Type::Path(_) if mentions(ty.to_token_stream(), param) => Ok(Shape::Nested(ty)),
            _ => Err(syn::Error::new(
                ty.span(),
                format!(
                    "a field of an `Interface` must have the type `{param}`, that of another \
                     interface (`Ports<{param}>`), or an array of them"
                ),
            )),
        }
    }

    /// An expression that makes the field from the values of `next()`.
    fn construct(&self, param: &Ident) -> TokenStream {
        match self {
            Shape::Value => quote!(next()),
            Shape::Array(elem, _) => {
                let elem = elem.construct(param);
                quote!(::std::array::from_fn(|_| #elem))
            }
            Shape::Nested(ty) => quote! {
                <#ty as ::cuprite_wire::subcircuit::Interface<#param>>::from_fn(|_| next())
            },
        }
    }

    /// Statements that push references to the values in `field`, a reference to the field.
    fn values(&self, param: &Ident, field: &TokenStream) -> TokenStream {
        match self {
            Shape::Value => quote!(values.push(#field);),
            Shape::Array(elem, _) => {
                let elem = elem.values(param, &quote!(elem));
                quote!(for elem in #field { #elem })
            }
            Shape::Nested(ty) => quote! {
                values.extend(
                    <#ty as ::cuprite_wire::subcircuit::Interface<#param>>::values(#field),
                );
            },
        }
    }

    /// Statements that push the names of the values in the field named by the expression `name`.
    fn names(&self, param: &Ident, name: &TokenStream) -> TokenStream {
        match self {
            Shape::Value => quote!(names.push(#name);),
            Shape::Array(elem, len) => {
                let elem = elem.names(param, &quote!(::std::format!("{name}.{index}")));
                quote! {{
                    let name = #name;
                    let len: usize = #len;
                    for index in 0..len { #elem }
                }}
            }
            Shape::Nested(ty) => quote! {{
                let name = #name;
                for inner in <#ty as ::cuprite_wire::subcircuit::Interface<#param>>::names() {
                    names.push(::std::format!("{name}.{inner}"));
                }
            }},
        }
    }
}

/// Whether the identifier `param` is anywhere in `tokens`.
fn mentions(tokens: TokenStream, param: &Ident) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == *param,
        TokenTree::Group(group) => mentions(group.stream(), param),
        _ => false,
    })
}

/// The one type parameter, without bounds (a default such as `T = Node` is allowed).
fn type_param(input: &DeriveInput) -> syn::Result<&Ident> {
    let generics = &input.generics;
    let mut params = generics.params.iter();
    match (params.next(), params.next()) {
        (Some(GenericParam::Type(param)), None)
            if param.bounds.is_empty() && generics.where_clause.is_none() =>
        {
            Ok(&param.ident)
        }
        _ => Err(syn::Error::new(
            if generics.params.is_empty() {
                input.ident.span()
            } else {
                generics.params.span()
            },
            "an `Interface` must have exactly one type parameter without bounds, \
             e.g. `struct Ports<T = Node> { input: T, output: T }`",
        )),
    }
}

fn not_supported(input: &DeriveInput) -> syn::Error {
    syn::Error::new(
        input.ident.span(),
        "`Interface` can only be derived for a struct with named fields",
    )
}
