//! Declarations of external libraries: `external { ... }` in a macro, and `external("name")`, which
//! names one in the `Cargo.toml` of the crate.

use cuprite_wire_kicad_lib::{
    binding::{LibraryRef, ModelBinding},
    deferred::{Declaration, DeferredLibrary, EXTERNAL_KEYS, ExternalField, ExternalLibrary},
    manifest,
    resolve::Resolver,
};
use proc_macro2::Span;
use syn::{LitStr, braced, parse::ParseStream};

use crate::input::{Place, Spans, parse_keys, string_map};

/// The name of a declaration in `Cargo.toml`, for the library of the model `element`.
pub struct Named {
    pub element: usize,
    pub name: LitStr,
}

/// `{ url: "...", page: "...", files: { "name" => "SHA-256" }, entry: "name" }` after the keyword
/// at `keyword`.
pub fn block(input: ParseStream, keyword: Span) -> syn::Result<ExternalLibrary> {
    let content;
    braced!(content in input);
    let mut declaration = Declaration::default();
    let mut places: Vec<(ExternalField, Place, Vec<Place>)> = Vec::new();
    parse_keys(
        &content,
        EXTERNAL_KEYS,
        &[(
            "files",
            "`files: { \"name\" => \"SHA-256\" }` is required in `external`",
        )],
        keyword,
        |field, content, span| {
            let mut entries = Vec::new();
            if let ExternalField::Files = field {
                (declaration.files, entries) = string_map(content)?;
            } else {
                let text = Some(content.parse::<LitStr>()?.value());
                match field {
                    ExternalField::Url => declaration.url = text,
                    ExternalField::Page => declaration.page = text,
                    ExternalField::Entry | ExternalField::Files => declaration.entry = text,
                }
            }
            places.push((field, span.into(), entries));
            Ok(None)
        },
        &mut Spans::default(),
    )?;
    declaration.library().map_err(|e| {
        let written = places.iter().find(|(field, ..)| *field == e.field);
        let place = written.map_or(keyword.into(), |(_, value, entries)| {
            (e.entry.and_then(|entry| entries.get(entry)))
                .copied()
                .unwrap_or(*value)
        });
        place.error(e.error.message)
    })
}

/// Gives `models` the libraries declared in `Cargo.toml`.
pub fn resolve_named(
    named: &[Named],
    models: &mut [ModelBinding],
    resolver: &mut Resolver,
) -> syn::Result<()> {
    for Named { element, name } in named {
        models[*element].library = declared(name, resolver)?;
    }
    Ok(())
}

/// The library declared as `name` in `Cargo.toml`.
pub fn declared(name: &LitStr, resolver: &mut Resolver) -> syn::Result<LibraryRef> {
    let path = resolver.manifest_dir.join("Cargo.toml");
    resolver
        .text_file(&path, "the manifest of the crate")
        .map_err(|e| e.message)
        .and_then(|manifest| manifest::declared(&manifest, &name.value()))
        .map(|library| LibraryRef::Deferred(DeferredLibrary::External(library)))
        .map_err(|message| syn::Error::new(name.span(), message))
}
