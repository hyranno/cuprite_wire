//! Running a deck with ngspice and reading its results.

use std::{
    fmt::{self, Write as _},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use crate::spice::{
    NodeLocation, SimOptions, SpiceDeck,
    analysis::Analysis,
    deck::AnalysisFiles,
    location::locate,
    netlist::ElementOwners,
    retry,
    run_limit::{RUNS, max_runs},
    switches,
    temp_dir::TempDir,
};

/// The ngspice program, run in batch mode (`ngspice -b deck.cir`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ngspice {
    /// The ngspice executable (a name looked up in `PATH`, or a path).
    pub program: PathBuf,
}

impl Default for Ngspice {
    /// `ngspice` from `PATH` (`ngspice_con` on Windows, where `ngspice` is the GUI program).
    fn default() -> Self {
        Ngspice {
            program: if cfg!(windows) {
                "ngspice_con"
            } else {
                "ngspice"
            }
            .into(),
        }
    }
}

impl Ngspice {
    /// Runs the ngspice executable `program` (a name looked up in `PATH`, or a path).
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Ngspice {
            program: program.into(),
        }
    }

    /// Writes the deck into a new temporary directory and runs it there, so that relative
    /// `wrdata` paths land in that directory.
    ///
    /// The directory also holds a `.spiceinit`, which sets the compatibility mode the models need
    /// ([`SpiceNetlist::ngbehavior`](crate::spice::SpiceNetlist::ngbehavior)) or unsets it.
    /// Since ngspice reads only one `.spiceinit` and prefers the one in its working directory,
    /// the user's `~/.spiceinit` does not affect the run.
    ///
    /// The directory is removed with the [`Simulation`], and kept after an error. With the
    /// environment variable `CUPRITE_WIRE_KEEP_RUNS` set (to anything but empty or `0`), it is
    /// kept after a successful run too, and its path logged with [`log::info!`].
    ///
    /// At most as many ngspice processes run at the same time as the computer has CPUs
    /// ([`std::thread::available_parallelism`]), or as the environment variable
    /// `CUPRITE_WIRE_MAX_RUNS` says: further runs wait for one to end. The limit is shared by all
    /// threads of the process, whatever starts them (the tests of `cargo test`,
    /// [`run_cases`](crate::spice::run_cases), threads of your own), but not by other processes
    /// (`cargo nextest` runs each test in one).
    ///
    /// # Errors
    /// [`SimulationError::Io`] if the program cannot be run, the run directory cannot be
    /// prepared or `CUPRITE_WIRE_MAX_RUNS` is not a number from 1, and [`SimulationError::Ngspice`] if ngspice fails or prints an error.
    pub fn run(&self, deck: &SpiceDeck) -> Result<Simulation, SimulationError> {
        let limit = max_runs()?;
        let dir = prepare_run_dir(deck)?;
        let output = {
            // Only while the process runs, so that no thread waits for a run with one of its own.
            let _slot = RUNS.take(limit);
            Command::new(&self.program)
                .arg("-b")
                .arg(dir.join(DECK_FILE))
                .current_dir(dir.path())
                .output()?
        };
        finish_run(deck, dir, output_log(&output), output.status.success())
    }
}

impl Simulator for Ngspice {
    fn run(&self, deck: &SpiceDeck) -> Result<Simulation, SimulationError> {
        Ngspice::run(self, deck)
    }
}

/// A way of running decks with ngspice.
pub trait Simulator {
    /// Runs `deck` in a new temporary directory, which the result holds.
    ///
    /// # Errors
    /// The variants of [`SimulationError`] the backend can fail with; see the implementations.
    fn run(&self, deck: &SpiceDeck) -> Result<Simulation, SimulationError>;

    /// Runs `deck`, and if it does not converge ([`SimulationError::is_convergence`]), runs it
    /// again with each of `options` in turn until it does. For a circuit that fails now and then,
    /// e.g. at some of the [`Samples`](crate::spice::variation::Samples) of its tolerances.
    ///
    /// Each of `options` is added to the deck as it is, not to the previous retry, and wins over
    /// the same option of the deck. Looser tolerances make a run converge to less accurate values:
    /// [`Simulation::retry_options`] tells whether a retry was needed and with what, and it is
    /// logged with [`log::warn!`].
    ///
    /// Only the run directory of the returned result is kept as [`Simulator::run`] does; those of
    /// the other attempts are removed, unless `CUPRITE_WIRE_KEEP_RUNS` is set.
    ///
    /// A co-simulation needs new models at each attempt: see [`SpiceDeck::run_retrying_by`].
    ///
    /// # Errors
    /// Those of [`Simulator::run`]. An error other than convergence, of any of the attempts, is
    /// returned at once. If no attempt converges, the error is the one of `deck` as it is, with
    /// the options tried (`retries` of [`SimulationError::Ngspice`]).
    ///
    /// # Panics
    /// If one of `options` is empty: it would run the same deck again.
    #[track_caller]
    fn run_retrying(
        &self,
        deck: &SpiceDeck,
        options: &[SimOptions],
    ) -> Result<Simulation, SimulationError> {
        retry::run_retrying(|deck| self.run(deck), deck, options)
    }
}

