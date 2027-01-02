//! SPICE netlist (deck body) export.
//!
//! See [SPICE Netlist Format](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/spice_netlist_format.md) for the format.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt, io,
    path::PathBuf,
    sync::Arc,
};

use cuprite_wire_kicad_lib::spice_lib::InnerGndPort;

use crate::{
    circuit::Node,
    error::{CircuitError, CircuitErrorKind, CircuitErrors, CircuitWarning, DeniedWarnings, warn},
    naming::{case_insensitive_duplicates, natural_cmp},
    netlist::{Component, Netlist},
    parts::PartPins,
    spice::{
        ModelSource, NodeLocation, SpiceDeck, SpiceDialect, SpiceElement, SpicePartInfo,
        SpiceProblem,
        analysis::{GivenPart, NetRef, ProbeError},
        library,
        location::{self, NodePart},
        model, spice_path,
        stress::{Ratings, check_ratings},
        terminals::{self, Names, Terminal},
        variation::{Matching, Parameter, Tolerance, Toleranced, Variation},
    },
    trace::Trace,
    uncompared::Uncompared,
};

mod circuit_nodes;
mod matching;
mod models;
mod node_name;
mod series;
mod values;
mod warnings;

pub(crate) use circuit_nodes::CircuitNodes;
use models::{ModelKey, Models};
use node_name::check_node_name;
pub use node_name::spice_node_name;
pub use series::{PartPinError, PartPinRef, Series};
pub(crate) use values::fmt_unknown_part;
use values::{TolerancedValue, find_value};
use warnings::{
    floating_unplaced_units, inner_gnd_warnings, ratings_not_measured, simulated_dnp,
    tolerance_not_in_transient, unmodeled_pins, unsimulated_value, unused_pins,
};

/// The node name of the ground.
pub const GROUND: &str = "0";

/// How [`Netlist::to_spice_with`] makes a SPICE netlist. The default is what [`Netlist::to_spice`] does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpiceOptions {
    /// Nets connected to the ground (node [`GROUND`]) besides `GND` (in any case) and `0`, by their
    /// exact net names (e.g. `AGND`, or `/sensor/AGND` for a local label in a subcircuit). A name no
    /// net has is reported ([`CircuitWarningKind::UnknownGroundNet`]).
    ///
    /// [`CircuitWarningKind::UnknownGroundNet`]: crate::error::CircuitWarningKind::UnknownGroundNet
    pub ground_nets: Vec<String>,
    /// Whether to leave out the parts without SPICE information
    /// ([`SpiceOptions::exclude_unsupported`]).
    pub exclude_unsupported: bool,
    /// Whether the power of every part can be measured ([`SpiceOptions::measure_power`]).
    pub measure_power: bool,
}

impl SpiceOptions {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a net connected to the ground, by its exact net name (e.g. `AGND`).
    #[must_use]
    pub fn ground_net(mut self, net_name: impl Into<String>) -> Self {
        self.ground_nets.push(net_name.into());
        self
    }

    /// Leaves out the parts that do not say how to simulate them ([`Part::spice`] is `None`)
    /// instead of reporting [`CircuitErrorKind::SpiceUnsupported`], as if they were
    /// [`SpicePartInfo::Excluded`]: for a test bench that looks at a few parts of a large circuit.
    ///
    /// The result is that of a circuit without these parts, which nothing in it tells.
    /// [`SpiceNetlist::excluded`] lists them: compare the list in the test, so that a part added
    /// later is not left out unnoticed. Mistakes in the SPICE information of a part and missing
    /// model libraries are still errors.
    ///
    /// [`Part::spice`]: crate::parts::Part::spice
    #[must_use]
    pub fn exclude_unsupported(mut self) -> Self {
        self.exclude_unsupported = true;
        self
    }

    /// Puts a 0 V source in series with each pin of the transistors, switches and subcircuits, also of
    /// those without a rating, for a [`PowerBudget`](crate::spice::power::PowerBudget): their power
    /// is measured there. The sources do not change the simulation, but make it slower.
    #[must_use]
    pub fn measure_power(mut self) -> Self {
        self.measure_power = true;
        self
    }

    fn is_ground_net(&self, net_name: &str) -> bool {
        self.ground_nets.iter().any(|name| name == net_name)
    }
}

/// A part that [`SpiceOptions::exclude_unsupported`] left out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExcludedPart {
    /// The instance path ([`Component::instance_path`]).
    pub instance: String,
    /// The reference, e.g. `J1`.
    pub ref_name: String,
    /// Where it was instantiated.
    pub trace: Trace,
}

/// A netlist checked and resolved for SPICE. Write it with [`SpiceNetlist::write`] or `Display`,
/// or add analyses with [`SpiceNetlist::deck`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiceNetlist {
    title: String,
    includes: BTreeSet<PathBuf>,
    /// Dialects of the models, with whether the model is inline (selecting ngspice's compatibility mode).
    dialects: BTreeSet<(SpiceDialect, bool)>,
    /// Inline model definitions.
    models: BTreeMap<ModelKey, String>,
    elements: Vec<SpiceLine>,
    /// SPICE node name of each net used by an element, keyed by the net name.
    nodes: BTreeMap<String, String>,
    /// The element names of each component with elements, keyed by its instance path
    /// ([`Component::instance_path`]).
    instances: Arc<BTreeMap<String, Vec<String>>>,
    /// The values with a tolerance, sorted by the instance path.
    tolerances: Vec<TolerancedValue>,
    /// What [`SpiceNetlist::with_matching`] added.
    matchings: Vec<Matching>,
    /// The components with elements, sorted by the instance path.
    parts: Vec<SimulatedPart>,
    /// The warnings of the conversion ([`SpiceNetlist::warnings`]).
    warnings: Vec<CircuitWarning>,
    /// The parts left out by [`SpiceOptions::exclude_unsupported`], sorted by the instance path.
    excluded: Vec<ExcludedPart>,
    /// The parts of each net used by an element, keyed by the net name.
    net_parts: Arc<BTreeMap<String, Vec<NodePart>>>,
    /// The nets and the parts of the [`Node`]s of the circuit. Not compared: two builds of the same circuit have
    /// different builders.
    circuit_nodes: Uncompared<Arc<CircuitNodes>>,
    /// What [`SpiceNetlist::with_series`] added.
    series: Vec<series::AddedSeries>,
    #[cfg(feature = "shared-ngspice")]
    cosim_devices: Vec<crate::spice::cosim::CosimInstance>,
}

