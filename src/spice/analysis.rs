//! Typed analyses and probes: write `op`, `tran`, `dc`, `ac` and `noise` with the vectors to
//! record, and read their results without writing file or column names.
//!
//! ```no_run
//! # use cuprite_wire::spice::{SpiceNetlist, analysis::{Ac, Tran}};
//! # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
//! let deck = netlist.deck();
//! let out = deck.voltage("/OUT")?;
//! let tran = Tran::new(10e-6, 2e-3).probe(&out);
//! let ac = Ac::decade(20, 1.0, 100e3).probe(&out);
//! let sim = deck.analysis(&tran).analysis(&ac).run()?;
//! let v: &[f64] = sim.result(&tran)?.get(&out)?;
//! let gain = sim.result(&ac)?.get(&out)?[0].db();
//! # Ok(()) }
//! ```

use std::{
    fmt::{self, Write},
    ops::{Add, Div, Mul, Neg, Sub},
    sync::atomic::{AtomicU64, Ordering},
};

mod net;
mod noise;
mod part;

pub use net::NetRef;
pub use noise::{Noise, NoiseResult};
pub(crate) use part::sealed::{Given, Sealed as GivenPart};
pub use part::{PartRef, SourceRef, VoltageSourceRef};

use crate::spice::{
    GROUND, SimulationError, SpiceDeck, Waveform,
    measure::{Extremum, FrequencyResponse, Signal},
    spice_number,
};

/// A vector to record in an analysis: a node voltage, the voltage between two nodes, or the
/// current through a voltage source. Get one from [`SpiceDeck::voltage`],
/// [`SpiceDeck::voltage_between`] or [`SpiceDeck::current`].
///
/// A probe names the nodes or the source of the deck it comes from, and does not record the deck.
/// Used in another deck that lacks them, the run fails with ngspice's `no such vector`
/// ([`SimulationError::Ngspice`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Probe {
    expression: String,
    /// The positive and the negative node of a voltage (`None` for the ground), for the output of
    /// a [`Noise`] analysis; `None` for a current.
    voltage: Option<[Option<String>; 2]>,
    /// Whether ngspice records the vector only if it is saved before the analysis: a parameter
    /// of a device (`@r1[p]`).
    saved: bool,
}

impl Probe {
    /// The ngspice expression of the vector, e.g. `v("/OUT")` or `i(V1)`, to use in string
    /// commands such as `meas`.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// A probe of `expression`, unchecked, for tests.
    #[cfg(test)]
    pub(crate) fn of_expression(expression: &str) -> Self {
        Probe {
            expression: expression.into(),
            voltage: None,
            saved: false,
        }
    }

    /// The nodes of a voltage, positive and negative (`None` for the ground).
    pub(crate) fn voltage_nodes(&self) -> Option<&[Option<String>; 2]> {
        self.voltage.as_ref()
    }

    /// The voltage of `node` (not the ground) against the ground.
    pub(crate) fn node_voltage(node: &str) -> Self {
        Probe {
            expression: node_voltage(node),
            voltage: Some([Some(node.to_string()), None]),
            saved: false,
        }
    }

    /// The current into the positive node of the voltage source `element`, `i(<element>)`.
    pub(crate) fn source_current(element: &str) -> Self {
        Probe {
            expression: format!("i({element})"),
            voltage: None,
            saved: false,
        }
    }

    /// The parameter `parameter` of the device `element`, `@<element>[<parameter>]`.
    pub(crate) fn device_parameter(element: &str, parameter: &str) -> Self {
        Probe {
            expression: format!("@{element}[{parameter}]"),
            voltage: None,
            saved: true,
        }
    }
}

impl fmt::Display for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.expression)
    }
}

/// Why a [`Probe`] cannot be made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProbeError {
    /// No element of the netlist uses the net.
    UnknownNet(String),
    /// The [`Node`](crate::circuit::Node) is of another circuit than the one of the netlist.
    ForeignNode,
    /// The [`Node`](crate::circuit::Node) is inside a subcircuit of the circuit. Name its net with a label or
    /// [`CircuitBuilder::sim_alias`](crate::circuit::CircuitBuilder::sim_alias), and give the name.
    NodeInSubcircuit,
    /// The [`Node`](crate::circuit::Node) was added after the circuit was built, or to the original after the clone that
    /// was built was made.
    NodeAddedLater,
    /// The [`Node`](crate::circuit::Node) is not connected to a pin of a part.
    NodeWithoutPins,
    /// The part is of another circuit than the one of the netlist.
    ForeignPart,
    /// The part is inside a subcircuit of the circuit. Give its instance path.
    PartInSubcircuit,
    /// The part was added after the circuit was built, or to the original after the clone that was
    /// built was made.
    PartAddedLater,
    /// The part has no pins, by which it is found. Give its instance path.
    PartWithoutPins,
    /// The net is the ground, the reference of the other voltages (0 V; ngspice has no vector
    /// for it).
    Ground(String),
    /// The voltage between two nodes is asked for, which are on one net: it is always 0.
    SameNet {
        /// The net of the positive node, or the name it was given by.
        p: String,
        /// The net of the negative node, or the name it was given by.
        n: String,
    },
    /// ngspice cannot refer to the node in a command: `$` starts a variable there, even in quotes.
    UnsupportedNode {
        /// The net.
        net: String,
        /// Its SPICE node name.
        node: String,
    },
    /// The netlist has no voltage source (`V...`) of this name or instance path, for a current.
    UnknownVoltageSource {
        /// The name or instance path asked for.
        name: String,
        /// The voltage sources of the netlist: each element name with the instance path of its part.
        candidates: Vec<(String, String)>,
    },
    /// The netlist has no independent source (`V...` or `I...`) of this name or instance path,
    /// for a sweep.
    UnknownSource {
        /// The name or instance path asked for.
        name: String,
        /// The independent sources of the netlist: each element name with the instance path of its
        /// part.
        candidates: Vec<(String, String)>,
    },
    /// The netlist has no element of this name or instance path, for a device parameter.
    UnknownElement {
        /// The name or instance path asked for.
        name: String,
        /// The elements of the netlist: each element name with the instance path of its part.
        candidates: Vec<(String, String)>,
    },
}

