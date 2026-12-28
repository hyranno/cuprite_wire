//! The environment variables cargo sets for the programs it builds and runs: `[env]` in
//! `.cargo/config.toml`. Cargo does not set them for its subcommands, but the macros look up the
//! models and the libraries of KiCad with them.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use toml::de::{DeTable, DeValue};

/// A variable, merged as cargo does: each key is that of the nearest file which has it.
#[derive(Debug, Default, PartialEq)]
struct Variable {
    /// With the directory it is relative to, if it is `relative`.
    value: Option<(String, PathBuf)>,
    /// Whether it replaces one that is set already.
    force: Option<bool>,
    relative: Option<bool>,
}

/// The variables of `[env]` in the configuration of cargo.
#[derive(Debug, Default, PartialEq)]
pub struct CargoEnv(HashMap<String, Variable>);

impl CargoEnv {
    /// Reads the configuration that applies in the directory `dir`, as cargo does: that of `dir` and the
    /// ones above, then that in `cargo_home`.
    pub fn read(dir: &Path, cargo_home: Option<&Path>) -> Result<Self, String> {
        let mut env = CargoEnv::default();
        let homes = (dir.ancestors().map(|dir| dir.join(".cargo")))
            .chain(cargo_home.map(Path::to_path_buf));
        for home in homes {
            // The old name is the one cargo takes if both are there.
            let files = ["config", "config.toml"].map(|name| home.join(name));
            let Some(file) = files.iter().find(|file| file.is_file()) else {
                continue;
            };
            let text = std::fs::read_to_string(file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let base = home.parent().unwrap_or(&home);
            env.add(&text, base)
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
        match env.0.iter().find(|(_, variable)| variable.value.is_none()) {
            Some((name, _)) => Err(format!(
                "`env.{name}` in the configuration of cargo has no `value`"
            )),
            None => Ok(env),
        }
    }

    /// Adds what the configuration `text` has of the variables, except what is given nearer. Relative paths
    /// are relative to `base`.
    fn add(&mut self, text: &str, base: &Path) -> Result<(), String> {
        let config = DeTable::parse(text).map_err(|e| e.to_string())?;
        let Some(env) = config.get_ref().get("env") else {
            return Ok(());
        };
        for (name, entry) in env.get_ref().as_table().ok_or("`env` is not a table")? {
            let name = name.get_ref();
            let entry = entry.get_ref();
            let variable = self.0.entry(name.to_string()).or_default();
            let flag = |key: &str| entry.get(key).and_then(|flag| flag.get_ref().as_bool());
            variable.force = variable.force.or_else(|| flag("force"));
            variable.relative = variable.relative.or_else(|| flag("relative"));
            let value = match entry {
                DeValue::Table(table) => table.get("value").map(|value| value.get_ref()),
                value => Some(value),
            };
            if let Some(value) = value
                && variable.value.is_none()
            {
                let value = value.as_str();
                let value = value.ok_or_else(|| format!("`env.{name}` has no string"))?;
                variable.value = Some((value.to_string(), base.to_path_buf()));
            }
        }
        Ok(())
    }

    /// The variable `name` as the programs cargo runs from here see it.
    pub fn var_here(&self, name: &str) -> Option<String> {
        self.var(name, std::env::var(name).ok())
    }

    /// The variable `name` as the programs cargo runs see it; `set` is its value here.
    fn var(&self, name: &str, set: Option<String>) -> Option<String> {
        let Some(variable) = self.0.get(name) else {
            return set;
        };
        if set.is_some() && variable.force != Some(true) {
            return set;
        }
        let (value, base) = variable.value.as_ref()?;
        Some(if variable.relative == Some(true) {
            base.join(value).to_string_lossy().into_owned()
        } else {
            value.clone()
        })
    }
}

/// The directory of cargo in the home directory, with its configuration for all projects.
pub fn cargo_home() -> Option<PathBuf> {
    (std::env::var_os("CARGO_HOME").map(PathBuf::from))
        .or_else(|| Some(std::env::home_dir()?.join(".cargo")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    #[test]
    fn test_cargo_env() {
        let dir = TempDir::new();
        dir.write(
            "home/config.toml",
            b"[env]\nA = \"home\"\nB = \"home\"\nC = { value = \"home\", force = true }\n",
        );
        dir.write(
            "project/.cargo/config.toml",
            b"[env]\nB = { value = \"models\", relative = true }\n",
        );
        dir.write("project/sub/.cargo/config.toml", b"[build]\njobs = 1\n");
        let env = CargoEnv::read(
            &dir.path().join("project/sub"),
            Some(&dir.path().join("home")),
        )
        .unwrap();
        let set = || Some("set".to_string());
        assert_eq!(env.var("A", None).unwrap(), "home");
        assert_eq!(env.var("A", set()).unwrap(), "set");
        let models = dir.path().join("project").join("models");
        assert_eq!(env.var("B", None).unwrap(), models.to_str().unwrap());
        assert_eq!(env.var("C", set()).unwrap(), "home");
        assert_eq!(env.var("D", set()), set());
        assert_eq!(env.var("D", None), None);
    }

    /// Cargo merges `value`, `force` and `relative` one by one, and a path is relative to the file that has the
    /// `value` (observed with cargo 1.100.1: `cargo run` in `near`).
    #[test]
    fn test_merged_entries() {
        let dir = TempDir::new();
        let path = |path: PathBuf| path.to_string_lossy().into_owned();
        let (near_path, far_path) = (
            path(dir.path().join("near").join("near")),
            path(dir.path().join("far")),
        );
        for (far, near, unset, set) in [
            (
                r#"{ value = "far", force = true }"#,
                r#"{ value = "near" }"#,
                "near",
                "near",
            ),
            (
                r#"{ value = "far", force = true }"#,
                r#"{ value = "near", force = false }"#,
                "near",
                "set",
            ),
            (
                r#"{ value = "far", relative = true }"#,
                r#"{ value = "near" }"#,
                &near_path,
                "set",
            ),
            (
                r#"{ value = "far" }"#,
                "{ relative = true }",
                &far_path,
                "set",
            ),
            (
                r#"{ value = "far", relative = true }"#,
                "{ force = true }",
                &far_path,
                &far_path,
            ),
            (r#"{ value = 1 }"#, r#"{ value = "near" }"#, "near", "set"),
        ] {
            dir.write(
                ".cargo/config.toml",
                format!("[env]\nA = {far}\n").as_bytes(),
            );
            dir.write(
                "near/.cargo/config.toml",
                format!("[env]\nA = {near}\n").as_bytes(),
            );
            let env = CargoEnv::read(&dir.path().join("near"), None).unwrap();
            assert_eq!(env.var("A", None).unwrap(), unset, "{far} {near}");
            let found = env.var("A", Some("set".into())).unwrap();
            assert_eq!(found, set, "{far} {near}");
        }
        dir.write(".cargo/config.toml", b"");
        dir.write("near/.cargo/config.toml", b"[env]\nA = { force = true }\n");
        let error = CargoEnv::read(&dir.path().join("near"), None).unwrap_err();
        assert!(error.contains("`env.A`"), "{error}");
    }

    #[test]
    fn test_errors() {
        let error = |text: &str| {
            let added = CargoEnv::default().add(text, Path::new(""));
            added.unwrap_err()
        };
        assert!(error("[env").contains("TOML"), "{}", error("[env"));
        assert_eq!(error("env = 1"), "`env` is not a table");
        assert_eq!(error("[env]\nA = 1"), "`env.A` has no string");
    }
}