/// A component with elements, for the stress check and the power budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SimulatedPart {
    pub(crate) instance: String,
    pub(crate) ref_name: String,
    pub(crate) ratings: Ratings,
    pub(crate) pins: PartPins,
    /// The indices of its elements in [`SpiceNetlist::elements`].
    pub(crate) elements: std::ops::Range<usize>,
    /// The SPICE nodes of the pins that its elements do not have, without those that no element uses.
    pub(crate) unmodeled_nodes: Vec<String>,
    pub(crate) trace: Trace,
}

/// The parts of the elements of a [`SpiceNetlist`], for the results of its runs.
#[derive(Debug, Clone)]
pub(crate) struct ElementOwners {
    /// [`SpiceNetlist::instances`].
    instances: Arc<BTreeMap<String, Vec<String>>>,
    pub(crate) circuit_nodes: Uncompared<Arc<CircuitNodes>>,
}

impl ElementOwners {
    /// The instance path of the part that `element`, as ngspice names it, belongs to: one of its
    /// elements (`r1`), or an element inside its model (`q.xu1.q3`).
    pub(crate) fn instance_of(&self, element: &str) -> Option<&str> {
        (self.instances.iter())
            .flat_map(|(instance, elements)| elements.iter().map(move |e| (instance, e)))
            .filter(|(_, name)| location::belongs_to(element, name))
            // The name of an element may have a `.`: of `XU1` and `XU1.A`, take the one that says more.
            .max_by_key(|(_, name)| name.len())
            .map(|(instance, _)| instance.as_str())
    }
}

/// An element of a [`SimulatedPart`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct SimulatedElement<'a> {
    pub(crate) name: &'a str,
    pub(crate) nodes: &'a [String],
    /// The terminals whose currents are measured.
    pub(crate) terminals: &'a [Terminal],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpiceLine {
    name: String,
    /// The pin ID of each node.
    pins: Vec<String>,
    /// The IDs of the pins on ports named `GND` of its subcircuit or of one inside it.
    gnd_pins: Vec<String>,
    nodes: Vec<String>,
    args: String,
    /// [`SpiceElement::original_model`].
    original_model: Option<String>,
    /// The included libraries of its models ([`ModelSource::Include`]).
    libraries: Vec<ModelSource>,
    /// The parameters that `args` may set, if it is an instance of a subcircuit whose parameters
    /// are known.
    known_params: Option<Vec<String>>,
    /// The terminals with a source that measures the current, for the stress check.
    terminals: Vec<Terminal>,
}

impl SpiceLine {
    /// Writes the line of the element, after those of the sources at its terminals.
    fn write(&self, f: &mut impl fmt::Write) -> fmt::Result {
        let mut nodes = self.nodes.clone();
        for terminal in &self.terminals {
            let source = [terminal.net.clone(), terminal.inner.clone()];
            write_element_line(f, &terminal.source, &source, "0")?;
            for &place in &terminal.places {
                nodes[place].clone_from(&terminal.inner);
            }
        }
        write_element_line(f, &self.name, &nodes, &self.args)
    }
}

/// An element line whose nodes are still net indices.
struct PendingLine<'a> {
    name: String,
    /// [`SpiceLine::pins`].
    pins: Vec<String>,
    nets: Vec<usize>,
    args: String,
    /// [`SpiceLine::original_model`].
    original_model: Option<String>,
    /// [`SpiceLine::libraries`].
    libraries: Vec<ModelSource>,
    /// [`SpiceLine::known_params`].
    known_params: Option<Vec<String>>,
    /// The pins on ports named `GND`.
    gnd_ports: Vec<GndPort>,
    /// The ports `GND` in its model that are not on the ground, or only if the net is.
    inner_gnd: Vec<(InnerGndPort, Option<usize>)>,
    /// Whether the currents of the terminals are measured.
    measured: bool,
    /// The trace of the component.
    trace: &'a Trace,
    #[cfg(feature = "shared-ngspice")]
    cosim_device: Option<crate::spice::cosim::CosimDevice>,
}

/// A pin on a port named `GND` of a subcircuit, which ngspice reads as the ground.
struct GndPort {
    ref_name: String,
    pin_id: String,
    /// The index of the net of the pin.
    net: usize,
    subcircuit: String,
    port: String,
}

/// The pins of a component that its model does not have ([`unused_pins`]), and the elements it has.
struct UnusedPins<'a> {
    component: &'a Component,
    /// The IDs of the pins with the indices of their nets.
    pins: Vec<(String, usize)>,
    /// The indices of the lines of the component.
    lines: std::ops::Range<usize>,
}

/// Writes the line of an element: its name, its nodes and the arguments, if any.
pub(crate) fn write_element_line(
    f: &mut impl fmt::Write,
    name: &str,
    nodes: &[String],
    args: &str,
) -> fmt::Result {
    write!(f, "{name}")?;
    for node in nodes {
        write!(f, " {node}")?;
    }
    if !args.is_empty() {
        write!(f, " {args}")?;
    }
    writeln!(f)
}

/// The name of the element of `device` of `component` with the suffix `suffix`.
///
/// On a board, it is the device letter followed by the reference with `:` after the name of the
/// board (`Rsupply:R1` for `supply/R1`): ngspice reads `/` in `@Rsupply/R1[p]` as a division
/// (44.2). Other characters of the name of the board than ASCII letters, digits and `_` become
/// `_`, as the `#` of automatic names. The device letter is always written, so that the
/// elements of the boards `x` and `Rx` differ.
fn component_element_name(component: &Component, device: char, suffix: &str) -> String {
    let Some(board) = &component.board else {
        return element_name(device, &component.ref_name, suffix);
    };
    let mut name = String::from(device);
    for part in board.names() {
        name.extend(part.chars().map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' => c,
            _ => '_',
        }));
        name.push(':');
    }
    // The reference on the board: the name of the board is everything before the last `/`.
    let ref_name = component.ref_name.rsplit('/').next().unwrap_or_default();
    name + ref_name + suffix
}

/// The element name: the device letter followed by the reference, unless the reference
/// already starts with it (case-sensitively, like KiCad), and the suffix.
fn element_name(device: char, ref_name: &str, suffix: &str) -> String {
    if ref_name.starts_with(device) {
        format!("{ref_name}{suffix}")
    } else {
        format!("{device}{ref_name}{suffix}")
    }
}

/// What [`Netlist::to_spice_with`] collects from the components, in their order.
#[derive(Default)]
struct Conversion<'a> {
    lines: Vec<PendingLine<'a>>,
    /// [`SpiceNetlist::instances`].
    instances: BTreeMap<String, Vec<String>>,
    tolerances: Vec<TolerancedValue>,
    /// The parts, each with the nets of the pins that its elements do not have.
    parts: Vec<(SimulatedPart, Vec<usize>)>,
    excluded: Vec<ExcludedPart>,
    unused_pins: Vec<UnusedPins<'a>>,
    models: Models<'a>,
    /// Whether the elements of a component are missing because of an error.
    incomplete: bool,
    errors: Vec<CircuitError>,
    warnings: Vec<CircuitWarning>,
}