/// Writes the candidates of an unknown source.
fn write_candidates(
    f: &mut fmt::Formatter<'_>,
    kind: &str,
    candidates: &[(String, String)],
) -> fmt::Result {
    if candidates.is_empty() {
        return write!(f, "; the netlist has no {kind}");
    }
    write!(f, "; the {kind}s are")?;
    for (i, (element, instance)) in candidates.iter().enumerate() {
        let separator = if i == 0 { "" } else { "," };
        write!(f, "{separator} {element} ({instance})")?;
    }
    Ok(())
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeError::UnknownNet(net) => write!(f, "no element uses the net {net:?}"),
            ProbeError::ForeignNode => {
                write!(f, "the node is of another circuit than the netlist")
            }
            ProbeError::NodeInSubcircuit => write!(
                f,
                "the node is inside a subcircuit: name its net with a label or \
                 `CircuitBuilder::sim_alias`, and give the name, e.g. `/sub/OUT`"
            ),
            ProbeError::NodeAddedLater => write!(
                f,
                "the node was added after the circuit of the netlist was built or cloned"
            ),
            ProbeError::NodeWithoutPins => {
                write!(f, "the node is not connected to a pin of a part")
            }
            ProbeError::ForeignPart => {
                write!(f, "the part is of another circuit than the netlist")
            }
            ProbeError::PartInSubcircuit => write!(
                f,
                "the part is inside a subcircuit: give its instance path, e.g. `/sub/r1`"
            ),
            ProbeError::PartAddedLater => write!(
                f,
                "the part was added after the circuit of the netlist was built or cloned"
            ),
            ProbeError::PartWithoutPins => write!(
                f,
                "the part has no pins, by which it is found: give its instance path, e.g. `/sub/r1`"
            ),
            ProbeError::Ground(net) => {
                write!(
                    f,
                    "the net {net:?} is the ground, the reference of the voltages"
                )
            }
            ProbeError::SameNet { p, n } if p == n => write!(
                f,
                "both nodes are on the net {p:?}: the voltage between them is always 0"
            ),
            ProbeError::SameNet { p, n } => write!(
                f,
                "{p:?} and {n:?} name the same net: the voltage between them is always 0"
            ),
            ProbeError::UnsupportedNode { net, node } => write!(
                f,
                "the node {node:?} of the net {net:?} cannot be probed: ngspice reads `$` in \
                 commands as a variable"
            ),
            ProbeError::UnknownVoltageSource { name, candidates } => {
                write!(
                    f,
                    "no voltage source named {name:?} (give the element name, e.g. `V1`, or the \
                     instance path, e.g. `/sub/vin`)"
                )?;
                write_candidates(f, "voltage source", candidates)
            }
            ProbeError::UnknownSource { name, candidates } => {
                write!(
                    f,
                    "no independent source (`V` or `I`) named {name:?} (give the element name, \
                     e.g. `V1`, or the instance path, e.g. `/sub/vin`)"
                )?;
                write_candidates(f, "independent source", candidates)
            }
            ProbeError::UnknownElement { name, candidates } => {
                write!(
                    f,
                    "no element named {name:?} (give the element name, e.g. `R1`, or the \
                     instance path of a part with one element, e.g. `/sub/r1`)"
                )?;
                write_candidates(f, "element", candidates)
            }
        }
    }
}

impl std::error::Error for ProbeError {}

impl SpiceDeck {
    /// The voltage of `net` against the ground, `v(<node>)`.
    /// `net` is a node of the circuit or the name of a net ([`NetRef`]).
    ///
    /// # Errors
    /// If no element uses the net, it is the ground, or its node cannot be probed.
    pub fn voltage(&self, net: impl NetRef) -> Result<Probe, ProbeError> {
        Ok(Probe::node_voltage(&self.probed_node(&net)?))
    }

    /// The voltage of `p` against `n`, `v(<p>)-v(<n>)`. Either may be the ground.
    /// Each is a node of the circuit or the name of a net ([`NetRef`]).
    ///
    /// # Errors
    /// If no element uses one of the nets, both are the ground or the same net (also under two
    /// names), or a node cannot be probed.
    pub fn voltage_between(&self, p: impl NetRef, n: impl NetRef) -> Result<Probe, ProbeError> {
        let or_ground = |node| match node {
            Ok(node) => Ok(Some(node)),
            Err(ProbeError::Ground(_)) => Ok(None),
            Err(e) => Err(e),
        };
        let nodes = match (self.probed_node(&p), self.probed_node(&n)) {
            (Err(ground @ ProbeError::Ground(_)), Err(ProbeError::Ground(_))) => {
                return Err(ground);
            }
            (p, n) => [or_ground(p)?, or_ground(n)?],
        };
        if nodes[0] == nodes[1] {
            return Err(ProbeError::SameNet {
                p: p.find_in(self.netlist())?.0.to_string(),
                n: n.find_in(self.netlist())?.0.to_string(),
            });
        }
        let expression = match &nodes {
            [Some(p), Some(n)] => format!("{}-{}", node_voltage(p), node_voltage(n)),
            [Some(p), None] => node_voltage(p),
            // A leading `-` would subtract it from the previous argument of `wrdata`.
            [None, Some(n)] => format!("(-{})", node_voltage(n)),
            [None, None] => unreachable!("both are the ground"),
        };
        Ok(Probe {
            expression,
            voltage: Some(nodes),
            saved: false,
        })
    }

    /// The current through the voltage source `source` (an [`IndependentSource`] or an [`Ammeter`]),
    /// flowing into its positive pin, `i(<element>)`. The same rule reads differently for the two:
    ///
    /// - An [`IndependentSource`] supplying power to the circuit has a **negative** current
    ///   (the current leaves its positive pin): a 5 V supply delivering 10 mA reads -0.01.
    /// - An [`Ammeter`] reads a **positive** current flowing from its pin `p` to its pin `n`
    ///   through it: put it in series with `p` on the side the current comes from.
    ///
    /// `source` is the instantiated part (`&vin`), or a name ([`VoltageSourceRef`]): the element
    /// name (`V1`, case-insensitively), or the instance path of the part
    /// ([`Component::instance_path`]): the names of the subcircuit instances and of the part,
    /// each after a `/` (`/vin` for `Named("vin", source)` at the root, `/cc/vd` in the
    /// subcircuit instance `cc`). An instance path names the only voltage source of the part.
    ///
    /// [`IndependentSource`]: crate::spice::IndependentSource
    /// [`Ammeter`]: crate::spice::Ammeter
    /// [`Component::instance_path`]: crate::netlist::Component::instance_path
    ///
    /// # Errors
    /// If the netlist has no voltage source of this name, or the part at the instance path has
    /// none or several; the error lists the voltage sources. An [`IndependentSource`] may be a
    /// current source, which has no such vector. If the part is not one of the circuit.
    pub fn current(&self, source: impl VoltageSourceRef) -> Result<Probe, ProbeError> {
        let name = self.netlist().part_name(&source)?;
        match self.netlist().element(name, is_voltage_source) {
            Some(element) => Ok(Probe::source_current(element)),
            None => Err(ProbeError::UnknownVoltageSource {
                name: name.to_string(),
                candidates: self.netlist().elements_with_instances(is_voltage_source),
            }),
        }
    }

