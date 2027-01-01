//! A SPICE deck: a netlist with the analyses of a test bench.

use std::{borrow::Cow, fmt};

#[cfg(feature = "shared-ngspice")]
use std::path::Path;

#[cfg(feature = "shared-ngspice")]
use crate::spice::{spice_path, value::parse_spice_number};

use crate::spice::{
    Ngspice, Simulation, SimulationError, Simulator, SpiceNetlist,
    analysis::{Analysis, AnalysisCommand},
    options::{Optran, SimOptions},
    retry, spice_number, switches,
    terminals::initial_voltages,
};

/// Front-end settings written at the start of the control block, so that `wrdata` writes
/// a header line and one shared scale column ([`Simulation::table`] reads that form), with 16
/// digits (the 9 digits of the default lose an edge of 100 ps at 100 ms).
const CONTROL_PREAMBLE: [&str; 4] = [
    "set filetype=ascii",
    "set wr_singlescale",
    "set wr_vecnames",
    "set numdgt=15",
];

/// A [`SpiceNetlist`] with dot directives (`.options`, `.tran ...`) and a `.control` block.
/// Analyses belong to the test, not to the circuit, so the same netlist can be simulated
/// in different ways.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiceDeck {
    netlist: SpiceNetlist,
    directives: Vec<String>,
    control: Vec<String>,
    analyses: AnalysisFiles,
    /// The `optran` command, written before the other control commands.
    optran: Option<String>,
}

/// The typed analyses of a deck, each with the file `wrdata` writes its probes into.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AnalysisFiles(
    /// The identity of each analysis with its file (`None` without probes).
    Vec<(u64, Option<String>)>,
);

impl AnalysisFiles {
    /// Whether the deck has `analysis`.
    pub(crate) fn contains(&self, analysis: &dyn AnalysisCommand) -> bool {
        self.0.iter().any(|(id, _)| *id == analysis.id())
    }

    /// The file of the probes of `analysis`, or why there is none.
    pub(crate) fn file(&self, analysis: &dyn AnalysisCommand) -> Result<&str, &'static str> {
        self.0
            .iter()
            .find(|(id, _)| *id == analysis.id())
            .ok_or("the deck did not have the analysis")?
            .1
            .as_deref()
            .ok_or("the analysis has no probes")
    }

    /// Adds `analysis`, whose probes `wrdata` writes into `file`.
    pub(crate) fn push(&mut self, analysis: &dyn AnalysisCommand, file: Option<String>) {
        self.0.push((analysis.id(), file));
    }
}

impl SpiceDeck {
    /// A deck of `netlist` without directives or control commands.
    pub fn new(netlist: SpiceNetlist) -> Self {
        SpiceDeck {
            netlist,
            directives: Vec::new(),
            control: Vec::new(),
            analyses: AnalysisFiles::default(),
            optran: None,
        }
    }

    /// The netlist of the circuit.
    pub fn netlist(&self) -> &SpiceNetlist {
        &self.netlist
    }

    /// Adds a line after the elements, e.g. `.options reltol=1e-4`, `.ic v(/out)=0` or `.tran 1u 1m`.
    ///
    /// The line is written as it is, and ngspice ignores some lines about a node that does not
    /// exist. Take the name of a node from [`SpiceNetlist::node`] of [`SpiceDeck::netlist`], which
    /// also knows the aliases of [`CircuitBuilder::sim_alias`]: the node has the name of the net,
    /// not of the alias. [`SpiceDeck::initial_condition`] and [`SpiceDeck::nodeset`] write `.ic` and
    /// `.nodeset` for a node of the circuit, or the name of a net or an alias, and check it.
    ///
    /// [`CircuitBuilder::sim_alias`]: crate::circuit::CircuitBuilder::sim_alias
    pub fn directive(mut self, line: impl Into<String>) -> Self {
        self.directives.push(line.into());
        self
    }