impl<'a> Conversion<'a> {
    /// Checks `component` and adds its elements, unless it has none or cannot be exported. `net`
    /// is the index of the net of a pin, and `alone` whether the pin is the only one on it.
    fn add_component(
        &mut self,
        component: &'a Component,
        net: impl Fn(&str) -> usize,
        alone: impl Fn(&str) -> bool,
        options: &SpiceOptions,
    ) {
        let info = component.part.spice();
        if info.is_none() && options.exclude_unsupported {
            self.excluded.push(ExcludedPart {
                instance: component.instance_path(),
                ref_name: component.ref_name.clone(),
                trace: component.trace.clone(),
            });
            return;
        }
        let Some(info) = check_component(component, info, &mut self.errors) else {
            self.incomplete = true;
            return;
        };
        let SpicePartInfo::Elements {
            elements,
            unused_pins: unused,
            ignored_pins: ignored,
            tolerances,
            ratings,
        } = info
        else {
            return;
        };
        self.warnings
            .extend(floating_unplaced_units(component, &elements, alone));
        self.warnings.extend(simulated_dnp(component));
        self.warnings.extend(ratings_not_measured(component));
        self.warnings
            .extend(unsimulated_value(component, &elements));
        self.warnings.extend(tolerance_not_in_transient(
            component,
            &elements,
            &tolerances,
        ));
        let unmodeled = (unmodeled_pins(component, &unused, &ignored).into_iter())
            .map(&net)
            .collect();
        self.add_part(component, &elements, ratings, unmodeled);
        self.add_tolerances(component, &elements, tolerances);
        self.unused_pins.push(UnusedPins {
            component,
            pins: (unused_pins(component, &elements, unused, &ignored).into_iter())
                .map(|pin_id| {
                    let net = net(&pin_id);
                    (pin_id, net)
                })
                .collect(),
            lines: self.lines.len()..self.lines.len() + elements.len(),
        });
        let measured = ratings.needs_current() || options.measure_power;
        self.add_lines(component, &elements, measured, net);
    }

    /// Adds `component` with its `ratings` for the stress check, before the lines of its
    /// `elements`. `unmodeled` are the nets of the pins that they do not have.
    fn add_part(
        &mut self,
        component: &Component,
        elements: &[SpiceElement],
        ratings: Ratings,
        unmodeled: Vec<usize>,
    ) {
        if let Err(reason) = check_ratings(&ratings, elements.iter().map(|e| e.device)) {
            self.errors.push(CircuitError::new(
                CircuitErrorKind::InvalidRating {
                    ref_name: component.ref_name.clone(),
                    reason,
                },
                component.trace.clone(),
            ));
        }
        let first = self.lines.len();
        let part = SimulatedPart {
            instance: component.instance_path(),
            ref_name: component.ref_name.clone(),
            ratings,
            pins: component.pins.clone(),
            elements: first..first + elements.len(),
            unmodeled_nodes: Vec::new(),
            trace: component.trace.clone(),
        };
        self.parts.push((part, unmodeled));
    }

    /// Adds the `tolerances` of `component` with the places of the values, before the lines of its
    /// `elements`.
    fn add_tolerances(
        &mut self,
        component: &Component,
        elements: &[SpiceElement],
        tolerances: Vec<(Parameter, Tolerance)>,
    ) {
        for (parameter, tolerance) in tolerances {
            let places = elements
                .iter()
                .zip(self.lines.len()..)
                .map(|(element, index)| {
                    let args = element.args.trim();
                    let model = element.written_model();
                    find_value(
                        index,
                        element.device,
                        args,
                        model.as_ref(),
                        &parameter,
                        &tolerance,
                    )
                })
                .collect::<Result<Vec<_>, String>>();
            match places {
                Ok(places) => self.tolerances.push(TolerancedValue {
                    item: Toleranced {
                        instance: component.instance_path(),
                        parameter,
                        tolerance,
                    },
                    places,
                }),
                Err(reason) => self.errors.push(CircuitError::new(
                    CircuitErrorKind::InvalidTolerance {
                        ref_name: component.ref_name.clone(),
                        reason,
                    },
                    component.trace.clone(),
                )),
            }
        }
    }

    /// Adds the lines of the `elements` of `component` and their models. With `measured`, the
    /// stress check or the power budget needs the currents of the elements.
    fn add_lines(
        &mut self,
        component: &'a Component,
        elements: &[SpiceElement],
        measured: bool,
        net: impl Fn(&str) -> usize,
    ) {
        let names: Vec<String> = elements
            .iter()
            .map(|element| component_element_name(component, element.device, &element.suffix))
            .collect();
        for (element, name) in elements.iter().zip(&names) {
            for model in &element.models {
                self.models.add(model, &component.trace, &mut self.errors);
            }
            self.models.add_floating_gnd(element, &component.trace);
            self.lines.push(PendingLine {
                name: name.clone(),
                pins: element.nodes.clone(),
                nets: element.nodes.iter().map(|pin_id| net(pin_id)).collect(),
                args: element.args.trim().to_string(),
                original_model: element.original_model.clone(),
                libraries: (element.models.iter())
                    .filter(|model| matches!(model, ModelSource::Include { .. }))
                    .cloned()
                    .collect(),
                known_params: element.known_params(),
                gnd_ports: gnd_ports(component, element, &net),
                inner_gnd: (element.inner_gnd_ports().into_iter())
                    .map(|inner| {
                        let pin_id = inner.port.and_then(|port| element.nodes.get(port));
                        let net = pin_id.map(|pin_id| net(pin_id));
                        (inner, net)
                    })
                    .collect(),
                measured: measured && terminals::DEVICES.contains(&element.device),
                trace: &component.trace,
                #[cfg(feature = "shared-ngspice")]
                cosim_device: component.part.cosim_device().cloned(),
            });
        }
        self.instances.insert(component.instance_path(), names);
    }
}

/// The pins of `component` on the ports named `GND` of the subcircuit of `element`.
fn gnd_ports(
    component: &Component,
    element: &SpiceElement,
    net: impl Fn(&str) -> usize,
) -> Vec<GndPort> {
    let Some((subcircuit, ports)) = element.gnd_ports() else {
        return Vec::new();
    };
    ports
        .into_iter()
        .filter_map(|(index, port)| {
            let pin_id = element.nodes.get(index)?;
            Some(GndPort {
                ref_name: component.ref_name.clone(),
                pin_id: pin_id.clone(),
                net: net(pin_id),
                subcircuit: subcircuit.clone(),
                port,
            })
        })
        .collect()
}