    /// The parameter `parameter` of the device `part`, `@<element>[<parameter>]`: e.g. `p`
    /// (the power) or `i` (the current) of a resistor, `id` (the current) of a diode, `ic` (the
    /// collector current) of a bipolar transistor; `show <element>` in ngspice lists them. It is
    /// for [`Op`], [`Tran`] and [`Dc`]. `part` is an instantiated part with one element (`&r`), or
    /// a name ([`PartRef`]): the element name (`R1`, case-insensitively), or the instance path, as in
    /// [`SpiceDeck::current`]. Only the elements of the netlist can be named, not those inside a
    /// `.subckt`.
    ///
    /// ngspice records a device parameter only if it is saved before the analysis, so the deck
    /// writes `save all <vectors>` before an analysis with one (without it, `wrdata` would write
    /// the last value at every point). The `save` stays in effect for the analyses after it,
    /// with all the node voltages and source currents.
    ///
    /// # Errors
    /// If the netlist has no element of this name, or the part at the instance path has none or
    /// several; the error lists the elements. If the part is not one of the circuit.
    ///
    /// # Panics
    /// If `parameter` is empty or has a character other than an ASCII letter, a digit or `_`.
    #[track_caller]
    pub fn device_parameter(
        &self,
        part: impl PartRef,
        parameter: &str,
    ) -> Result<Probe, ProbeError> {
        assert!(
            !parameter.is_empty()
                && parameter
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "a device parameter is a name of ASCII letters, digits and `_`: {parameter:?}"
        );
        let name = self.netlist().part_name(&part)?;
        match self.netlist().element(name, |_| true) {
            Some(element) => Ok(Probe::device_parameter(element, parameter)),
            None => Err(ProbeError::UnknownElement {
                name: name.to_string(),
                candidates: self.netlist().elements_with_instances(|_| true),
            }),
        }
    }

    /// The independent source `source` (a `V` or `I` element), to sweep with [`Dc`]. `source` is
    /// the instantiated part (`&vin`), or a name ([`SourceRef`]): the element name or the instance
    /// path of the part, as in [`SpiceDeck::current`].
    ///
    /// # Errors
    /// If the netlist has no voltage or current source of this name, or the part at the instance
    /// path has none or several; the error lists the independent sources. If the part is not one of
    /// the circuit.
    pub fn source(&self, source: impl SourceRef) -> Result<Source, ProbeError> {
        let name = self.netlist().part_name(&source)?;
        match self.netlist().element(name, is_independent_source) {
            Some(element) => Ok(Source {
                element: element.to_string(),
            }),
            None => Err(ProbeError::UnknownSource {
                name: name.to_string(),
                candidates: self
                    .netlist()
                    .elements_with_instances(is_independent_source),
            }),
        }
    }

    /// Adds `.ic v(<node>)=<volts>`: the voltage of `net` at the start of a transient analysis
    /// with [`Tran::with_uic`] (without it, ngspice holds the node at the voltage while it solves
    /// the operating point). Unlike a `.ic` [`directive`](SpiceDeck::directive), which ngspice
    /// ignores for an unknown node, the net is checked like a probe.
    /// `net` is a node of the circuit or the name of a net ([`NetRef`]).
    ///
    /// # Errors
    /// If no element uses the net, it is the ground, or its node cannot be referred to.
    ///
    /// # Panics
    /// If `volts` is not finite.
    #[track_caller]
    pub fn initial_condition(self, net: impl NetRef, volts: f64) -> Result<Self, ProbeError> {
        let line = format!(
            ".ic {}={}",
            node_voltage(&self.probed_node(&net)?),
            spice_number(volts)
        );
        Ok(self.directive(line))
    }

    /// Adds `.nodeset v(<node>)=<volts>`: a first guess of the voltage of `net` for the operating
    /// point, which ngspice then releases, to help it converge. The net is given and checked as in
    /// [`SpiceDeck::initial_condition`].
    ///
    /// # Errors
    /// If no element uses the net, it is the ground, or its node cannot be referred to.
    ///
    /// # Panics
    /// If `volts` is not finite.
    #[track_caller]
    pub fn nodeset(self, net: impl NetRef, volts: f64) -> Result<Self, ProbeError> {
        let line = format!(
            ".nodeset {}={}",
            node_voltage(&self.probed_node(&net)?),
            spice_number(volts)
        );
        Ok(self.directive(line))
    }

    /// The node of `net`, which a probe can refer to.
    fn probed_node(&self, net: &impl NetRef) -> Result<String, ProbeError> {
        let (net, node) = net.find_in(self.netlist())?;
        if node == GROUND {
            Err(ProbeError::Ground(net.to_string()))
        } else if node.contains('$') {
            Err(ProbeError::UnsupportedNode {
                net: net.to_string(),
                node: node.to_string(),
            })
        } else {
            Ok(node.to_string())
        }
    }
}

/// The voltage of `node` in a front-end expression, `v("<node>")`.
fn node_voltage(node: &str) -> String {
    format!("v(\"{node}\")")
}

fn is_voltage_source(element: &str) -> bool {
    element.starts_with(['V', 'v'])
}

fn is_independent_source(element: &str) -> bool {
    element.starts_with(['V', 'v', 'I', 'i'])
}

/// An independent source of a deck, from [`SpiceDeck::source`].
///
/// Like a [`Probe`], it names the element and does not record the deck: in another deck, it
/// sweeps the element of the same name, or the run fails if there is none.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Source {
    element: String,
}

impl Source {
    /// The element name, e.g. `V1`.
    pub fn element(&self) -> &str {
        &self.element
    }
}

/// A new identity of an analysis, which [`SpiceDeck::analysis`] records with its output file.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

mod sealed {
    use std::fmt::Write;

    use crate::spice::analysis::Probe;