    /// Adds `.temp <celsius>`: the temperature of the circuit, 27 °C by default. It takes
    /// precedence over `.options temp=` wherever the lines are, and the last `.temp` wins.
    ///
    /// # Panics
    /// If `celsius` is not finite.
    #[track_caller]
    pub fn temperature(self, celsius: f64) -> Self {
        let line = format!(".temp {}", spice_number(celsius));
        self.directive(line)
    }

    /// Adds the `.options` line of `options`, if any. Of an option given twice, in one or several
    /// lines, the last value wins.
    pub fn options(self, options: SimOptions) -> Self {
        if options.is_empty() {
            self
        } else {
            self.directive(options.to_string())
        }
    }

    /// Finds the operating points by a transient analysis (`optran`), e.g. with the sources
    /// ramped up from 0, for circuits whose operating point does not converge otherwise. The
    /// command goes at the start of the `.control` block, before the analyses; a later call
    /// replaces it. Without control commands, the block runs the analyses of the directives
    /// (`run`).
    pub fn optran(mut self, optran: Optran) -> Self {
        self.optran = Some(optran.command());
        self
    }

    /// Adds ngspice front-end commands to the `.control` block, e.g. `ac dec 10 1 1Meg`,
    /// `wrdata ac.txt vdb("/out")` or `meas ac f3db WHEN vdb("/out")=-3`.
    ///
    /// The block starts with `set filetype=ascii`, `set wr_singlescale`, `set wr_vecnames` and
    /// `set numdgt=15`, and ends with `quit`. With an analysis in which ngspice takes switches as
    /// open (`ac`, `noise`, `pz`, `sp`), it also writes the expanded circuit into a file
    /// (`listing e`), from which [`Simulation::warnings`] tells whether there are any.
    /// Quote node names containing `/` or `-` in expressions: `v("/out")`.
    /// Take the names of nodes from [`SpiceNetlist::node`], as for [`SpiceDeck::directive`].
    pub fn control<S: Into<String>>(mut self, commands: impl IntoIterator<Item = S>) -> Self {
        self.control.extend(commands.into_iter().map(Into::into));
        self
    }

    /// Adds `analysis` to the `.control` block, after the commands added before it, with a `wrdata`
    /// command recording its probes (or its output, for [`Noise`](crate::spice::analysis::Noise)).
    /// Read the result with [`Simulation::result`].
    ///
    /// # Panics
    /// If the deck already has the analysis.
    #[track_caller]
    pub fn analysis(mut self, analysis: &impl Analysis) -> Self {
        assert!(
            !self.analyses.contains(analysis),
            "the deck already has the analysis {}",
            analysis.command()
        );
        let file = format!("analysis{}.txt", self.analyses.0.len() + 1);
        self.control.extend(analysis.setup_commands());
        self.control.push(analysis.command());
        let output = analysis.output_commands(&file);
        let file = (!output.is_empty()).then(|| {
            self.control.extend(output);
            file
        });
        self.analyses.push(analysis, file);
        self
    }

    /// The typed analyses with their output files.
    pub(crate) fn analyses(&self) -> &AnalysisFiles {
        &self.analyses
    }

    pub(crate) fn has_control(&self) -> bool {
        !self.control.is_empty() || self.optran.is_some()
    }

    /// Runs the deck with `ngspice` from `PATH` ([`Ngspice::default`]).
    ///
    /// # Errors
    /// See [`Ngspice::run`].
    pub fn run(&self) -> Result<Simulation, SimulationError> {
        Ngspice::default().run(self)
    }

