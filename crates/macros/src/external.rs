//! Declarations of external libraries: `external { ... }` in a macro, and `external("name")`, which
//! names one in the `Cargo.toml` of the crate.

use cuprite_wire_kicad_lib::{
    binding::{LibraryRef, ModelBinding},
    deferred::{DeferredLibrary, ExternalError, ExternalField, ExternalLibrary},
    resolve::Resolver,
};
use proc_macro2::Span;
use syn::{LitStr, braced, parse::ParseStream};
use toml::de::{DeTable, DeValue};

use crate::input::{Place, Spans, parse_keys, string_map};

const KEYS: &[(&str, ExternalField)] = &[
    ("url", ExternalField::Url),
    ("page", ExternalField::Page),
    ("files", ExternalField::Files),
    ("entry", ExternalField::Entry),
];

/// The table of `Cargo.toml` with the declarations.
const TABLE: &str = "package.metadata.cuprite_wire.models";

/// The name of a declaration in `Cargo.toml`, for the library of the model `element`.
pub struct Named {
    pub element: usize,
    pub name: LitStr,
}

/// What a declaration says, before it is checked.
#[derive(Default)]
struct Declaration {
    url: Option<String>,
    page: Option<String>,
    files: Vec<(String, String)>,
    entry: Option<String>,
}

impl Declaration {
    fn library(self) -> Result<ExternalLibrary, ExternalError> {
        let mut library = ExternalLibrary::new(self.files);
        if let Some(url) = self.url {
            library = library.with_url(url);
        }
        if let Some(page) = self.page {
            library = library.with_page(page);
        }
        if let Some(entry) = self.entry {
            library = library.with_entry(entry);
        }
        library.check()?;
        Ok(library)
    }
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
        KEYS,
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
        .and_then(|manifest| find(&manifest, &name.value()))
        .map(|library| LibraryRef::Deferred(DeferredLibrary::External(library)))
        .map_err(|message| syn::Error::new(name.span(), message))
}

/// The declaration `name`, or `name/file` for another file with the model, in the text of a
/// `Cargo.toml`.
fn find(manifest: &str, name: &str) -> Result<ExternalLibrary, String> {
    let (name, entry) = match name.split_once('/') {
        Some((name, entry)) => (name, Some(entry)),
        None => (name, None),
    };
    let manifest = DeTable::parse(manifest).map_err(|e| format!("cannot read Cargo.toml: {e}"))?;
    let mut tables = Some(manifest.get_ref());
    for key in TABLE.split('.') {
        tables = tables.and_then(|table| table.get(key)?.get_ref().as_table());
    }
    let Some(declared) = tables.and_then(|models| models.get(name)) else {
        let names: Vec<String> = (tables.into_iter().flat_map(DeTable::keys))
            .map(|name| format!("{:?}", name.get_ref()))
            .collect();
        let known = if names.is_empty() {
            String::new()
        } else {
            format!(" (it declares {})", names.join(", "))
        };
        return Err(format!(
            "Cargo.toml does not declare the model {name:?}{known}; add [{TABLE}.{name}] with `url` or \
             `page`, and `files`"
        ));
    };
    let invalid = |message: String| format!("[{TABLE}.{name}] in Cargo.toml: {message}");
    let mut declaration = read(declared.get_ref()).map_err(invalid)?;
    if let Some(entry) = entry {
        declaration.entry = Some(entry.to_string());
    }
    declaration.library().map_err(|e| invalid(e.error.message))
}

fn read(declared: &DeValue) -> Result<Declaration, String> {
    let table = declared.as_table().ok_or("expected a table")?;
    let text = |key: &str, value: &DeValue| {
        let text = value.as_str().map(str::to_string);
        text.ok_or_else(|| format!("`{key}` is not a string"))
    };
    let mut declaration = Declaration::default();
    for (key, value) in table {
        let (key, value) = (key.get_ref().as_ref(), value.get_ref());
        let Some((_, field)) = KEYS.iter().find(|(name, _)| *name == key) else {
            let names: Vec<&str> = KEYS.iter().map(|(name, _)| *name).collect();
            return Err(format!(
                "unknown key `{key}`; expected one of: {}",
                names.join(", ")
            ));
        };
        match field {
            ExternalField::Url => declaration.url = Some(text(key, value)?),
            ExternalField::Page => declaration.page = Some(text(key, value)?),
            ExternalField::Entry => declaration.entry = Some(text(key, value)?),
            ExternalField::Files => {
                let files = value
                    .as_table()
                    .ok_or("`files` is not a table (`{ \"name\" = \"SHA-256\" }`)")?;
                declaration.files = files
                    .iter()
                    .map(|(name, hash)| {
                        let name = name.get_ref();
                        let hash = text(&format!("files.{name}"), hash.get_ref())?;
                        Ok((name.to_string(), hash))
                    })
                    .collect::<Result<_, String>>()?;
            }
        }
    }
    Ok(declaration)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn manifest(declaration: &str) -> String {
        format!(
            "[package]\nname = \"parts\"\n\n[package.metadata.cuprite_wire.models.amp]\n{}",
            declaration.replace("HASH", HASH)
        )
    }

    #[test]
    fn test_find() {
        let text = manifest("page = \"https://example.com\"\nfiles = { \"a.lib\" = \"HASH\" }\n");
        assert_eq!(
            find(&text, "amp").unwrap(),
            ExternalLibrary::new([("a.lib", HASH)]).with_page("https://example.com")
        );
        // Several files: the one with the model is in the declaration, or in the name.
        let text = "url = \"https://example.com/a.zip\"\n[package.metadata.cuprite_wire.models.amp.files]\n\
             \"a.lib\" = \"HASH\"\n\"sub/b.lib\" = \"HASH\"\n";
        let files = ExternalLibrary::new([("a.lib", HASH), ("sub/b.lib", HASH)])
            .with_url("https://example.com/a.zip");
        let given = manifest(&format!("entry = \"a.lib\"\n{text}"));
        assert_eq!(
            find(&given, "amp").unwrap(),
            files.clone().with_entry("a.lib")
        );
        assert_eq!(
            find(&given, "amp/sub/b.lib").unwrap(),
            files.with_entry("sub/b.lib")
        );
        let message = find(&manifest(text), "amp").unwrap_err();
        assert!(message.contains("several files"), "{message}");
    }

    #[test]
    fn test_find_errors() {
        let error = |text: &str, name: &str| find(text, name).unwrap_err();
        let add = "add [package.metadata.cuprite_wire.models.opa] with";
        let message = error("[package]\nname = \"parts\"\n", "opa");
        assert!(
            message.starts_with("Cargo.toml does not declare the model \"opa\"; "),
            "{message}"
        );
        assert!(message.contains(add), "{message}");
        let message = error(&manifest(""), "opa");
        assert!(message.contains("(it declares \"amp\")"), "{message}");
        assert!(error("[package", "opa").starts_with("cannot read Cargo.toml"));
        for (declaration, expected) in [
            ("", "where to get the library is missing"),
            ("sha = 1", "unknown key `sha`"),
            ("url = 1", "`url` is not a string"),
            ("files = [\"a.lib\"]", "`files` is not a table"),
            ("files = { \"a.lib\" = 1 }", "`files.a.lib` is not a string"),
        ] {
            let message = error(&manifest(declaration), "amp");
            let start = "[package.metadata.cuprite_wire.models.amp] in Cargo.toml: ";
            assert!(
                message.starts_with(&format!("{start}{expected}")),
                "{message}"
            );
        }
    }
}
