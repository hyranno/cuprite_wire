//! Libraries that are read when the deck is made, and may be missing until then: given by a path, or
//! declared with where they come from and what their files are ([`ExternalLibrary`]).

use std::{
    fmt::Write,
    path::{Component, Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::Error;

/// The environment variable naming the directory the files of [`ExternalLibrary`]s are kept in.
pub const MODELS_DIR_ENV: &str = "CUPRITE_WIRE_MODELS_DIR";

/// A library that is read when the deck is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeferredLibrary {
    /// A path, which may have variables (`${VAR}/...`). It must not be relative.
    Path(String),
    External(ExternalLibrary),
}

impl DeferredLibrary {
    /// The path as written into netlists: the same on every machine.
    pub fn path(&self) -> String {
        match self {
            DeferredLibrary::Path(path) => path.clone(),
            DeferredLibrary::External(library) => library.path(),
        }
    }

    pub fn external(&self) -> Option<&ExternalLibrary> {
        match self {
            DeferredLibrary::Path(_) => None,
            DeferredLibrary::External(library) => Some(library),
        }
    }

    /// Whether the path is relative whatever its variables are.
    pub fn is_relative(&self) -> bool {
        match self {
            DeferredLibrary::Path(path) => !path.starts_with("${") && Path::new(path).is_relative(),
            DeferredLibrary::External(_) => false,
        }
    }
}

/// Why a [`DeferredLibrary`] cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// It is not there.
    Missing(String),
    /// It cannot be used as it is: the path is not absolute, the declaration is wrong, or a file is
    /// another one than that declared.
    Invalid(String),
}

impl Unavailable {
    pub fn into_message(self) -> String {
        match self {
            Unavailable::Missing(message) | Unavailable::Invalid(message) => message,
        }
    }
}

/// A SPICE library that is not distributed with the part, but declared: where to get it, and its
/// files with their SHA-256, so that it is the same library for everyone.
///
/// The files are looked up in the directory of models, `$CUPRITE_WIRE_MODELS_DIR` or else the
/// cache directory of the user (`~/.cache/cuprite_wire/models` on Linux,
/// `~/Library/Caches/cuprite_wire/models` on macOS, `%LOCALAPPDATA%\cuprite_wire\models` on
/// Windows), in a subdirectory named after the files and their hashes ([`ExternalLibrary::key`]).
/// Parts declaring the same files thus share them, and different versions do not collide. Nothing is
/// downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalLibrary {
    url: Option<String>,
    page: Option<String>,
    files: Vec<(String, String)>,
    entry: Option<String>,
}

/// The part of an [`ExternalLibrary`] an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalField {
    Url,
    Page,
    Files,
    Entry,
}

/// What is wrong with the declaration of an [`ExternalLibrary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalError {
    pub field: ExternalField,
    /// The index of the file the error is about.
    pub entry: Option<usize>,
    pub error: Error,
}

/// The keys of a declaration, in a macro and in `Cargo.toml`.
pub const EXTERNAL_KEYS: &[(&str, ExternalField)] = &[
    ("url", ExternalField::Url),
    ("page", ExternalField::Page),
    ("files", ExternalField::Files),
    ("entry", ExternalField::Entry),
];

/// What a declaration of an [`ExternalLibrary`] says, before it is checked.
#[derive(Debug, Clone, Default)]
pub struct Declaration {
    pub url: Option<String>,
    pub page: Option<String>,
    pub files: Vec<(String, String)>,
    pub entry: Option<String>,
}

impl Declaration {
    /// The value of `field`, or `None` for the files, which are not a text.
    pub fn text_mut(&mut self, field: ExternalField) -> Option<&mut Option<String>> {
        match field {
            ExternalField::Url => Some(&mut self.url),
            ExternalField::Page => Some(&mut self.page),
            ExternalField::Entry => Some(&mut self.entry),
            ExternalField::Files => None,
        }
    }