    pub trait Sealed {
        /// Changes whenever the analysis changes, so that a result is read only for the analysis
        /// a deck ran.
        fn id(&self) -> u64;
        /// The ngspice command.
        fn command(&self) -> String;
        /// The commands before [`Self::command`]: `save all` with the probes ngspice records only
        /// if they are saved (device parameters), or none.
        fn setup_commands(&self) -> Vec<String> {
            let saved: Vec<&str> = self
                .probes()
                .iter()
                .filter(|probe| probe.saved)
                .map(|probe| probe.expression.as_str())
                .collect();
            if saved.is_empty() {
                Vec::new()
            } else {
                vec![format!("save all {}", saved.join(" "))]
            }
        }
        fn probes(&self) -> &[Probe];
        /// Whether the vectors are complex (written as their real and imaginary parts).
        fn complex(&self) -> bool {
            false
        }
        /// The commands after [`Self::command`] that write the output into `file`: a `wrdata`
        /// command recording the probes, or none without probes.
        fn output_commands(&self, file: &str) -> Vec<String> {
            let probes = self.probes();
            if probes.is_empty() {
                return Vec::new();
            }
            let mut command = format!("wrdata {file}");
            for probe in probes {
                if self.complex() {
                    let _ = write!(command, " real({probe}) imag({probe})");
                } else {
                    let _ = write!(command, " {probe}");
                }
            }
            vec![command]
        }
        /// The number of columns of the output: the scale and the probes.
        fn column_count(&self) -> usize {
            1 + self.probes().len() * if self.complex() { 2 } else { 1 }
        }
        /// The result from the columns written by `wrdata`: the scale and one column per probe
        /// (two for complex vectors).
        fn read(&self, columns: Vec<Vec<f64>>) -> <Self as super::Analysis>::Output
        where
            Self: super::Analysis + Sized;
    }
}

/// An analysis to add to a deck with [`SpiceDeck::analysis`] and read with
/// [`Simulation::result`](crate::spice::Simulation::result).
pub trait Analysis: sealed::Sealed {
    /// The result of the analysis.
    type Output;
}

/// Probes shared by the analyses, with a new identity for each change.
#[derive(Debug, Clone)]
struct Probes {
    id: u64,
    probes: Vec<Probe>,
}

impl Probes {
    fn new() -> Self {
        Probes {
            id: next_id(),
            probes: Vec::new(),
        }
    }

    fn add(mut self, probes: impl IntoIterator<Item = Probe>) -> Self {
        self.probes.extend(probes);
        self.renew()
    }

    /// The same probes with a new identity, for a change of the analysis.
    fn renew(mut self) -> Self {
        self.id = next_id();
        self
    }
}

macro_rules! analysis_probes {
    ($analysis:ty) => {
        impl $analysis {
            /// Records `probe` in the analysis.
            pub fn probe(self, probe: &Probe) -> Self {
                self.probes([probe.clone()])
            }

            /// Records `probes` in the analysis.
            pub fn probes(mut self, probes: impl IntoIterator<Item = Probe>) -> Self {
                self.probes = self.probes.add(probes);
                self
            }
        }
    };
}

/// The operating point, `op`.
#[derive(Debug, Clone)]
pub struct Op {
    probes: Probes,
}

impl Op {
    /// The operating point without probes.
    pub fn new() -> Self {
        Op {
            probes: Probes::new(),
        }
    }
}

impl Default for Op {
    fn default() -> Self {
        Op::new()
    }
}

analysis_probes!(Op);

impl sealed::Sealed for Op {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        "op".into()
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, columns: Vec<Vec<f64>>) -> OpResult {
        // `wrdata` writes the first vector of the plot as the scale of `op`.
        OpResult {
            probes: self.probes.probes.clone(),
            values: columns.into_iter().skip(1).map(|c| c[0]).collect(),
        }
    }
}

impl Analysis for Op {
    type Output = OpResult;
}

/// Whether `value` is finite and above 0.
pub(super) fn is_positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// A transient analysis, `tran <step> <stop> [<start> [<max step>]] [uic]`.
#[derive(Debug, Clone)]
pub struct Tran {
    step: f64,
    stop: f64,
    start: Option<f64>,
    max_step: Option<f64>,
    uic: bool,
    probes: Probes,
}

impl Tran {
    /// From 0 to `stop` seconds, printing every `step` seconds (ngspice also limits its time step
    /// to `step` or to `(stop - start) / 50`, whichever is smaller).
    ///
    /// # Panics
    /// If `step` or `stop` is not finite and positive.
    #[track_caller]
    pub fn new(step: f64, stop: f64) -> Self {
        assert!(
            is_positive(step) && is_positive(stop),
            "the step and the stop time of a transient analysis must be finite and positive: \
             {step}, {stop}"
        );
        Tran {
            step,
            stop,
            start: None,
            max_step: None,
            uic: false,
            probes: Probes::new(),
        }
    }

    /// Records the points from `start` seconds on; the simulation still starts at 0.
    ///
    /// # Panics
    /// If `start` is not finite, is negative, or is not before the stop time (ngspice rejects
    /// it).
    #[track_caller]
    pub fn with_start(mut self, start: f64) -> Self {
        assert!(
            (0.0..self.stop).contains(&start),
            "the start time of a transient analysis must be from 0 to before the stop time {}: \
             {start}",
            self.stop
        );
        self.start = Some(start);
        self.probes = self.probes.renew();
        self
    }

    /// Limits the internal time step of ngspice to `max_step` seconds, instead of the smaller of
    /// `step` and `(stop - start) / 50`.
    ///
    /// # Panics
    /// If `max_step` is not finite and positive.
    #[track_caller]
    pub fn with_max_step(mut self, max_step: f64) -> Self {
        assert!(
            is_positive(max_step),
            "the maximum step of a transient analysis must be finite and positive: {max_step}"
        );
        self.max_step = Some(max_step);
        self.probes = self.probes.renew();
        self
    }

    /// Skips the operating point before the analysis (`uic`): it starts from the initial
    /// conditions of the elements (`IC=`) and of `.ic` directives, and from 0 elsewhere.
    pub fn with_uic(mut self) -> Self {
        self.uic = true;
        self.probes = self.probes.renew();
        self
    }
}

analysis_probes!(Tran);

impl sealed::Sealed for Tran {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        let mut command = format!(
            "tran {} {}",
            spice_number(self.step),
            spice_number(self.stop)
        );
        // The maximum step is the fourth argument, after the start.
        if self.start.is_some() || self.max_step.is_some() {
            let _ = write!(command, " {}", spice_number(self.start.unwrap_or(0.0)));
        }
        if let Some(max_step) = self.max_step {
            let _ = write!(command, " {}", spice_number(max_step));
        }
        if self.uic {
            command.push_str(" uic");
        }
        command
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, columns: Vec<Vec<f64>>) -> SweepResult {
        SweepResult::new(SweepScale::Time, self.probes.probes.clone(), columns)
    }
}

