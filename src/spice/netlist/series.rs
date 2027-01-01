//! A resistance and an inductance between a pin and its net, only in the simulation
//! ([`SpiceNetlist::with_series`]).

use std::fmt;

use super::{SimulatedElement, SimulatedPart, SpiceLine, SpiceNetlist, fmt_unknown_part};
#[cfg(doc)]
use crate::spice::SpiceDeck;
use crate::{
    circuit::Node,
    spice::{
        analysis::{PartRef, ProbeError},
        location::{NodePart, belongs_to},
        spice_number,
        terminals::Names,
    },
    subcircuit::ProbePoint,
};

/// A resistance, an inductance or both in series, for [`SpiceNetlist::with_series`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Series {
    ohms: Option<f64>,
    henries: Option<f64>,
}

#[track_caller]
fn positive(value: f64, what: &str) -> f64 {
    assert!(
        value.is_finite() && value > 0.0,
        "the {what} in series with a pin must be finite and positive: {value}"
    );
    value
}

impl Series {
    /// A resistance in ohms.
    ///
    /// # Panics
    /// If `ohms` is not finite and positive.
    #[track_caller]
    pub fn resistance(ohms: f64) -> Self {
        Series {
            ohms: Some(positive(ohms, "resistance")),
            henries: None,
        }
    }

    /// An inductance in henries.
    ///
    /// # Panics
    /// If `henries` is not finite and positive.
    #[track_caller]
    pub fn inductance(henries: f64) -> Self {
        Series {
            ohms: None,
            henries: Some(positive(henries, "inductance")),
        }
    }

    /// With the resistance `ohms`, replacing one given before.
    ///
    /// # Panics
    /// If `ohms` is not finite and positive.
    #[track_caller]
    #[must_use]
    pub fn with_resistance(mut self, ohms: f64) -> Self {
        self.ohms = Some(positive(ohms, "resistance"));
        self
    }
}

/// What [`SpiceNetlist::with_series`] added at a pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AddedSeries {
    instance: String,
    ref_name: String,
    pin: String,
    /// The node of the net.
    net: String,
    /// The elements, from the net to the pin.
    pub(super) lines: Vec<SeriesLine>,
}

/// An `R` or `L` element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeriesLine {
    pub(super) name: String,
    /// The node towards the net, and the one towards the pin.
    pub(super) nodes: [String; 2],
    pub(super) value: String,
}

impl AddedSeries {
    /// Whether `node`, as ngspice names it, is a node or an element of it, other than the node of the net.
    pub(super) fn has(&self, node: &str) -> bool {
        (self.lines.iter())
            .any(|line| line.nodes[1].eq_ignore_ascii_case(node) || belongs_to(node, &line.name))
    }

    /// The pin.
    pub(super) fn location(&self) -> NodePart {
        NodePart {
            instance: self.instance.clone(),
            ref_name: self.ref_name.clone(),
            pins: vec![self.pin.clone()],
            simulated: true,
        }
    }
}

/// A pin of a part, given to [`SpiceNetlist::with_series`], [`SpiceNetlist::node_at_pin`] and
/// [`SpiceDeck::voltage_at_pin`]:
///
/// - its [`Node`], a field of what [`CircuitBuilder::instantiate_part`] returned (`c1.p1`). A node that is only
///   connected to the pin does not tell which pin is meant, and is an error.
/// - a [`ProbePoint`] that a subcircuit made from the node of a pin inside it.
/// - the part with the pin ID, `(&u1, "vcc")` or `("/cc/r_sense", "1")`: the part as in [`PartRef`], by its
///   instance path if it is inside a subcircuit.
///
/// [`CircuitBuilder::instantiate_part`]: crate::circuit::CircuitBuilder::instantiate_part
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a pin of a part",
    label = "neither the node of a pin nor a part with a pin ID",
    note = "give the node of the pin (`c1.p1`), or the part with the pin ID (`(\"/sub/r1\", \"1\")`)"
)]
pub trait PartPinRef: sealed::Sealed {}

impl PartPinRef for Node {}
impl PartPinRef for &Node {}
impl PartPinRef for ProbePoint {}
impl PartPinRef for &ProbePoint {}
impl<P: PartRef, S: AsRef<str>> PartPinRef for (P, S) {}

mod sealed {
    use super::{Node, PartPinError, PartRef, ProbePoint, SpiceNetlist};