/// The deck in the run directory, as the CLI runs it: `ngspice -b deck.cir` there reproduces
/// a run of any backend.
pub(crate) const DECK_FILE: &str = "deck.cir";

/// Creates a run directory with the deck ([`DECK_FILE`]) and a `.spiceinit` with the
/// [`ngbehavior_command`] (ngspice reads it from its working directory before the deck; the mode
/// cannot be set from the deck). The file is always written: without it the CLI would read the
/// user's `~/.spiceinit` instead.
pub(crate) fn prepare_run_dir(deck: &SpiceDeck) -> io::Result<TempDir> {
    let dir = TempDir::new("sim")?;
    fs::write(dir.join(DECK_FILE), deck.to_string())?;
    fs::write(
        dir.join(".spiceinit"),
        format!("{}\n", ngbehavior_command(deck)),
    )?;
    Ok(dir)
}

/// The front-end command that sets the compatibility mode of `deck`, or unsets it.
pub(crate) fn ngbehavior_command(deck: &SpiceDeck) -> String {
    match deck.netlist().ngbehavior() {
        Some(mode) => format!("set ngbehavior={mode}"),
        None => "unset ngbehavior".into(),
    }
}

/// The standard output of a program followed by its standard error, on a new line.
pub(crate) fn output_log(output: &std::process::Output) -> String {
    let mut log = String::from_utf8_lossy(&output.stdout).into_owned();
    if !log.is_empty() && !log.ends_with('\n') && !output.stderr.is_empty() {
        log.push('\n');
    }
    log.push_str(&String::from_utf8_lossy(&output.stderr));
    log
}

/// The result of a run of `deck` that wrote `log`: an error if it did not `succeed` or the log reports one.
pub(crate) fn finish_run(
    deck: &SpiceDeck,
    dir: TempDir,
    log: String,
    succeeded: bool,
) -> Result<Simulation, SimulationError> {
    let ignored_trtol = ignored_trtol_warning(deck, &log);
    if !succeeded || log.lines().any(is_error_line) {
        if let Some(warning) = ignored_trtol {
            log::warn!("{warning}");
        }
        // The directory is kept for inspection.
        return Err(SimulationError::Ngspice {
            nodes: locate(deck.netlist(), log_summary(&log)),
            log,
            dir: dir.keep(),
            retries: Vec::new(),
        });
    }
    let mut dir = dir;
    if keep_runs() {
        dir.keep_in_place();
        log::info!("kept the run directory {}", dir.display());
    }
    let mut warnings = log_warnings(&log);
    warnings.extend(ignored_trtol);
    warnings.extend(switches::warning(&dir, &deck.small_signal_analyses()));
    let warning_nodes = locate(deck.netlist(), warnings.iter().map(String::as_str));
    if !warnings.is_empty() {
        log::warn!("{}", warnings_message(&warnings, &warning_nodes));
    }
    Ok(Simulation {
        dir,
        log,
        warnings,
        warning_nodes,
        analyses: deck.analyses().clone(),
        owners: deck.netlist().element_owners(),
        retry_options: None,
    })
}

/// The environment variable that keeps the run directories of successful runs as well, when set
/// to anything but empty or `0`.
pub(crate) const KEEP_RUNS_VAR: &str = "CUPRITE_WIRE_KEEP_RUNS";

/// Whether [`KEEP_RUNS_VAR`] asks to keep the run directories.
pub(crate) fn keep_runs() -> bool {
    std::env::var_os(KEEP_RUNS_VAR).is_some_and(|value| !value.is_empty() && value != "0")
}