    /// # Errors
    ///
    /// Those of [`ExternalLibrary::check`].
    pub fn library(self) -> Result<ExternalLibrary, ExternalError> {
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

impl ExternalLibrary {
    /// A library of `files`, each with its SHA-256 in hexadecimal digits: the library and all the
    /// files it includes. A name may have directories (`models/inner.lib`), which are those the
    /// includes need. Where to get it is needed as well ([`ExternalLibrary::with_url`],
    /// [`ExternalLibrary::with_page`]).
    pub fn new<N: Into<String>, H: AsRef<str>>(files: impl IntoIterator<Item = (N, H)>) -> Self {
        ExternalLibrary {
            url: None,
            page: None,
            files: files
                .into_iter()
                .map(|(name, hash)| (name.into(), hash.as_ref().to_ascii_lowercase()))
                .collect(),
            entry: None,
        }
    }

    /// Gives where the files, or an archive with them, can be downloaded directly (`https://`).
    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Gives the page to get the library from, or with its terms of use.
    #[must_use]
    pub fn with_page(mut self, page: impl Into<String>) -> Self {
        self.page = Some(page.into());
        self
    }

    /// Gives the file that has the model, or includes the one that does; needed if there are several.
    #[must_use]
    pub fn with_entry(mut self, entry: impl Into<String>) -> Self {
        self.entry = Some(entry.into());
        self
    }

    /// Where the library can be downloaded directly.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// The page to get the library from.
    pub fn page(&self) -> Option<&str> {
        self.page.as_deref()
    }

    /// The files with their SHA-256, in lowercase.
    pub fn files(&self) -> &[(String, String)] {
        &self.files
    }

    /// The file with the model: the one given, or the only one.
    pub fn entry(&self) -> &str {
        match (&self.entry, self.files.as_slice()) {
            (Some(entry), _) => entry,
            (None, [(name, _), ..]) => name,
            (None, []) => "",
        }
    }

    /// The directory of the files in the directory of models: a hash of the files and their hashes.
    pub fn key(&self) -> String {
        let mut files: Vec<&(String, String)> = self.files.iter().collect();
        files.sort();
        let list: String = files
            .iter()
            .map(|(name, hash)| format!("{hash}  {name}\n"))
            .collect();
        // Half of it is enough for a name, and keeps the paths short for Windows; the files
        // themselves are compared with their whole hashes.
        let mut key = sha256_hex(list.as_bytes());
        key.truncate(32);
        key
    }

    /// The path of the library, starting with the variable `CUPRITE_WIRE_MODELS_DIR`.
    pub fn path(&self) -> String {
        format!("${{{MODELS_DIR_ENV}}}/{}/{}", self.key(), self.entry())
    }

    /// Checks the declaration, not whether the files are there.
    ///
    /// # Errors
    ///
    /// If neither a URL nor a page is given or one is not valid, a file has no valid name or hash,
    /// or the file with the model is not one of the files or not given.
    pub fn check(&self) -> Result<(), ExternalError> {
        use ExternalField::{Entry, Files, Page, Url};
        let fail = |field, entry, message: String| {
            Err(ExternalError {
                field,
                entry,
                error: Error::new(message),
            })
        };
        if self.url.is_none() && self.page.is_none() {
            return fail(
                Url,
                None,
                "where to get the library is missing: give `url` (a direct download), `page`, or both"
                    .into(),
            );
        }
        if let Some(url) = &self.url
            && !is_url(url, &["https://"])
        {
            return fail(Url, None, format!("{url:?} is not an https:// URL"));
        }
        if let Some(page) = &self.page
            && !is_url(page, &["https://", "http://"])
        {
            return fail(
                Page,
                None,
                format!("{page:?} is not an https:// or http:// URL"),
            );
        }
        if self.files.is_empty() {
            return fail(Files, None, "the library has no files".into());
        }
        for (index, (name, hash)) in self.files.iter().enumerate() {
            if let Some(reason) = check_file_name(name) {
                return fail(
                    Files,
                    Some(index),
                    format!("the file name {name:?} {reason}"),
                );
            }
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return fail(
                    Files,
                    Some(index),
                    format!("{hash:?} is not a SHA-256 (64 hexadecimal digits)"),
                );
            }
            // The file systems of Windows and macOS ignore the case.
            if (self.files[..index].iter()).any(|(other, _)| other.eq_ignore_ascii_case(name)) {
                return fail(
                    Files,
                    Some(index),
                    format!("the file {name:?} is given twice"),
                );
            }
        }
        let names = || {
            let names: Vec<String> = self.files.iter().map(|(n, _)| format!("{n:?}")).collect();
            names.join(", ")
        };
        match &self.entry {
            None if self.files.len() > 1 => fail(
                Entry,
                None,
                format!(
                    "the library has several files; give the one with the model as `entry`: {}",
                    names()
                ),
            ),
            Some(entry) if !self.files.iter().any(|(name, _)| name == entry) => fail(
                Entry,
                None,
                format!("{entry:?} is not one of the files: {}", names()),
            ),
            _ => Ok(()),
        }
    }

    /// How to get the library, for messages.
    pub fn how_to_get(&self) -> String {
        match (&self.url, &self.page) {
            (Some(url), Some(page)) => format!("get it from {url} (see {page})"),
            (Some(url), None) => format!("get it from {url}"),
            (None, Some(page)) => format!("get it from the page {page}"),
            (None, None) => "where to get it is not known".into(),
        }
    }

    /// The directory of the files, from the path of the library in it.
    fn root<'a>(&self, path: &'a Path) -> &'a Path {
        let depth = Path::new(self.entry()).components().count();
        path.ancestors().nth(depth).unwrap_or(path)
    }

    /// An error if `file`, read for the library at `path`, is not one of the files: the library
    /// would not be the same for everyone.
    pub(crate) fn check_declared(&self, file: &Path, path: &Path) -> Result<(), Error> {
        let file = fold(file);
        let name = file.strip_prefix(fold(self.root(path))).ok().map(|name| {
            let parts: Vec<_> = name.iter().map(|part| part.to_string_lossy()).collect();
            parts.join("/")
        });
        let Some(name) = name else {
            return Err(Error::new(format!(
                "the library includes {}, which is outside its directory; only the files of `files` \
                 can be included",
                file.display()
            )));
        };
        if self.files.iter().any(|(declared, _)| *declared == name) {
            return Ok(());
        }
        let mut message =
            format!("the library includes {name:?}, which is not declared; add it to `files`");
        if let Ok(bytes) = std::fs::read(&file) {
            let _ = write!(message, ": {name:?} => {:?}", sha256_hex(&bytes));
        }
        Err(Error::new(message))
    }
}