impl Analysis for Tran {
    type Output = SweepResult;
}

/// A DC sweep of the value of an independent source, `dc <source> <start> <stop> <step>`.
#[derive(Debug, Clone)]
pub struct Dc {
    source: String,
    start: f64,
    stop: f64,
    step: f64,
    probes: Probes,
}

impl Dc {
    /// Sweeps the value of `source` from `start` to `stop` by `step`.
    ///
    /// # Panics
    /// If a value is not finite, `step` is 0, `step` goes away from `stop` (ngspice would write no
    /// points), or `step` is larger than the range (ngspice would write `start` only). With `stop`
    /// equal to `start`, any step gives the one point.
    #[track_caller]
    pub fn new(source: &Source, start: f64, stop: f64, step: f64) -> Self {
        assert!(
            [start, stop, step].iter().all(|value| value.is_finite())
                && step != 0.0
                && (stop - start) * step >= 0.0,
            "a DC sweep must go from {start} to {stop} by a finite step toward the stop: {step}"
        );
        // ngspice takes a point this far beyond the stop as the stop.
        let tolerance = 1e3 * f64::EPSILON;
        assert!(
            start == stop || step.abs() <= (stop - start).abs() + tolerance,
            "the step {step} of a DC sweep is larger than its range from {start} to {stop}, so \
             that it would have only the point {start}"
        );
        Dc {
            source: source.element.clone(),
            start,
            stop,
            step,
            probes: Probes::new(),
        }
    }
}

analysis_probes!(Dc);

impl sealed::Sealed for Dc {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        format!(
            "dc {} {} {} {}",
            self.source,
            spice_number(self.start),
            spice_number(self.stop),
            spice_number(self.step)
        )
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn read(&self, columns: Vec<Vec<f64>>) -> SweepResult {
        SweepResult::new(SweepScale::SourceValue, self.probes.probes.clone(), columns)
    }
}

impl Analysis for Dc {
    type Output = SweepResult;
}

/// The frequencies of an AC or a noise analysis, `<dec|oct|lin> <points> <start> <stop>`.
#[derive(Debug, Clone)]
struct FrequencySweep {
    variation: &'static str,
    points: u32,
    start: f64,
    stop: f64,
}

impl FrequencySweep {
    #[track_caller]
    fn new(analysis: &str, variation: &'static str, points: u32, start: f64, stop: f64) -> Self {
        // ngspice rejects a start of 0 for `dec` and `oct`, and takes default values for a stop
        // before the start.
        let lowest_start = if variation == "lin" {
            0.0
        } else {
            f64::MIN_POSITIVE
        };
        assert!(
            points > 0 && start >= lowest_start && stop.is_finite() && start <= stop,
            "{analysis} ({variation}) needs points and frequencies from {} up to a finite \
             stop: {points} points from {start} to {stop}",
            if variation == "lin" { "0" } else { "above 0" }
        );
        FrequencySweep {
            variation,
            points,
            start,
            stop,
        }
    }

    fn is_two_points(&self) -> bool {
        self.variation == "lin" && self.points == 2
    }
}

impl fmt::Display for FrequencySweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {}",
            self.variation,
            self.points,
            spice_number(self.start),
            spice_number(self.stop)
        )
    }
}

/// A small-signal AC analysis, `ac <dec|oct|lin> <points> <start> <stop>`.
#[derive(Debug, Clone)]
pub struct Ac {
    sweep: FrequencySweep,
    probes: Probes,
}

impl Ac {
    #[track_caller]
    fn new(variation: &'static str, points: u32, start: f64, stop: f64) -> Self {
        Ac {
            sweep: FrequencySweep::new("an AC analysis", variation, points, start, stop),
            probes: Probes::new(),
        }
    }

    /// `points` frequencies per decade from `start` to `stop` hertz.
    ///
    /// # Panics
    /// If `points` is 0, `start` is not positive, or `stop` is not finite or is below `start`.
    #[track_caller]
    pub fn decade(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("dec", points, start, stop)
    }

    /// `points` frequencies per octave from `start` to `stop` hertz.
    ///
    /// # Panics
    /// As [`Ac::decade`].
    #[track_caller]
    pub fn octave(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("oct", points, start, stop)
    }

    /// `points` frequencies in all, evenly spaced from `start` to `stop` hertz (only one if they
    /// are equal).
    ///
    /// For 2 points, ngspice computes 3 and the one in the middle is left out of the [`AcResult`],
    /// since `ac lin 2` of ngspice computes `start` only. A `meas` after the analysis sees all 3.
    ///
    /// # Panics
    /// If `points` is 0, `start` is negative, or `stop` is not finite or is below `start`.
    #[track_caller]
    pub fn linear(points: u32, start: f64, stop: f64) -> Self {
        Ac::new("lin", points, start, stop)
    }
}

analysis_probes!(Ac);

impl sealed::Sealed for Ac {
    fn id(&self) -> u64 {
        self.probes.id
    }
    fn command(&self) -> String {
        let mut sweep = self.sweep.clone();
        if self.sweep.is_two_points() {
            // `ac lin 2` computes the start only (`noise lin 2` both); `read` drops the middle.
            sweep.points = 3;
        }
        format!("ac {sweep}")
    }
    fn probes(&self) -> &[Probe] {
        &self.probes.probes
    }
    fn complex(&self) -> bool {
        true
    }
    fn read(&self, mut columns: Vec<Vec<f64>>) -> AcResult {
        if self.sweep.is_two_points() {
            // One row if the start and the stop are the same.
            for column in columns.iter_mut().filter(|column| column.len() == 3) {
                column.remove(1);
            }
        }
        let mut columns = columns.into_iter();
        let frequency = columns.next().unwrap_or_default();
        let mut values = Vec::new();
        while let (Some(re), Some(im)) = (columns.next(), columns.next()) {
            values.push(
                re.into_iter()
                    .zip(im)
                    .map(|(re, im)| Complex { re, im })
                    .collect(),
            );
        }
        let result = AcResult {
            probes: self.probes.probes.clone(),
            frequency,
            values,
        };
        if result.is_zero() {
            log::warn!(
                "every probe of `{}` is 0 at every frequency: does the deck have a source with an \
                 AC value (IndependentSource::with_ac)?",
                self.command()
            );
        }
        result
    }
}

impl Analysis for Ac {
    type Output = AcResult;
}

pub(crate) use sealed::Sealed as AnalysisCommand;

