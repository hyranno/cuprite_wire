//! The crates of a project that may declare models and footprints: those depending on `cuprite_wire`, from
//! `cargo metadata`.

use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::Value;

use crate::footprints::Declaration;

const CUPRITE_WIRE: &str = "cuprite_wire";

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// Its `Cargo.toml`.
    pub manifest: PathBuf,
    /// The directories with the sources that are built here.
    pub sources: BTreeSet<PathBuf>,
}

impl Package {
    /// The `.rs` files in the directories of the sources.
    pub fn files(&self) -> Result<Vec<PathBuf>, String> {
        let mut files = BTreeSet::new();
        for dir in &self.sources {
            walk(dir, true, &mut |path| {
                if path.extension().is_some_and(|extension| extension == "rs") {
                    files.insert(path);
                }
            })?;
        }
        Ok(files.into_iter().collect())
    }

    /// `path` relative to the crate, with `/` on every system.
    pub fn relative(&self, path: &Path) -> String {
        let root = self.manifest.parent().unwrap_or(Path::new(""));
        let path = path.strip_prefix(root).unwrap_or(path);
        path.to_string_lossy().replace('\\', "/")
    }
}

/// Calls `file` for the files in `dir` and the directories in it; for a crate (`sources`), without
/// hidden directories, those cargo builds in and other crates. A module may be named `target` as well: cargo
/// builds in a directory of this name if it has its tag, or if it is beside a `Cargo.toml`.
pub fn walk(dir: &Path, sources: bool, file: &mut impl FnMut(PathBuf)) -> Result<(), String> {
    let error = |e: std::io::Error| format!("cannot read {}: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        // Links are not followed: they could lead back here.
        let kind = entry.file_type().map_err(error)?;
        if kind.is_dir() {
            let name = entry.file_name();
            let skipped = name.to_string_lossy().starts_with('.')
                || (name == "target"
                    && (path.join("CACHEDIR.TAG").is_file() || dir.join("Cargo.toml").is_file()))
                || path.join("Cargo.toml").is_file();
            if !(sources && skipped) {
                walk(&path, sources, file)?;
            }
        } else if path.is_file() {
            file(path);
        }
    }
    Ok(())
}

/// The packages of a project.
#[derive(Debug, Default, PartialEq)]
pub struct Project {
    /// Those which depend on `cuprite_wire`, directly or not, with all their features.
    pub packages: Vec<Package>,
    /// Why the declarations of models in the `Cargo.toml` of other packages are not used.
    pub skipped: Vec<String>,
    /// What `cuprite_wire` and the packages depending on it declare as footprints, for those from
    /// outside the workspace: the project has the files of the others already.
    pub footprints: Vec<Declaration>,
    /// As `skipped`, for footprints.
    pub skipped_footprints: Vec<String>,
}

/// The project in the current directory, or that with the `Cargo.toml` given.
pub fn project(manifest: Option<&Path>) -> Result<Project, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["metadata", "--format-version", "1", "--all-features"]);
    if let Some(manifest) = manifest {
        command.arg("--manifest-path").arg(manifest);
    }
    let output = (command.stderr(Stdio::inherit()).output())
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err("cargo metadata failed".into());
    }
    let metadata = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("cannot read the output of cargo metadata: {e}"))?;
    select(&metadata).ok_or_else(|| "the output of cargo metadata is not as expected".into())
}

