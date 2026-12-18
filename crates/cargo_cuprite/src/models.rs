//! The models the crates of a project declare, and the directory their files are kept in.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use cuprite_wire_kicad_lib::{
    deferred::{DeferredLibrary, ExternalLibrary, Unavailable, sha256_hex},
    manifest,
    resolve::Resolver,
};

use crate::{archive, config::CargoEnv, project::Package, scan};

/// A library some crates declare, maybe several times.
#[derive(Debug)]
pub struct Model {
    /// The declarations, which differ in where to get the files.
    pub libraries: Vec<ExternalLibrary>,
    /// The names it is declared with in a `Cargo.toml`.
    pub names: Vec<String>,
    /// The crates declaring it, and where.
    pub uses: Vec<(String, Vec<String>)>,
}

impl Model {
    pub fn library(&self) -> &ExternalLibrary {
        &self.libraries[0]
    }

    /// The names and the files, for messages.
    pub fn title(&self) -> String {
        let files: Vec<&str> = (self.library().files().iter())
            .map(|(name, _)| name.as_str())
            .collect();
        let files = files.join(", ");
        if self.names.is_empty() {
            files
        } else {
            format!("{} ({files})", self.names.join(", "))
        }
    }

    /// The URLs it can be downloaded from.
    pub fn urls(&self) -> impl Iterator<Item = &str> {
        self.libraries.iter().filter_map(ExternalLibrary::url)
    }

    /// Whether `name` is its name in a `Cargo.toml`, one of its files or a crate declaring it.
    fn is_called(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
            || (self.library().files().iter()).any(|(file, _)| file == name || base(file) == name)
            || (self.uses.iter()).any(|(package, _)| package.split(' ').next() == Some(name))
    }
}

/// The file name of a path with `/`.
fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The models `packages` declare, and why some declarations cannot be read. One in a source that
/// cannot be read is left out if the `Cargo.toml` of its crate declares the same files.
pub fn collect(packages: &[Package]) -> Result<(Vec<Model>, Vec<String>), String> {
    let (mut models, mut unreadable) = (Models::default(), Vec::new());
    for package in packages {
        let shown = format!("{} {}", package.name, package.version);
        let warning = |place: &str, message: &str| format!("{shown}, {place}: {message}");
        let mut declared = Vec::new();
        for (name, library) in manifest::all(&read(&package.manifest)?)
            .map_err(|message| format!("{}: {message}", package.manifest.display()))?
        {
            let place = format!("{name} in Cargo.toml");
            match library {
                Ok(library) => {
                    declared.push(library.clone());
                    models.add(library, Some(&name), &shown, place);
                }
                Err(message) => unreadable.push(warning(&place, &message)),
            }
        }
        for file in package.files()? {
            let place = package.relative(&file);
            let found = match scan::scan(&read(&file)?) {
                Ok(found) => found,
                Err(message) => {
                    unreadable.push(warning(&place, &message));
                    continue;
                }
            };
            for found in found {
                let place = format!("{place}:{}", found.line);
                match found.library {
                    Ok(library) => models.add(library, None, &shown, place),
                    Err(unread) if unread.is_one_of(&declared) => {}
                    Err(unread) => unreadable.push(warning(&place, &unread.message)),
                }
            }
        }
    }
    Ok((models.models, unreadable))
}

fn read(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Default)]
struct Models {
    models: Vec<Model>,
    by_key: HashMap<String, usize>,
}

impl Models {
    fn add(&mut self, library: ExternalLibrary, name: Option<&str>, package: &str, place: String) {
        let index = *self.by_key.entry(library.key()).or_insert_with(|| {
            self.models.push(Model {
                libraries: Vec::new(),
                names: Vec::new(),
                uses: Vec::new(),
            });
            self.models.len() - 1
        });
        let model = &mut self.models[index];
        let source = |library: &ExternalLibrary| {
            (
                library.url().map(str::to_string),
                library.page().map(str::to_string),
            )
        };
        if !(model.libraries.iter()).any(|other| source(other) == source(&library)) {
            model.libraries.push(library);
        }
        if let Some(name) = name
            && !model.names.iter().any(|other| other == name)
        {
            model.names.push(name.to_string());
        }
        match model.uses.iter_mut().find(|(other, _)| other == package) {
            Some((_, places)) => places.push(place),
            None => model.uses.push((package.to_string(), vec![place])),
        }
    }
}