/// Whether ngspice reports an error with `line`: it starts with the word `error` (`Error: ...`,
/// `ERROR ...`), but is not a value printed as `name = value` (`error_max = 1.0` of `meas`), or it
/// reports an analysis that stopped (`tran simulation(s) aborted`, after `Timestep too small` in
/// the middle of a transient analysis, which prints no `Error` line and exits with 0).
fn is_error_line(line: &str) -> bool {
    let line = line.trim();
    if line.ends_with("simulation(s) aborted") {
        return true;
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(line.len());
    let (word, rest) = line.split_at(end);
    word.eq_ignore_ascii_case("error") && !rest.trim_start().starts_with('=')
}

/// Whether ngspice reports with `line` that an analysis did not converge, which ends the analysis:
/// `doAnalyses: TRAN:  Timestep too small; ...` or `doAnalyses: Too many iterations without
/// convergence`. The warnings before it (`singular matrix`, `... stepping failed`) also precede an
/// operating point found by the next method, so they do not tell.
fn is_convergence_line(line: &str) -> bool {
    line.trim()
        .strip_prefix("doAnalyses:")
        .is_some_and(|reason| {
            ["Timestep too small", "Too many iterations"]
                .iter()
                .any(|text| reason.contains(text))
        })
}

/// The lines of `log` that tell why a run failed: errors, aborted analyses and what ngspice
/// reports with them (`doAnalyses: TRAN:  Timestep too small; ...: trouble with node "1"`,
/// `singular matrix:  check node c`), each once, in order.
fn log_summary(log: &str) -> Vec<&str> {
    const REASONS: [&str; 6] = [
        "doAnalyses:",
        "has no AC value",
        "trouble with node",
        "singular matrix",
        "Timestep too small",
        "DC solution failed",
    ];
    let mut summary: Vec<&str> = Vec::new();
    for line in log.lines().map(str::trim) {
        if (is_error_line(line) || REASONS.iter().any(|reason| line.contains(reason)))
            && !summary.contains(&line)
        {
            summary.push(line);
        }
    }
    summary
}

/// The warnings of ngspice in `log`, each once, in order: the lines starting with the word
/// `warning` (`Warning: ...`, and `Warning : IC on non-existent node - x, ignored`, with the line
/// of the deck ngspice names after it; and `Warning: Model issue on line 3 :`, with the `.model` and the
/// parameters that it does not know, each on a line).
fn log_warnings(log: &str) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut lines = log.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        let is_warning = line
            .split_once(':')
            .is_some_and(|(word, _)| word.trim_end().eq_ignore_ascii_case("warning"));
        if !is_warning {
            continue;
        }
        let mut warning = line.to_string();
        if let Some(detail) = lines.next_if(|next| next.starts_with("Please check line")) {
            warning.push_str(". ");
            warning.push_str(detail);
        }
        if line.contains("Model issue on line") {
            let detail = |next: &&str| {
                next.starts_with(".model") || next.starts_with("unrecognized parameter")
            };
            while let Some(detail) = lines.next_if(detail) {
                warning.push_str("\n    ");
                warning.push_str(detail);
            }
        }
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    warnings
}

/// The warning that ngspice did not take the `trtol` of `deck`, which it tells only in a line of `log`
/// that it also prints for the default value (`doc/dev/spice_netlist_format.md` section 6.10).
fn ignored_trtol_warning(deck: &SpiceDeck, log: &str) -> Option<String> {
    (log.contains("Reducing trtol to 1 for xspice") && deck.sets_option("trtol")).then(|| {
        "ngspice takes `trtol` as 1, not as the value in `.options`, because the circuit has XSPICE \
         devices (`A` elements); the command `set xtrtol=<whole number>` before the analyses sets it"
            .to_string()
    })
}

/// The message logged for the `warnings` of a run: the first ones and the number of the others, and
/// where the first of their `nodes` are.
fn warnings_message(warnings: &[String], nodes: &[NodeLocation]) -> String {
    const SHOWN: usize = 5;
    let mut message = String::from("ngspice gave warnings; the results may be wrong:");
    for warning in warnings.iter().take(SHOWN) {
        message.push_str("\n  ");
        message.push_str(warning);
    }
    if warnings.len() > SHOWN {
        let _ = write!(
            message,
            "\n  ... and {} more (Simulation::warnings)",
            warnings.len() - SHOWN
        );
    }
    for node in nodes.iter().take(SHOWN) {
        let _ = write!(message, "\n  {node}");
    }
    if nodes.len() > SHOWN {
        let _ = write!(
            message,
            "\n  ... and {} more nodes (Simulation::warning_nodes)",
            nodes.len() - SHOWN
        );
    }
    message
}

/// The results of a successful run. The run directory is removed when this is dropped.
#[derive(Debug)]
pub struct Simulation {
    dir: TempDir,
    log: String,
    warnings: Vec<String>,
    /// The nodes named in the warnings of ngspice.
    warning_nodes: Vec<NodeLocation>,
    /// The typed analyses of the deck.
    analyses: AnalysisFiles,
    /// The parts of the elements of the deck.
    owners: ElementOwners,
    /// The options of the retry that gave the result.
    retry_options: Option<SimOptions>,
}

impl Simulation {
    /// The output of ngspice.
    pub fn log(&self) -> &str {
        &self.log
    }