    pub trait Sealed {
        /// The instance path of the part and the pin ID, not checked if they are given as names.
        fn find_pin<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), PartPinError>;
    }

    macro_rules! nodes {
        ($($type:ty: |$pin:ident| $node:expr),* $(,)?) => { $(
            impl Sealed for $type {
                fn find_pin<'a>(
                    &'a self,
                    netlist: &'a SpiceNetlist,
                ) -> Result<(&'a str, &'a str), PartPinError> {
                    let $pin = self;
                    netlist.circuit_nodes.find_pin($node)
                }
            }
        )* };
    }

    nodes!(
        Node: |pin| *pin,
        &Node: |pin| **pin,
        ProbePoint: |pin| pin.node(),
        &ProbePoint: |pin| pin.node(),
    );

    impl<P: PartRef, S: AsRef<str>> Sealed for (P, S) {
        fn find_pin<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), PartPinError> {
            let part = netlist.part_name(&self.0).map_err(PartPinError::Probe)?;
            Ok((part, self.1.as_ref()))
        }
    }
}

/// Why a [`PartPinRef`] is not a pin of the simulation, or cannot have something in series.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PartPinError {
    /// The node or the part is not one of the circuit of the netlist, or its voltage cannot be probed.
    Probe(ProbeError),
    /// The [`Node`] is inside a subcircuit of the circuit.
    PinInSubcircuit,
    /// The [`Node`] is not that of a pin, but at most connected to some.
    NotAPin,
    /// The netlist has no simulated part at this instance path.
    UnknownPart {
        /// The instance path asked for.
        name: String,
        /// The instance paths it may be meant for: those of the parts with the same last name or
        /// with this reference, or of all the simulated parts if there are none.
        candidates: Vec<String>,
    },
    /// The part has no such pin.
    UnknownPin {
        /// The instance path of the part.
        instance: String,
        /// The pin ID asked for.
        pin: String,
        /// The pin IDs of the part.
        candidates: Vec<String>,
    },
    /// The model of the part does not have the pin: no current flows through it in the simulation.
    NotModeled {
        /// The instance path of the part.
        instance: String,
        /// The pin ID.
        pin: String,
        /// The IDs of the pins that the model has.
        candidates: Vec<String>,
    },
    /// The part connects the pin to others inside, which would bypass what is added.
    Bypassed {
        /// The instance path of the part.
        instance: String,
        /// The pin ID.
        pin: String,
        /// The IDs of the pins connected to it.
        others: Vec<String>,
    },
    /// The model has the pin on a port named `GND`, its own or that of a subcircuit in it. ngspice reads this name
    /// as the ground, whatever the port is connected to, so what is added would have no effect.
    GndPort {
        /// The instance path of the part.
        instance: String,
        /// The pin ID.
        pin: String,
    },
    /// The pin has something in series already.
    AlreadyAdded {
        /// The instance path of the part.
        instance: String,
        /// The pin ID.
        pin: String,
    },
}

impl fmt::Display for PartPinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PartPinError::Probe(error) => write!(f, "{error}"),
            PartPinError::PinInSubcircuit => write!(
                f,
                "the node is inside a subcircuit: give the instance path of the part with the pin ID, \
                 e.g. `(\"/sub/r1\", \"1\")`, or make the pin one of the `ProbePoints` of the subcircuit"
            ),
            PartPinError::NotAPin => write!(
                f,
                "the node is not a pin of a part: give the pin itself, e.g. `c1.p1`, not a node \
                 connected to it"
            ),
            PartPinError::UnknownPart { name, candidates } => fmt_unknown_part(f, name, candidates),
            PartPinError::UnknownPin {
                instance,
                pin,
                candidates,
            } => write!(
                f,
                "{instance} has no pin {pin:?}; its pins are: {}",
                candidates.join(", ")
            ),
            PartPinError::NotModeled {
                instance,
                pin,
                candidates,
            } => write!(
                f,
                "the model of {instance} does not have the pin {pin:?}, so no current flows through it; \
                 the pins it has are: {}",
                candidates.join(", ")
            ),
            PartPinError::Bypassed {
                instance,
                pin,
                others,
            } => write!(
                f,
                "{instance} connects the pin {pin:?} to {} inside, which would bypass what is in series \
                 with it",
                others.join(", ")
            ),
            PartPinError::GndPort { instance, pin } => write!(
                f,
                "the model of {instance} has the pin {pin:?} on a port named `GND`, which ngspice reads as \
                 the ground, so nothing in series with it has an effect: rename the port in the model"
            ),
            PartPinError::AlreadyAdded { instance, pin } => write!(
                f,
                "the pin {pin:?} of {instance} has something in series already: start from the netlist \
                 without it"
            ),
        }
    }
}

impl std::error::Error for PartPinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PartPinError::Probe(error) => std::error::Error::source(error),
            _ => None,
        }
    }
}