fn missing_probe(probe: &Probe) -> SimulationError {
    SimulationError::Analysis(format!("the analysis: {probe} is not one of its probes"))
}

fn index_of(probes: &[Probe], probe: &Probe) -> Result<usize, SimulationError> {
    probes
        .iter()
        .position(|p| p == probe)
        .ok_or_else(|| missing_probe(probe))
}

/// The values of the probes at the operating point.
#[derive(Debug, Clone, PartialEq)]
pub struct OpResult {
    probes: Vec<Probe>,
    values: Vec<f64>,
}

impl OpResult {
    /// The value of `probe`.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<f64, SimulationError> {
        Ok(self.values[index_of(&self.probes, probe)?])
    }
}

/// What the scale of a [`SweepResult`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SweepScale {
    /// The time of a [`Tran`].
    Time,
    /// The value of the source of a [`Dc`]: each point is a steady state.
    SourceValue,
}

/// The values of the probes over a sweep: time for [`Tran`], the source value for [`Dc`].
#[derive(Debug, Clone, PartialEq)]
pub struct SweepResult {
    scale_kind: SweepScale,
    probes: Vec<Probe>,
    scale: Vec<f64>,
    values: Vec<Vec<f64>>,
}

impl SweepResult {
    fn new(scale_kind: SweepScale, probes: Vec<Probe>, columns: Vec<Vec<f64>>) -> Self {
        let mut columns = columns.into_iter();
        SweepResult {
            scale_kind,
            probes,
            scale: columns.next().unwrap_or_default(),
            values: columns.collect(),
        }
    }

    /// What [`Self::scale`] is.
    pub(crate) fn scale_kind(&self) -> SweepScale {
        self.scale_kind
    }

    /// The time or the swept value of each point.
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    /// The values of `probe` at the points of [`Self::scale`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<&[f64], SimulationError> {
        Ok(&self.values[index_of(&self.probes, probe)?])
    }

    /// The value of `probe` at `x` on the scale, interpolated linearly (`None` outside the scale).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn interpolate(&self, probe: &Probe, x: f64) -> Result<Option<f64>, SimulationError> {
        Ok(crate::spice::simulation::interpolate(
            &self.scale,
            self.get(probe)?,
            x,
        ))
    }

    /// The values of `probe` as a [`Signal`] to measure: its crossings of a level, its extremes,
    /// average, rise time, ... (see [`crate::spice::measure`]).
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis, or the result
    /// cannot be measured ([`Signal::new`]): fewer than 2 points, a value that is not finite, or
    /// a scale that decreases (a [`Dc`] sweep with a negative step).
    pub fn signal(&self, probe: &Probe) -> Result<Signal, SimulationError> {
        Signal::new(self.scale.clone(), self.get(probe)?.to_vec())
    }

    /// The values of `probe` as a piecewise linear waveform over the scale, within `tolerance` of
    /// the result (see [`Waveform::pwl_simplified`]): to drive a source of another deck with the
    /// result of a [`Tran`], so that a one-way coupled circuit can be solved in parts.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    ///
    /// # Panics
    /// As [`Waveform::pwl_simplified`]: if the scale decreases (a [`Dc`] sweep with a negative
    /// step), or `tolerance` is negative or not finite.
    #[track_caller]
    pub fn pwl(&self, probe: &Probe, tolerance: f64) -> Result<Waveform, SimulationError> {
        let values = self.get(probe)?;
        Ok(Waveform::pwl_simplified(
            self.scale.iter().copied().zip(values.iter().copied()),
            tolerance,
        ))
    }
}

/// A complex value of an AC analysis, or the amplitude and phase of a sine in a waveform
/// ([`Signal::phasor`](crate::spice::measure::Signal::phasor)). `+`, `-`, `*` and `/` compute with
/// them, e.g. the ratio of two for a transfer function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Complex {
    /// The real part.
    pub re: f64,
    /// The imaginary part.
    pub im: f64,
}

impl Complex {
    /// The magnitude.
    pub fn norm(self) -> f64 {
        self.re.hypot(self.im)
    }

    /// The magnitude in decibels, `20 log10 |z|` (as `vdb()` of ngspice).
    pub fn db(self) -> f64 {
        20.0 * self.norm().log10()
    }

    /// The phase in radians, from -π to π (as `vp()` and `ph()` of ngspice).
    pub fn phase(self) -> f64 {
        self.im.atan2(self.re)
    }

    /// The phase in degrees, from -180 to 180.
    pub fn phase_degrees(self) -> f64 {
        self.phase().to_degrees()
    }
}

impl Add for Complex {
    type Output = Complex;

    fn add(self, other: Complex) -> Complex {
        Complex {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }
}

impl Sub for Complex {
    type Output = Complex;

    fn sub(self, other: Complex) -> Complex {
        Complex {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }
}

impl Mul for Complex {
    type Output = Complex;

    fn mul(self, other: Complex) -> Complex {
        Complex {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }
}

impl Div for Complex {
    type Output = Complex;

    fn div(self, other: Complex) -> Complex {
        let d = other.re * other.re + other.im * other.im;
        Complex {
            re: (self.re * other.re + self.im * other.im) / d,
            im: (self.im * other.re - self.re * other.im) / d,
        }
    }
}

impl Neg for Complex {
    type Output = Complex;

    fn neg(self) -> Complex {
        Complex {
            re: -self.re,
            im: -self.im,
        }
    }
}

/// The phases of `values` in radians without the jumps of 2π of [`Complex::phase`]: the first
/// one from -π to π, and each step to the next taken between -π and π.
pub(crate) fn continuous_phase(values: &[Complex]) -> Vec<f64> {
    let mut phase = Vec::with_capacity(values.len());
    let mut previous: Option<f64> = None;
    for value in values {
        let wrapped = value.phase();
        let continuous = match previous {
            None => wrapped,
            Some(previous) => {
                let step = wrapped - previous;
                let turns = (step / std::f64::consts::TAU).round();
                previous + step - turns * std::f64::consts::TAU
            }
        };
        phase.push(continuous);
        previous = Some(continuous);
    }
    phase
}

/// The complex values of the probes over the frequencies of an AC analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct AcResult {
    probes: Vec<Probe>,
    frequency: Vec<f64>,
    values: Vec<Vec<Complex>>,
}

impl AcResult {
    /// Whether every probe is 0 at every frequency, as without a source with an AC value (ngspice
    /// runs the analysis without a warning).
    fn is_zero(&self) -> bool {
        self.values.iter().flatten().all(|v| v.norm() == 0.0)
    }

