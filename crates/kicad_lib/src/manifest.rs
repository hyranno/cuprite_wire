//! The external libraries declared in the `Cargo.toml` of a crate, for `external("name")`.

use toml::{
    Spanned,
    de::{DeTable, DeValue},
};

use crate::deferred::{Declaration, EXTERNAL_KEYS, ExternalField, ExternalLibrary};

/// The table of `Cargo.toml` with the declarations.
const TABLE: &str = "package.metadata.cuprite_wire.models";

/// The declaration `name`, or `name/file` for another file with the model, in the text of a
/// `Cargo.toml`.
///
/// # Errors
///
/// If there is none, or it is not valid.
pub fn declared(manifest: &str, name: &str) -> Result<ExternalLibrary, String> {
    let (name, entry) = match name.split_once('/') {
        Some((name, entry)) => (name, Some(entry)),
        None => (name, None),
    };
    let manifest = parse(manifest)?;
    let tables = models(&manifest);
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
    library(name, declared.get_ref(), |declaration| {
        if let Some(entry) = entry {
            declaration.entry = Some(entry.to_string());
        }
    })
}

/// All the declarations in the text of a `Cargo.toml`, with their names. One with several files needs
/// no `entry`, which `external("name/file")` may give.
///
/// # Errors
///
/// If the text is not TOML. A declaration that is not valid is an error of its own.
#[allow(clippy::type_complexity)]
pub fn all(manifest: &str) -> Result<Vec<(String, Result<ExternalLibrary, String>)>, String> {
    let manifest = parse(manifest)?;
    Ok((models(&manifest).into_iter().flatten())
        .map(|(name, declared)| {
            let name = name.get_ref().to_string();
            let library = library(&name, declared.get_ref(), |declaration| {
                if declaration.entry.is_none() {
                    declaration.entry = declaration.files.first().map(|(file, _)| file.clone());
                }
            });
            (name, library)
        })
        .collect())
}

fn parse(manifest: &str) -> Result<Spanned<DeTable<'_>>, String> {
    DeTable::parse(manifest).map_err(|e| format!("cannot read Cargo.toml: {e}"))
}

/// The table with the declarations.
fn models<'a, 'i>(manifest: &'a Spanned<DeTable<'i>>) -> Option<&'a DeTable<'i>> {
    (TABLE.split('.')).try_fold(manifest.get_ref(), |table, key| {
        table.get(key)?.get_ref().as_table()
    })
}

/// The declaration `name`, changed by `complete` before it is checked.
fn library(
    name: &str,
    declared: &DeValue,
    complete: impl FnOnce(&mut Declaration),
) -> Result<ExternalLibrary, String> {
    let invalid = |message: String| format!("[{TABLE}.{name}] in Cargo.toml: {message}");
    let mut declaration = read(declared).map_err(invalid)?;
    complete(&mut declaration);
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
        let Some((_, field)) = EXTERNAL_KEYS.iter().find(|(name, _)| *name == key) else {
            let names: Vec<&str> = EXTERNAL_KEYS.iter().map(|(name, _)| *name).collect();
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
    fn test_declared() {
        let text = manifest("page = \"https://example.com\"\nfiles = { \"a.lib\" = \"HASH\" }\n");
        assert_eq!(
            declared(&text, "amp").unwrap(),
            ExternalLibrary::new([("a.lib", HASH)]).with_page("https://example.com")
        );
        // Several files: the one with the model is in the declaration, or in the name.
        let text = "url = \"https://example.com/a.zip\"\n[package.metadata.cuprite_wire.models.amp.files]\n\
             \"a.lib\" = \"HASH\"\n\"sub/b.lib\" = \"HASH\"\n";
        let files = ExternalLibrary::new([("a.lib", HASH), ("sub/b.lib", HASH)])
            .with_url("https://example.com/a.zip");
        let given = manifest(&format!("entry = \"a.lib\"\n{text}"));
        assert_eq!(
            declared(&given, "amp").unwrap(),
            files.clone().with_entry("a.lib")
        );
        assert_eq!(
            declared(&given, "amp/sub/b.lib").unwrap(),
            files.with_entry("sub/b.lib")
        );
        let message = declared(&manifest(text), "amp").unwrap_err();
        assert!(message.contains("several files"), "{message}");
    }

    #[test]
    fn test_find_errors() {
        let error = |text: &str, name: &str| declared(text, name).unwrap_err();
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

    #[test]
    fn test_all() {
        assert!(all("[package]\nname = \"parts\"\n").unwrap().is_empty());
        assert!(all("[package").is_err());
        // Several files without `entry`, for `external("amp/b.lib")`.
        let text = manifest(
            "page = \"https://example.com\"\nfiles = { \"a.lib\" = \"HASH\", \"b.lib\" = \"HASH\" }\n\
             [package.metadata.cuprite_wire.models.bad]\nurl = 1\n",
        );
        let all = all(&text).unwrap();
        let names: Vec<&str> = all.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["amp", "bad"]);
        assert_eq!(all[0].1.as_ref().unwrap().files().len(), 2);
        assert!(all[1].1.as_ref().unwrap_err().contains("models.bad]"));
    }
}
