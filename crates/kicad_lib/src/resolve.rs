//! Locating library files, reading them with a cache, and recording what was read so that
//! the macro can make the compiler track it.

use std::{
    any::TypeId,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

use cuprite_wire_ibis::IbisFile;

use crate::{
    Error,
    deferred::{
        DeferredLibrary, ExternalLibrary, MODELS_DIR_ENV, Unavailable, default_models_dir,
        sha256_hex,
    },
    footprint::Footprint,
    spice_lib::{self, SpiceLib},
    symbol::SymbolLib,
    text_var,
};

/// The environment variables naming the library directories, in the order they are looked up
/// (the variables of KiCad 10, then of KiCad 9).
pub const SYMBOL_DIR_ENVS: [&str; 2] = ["KICAD10_SYMBOL_DIR", "KICAD9_SYMBOL_DIR"];
pub const FOOTPRINT_DIR_ENVS: [&str; 2] = ["KICAD10_FOOTPRINT_DIR", "KICAD9_FOOTPRINT_DIR"];
pub const DEFAULT_SYMBOL_DIR: &str = "/usr/share/kicad/symbols";
pub const DEFAULT_FOOTPRINT_DIR: &str = "/usr/share/kicad/footprints";

/// Looks up an environment variable (replaced in tests).
type EnvLookup = dyn Fn(&str) -> Option<String>;

/// Where libraries are looked up, and what has been read.
pub struct Resolver {
    /// Base of relative paths (the crate using the macro).
    pub manifest_dir: PathBuf,
    /// Overrides of the symbol / footprint directories (relative to `manifest_dir`).
    pub symbol_dir: Option<PathBuf>,
    pub footprint_dir: Option<PathBuf>,
    /// Base of relative `Sim.Library` paths (relative to `manifest_dir`).
    pub sim_library_dir: Option<PathBuf>,
    env: Box<EnvLookup>,
    /// Files read, for rebuild tracking.
    pub files: Vec<PathBuf>,
    /// Environment variables consulted, for rebuild tracking.
    pub env_vars: Vec<String>,
}

impl Resolver {
    pub fn new(
        manifest_dir: impl Into<PathBuf>,
        env: impl Fn(&str) -> Option<String> + 'static,
    ) -> Self {
        Resolver {
            manifest_dir: manifest_dir.into(),
            symbol_dir: None,
            footprint_dir: None,
            sim_library_dir: None,
            env: Box::new(env),
            files: Vec::new(),
            env_vars: Vec::new(),
        }
    }

    /// Whether the environment variable `name` is set, and not to `0`.
    pub(crate) fn flag(&mut self, name: &str) -> bool {
        self.var(name).is_some_and(|value| value != "0")
    }

    fn var(&mut self, name: &str) -> Option<String> {
        if !self.env_vars.iter().any(|v| v == name) {
            self.env_vars.push(name.to_string());
        }
        (self.env)(name).filter(|value| !value.is_empty())
    }

    /// The overridden directory, else the first variable set, else `default`. Relative paths are
    /// relative to the crate, as for the other paths (rustc runs elsewhere, and `include_bytes!`
    /// of the tracking resolves them against the source file).
    fn dir(&mut self, overridden: Option<PathBuf>, envs: &[&str], default: &str) -> PathBuf {
        let dir = match overridden {
            Some(dir) => dir,
            None => envs
                .iter()
                .find_map(|env| self.var(env))
                .map_or_else(|| PathBuf::from(default), PathBuf::from),
        };
        self.manifest_dir.join(dir)
    }

    pub fn symbol_dir(&mut self) -> PathBuf {
        self.dir(
            self.symbol_dir.clone(),
            &SYMBOL_DIR_ENVS,
            DEFAULT_SYMBOL_DIR,
        )
    }

    pub fn footprint_dir(&mut self) -> PathBuf {
        self.dir(
            self.footprint_dir.clone(),
            &FOOTPRINT_DIR_ENVS,
            DEFAULT_FOOTPRINT_DIR,
        )
    }

    /// Reads the symbol library `library` from [`Self::symbol_dir`].
    ///
    /// # Errors
    ///
    /// If the file is not found, cannot be read or is not a symbol library.
    pub fn symbol_lib(&mut self, library: &str) -> Result<Arc<SymbolLib>, Error> {
        let path = self.symbol_dir().join(format!("{library}.kicad_sym"));
        self.load(
            &path,
            || format!("symbol library {library:?}"),
            |bytes| SymbolLib::parse(&utf8(bytes)?),
        )
    }

    /// Reads the footprint `name` of the library `library` from [`Self::footprint_dir`].
    ///
    /// # Errors
    ///
    /// If the file is not found, cannot be read or is not a footprint.
    pub fn footprint(&mut self, library: &str, name: &str) -> Result<Arc<Footprint>, Error> {
        let path = self.footprint_path(library, name);
        self.load(
            &path,
            || format!("footprint {library}:{name}"),
            |bytes| Footprint::parse(&utf8(bytes)?),
        )
    }

    /// As [`Self::footprint`], or `None` if there is no such file.
    ///
    /// # Errors
    ///
    /// If the file cannot be read or is not a footprint.
    pub fn footprint_if_present(
        &mut self,
        library: &str,
        name: &str,
    ) -> Result<Option<Arc<Footprint>>, Error> {
        let path = self.footprint_path(library, name);
        if !self.track(&path).is_file() {
            return Ok(None);
        }
        self.footprint(library, name).map(Some)
    }

    fn footprint_path(&mut self, library: &str, name: &str) -> PathBuf {
        self.footprint_dir()
            .join(format!("{library}.pretty"))
            .join(format!("{name}.kicad_mod"))
    }

    /// Reads a SPICE library.
    ///
    /// # Errors
    ///
    /// If the file is not found, cannot be read or cannot be parsed.
    pub fn spice_lib(&mut self, path: &Path) -> Result<Arc<SpiceLib>, Error> {
        self.load(
            path,
            || "SPICE library".to_string(),
            |bytes| SpiceLib::parse(&spice_lib::decode(bytes)?),
        )
    }

    /// Reads an IBIS file. Bytes that are not UTF-8 (in the comments of some vendor files) are
    /// replaced, as `cuprite_wire::spice::ibis::read_file` does at run time.
    ///
    /// # Errors
    ///
    /// If the file is not found, cannot be read or cannot be parsed.
    pub fn ibis_file(&mut self, path: &Path) -> Result<Arc<IbisFile>, Error> {
        self.load(
            path,
            || "IBIS file".to_string(),
            |bytes| cuprite_wire_ibis::parse_bytes(&bytes).map_err(|e| Error::new(e.to_string())),
        )
    }

    /// Resolves a `Sim.Library` value: expands `${VAR}` and makes relative paths absolute.
    /// `${KIPRJMOD}`, the project directory for KiCad, is the directory relative paths are
    /// resolved against (`sim_library_dir`, or the manifest directory).
    ///
    /// # Errors
    ///
    /// If a variable in the value is not set.
    pub fn sim_library_path(&mut self, value: &str) -> Result<PathBuf, Error> {
        let base = match &self.sim_library_dir {
            Some(dir) => self.manifest_dir.join(dir),
            None => self.manifest_dir.clone(),
        };
        self.library_path(value, Some(&base))
    }

    /// Reads a text file (`what`, for the error if it does not exist).
    ///
    /// # Errors
    ///
    /// If the file is not found, cannot be read or is not UTF-8.
    pub fn text_file(&mut self, path: &Path, what: &str) -> Result<Arc<String>, Error> {
        self.load(path, || what.to_string(), utf8)
    }

    /// The path of a library that is read when the program runs. It is there, and its files are
    /// those declared if it is an [`ExternalLibrary`].
    ///
    /// # Errors
    ///
    /// If it is not there, or cannot be used.
    pub fn deferred_library(&mut self, library: &DeferredLibrary) -> Result<PathBuf, Unavailable> {
        let path = match library {
            DeferredLibrary::External(library) => return self.external_library(library),
            DeferredLibrary::Path(path) => self
                .deferred_library_path(path)
                .map_err(|e| Unavailable::Missing(e.message))?,
        };
        if path.is_relative() {
            return Err(Unavailable::Invalid(format!(
                "the path {} is not absolute",
                path.display()
            )));
        }
        if !path.is_file() {
            return Err(Unavailable::Missing(format!(
                "there is no file {}",
                path.display()
            )));
        }
        Ok(path)
    }

    /// Resolves the path of a library that is read when the program runs, as it is then: what the
    /// options of a macro give does not count, so relative paths stay relative, and `${KIPRJMOD}`
    /// is an environment variable.
    fn deferred_library_path(&mut self, value: &str) -> Result<PathBuf, Error> {
        self.library_path(value, None)
    }

    /// The path of `library` in the directory of models, with all its files compared with their
    /// hashes.
    fn external_library(&mut self, library: &ExternalLibrary) -> Result<PathBuf, Unavailable> {
        library
            .check()
            .map_err(|e| Unavailable::Invalid(e.error.message))?;
        let dir = self.models_dir()?.join(library.key());
        let (mut missing, mut changed) = (Vec::new(), Vec::new());
        for (name, expected) in library.files() {
            let path = self.track(&dir.join(name));
            if !path.is_file() {
                missing.push(name.as_str());
                continue;
            }
            let actual = cached(&path, |bytes| Ok(Sha256Hex(sha256_hex(&bytes))))
                .map_err(|e| Unavailable::Invalid(e.context(path.display()).message))?;
            if actual.0 != *expected {
                changed.push(format!(
                    "{name} has the SHA-256 {}, not {expected}",
                    actual.0
                ));
            }
        }
        let dir_shown = dir.display();
        let how = library.how_to_get();
        let command = if library.url().is_some() {
            "`cargo cuprite fetch` does both"
        } else {
            "`cargo cuprite add <file>` puts it there"
        };
        if !changed.is_empty() {
            return Err(Unavailable::Invalid(format!(
                "the files in {dir_shown} are not those declared: {}; {how}, and put it there ({command})",
                changed.join(", ")
            )));
        }
        if !missing.is_empty() {
            return Err(Unavailable::Missing(format!(
                "there is no {} in {dir_shown}; {how}, and put it there ({command})",
                missing.join(", ")
            )));
        }
        Ok(dir.join(library.entry()))
    }

    /// The directory the files of [`ExternalLibrary`]s are kept in.
    ///
    /// # Errors
    ///
    /// If it is not known, or not absolute.
    pub fn models_dir(&mut self) -> Result<PathBuf, Unavailable> {
        match self.var(MODELS_DIR_ENV).map(PathBuf::from) {
            Some(dir) if dir.is_relative() => Err(Unavailable::Invalid(format!(
                "the path {} in {MODELS_DIR_ENV} is not absolute",
                dir.display()
            ))),
            Some(dir) => Ok(dir),
            None => {
                default_models_dir(std::env::consts::OS, |name| self.var(name)).ok_or_else(|| {
                    Unavailable::Missing(format!(
                        "{MODELS_DIR_ENV} is not set, and the user has no cache directory"
                    ))
                })
            }
        }
    }

    /// `value` with its variables expanded, relative to `base`.
    fn library_path(&mut self, value: &str, base: Option<&Path>) -> Result<PathBuf, Error> {
        let expanded = text_var::expand(value, |name| {
            if is_symbol_dir_var(name) {
                let overridden = self.symbol_dir.clone().filter(|_| base.is_some());
                let dir = self.dir(overridden, &SYMBOL_DIR_ENVS, DEFAULT_SYMBOL_DIR);
                Ok(Some(dir.to_string_lossy().into_owned()))
            } else if let Some(base) = base.filter(|_| name == "KIPRJMOD") {
                Ok(Some(base.to_string_lossy().into_owned()))
            } else {
                self.var(name).map(Some).ok_or_else(|| {
                    Error::new(format!(
                        "environment variable {name} in {value:?} is not set"
                    ))
                })
            }
        })?;
        // An absolute path replaces the base.
        Ok(base.unwrap_or(Path::new("")).join(expanded))
    }

    /// Reads and parses the file (`what`, for the error if it does not exist), and tracks it.
    fn load<T: Send + Sync + 'static>(
        &mut self,
        path: &Path,
        what: impl FnOnce() -> String,
        parse: impl FnOnce(Vec<u8>) -> Result<T, Error>,
    ) -> Result<Arc<T>, Error> {
        let path = self.track(path);
        if !path.is_file() {
            return Err(Error::new(format!(
                "{} not found ({})",
                what(),
                path.display()
            )));
        }
        cached(&path, parse).map_err(|e| e.context(path.display()))
    }

    pub(crate) fn track(&mut self, path: &Path) -> PathBuf {
        let path = normalize(path);
        if !self.files.contains(&path) {
            self.files.push(path.clone());
        }
        path
    }
}