    /// The frequencies in hertz.
    pub fn frequency(&self) -> &[f64] {
        &self.frequency
    }

    /// The values of `probe` at [`Self::frequency`].
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn get(&self, probe: &Probe) -> Result<&[Complex], SimulationError> {
        Ok(&self.values[index_of(&self.probes, probe)?])
    }

    /// The phase of `probe` in radians at [`Self::frequency`], without the jumps of 2π of
    /// [`Complex::phase`] (as `cph()` of ngspice): each step from one frequency to the next is
    /// taken between -π and π.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn continuous_phase(&self, probe: &Probe) -> Result<Vec<f64>, SimulationError> {
        Ok(continuous_phase(self.get(probe)?))
    }

    /// The frequency response of `probe` (the gain from the AC source of the deck, with an AC
    /// magnitude of 1) to measure: its gain at a frequency, bandwidth, peak, ... (see
    /// [`FrequencyResponse`]). Without a source with an AC value
    /// ([`IndependentSource::with_ac`](crate::spice::IndependentSource::with_ac)), every value
    /// is 0.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis, or the result
    /// cannot be measured ([`FrequencyResponse::new`]): fewer than 2 frequencies, a frequency of 0
    /// (an [`Ac::linear`] analysis from 0), or a value that is 0 or not finite.
    pub fn response(&self, probe: &Probe) -> Result<FrequencyResponse, SimulationError> {
        FrequencyResponse::new(self.frequency.clone(), self.get(probe)?.to_vec())
    }

    /// The frequency response from `input` to `output`, `output / input`: the gain of a stage
    /// whatever drives it.
    ///
    /// An output that is 0 at a frequency has no gain in decibels and is an error; use
    /// [`Self::max_transfer`] for a limit that an output of 0 meets.
    ///
    /// # Errors
    /// As [`Self::response`], for either probe.
    pub fn transfer(
        &self,
        output: &Probe,
        input: &Probe,
    ) -> Result<FrequencyResponse, SimulationError> {
        let (output, input) = (self.get(output)?, self.get(input)?);
        let values = output.iter().zip(input).map(|(&o, &i)| o / i).collect();
        FrequencyResponse::new(self.frequency.clone(), values)
    }

    /// The highest magnitude of `output / input` (a ratio, not decibels) and the frequency it is
    /// at: for the upper limit of a leakage or a crosstalk, which ideal models may make exactly 0.
    /// [`Self::transfer`] does not take an output of 0. The frequencies between those of the
    /// analysis are not looked at.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SimulationError, analysis::{AcResult, Probe}};
    /// # fn f(result: AcResult, monitor: Probe, dither: Probe) -> Result<(), SimulationError> {
    /// let crosstalk = result.max_transfer(&monitor, &dither)?;
    /// assert!(crosstalk.value < 1e-4, "{crosstalk:?}"); // below -80 dB
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if one of the two is not a probe of the analysis, a value is not
    /// finite, or `input` is 0 at a frequency: nothing drives it, so that the ratio would say
    /// nothing.
    pub fn max_transfer(&self, output: &Probe, input: &Probe) -> Result<Extremum, SimulationError> {
        let values = self.get(output)?.iter().zip(self.get(input)?);
        let mut max: Option<Extremum> = None;
        for (&frequency, (value, driven)) in self.frequency.iter().zip(values) {
            let invalid = |reason: &str| {
                SimulationError::Analysis(format!(
                    "{output} over {input}: at {frequency} Hz, {reason}"
                ))
            };
            if driven.norm() == 0.0 {
                return Err(invalid(
                    "the input is 0 (does the deck have a source with an AC value, \
                     IndependentSource::with_ac?)",
                ));
            }
            let ratio = value.norm() / driven.norm();
            if !ratio.is_finite() {
                return Err(invalid("a value is not finite"));
            }
            if max.is_none_or(|max| ratio > max.value) {
                max = Some(Extremum {
                    at: frequency,
                    value: ratio,
                });
            }
        }
        max.ok_or_else(|| SimulationError::Analysis("an analysis without frequencies".into()))
    }

    /// The loop gain `T = -returned / driven` measured by a voltage source injected into the loop
    /// (Middlebrook's method): `driven` is the node on the side the source drives into the loop,
    /// `returned` the node on the other side, where the loop comes back. The minus sign makes
    /// `T` of a negative feedback loop start near 0° at low frequencies, as
    /// [`FrequencyResponse::phase_margin`] takes it.
    ///
    /// # Errors
    /// As [`Self::response`], for either probe.
    pub fn loop_gain(
        &self,
        returned: &Probe,
        driven: &Probe,
    ) -> Result<FrequencyResponse, SimulationError> {
        let (returned, driven) = (self.get(returned)?, self.get(driven)?);
        let values = returned
            .iter()
            .zip(driven)
            .map(|(&r, &d)| -(r / d))
            .collect();
        FrequencyResponse::new(self.frequency.clone(), values)
    }

