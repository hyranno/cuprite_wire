//! Development tasks of the workspace, run as `cargo xtask <TASK>...` (the alias is in
//! `.cargo/config.toml`).
//!
//! The checks of CI are defined here only: the CI workflow, the git hooks in `.githooks/` and
//! `CONTRIBUTING.md` run these tasks.

mod docs;
mod packaged_web;
mod sweep;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// The optional features the checks build with (`kicad-libraries` only enables tests).
const FEATURES: &str = "ibis,shared-ngspice,cuprite_wire_embedded_hal/blocking";

const USAGE: &str = "\
Usage: cargo xtask <TASK>... [OPTIONS]

Tasks:
  fmt         Check the formatting
  lint        Clippy and rustdoc warnings, with and without the optional features, the links
              between the Markdown documents, and the scripts in tools/: that libs/ is what
              generate_basic_library.py generates, and the doc tests (needs python3)
  check       cargo check with the optional features (CI runs it with the minimum supported Rust)
  deny        Check the licenses and sources of the dependencies (cargo-deny)
  advisories  Check the dependencies for security advisories (cargo-deny; needs the network)
  test        Run the tests, including those reading the KiCad libraries and demos (and
              clippy on the targets needing the KiCad libraries)
  all         fmt, lint, deny and test: the checks of the pre-push hook
  wasm        Build the examples of cuprite_wire_web for wasm32-unknown-emscripten and a program
              using the crate as it is published, run the tests of the examples in Node and put
              the page of web_backup_supply together in target/web/web_backup_supply (needs
              Emscripten; builds libngspice.a with tools/build_ngspice_wasm.sh unless
              CUPRITE_NGSPICE_WASM_DIR is set)
  schematic   Draw the schematic goldens and the drawings of sensor_frontend with netlist2svg
              and netlistsvg into target/schematic (needs both on PATH, as in the devcontainer)
  sweep       Prune target/ (CARGO_TARGET_DIR if set): remove the build units and incremental
              caches unused for 30 days, then the oldest ones until it fits in 10 GB (the
              devcontainer runs it when it starts)

Options:
  --no-kicad        test: skip the tests (and clippy) reading the KiCad libraries and demos
  --no-kicad-demos  test: skip the tests reading the KiCad demos (Debian's packages lack them)
  --dry-run         sweep: only tell what would be removed
";

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Fmt,
    Lint,
    Check,
    Deny,
    Advisories,
    Test,
    Wasm,
    Schematic,
    Sweep,
}

/// The tests reading the KiCad installation that `test` runs.
#[derive(Clone, Copy, PartialEq)]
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
    let (mut no_kicad, mut no_kicad_demos, mut dry_run) = (false, false, false);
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
            "schematic" => tasks.push(Task::Schematic),
            "sweep" => tasks.push(Task::Sweep),
            "all" => tasks.extend([Task::Fmt, Task::Lint, Task::Deny, Task::Test]),
            "--no-kicad" => no_kicad = true,
            "--no-kicad-demos" => no_kicad_demos = true,
            "--dry-run" => dry_run = true,
            _ => return Err(format!("unknown argument `{arg}`\n\n{USAGE}")),
        }
    }
    if tasks.is_empty() {
        return Err(format!("no task given\n\n{USAGE}"));
    }
    // An option that does nothing may be a mistake, such as a `--dry-run` of a task that has none.
    for (option, given, task, name) in [
        ("--no-kicad", no_kicad, Task::Test, "test"),
        ("--no-kicad-demos", no_kicad_demos, Task::Test, "test"),
        ("--dry-run", dry_run, Task::Sweep, "sweep"),
    ] {
        if given && !tasks.contains(&task) {
            return Err(format!("{option} is for the task {name}"));
        }
    }
    let kicad = if no_kicad {
        KicadTests::None
    } else if no_kicad_demos {
        KicadTests::Libraries
    } else {
        KicadTests::LibrariesAndDemos
    };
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
            Task::Schematic => schematic()?,
            Task::Sweep => sweep::sweep(&target_dir(), dry_run)?,
        }
    }
    Ok(())
}