    /// [`SpiceDeck::run`], and again with each of `options` in turn while the deck does not
    /// converge. See [`Simulator::run_retrying`], which does the same with another simulator.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceDeck, options::{Method, SimOptions}};
    /// # fn example(deck: SpiceDeck) -> Result<(), cuprite_wire::spice::SimulationError> {
    /// let sim = deck.run_retrying(&[
    ///     SimOptions::new().method(Method::Gear),
    ///     SimOptions::new().method(Method::Gear).itl4(100).reltol(3e-3),
    /// ])?;
    /// if let Some(options) = sim.retry_options() {
    ///     println!("converged only with {options}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// See [`Simulator::run_retrying`].
    ///
    /// # Panics
    /// If one of `options` is empty.
    #[track_caller]
    pub fn run_retrying(&self, options: &[SimOptions]) -> Result<Simulation, SimulationError> {
        Ngspice::default().run_retrying(self, options)
    }

    /// [`SpiceDeck::run_retrying`] with a closure that runs the deck it is given: for a run that
    /// needs something new at each attempt, such as the models of a co-simulation.
    ///
    /// Make the models in the closure. Models made outside would start a retry in the state the
    /// failed attempt left them in. To read a model after the run, move it out of the closure:
    /// what is left there is the one of the last attempt.
    ///
    #[cfg_attr(feature = "shared-ngspice", doc = "```no_run")]
    #[cfg_attr(not(feature = "shared-ngspice"), doc = "```ignore")]
    /// # use cuprite_wire::spice::{SpiceDeck, options::{Method, SimOptions}};
    /// # use cuprite_wire::spice::cosim::{DeviceIo, DeviceModel, DeviceModels};
    /// # #[derive(Default)]
    /// # struct Mcu { steps: usize }
    /// # impl DeviceModel for Mcu { fn step(&mut self, _: &mut DeviceIo<'_>) { self.steps += 1; } }
    /// # fn example(deck: SpiceDeck) -> Result<(), cuprite_wire::spice::SimulationError> {
    /// let mut last = None;
    /// let sim = deck.run_retrying_by(&[SimOptions::new().method(Method::Gear)], |deck| {
    ///     let mut mcu = Mcu::default();
    ///     let result = deck.run_with(DeviceModels::new().with("mcu", &mut mcu));
    ///     last = Some(mcu);
    ///     result
    /// })?;
    /// println!("{} steps, retried with {:?}", last.unwrap().steps, sim.retry_options());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Those of `run`, retried as by [`Simulator::run_retrying`].
    ///
    /// # Panics
    /// If one of `options` is empty.
    #[track_caller]
    pub fn run_retrying_by(
        &self,
        options: &[SimOptions],
        run: impl FnMut(&SpiceDeck) -> Result<Simulation, SimulationError>,
    ) -> Result<Simulation, SimulationError> {
        retry::run_retrying(run, self, options)
    }

    /// [`SpiceDeck::run_retrying_by`] with the choice of what to retry: the deck runs with each of
    /// `options` in turn while `retry` is true for the result, which may also be a success with
    /// warnings. The first result for which it is false is returned.
    ///
    /// ngspice may find an operating point only after some of its methods failed, with a warning
    /// for each. The result is right, but a test that allows no warnings fails; options that skip
    /// these methods avoid the warnings:
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceDeck, options::SimOptions};
    /// # fn example(deck: SpiceDeck) -> Result<(), cuprite_wire::spice::SimulationError> {
    /// let sim = deck.run_retrying_if(
    ///     &[SimOptions::new().other("gminsteps", "0")],
    ///     |result| match result {
    ///         // Only the warnings of the methods: another one is not for other options to solve.
    ///         Ok(sim) => {
    ///             let mut warnings = sim.warnings().iter();
    ///             !sim.warnings().is_empty() && warnings.all(|w| w.ends_with("stepping failed"))
    ///         }
    ///         Err(error) => error.is_convergence(),
    ///     },
    ///     |deck| deck.run(),
    /// )?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// **Do not retry on every warning.** Options may remove the warning and leave the mistake: for
    /// a net between two capacitors, whose DC voltage nothing sets, `rshunt=1e12` removes `singular
    /// matrix`, and the operating point is still not that of the circuit.
    ///
    /// If `retry` is true for every result, the one of the deck as it is is returned: its
    /// success with the warnings, or its error with the options tried (`retries` of
    /// [`SimulationError::Ngspice`]).
    ///
    /// # Errors
    /// Those of `run`: the first one for which `retry` is false, or that of the deck as it is.
    ///
    /// # Panics
    /// If one of `options` is empty.
    #[track_caller]
    pub fn run_retrying_if(
        &self,
        options: &[SimOptions],
        retry: impl FnMut(&Result<Simulation, SimulationError>) -> bool,
        run: impl FnMut(&SpiceDeck) -> Result<Simulation, SimulationError>,
    ) -> Result<Simulation, SimulationError> {
        retry::run_retrying_if(run, self, options, retry)
    }
}

