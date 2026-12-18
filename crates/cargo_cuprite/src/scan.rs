//! The declarations in a Rust source, read without compiling it: `library: external { ... }` in macros,
//! and `ExternalLibrary::new(...)`.

use cuprite_wire_kicad_lib::deferred::{
    Declaration, EXTERNAL_KEYS, ExternalField, ExternalLibrary,
};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use syn::Lit;

/// A declaration in a source, or why it cannot be read.
#[derive(Debug, PartialEq)]
pub struct Found {
    pub line: usize,
    pub library: Result<ExternalLibrary, Unread>,
}

/// The names of files with their SHA-256, where it can be read.
type Files = Vec<(String, Option<String>)>;

/// Why a declaration cannot be used.
#[derive(Debug, PartialEq)]
pub struct Unread {
    pub message: String,
    /// The files, if the declaration may be right and all their names can be read.
    files: Option<Files>,
}

impl Unread {
    /// What can be read is wrong.
    pub fn wrong(message: String) -> Self {
        Unread {
            message,
            files: None,
        }
    }

    /// Whether one of `libraries` has the same files, as far as they can be read.
    pub fn is_one_of(&self, libraries: &[ExternalLibrary]) -> bool {
        let Some(files) = &self.files else {
            return false;
        };
        libraries.iter().any(|library| {
            library.files().len() == files.len()
                && files.iter().all(|(name, hash)| {
                    library.files().iter().any(|(other, declared)| {
                        other == name
                            && (hash.as_ref())
                                .is_none_or(|hash| hash.eq_ignore_ascii_case(declared))
                    })
                })
        })
    }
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
                    library: read_block(group),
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
                    library: read_calls(&tokens[index + 1..]),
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

/// A SHA-256 to check a declaration with, in place of one that cannot be read.
const ANY_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A declaration of which some values may not be literals.
#[derive(Default)]
struct Reader {
    declaration: Declaration,
    files: Files,
    /// The fields that are there, or may be, but cannot be read.
    unknown: Vec<ExternalField>,
    /// What cannot be read first.
    unread: Option<String>,
}

impl Reader {
    fn unread(&mut self, what: &str) {
        self.unread.get_or_insert_with(|| what.to_string());
    }

    /// Reads `value`, the last one given for `field`.
    fn set(&mut self, field: ExternalField, value: &[TokenTree]) {
        self.unknown.retain(|other| *other != field);
        let text = string(value);
        if text.is_none() {
            self.unknown.push(field);
            self.unread(&format!("`{}`", key(field)));
        }
        match field {
            ExternalField::Url => self.declaration.url = text,
            ExternalField::Page => self.declaration.page = text,
            ExternalField::Entry => self.declaration.entry = text,
            ExternalField::Files => unreachable!("not a text"),
        }
    }

    /// Takes the files read, `None` if not all their names can be.
    fn set_files(&mut self, files: Option<Files>) {
        self.unknown.retain(|other| *other != ExternalField::Files);
        if (files.iter().flatten()).any(|(_, hash)| hash.is_none()) || files.is_none() {
            self.unread("`files`");
        }
        match files {
            Some(files) => self.files = files,
            None => self.unknown.push(ExternalField::Files),
        }
    }

    /// The declaration. Values that cannot be read are taken as valid, so that those that can be are
    /// checked in any case.
    fn finish(mut self) -> Result<ExternalLibrary, Unread> {
        use ExternalField::{Entry, Files, Page, Url};
        let unknown = |field| self.unknown.contains(&field);
        let declaration = &mut self.declaration;
        if unknown(Files) {
            declaration.files = vec![("unknown".into(), ANY_HASH.into())];
            declaration.entry = None;
        } else {
            declaration.files = (self.files.iter())
                .map(|(name, hash)| (name.clone(), hash.as_deref().unwrap_or(ANY_HASH).into()))
                .collect();
            if unknown(Entry) {
                declaration.entry = declaration.files.first().map(|(name, _)| name.clone());
            }
        }
        if declaration.url.is_none() && (unknown(Url) || unknown(Page)) {
            declaration.url = Some("https://example.com".into());
        }
        let files = (!unknown(Files)).then_some(self.files);
        let library = (self.declaration.library()).map_err(|e| Unread::wrong(e.error.message))?;
        match self.unread {
            None => Ok(library),
            Some(what) => Err(Unread {
                message: format!(
                    "{what} cannot be read without compiling the crate; declare the library in \
                     [package.metadata.cuprite_wire.models] of its Cargo.toml as well, with the same \
                     `files`"
                ),
                files,
            }),
        }
    }
}

/// The key of `field` in a declaration.
fn key(field: ExternalField) -> &'static str {
    let key = EXTERNAL_KEYS.iter().find(|(_, other)| *other == field);
    key.map_or("", |(name, _)| name)
}

