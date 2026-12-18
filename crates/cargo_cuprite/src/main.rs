//! `cargo cuprite`: gets the SPICE and IBIS models the parts of a project declare with `external`, which
//! may not be distributed with them. See `doc/spice_part_macro.md` of `cuprite_wire`.

#![warn(clippy::format_push_string)]

mod archive;
mod config;
mod download;
mod models;
mod project;
mod scan;
#[cfg(test)]
mod test_util;

use std::{
    collections::HashMap,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use config::CargoEnv;
use cuprite_wire_kicad_lib::deferred::{Unavailable, sha256_hex};
use models::{Model, Store};

const USAGE: &str = "\
Gets the SPICE and IBIS models that the parts of a project made with cuprite_wire declare
(`library: external { ... }`) but do not include.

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

Options:
  --manifest-path <path> The Cargo.toml of the project, if it is not in the current directory
  -y, --yes              fetch: do not ask
  --toml                 hash: print the lines for Cargo.toml, not those for a macro
  -h, --help             Print this help
  -V, --version          Print the version

The models are kept in $CUPRITE_WIRE_MODELS_DIR, which can be set in [env] of .cargo/config.toml, or
in the cache directory of the user.";

#[derive(Debug, PartialEq)]
enum Action {
    Help,
    Version,
    Models,
    Fetch { names: Vec<String>, yes: bool },
    Add(Vec<PathBuf>),
    Hash { files: Vec<PathBuf>, toml: bool },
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
        let (mut manifest, mut yes, mut toml) = (None, false, false);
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
                "--manifest-path" => {
                    let path = args.next().ok_or("--manifest-path needs a path")?;
                    manifest = Some(path.into());
                }
                _ => match arg.strip_prefix("--manifest-path=") {
                    Some(path) => manifest = Some(path.into()),
                    None => return Err(format!("unknown option {arg}")),
                },
            }
        }
        let mut words = words.into_iter();
        let command = words.next().unwrap_or_else(|| "help".into());
        let rest: Vec<String> = words.collect();
        let paths = || -> Result<Vec<PathBuf>, String> {
            if rest.is_empty() {
                return Err(format!("{command} needs a file"));
            }
            Ok(rest.iter().map(PathBuf::from).collect())
        };
        if yes && command != "fetch" {
            return Err("--yes is for fetch".into());
        }
        if toml && command != "hash" {
            return Err("--toml is for hash".into());
        }
        let action = match command.as_str() {
            "help" => Action::Help,
            "version" => Action::Version,
            "models" if rest.is_empty() => Action::Models,
            "models" => return Err("models takes no names".into()),
            "add" => Action::Add(paths()?),
            "hash" => Action::Hash {
                files: paths()?,
                toml,
            },
            "fetch" => Action::Fetch { names: rest, yes },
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
    let mut out = io::stdout().lock();
    match &args.action {
        Action::Help => return print(&mut out, USAGE),
        Action::Version => {
            return print(
                &mut out,
                concat!("cargo-cuprite ", env!("CARGO_PKG_VERSION")),
            );
        }
        Action::Hash { files, toml } => return hash(files, *toml, &mut out),
        _ => {}
    }
    let project = project::project(args.manifest.as_deref())?;
    let (models, unreadable) = models::collect(&project.packages)?;
    for message in project.skipped.iter().chain(&unreadable) {
        eprintln!("warning: {message}");
    }
    let dir = std::env::current_dir().map_err(|e| format!("no current directory: {e}"))?;
    let cargo_env = CargoEnv::read(&dir, config::cargo_home().as_deref())?;
    let mut app = App {
        models,
        store: Store::new(cargo_env)?,
        out: &mut out,
    };
    match args.action {
        Action::Models => app.list(),
        Action::Fetch { names, yes } => app.fetch(&names, &download::download, &mut |question| {
            yes_or_ask(yes, question)
        }),
        Action::Add(paths) => app.add(&paths),
        Action::Help | Action::Version | Action::Hash { .. } => Ok(()),
    }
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
                    format!("{name:?} = {hash:?}")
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

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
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

impl App<'_> {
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
                let mut problems = Vec::new();
                for url in model.urls() {
                    let bytes = downloads.entry(url).or_insert_with(|| download(url));
                    match bytes {
                        Ok(bytes) => {
                            let name = url.split(['?', '#']).next().unwrap_or(url);
                            let name = name.rsplit('/').next().unwrap_or(name);
                            let placed = self.store.place(&[*model], name, bytes)?;
                            if self.store.check(model).is_ok() {
                                break;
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
        for message in &all.unreadable {
            eprintln!("warning: {message}");
        }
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