impl Netlist {
    /// Resolves the SPICE information of every component and checks it, with the default
    /// [`SpiceOptions`].
    ///
    /// # Errors
    /// See [`Netlist::to_spice_with`].
    pub fn to_spice(&self) -> Result<SpiceNetlist, CircuitErrors> {
        self.to_spice_with(&SpiceOptions::default())
    }

    /// Resolves the SPICE information of every component and checks it.
    ///
    /// # Errors
    /// The problems found in the SPICE information (a part without SPICE information, an unused
    /// pin not declared unused, colliding node or element names, conflicting models, no ground,
    /// ...). All errors are collected, each with the trace of the
    /// component or the net.
    pub fn to_spice_with(&self, options: &SpiceOptions) -> Result<SpiceNetlist, CircuitErrors> {
        let Conversion {
            lines,
            instances,
            mut tolerances,
            parts,
            mut excluded,
            unused_pins,
            models,
            incomplete,
            mut errors,
            mut warnings,
        } = self.convert_components(options);

        warnings.extend(models.misread_limits(&lines));
        warnings.extend(models.floating_gnds());

        let nodes = self.resolve_nodes(
            lines.iter().flat_map(|line| line.nets.iter().copied()),
            options,
            &mut errors,
        );
        // A component left out because of its error may be the one on the ground.
        if !incomplete && !nodes.values().any(|node| node == GROUND) {
            errors.push(CircuitError::new(
                CircuitErrorKind::GroundMissing,
                Trace::default(),
            ));
        }
        warnings.extend(inner_gnd_warnings(&lines, &nodes));
        warnings.extend(self.unused_pin_warnings(unused_pins, &lines, &nodes));
        self.check_gnd_ports(&lines, &nodes, &mut errors);
        check_element_names(
            lines.iter().map(|line| (line.name.as_str(), line.trace)),
            &mut errors,
        );

        let mut parts: Vec<SimulatedPart> = (parts.into_iter())
            .map(|(part, unmodeled)| SimulatedPart {
                unmodeled_nodes: (unmodeled.iter())
                    .filter_map(|net| nodes.get(net).cloned())
                    .collect(),
                ..part
            })
            .collect();
        let simulated: HashSet<&str> = parts.iter().map(|part| part.instance.as_str()).collect();
        let used_nets = nodes.keys().map(|&net| &self.nets[net]);
        let net_parts = location::parts_of_nets(used_nets, &self.components, &simulated);
        let circuit_nodes = CircuitNodes::new(self, &nodes);
        let elements = Elements::new(lines, &nodes);
        let mut nodes: BTreeMap<String, String> = nodes
            .into_iter()
            .map(|(net, node)| (self.nets[net].name.clone(), node))
            .collect();
        self.add_sim_aliases(&mut nodes, &mut errors);
        tolerances.sort_by(|a, b| natural_cmp(&a.item.instance, &b.item.instance));
        parts.sort_by(|a, b| natural_cmp(&a.instance, &b.instance));
        excluded.sort_by(|a, b| natural_cmp(&a.instance, &b.instance));
        for warning in &warnings {
            warn(warning);
        }
        let all_warnings: Vec<_> = self.warnings.iter().chain(&warnings).cloned().collect();
        CircuitErrors::into_result(
            errors,
            &all_warnings,
            SpiceNetlist {
                title: env!("CARGO_PKG_NAME").to_string(),
                includes: models.includes,
                dialects: models.dialects,
                models: (models.inline.into_iter())
                    .map(|(key, model)| (key, model.text))
                    .collect(),
                elements: elements.lines,
                nodes,
                instances: Arc::new(instances),
                tolerances,
                matchings: Vec::new(),
                parts,
                warnings,
                excluded,
                net_parts: Arc::new(net_parts),
                series: Vec::new(),
                circuit_nodes: Uncompared(Arc::new(circuit_nodes)),
                #[cfg(feature = "shared-ngspice")]
                cosim_devices: elements.cosim_devices,
            },
        )
    }

    /// Reports the pins on ports named `GND` whose net is not the ground in `nodes`, once each.
    fn check_gnd_ports(
        &self,
        lines: &[PendingLine],
        nodes: &BTreeMap<usize, String>,
        errors: &mut Vec<CircuitError>,
    ) {
        let mut reported = HashSet::new();
        for line in lines {
            for port in &line.gnd_ports {
                if nodes[&port.net] == GROUND || !reported.insert((&port.ref_name, &port.pin_id)) {
                    continue;
                }
                let net = &self.nets[port.net];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::GndPortNotGrounded {
                            ref_name: port.ref_name.clone(),
                            pin_id: port.pin_id.clone(),
                            net: net.name.clone(),
                            subcircuit: port.subcircuit.clone(),
                            port: port.port.clone(),
                        },
                        line.trace.clone(),
                    )
                    .with_note("the net is named here", net.trace.clone()),
                );
            }
        }
    }

    /// Checks the components and collects what they add to the SPICE netlist.
    fn convert_components(&self, options: &SpiceOptions) -> Conversion<'_> {
        let net_of_pin: HashMap<(usize, &str), usize> = self
            .nets
            .iter()
            .enumerate()
            .flat_map(|(net, n)| {
                n.nodes
                    .iter()
                    .map(move |node| ((node.component, node.pin_id.as_str()), net))
            })
            .collect();
        let mut conversion = Conversion {
            warnings: self.unknown_ground_nets(options),
            ..Conversion::default()
        };
        for (index, component) in self.components.iter().enumerate() {
            let net = |pin_id: &str| {
                *net_of_pin
                    .get(&(index, pin_id))
                    .expect("every pin of a component belongs to a net")
            };
            let alone = |pin_id: &str| self.nets[net(pin_id)].nodes.len() == 1;
            conversion.add_component(component, net, alone, options);
        }
        conversion
    }

    /// SPICE node names of the nets used by elements, after checking them.
    ///
    /// The nets of [`SpiceOptions::ground_nets`] are meant to be merged into the ground, so they
    /// are not checked for collisions.
    fn resolve_nodes(
        &self,
        used: impl Iterator<Item = usize>,
        options: &SpiceOptions,
        errors: &mut Vec<CircuitError>,
    ) -> BTreeMap<usize, String> {
        let nodes: BTreeMap<usize, String> = used
            .map(|net| {
                let name = &self.nets[net].name;
                let node = if options.is_ground_net(name) {
                    GROUND.to_string()
                } else {
                    spice_node_name(name)
                };
                (net, node)
            })
            .collect();
        let nets: Vec<usize> = nodes.keys().copied().collect();
        let checked: Vec<usize> = (0..nets.len())
            .filter(|&i| !options.is_ground_net(&self.nets[nets[i]].name))
            .collect();
        let collisions: HashMap<usize, usize> =
            case_insensitive_duplicates(checked.iter().map(|&i| nodes[&nets[i]].as_str()))
                .into_iter()
                .map(|(i, first)| (checked[i], checked[first]))
                .collect();
        for (i, (&net, node)) in nodes.iter().enumerate() {
            let name = &self.nets[net].name;
            let trace = &self.nets[net].trace;
            if let Some(reason) = check_node_name(node) {
                errors.push(CircuitError::new(
                    CircuitErrorKind::InvalidSpiceNodeName {
                        name: name.clone(),
                        reason,
                    },
                    trace.clone(),
                ));
            }
            if let Some(&first) = collisions.get(&i) {
                let other = &self.nets[nets[first]];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::SpiceNodeCollision {
                            name: name.clone(),
                            other: other.name.clone(),
                            node: node.clone(),
                        },
                        trace.clone(),
                    )
                    .with_note("the other net is named here", other.trace.clone()),
                );
            }
        }
        nodes
    }
}