impl SpiceNetlist {
    /// The netlist with `series` between `pin` and its net: the resistance or the inductance of a trace or a lead,
    /// without a change of the circuit under test.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::{Capacitor0603, Resistor0603},
    ///     circuit::CircuitBuilder,
    ///     naming::NetLabel,
    ///     spice::Series,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let load = c.instantiate_part(Resistor0603::new("50"));
    /// let decoupling = c.instantiate_part(Capacitor0603::new("100n"));
    /// c.connect(load.p1, decoupling.p1);
    /// c.connect(load.p2, decoupling.p2);
    /// c.label(load.p1, NetLabel::global("VCC"));
    /// c.label(load.p2, NetLabel::global("GND"));
    /// let ideal = c.build(&()).to_netlist()?.to_spice()?;
    ///
    /// // 5 nH from the load to the capacitor.
    /// let real = ideal.with_series(decoupling.p1, Series::inductance(5e-9))?;
    /// assert!(real.to_string().contains("Lseries_C1_1 VCC C1_1_pin 5e-9\n"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// The net keeps its name and its node, on the side of the other parts: [`SpiceDeck::voltage`] of any pin is
    /// the voltage there. [`SpiceDeck::voltage_at_pin`] is the one at the part, which a
    /// [`StressCheck`](crate::spice::stress::StressCheck) and a
    /// [`PowerBudget`](crate::spice::power::PowerBudget) also take. Make these from the changed netlist.
    ///
    /// # Errors
    /// If `pin` is not a pin of a simulated part, or `series` would have no effect there: the model does not have the
    /// pin or has it on a port named `GND`, or the part connects it to another pin. If the pin has something in
    /// series already.
    pub fn with_series(
        &self,
        pin: impl PartPinRef,
        series: Series,
    ) -> Result<SpiceNetlist, PartPinError> {
        let (part, pin, net) = self.find_part_pin(&pin)?;
        let instance = || part.instance.clone();
        let others: Vec<String> = (part.pins.ids().iter())
            .filter(|other| *other != pin && part.pins.is_connected_to(pin, |p| p == *other))
            .cloned()
            .collect();
        if !others.is_empty() {
            return Err(PartPinError::Bypassed {
                instance: instance(),
                pin: pin.to_string(),
                others,
            });
        }
        if (self.elements[part.elements.clone()].iter())
            .any(|e| e.gnd_pins.iter().any(|p| p == pin))
        {
            return Err(PartPinError::GndPort {
                instance: instance(),
                pin: pin.to_string(),
            });
        }
        if (self.series.iter()).any(|added| added.instance == part.instance && added.pin == pin) {
            return Err(PartPinError::AlreadyAdded {
                instance: instance(),
                pin: pin.to_string(),
            });
        }

        let (inner, lines) = self.series_lines(part, pin, net, series);
        let mut netlist = self.clone();
        for line in &mut netlist.elements[part.elements.clone()] {
            line.move_pin(pin, &inner);
            #[cfg(feature = "shared-ngspice")]
            for device in &mut netlist.cosim_devices {
                if device.element == line.name {
                    device.nodes.clone_from(&line.nodes);
                }
            }
        }
        netlist.series.push(AddedSeries {
            instance: instance(),
            ref_name: part.ref_name.clone(),
            pin: pin.to_string(),
            net: net.to_string(),
            lines,
        });
        Ok(netlist)
    }

    /// The new node for `pin` of `part`, and the elements of `series` from the node `net` to it.
    fn series_lines(
        &self,
        part: &SimulatedPart,
        pin: &str,
        net: &str,
        series: Series,
    ) -> (String, Vec<SeriesLine>) {
        let added = || self.series.iter().flat_map(|added| &added.lines);
        let mut element_names = Names::new(
            (self.elements.iter().map(|line| &line.name))
                .chain(self.terminals().map(|terminal| &terminal.source))
                .chain(added().map(|line| &line.name))
                .map(String::as_str),
        );
        let mut node_names = Names::new(
            (self.nodes.values())
                .chain(self.terminals().map(|terminal| &terminal.inner))
                .chain(added().map(|line| &line.nodes[1]))
                .map(String::as_str),
        );
        // Without a `.`: `X1.1` is how ngspice names the node `1` inside the subcircuit of `X1`.
        let name: String = (format!("{}_{pin}", part.ref_name).chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let inner = node_names.unused(format!("{name}_pin"));
        let mut lines = Vec::new();
        let mut from = net.to_string();
        if let Some(ohms) = series.ohms {
            let to = match series.henries {
                Some(_) => node_names.unused(format!("{name}_series")),
                None => inner.clone(),
            };
            lines.push(SeriesLine {
                name: element_names.unused(format!("Rseries_{name}")),
                nodes: [from, to.clone()],
                value: spice_number(ohms),
            });
            from = to;
        }
        if let Some(henries) = series.henries {
            lines.push(SeriesLine {
                name: element_names.unused(format!("Lseries_{name}")),
                nodes: [from, inner.clone()],
                value: spice_number(henries),
            });
        }
        (inner, lines)
    }

    /// The part of `pin`, the pin ID, and the node the elements of the part have there.
    fn find_part_pin<'n: 'p, 'p>(
        &'n self,
        pin: &'p impl PartPinRef,
    ) -> Result<(&'n SimulatedPart, &'p str, &'n str), PartPinError> {
        let (instance, pin) = pin.find_pin(self)?;
        let Some(part) = self.parts.iter().find(|part| part.instance == instance) else {
            return Err(PartPinError::UnknownPart {
                name: instance.to_string(),
                candidates: self.similar_parts(instance),
            });
        };
        if !part.pins.contains(pin) {
            return Err(PartPinError::UnknownPin {
                instance: instance.to_string(),
                pin: pin.to_string(),
                candidates: part.pins.ids().to_vec(),
            });
        }
        let mut modeled = (self.elements[part.elements.clone()].iter())
            .flat_map(|line| line.pins.iter().zip(&line.nodes));
        match modeled.clone().find(|(id, _)| *id == pin) {
            Some((_, node)) => Ok((part, pin, node)),
            None => {
                let mut candidates: Vec<String> = Vec::new();
                for (id, _) in &mut modeled {
                    if !candidates.contains(id) {
                        candidates.push(id.clone());
                    }
                }
                Err(PartPinError::NotModeled {
                    instance: instance.to_string(),
                    pin: pin.to_string(),
                    candidates,
                })
            }
        }
    }