/// What a `tran` command says about the time points of its analysis.
#[cfg(feature = "shared-ngspice")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TransientCommand {
    /// The stop time; `None` if it is not a number (a variable).
    pub(crate) stop: Option<f64>,
    /// Whether the analysis starts without an operating point (`uic`), and has no start time of
    /// the recording (`tstart`) other than 0: ngspice gives its first point one time step after
    /// 0, rather than at 0.
    pub(crate) starts_after_zero: bool,
}

#[cfg(feature = "shared-ngspice")]
impl TransientCommand {
    /// The analysis of `line`, if it is a `command` (`tran` or `.tran`):
    /// `tran <step> <stop> [<start> [<max step>]] [uic]`.
    fn parse(line: &str, command: &str) -> Option<Self> {
        let is_uic = |word: &str| word.eq_ignore_ascii_case("uic");
        let mut words = line.split_whitespace();
        if !words.next()?.eq_ignore_ascii_case(command) {
            return None;
        }
        let uic = words.clone().any(is_uic);
        let mut times = words.take_while(|word| !is_uic(word)).skip(1);
        let stop = times.next().and_then(parse_spice_number);
        let from_zero = times
            .next()
            .is_none_or(|start| parse_spice_number(start) == Some(0.0));
        Some(TransientCommand {
            stop,
            starts_after_zero: uic && from_zero,
        })
    }
}

#[cfg(feature = "shared-ngspice")]
/// Front-end commands whose first argument is an output file.
const OUTPUT_COMMANDS: [&str; 3] = ["wrdata", "write", "wrs2p"];

#[cfg(feature = "shared-ngspice")]
/// The file `write` writes when it is given none.
const DEFAULT_RAW_FILE: &str = "rawspice.raw";

impl SpiceDeck {
    #[cfg(feature = "shared-ngspice")]
    /// The first control command that runs in the background thread of the shared library
    /// (`bg_run`, `bg_halt`, ...), which the runs of [`SharedNgspice`](crate::spice::SharedNgspice)
    /// do not wait for.
    pub(crate) fn background_command(&self) -> Option<&str> {
        self.control
            .iter()
            .flat_map(|commands| commands.lines())
            .filter_map(|line| line.split_whitespace().next())
            .find(|command| {
                command
                    .get(..3)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bg_"))
            })
    }

    /// The transient analyses in the order they run.
    #[cfg(feature = "shared-ngspice")]
    pub(crate) fn transients(&self) -> Vec<TransientCommand> {
        self.analyses_run(
            |line| TransientCommand::parse(line, ".tran"),
            |line| TransientCommand::parse(line, "tran"),
        )
    }

    /// Whether an `.options` line of the deck, or a continuation of one, sets `option`.
    pub(crate) fn sets_option(&self, option: &str) -> bool {
        self.directives.iter().any(|d| sets_option(d, option))
    }