/// The declaration in `{ url: "...", page: "...", files: { "name" => "SHA-256" }, entry: "name" }`.
fn read_block(block: &Group) -> Result<ExternalLibrary, Unread> {
    let mut reader = Reader::default();
    let mut given = Vec::new();
    let mut complete = true;
    for item in split(block.stream()) {
        let [TokenTree::Ident(key), TokenTree::Punct(colon), value @ ..] = item.as_slice() else {
            reader.unread("a part of the declaration");
            complete = false;
            continue;
        };
        let known = EXTERNAL_KEYS.iter().find(|(name, _)| key == name);
        let (Some((_, field)), ':') = (known, colon.as_char()) else {
            return Err(Unread::wrong(format!("unknown key `{key}`")));
        };
        given.push(*field);
        match field {
            ExternalField::Files => reader.set_files(block_files(value)),
            _ => reader.set(*field, value),
        }
    }
    if !complete {
        // What is missing may be in the part that cannot be read.
        let fields = EXTERNAL_KEYS.iter().map(|(_, field)| *field);
        (reader.unknown).extend(fields.filter(|field| !given.contains(field)));
    }
    reader.finish()
}

/// The declaration in `([("name", "SHA-256")]).with_url("...")...`, what follows
/// `ExternalLibrary::new`.
fn read_calls(tokens: &[TokenTree]) -> Result<ExternalLibrary, Unread> {
    let mut reader = Reader::default();
    let (arguments, mut rest) = match tokens {
        [TokenTree::Group(group), rest @ ..] if group.delimiter() == Delimiter::Parenthesis => {
            (Some(group), rest)
        }
        _ => (None, tokens),
    };
    reader.set_files(arguments.and_then(array_files));
    while let [
        TokenTree::Punct(dot),
        TokenTree::Ident(method),
        TokenTree::Group(argument),
        after @ ..,
    ] = rest
        && dot.as_char() == '.'
    {
        let field = match method.to_string().as_str() {
            "with_url" => ExternalField::Url,
            "with_page" => ExternalField::Page,
            "with_entry" => ExternalField::Entry,
            _ => break,
        };
        match split(argument.stream()).as_slice() {
            [value] => reader.set(field, value),
            _ => reader.set(field, &[]),
        }
        rest = after;
    }
    // What is missing may be given later, to a variable.
    let Reader {
        declaration, files, ..
    } = &reader;
    let no_source = declaration.url.is_none() && declaration.page.is_none();
    let no_entry = declaration.entry.is_none() && files.len() > 1;
    if no_source {
        reader.unknown.push(ExternalField::Url);
        reader.unread("where to get the library");
    }
    if no_entry {
        reader.unknown.push(ExternalField::Entry);
        reader.unread("the file with the model");
    }
    reader.finish()
}

/// `{ "name" => "SHA-256", ... }`.
fn block_files(value: &[TokenTree]) -> Option<Files> {
    let [TokenTree::Group(group)] = value else {
        return None;
    };
    (split(group.stream()).into_iter())
        .map(|entry| match entry.as_slice() {
            [name, equal, greater, hash @ ..]
                if is_punct(Some(equal), '=')
                    && is_punct(Some(greater), '>')
                    && !has_repetition(hash) =>
            {
                Some((string(std::slice::from_ref(name))?, string(hash)))
            }
            _ => None,
        })
        .collect()
}

/// `([("name", "SHA-256"), ...])`.
fn array_files(arguments: &Group) -> Option<Files> {
    let arguments = split(arguments.stream());
    let [argument] = arguments.as_slice() else {
        return None;
    };
    let [TokenTree::Group(array)] = argument.as_slice() else {
        return None;
    };
    if array.delimiter() != Delimiter::Bracket {
        return None;
    }
    (split(array.stream()).into_iter())
        .map(|entry| {
            let [TokenTree::Group(pair)] = entry.as_slice() else {
                return None;
            };
            match split(pair.stream()).as_slice() {
                [name, hash] => Some((string(name)?, string(hash))),
                _ => None,
            }
        })
        .collect()
}

/// Whether there is a `$(...)*` of a `macro_rules!` macro, which may stand for more entries.
fn has_repetition(tokens: &[TokenTree]) -> bool {
    (tokens.windows(2))
        .any(|pair| is_punct(pair.first(), '$') && matches!(pair[1], TokenTree::Group(_)))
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
                "library: external { url: $url, uri: \"https://a.b\" }",
                "unknown key `uri`",
            ),
            (
                "library: external { url: \"https://a.b\" }",
                "the library has no files",
            ),
            (
                "let a = ExternalLibrary::new([(\"a\", \"HASH\")]);",
                "where to get the library cannot be read",
            ),
            (
                "let a = ExternalLibrary::new(files).with_url(\"https://a.b\");",
                "`files` cannot be read",
            ),
        ] {
            let found = scanned(&format!("m! {{ {source} }}"));
            let message = &found[0].library.as_ref().unwrap_err().message;
            assert!(message.starts_with(expected), "{message}");
        }
        assert!(scan("external { ").is_err());
        assert!(
            scan("{ other").unwrap().is_empty(),
            "not read without the word"
        );
    }
}