    /// The SPICE node name of the part at its `pin`, behind what [`Self::with_series`] put between the pin and its
    /// net: to write in a [`SpiceDeck::directive`] or [`SpiceDeck::control`]. Without something in series, it is
    /// the node of the net, as from [`Self::node`] (`"0"` for the ground).
    ///
    /// ```
    /// # use cuprite_wire::{
    /// #     basic::Resistor0603, circuit::CircuitBuilder, naming::NetLabel, spice::{IndependentSource, Series},
    /// # };
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let vin = c.instantiate_part(IndependentSource::voltage(5.0));
    /// # let load = c.instantiate_part(Resistor0603::new("1k"));
    /// # c.connect(vin.p, load.p1);
    /// # c.connect(load.p2, vin.n);
    /// # c.label(vin.p, NetLabel::local("IN"));
    /// # c.label(vin.n, NetLabel::global("GND"));
    /// let ideal = c.build(&()).to_netlist()?.to_spice()?;
    /// let real = ideal.with_series(load.p1, Series::inductance(5e-9))?;
    /// // A stray capacitance at the part, behind the 5 nH.
    /// let stray = format!("Cstray {} 0 1p", real.node_at_pin(load.p1)?);
    /// assert_eq!(stray, "Cstray R1_1_pin 0 1p");
    /// assert_eq!(real.node(load.p1)?, "/IN");
    /// let deck = real.deck().directive(stray);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// Ask the netlist that the deck is made from: [`Self::with_series`] returns another one, where the pin has
    /// another node.
    ///
    /// # Errors
    /// If `pin` is not a pin of a simulated part, or its model does not have the pin.
    pub fn node_at_pin(&self, pin: impl PartPinRef) -> Result<&str, PartPinError> {
        self.find_part_pin(&pin).map(|(_, _, node)| node)
    }

    /// The elements that [`Self::with_series`] added.
    pub(crate) fn series_elements(&self) -> impl Iterator<Item = SimulatedElement<'_>> {
        let lines = self.series.iter().flat_map(|added| &added.lines);
        lines.map(|line| SimulatedElement {
            name: &line.name,
            nodes: &line.nodes,
            terminals: &[],
        })
    }

    /// The nodes between a net and an element, which start an analysis at the voltage of the net, each after the node
    /// of the net: those added at a pin, and those inside the sources that measure currents.
    pub(crate) fn inner_nodes(&self) -> Vec<(&str, &str)> {
        let added = (self.series.iter())
            .flat_map(|added| (added.lines.iter()).map(|line| (added.net.as_str(), line)))
            .map(|(net, line)| (net, line.nodes[1].as_str()));
        let measured = self.terminals().map(|terminal| {
            let of_pin = added.clone().find(|(_, inner)| *inner == terminal.net);
            let net = of_pin.map_or(terminal.net.as_str(), |(net, _)| net);
            (net, terminal.inner.as_str())
        });
        added.clone().chain(measured).collect()
    }
}

impl SpiceLine {
    /// Connects `pin` to `node` instead of its net.
    fn move_pin(&mut self, pin: &str, node: &str) {
        for (place, _) in (self.pins.iter().enumerate()).filter(|(_, id)| *id == pin) {
            self.nodes[place] = node.to_string();
            for terminal in &mut self.terminals {
                if terminal.places.contains(&place) {
                    terminal.net = node.to_string();
                }
            }
        }
    }
}