fn select(metadata: &Value) -> Option<Project> {
    let packages = metadata["packages"].as_array()?;
    let members: HashSet<&str> = strings(&metadata["workspace_members"])?.collect();
    let wires: HashSet<&str> = (packages.iter())
        .filter(|package| package["name"] == CUPRITE_WIRE)
        .filter_map(|package| package["id"].as_str())
        .collect();
    let mut dependents = wires.clone();
    let nodes: Vec<(&str, Vec<&str>)> = (metadata["resolve"]["nodes"].as_array()?.iter())
        .map(|node| {
            Some((
                node["id"].as_str()?,
                strings(&node["dependencies"])?.collect(),
            ))
        })
        .collect::<Option<_>>()?;
    loop {
        let before = dependents.len();
        for (id, dependencies) in &nodes {
            if dependencies.iter().any(|id| dependents.contains(id)) {
                dependents.insert(id);
            }
        }
        if dependents.len() == before {
            break;
        }
    }
    let mut project = Project::default();
    for package in packages {
        let id = package["id"].as_str()?;
        let name = package["name"].as_str()?;
        let version = package["version"].as_str()?;
        let member = members.contains(id);
        let footprints = &package["metadata"][CUPRITE_WIRE]["footprints"];
        if !dependents.contains(id) {
            let models = package["metadata"][CUPRITE_WIRE]["models"].as_object();
            if models.is_some_and(|models| !models.is_empty()) {
                project.skipped.push(format!(
                    "{name} {version}, Cargo.toml: the models in [package.metadata.cuprite_wire.models] \
                     are skipped, as the crate does not depend on cuprite_wire"
                ));
            }
            if !footprints.is_null() && !member {
                project.skipped_footprints.push(format!(
                    "{name} {version}, Cargo.toml: the footprints in [package.metadata.cuprite_wire] are \
                     skipped, as the crate does not depend on cuprite_wire"
                ));
            }
            continue;
        }
        let manifest = PathBuf::from(package["manifest_path"].as_str()?);
        if !member {
            project.footprints.push(Declaration {
                package: format!("{name} {version}"),
                root: manifest.parent()?.to_path_buf(),
                footprints: footprints.clone(),
            });
        }
        // cuprite_wire declares no models itself; its tests do, where it is developed.
        if wires.contains(id) && !member {
            continue;
        }
        let mut sources = BTreeSet::new();
        for target in package["targets"].as_array()? {
            let kinds: Vec<&str> = strings(&target["kind"])?.collect();
            // Only the library of a dependency is built, and the build script is usually in the directory of
            // the crate, which has everything else.
            let built = if member {
                !kinds.contains(&"custom-build")
            } else {
                !(kinds.iter())
                    .any(|kind| ["custom-build", "bin", "example", "test", "bench"].contains(kind))
            };
            if built && let Some(dir) = Path::new(target["src_path"].as_str()?).parent() {
                sources.insert(dir.to_path_buf());
            }
        }
        project.packages.push(Package {
            name: name.to_string(),
            version: version.to_string(),
            manifest,
            sources,
        });
    }
    Some(project)
}

