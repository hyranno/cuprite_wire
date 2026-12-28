//! The footprint libraries the crates of a project declare in their `Cargo.toml`, and the copies of them
//! in the project.

use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use serde_json::Value;

use crate::{file_name, project::walk, read};

/// What a crate from outside the workspace has in `[package.metadata.cuprite_wire]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    /// The name and the version of the crate.
    pub package: String,
    /// The directory of its `Cargo.toml`.
    pub root: PathBuf,
    /// The value of `footprints`, `Null` if there is none.
    pub footprints: Value,
}

/// A footprint library of a crate.
#[derive(Debug)]
pub struct Library {
    /// The name of its directory, `<nickname>.pretty`.
    pub directory: String,
    /// The crate it is from.
    package: String,
    /// The content of its files, by their path in the directory.
    files: BTreeMap<PathBuf, Vec<u8>>,
}

/// The difference between a library and its copy: paths of files in the copy.
#[derive(Debug, Default, PartialEq)]
pub struct Differences {
    /// Those the copy does not have.
    pub missing: Vec<PathBuf>,
    /// Those with another content.
    pub changed: Vec<PathBuf>,
    /// The footprints the library does not have.
    pub extra: Vec<PathBuf>,
}

/// The libraries of the `declarations`, each once. All that is wrong with them is in the error.
pub fn collect(declarations: &[Declaration]) -> Result<Vec<Library>, String> {
    let (mut libraries, mut errors) = (Vec::<Library>::new(), Vec::new());
    for declaration in declarations {
        let paths = match paths(&declaration.footprints) {
            Ok(paths) => paths,
            Err(message) => {
                errors.push(format!("{}, Cargo.toml: {message}", declaration.package));
                continue;
            }
        };
        for path in paths {
            let library = match Library::read(declaration, path) {
                Ok(library) => library,
                Err(message) => {
                    let package = &declaration.package;
                    errors.push(format!("{package}, footprints {path:?}: {message}"));
                    continue;
                }
            };
            // Names that differ in the case are the same directory on some systems.
            let same_name =
                |other: &&Library| other.directory.eq_ignore_ascii_case(&library.directory);
            match libraries.iter().find(same_name) {
                None => libraries.push(library),
                Some(other) if other.has_content_of(&library) => {}
                Some(other) => errors.push(format!(
                    "{} and {} have different footprint libraries named {}",
                    other.package, library.package, library.directory
                )),
            }
        }
    }
    if errors.is_empty() {
        Ok(libraries)
    } else {
        Err(errors.join("\n"))
    }
}

/// The paths in the value of `footprints`.
fn paths(footprints: &Value) -> Result<Vec<&str>, String> {
    if footprints.is_null() {
        return Ok(Vec::new());
    }
    let paths = footprints.as_array().and_then(|paths| {
        let paths = paths.iter().map(Value::as_str);
        paths.collect::<Option<Vec<_>>>()
    });
    paths.ok_or_else(|| {
        "`footprints` in [package.metadata.cuprite_wire] is not a list of paths".to_string()
    })
}

impl Library {
    /// The library at `path` of the crate with the `declaration`.
    fn read(declaration: &Declaration, path: &str) -> Result<Self, String> {
        let relative = Path::new(path);
        let directory = file_name(relative);
        let nickname = directory.strip_suffix(".pretty").unwrap_or_default();
        if nickname.is_empty() || nickname.contains(['"', ':', '\\']) {
            return Err("not the path of a footprint library, `<nickname>.pretty`".into());
        }
        let outside = "the path must be in the crate, relative to its Cargo.toml";
        if !(relative.components()).all(|part| matches!(part, Component::Normal(_))) {
            return Err(outside.into());
        }
        let dir = declaration.root.join(relative);
        if !dir.is_dir() {
            return Err(format!("there is no directory {}", dir.display()));
        }
        // A link may lead out of it.
        if !canonical(&dir)?.starts_with(canonical(&declaration.root)?) {
            return Err(outside.into());
        }
        let files = files(&dir)?;
        if !files.keys().any(|path| is_footprint(path)) {
            return Err(format!("no .kicad_mod file in {}", dir.display()));
        }
        Ok(Library {
            directory,
            package: declaration.package.clone(),
            files,
        })
    }