impl Netlist {
    /// Adds the simulation aliases of the nets used by elements to `nodes` (keyed by net name),
    /// after reporting the aliases naming another net.
    fn add_sim_aliases(
        &self,
        nodes: &mut BTreeMap<String, String>,
        errors: &mut Vec<CircuitError>,
    ) {
        let mut names: HashMap<String, usize> = self
            .nets
            .iter()
            .enumerate()
            .map(|(i, net)| (net.name.clone(), i))
            .collect();
        for (i, net) in self.nets.iter().enumerate() {
            for alias in &net.sim_aliases {
                let name = alias.net_name();
                let first = *names.entry(name.clone()).or_insert(i);
                if first == i {
                    if let Some(node) = nodes.get(&net.name).cloned() {
                        nodes.insert(name, node);
                    }
                    continue;
                }
                let other = &self.nets[first];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::SimAliasCollision {
                            alias: name,
                            net: net.name.clone(),
                            other: other.name.clone(),
                        },
                        alias.trace.clone(),
                    )
                    .with_note("the other net is named here", other.trace.clone()),
                );
            }
        }
    }
}

/// The element lines of a [`SpiceNetlist`].
struct Elements {
    lines: Vec<SpiceLine>,
    #[cfg(feature = "shared-ngspice")]
    cosim_devices: Vec<crate::spice::cosim::CosimInstance>,
}

impl Elements {
    /// The elements of `lines`, with the node names `nodes` of their nets.
    fn new(lines: Vec<PendingLine<'_>>, nodes: &BTreeMap<usize, String>) -> Self {
        #[cfg(feature = "shared-ngspice")]
        let mut cosim_devices = Vec::new();
        let mut elements = Vec::new();
        let mut element_names = Names::new(lines.iter().map(|line| line.name.as_str()));
        let mut node_names = Names::new(nodes.values().map(String::as_str));
        for line in lines {
            let line_nodes: Vec<String> = line.nets.iter().map(|net| nodes[net].clone()).collect();
            let terminals = if line.measured {
                terminals::terminals(
                    &line.name,
                    &line.pins,
                    &line_nodes,
                    &mut element_names,
                    &mut node_names,
                )
            } else {
                Vec::new()
            };
            let inner_gnd_pins = (line.inner_gnd.iter())
                .filter_map(|(inner, _)| line.pins.get(inner.port?))
                .cloned();
            let gnd_pins = (line.gnd_ports.into_iter())
                .map(|port| port.pin_id)
                .chain(inner_gnd_pins)
                .collect();
            let element = SpiceLine {
                name: line.name,
                pins: line.pins,
                gnd_pins,
                nodes: line_nodes,
                args: line.args,
                original_model: line.original_model,
                libraries: line.libraries,
                known_params: line.known_params,
                terminals,
            };
            #[cfg(feature = "shared-ngspice")]
            if let Some(device) = line.cosim_device {
                cosim_devices.push(crate::spice::cosim::CosimInstance {
                    element: element.name.clone(),
                    nodes: element.nodes.clone(),
                    device,
                });
            }
            elements.push(element);
        }
        Elements {
            lines: elements,
            #[cfg(feature = "shared-ngspice")]
            cosim_devices,
        }
    }
}

/// Returns the SPICE information `info` of a component if it can be exported.
fn check_component(
    component: &Component,
    info: Option<SpicePartInfo>,
    errors: &mut Vec<CircuitError>,
) -> Option<SpicePartInfo> {
    let check = |info: &SpicePartInfo| -> Vec<_> {
        info.check(&component.pins)
            .into_iter()
            .map(|problem| problem_kind(problem, component.ref_name.clone()))
            .collect()
    };
    let unsupported = |ref_name| CircuitErrorKind::SpiceUnsupported { ref_name };
    let mut info = component.checked_info(info, unsupported, check, errors)?;
    let SpicePartInfo::Elements { elements, .. } = &info else {
        return Some(info);
    };
    if elements.iter().any(|element| element.library.is_some()) {
        let (resolved, mut problems) = library::resolve(info, &component.ref_name, &component.pins);
        if problems.is_empty() {
            problems = check(&resolved);
        }
        info = component.checked_info(Some(resolved), unsupported, |_| problems, errors)?;
    }
    let problems = model::resolve(&mut info, &component.ref_name);
    component.checked_info(Some(info), unsupported, |_| problems, errors)
}

fn problem_kind(problem: SpiceProblem, ref_name: String) -> CircuitErrorKind {
    match problem {
        SpiceProblem::NoElements => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: "no SPICE elements (use `SpicePartInfo::Excluded` to leave the part out)"
                .into(),
        },
        SpiceProblem::InvalidElement { suffix, reason } => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: if suffix.is_empty() {
                reason
            } else {
                format!("element {suffix:?}: {reason}")
            },
        },
        SpiceProblem::DuplicateSuffix { suffix } => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: format!("more than one element has the suffix {suffix:?}"),
        },
        SpiceProblem::UnknownParam {
            subcircuit,
            param,
            known,
        } => CircuitErrorKind::UnknownSpiceParam {
            ref_name,
            subcircuit,
            param,
            known,
        },
        SpiceProblem::UnknownPin { pin_id } => CircuitErrorKind::UnknownPinId { ref_name, pin_id },
        SpiceProblem::UnmappedPin { pin_id } => {
            CircuitErrorKind::SpicePinUnmapped { ref_name, pin_id }
        }
    }
}