    /// The analyses the deck runs in which ngspice takes switches as open ([`switches::ANALYSES`]),
    /// each once.
    pub(crate) fn small_signal_analyses(&self) -> Vec<&'static str> {
        let named = |word: &str| {
            (switches::ANALYSES.into_iter()).find(|name| word.eq_ignore_ascii_case(name))
        };
        let mut analyses = self.analyses_run(
            |line| named(first_word(line).strip_prefix('.')?),
            |line| named(first_word(line)),
        );
        analyses.sort_unstable();
        analyses.dedup();
        analyses
    }

    /// The analyses in the order they run: what `command` reads of the commands of the control
    /// block, and `directive` of the directives where they run (without control commands, or at a
    /// `run` command).
    fn analyses_run<T: Copy>(
        &self,
        directive: impl Fn(&str) -> Option<T>,
        command: impl Fn(&str) -> Option<T>,
    ) -> Vec<T> {
        let directives: Vec<T> = (self.directives.iter())
            .flat_map(|directives| directives.lines())
            .filter_map(directive)
            .collect();
        if self.control.is_empty() {
            return directives;
        }
        let mut analyses = Vec::new();
        for line in self.control.iter().flat_map(|commands| commands.lines()) {
            if let Some(analysis) = command(line) {
                analyses.push(analysis);
            } else if first_word(line).eq_ignore_ascii_case("run") {
                analyses.extend(&directives);
            }
        }
        analyses
    }

    #[cfg(feature = "shared-ngspice")]
    /// The deck for the ngspice shared library, which runs in the working directory of the
    /// process: relative output files of `wrdata`, `write` and `wrs2p` are put in `dir`, and the
    /// control block does not end with `quit` (which would make the library exit).
    pub(crate) fn for_shared_library(&self, dir: &Path) -> String {
        let mut text = String::new();
        let listing = spice_path(&dir.join(switches::LISTING_FILE));
        self.write(
            &mut text,
            |command| output_in(command, dir),
            &listing,
            false,
        )
        .expect("writing to a String does not fail");
        text
    }

    /// Writes the deck, with `command` applied to the commands of the control block. The expanded
    /// circuit is listed into `listing` if [`switches::warning`] needs it.
    fn write<'a>(
        &'a self,
        f: &mut impl fmt::Write,
        command: impl Fn(&'a str) -> Cow<'a, str>,
        listing: &str,
        quit: bool,
    ) -> fmt::Result {
        let listing =
            (!self.small_signal_analyses().is_empty()).then(|| switches::listing_command(listing));
        self.netlist.fmt_body(f)?;
        let inner_nodes = self.netlist.inner_nodes();
        for directive in &self.directives {
            writeln!(f, "{directive}")?;
            for line in initial_voltages(directive, &inner_nodes) {
                writeln!(f, "{line}")?;
            }
        }
        if self.has_control() {
            writeln!(f, ".control")?;
            // Without control commands, the analyses of the directives run after `optran`.
            let run = self.control.is_empty().then_some("run");
            for line in CONTROL_PREAMBLE {
                writeln!(f, "{line}")?;
            }
            if let Some(listing) = listing {
                writeln!(f, "{listing}")?;
            }
            for line in (self.optran.as_deref().into_iter())
                .chain(self.control.iter().map(String::as_str))
                .chain(run)
            {
                writeln!(f, "{}", command(line))?;
            }
            if quit {
                writeln!(f, "quit")?;
            }
            writeln!(f, ".endc")?;
        } else if let Some(listing) = listing {
            // The analyses of the directives run after the block, as without one.
            writeln!(f, ".control\n{listing}\n.endc")?;
        }
        writeln!(f, ".end")
    }
}

/// The first word of a line, empty if it has none.
/// [`SpiceDeck::sets_option`] for the lines of `directive`.
fn sets_option(directive: &str, option: &str) -> bool {
    let mut in_options = false;
    directive.lines().any(|line| {
        let line = line.trim_start();
        let continued = line.strip_prefix('+');
        if continued.is_none() {
            let word = first_word(line);
            in_options = [".option", ".options", ".opt"]
                .iter()
                .any(|name| word.eq_ignore_ascii_case(name));
        }
        in_options
            && (continued.unwrap_or(line))
                .split(|c: char| c.is_whitespace() || c == '=')
                .any(|word| word.eq_ignore_ascii_case(option))
    })
}