    fn has_content_of(&self, other: &Library) -> bool {
        self.files.len() == other.files.len()
            && (self.files.iter().zip(&other.files))
                .all(|((path, a), (other, b))| path == other && is_same_text(a, b))
    }

    /// Compares the library with its copy in the directory `to`.
    pub fn compare(&self, to: &Path) -> Result<Differences, String> {
        let dir = to.join(&self.directory);
        let mut differences = Differences::default();
        for (path, content) in &self.files {
            let copy = dir.join(path);
            match std::fs::read(&copy) {
                Ok(found) if is_same_text(&found, content) => {}
                Ok(_) => differences.changed.push(copy),
                Err(e) if e.kind() == ErrorKind::NotFound => differences.missing.push(copy),
                Err(e) => return Err(format!("cannot read {}: {e}", copy.display())),
            }
        }
        if dir.is_dir() {
            walk(&dir, false, &mut |copy| {
                let path = copy.strip_prefix(&dir).unwrap_or(&copy);
                if is_footprint(path) && !self.files.contains_key(path) {
                    differences.extra.push(copy);
                }
            })?;
            differences.extra.sort();
        }
        Ok(differences)
    }

    /// Writes the files that differ into the copy in the directory `to`, and leaves the others.
    pub fn write(&self, to: &Path, differences: &Differences) -> Result<(), String> {
        let dir = to.join(&self.directory);
        for copy in differences.missing.iter().chain(&differences.changed) {
            let path = copy.strip_prefix(&dir).unwrap_or(copy);
            let parent = copy.parent().unwrap_or(&dir);
            (std::fs::create_dir_all(parent))
                .and_then(|()| std::fs::write(copy, &self.files[path]))
                .map_err(|e| format!("cannot write {}: {e}", copy.display()))?;
        }
        Ok(())
    }

    /// The line of `fp-lib-table` for the copy in the directory `to`, given relative to that of the
    /// KiCad project.
    pub fn table_line(&self, to: &str) -> String {
        let directory = &self.directory;
        let nickname = directory.strip_suffix(".pretty").unwrap_or(directory);
        // Without the version, which would be out of date in the table after an update.
        let package = self.package.split(' ').next().unwrap_or_default();
        let separator = if to.is_empty() { "" } else { "/" };
        format!(
            r#"  (lib (name "{nickname}")(type "KiCad")(uri "${{KIPRJMOD}}/{to}{separator}{directory}")(options "")(descr "From {package}"))"#
        )
    }
}

/// The content of the files in `dir`, by their path in it.
fn files(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, String> {
    let mut paths = Vec::new();
    walk(dir, false, &mut |path| paths.push(path))?;
    (paths.into_iter())
        .map(|path| {
            let content = read(&path)?;
            let relative = path.strip_prefix(dir).unwrap_or(&path);
            Ok((relative.to_path_buf(), content))
        })
        .collect()
}

fn is_footprint(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "kicad_mod")
}

