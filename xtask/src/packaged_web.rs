//! The part of the task `wasm` that builds a program using `cuprite_wire_web` as it is published.
//!
//! The published crate has neither its examples nor its tests. A build script that needs them breaks
//! only for users: the programs built in the repository do not show it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{cargo_program, command_output, run_command, target_dir, workspace_root};

/// Packages cuprite_wire_web and builds a program using the package for WebAssembly, with `envs`:
/// the example `panel_check`, with the build script the README of the crate asks for.
pub fn build(envs: &[(&str, &str)]) -> Result<(), String> {
    let root = workspace_root();
    let dir = root.join("target/packaged-web");
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|error| format!("cannot remove {}: {error}", dir.display()))?;
    }
    let sources = dir.join("sources");
    copy_tracked_files(root, &sources)?;
    // Not verified and without a lock file: both need the other crates of the workspace on crates.io,
    // where their version is not before a release.
    run_command(
        Command::new(cargo_program())
            .args(["package", "-p", "cuprite_wire_web"])
            .args(["--no-verify", "--exclude-lockfile", "--manifest-path"])
            .arg(sources.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&dir),
    )?;
    let package = unpack(&dir.join("package"))?;

    let program = dir.join("program");
    let manifest = program.join("Cargo.toml");
    fs::create_dir_all(&program)
        .and_then(|()| fs::write(&manifest, program_manifest(root, &package)))
        // The versions of the dependencies the workspace is locked to.
        .and_then(|()| fs::copy(root.join("Cargo.lock"), program.join("Cargo.lock")).map(drop))
        .map_err(|error| format!("cannot write {}: {error}", program.display()))?;
    run_command(
        Command::new(cargo_program())
            .args([
                "build",
                "--release",
                "--target",
                "wasm32-unknown-emscripten",
            ])
            .arg("--manifest-path")
            .arg(&manifest)
            .arg("--target-dir")
            .arg(target_dir())
            .envs(envs.iter().copied()),
    )
}

/// The manifest of the program: it depends on the `package`, and the package on the cuprite_wire of the
/// repository, as the version it asks for may not be published yet.
fn program_manifest(root: &Path, package: &Path) -> String {
    format!(
        r#"[package]
name = "packaged_web_check"
version = "0.0.0"
edition = "2024"
build = {build:?}

[[bin]]
name = "packaged_web_check"
path = {main:?}

[dependencies]
cuprite_wire = {{ path = {root:?}, features = ["shared-ngspice"] }}
cuprite_wire_web = {{ path = {package:?} }}

[patch.crates-io]
cuprite_wire = {{ path = {root:?} }}

[workspace]
"#,
        build = root.join("examples/web_backup_supply/build.rs"),
        main = root.join("crates/web/examples/panel_check.rs"),
    )
}

/// Copies the files git tracks in `root`, as they are now, to `to`. Packaging the repository itself
/// would refuse uncommitted changes, and fail on untracked files it cannot read.
fn copy_tracked_files(root: &Path, to: &Path) -> Result<(), String> {
    let files = command_output(Command::new("git").args(["ls-files", "-z"]))?;
    let files = String::from_utf8(files).map_err(|_| "a file name is not UTF-8")?;
    for file in files.split_terminator('\0') {
        let (from, to) = (root.join(file), to.join(file));
        // A file deleted but not committed yet is still listed.
        if !from.is_file() {
            continue;
        }
        let parent = to.parent().expect("the file is in a directory");
        fs::create_dir_all(parent)
            .and_then(|()| fs::copy(&from, &to))
            .map_err(|error| format!("cannot copy {}: {error}", from.display()))?;
    }
    Ok(())
}

/// Unpacks the only `.crate` file in `dir` there, and returns the directory of the crate.
fn unpack(dir: &Path) -> Result<PathBuf, String> {
    let archive = fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "crate")
        })
        .ok_or_else(|| format!("no package in {}", dir.display()))?;
    // `-m`: modified now, not at the fixed old time in the archive, with which cargo would take what it
    // built from the package of an earlier run as up to date.
    run_command(
        Command::new("tar")
            .arg("-xzmf")
            .arg(&archive)
            .arg("-C")
            .arg(dir),
    )?;
    Ok(archive.with_extension(""))
}
