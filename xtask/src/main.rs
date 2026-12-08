//! Development tasks of the workspace, run as `cargo xtask <TASK>...` (the alias is in
//! `.cargo/config.toml`).
//!
//! The checks of CI are defined here only: the CI workflow, the git hooks in `.githooks/` and
//! `CONTRIBUTING.md` run these tasks.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// The optional features the checks build with (`kicad-libraries` only enables tests).
const FEATURES: &str = "ibis,shared-ngspice,cuprite_wire_embedded_hal/async";

const USAGE: &str = "\
Usage: cargo xtask <TASK>... [OPTIONS]

Tasks:
  fmt         Check the formatting
  lint        Clippy and rustdoc warnings, with and without the optional features
  check       cargo check with the optional features (CI runs it with the minimum supported Rust)
  deny        Check the licenses and sources of the dependencies (cargo-deny)
  advisories  Check the dependencies for security advisories (cargo-deny; needs the network)
  test        Run the tests, including those reading the KiCad libraries and demos (and
              clippy on the targets needing the KiCad libraries)
  all         fmt, lint, deny and test: the checks of the pre-push hook
  wasm        Build the examples of cuprite_wire_web for wasm32-unknown-emscripten, run their
              tests in Node and put the page of web_backup_supply together in
              target/web/web_backup_supply (needs Emscripten; builds libngspice.a with
              tools/build_ngspice_wasm.sh unless CUPRITE_NGSPICE_WASM_DIR is set)

Options:
  --no-kicad        test: skip the tests (and clippy) reading the KiCad libraries and demos
  --no-kicad-demos  test: skip the tests reading the KiCad demos (Debian's packages lack them)
";

#[derive(Clone, Copy)]
enum Task {
    Fmt,
    Lint,
    Check,
    Deny,
    Advisories,
    Test,
    Wasm,
}

/// The tests reading the KiCad installation that `test` runs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum KicadTests {
    None,
    Libraries,
    LibrariesAndDemos,
}

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut tasks = Vec::new();
    let mut kicad = KicadTests::LibrariesAndDemos;
    for arg in args {
        match arg.as_str() {
            "help" | "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "fmt" => tasks.push(Task::Fmt),
            "lint" => tasks.push(Task::Lint),
            "check" => tasks.push(Task::Check),
            "deny" => tasks.push(Task::Deny),
            "advisories" => tasks.push(Task::Advisories),
            "test" => tasks.push(Task::Test),
            "wasm" => tasks.push(Task::Wasm),
            "all" => tasks.extend([Task::Fmt, Task::Lint, Task::Deny, Task::Test]),
            "--no-kicad" => kicad = KicadTests::None,
            "--no-kicad-demos" => kicad = kicad.min(KicadTests::Libraries),
            _ => return Err(format!("unknown argument `{arg}`\n\n{USAGE}")),
        }
    }
    if tasks.is_empty() {
        return Err(format!("no task given\n\n{USAGE}"));
    }
    for task in tasks {
        match task {
            Task::Fmt => cargo("fmt --all --check")?,
            Task::Lint => lint()?,
            Task::Check => cargo(&format!(
                "check --workspace --all-targets --features {FEATURES}"
            ))?,
            Task::Deny => deny("licenses bans sources")?,
            Task::Advisories => deny("advisories")?,
            Task::Test => test(kicad)?,
            Task::Wasm => wasm()?,
        }
    }
    Ok(())
}

fn lint() -> Result<(), String> {
    cargo(&format!(
        "clippy --workspace --all-targets --features {FEATURES} -- -D warnings"
    ))?;
    // The run above has the optional features; check the crates having some without them too.
    cargo("clippy -p cuprite_wire -p cuprite_wire_embedded_hal --all-targets -- -D warnings")?;
    // Broken intra-doc links and other rustdoc warnings, with and without the optional features
    // (links to items behind a feature break without it).
    let deny_warnings = [("RUSTDOCFLAGS", "-D warnings")];
    cargo_with_env(
        &format!("doc --workspace --no-deps --features {FEATURES}"),
        &deny_warnings,
    )?;
    cargo_with_env(
        "doc -p cuprite_wire -p cuprite_wire_embedded_hal --no-deps",
        &deny_warnings,
    )
}