fn strings(value: &Value) -> Option<impl Iterator<Item = &str>> {
    Some(value.as_array()?.iter().filter_map(Value::as_str))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_util::TempDir;

    fn package(name: &str, targets: &[(&str, &str)]) -> Value {
        let targets: Vec<Value> = (targets.iter())
            .map(|(kind, path)| json!({ "kind": [kind], "src_path": format!("/{name}/{path}") }))
            .collect();
        json!({
            "name": name, "id": name, "version": "1.0.0",
            "manifest_path": format!("/{name}/Cargo.toml"), "targets": targets,
        })
    }

    #[test]
    fn test_select() {
        let all = [
            ("lib", "src/lib.rs"),
            ("test", "tests/a.rs"),
            ("custom-build", "build.rs"),
        ];
        let metadata = json!({
            "packages": [
                package("cuprite_wire", &all), package("parts", &all), package("board", &all),
                package("log", &all),
            ],
            "workspace_members": ["board"],
            "resolve": { "nodes": [
                { "id": "board", "dependencies": ["parts", "log"] },
                { "id": "parts", "dependencies": ["cuprite_wire"] },
                { "id": "cuprite_wire", "dependencies": ["log"] },
                { "id": "log", "dependencies": [] },
            ] },
        });
        let selected = select(&metadata).unwrap();
        let found: Vec<(&str, Vec<&str>)> = (selected.packages.iter())
            .map(|package| {
                let sources = package.sources.iter().map(|dir| dir.to_str().unwrap());
                (package.name.as_str(), sources.collect())
            })
            .collect();
        assert_eq!(
            found,
            [
                ("parts", vec!["/parts/src"]),
                ("board", vec!["/board/src", "/board/tests"])
            ]
        );
        assert!(selected.skipped.is_empty());
        assert_eq!(select(&json!({})), None);
    }

    /// Declarations in a crate that does not depend on `cuprite_wire` are not skipped silently.
    #[test]
    fn test_skipped_declarations() {
        let with = |name: &str, metadata: Value| {
            let mut package = package(name, &[("lib", "src/lib.rs")]);
            package["metadata"] = metadata;
            package
        };
        let models = json!({ "cuprite_wire": { "models": { "amp": { "files": {} } } } });
        let metadata = json!({
            "packages": [
                package("cuprite_wire", &[]),
                with("parts", models.clone()),
                with("forgotten", models),
                with("empty", json!({ "cuprite_wire": { "models": {} } })),
                with("other", json!({ "docs": { "rs": {} } })),
                with("none", Value::Null),
            ],
            "workspace_members": ["parts", "forgotten", "empty", "other", "none"],
            "resolve": { "nodes": [
                { "id": "parts", "dependencies": ["cuprite_wire"] },
                { "id": "forgotten", "dependencies": [] },
            ] },
        });
        let project = select(&metadata).unwrap();
        let names: Vec<&str> = project.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["parts"]);
        assert_eq!(
            project.skipped,
            [
                "forgotten 1.0.0, Cargo.toml: the models in [package.metadata.cuprite_wire.models] are \
                 skipped, as the crate does not depend on cuprite_wire"
            ]
        );
    }

    /// The footprints of the crates from outside the workspace, `cuprite_wire` included.
    #[test]
    fn test_footprints() {
        let with = |name: &str| {
            let mut package = package(name, &[("lib", "src/lib.rs")]);
            let footprints = json!([format!("{name}.pretty")]);
            package["metadata"] = json!({ "cuprite_wire": { "footprints": footprints } });
            package
        };
        let metadata = json!({
            "packages": [
                with("cuprite_wire"), with("parts"), package("old", &[]), with("board"),
                with("forgotten"),
            ],
            "workspace_members": ["board"],
            "resolve": { "nodes": [
                { "id": "board", "dependencies": ["parts", "old", "forgotten"] },
                { "id": "parts", "dependencies": ["cuprite_wire"] },
                { "id": "old", "dependencies": ["cuprite_wire"] },
                { "id": "forgotten", "dependencies": [] },
            ] },
        });
        let project = select(&metadata).unwrap();
        let declaration = |name: &str, footprints: Value| Declaration {
            package: format!("{name} 1.0.0"),
            root: format!("/{name}").into(),
            footprints,
        };
        assert_eq!(
            project.footprints,
            [
                declaration("cuprite_wire", json!(["cuprite_wire.pretty"])),
                declaration("parts", json!(["parts.pretty"])),
                declaration("old", Value::Null),
            ]
        );
        assert_eq!(project.skipped_footprints.len(), 1);
        assert!(project.skipped_footprints[0].starts_with("forgotten 1.0.0, Cargo.toml: "));
        assert!(project.skipped.is_empty());
    }

    #[test]
    fn test_files() {
        let dir = TempDir::new();
        for file in [
            "src/lib.rs",
            "src/a/b.rs",
            "src/a.txt",
            "src/target/c.rs",
            "src/a/target/CACHEDIR.TAG",
            "src/a/target/debug/build/f.rs",
            "src/.hidden/d.rs",
            "src/other/Cargo.toml",
            "src/other/e.rs",
        ] {
            dir.write(file, b"");
        }
        let package = Package {
            name: "parts".into(),
            version: "1.0.0".into(),
            manifest: dir.path().join("Cargo.toml"),
            sources: [dir.path().join("src"), dir.path().join("src/a")].into(),
        };
        let files = package.files().unwrap();
        let files: Vec<String> = files.iter().map(|file| package.relative(file)).collect();
        // A module may be named `target`: only a directory cargo builds in is left out.
        assert_eq!(files, ["src/a/b.rs", "src/lib.rs", "src/target/c.rs"]);

        // In the directory of the crate, also one that was there before cargo, which has no tag then.
        dir.write("Cargo.toml", b"");
        dir.write("target/debug/build/g.rs", b"");
        let sources = [dir.path().to_path_buf()].into();
        assert_eq!(Package { sources, ..package }.files().unwrap().len(), 3);
    }
}