fn is_url(text: &str, schemes: &[&str]) -> bool {
    schemes
        .iter()
        .find_map(|scheme| text.strip_prefix(scheme))
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        && !text.contains(|c: char| c.is_whitespace() || c.is_control() || "<>\"".contains(c))
}

/// Why `name` cannot name a file in the directory of a library on every system.
fn check_file_name(name: &str) -> Option<&'static str> {
    if name.contains('\\') {
        return Some("has a `\\`; separate directories with `/`");
    }
    if name.contains(|c: char| c.is_control() || ":*?\"<>|$".contains(c)) {
        return Some("has a character that is not allowed (one of : * ? \" < > | $)");
    }
    if name
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Some("is not a path inside the directory of the library");
    }
    None
}

/// `path` without `.`, and with `..` applied to the component before it. Links are not resolved.
fn fold(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if folded.file_name().is_some() => {
                folded.pop();
            }
            _ => folded.push(component),
        }
    }
    folded
}

/// The directory models are kept in if [`MODELS_DIR_ENV`] is not set: the cache directory of the user
/// on `os` ([`std::env::consts::OS`]). `None` if the variables it is made from are not set.
pub(crate) fn default_models_dir(
    os: &str,
    mut var: impl FnMut(&str) -> Option<String>,
) -> Option<PathBuf> {
    let cache = match os {
        "windows" => PathBuf::from(var("LOCALAPPDATA")?),
        "macos" => PathBuf::from(var("HOME")?).join("Library/Caches"),
        // A relative one is ignored, as the XDG Base Directory Specification says.
        _ => match var("XDG_CACHE_HOME").map(PathBuf::from) {
            Some(dir) if dir.is_absolute() => dir,
            _ => PathBuf::from(var("HOME")?).join(".cache"),
        },
    };
    Some(cache.join("cuprite_wire").join("models"))
}