/// Why ngspice 44.2 cannot read the element name `name`. Only the characters that fail in every circuit: with
/// others (`$`, `%`, `&`), only a parameter of the element (`@R$1[i]`) cannot be read.
fn check_element_name(name: &str) -> Option<String> {
    name.chars()
        .find(|c| matches!(c, '"' | '\'' | ')' | ',' | ';' | '='))
        .map(|c| format!("ngspice cannot parse {c:?} in it"))
}

/// Reports the element names that ngspice cannot read, and those that are equal ignoring case.
fn check_element_names<'a>(
    names: impl Iterator<Item = (&'a str, &'a Trace)>,
    errors: &mut Vec<CircuitError>,
) {
    let names: Vec<_> = names.collect();
    for &(name, trace) in &names {
        if let Some(reason) = check_element_name(name) {
            let name = name.to_string();
            errors.push(CircuitError::new(
                CircuitErrorKind::InvalidSpiceElementName { name, reason },
                trace.clone(),
            ));
        }
    }
    for (i, first) in case_insensitive_duplicates(names.iter().map(|&(name, _)| name)) {
        let ((name, trace), (other, other_trace)) = (names[i], names[first]);
        errors.push(
            CircuitError::new(
                CircuitErrorKind::SpiceElementCollision {
                    name: name.to_string(),
                    other: other.to_string(),
                },
                trace.clone(),
            )
            .with_note("the other part is instantiated here", other_trace.clone()),
        );
    }
}

impl SpiceNetlist {
    /// The co-simulated devices, with their elements and nodes.
    #[cfg(feature = "shared-ngspice")]
    pub(crate) fn cosim_devices(&self) -> &[crate::spice::cosim::CosimInstance] {
        &self.cosim_devices
    }

    /// The warnings of the conversion to SPICE, also logged: what is simulated may not be what was
    /// meant ([`CircuitWarningKind::SimulatedValueDiffers`], [`CircuitWarningKind::DnpSimulated`],
    /// [`CircuitWarningKind::UnknownGroundNet`], [`CircuitWarningKind::MisreadLimitFunction`],
    /// [`CircuitWarningKind::FloatingGnd`], [`CircuitWarningKind::InnerGndPort`],
    /// [`CircuitWarningKind::UnusedPinsConnected`]), ratings are not checked
    /// ([`CircuitWarningKind::RatingsNotMeasured`]), a
    /// tolerance has no effect in a transient analysis
    /// ([`CircuitWarningKind::ToleranceNotInTransient`]), nor has a changed value
    /// ([`CircuitWarningKind::ChangeNotInTransient`]), or pins of units that are not placed float
    /// ([`CircuitWarningKind::UnplacedUnitPinsFloating`]).
    /// Those of the netlist are in [`Netlist::warnings`].
    ///
    /// [`CircuitWarningKind::SimulatedValueDiffers`]: crate::error::CircuitWarningKind::SimulatedValueDiffers
    /// [`CircuitWarningKind::DnpSimulated`]: crate::error::CircuitWarningKind::DnpSimulated
    /// [`CircuitWarningKind::UnknownGroundNet`]: crate::error::CircuitWarningKind::UnknownGroundNet
    /// [`CircuitWarningKind::MisreadLimitFunction`]: crate::error::CircuitWarningKind::MisreadLimitFunction
    /// [`CircuitWarningKind::FloatingGnd`]: crate::error::CircuitWarningKind::FloatingGnd
    /// [`CircuitWarningKind::InnerGndPort`]: crate::error::CircuitWarningKind::InnerGndPort
    /// [`CircuitWarningKind::UnusedPinsConnected`]: crate::error::CircuitWarningKind::UnusedPinsConnected
    /// [`CircuitWarningKind::RatingsNotMeasured`]: crate::error::CircuitWarningKind::RatingsNotMeasured
    /// [`CircuitWarningKind::ToleranceNotInTransient`]: crate::error::CircuitWarningKind::ToleranceNotInTransient
    /// [`CircuitWarningKind::ChangeNotInTransient`]: crate::error::CircuitWarningKind::ChangeNotInTransient
    /// [`CircuitWarningKind::UnplacedUnitPinsFloating`]: crate::error::CircuitWarningKind::UnplacedUnitPinsFloating
    pub fn warnings(&self) -> &[CircuitWarning] {
        &self.warnings
    }

    /// The netlist itself if it has no [`warnings`](SpiceNetlist::warnings), for a test bench that should
    /// have none: `circuit.to_netlist()?.to_spice()?.deny_warnings()?`. Call it after
    /// [`SpiceNetlist::with_changed`], which can add one.
    ///
    /// # Errors
    /// All the warnings, if there is any.
    pub fn deny_warnings(self) -> Result<Self, DeniedWarnings<CircuitWarning>> {
        DeniedWarnings::check(self, |netlist| &netlist.warnings)
    }

    /// The parts left out because of [`SpiceOptions::exclude_unsupported`], sorted by the instance
    /// path. Empty without the option: parts that are [`SpicePartInfo::Excluded`] themselves are
    /// not listed.
    pub fn excluded(&self) -> &[ExcludedPart] {
        &self.excluded
    }

    /// The nets and the parts of the nodes of the circuit.
    pub(crate) fn circuit_nodes(&self) -> &Uncompared<Arc<CircuitNodes>> {
        &self.circuit_nodes
    }

    /// The parts of the elements.
    pub(crate) fn element_owners(&self) -> ElementOwners {
        ElementOwners {
            instances: Arc::clone(&self.instances),
            circuit_nodes: self.circuit_nodes.clone(),
        }
    }

    /// The name `part` is given by, or its instance path.
    pub(crate) fn part_name<'a>(&'a self, part: &'a impl GivenPart) -> Result<&'a str, ProbeError> {
        self.circuit_nodes.part_name(part)
    }

    /// The names of the net of `node` and of its SPICE node.
    pub(crate) fn find_node(&self, node: Node) -> Result<(&str, &str), ProbeError> {
        self.circuit_nodes.find_node(node)
    }