    /// The warnings of the run, in this order:
    ///
    /// - those ngspice printed, each once;
    /// - one if the circuit has a switch (`S` or `W`, also in the model of a part) and the deck an
    ///   analysis in which ngspice takes it as open (`ac`, `noise`, `pz`, `sp`);
    /// - one if the deck sets `trtol` and ngspice ignores it
    ///   ([`SimOptions::trtol`](crate::spice::SimOptions::trtol));
    /// - in a co-simulation, those of the models (`DeviceIo::warn`), which start with the name of
    ///   the device and the time.
    ///
    /// They are also logged with [`log::warn!`], those of ngspice once per run.
    ///
    /// ngspice goes on after a warning, and the results may be plausible but wrong: after
    /// `Warning: singular matrix:  check node x`, the node has no DC path to ground and its
    /// operating point is arbitrary. A test of a circuit that should run without any can use
    /// [`Simulation::deny_warnings`]. The texts of ngspice differ between its versions, so do not
    /// compare them with whole lines.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Where the nodes named in the [`warnings`](Simulation::warnings) of ngspice are in the
    /// circuit, each once, in order: the net with the pins on it, or the part whose model has the
    /// node. The names of ngspice are in lowercase, and those of nets without a label
    /// (`net-_c25-pad2_`) do not tell the subcircuit.
    ///
    /// They are logged with the warnings, and are in the error of [`Simulation::deny_warnings`].
    pub fn warning_nodes(&self) -> &[NodeLocation] {
        &self.warning_nodes
    }

    /// The simulation itself if the run gave no [`warnings`](Simulation::warnings), for a test of a
    /// circuit that should run without any:
    ///
    /// ```no_run
    /// # fn f(deck: cuprite_wire::spice::SpiceDeck) -> Result<(), cuprite_wire::spice::SimulationError> {
    /// let sim = deck.run()?.deny_warnings()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Whether ngspice gives a warning can depend on its version. To allow one, look for the others in
    /// [`Simulation::warnings`] instead.
    ///
    /// # Errors
    /// [`SimulationError::Warnings`] with all the warnings and where their nodes are, if there is any.
    /// The run directory is removed, unless the environment variable `CUPRITE_WIRE_KEEP_RUNS` keeps it.
    pub fn deny_warnings(self) -> Result<Self, SimulationError> {
        if self.warnings.is_empty() {
            return Ok(self);
        }
        Err(SimulationError::Warnings {
            warnings: self.warnings,
            nodes: self.warning_nodes,
        })
    }

    /// Adds the warnings of the models of a co-simulation.
    #[cfg(feature = "shared-ngspice")]
    pub(crate) fn add_warnings(&mut self, warnings: Vec<String>) {
        self.warnings.extend(warnings);
    }

    /// The options of the retry that gave this result, in [`Simulator::run_retrying`] those that
    /// made the deck converge; `None` if it is the result of the deck as it is, or was run without
    /// retries.
    pub fn retry_options(&self) -> Option<&SimOptions> {
        self.retry_options.as_ref()
    }

    pub(crate) fn set_retry_options(&mut self, options: SimOptions) {
        self.retry_options = Some(options);
    }

    /// The directory the deck ran in.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Keeps the run directory instead of removing it, and returns its path.
    #[cfg(feature = "shared-ngspice")]
    pub(crate) fn keep_dir(self) -> PathBuf {
        self.dir.keep()
    }

    /// Reads a file written by `wrdata` in the control block.
    ///
    /// # Errors
    /// [`SimulationError::Table`] if the file cannot be read (e.g. no command wrote it) or is not
    /// a `wrdata` table.
    pub fn table(&self, file: &str) -> Result<Table, SimulationError> {
        fs::read_to_string(self.dir.join(file))
            .map_err(|e| e.to_string())
            .and_then(|text| Table::parse(&text))
            .map_err(|reason| SimulationError::Table {
                file: file.to_string(),
                reason,
            })
    }

    /// The result of `analysis`, which the deck ran ([`SpiceDeck::analysis`]).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the deck did not have the analysis or it has no probes,
    /// and [`SimulationError::Table`] if its output cannot be read or has no rows.
    pub fn result<A: Analysis>(&self, analysis: &A) -> Result<A::Output, SimulationError> {
        let file = self.analyses.file(analysis).map_err(|reason| {
            SimulationError::Analysis(format!("{}: {reason}", analysis.command()))
        })?;
        let table = self.table(file)?;
        (analysis.read(table, self)).map_err(|reason| SimulationError::Table {
            file: file.to_string(),
            reason,
        })
    }

    /// The parts of the elements of the deck.
    pub(crate) fn owners(&self) -> &ElementOwners {
        &self.owners
    }

    /// The names of the elements of the circuit with its models expanded, as ngspice writes them
    /// (`r1`, `q.xu1.q3`): only for a deck with one of [`switches::ANALYSES`], which lists them.
    pub(crate) fn expanded_elements(&self) -> io::Result<Vec<String>> {
        let listing = fs::read(self.dir.join(switches::LISTING_FILE))?;
        let listing = String::from_utf8_lossy(&listing);
        Ok(switches::elements(&listing).map(str::to_string).collect())
    }

    /// A value printed as `name = value` (by `meas` or `print`), matched case-insensitively.
    pub fn value(&self, name: &str) -> Option<f64> {
        self.log.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            if !key.trim().eq_ignore_ascii_case(name) {
                return None;
            }
            value.split_whitespace().next()?.parse().ok()
        })
    }

    /// [`Self::value`] for tests.
    ///
    /// # Panics
    /// If the value is not found, with the log of ngspice in the message.
    #[track_caller]
    pub fn expect_value(&self, name: &str) -> f64 {
        self.value(name)
            .unwrap_or_else(|| panic!("{name} not found in the output of ngspice:\n{}", self.log))
    }
}

