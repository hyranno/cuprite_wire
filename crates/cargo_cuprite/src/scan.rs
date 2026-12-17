//! The declarations `library: external { ... }` in the macros of a Rust source, read without compiling
//! it.

use cuprite_wire_kicad_lib::deferred::{
    Declaration, EXTERNAL_KEYS, ExternalField, ExternalLibrary,
};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use syn::Lit;

/// A declaration in a source, or why it cannot be read.
#[derive(Debug, PartialEq)]
pub struct Found {
    pub line: usize,
    pub library: Result<ExternalLibrary, String>,
}

/// The declarations in `source`.
pub fn scan(source: &str) -> Result<Vec<Found>, String> {
    // Most files have none; reading the others takes a while.
    if !["external", "ExternalLibrary"]
        .iter()
        .any(|word| source.contains(word))
    {
        return Ok(Vec::new());
    }
    let tokens: TokenStream = source.parse().map_err(|e| format!("not Rust code: {e}"))?;
    let mut found = Vec::new();
    walk(tokens, &mut found);
    Ok(found)
}

fn walk(tokens: TokenStream, found: &mut Vec<Found>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    for (index, token) in tokens.iter().enumerate() {
        let before = |back: usize| index.checked_sub(back).map(|index| &tokens[index]);
        match token {
            TokenTree::Group(group)
                if group.delimiter() == Delimiter::Brace
                    && is_ident(before(1), "external")
                    && is_punct(before(2), ':')
                    && is_ident(before(3), "library") =>
            {
                found.push(Found {
                    line: group.span_open().start().line,
                    library: read(group),
                });
            }
            TokenTree::Group(group) => walk(group.stream(), found),
            TokenTree::Ident(ident)
                if ident == "new"
                    && is_punct(before(1), ':')
                    && is_punct(before(2), ':')
                    && is_ident(before(3), "ExternalLibrary") =>
            {
                found.push(Found {
                    line: ident.span().start().line,
                    library: Err(not_literal("an `ExternalLibrary` made by the program")),
                });
            }
            _ => {}
        }
    }
}

fn is_ident(token: Option<&TokenTree>, name: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(ident)) if ident == name)
}

fn is_punct(token: Option<&TokenTree>, char: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == char)
}

fn not_literal(what: &str) -> String {
    format!(
        "{what} cannot be read without compiling the crate; declare the library in \
         [package.metadata.cuprite_wire.models] of its Cargo.toml as well"
    )
}

/// The declaration in `{ url: "...", page: "...", files: { "name" => "SHA-256" }, entry: "name" }`.
fn read(block: &Group) -> Result<ExternalLibrary, String> {
    let mut declaration = Declaration::default();
    for item in split(block.stream()) {
        let [TokenTree::Ident(key), TokenTree::Punct(colon), value @ ..] = item.as_slice() else {
            return Err(not_literal("a part of the declaration"));
        };
        let known = EXTERNAL_KEYS.iter().find(|(name, _)| key == name);
        let (Some((name, field)), ':') = (known, colon.as_char()) else {
            return Err(format!("unknown key `{key}`"));
        };
        let text = || string(value).ok_or_else(|| not_literal(&format!("`{name}`")));
        match field {
            ExternalField::Url => declaration.url = Some(text()?),
            ExternalField::Page => declaration.page = Some(text()?),
            ExternalField::Entry => declaration.entry = Some(text()?),
            ExternalField::Files => {
                declaration.files = files(value).ok_or_else(|| not_literal("`files`"))?;
            }
        }
    }
    declaration.library().map_err(|e| e.error.message)
}

/// `{ "name" => "SHA-256", ... }`.
fn files(value: &[TokenTree]) -> Option<Vec<(String, String)>> {
    let [TokenTree::Group(group)] = value else {
        return None;
    };
    (split(group.stream()).into_iter())
        .map(|entry| match entry.as_slice() {
            [name, equal, greater, hash]
                if is_punct(Some(equal), '=') && is_punct(Some(greater), '>') =>
            {
                Some((
                    string(std::slice::from_ref(name))?,
                    string(std::slice::from_ref(hash))?,
                ))
            }
            _ => None,
        })
        .collect()
}

/// The value of a string literal.
fn string(value: &[TokenTree]) -> Option<String> {
    let [TokenTree::Literal(literal)] = value else {
        return None;
    };
    match Lit::new(literal.clone()) {
        Lit::Str(text) => Some(text.value()),
        _ => None,
    }
}

/// The tokens between the commas.
fn split(tokens: TokenStream) -> Vec<Vec<TokenTree>> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    (tokens.split(|token| is_punct(Some(token), ',')))
        .filter(|item| !item.is_empty())
        .map(<[TokenTree]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn scanned(source: &str) -> Vec<Found> {
        scan(&source.replace("HASH", HASH)).unwrap()
    }

    #[test]
    fn test_scan() {
        let found = scanned(
            r##"
//! library: external { url: "https://example.com/doc" }
mod parts {
    cuprite_wire::kicad_part! {
        /// A part.
        pub struct Amp {
            symbol: "a:b",
            sim: [{ library: external {
                url: "https://example.com/a.zip",
                page: r#"https://example.com/a"#,
                files: { "a.lib" => "HASH", "b\x2elib" => "HASH", },
                entry: "a.lib",
            }, name: "A" }, { library: external("amp") }],
        }
    }
}
// library: external {}
spice_part! { struct B { library: external { page: "http://example.com", files: { "b" => "HASH" } } } }
extern "C" { fn external(); }
"##,
        );
        let lines: Vec<usize> = found.iter().map(|found| found.line).collect();
        assert_eq!(lines, [8, 18]);
        let first = ExternalLibrary::new([("a.lib", HASH), ("b.lib", HASH)])
            .with_url("https://example.com/a.zip")
            .with_page("https://example.com/a")
            .with_entry("a.lib");
        assert_eq!(found[0].library, Ok(first));
        assert_eq!(found[1].library.as_ref().unwrap().entry(), "b");
    }

    #[test]
    fn test_unreadable() {
        for (source, expected) in [
            (
                "library: external { url: $url, files: { \"a\" => \"HASH\" } }",
                "`url` cannot be read",
            ),
            (
                "library: external { url: \"https://a.b\", files: { \"a\" => $hash } }",
                "`files` cannot be read",
            ),
            (
                "library: external { url: \"https://a.b\", files: $files }",
                "`files` cannot be read",
            ),
            (
                "library: external { $($body)* }",
                "a part of the declaration cannot be read",
            ),
            (
                "library: external { uri: \"https://a.b\" }",
                "unknown key `uri`",
            ),
            (
                "library: external { url: \"https://a.b\" }",
                "the library has no files",
            ),
            (
                "let a = ExternalLibrary::new([(\"a\", \"HASH\")]);",
                "an `ExternalLibrary` made by",
            ),
        ] {
            let found = scanned(&format!("m! {{ {source} }}"));
            let message = found[0].library.as_ref().unwrap_err();
            assert!(message.starts_with(expected), "{message}");
        }
        assert!(scan("external { ").is_err());
        assert!(
            scan("{ other").unwrap().is_empty(),
            "not read without the word"
        );
    }
}