/// The SHA-256 of a file, as [`sha256_hex`] writes it.
struct Sha256Hex(String);

/// KiCad files are UTF-8.
fn utf8(bytes: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|_| Error::new("the file is not valid UTF-8"))
}

/// `KICAD<n>_SYMBOL_DIR` of any version names the symbol directory (older projects
/// and the KiCad demos use `KICAD7_SYMBOL_DIR`).
fn is_symbol_dir_var(name: &str) -> bool {
    name.strip_prefix("KICAD")
        .and_then(|rest| rest.strip_suffix("_SYMBOL_DIR"))
        .is_some_and(|version| !version.is_empty() && version.chars().all(|c| c.is_ascii_digit()))
}

/// Removes `.` components (no symlink resolution, so the path stays as the user wrote it).
fn normalize(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect()
}

type Entry = (SystemTime, u64, Arc<dyn std::any::Any + Send + Sync>);

/// Parses each file once per process and type of the result (the macro runs many times in one
/// compiler process). An entry is reused only while the file's modification time and size are
/// unchanged, since the process may outlive edits to the file (e.g. in rust-analyzer).
fn cached<T: Send + Sync + 'static>(
    path: &Path,
    parse: impl FnOnce(Vec<u8>) -> Result<T, Error>,
) -> Result<Arc<T>, Error> {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, TypeId), Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = (path.to_path_buf(), TypeId::of::<T>());
    let metadata = std::fs::metadata(path).map_err(|e| Error::new(e.to_string()))?;
    let stamp = (
        metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        metadata.len(),
    );
    if let Some((modified, len, value)) = cache.lock().unwrap().get(&key)
        && (*modified, *len) == stamp
        && let Ok(value) = value.clone().downcast::<T>()
    {
        return Ok(value);
    }
    let bytes = std::fs::read(path).map_err(|e| Error::new(e.to_string()))?;
    let value = Arc::new(parse(bytes)?);
    cache
        .lock()
        .unwrap()
        .insert(key, (stamp.0, stamp.1, value.clone()));
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sim_library_path() {
        let mut resolver = Resolver::new("/crate", |name| {
            (name == "MODELS").then(|| "/models".to_string())
        });
        assert_eq!(
            resolver
                .sim_library_path("${KICAD7_SYMBOL_DIR}/Simulation_SPICE.sp")
                .unwrap(),
            PathBuf::from("/usr/share/kicad/symbols/Simulation_SPICE.sp")
        );
        assert_eq!(
            resolver.sim_library_path("${MODELS}/d.lib").unwrap(),
            PathBuf::from("/models/d.lib")
        );
        assert_eq!(
            resolver.sim_library_path("m/d.lib").unwrap(),
            PathBuf::from("/crate/m/d.lib")
        );
        resolver.sim_library_dir = Some("spice".into());
        assert_eq!(
            resolver.sim_library_path("d.lib").unwrap(),
            PathBuf::from("/crate/spice/d.lib")
        );
        // The project directory of KiCad, not an environment variable.
        assert_eq!(
            resolver.sim_library_path("${KIPRJMOD}/d.lib").unwrap(),
            PathBuf::from("/crate/spice/d.lib")
        );
        assert!(resolver.sim_library_path("${NONE}/d.lib").is_err());
        // At run time there is no project directory, and no option of a macro.
        assert!(resolver.deferred_library_path("${KIPRJMOD}/d.lib").is_err());
        assert_eq!(
            resolver.deferred_library_path("d.lib").unwrap(),
            PathBuf::from("d.lib")
        );
        resolver.symbol_dir = Some("sym".into());
        assert_eq!(
            resolver
                .deferred_library_path("${KICAD9_SYMBOL_DIR}/d.lib")
                .unwrap(),
            PathBuf::from("/usr/share/kicad/symbols/d.lib")
        );
        assert_eq!(
            resolver.env_vars,
            [
                "KICAD10_SYMBOL_DIR",
                "KICAD9_SYMBOL_DIR",
                "MODELS",
                "NONE",
                "KIPRJMOD"
            ]
        );
    }

    #[test]
    fn test_dirs() {
        let mut resolver = Resolver::new("/crate", |_| None);
        assert_eq!(resolver.symbol_dir(), PathBuf::from(DEFAULT_SYMBOL_DIR));
        resolver.footprint_dir = Some("libs/fp".into());
        assert_eq!(resolver.footprint_dir(), PathBuf::from("/crate/libs/fp"));
        let mut resolver = Resolver::new("/crate", |name| match name {
            "KICAD9_SYMBOL_DIR" => Some("/sym9".into()),
            "KICAD10_FOOTPRINT_DIR" => Some("/fp10".into()),
            "KICAD9_FOOTPRINT_DIR" => Some("/fp9".into()),
            _ => None,
        });
        assert_eq!(resolver.symbol_dir(), PathBuf::from("/sym9"));
        assert_eq!(resolver.footprint_dir(), PathBuf::from("/fp10"));
        // A relative directory in a variable is relative to the crate.
        let mut resolver = Resolver::new("/crate", |name| {
            (name == "KICAD10_SYMBOL_DIR").then(|| "libs/sym".into())
        });
        assert_eq!(resolver.symbol_dir(), PathBuf::from("/crate/libs/sym"));
    }
}