fn lint() -> Result<(), String> {
    docs::check(workspace_root())?;
    tools()?;
    cargo(&format!(
        "clippy --workspace --all-targets --features {FEATURES} -- -D warnings"
    ))?;
    // The run above has the optional features; check the crates having some without them too.
    cargo("clippy -p cuprite_wire -p cuprite_wire_embedded_hal --all-targets -- -D warnings")?;
    // `blocking` includes `async`, which is also used alone.
    cargo("clippy -p cuprite_wire_embedded_hal --features async --all-targets -- -D warnings")?;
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

/// Checks that the basic library (`libs/`) is what its script generates, and runs the doc tests of the
/// reader shared by the scripts in `tools/`.
fn tools() -> Result<(), String> {
    let installed = Command::new("python3")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !installed {
        return Err("python3, which the scripts in tools/ need, is not on PATH".into());
    }
    run_command(Command::new("python3").args(["tools/generate_basic_library.py", "--check"]))?;
    run_command(Command::new("python3").args(["-m", "doctest", "tools/kicad_netlist.py"]))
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
        KicadTests::Libraries => {
            cargo("test -p cuprite_wire_kicad_lib -p cargo-cuprite -- --ignored")
        }
        KicadTests::LibrariesAndDemos => cargo(
            "test -p cuprite_wire_kicad_lib -p cargo-cuprite -p cuprite_wire_ibis -- --ignored",
        ),
    }
}