/// Whether the contents are the same but for the line ends: git may change those of a copy that is
/// committed.
fn is_same_text(a: &[u8], b: &[u8]) -> bool {
    let without_returns = |text: &[u8]| -> Vec<u8> {
        (text.iter().enumerate())
            .filter(|&(i, &byte)| !(byte == b'\r' && text.get(i + 1) == Some(&b'\n')))
            .map(|(_, &byte)| byte)
            .collect()
    };
    a == b || without_returns(a) == without_returns(b)
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    (path.canonicalize()).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The directory of the KiCad project that the directory `to` is in, or else `current`; and the path
/// from there to `to`, with `/` on every system. `to` must exist.
pub fn from_kicad_project(to: &Path, current: &Path) -> Result<(PathBuf, String), String> {
    let (to, current) = (canonical(to)?, canonical(current)?);
    let project = to.ancestors().find(|dir| has_kicad_project(dir));
    let project = project.unwrap_or(&current).to_path_buf();
    let common = (project.components().zip(to.components()))
        .take_while(|(a, b)| a == b)
        .count();
    let up = project.components().skip(common).map(|_| "..".to_string());
    let down = (to.components().skip(common)).map(|c| c.as_os_str().to_string_lossy().into_owned());
    let relative = up.chain(down).collect::<Vec<_>>().join("/");
    Ok((project, relative))
}

fn has_kicad_project(dir: &Path) -> bool {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|entry| entry.path())
        .any(|path| path.extension().is_some_and(|e| e == "kicad_pro"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_util::TempDir;

    const R: &[u8] = b"(footprint \"R\"\n)\n";

    fn declaration(dir: &TempDir, package: &str, footprints: Value) -> Declaration {
        Declaration {
            package: format!("{package} 1.0.0"),
            root: dir.path().join(package),
            footprints,
        }
    }

    /// The only library of the crate `parts`, with the footprints `R` and `C`.
    fn library(dir: &TempDir) -> Library {
        dir.write("parts/libs/parts.pretty/R.kicad_mod", R);
        dir.write(
            "parts/libs/parts.pretty/C.kicad_mod",
            b"(footprint \"C\")\n",
        );
        let declared = declaration(dir, "parts", json!(["libs/parts.pretty"]));
        collect(&[declared]).unwrap().remove(0)
    }

    #[test]
    fn test_copy() {
        let dir = TempDir::new();
        let library = library(&dir);
        let to = dir.path().join("board/libs");
        let copy = |name: &str| to.join("parts.pretty").join(name);

        let differences = library.compare(&to).unwrap();
        assert_eq!(
            differences.missing,
            [copy("C.kicad_mod"), copy("R.kicad_mod")]
        );
        library.write(&to, &differences).unwrap();
        assert_eq!(std::fs::read(copy("R.kicad_mod")).unwrap(), R);
        assert_eq!(library.compare(&to).unwrap(), Differences::default());

        // Line ends do not matter, other changes do, and only footprints are reported as extra.
        std::fs::write(copy("R.kicad_mod"), b"(footprint \"R\"\r\n)\r\n").unwrap();
        std::fs::write(copy("notes.txt"), b"mine").unwrap();
        assert_eq!(library.compare(&to).unwrap(), Differences::default());
        std::fs::write(copy("R.kicad_mod"), b"(footprint \"old\")\n").unwrap();
        std::fs::write(copy("old.kicad_mod"), b"").unwrap();
        let differences = library.compare(&to).unwrap();
        let expected = Differences {
            missing: vec![],
            changed: vec![copy("R.kicad_mod")],
            extra: vec![copy("old.kicad_mod")],
        };
        assert_eq!(differences, expected);
        library.write(&to, &differences).unwrap();
        assert_eq!(std::fs::read(copy("R.kicad_mod")).unwrap(), R);
        assert!(copy("old.kicad_mod").is_file());
    }

    #[test]
    fn test_invalid_declarations() {
        let dir = TempDir::new();
        dir.write("other/o.pretty/O.kicad_mod", R);
        dir.write("parts/empty.pretty/readme.txt", b"");
        dir.write("parts/libs/R.kicad_mod", R);
        for (footprints, expected) in [
            (json!("libs/parts.pretty"), "is not a list of paths"),
            (json!([1]), "is not a list of paths"),
            (json!(["libs"]), "not the path of a footprint library"),
            (json!([".pretty"]), "not the path of a footprint library"),
            (json!(["none.pretty"]), "there is no directory"),
            (json!(["empty.pretty"]), "no .kicad_mod file in"),
            (json!(["../other/o.pretty"]), "must be in the crate"),
            (
                json!([dir.path().join("other/o.pretty").to_str().unwrap()]),
                "must be in the crate",
            ),
        ] {
            let error = collect(&[declaration(&dir, "parts", footprints)]).unwrap_err();
            assert!(error.starts_with("parts 1.0.0, "), "{error}");
            assert!(error.contains(expected), "{error}");
        }
        // All of them at once.
        let both = json!(["none.pretty", "empty.pretty"]);
        let error = collect(&[declaration(&dir, "parts", both)]).unwrap_err();
        assert_eq!(error.lines().count(), 2, "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn test_link_out_of_the_crate() {
        let dir = TempDir::new();
        dir.write("other/o.pretty/O.kicad_mod", R);
        dir.write("parts/Cargo.toml", b"");
        let link = dir.path().join("parts/o.pretty");
        std::os::unix::fs::symlink(dir.path().join("other/o.pretty"), link).unwrap();
        let error = collect(&[declaration(&dir, "parts", json!(["o.pretty"]))]).unwrap_err();
        assert!(error.contains("must be in the crate"), "{error}");
    }

    /// Two versions of a crate may have the same library, but not two different ones.
    #[test]
    fn test_same_name() {
        let dir = TempDir::new();
        dir.write("a/basic.pretty/R.kicad_mod", R);
        dir.write("b/libs/basic.pretty/R.kicad_mod", R);
        dir.write("c/Basic.pretty/R.kicad_mod", b"(footprint \"other\")\n");
        let a = declaration(&dir, "a", json!(["basic.pretty"]));
        let b = declaration(&dir, "b", json!(["libs/basic.pretty"]));
        let c = declaration(&dir, "c", json!(["Basic.pretty"]));
        assert_eq!(collect(&[a.clone(), b]).unwrap().len(), 1);
        assert_eq!(
            collect(&[a, c]).unwrap_err(),
            "a 1.0.0 and c 1.0.0 have different footprint libraries named Basic.pretty"
        );
    }

    #[test]
    fn test_table_line() {
        let dir = TempDir::new();
        let library = library(&dir);
        dir.write("board/libs/readme.txt", b"");
        dir.write("libs/readme.txt", b"");
        let at = |to: &str, current: &str| {
            let (to, current) = (dir.path().join(to), dir.path().join(current));
            from_kicad_project(&to, &current).unwrap()
        };
        // Without a KiCad project, from the current directory.
        assert_eq!(at("board/libs", "board").1, "libs");
        assert_eq!(at("libs", "board").1, "../libs");
        assert_eq!(at("board", "board").1, "");
        dir.write("board/board.kicad_pro", b"{}");
        let (project, to) = at("board/libs", "libs");
        assert_eq!(project, dir.path().join("board").canonicalize().unwrap());
        assert_eq!(
            library.table_line(&to),
            "  (lib (name \"parts\")(type \"KiCad\")(uri \"${KIPRJMOD}/libs/parts.pretty\")\
             (options \"\")(descr \"From parts\"))"
        );
        assert!((library.table_line("")).contains("\"${KIPRJMOD}/parts.pretty\""));
        // Only the last `.pretty` is not of the name.
        let library = Library {
            directory: "a.pretty.pretty".into(),
            ..library
        };
        assert!((library.table_line("")).contains("(name \"a.pretty\")"));
    }

    /// The declaration of `cuprite_wire` itself, where it is developed.
    #[test]
    fn test_cuprite_wire() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        if !manifest.is_file() {
            return; // The package of this crate alone.
        }
        let output = std::process::Command::new(env!("CARGO"))
            .args(["metadata", "--format-version", "1", "--no-deps"])
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .unwrap();
        let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
        let packages = metadata["packages"].as_array().unwrap();
        let wire = (packages.iter())
            .find(|package| package["name"] == "cuprite_wire")
            .unwrap();
        let libraries = collect(&[Declaration {
            package: "cuprite_wire".into(),
            root: manifest.parent().unwrap().into(),
            footprints: wire["metadata"]["cuprite_wire"]["footprints"].clone(),
        }])
        .unwrap();
        let names: Vec<&str> = libraries.iter().map(|l| l.directory.as_str()).collect();
        assert_eq!(names, ["cuprite_basic.pretty"]);
    }
}