/// Columns of a `wrdata` file written with `wr_vecnames` and `wr_singlescale`:
/// the scale (time, frequency, ...) followed by one column per real vector.
/// Write complex AC vectors through `vdb()`, `vm()`, `vp()`, `real()` or `imag()`.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
}

impl Table {
    fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let names: Vec<String> = lines
            .next()
            .ok_or("the file is empty")?
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut columns = vec![Vec::new(); names.len()];
        for (i, line) in lines.enumerate() {
            let values: Vec<f64> = line
                .split_whitespace()
                .map(|value| {
                    value
                        .parse()
                        .map_err(|_| format!("row {}: {value:?} is not a number", i + 1))
                })
                .collect::<Result<_, _>>()?;
            if values.len() != names.len() {
                return Err(format!(
                    "row {} has {} values for {} names (complex vectors are written as two columns)",
                    i + 1,
                    values.len(),
                    names.len()
                ));
            }
            for (column, value) in columns.iter_mut().zip(values) {
                column.push(value);
            }
        }
        Ok(Table { names, columns })
    }

    /// The columns, if there are `expected` of them, with rows.
    pub(crate) fn into_columns(self, expected: usize) -> Result<Vec<Vec<f64>>, String> {
        if self.columns.len() != expected {
            return Err(format!(
                "{} columns for {expected} (the scale and the probes)",
                self.columns.len()
            ));
        }
        self.check_rows()?;
        Ok(self.columns)
    }

    /// An error if the table has only its header.
    pub(crate) fn check_rows(&self) -> Result<(), String> {
        if self.scale().is_empty() {
            return Err("no rows".into());
        }
        Ok(())
    }

    /// Vector names as written in the header (e.g. `frequency`, `vdb("/out")`).
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The columns with their names in the header, which may be there more than once.
    pub(crate) fn named_columns(&self) -> impl Iterator<Item = (&str, &[f64])> {
        (self.names.iter().map(String::as_str)).zip(self.columns.iter().map(Vec::as_slice))
    }

    /// The scale (first column).
    pub fn scale(&self) -> &[f64] {
        &self.columns[0]
    }

    /// A column by its name in the header, matched case-insensitively and ignoring double quotes:
    /// ngspice writes `v("/out")` as `v(/out)`, but keeps the quotes of `vdb("/out")`.
    pub fn column(&self, name: &str) -> Option<&[f64]> {
        let normalize = |s: &str| s.replace('"', "").to_ascii_lowercase();
        let name = normalize(name);
        let index = self.names.iter().position(|n| normalize(n) == name)?;
        Some(&self.columns[index])
    }

    /// The value of a column at `x` on the scale, interpolated linearly
    /// (`None` outside the scale or for an unknown column).
    pub fn interpolate(&self, name: &str, x: f64) -> Option<f64> {
        interpolate(self.scale(), self.column(name)?, x)
    }
}

/// `x`, or the end of the scale from `first` to `last` (in either direction) that `x` is outside of
/// by a rounding error only: ngspice adds up the steps, so the last point of an analysis to 4 ms may
/// be at 3.9999999999999996 ms.
pub(crate) fn within_rounding(x: f64, first: f64, last: f64) -> f64 {
    const RELATIVE: f64 = 1e-9;
    let (low, high) = (first.min(last), first.max(last));
    if x < low && low - x <= low.abs() * RELATIVE {
        low
    } else if x > high && x - high <= high.abs() * RELATIVE {
        high
    } else {
        x
    }
}

/// The value of `ys` at `x` on the scale `xs`, interpolated linearly (`None` outside the scale, but
/// for a rounding error).
pub(crate) fn interpolate(xs: &[f64], ys: &[f64], x: f64) -> Option<f64> {
    let x = within_rounding(x, *xs.first()?, *xs.last()?);
    let i = xs
        .windows(2)
        .position(|w| (w[0] <= x && x <= w[1]) || (w[1] <= x && x <= w[0]))?;
    let (x0, x1, y0, y1) = (xs[i], xs[i + 1], ys[i], ys[i + 1]);
    Some(if x1 == x0 {
        y0
    } else {
        y0 + (y1 - y0) * (x - x0) / (x1 - x0)
    })
}