fn first_word(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or_default()
}

#[cfg(feature = "shared-ngspice")]
/// `commands`, one on each line, with the output files put in `dir` as by [`output_line_in`].
fn output_in<'a>(commands: &'a str, dir: &Path) -> Cow<'a, str> {
    if !commands.contains('\n') {
        return output_line_in(commands, dir);
    }
    let lines: Vec<_> = (commands.split('\n'))
        .map(|line| output_line_in(line, dir))
        .collect();
    Cow::Owned(lines.join("\n"))
}

#[cfg(feature = "shared-ngspice")]
/// The line `command` with its output file put in `dir`, if it is an output command with a
/// relative file.
fn output_line_in<'a>(command: &'a str, dir: &Path) -> Cow<'a, str> {
    let split = |s: &'a str| {
        let s = s.trim_start();
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        (&s[..end], &s[end..])
    };
    let (name, rest) = split(command);
    let (file, rest) = split(rest);
    if !OUTPUT_COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(name)) {
        return Cow::Borrowed(command);
    }
    // `write` without a file writes the default raw file of ngspice.
    let file = match file {
        "" if name.eq_ignore_ascii_case("write") => DEFAULT_RAW_FILE,
        "" => return Cow::Borrowed(command),
        file if Path::new(file).is_absolute() => return Cow::Borrowed(command),
        file => file,
    };
    Cow::Owned(format!("{name} {}{rest}", spice_path(&dir.join(file))))
}

impl fmt::Display for SpiceDeck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, Cow::Borrowed, switches::LISTING_FILE, true)
    }
}

#[cfg(all(test, feature = "shared-ngspice"))]
mod tests {
    use super::*;

    #[test]
    fn test_sets_option() {
        for directive in [
            ".options reltol=1e-3 trtol=20",
            ".OPTION TRTOL = 20",
            ".options reltol=1e-3\n+ trtol=20",
            ".opt reltol=1e-3\n+abstol=1n\n  +trtol=20",
        ] {
            assert!(sets_option(directive, "trtol"), "{directive}");
        }
        for directive in [
            ".options reltol=1e-3",
            ".param trtol=20",
            ".options reltol=1e-3\n.param a=1\n+ trtol=20",
        ] {
            assert!(!sets_option(directive, "trtol"), "{directive}");
        }
    }

    #[test]
    fn test_output_in() {
        let dir = Path::new("/run/dir");
        assert_eq!(
            output_in(r#"wrdata tran.txt v("/OUT")"#, dir),
            r#"wrdata /run/dir/tran.txt v("/OUT")"#
        );
        assert_eq!(output_in("  WRITE out.raw", dir), "WRITE /run/dir/out.raw");
        assert_eq!(
            output_in("wrdata /abs.txt v(1)", dir),
            "wrdata /abs.txt v(1)"
        );
        assert_eq!(output_in("write", dir), "write /run/dir/rawspice.raw");
        assert_eq!(output_in(" Write ", dir), "Write /run/dir/rawspice.raw");
        assert_eq!(output_in("wrs2p", dir), "wrs2p");
        assert_eq!(output_in("tran 1u 1m", dir), "tran 1u 1m");
        // Several commands in one string, each on its line.
        assert_eq!(
            output_in(
                "tran 1u 1m\nwrdata a.txt v(1)\n\nwrite\nwrdata b.txt v(1)\n",
                dir
            ),
            "tran 1u 1m\nwrdata /run/dir/a.txt v(1)\n\nwrite /run/dir/rawspice.raw\n\
             wrdata /run/dir/b.txt v(1)\n"
        );
        // The file of a command is not looked for on the next line.
        assert_eq!(output_in("wrs2p\nop", dir), "wrs2p\nop");
    }
}