    /// Where the node `node` of a message of ngspice is in the circuit, if it is known.
    pub(crate) fn locate(&self, node: &str) -> Option<NodeLocation> {
        let net = (self.nodes.iter())
            .filter(|(_, n)| n.eq_ignore_ascii_case(node))
            // A simulation alias has the node of its net, but no entry in `net_parts`.
            .find_map(|(net, _)| self.net_parts.get_key_value(net));
        if let Some((net, parts)) = net {
            return Some(NodeLocation {
                node: node.to_string(),
                net: Some(net.clone()),
                parts: parts.clone(),
            });
        }
        if let Some(series) = self.series.iter().find(|series| series.has(node)) {
            return Some(NodeLocation {
                node: node.to_string(),
                net: None,
                parts: vec![series.location()],
            });
        }
        let part = self.parts.iter().find(|part| {
            self.elements[part.elements.clone()].iter().any(|element| {
                location::belongs_to(node, &element.name)
                    || (element.terminals.iter()).any(|terminal| {
                        location::belongs_to(node, &terminal.source)
                            || terminal.inner.eq_ignore_ascii_case(node)
                    })
            })
        })?;
        Some(NodeLocation {
            node: node.to_string(),
            net: None,
            parts: vec![NodePart {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                pins: Vec::new(),
                simulated: true,
            }],
        })
    }

    /// Sets the title line (default: the crate name). Line breaks are replaced by spaces.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into().lines().collect::<Vec<_>>().join(" ");
        self
    }

    /// The SPICE node name of `net`, e.g. `"/out"` for the net `/out`, `"0"` for `GND`: to write in a
    /// [`SpiceDeck::directive`] or [`SpiceDeck::control`].
    ///
    /// `net` is a node of the circuit, a [`ProbePoint`](crate::subcircuit::ProbePoint) or the name of a net
    /// ([`NetRef`]), which may also be a simulation alias
    /// ([`CircuitBuilder::sim_alias`](crate::circuit::CircuitBuilder::sim_alias)).
    ///
    /// ```
    /// # use cuprite_wire::{
    /// #     basic::Resistor0603, circuit::CircuitBuilder, naming::NetLabel, spice::IndependentSource,
    /// # };
    /// # let mut c = CircuitBuilder::<()>::new();
    /// # let vin = c.instantiate_part(IndependentSource::voltage(5.0));
    /// # let load = c.instantiate_part(Resistor0603::new("1k"));
    /// # c.connect(vin.p, load.p1);
    /// # c.connect(load.p2, vin.n);
    /// # c.label(vin.p, NetLabel::local("IN"));
    /// # c.label(vin.n, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist()?.to_spice()?;
    /// let extra = format!("Rextra {} {} 5k", netlist.node(load.p1)?, netlist.node(load.p2)?);
    /// assert_eq!(extra, "Rextra /IN 0 5k");
    /// let deck = netlist.deck().directive(extra);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// It is the node of the net also where [`Self::with_series`] put something between the net and a pin:
    /// [`Self::node_at_pin`] is the one at the part.
    ///
    /// # Errors
    /// If no element uses the net, or a node is not one of the outermost circuit. Unlike for a probe, the
    /// ground is no error.
    pub fn node(&self, net: impl NetRef) -> Result<&str, ProbeError> {
        Ok(net.find_in(self)?.1)
    }

    /// The SPICE node name of the net or simulation alias `name`.
    pub(crate) fn find_net(&self, name: &str) -> Result<&str, ProbeError> {
        (self.nodes.get(name).map(String::as_str))
            .ok_or_else(|| ProbeError::UnknownNet(name.to_string()))
    }

    /// The name of the element `name` (matched case-insensitively, as ngspice does) if `accept`
    /// accepts it, or, for an instance path (starting with `/`, [`Component::instance_path`]), the
    /// only element of the component that `accept` accepts.
    pub(crate) fn element(&self, name: &str, accept: impl Fn(&str) -> bool) -> Option<&str> {
        if name.starts_with('/') {
            let mut accepted = self
                .instances
                .get(name)?
                .iter()
                .filter(|element| accept(element));
            match (accepted.next(), accepted.next()) {
                (Some(element), None) => Some(element),
                _ => None,
            }
        } else {
            self.elements
                .iter()
                .find(|element| element.name.eq_ignore_ascii_case(name))
                .map(|element| element.name.as_str())
                .filter(|element| accept(element))
        }
    }

    /// The components with elements, sorted by the instance path.
    pub(crate) fn simulated_parts(&self) -> &[SimulatedPart] {
        &self.parts
    }

    /// The element at `index` (see [`SimulatedPart::elements`]).
    pub(crate) fn element_at(&self, index: usize) -> SimulatedElement<'_> {
        let element = &self.elements[index];
        SimulatedElement {
            name: &element.name,
            nodes: &element.nodes,
            terminals: &element.terminals,
        }
    }

    /// The measured terminals of all the elements.
    pub(crate) fn terminals(&self) -> impl Iterator<Item = &Terminal> + Clone {
        self.elements.iter().flat_map(|element| &element.terminals)
    }

    /// A net (or simulation alias) of `node`.
    pub(crate) fn net_of_node(&self, node: &str) -> Option<&str> {
        self.nodes
            .iter()
            .find(|(_, n)| *n == node)
            .map(|(net, _)| net.as_str())
    }

    /// The elements `accept` accepts, each with the instance path of its component, sorted by
    /// the element name.
    pub(crate) fn elements_with_instances(
        &self,
        accept: impl Fn(&str) -> bool,
    ) -> Vec<(String, String)> {
        let mut elements: Vec<_> = self
            .instances
            .iter()
            .flat_map(|(instance, elements)| {
                elements
                    .iter()
                    .filter(|element| accept(element))
                    .map(|element| (element.clone(), instance.clone()))
            })
            .collect();
        elements.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        elements
    }

    /// The value of ngspice's `ngbehavior` the models need (`ps`, `psa`, `lt`, ...; see
    /// [`SpiceDialect::ngbehavior`]), or `None` for the default mode.
    /// [`Ngspice::run`](crate::spice::Ngspice::run) sets it; to run the deck yourself, put
    /// `set ngbehavior=<value>` into `.spiceinit` in the working directory (`.options ngbehavior=`
    /// in the deck has no effect).
    pub fn ngbehavior(&self) -> Option<&'static str> {
        SpiceDialect::ngbehavior(self.dialects.iter().copied())
    }

    /// The values with a tolerance ([`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance)),
    /// sorted by the instance path of the part, then in the order the tolerances were given.
    pub fn tolerances(&self) -> impl Iterator<Item = &Toleranced> {
        self.tolerances.iter().map(|value| &value.item)
    }

    /// The netlist with only the tolerances `keep` is true for; the other values stay nominal in
    /// the [`Samples`](crate::spice::variation::Samples) made from it. This leaves out the parts of
    /// a test bench, or looks at one block. The elements are unchanged. Values that match
    /// ([`SpiceNetlist::with_matching`]) still do.
    ///
    /// ```
    /// # use cuprite_wire::spice::{SpiceNetlist, variation::Samples};
    /// use cuprite_wire::naming::is_within;
    ///
    /// # fn f(netlist: SpiceNetlist) {
    /// let amp = netlist.retain_tolerances(|t| is_within(&t.instance, "/amp"));
    /// let corners = Samples::corners(&amp);
    /// # }
    /// ```
    ///
    /// If none is left, making samples panics; [`SpiceNetlist::vary`] panics for a value whose
    /// tolerance was removed.
    #[must_use]
    pub fn retain_tolerances(&self, mut keep: impl FnMut(&Toleranced) -> bool) -> SpiceNetlist {
        let mut netlist = self.clone();
        netlist.tolerances.retain(|value| keep(&value.item));
        netlist
    }

    /// The netlist with each value with a tolerance changed by its
    /// [`Adjustment`](crate::spice::variation::Adjustment) in `variation` (written as a number, e.g. `10.1k` becomes `10100`); the
    /// values without one keep their text. Every element of the part gets the same adjustment.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::{CircuitBuilder, Named},
    ///     naming::NetLabel,
    ///     parts::PartExt,
    ///     spice::variation::{Parameter, Tolerance, Variation},
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let r = c.instantiate_part(Named("r1", Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0))));
    /// c.label(r.p1, NetLabel::global("IN"));
    /// c.label(r.p2, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    ///
    /// let high = netlist.vary(&Variation::new().with("/r1", Parameter::Value, 1.01));
    /// assert!(high.to_string().contains("R1 IN 0 10100\n"));
    /// ```
    ///
    /// # Panics
    /// - If `variation` has an adjustment for a value without a tolerance (e.g. a wrong instance
    ///   path), listing the values with one. [`SpiceNetlist::with_changed`] sets any value.
    /// - If an adjustment is a factor on a value of 0, which has no effect, or would make the value
    ///   of an `R`, `C` or `L` element 0 or change its sign.
    #[track_caller]
    #[must_use]
    pub fn vary(&self, variation: &Variation) -> SpiceNetlist {
        for (instance, parameter, _) in variation.iter() {
            if !self
                .tolerances()
                .any(|t| t.instance == instance && t.parameter.matches(parameter))
            {
                let known: Vec<String> = self
                    .tolerances()
                    .map(|t| format!("{} {}", t.instance, t.parameter))
                    .collect();
                panic!(
                    "the {parameter} of {instance} has no tolerance; the values with one are: [{}] \
                     (to simulate another value, use `SpiceNetlist::with_changed`)",
                    known.join(", ")
                );
            }
        }
        let mut netlist = self.clone();
        for value in &self.tolerances {
            let Toleranced {
                instance,
                parameter,
                ..
            } = &value.item;
            let Some(adjustment) = (variation.get(instance, parameter)).filter(|a| !a.is_nominal())
            else {
                continue;
            };
            for place in &value.places {
                let varied = place
                    .adjusted(adjustment)
                    .unwrap_or_else(|reason| panic!("the {parameter} of {instance} is {reason}"));
                place.write(varied, &mut netlist);
            }
        }
        netlist
    }

    /// A deck of this netlist, to add analyses and run it.
    pub fn deck(self) -> SpiceDeck {
        SpiceDeck::new(self)
    }

    /// Writes everything but `.end`.
    pub(crate) fn fmt_body(&self, f: &mut impl fmt::Write) -> fmt::Result {
        writeln!(f, ".title {}", self.title)?;
        if let Some(mode) = self.ngbehavior() {
            writeln!(f, "* requires: set ngbehavior={mode} (.spiceinit)")?;
        }
        for path in &self.includes {
            writeln!(f, ".include \"{}\"", spice_path(path))?;
        }
        for model in self.models.values() {
            writeln!(f, "{model}")?;
        }
        for element in &self.elements {
            element.write(f)?;
        }
        for line in self.series.iter().flat_map(|series| &series.lines) {
            write_element_line(f, &line.name, &line.nodes, &line.value)?;
        }
        Ok(())
    }

    /// Writes the netlist (as [`Display`](fmt::Display) formats it, ending with `.end`) to `writer`.
    ///
    /// # Errors
    /// The error of `writer`.
    pub fn write(&self, writer: &mut impl io::Write) -> io::Result<()> {
        write!(writer, "{self}")
    }
}