/// Builds the example `panel_check` of cuprite_wire_web for WebAssembly and runs
/// `crates/web/tests/node/panel.test.mjs` with it, with the tests of the JavaScript needing no
/// module (`client.test.mjs`). It also builds the example with the packaged crate ([`packaged_web`]).
fn wasm() -> Result<(), String> {
    let root = workspace_root();
    let ngspice = match env::var_os("CUPRITE_NGSPICE_WASM_DIR") {
        Some(dir) => dir.into(),
        None => {
            let dir = root.join("target/ngspice-wasm/src/.libs");
            let script = root.join("tools/build_ngspice_wasm.sh");
            let modified = |path: &Path| path.metadata().and_then(|data| data.modified()).ok();
            // Built by the script as it is now: a change of it may be what is checked.
            if modified(&dir.join("libngspice.a")) < modified(&script) {
                run_command(&mut Command::new(script))?;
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
    packaged_web::build(&envs)?;
    let built = target_dir().join("wasm32-unknown-emscripten/release");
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

/// The renderers `schematic` runs: the program and the skin in its package.
const RENDERERS: [(&str, &str); 2] = [
    ("netlist2svg", "skin/analog.svg"),
    ("netlistsvg", "lib/analog.svg"),
];

/// The errors of the renderers on layouts the other one may draw (`doc/dev/netlistsvg.md` section 4), as
/// the program and what its message has: warnings, not failures.
const KNOWN_RENDERER_BUGS: [(&str, &str); 2] = [
    ("netlist2svg", "Points must be orthogonal"),
    ("netlistsvg", "java.lang.ClassCastException"),
];

/// The subcircuit instances of sensor_frontend `schematic` draws alone, besides the whole board.
const SENSOR_FRONTEND_SUBCIRCUITS: [&str; 3] = ["bias", "preamp", "filter"];

/// Draws the schematic goldens (`tests/golden/*_schematic.json`) and the drawings of the example
/// sensor_frontend with every renderer, into `target/schematic`. A renderer validates the JSON
/// against its schema and fails on a netlist it cannot lay out (`doc/dev/netlistsvg.md`).
fn schematic() -> Result<(), String> {
    let root = workspace_root();
    let out = root.join("target/schematic");
    fs::create_dir_all(&out)
        .map_err(|error| format!("cannot create {}: {error}", out.display()))?;
    let skins = RENDERERS
        .iter()
        .map(|(program, skin)| {
            let skin = package_dir(program)?.join(skin);
            Ok((*program, changed_skin(program, &skin, &out)?))
        })
        .collect::<Result<Vec<_>, String>>()?;

    let mut inputs = Vec::new();
    let golden = root.join("tests/golden");
    let entries = fs::read_dir(&golden)
        .map_err(|error| format!("cannot read {}: {error}", golden.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|error| format!("cannot read {}: {error}", golden.display()))?
            .path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if let Some(stem) = name.strip_suffix("_schematic.json") {
            inputs.push((stem.to_string(), path));
        }
    }
    let boards = std::iter::once(("sensor_frontend".to_string(), None)).chain(
        SENSOR_FRONTEND_SUBCIRCUITS
            .iter()
            .map(|name| (format!("sensor_frontend_{name}"), Some(format!("/{name}/")))),
    );
    for (name, subcircuit) in boards {
        let mut command = Command::new(cargo_program());
        command.args([
            "run",
            "-q",
            "--example",
            "sensor_frontend",
            "--",
            "--schematic",
        ]);
        command.args(subcircuit);
        let path = out.join(format!("{name}.json"));
        let json = command_output(&mut command)?;
        fs::write(&path, json)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        inputs.push((name, path));
    }
    inputs.sort();

    let mut failed = Vec::new();
    for (name, input) in &inputs {
        let mut undrawn = Vec::new();
        for (program, skin) in &skins {
            let svg = out.join(format!("{name}.{program}.svg"));
            let _ = fs::remove_file(&svg);
            let mut command = Command::new(program);
            command
                .arg(input)
                .arg("--skin")
                .arg(skin)
                .arg("-o")
                .arg(&svg);
            let shown = format!("{command:?}");
            eprintln!("$ {shown}");
            let output = command
                .current_dir(root)
                .output()
                .map_err(|error| format!("cannot run {shown}: {error}"))?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            eprint!("{stderr}");
            if output.status.success() && fs::metadata(&svg).is_ok_and(|meta| meta.len() > 0) {
                continue;
            }
            let known = |(of, message): &(&str, &str)| of == program && stderr.contains(message);
            if KNOWN_RENDERER_BUGS.iter().any(known) {
                undrawn.push(name);
                eprintln!(
                    "xtask: warning: {program} cannot lay out {name} (its known bug; \
                     doc/dev/netlistsvg.md section 4)"
                );
            } else {
                failed.push(format!("{name} ({program})"));
            }
        }
        if undrawn.len() == skins.len() {
            failed.push(format!("{name} (any renderer)"));
        }
    }
    if !failed.is_empty() {
        return Err(format!("cannot draw: {}", failed.join(", ")));
    }
    eprintln!("xtask: the drawings are in {}", out.display());
    Ok(())
}

/// Writes `skin` of `program`, changed with `cargo cuprite skin` as `doc/schematic.md` section 2 does, into
/// `out`, and returns its path.
fn changed_skin(program: &str, skin: &Path, out: &Path) -> Result<PathBuf, String> {
    let path = out.join(format!("{program}_skin.svg"));
    let mut command = Command::new(cargo_program());
    command.args(["run", "-q", "-p", "cargo-cuprite", "--", "skin"]);
    command.arg(skin).arg(&path);
    command_output(&mut command)?;
    Ok(path)
}

/// The directory of the npm package of `program`: the program on PATH is a link to `bin/` in it.
fn package_dir(program: &str) -> Result<PathBuf, String> {
    let paths = env::var_os("PATH").unwrap_or_default();
    let found = env::split_paths(&paths)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!("{program} is not on PATH (the devcontainer has it; doc/schematic.md)")
        })?;
    let script = fs::canonicalize(&found)
        .map_err(|error| format!("cannot resolve {}: {error}", found.display()))?;
    script
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("{} is not in an npm package", script.display()))
}

/// Runs `command` in the workspace root and returns its standard output; fails if it fails.
fn command_output(command: &mut Command) -> Result<Vec<u8>, String> {
    let shown = format!("{command:?}");
    eprintln!("$ {shown}");
    let output = command
        .current_dir(workspace_root())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot run {shown}: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("failed: {shown}"))
    }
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

/// Where cargo builds: `CARGO_TARGET_DIR`, relative to the workspace root, where the tasks run cargo,
/// or `target`.
fn target_dir() -> PathBuf {
    let dir = env::var_os("CARGO_TARGET_DIR").filter(|dir| !dir.is_empty());
    workspace_root().join(dir.unwrap_or_else(|| "target".into()))
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is a directory of the workspace root")
}