/// Runs `cargo deny check` (configured in `deny.toml`).
fn deny(checks: &str) -> Result<(), String> {
    let installed = Command::new(cargo_program())
        .args(["deny", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !installed {
        return Err(
            "cargo-deny is not installed (the devcontainer has it): cargo install --locked cargo-deny"
                .into(),
        );
    }
    // All the members of the workspace; otherwise only cuprite_wire and its dependencies.
    cargo(&format!("deny --workspace check {checks}"))
}

fn test(kicad: KicadTests) -> Result<(), String> {
    let features = if kicad == KicadTests::None {
        FEATURES.to_string()
    } else {
        format!("{FEATURES},kicad-libraries")
    };
    if kicad != KicadTests::None {
        // The targets needing the KiCad libraries build only where they are installed, so `lint`
        // leaves them out.
        cargo(&format!(
            "clippy --workspace --all-targets --features {features} -- -D warnings"
        ))?;
    }
    cargo(&format!("test --workspace --features {features}"))?;
    // Ignored tests reading the KiCad symbol and footprint libraries, and the IBIS files of the
    // KiCad demos.
    match kicad {
        KicadTests::None => Ok(()),
        KicadTests::Libraries => cargo("test -p cuprite_wire_kicad_lib -- --ignored"),
        KicadTests::LibrariesAndDemos => {
            cargo("test -p cuprite_wire_kicad_lib -p cuprite_wire_ibis -- --ignored")
        }
    }
}

/// Builds the example `panel_check` of cuprite_wire_web for WebAssembly and runs
/// `crates/web/tests/node/panel.test.mjs` with it, with the tests of the JavaScript needing no
/// module (`client.test.mjs`).
fn wasm() -> Result<(), String> {
    let root = workspace_root();
    let ngspice = match env::var_os("CUPRITE_NGSPICE_WASM_DIR") {
        Some(dir) => dir.into(),
        None => {
            let dir = root.join("target/ngspice-wasm/src/.libs");
            if !dir.join("libngspice.a").is_file() {
                run_command(&mut Command::new(root.join("tools/build_ngspice_wasm.sh")))?;
            }
            dir
        }
    };
    let ngspice = ngspice
        .to_str()
        .ok_or("the directory of libngspice.a is not UTF-8")?
        .to_string();
    let envs = [("CUPRITE_NGSPICE_WASM_DIR", ngspice.as_str())];
    cargo_with_env(
        "build --release --target wasm32-unknown-emscripten -p cuprite_wire_web --example panel_check",
        &envs,
    )?;
    cargo_with_env(
        "build --release --target wasm32-unknown-emscripten -p web_backup_supply",
        &envs,
    )?;
    let built = root.join("target/wasm32-unknown-emscripten/release");
    let site = web_example_site(&built)?;
    run_command(
        Command::new("node")
            .args([
                "--test",
                "crates/web/tests/node/client.test.mjs",
                "crates/web/tests/node/panel.test.mjs",
                "examples/web_backup_supply/tests/site.test.mjs",
            ])
            .env(
                "CUPRITE_WEB_CHECK_MODULE",
                built.join("examples/panel_check.js"),
            )
            .env("CUPRITE_WEB_EXAMPLE_SITE", &site),
    )?;
    eprintln!(
        "xtask: the site of web_backup_supply is in {}",
        site.display()
    );
    Ok(())
}

/// Puts the page of the example web_backup_supply together in `target/web/web_backup_supply`: its
/// `www/`, the module built in `built`, and the JavaScript of cuprite_wire_web (`cuprite/`, with
/// the Service Worker at the top, where its scope covers the page).
fn web_example_site(built: &Path) -> Result<PathBuf, String> {
    let root = workspace_root();
    let site = root.join("target/web/web_backup_supply");
    let js = root.join("crates/web/js");
    let www = root.join("examples/web_backup_supply/www");
    let copy = |from: PathBuf, to: PathBuf| {
        fs::copy(&from, &to).map(drop).map_err(|error| {
            format!(
                "cannot copy {} to {}: {error}",
                from.display(),
                to.display()
            )
        })
    };
    // Empties the directory but keeps it: a server started in it (`python3 -m http.server`) goes
    // on serving the new page.
    if let Ok(entries) = fs::read_dir(&site) {
        for entry in entries {
            let path = entry
                .map_err(|error| format!("cannot read {}: {error}", site.display()))?
                .path();
            let removed = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            removed.map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        }
    }
    fs::create_dir_all(site.join("cuprite"))
        .map_err(|error| format!("cannot create {}: {error}", site.display()))?;
    for name in ["index.html", "main.js", "worker.js"] {
        copy(www.join(name), site.join(name))?;
    }
    for name in ["web_backup_supply.js", "web_backup_supply.wasm"] {
        copy(built.join(name), site.join(name))?;
    }
    for name in ["client.js", "layout.js", "worker.js"] {
        copy(js.join(name), site.join("cuprite").join(name))?;
    }
    copy(js.join("coi-sw.js"), site.join("coi-sw.js"))?;
    Ok(site)
}

/// Runs `command` in the workspace root, and fails if it fails.
fn run_command(command: &mut Command) -> Result<(), String> {
    let shown = format!("{command:?}");
    eprintln!("$ {shown}");
    let status = command
        .current_dir(workspace_root())
        .status()
        .map_err(|error| format!("cannot run {shown}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("failed: {shown}"))
    }
}

fn cargo(command: &str) -> Result<(), String> {
    cargo_with_env(command, &[])
}

/// Runs cargo with the arguments in `command` (separated by spaces) in the workspace root, and
/// fails if it fails.
fn cargo_with_env(command: &str, envs: &[(&str, &str)]) -> Result<(), String> {
    let assignments: String = envs
        .iter()
        .map(|(key, value)| format!("{key}='{value}' "))
        .collect();
    let shown = format!("{assignments}cargo {command}");
    eprintln!("$ {shown}");
    let status = Command::new(cargo_program())
        .args(command.split_whitespace())
        .envs(envs.iter().copied())
        .current_dir(workspace_root())
        .status()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("failed: {shown}"))
    }
}

/// The cargo running xtask, so that the tasks use its toolchain (e.g. `cargo +1.89 xtask check`).
fn cargo_program() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is a directory of the workspace root")
}