impl fmt::Display for SpiceNetlist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_body(f)?;
        writeln!(f, ".end")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_element_names() {
        assert_eq!(element_name('R', "R1", ""), "R1");
        assert_eq!(element_name('R', "Rload1", ""), "Rload1");
        assert_eq!(element_name('X', "U1", "A"), "XU1A");
        assert_eq!(element_name('M', "Q2", ""), "MQ2");
        assert_eq!(element_name('R', "r1", ""), "Rr1");
    }

    /// The names of nets, elements and what the stress check adds at the terminals of an element, as
    /// ngspice writes them (in lowercase).
    #[test]
    fn test_locate() {
        use crate::{
            circuit::{CircuitBuilder, Named},
            naming::NetLabel,
            parts::PartExt,
            spice::stress::Ratings,
            test_parts::CustomPart,
        };
        let element = SpiceElement::new('X', ["1", "2"], "load");
        let load = (CustomPart::valid().with_spice(SpicePartInfo::element(element)))
            .with_ratings(Ratings::new().power(1.0));
        let mut circuit = CircuitBuilder::new();
        let load = circuit.instantiate_part(Named("load", load));
        circuit.label(load["1"], NetLabel::local("IN"));
        circuit.sim_alias(load["1"], "INPUT");
        circuit.label(load["2"], NetLabel::global("GND"));
        let spice = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();

        let terminals: Vec<&Terminal> = spice.terminals().collect();
        assert_eq!(terminals.len(), 2);
        let source = format!("{}#branch", terminals[0].source.to_lowercase());
        let inner = terminals[0].inner.to_lowercase();
        for node in ["x1.mid", "d.x1.d1", source.as_str(), inner.as_str()] {
            let location = spice.locate(node).unwrap_or_else(|| panic!("{node}"));
            let expected = format!("the node {node:?} belongs to X1 (/load)");
            assert_eq!(location.to_string(), expected);
        }
        // The net, not its alias in the simulation.
        assert_eq!(
            spice.locate("/in").unwrap().to_string(),
            "the node \"/in\" is the net \"/IN\": pin 1 of X1 (/load)"
        );
        assert_eq!(spice.locate("x2.mid"), None);
    }
}
