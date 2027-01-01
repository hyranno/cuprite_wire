//! The vectors to record ([`Probe`]), the source to sweep ([`Source`]), and the methods of
//! [`SpiceDeck`] that make them.

use std::fmt;

#[cfg(doc)]
use super::{Dc, Noise, Op, Tran};
use super::{NetRef, PartRef, SourceRef, VoltageSourceRef};
#[cfg(doc)]
use crate::spice::SimulationError;
use crate::spice::{GROUND, PartPinError, PartPinRef, SpiceDeck, spice_number};

/// A vector to record in an analysis: a node voltage, the voltage between two nodes, or the
/// current through a voltage source. Get one from [`SpiceDeck::voltage`],
/// [`SpiceDeck::voltage_between`] or [`SpiceDeck::current`].
///
/// A probe names the nodes or the source of the deck it comes from, and does not record the deck.
/// Used in another deck that lacks them, the run fails with ngspice's `no such vector`
/// ([`SimulationError::Ngspice`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Probe {
    pub(super) expression: String,
    /// The positive and the negative node of a voltage (`None` for the ground), for the output of
    /// a [`Noise`] analysis; `None` for a current.
    pub(super) voltage: Option<[Option<String>; 2]>,
    /// Whether ngspice records the vector only if it is saved before the analysis: a parameter
    /// of a device (`@r1[p]`).
    pub(super) saved: bool,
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
    /// The [`Node`](crate::circuit::Node) is inside a subcircuit of the circuit. Return it from the subcircuit
    /// as a [`ProbePoint`](crate::subcircuit::ProbePoint), or name its net with a label or
    /// [`CircuitBuilder::sim_alias`](crate::circuit::CircuitBuilder::sim_alias), and give the name.
    NodeInSubcircuit,
    /// The [`Node`](crate::circuit::Node) was added after the circuit was built, or to the original after the clone that
    /// was built was made.
    NodeAddedLater,
    /// The [`Node`](crate::circuit::Node) is not connected to a pin of a part.
    NodeWithoutPins,
    /// The part is of another circuit than the one of the netlist.
    ForeignPart,
    /// The part is inside a subcircuit of the circuit. Make it one of its
    /// [`ProbePoints`](crate::subcircuit::SubcircuitGenerator::ProbePoints), or give its instance path.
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
    /// The netlist has no simulated part at this instance path, for a power budget.
    UnknownPart {
        /// The instance path asked for.
        name: String,
        /// The instance paths of the simulated parts.
        candidates: Vec<String>,
    },
    /// The power of transistors, switches or subcircuits cannot be measured, as the netlist was made without
    /// [`SpiceOptions::measure_power`](crate::spice::SpiceOptions::measure_power).
    PowerNotMeasured {
        /// The instance paths of the parts.
        parts: Vec<String>,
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
                "the node is inside a subcircuit: make it one of the `ProbePoints` of the subcircuit, \
                 or name its net with a label or `CircuitBuilder::sim_alias`, and give the name, \
                 e.g. `/sub/OUT`"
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
                "the part is inside a subcircuit: make it one of the `ProbePoints` of the subcircuit, or \
                 give its instance path, e.g. `/sub/r1`"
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
            ProbeError::UnknownPart { name, candidates } => write!(
                f,
                "no simulated part at the instance path {name:?}; the simulated parts are {}",
                candidates.join(", ")
            ),
            ProbeError::PowerNotMeasured { parts } => write!(
                f,
                "the netlist does not measure the power of {}: make it with \
                 `to_spice_with(&SpiceOptions::new().measure_power())`",
                parts.join(", ")
            ),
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

    /// The voltage of the part at its `pin` ([`PartPinRef`]) against the ground: behind what
    /// [`SpiceNetlist::with_series`](crate::spice::SpiceNetlist::with_series) put between the pin and its net. Without
    /// that, it is the voltage of the net, as from [`SpiceDeck::voltage`].
    ///
    /// # Errors
    /// If `pin` is not a pin of a simulated part, its model does not have the pin, or
    /// [`PartPinError::Probe`] if the pin is on the ground or its node cannot be probed.
    pub fn voltage_at_pin(&self, pin: impl PartPinRef) -> Result<Probe, PartPinError> {
        let node = self.netlist().node_at_pin(&pin)?;
        let net = self.netlist().net_of_node(node).unwrap_or(node);
        let node = probeable(net, node).map_err(PartPinError::Probe)?;
        Ok(Probe::node_voltage(&node))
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
        probeable(net, node)
    }
}

/// `node`, the node of the net `net`, if a probe can refer to it.
fn probeable(net: &str, node: &str) -> Result<String, ProbeError> {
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
    pub(super) element: String,
}

impl Source {
    /// The element name, e.g. `V1`.
    pub fn element(&self) -> &str {
        &self.element
    }
}