/// An error running a deck or reading its results.
#[derive(Debug)]
#[non_exhaustive]
pub enum SimulationError {
    /// ngspice cannot be run. The run directory, if any, is removed.
    Io(io::Error),
    /// ngspice failed or printed an error. The run directory is kept. The message starts with
    /// the lines of the log that tell why (errors, `Timestep too small`, `trouble with node`,
    /// `singular matrix`, ...) and where the nodes they name are, followed by the whole log.
    #[non_exhaustive]
    Ngspice {
        /// The output of ngspice.
        log: String,
        /// The run directory, with the deck (`deck.cir`) to reproduce the run.
        dir: PathBuf,
        /// The options [`Simulator::run_retrying`] or [`SpiceDeck::run_retrying_if`] tried after
        /// this run without success. Empty for a run without retries.
        retries: Vec<SimOptions>,
        /// Where the nodes named in the lines of the log that tell why are in the circuit.
        nodes: Vec<NodeLocation>,
    },
    /// A `wrdata` file cannot be read, or not as a table: the file of [`Simulation::table`], or the
    /// output of a typed analysis ([`Simulation::result`]) that has the wrong columns or no rows.
    Table {
        /// The file name passed to [`Simulation::table`], or the output file of the analysis.
        file: String,
        /// Why it cannot be read.
        reason: String,
    },
    /// The result of a typed analysis cannot be read: the deck did not have the analysis, the
    /// analysis has no probes, or it has no such probe.
    Analysis(String),
    /// The run succeeded, but gave warnings, which [`Simulation::deny_warnings`] or
    /// `BenchResult::deny_warnings` does not accept.
    #[non_exhaustive]
    Warnings {
        /// The warnings ([`Simulation::warnings`]), at least one.
        warnings: Vec<String>,
        /// Where the nodes named in the warnings are in the circuit ([`Simulation::warning_nodes`]).
        nodes: Vec<NodeLocation>,
    },
    /// The ngspice shared library cannot be loaded or used.
    #[cfg(feature = "shared-ngspice")]
    SharedLibrary(String),
    /// The models of a co-simulation do not match the devices of the deck, or the run cannot be
    /// co-simulated (e.g. a pin's node is not saved). Reported instead of an error of ngspice the
    /// run may also have had. The run directory, if the run started, is kept.
    #[cfg(feature = "shared-ngspice")]
    Cosimulation {
        /// What is wrong, followed by the warnings the models gave before it, if any.
        reason: String,
        /// The run directory, with the deck to reproduce the run; `None` if the run did not
        /// start.
        dir: Option<PathBuf>,
    },
}

impl SimulationError {
    /// Whether ngspice failed because an analysis did not converge (`Timestep too small`,
    /// `Too many iterations without convergence`), which other [`SimOptions`] may solve, rather than
    /// because of a mistake in the deck. [`Simulator::run_retrying`] retries these errors.
    ///
    /// Some mistakes in a circuit, such as two voltage sources in parallel, also show up as an
    /// operating point that does not converge.
    pub fn is_convergence(&self) -> bool {
        matches!(self, SimulationError::Ngspice { log, .. } if log.lines().any(is_convergence_line))
    }
}

