//! `cargo cuprite`: gets the SPICE and IBIS models the parts of a project declare with `external`, which
//! may not be distributed with them, copies the footprint libraries of its crates into it, checks its
//! netlists, and prepares the skin for drawing schematics. See `doc/vendor_models.md`,
//! `doc/getting_started.md` and `doc/schematic.md` of `cuprite_wire`.

#![warn(clippy::format_push_string)]

mod archive;
mod board;
mod check_footprints;
mod config;
mod download;
mod footprints;
mod models;
mod net_classes;
mod netlist;
mod problems;
mod project;
mod scan;
mod skin;
#[cfg(test)]
mod test_util;

use std::{
    collections::HashMap,
    fmt::Write as _,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use board::Board;
use check_footprints::Libraries;
use config::CargoEnv;
use cuprite_wire_kicad_lib::deferred::{Unavailable, sha256_hex};
use models::{Model, Store};
use netlist::Netlist;

const USAGE: &str = "\
Gets the SPICE and IBIS models that the parts of a project made with cuprite_wire declare
(`library: external { ... }`) but do not include, copies the footprint libraries of the crates into
the project, checks the netlists for KiCad, and prepares the skin for drawing schematics.

Usage: cargo cuprite <command> [options]

Commands:
  models                 List the models the project and its dependencies declare, and whether
                         they are there
  fetch [name]...        Download the missing models, or those named (the name in Cargo.toml, a file
                         or a crate), after asking
  add <path>...          Take the declared files from files, directories and zip archives you
                         downloaded
  hash <file>...         Print the lines for `files` of a declaration; for a zip archive, those of
                         the files in it
  footprints <directory> Copy the footprint libraries of cuprite_wire and of the other crates the
                         project uses into a directory of it, and print the lines for fp-lib-table
  check-footprints <netlist>...
                         Check that the footprints in the netlists for KiCad (.net) exist and have
                         the pads the netlists use
  check-board <netlist> <board>
                         Check that a board (.kicad_pcb) has the footprints, values and nets of the
                         netlist, as after its import into pcbnew, and that its project (.kicad_pro)
                         gives the nets the net classes of the netlist, by patterns for nets of it
  skin <skin> <output>   Write the analog skin of netlist2svg or netlistsvg (analog.svg in its package) with
                         the symbols of MOSFETs, and without the compaction that fails for some circuits

Options:
  --manifest-path <path> models, fetch, add, footprints: the Cargo.toml of the project, if it is not
                         in the current directory
  -y, --yes              fetch: do not ask
  --check                footprints: copy nothing, and fail if the copies differ
  --footprints <dir>     check-footprints: also use the libraries <dir>/*.pretty, before those of
                         KiCad (can be given several times)
  --deny-warnings        check-footprints, check-board: fail also if there are only warnings
  --toml                 hash: print the lines for Cargo.toml, not those for a macro
  -h, --help             Print this help
  -V, --version          Print the version

The models are kept in $CUPRITE_WIRE_MODELS_DIR, or in the cache directory of the user. The footprint
libraries of KiCad are looked up in $KICAD10_FOOTPRINT_DIR, $KICAD9_FOOTPRINT_DIR, or
/usr/share/kicad/footprints. The variables can be set in [env] of .cargo/config.toml.";

#[derive(Debug, PartialEq)]
enum Action {
    Help,
    Version,
    Models,
    Fetch {
        names: Vec<String>,
        yes: bool,
    },
    Add(Vec<PathBuf>),
    Hash {
        files: Vec<PathBuf>,
        toml: bool,
    },
    Footprints {
        to: PathBuf,
        check: bool,
    },
    CheckFootprints {
        netlists: Vec<PathBuf>,
        libraries: Vec<PathBuf>,
        deny_warnings: bool,
    },
    CheckBoard {
        netlist: PathBuf,
        board: PathBuf,
        deny_warnings: bool,
    },
    Skin {
        from: PathBuf,
        to: PathBuf,
    },
}

#[derive(Debug, PartialEq)]
struct Args {
    action: Action,
    manifest: Option<PathBuf>,
}

impl Args {
    /// The arguments after the name of the program.
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut args = args.into_iter().peekable();
        // Cargo gives the name of the subcommand first.
        args.next_if(|arg| arg == "cuprite");
        let (mut manifest, mut yes, mut toml, mut check) = (None, false, false, false);
        let mut deny_warnings = false;
        let mut libraries = Vec::<PathBuf>::new();
        let mut words = Vec::new();
        let mut only_words = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                _ if only_words || !arg.starts_with('-') => words.push(arg),
                "--" => only_words = true,
                "-h" | "--help" => words.insert(0, "help".into()),
                "-V" | "--version" => words.insert(0, "version".into()),
                "-y" | "--yes" => yes = true,
                "--toml" => toml = true,
                "--check" => check = true,
                "--deny-warnings" => deny_warnings = true,
                "--manifest-path" => {
                    let path = args.next().ok_or("--manifest-path needs a path")?;
                    manifest = Some(path.into());
                }
                "--footprints" => {
                    libraries.push(args.next().ok_or("--footprints needs a directory")?.into());
                }
                _ => {
                    if let Some(path) = arg.strip_prefix("--manifest-path=") {
                        manifest = Some(path.into());
                    } else if let Some(path) = arg.strip_prefix("--footprints=") {
                        libraries.push(path.into());
                    } else {
                        return Err(format!("unknown option {arg}"));
                    }
                }
            }
        }
        let mut words = words.into_iter();
        let command = words.next().unwrap_or_else(|| "help".into());
        let rest: Vec<String> = words.collect();
        // Whatever else is given.
        let asked = match command.as_str() {
            "help" => Some(Action::Help),
            "version" => Some(Action::Version),
            _ => None,
        };
        if let Some(action) = asked {
            return Ok(Args { action, manifest });
        }
        let paths = || -> Result<Vec<PathBuf>, String> {
            if rest.is_empty() {
                return Err(format!("{command} needs a file"));
            }
            Ok(rest.iter().map(PathBuf::from).collect())
        };
        // An option that does nothing may be a mistake.
        for (option, given, only) in [
            ("--yes", yes, &["fetch"][..]),
            ("--toml", toml, &["hash"]),
            ("--check", check, &["footprints"]),
            ("--footprints", !libraries.is_empty(), &["check-footprints"]),
            (
                "--deny-warnings",
                deny_warnings,
                &["check-footprints", "check-board"],
            ),
        ] {
            if given && !only.contains(&command.as_str()) {
                return Err(format!("{option} is for {}", only.join(" and ")));
            }
        }
        if manifest.is_some()
            && ["hash", "check-footprints", "check-board", "skin"].contains(&command.as_str())
        {
            return Err("--manifest-path is for models, fetch, add and footprints".into());
        }
        let action = match command.as_str() {
            "models" if rest.is_empty() => Action::Models,
            "models" => return Err("models takes no names".into()),
            "add" => Action::Add(paths()?),
            "hash" => Action::Hash {
                files: paths()?,
                toml,
            },
            "fetch" => Action::Fetch { names: rest, yes },
            "footprints" => match rest.as_slice() {
                [to] => Action::Footprints {
                    to: to.into(),
                    check,
                },
                _ => return Err("footprints needs one directory to copy them into".into()),
            },
            "check-footprints" => Action::CheckFootprints {
                netlists: paths()?,
                libraries,
                deny_warnings,
            },
            "check-board" => match rest.as_slice() {
                [netlist, board] => Action::CheckBoard {
                    netlist: netlist.into(),
                    board: board.into(),
                    deny_warnings,
                },
                _ => return Err("check-board needs a netlist and a board".into()),
            },
            "skin" => match rest.as_slice() {
                [from, to] => Action::Skin {
                    from: from.into(),
                    to: to.into(),
                },
                _ => return Err("skin needs the skin of the renderer and a file to write".into()),
            },
            _ => {
                return Err(format!(
                    "unknown command {command}; see cargo cuprite --help"
                ));
            }
        };
        Ok(Args { action, manifest })
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args_os().skip(1).map(|arg| {
        (arg.into_string()).map_err(|arg| format!("the argument {} is not UTF-8", arg.display()))
    });
    let args = Args::parse(args.collect::<Result<Vec<_>, _>>()?)?;
    let manifest = args.manifest.as_deref();
    let mut out = io::stdout().lock();
    match args.action {
        Action::Help => print(&mut out, USAGE),
        Action::Version => print(
            &mut out,
            concat!("cargo-cuprite ", env!("CARGO_PKG_VERSION")),
        ),
        Action::Hash { files, toml } => hash(&files, toml, &mut out),
        Action::CheckFootprints {
            netlists,
            libraries,
            deny_warnings,
        } => {
            let cargo_env = cargo_env()?;
            let libraries = Libraries::new(&libraries, move |name| cargo_env.var_here(name))?;
            let (warnings, result) = check_footprints(&netlists, &libraries, &mut out);
            let result = deny(deny_warnings, &warnings, result);
            with_warnings((warnings, result))
        }
        Action::CheckBoard {
            netlist,
            board,
            deny_warnings,
        } => {
            let netlist = Netlist::read(&netlist)?;
            let (warnings, result) = check_board(&netlist, &board, &mut out);
            let result = deny(deny_warnings, &warnings, result);
            with_warnings((warnings, result))
        }
        Action::Footprints { to, check } => {
            let project = project::project(manifest)?;
            warn(&project.skipped_footprints);
            with_warnings(copy_footprints(&project.footprints, &to, check, &mut out))
        }
        Action::Skin { from, to } => {
            let skin = std::fs::read_to_string(&from)
                .map_err(|error| format!("cannot read {}: {error}", from.display()))?;
            let skin =
                skin::changed(&skin).map_err(|error| format!("{}: {error}", from.display()))?;
            std::fs::write(&to, skin)
                .map_err(|error| format!("cannot write {}: {error}", to.display()))
        }
        Action::Models => App::new(manifest, &mut out)?.list(),
        Action::Fetch { names, yes } => {
            App::new(manifest, &mut out)?.fetch(&names, &download::download, &mut |question| {
                yes_or_ask(yes, question)
            })
        }
        Action::Add(paths) => App::new(manifest, &mut out)?.add(&paths),
    }
}

fn warn<'a>(messages: impl IntoIterator<Item = &'a String>) {
    for message in messages {
        eprintln!("warning: {message}");
    }
}

/// Prints the warnings of a command, also if it failed.
fn with_warnings((warnings, result): (Vec<String>, Result<(), String>)) -> Result<(), String> {
    warn(&warnings);
    result
}

/// The `result` of a check, which fails with `--deny-warnings` (`denied`) also if there are only warnings.
fn deny(denied: bool, warnings: &[String], result: Result<(), String>) -> Result<(), String> {
    result?;
    match warnings.len() {
        0 => Ok(()),
        _ if !denied => Ok(()),
        1 => Err("1 warning (--deny-warnings)".into()),
        n => Err(format!("{n} warnings (--deny-warnings)")),
    }
}

/// The variables cargo sets for the programs it runs in the current directory.
fn cargo_env() -> Result<CargoEnv, String> {
    let dir = std::env::current_dir().map_err(|e| format!("no current directory: {e}"))?;
    CargoEnv::read(&dir, config::cargo_home().as_deref())
}

fn print(out: &mut dyn Write, text: &str) -> Result<(), String> {
    writeln!(out, "{text}").map_err(|e| format!("cannot write the output: {e}"))
}

fn yes_or_ask(yes: bool, question: &str) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err("cannot ask whether to download; give --yes".into());
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    (stdin.lock().read_line(&mut answer)).map_err(|e| format!("cannot read the answer: {e}"))?;
    Ok(["y", "yes"].contains(&answer.trim().to_ascii_lowercase().as_str()))
}

/// Prints the lines for `files` of a declaration.
fn hash(files: &[PathBuf], toml: bool, out: &mut dyn Write) -> Result<(), String> {
    for path in files {
        let bytes = read(path)?;
        let name = file_name(path);
        let archive = archive::is_zip(&bytes);
        let mut lines = Vec::new();
        let mut whole = true;
        let unreadable = archive::contents(&name, &bytes, &mut |name, bytes| {
            // Of an archive, the files in it are declared, not itself.
            if !(archive && std::mem::take(&mut whole)) {
                let hash = sha256_hex(bytes);
                lines.push(if toml {
                    format!("{} = \"{hash}\"", toml_string(name))
                } else {
                    format!("{name:?} => {hash:?},")
                });
            }
            Ok(())
        })?;
        for line in lines {
            print(out, &line)?;
        }
        if !unreadable.is_empty() {
            return Err(unreadable.join("\n"));
        }
    }
    Ok(())
}

/// `text` as a string of TOML, whose escapes are not those of Rust.
fn toml_string(text: &str) -> String {
    let mut string = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => string.extend(['\\', c]),
            // C0 and DEL; TOML takes all others as they are.
            c if c.is_ascii_control() => {
                let _ = write!(string, "\\u{:04X}", u32::from(c));
            }
            c => string.push(c),
        }
    }
    string.push('"');
    string
}

/// Copies the footprint libraries of the `declarations` into the directory `to`, or only compares them;
/// returns the warnings, also if it fails.
fn copy_footprints(
    declarations: &[footprints::Declaration],
    to: &Path,
    check: bool,
    out: &mut dyn Write,
) -> (Vec<String>, Result<(), String>) {
    let mut warnings = Vec::new();
    let result = try_copy_footprints(declarations, to, check, out, &mut warnings);
    (warnings, result)
}

/// [`copy_footprints`], adding the warnings to `warnings`.
fn try_copy_footprints(
    declarations: &[footprints::Declaration],
    to: &Path,
    check: bool,
    out: &mut dyn Write,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let libraries = footprints::collect(declarations)?;
    // An older version has the footprints, but does not say so.
    let undeclared = (declarations.iter())
        .filter(|d| d.package.starts_with("cuprite_wire ") && d.footprints.is_null())
        .map(|d| {
            format!(
                "{} declares no footprint libraries in its Cargo.toml; those of `cuprite_wire::basic` are \
                 declared from version 0.9.0 on",
                d.package
            )
        });
    warnings.extend(undeclared);
    if libraries.is_empty() {
        return Err("no crate from outside the project declares footprint libraries".into());
    }
    let mut different = Vec::new();
    for library in &libraries {
        let differences = library.compare(to)?;
        if !check {
            library.write(to, &differences)?;
        }
        for (state, paths) in [
            (
                if check { "missing" } else { "added" },
                &differences.missing,
            ),
            (
                if check { "different" } else { "replaced" },
                &differences.changed,
            ),
        ] {
            different.extend(
                paths
                    .iter()
                    .map(|path| format!("{state}: {}", path.display())),
            );
        }
        warnings.extend((differences.extra.iter()).map(|path| {
            format!(
                "{} is not a footprint of the crate (any more)",
                path.display()
            )
        }));
    }
    let names: Vec<&str> = libraries.iter().map(|l| l.directory.as_str()).collect();
    if different.is_empty() {
        print(
            out,
            &format!("the copies are up to date: {}", names.join(", ")),
        )?;
    } else if check {
        return Err(format!(
            "the copies in {} are not those of the crates; run `cargo cuprite footprints` without \
             --check\n  {}",
            to.display(),
            different.join("\n  ")
        ));
    } else {
        print(out, &different.join("\n"))?;
    }
    if !check {
        let current = std::env::current_dir().map_err(|e| format!("no current directory: {e}"))?;
        let (project, to) = footprints::from_kicad_project(to, &current)?;
        let lines = libraries.iter().map(|library| library.table_line(&to));
        print(
            out,
            &format!(
                "\nfp-lib-table of a KiCad project in {} needs, in (fp_lib_table ...):\n{}",
                // Windows puts this before a canonical path.
                project.to_string_lossy().trim_start_matches(r"\\?\"),
                lines.collect::<Vec<_>>().join("\n")
            ),
        )?;
    }
    Ok(())
}

/// Checks the footprints of all the netlists at `paths`; returns the warnings, and all the errors.
fn check_footprints(
    paths: &[PathBuf],
    libraries: &Libraries,
    out: &mut dyn Write,
) -> (Vec<String>, Result<(), String>) {
    let (mut warnings, mut errors) = (Vec::new(), Vec::new());
    for path in paths {
        let netlist = match Netlist::read(path) {
            Ok(netlist) => netlist,
            Err(message) => {
                errors.push(message);
                continue;
            }
        };
        let name = path.display();
        let problems = libraries.check(&netlist);
        warnings.extend((problems.warnings.iter()).map(|message| format!("{name}: {message}")));
        if problems.errors.is_empty() {
            let checked = netlist.components.len();
            let text = format!("{name}: the footprints of the components are there ({checked})");
            if let Err(message) = print(out, &text) {
                return (warnings, Err(message));
            }
        }
        errors.extend((problems.errors.iter()).map(|message| format!("{name}: {message}")));
    }
    let result = if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\nerror: "))
    };
    (warnings, result)
}

/// Compares the board at `path` with `netlist`; returns the warnings, and all the differences.
fn check_board(
    netlist: &Netlist,
    path: &Path,
    out: &mut dyn Write,
) -> (Vec<String>, Result<(), String>) {
    let name = path.display();
    let problems = match Board::read(path) {
        Ok(board) => board::check(netlist, &board),
        Err(message) => return (Vec::new(), Err(message)),
    };
    let mut warnings: Vec<String> = (problems.warnings.iter())
        .map(|message| format!("{name}: {message}"))
        .collect();
    match net_classes::read(path) {
        Ok(Some(project)) => {
            let nets = netlist.nodes.iter().map(|node| node.net.as_str()).collect();
            let file = path.with_extension("kicad_pro");
            let messages = net_classes::check(&project, &nets, &netlist.net_classes);
            warnings
                .extend((messages.iter()).map(|message| format!("{}: {message}", file.display())));
        }
        Ok(None) if !netlist.net_classes.is_empty() => warnings.push(format!(
            "{name}: there is no project (.kicad_pro) beside the board, so its nets do not have the net classes of \
             the netlist"
        )),
        Ok(None) => {}
        Err(message) => warnings.push(message),
    }
    let result = if problems.errors.is_empty() {
        print(out, &format!("{name}: the board is that of the netlist"))
    } else {
        Err(format!(
            "{name} is not the board of the netlist; import the netlist into it again\n  {}",
            problems.errors.join("\n  ")
        ))
    };
    (warnings, result)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// What `parse` makes of the text file at `path`, whose errors get the path.
fn read_as<T>(path: &Path, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    let text = String::from_utf8(read(path)?).map_err(|_| "the file is not UTF-8".to_string());
    text.and_then(|text| parse(&text))
        .map_err(|message| format!("{}: {message}", path.display()))
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Only the crates depending on `cuprite_wire` are looked at.
const NO_MODELS: &str =
    "no crate of the project or its dependencies that depends on cuprite_wire declares models";

type Download<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

struct App<'a> {
    models: Vec<Model>,
    store: Store,
    out: &'a mut dyn Write,
}

impl<'a> App<'a> {
    /// For the models of the project with the `Cargo.toml` at `manifest`.
    fn new(manifest: Option<&Path>, out: &'a mut dyn Write) -> Result<Self, String> {
        let project = project::project(manifest)?;
        let (models, unreadable) = models::collect(&project.packages)?;
        warn(project.skipped.iter().chain(&unreadable));
        let store = Store::new(cargo_env()?)?;
        Ok(App { models, store, out })
    }

    fn print(&mut self, text: &str) -> Result<(), String> {
        print(self.out, text)
    }

    fn list(&mut self) -> Result<(), String> {
        if self.models.is_empty() {
            return self.print(NO_MODELS);
        }
        let mut text = format!("directory of models: {}", self.store.dir().display());
        for model in &self.models {
            let (state, changed) = match self.store.check(model) {
                Ok(()) => ("there", None),
                Err(Unavailable::Missing(_)) => ("missing", None),
                Err(Unavailable::Invalid(message)) => ("not usable", Some(message)),
            };
            let mut lines = vec![format!("\n{}: {state}", model.title())];
            lines.extend(changed.map(|message| format!("  {message}")));
            lines.extend((model.libraries.iter()).map(|l| format!("  {}", l.how_to_get())));
            lines.extend(
                (model.uses.iter()).map(|(package, places)| {
                    format!("  used by {package} ({})", places.join(", "))
                }),
            );
            lines.push(format!("  in {}", self.store.dir_of(model).display()));
            text = format!("{text}\n{}", lines.join("\n"));
        }
        self.print(&text)
    }

    /// Downloads the models with the names given, or all, that are not there.
    fn fetch(
        &mut self,
        names: &[String],
        download: Download,
        confirm: &mut dyn FnMut(&str) -> Result<bool, String>,
    ) -> Result<(), String> {
        let selected = models::select(&self.models, names)?;
        let missing: Vec<&Model> = (selected.iter().copied())
            .filter(|model| self.store.check(model).is_err())
            .collect();
        if missing.is_empty() {
            let text = if selected.is_empty() {
                NO_MODELS
            } else {
                "all the models are there"
            };
            return print(self.out, text);
        }
        let (direct, by_hand): (Vec<&Model>, Vec<&Model>) =
            (missing.into_iter()).partition(|model| model.urls().next().is_some());
        for model in &direct {
            print(self.out, &format!("{}:", model.title()))?;
            for library in &model.libraries {
                print(self.out, &format!("  {}", library.how_to_get()))?;
            }
        }
        let mut failed = Vec::new();
        if !direct.is_empty() {
            let question = format!(
                "The vendors' terms of use apply. Download {} into {}?",
                count(direct.len()),
                self.store.dir().display()
            );
            if !confirm(&question)? {
                return Err("nothing was downloaded".into());
            }
            // Several models may be in one archive.
            let mut downloads = HashMap::new();
            for model in &direct {
                let problems = self.fetch_model(model, download, &mut downloads)?;
                if self.store.check(model).is_ok() {
                    let dir = self.store.dir_of(model);
                    let text = format!("{}: put into {}", model.title(), dir.display());
                    print(self.out, &text)?;
                } else {
                    failed.push(format!(
                        "{}: {}\n  {}",
                        model.title(),
                        problems.join("\n  "),
                        by_hand_help(model)
                    ));
                }
            }
        }
        failed.extend((by_hand.iter()).map(|model| {
            format!(
                "{}: it cannot be downloaded directly\n  {}",
                model.title(),
                by_hand_help(model)
            )
        }));
        if failed.is_empty() {
            return Ok(());
        }
        Err(format!(
            "{} still missing\n{}",
            count(failed.len()),
            failed.join("\n")
        ))
    }

    /// Downloads `model` from its URLs in order until its files are right. Returns what was wrong
    /// with each; `downloads` has what the URLs gave so far.
    fn fetch_model<'u>(
        &self,
        model: &'u Model,
        download: Download,
        downloads: &mut HashMap<&'u str, Result<Vec<u8>, String>>,
    ) -> Result<Vec<String>, String> {
        let mut problems = Vec::new();
        for url in model.urls() {
            let bytes = downloads.entry(url).or_insert_with(|| download(url));
            match bytes {
                Ok(bytes) => {
                    let name = url.split(['?', '#']).next().unwrap_or(url);
                    let name = name.rsplit('/').next().unwrap_or(name);
                    let placed = self.store.place(&[model], name, bytes)?;
                    if self.store.check(model).is_ok() {
                        return Ok(problems);
                    }
                    problems.extend(
                        (placed.differences(model).into_iter())
                            .chain(placed.unreadable)
                            .map(|problem| format!("{url}: {problem}")),
                    );
                    if is_web_page(bytes) {
                        problems.push(format!("{url} gave a web page, not a file"));
                    }
                }
                Err(message) => problems.push(message.clone()),
            }
        }
        Ok(problems)
    }

    /// Takes the files of the models from `paths`.
    fn add(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                project::walk(path, false, &mut |file| files.push(file))?;
            } else {
                files.push(path.clone());
            }
        }
        let models: Vec<&Model> = self.models.iter().collect();
        let mut all = models::Placed::default();
        for file in files {
            let placed = self
                .store
                .place(&models, &file_name(&file), &read(&file)?)?;
            for path in &placed.written {
                print(self.out, &format!("put {}", path.display()))?;
            }
            all.written.extend(placed.written);
            all.seen.extend(placed.seen);
            all.unreadable.extend(placed.unreadable);
        }
        warn(&all.unreadable);
        // Those of which a file was given, with the right content or only the name.
        let incomplete: Vec<String> = (models.iter())
            .filter(|model| self.store.check(model).is_err())
            .filter(|model| {
                let dir = self.store.dir_of(model);
                all.written.iter().any(|path| path.starts_with(&dir)) || all.has_name_of(model)
            })
            .map(|model| {
                let differences = all.differences(model).join("\n  ");
                format!("{}: {differences}", model.title())
            })
            .collect();
        if !incomplete.is_empty() {
            return Err(format!(
                "{} still not complete\n{}",
                count(incomplete.len()),
                incomplete.join("\n")
            ));
        }
        if all.written.is_empty() {
            return Err(
                "no file is one the project or its dependencies declare; `cargo cuprite models` lists those"
                    .into(),
            );
        }
        Ok(())
    }
}

fn count(models: usize) -> String {
    match models {
        1 => "1 model".into(),
        n => format!("{n} models"),
    }
}

fn by_hand_help(model: &Model) -> String {
    let from: Vec<&str> = (model.libraries.iter())
        .filter_map(|library| library.page().or(library.url()))
        .collect();
    format!(
        "download it with a browser from {}, then run `cargo cuprite add <file>`",
        from.join(" or ")
    )
}

fn is_web_page(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).to_ascii_lowercase();
    let start = start.trim_start_matches('\u{feff}').trim_start();
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

#[cfg(test)]
mod tests;