/// The models with the names given, or all of them without any.
pub fn select<'a>(models: &'a [Model], names: &[String]) -> Result<Vec<&'a Model>, String> {
    if let Some(name) = (names.iter()).find(|name| !models.iter().any(|m| m.is_called(name))) {
        return Err(format!(
            "no model, file of one or crate with one is called {name:?}; `cargo cuprite models` lists them"
        ));
    }
    let selected = models
        .iter()
        .filter(|model| names.is_empty() || names.iter().any(|name| model.is_called(name)));
    Ok(selected.collect())
}

/// Looks up an environment variable.
type EnvLookup = dyn Fn(&str) -> Option<String>;

/// The directory of models.
pub struct Store {
    env: Rc<EnvLookup>,
    dir: PathBuf,
}

/// What became of the files put into a [`Store`].
#[derive(Debug, Default)]
pub struct Placed {
    /// The paths written.
    pub written: Vec<PathBuf>,
    /// The names of the files given or in the archives given, with their SHA-256.
    pub seen: Vec<(String, String)>,
    /// Why some files of the archives cannot be read.
    pub unreadable: Vec<String>,
}

impl Store {
    /// The directory the macros and the programs find, with the variables cargo sets for them.
    pub fn new(cargo_env: CargoEnv) -> Result<Self, String> {
        Self::with_env(move |name| cargo_env.var(name, std::env::var(name).ok()))
    }

    pub fn with_env(env: impl Fn(&str) -> Option<String> + 'static) -> Result<Self, String> {
        let mut store = Store {
            env: Rc::new(env),
            dir: PathBuf::new(),
        };
        store.dir = (store.resolver().models_dir()).map_err(Unavailable::into_message)?;
        Ok(store)
    }

    fn resolver(&self) -> Resolver {
        let env = self.env.clone();
        Resolver::new("", move |name| env(name))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The directory of the files of `model`.
    pub fn dir_of(&self, model: &Model) -> PathBuf {
        self.dir.join(model.library().key())
    }

    /// Whether the files of `model` are there, as the macros and the programs see it.
    pub fn check(&self, model: &Model) -> Result<(), Unavailable> {
        let library = DeferredLibrary::External(model.library().clone());
        self.resolver().deferred_library(&library).map(|_| ())
    }

    /// Puts `bytes`, the content of the file `name`, or the files in it if it is an archive, where
    /// `models` declare files with the same content.
    pub fn place(&self, models: &[&Model], name: &str, bytes: &[u8]) -> Result<Placed, String> {
        let mut placed = Placed::default();
        let Placed { written, seen, .. } = &mut placed;
        placed.unreadable = archive::contents(name, bytes, &mut |name, bytes| {
            let hash = sha256_hex(bytes);
            for model in models {
                for (file, declared) in model.library().files() {
                    let path = self.dir_of(model).join(file);
                    if *declared == hash && !written.contains(&path) {
                        write(&path, bytes)
                            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                        written.push(path);
                    }
                }
            }
            seen.push((name.to_string(), hash));
            Ok(())
        })?;
        Ok(placed)
    }
}

impl Placed {
    /// Whether one of the files given has the name of one of `model`.
    pub fn has_name_of(&self, model: &Model) -> bool {
        let files = model.library().files();
        (self.seen.iter()).any(|(seen, _)| {
            (files.iter()).any(|(file, _)| base(seen).eq_ignore_ascii_case(base(file)))
        })
    }

    /// Why a file of `model` was not among those given: the hashes of those with its name.
    pub fn differences(&self, model: &Model) -> Vec<String> {
        let declared = model.library().files().iter();
        declared
            .filter(|(_, declared)| !self.seen.iter().any(|(_, hash)| hash == declared))
            .map(|(file, declared)| {
                let others: Vec<String> = (self.seen.iter())
                    .filter(|(name, _)| base(name).eq_ignore_ascii_case(base(file)))
                    .map(|(name, hash)| format!("{name} has {hash}"))
                    .collect();
                let found = if others.is_empty() {
                    "no file with that name is there".to_string()
                } else {
                    others.join(", ")
                };
                format!("{file} with the SHA-256 {declared} is not there ({found})")
            })
            .collect()
    }
}

/// Writes a file so that it is never there with a part of its content.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(dir)?;
    let partial = dir.join(format!(".partial-{}", std::process::id()));
    let written = std::fs::write(&partial, bytes).and_then(|()| std::fs::rename(&partial, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}