    /// The group delay of `probe` in seconds at [`Self::frequency`], `-dφ/dω` of
    /// [`Self::continuous_phase`] over the angular frequency ω = 2πf.
    ///
    /// The derivative is taken by finite differences: of second order between the neighbors of a
    /// frequency, of first order at the first and the last ones, so it needs enough points per
    /// decade where the phase turns quickly. With fewer than 2 frequencies, it is NaN.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if `probe` is not a probe of the analysis.
    pub fn group_delay(&self, probe: &Probe) -> Result<Vec<f64>, SimulationError> {
        let phase = self.continuous_phase(probe)?;
        let omega: Vec<f64> = self
            .frequency
            .iter()
            .map(|f| std::f64::consts::TAU * f)
            .collect();
        let n = phase.len();
        if n < 2 {
            return Ok(vec![f64::NAN; n]);
        }
        let slope = |i: usize, j: usize| (phase[j] - phase[i]) / (omega[j] - omega[i]);
        Ok((0..n)
            .map(|i| {
                let derivative = if i == 0 {
                    slope(0, 1)
                } else if i == n - 1 {
                    slope(n - 2, n - 1)
                } else {
                    // The slopes on both sides weighted by the width of the other side.
                    let (h0, h1) = (omega[i] - omega[i - 1], omega[i + 1] - omega[i]);
                    (slope(i - 1, i) * h1 + slope(i, i + 1) * h0) / (h0 + h1)
                };
                -derivative
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn polar(phase: f64) -> Complex {
        Complex {
            re: phase.cos(),
            im: phase.sin(),
        }
    }

    fn probe(expression: &str) -> Probe {
        Probe::of_expression(expression)
    }

    #[test]
    fn test_complex_arithmetic() {
        let (a, b) = (Complex { re: 1.0, im: 2.0 }, Complex { re: 3.0, im: -4.0 });
        assert_eq!(a + b, Complex { re: 4.0, im: -2.0 });
        assert_eq!(a - b, Complex { re: -2.0, im: 6.0 });
        assert_eq!(a * b, Complex { re: 11.0, im: 2.0 });
        assert_eq!(a / b, Complex { re: -0.2, im: 0.4 });
        assert_eq!(-a, Complex { re: -1.0, im: -2.0 });
    }

    /// A delay of 1 ms (φ = -ωτ, wrapped several times) on a linear scale.
    #[test]
    fn test_continuous_phase_and_group_delay() {
        let out = probe("v(out)");
        let frequency: Vec<f64> = (0..=40).map(|i| 50.0 * f64::from(i)).collect();
        let values = frequency.iter().map(|f| polar(-TAU * f * 1e-3)).collect();
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: frequency.clone(),
            values: vec![values],
        };
        let phase = result.continuous_phase(&out).unwrap();
        for (f, phase) in frequency.iter().zip(&phase) {
            assert!((phase + TAU * f * 1e-3).abs() < 1e-9, "{f}: {phase}");
        }
        for delay in result.group_delay(&out).unwrap() {
            assert!((delay - 1e-3).abs() < 1e-12, "{delay}");
        }
    }

    /// The second-order difference is exact for a quadratic phase on an uneven scale.
    #[test]
    fn test_group_delay_uneven_scale() {
        let out = probe("v(out)");
        let frequency = vec![1.0, 2.0, 5.0, 6.0, 10.0];
        // φ = -(ω / 100)², so the group delay is 2ω / 100².
        let phase = |f: f64| -(TAU * f / 100.0).powi(2);
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: frequency.clone(),
            values: vec![frequency.iter().map(|&f| polar(phase(f))).collect()],
        };
        let delay = result.group_delay(&out).unwrap();
        for i in 1..frequency.len() - 1 {
            let expected = 2.0 * TAU * frequency[i] / 100.0 / 100.0;
            assert!(
                (delay[i] - expected).abs() < 1e-12,
                "{}: {}",
                frequency[i],
                delay[i]
            );
        }
    }

    #[test]
    fn test_group_delay_single_frequency() {
        let out = probe("v(out)");
        let result = AcResult {
            probes: vec![out.clone()],
            frequency: vec![1.0],
            values: vec![vec![polar(0.5)]],
        };
        assert!(result.group_delay(&out).unwrap()[0].is_nan());
        assert_eq!(result.continuous_phase(&out).unwrap(), [0.5]);
        assert!(matches!(
            result.group_delay(&probe("v(in)")),
            Err(SimulationError::Analysis(_))
        ));
    }

    /// The output nodes of `noise` go unquoted, with `0` for the ground.
    #[test]
    fn test_noise_command() {
        use sealed::Sealed;
        let source = Source {
            element: "V1".into(),
        };
        let voltage = |p: Option<&str>, n: Option<&str>| Probe {
            expression: String::new(),
            voltage: Some([p.map(Into::into), n.map(Into::into)]),
            saved: false,
        };
        let command = |probe: &Probe| Noise::linear(probe, &source, 3, 0.0, 2e3).command();
        assert_eq!(
            command(&voltage(Some("/out"), None)),
            "noise v(/out) V1 lin 3 0 2000"
        );
        assert_eq!(
            command(&voltage(Some("/out"), Some("/in"))),
            "noise v(/out,/in) V1 lin 3 0 2000"
        );
        assert_eq!(
            command(&voltage(None, Some("/in"))),
            "noise v(0,/in) V1 lin 3 0 2000"
        );
    }

    #[test]
    fn test_phase_degrees() {
        assert_eq!(Complex { re: 0.0, im: -1.0 }.phase_degrees(), -90.0);
        assert_eq!(Complex { re: -1.0, im: 0.0 }.phase_degrees(), 180.0);
    }

    /// Values ngspice rejects, or that cannot be written, are rejected when the analysis is made.
    #[test]
    fn test_invalid_analyses_panic() {
        let source = Source {
            element: "V1".into(),
        };
        let panics =
            |case: &dyn Fn()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)).is_err();
        assert!(panics(&|| drop(Tran::new(f64::NAN, 1.0))));
        assert!(panics(&|| drop(Tran::new(1e-6, 0.0))));
        assert!(panics(&|| drop(Tran::new(1e-6, 1e-3).with_start(1e-3))));
        assert!(panics(&|| drop(Tran::new(1e-6, 1e-3).with_start(-1.0))));
        assert!(panics(&|| drop(
            Tran::new(1e-6, 1e-3).with_max_step(f64::INFINITY)
        )));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, 0.0))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, -0.1))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, f64::NAN, 0.1))));
        assert!(panics(&|| drop(Dc::new(&source, 0.0, 1.0, 3.0))));
        assert!(panics(&|| drop(Dc::new(&source, 1.0, 0.0, -1.1))));
        assert!(panics(&|| drop(Ac::decade(0, 1.0, 1e3))));
        assert!(panics(&|| drop(Ac::decade(10, 0.0, 1e3))));
        assert!(panics(&|| drop(Ac::octave(10, f64::NAN, 1e3))));
        assert!(panics(&|| drop(Ac::linear(10, 10.0, 1.0))));
        assert!(panics(&|| drop(Ac::linear(10, 0.0, f64::INFINITY))));
        let out = Probe {
            expression: r#"v("out")"#.into(),
            voltage: Some([Some("out".into()), None]),
            saved: false,
        };
        assert!(panics(&|| drop(Noise::decade(
            &probe("i(V1)"),
            &source,
            1,
            1.0,
            10.0
        ))));
        assert!(panics(&|| drop(Noise::decade(&out, &source, 1, 0.0, 10.0))));
        assert!(panics(&|| drop(Noise::linear(&out, &source, 0, 0.0, 10.0))));
        // The edge cases ngspice accepts.
        drop(Ac::linear(5, 0.0, 10.0));
        drop(Ac::decade(5, 10.0, 10.0));
        drop(Dc::new(&source, 1.0, 0.0, -0.1));
        drop(Dc::new(&source, 1.0, 1.0, 3.0));
        drop(Dc::new(&source, 0.0, 0.3, 0.1 + 0.2));
        drop(Tran::new(1e-6, 1e-3).with_start(0.0).with_max_step(1e-7));
    }
}