impl fmt::Display for SimulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimulationError::Io(e) => write!(f, "cannot run ngspice: {e}"),
            SimulationError::Ngspice {
                log,
                dir,
                retries,
                nodes,
            } => {
                writeln!(
                    f,
                    "ngspice reported an error (run directory: {})",
                    dir.display()
                )?;
                let summary = log_summary(log);
                if !summary.is_empty() || !retries.is_empty() {
                    for line in summary {
                        writeln!(f, "  {line}")?;
                    }
                    for node in nodes {
                        writeln!(f, "  {node}")?;
                    }
                    if !retries.is_empty() {
                        writeln!(f, "  retried without success with:")?;
                        for options in retries {
                            writeln!(f, "    {options}")?;
                        }
                    }
                    writeln!(f, "log:")?;
                }
                f.write_str(log)
            }
            SimulationError::Table { file, reason } => write!(f, "cannot read {file}: {reason}"),
            SimulationError::Analysis(reason) => write!(f, "cannot read the result of {reason}"),
            SimulationError::Warnings { warnings, nodes } => {
                write!(f, "the run gave warnings, which are denied here:")?;
                for warning in warnings {
                    write!(f, "\n  {warning}")?;
                }
                for node in nodes {
                    write!(f, "\n  {node}")?;
                }
                Ok(())
            }
            #[cfg(feature = "shared-ngspice")]
            SimulationError::SharedLibrary(reason) => {
                write!(f, "cannot use the ngspice shared library: {reason}")
            }
            #[cfg(feature = "shared-ngspice")]
            SimulationError::Cosimulation { reason, dir } => {
                write!(f, "cannot co-simulate: {reason}")?;
                if let Some(dir) = dir {
                    write!(f, " (run directory: {})", dir.display())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for SimulationError {}

impl From<io::Error> for SimulationError {
    fn from(e: io::Error) -> Self {
        SimulationError::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_parts::{deck_of, rc_filter};

    fn simulation(log: &str) -> Simulation {
        Simulation {
            dir: TempDir::new("sim").unwrap(),
            log: log.to_string(),
            warnings: log_warnings(log),
            warning_nodes: Vec::new(),
            analyses: AnalysisFiles::default(),
            owners: deck_of(&rc_filter()).netlist().element_owners(),
            retry_options: None,
        }
    }

    /// Where the first nodes are is after the warnings, with the number of the others.
    #[test]
    fn test_nodes_in_warnings_message() {
        let node = |i: usize| NodeLocation {
            node: format!("n{i}"),
            net: Some(format!("/N{i}")),
            parts: Vec::new(),
        };
        let nodes: Vec<_> = (1..=8).map(node).collect();
        let lines = |count: usize| -> Vec<String> {
            let message = warnings_message(&["Warning: x".into()], &nodes[..count]);
            message.lines().skip(1).map(str::to_string).collect()
        };
        let first = ["  Warning: x", "  the node \"n1\" is the net \"/N1\": "];
        assert_eq!(lines(1), first);
        assert_eq!(lines(5).len(), 6);
        let lines = lines(8);
        assert_eq!(lines.len(), 7);
        assert_eq!(
            lines[6],
            "  ... and 3 more nodes (Simulation::warning_nodes)"
        );
    }

    #[test]
    fn test_value() {
        let sim = simulation("Note: ...\nf3db                =  1.591549e+03\n");
        assert_eq!(sim.value("F3DB"), Some(1591.549));
        assert_eq!(sim.expect_value("f3db"), 1591.549);
        assert_eq!(sim.value("gain"), None);
    }

    #[test]
    #[should_panic(expected = "gain not found in the output of ngspice:\nNote: ...")]
    fn test_expect_value_panics_with_the_log() {
        simulation("Note: ...\n").expect_value("gain");
    }

    /// A table without rows (e.g. from an analysis that stopped) is an error, not a panic.
    #[test]
    fn test_result_without_rows() {
        use crate::spice::analysis::{Op, Probe};
        let op = Op::new().probe(&Probe::of_expression("v(out)"));
        let mut sim = simulation("");
        sim.analyses.push(&op, Some("op.txt".into()));
        fs::write(sim.dir().join("op.txt"), "v(out) v(out)\n").unwrap();
        match sim.result(&op) {
            Err(SimulationError::Table { file, reason }) => {
                assert_eq!((file.as_str(), reason.as_str()), ("op.txt", "no rows"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// The run directory is kept when ngspice reports an error.
    #[test]
    fn test_run_dir_kept_on_error() {
        let dir = TempDir::new("sim").unwrap();
        let path = dir.to_path_buf();
        let error = finish_run(
            &deck_of(&rc_filter()),
            dir,
            "Error: no circuit loaded.".into(),
            true,
        )
        .unwrap_err();
        assert!(matches!(&error, SimulationError::Ngspice { dir, .. } if *dir == path));
        assert!(path.is_dir());
        fs::remove_dir(&path).unwrap();
    }

    #[test]
    fn test_log_summary() {
        let log = "Note: No compatibility mode selected!\n\
            Initial Transient Solution\n\
            doAnalyses: TRAN:  Timestep too small; time = 0.000200158, timestep = 1.25e-18: \
            trouble with node \"1\"\n\
            tran simulation(s) aborted\n\
            No. of Data Rows : 247\n";
        assert_eq!(
            log_summary(log),
            [
                "doAnalyses: TRAN:  Timestep too small; time = 0.000200158, timestep = 1.25e-18: \
                 trouble with node \"1\"",
                "tran simulation(s) aborted",
            ]
        );
        let log = "Warning: singular matrix:  check node c\n\
            Note: Starting dynamic gmin stepping\n\
            Warning: singular matrix:  check node c\n\
            Error: The operating point could not be simulated successfully.\n\
            doAnalyses: Too many iterations without convergence\n\
            op simulation(s) aborted\n";
        assert_eq!(
            log_summary(log),
            [
                "Warning: singular matrix:  check node c",
                "Error: The operating point could not be simulated successfully.",
                "doAnalyses: Too many iterations without convergence",
                "op simulation(s) aborted",
            ]
        );
        let error = SimulationError::Ngspice {
            log: log.into(),
            dir: "/run".into(),
            retries: Vec::new(),
            nodes: Vec::new(),
        };
        assert!(error.is_convergence());
        assert!(
            error.to_string().starts_with(
                "ngspice reported an error (run directory: /run)\n  \
                 Warning: singular matrix:  check node c\n"
            ),
            "{error}"
        );
        assert!(
            error.to_string().contains("\nlog:\nWarning: singular"),
            "{error}"
        );
    }

    #[test]
    fn test_is_convergence() {
        let is_convergence = |log: &str| {
            SimulationError::Ngspice {
                log: log.into(),
                dir: "/run".into(),
                retries: Vec::new(),
                nodes: Vec::new(),
            }
            .is_convergence()
        };
        // As ngspice 44.2 prints them.
        for line in [
            "doAnalyses: TRAN:  Timestep too small; initial timepoint: trouble with node \"a\"",
            "doAnalyses: OP:  Timestep too small; cause unrecorded.",
            "doAnalyses: AC:  Timestep too small; frequency = 0: trouble with node \"a\"",
            "doAnalyses: DC:  Timestep too small;  v1 = 0.6: trouble with node \"a\"",
            "doAnalyses: Too many iterations without convergence",
        ] {
            assert!(is_convergence(&format!("Note: ...\n{line}\n")), "{line}");
        }
        // An operating point found by the last method, and then a mistake.
        assert!(!is_convergence(
            "Warning: singular matrix:  check node mid\n\
             Warning: source stepping failed\n\
             Note: Transient op started\n\
             Note: Transient op finished successfully\n\
             Error: no such vector nosuch\n"
        ));
        assert!(!is_convergence(
            "doAnalyses: ac input not found\nnoise simulation(s) aborted\n"
        ));
        assert!(!SimulationError::Analysis("Timestep too small".into()).is_convergence());
    }

    #[test]
    fn test_log_warnings() {
        // As ngspice 44.2 prints them, with blank lines in between.
        let log = "Warning: singular matrix:  check node mid\n\n\
            Note: Starting dynamic gmin stepping\n\
            Warning: singular matrix:  check node mid\n\n\
            Warning: Dynamic gmin stepping failed\n\
            Warning : IC on non-existent node - outt, ignored\n   \
            Please check line .ic v(outt)=1\n\
            Warning: Model issue on line 3 :\n  \
            .model m d(a=1 b=2) ...\n\
            unrecognized parameter (a) - ignored\n\
            unrecognized parameter (b) - ignored\n\n\
            warning: lowercase\n\
            Note: a Warning: inside a line\n\
            warnings: none\n\
            warning_level = 1.0\n";
        assert_eq!(
            simulation(log).warnings(),
            [
                "Warning: singular matrix:  check node mid",
                "Warning: Dynamic gmin stepping failed",
                "Warning : IC on non-existent node - outt, ignored. Please check line .ic v(outt)=1",
                "Warning: Model issue on line 3 :\n    .model m d(a=1 b=2) ...\n    \
                 unrecognized parameter (a) - ignored\n    unrecognized parameter (b) - ignored",
                "warning: lowercase",
            ]
        );
        assert!(simulation("Note: ...\n").warnings().is_empty());
    }

    #[test]
    fn test_warnings_message() {
        let warnings: Vec<String> = (1..=7).map(|i| format!("Warning: {i}")).collect();
        let header = "ngspice gave warnings; the results may be wrong:";
        assert_eq!(
            warnings_message(&warnings[..1], &[]),
            format!("{header}\n  Warning: 1")
        );
        let message = warnings_message(&warnings, &[]);
        assert!(
            message.contains("Warning: 5\n  ... and 2 more"),
            "{message}"
        );
        assert!(!message.contains("Warning: 6"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn test_output_log() {
        use std::os::unix::process::ExitStatusExt;
        let log = |stdout: &str, stderr: &str| {
            output_log(&std::process::Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: stdout.into(),
                stderr: stderr.into(),
            })
        };
        assert_eq!(log("out", "err"), "out\nerr");
        assert_eq!(log("out\n", "err"), "out\nerr");
        assert_eq!(log("out", ""), "out");
        assert_eq!(log("", "err"), "err");
    }

    #[test]
    fn test_is_error_line() {
        assert!(is_error_line("Error: unknown subckt: x1 out 0 nosuch"));
        assert!(is_error_line("  ERROR on line 3"));
        assert!(is_error_line("error"));
        assert!(!is_error_line(
            "error_max           =  1.000000e+00 at=  5.000000e-03"
        ));
        assert!(!is_error_line("error               =  1.000000e+00"));
        assert!(!is_error_line("errors: none"));
        assert!(!is_error_line("PPerror: syntax error in line segment"));
        assert!(!is_error_line("Warning: error ignored"));
        assert!(is_error_line("tran simulation(s) aborted"));
        assert!(is_error_line("op simulation(s) aborted  "));
    }

    #[test]
    fn test_parse_table() {
        let text = " frequency       vdb(\"/out\")    \n 1.0e+01 -1.5e-02 \n 1.0e+02 -3.0e+00 \n";
        let table = Table::parse(text).unwrap();
        assert_eq!(table.names(), ["frequency", "vdb(\"/out\")"]);
        assert_eq!(table.scale(), [10.0, 100.0]);
        assert_eq!(table.column("VDB(\"/out\")"), Some(&[-0.015, -3.0][..]));
        assert_eq!(table.column("vdb(/out)"), table.column("vdb(\"/out\")"));
        assert_eq!(
            table.interpolate("vdb(\"/out\")", 55.0),
            Some(-0.015 + (-3.0 + 0.015) * 0.5)
        );
        assert_eq!(table.interpolate("vdb(\"/out\")", 1000.0), None);
        assert!(Table::parse("x y\n1 2 3\n").is_err());
        assert!(Table::parse("").is_err());
    }
}