/// The SHA-256 of `bytes` in lowercase hexadecimal digits.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn library(files: &[&str]) -> ExternalLibrary {
        ExternalLibrary::new(files.iter().map(|name| (*name, HASH)))
            .with_url("https://example.com/m.zip")
    }

    #[test]
    fn test_sha256_hex() {
        assert_eq!(sha256_hex(b"abc"), HASH);
    }

    #[test]
    fn test_key() {
        let key = library(&["a.lib", "b.lib"]).key();
        assert_eq!(key.len(), 32);
        // Neither the order of the files, the case of the hashes nor where they come from matters.
        let same = ExternalLibrary::new([("b.lib", HASH.to_uppercase()), ("a.lib", HASH.into())])
            .with_page("http://example.com")
            .with_entry("b.lib");
        assert_eq!(same.key(), key);
        assert_eq!(
            same.path(),
            format!("${{CUPRITE_WIRE_MODELS_DIR}}/{key}/b.lib")
        );
        assert_ne!(library(&["a.lib"]).key(), key);
        // The directories of everyone: changing how they are named loses the files there.
        assert_eq!(
            key,
            sha256_hex(format!("{HASH}  a.lib\n{HASH}  b.lib\n").as_bytes())[..32]
        );
    }

    #[test]
    fn test_check() {
        use ExternalField::{Entry, Files, Page, Url};
        assert!(library(&["a.lib"]).check().is_ok());
        assert!(
            library(&["a.lib", "sub/b c.lib"])
                .with_entry("a.lib")
                .check()
                .is_ok()
        );
        let error = |library: ExternalLibrary| {
            let e = library.check().unwrap_err();
            (e.field, e.entry)
        };
        assert_eq!(
            error(ExternalLibrary::new([("a.lib", HASH)])),
            (Url, None),
            "neither"
        );
        for url in ["http://example.com/a", "https://", "https:///a", "a.zip"] {
            assert_eq!(error(library(&["a.lib"]).with_url(url)), (Url, None));
        }
        assert_eq!(
            error(library(&["a.lib"]).with_page("example.com")),
            (Page, None)
        );
        assert_eq!(error(library(&[])), (Files, None));
        for name in [
            "", "/a.lib", "../a.lib", "a/../b", "a//b", "./a", "a\\b", "C:a", "${X}",
        ] {
            assert_eq!(
                error(library(&["a.lib", name])),
                (Files, Some(1)),
                "{name:?}"
            );
        }
        assert_eq!(error(library(&["a.lib", "A.LIB"])), (Files, Some(1)));
        let short = ExternalLibrary::new([("a.lib", "ba78")]).with_url("https://example.com/a");
        assert_eq!(error(short), (Files, Some(0)));
        assert_eq!(error(library(&["a.lib", "b.lib"])), (Entry, None));
        assert_eq!(
            error(library(&["a.lib"]).with_entry("b.lib")),
            (Entry, None)
        );
    }

    #[test]
    fn test_check_declared() {
        let library = library(&["sub/a.lib", "b.lib"]).with_entry("sub/a.lib");
        let path = Path::new("/models/key/sub/a.lib");
        let check = |file: &str| library.check_declared(Path::new(file), path);
        assert!(check("/models/key/sub/a.lib").is_ok());
        assert!(check("/models/key/sub/../b.lib").is_ok());
        assert!(check("/models/key/./sub/./a.lib").is_ok());
        let message = check("/models/key/sub/b.lib").unwrap_err().message;
        assert!(message.contains("includes \"sub/b.lib\""), "{message}");
        let message = check("/models/key/sub/../../b.lib").unwrap_err().message;
        assert!(message.contains("outside"), "{message}");
    }

    #[test]
    fn test_default_models_dir() {
        let dir = |os, vars: &[(&str, &str)]| {
            default_models_dir(os, |name| {
                let var = vars.iter().find(|(key, _)| *key == name);
                var.map(|(_, value)| value.to_string())
            })
        };
        let home = ("HOME", "/home/u");
        let path = |text: &str| Some(PathBuf::from(text));
        assert_eq!(
            dir("linux", &[home]),
            path("/home/u/.cache/cuprite_wire/models")
        );
        assert_eq!(
            dir("linux", &[home, ("XDG_CACHE_HOME", "cache")]),
            path("/home/u/.cache/cuprite_wire/models")
        );
        // Absolute on Windows too.
        let root = std::env::temp_dir();
        assert_eq!(
            dir("linux", &[home, ("XDG_CACHE_HOME", root.to_str().unwrap())]),
            Some(root.join("cuprite_wire").join("models"))
        );
        assert_eq!(
            dir("macos", &[home]),
            path("/home/u/Library/Caches/cuprite_wire/models")
        );
        assert_eq!(
            dir("windows", &[home, ("LOCALAPPDATA", "/local")]),
            path("/local/cuprite_wire/models")
        );
        assert_eq!(dir("linux", &[]), None);
    }
}
