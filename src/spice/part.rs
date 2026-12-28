//! SPICE-specific part information.
//!
//! The counterpart of KiCad's `Sim.Device` / `Sim.Params` / `Sim.Library` / `Sim.Name` /
//! `Sim.Pins` fields and the `exclude_from_sim` flag (see [SPICE Netlist Format](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/spice_netlist_format.md)).

use std::{
    collections::{BTreeSet, HashSet},
    path::PathBuf,
};

use cuprite_wire_kicad_lib::spice_lib::{
    Definition, DefinitionKind, InnerGndPort, SpiceLib, inner_gnd_ports, instance_args, is_gnd,
};

use crate::{
    parts::PartPins,
    spice::{
        library::{LibraryModel, ModelDevice, ModelLibrary},
        stress::Ratings,
        variation::{Parameter, Tolerance, set_tolerance},
    },
};

/// How a part is simulated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpicePartInfo {
    /// The part is written as one or more SPICE elements. Make it with
    /// [`SpicePartInfo::element`] or [`SpicePartInfo::elements`].
    #[non_exhaustive]
    Elements {
        /// The elements written for the part.
        elements: Vec<SpiceElement>,
        /// Pins intentionally left out of the model (e.g. NC pins). Every other pin must be
        /// used by an element, or be connected inside the part to a pin that is.
        unused_pins: Vec<String>,
        /// Pins left out of the model although the circuit may connect them (see
        /// [`SpicePartInfo::with_ignored_pins`]).
        ignored_pins: Vec<String>,
        /// Tolerances of the values of the elements, for corner and Monte Carlo analyses (see
        /// [`SpicePartInfo::with_tolerance`]).
        tolerances: Vec<(Parameter, Tolerance)>,
        /// The maximum ratings of the part, for the stress check (see
        /// [`SpicePartInfo::with_ratings`]).
        ratings: Ratings,
    },
    /// The part is left out of the simulation (connectors, mounting holes, test points, ...).
    /// Its pins still take part in naming the nets.
    Excluded,
}

impl SpicePartInfo {
    /// A part written as a single element.
    pub fn element(element: SpiceElement) -> Self {
        SpicePartInfo::elements([element])
    }

    /// A part written as several elements (e.g. the units of a dual op-amp).
    /// Give each a distinct suffix with [`SpiceElement::with_suffix`].
    pub fn elements(elements: impl IntoIterator<Item = SpiceElement>) -> Self {
        SpicePartInfo::Elements {
            elements: elements.into_iter().collect(),
            unused_pins: Vec::new(),
            ignored_pins: Vec::new(),
            tolerances: Vec::new(),
            ratings: Ratings::new(),
        }
    }

    /// Declares pins that the model intentionally does not use. If the circuit connects one to a net
    /// that is simulated, `to_spice` warns
    /// ([`CircuitWarningKind::UnusedPinsConnected`](crate::error::CircuitWarningKind::UnusedPinsConnected));
    /// use [`SpicePartInfo::with_ignored_pins`] for the pins where that is intended.
    /// Has no effect on [`SpicePartInfo::Excluded`].
    pub fn with_unused_pins<S: Into<String>>(mut self, pins: impl IntoIterator<Item = S>) -> Self {
        if let SpicePartInfo::Elements { unused_pins, .. } = &mut self {
            unused_pins.extend(pins.into_iter().map(Into::into));
        }
        self
    }

    /// Declares pins that the circuit may connect although the model does not have them, such as an
    /// enable input that the model takes as always on. Unlike those of
    /// [`SpicePartInfo::with_unused_pins`], they get no warning; a pin given to both is ignored.
    /// Has no effect on [`SpicePartInfo::Excluded`].
    #[must_use]
    pub fn with_ignored_pins<S: Into<String>>(mut self, pins: impl IntoIterator<Item = S>) -> Self {
        if let SpicePartInfo::Elements { ignored_pins, .. } = &mut self {
            ignored_pins.extend(pins.into_iter().map(Into::into));
        }
        self
    }

    /// Gives the value of the elements (the first argument of `R`, `C` and `L`, the DC value of
    /// `V` and `I`) the tolerance `tolerance`, replacing one given before. Every element must be
    /// of one of these devices, with a number as the value (other than 0 for a tolerance in
    /// percent), not given by a parameter instead (`r=2k`); this is checked when the SPICE netlist
    /// is made. The waveform of a source is not varied
    /// ([`CircuitWarningKind::ToleranceNotInTransient`](crate::error::CircuitWarningKind::ToleranceNotInTransient)).
    /// Has no effect on [`SpicePartInfo::Excluded`]. Per part instance, it is
    /// [`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance).
    #[must_use]
    pub fn with_tolerance(self, tolerance: Tolerance) -> Self {
        self.with_tolerance_of(Parameter::Value, tolerance)
    }

    /// Gives the parameter `name` (`name=value` in the arguments) of the elements the tolerance
    /// `tolerance`, replacing one given before. Every element must have the parameter, with a
    /// number as the value (other than 0 for a tolerance in percent); this is checked when the
    /// SPICE netlist is made. Has no effect on [`SpicePartInfo::Excluded`]. Per part instance, it
    /// is [`PartExt::with_param_tolerance`](crate::parts::PartExt::with_param_tolerance).
    #[must_use]
    pub fn with_param_tolerance(self, name: impl Into<String>, tolerance: Tolerance) -> Self {
        self.with_tolerance_of(Parameter::Named(name.into()), tolerance)
    }

    /// Gives the part the ratings of `ratings`, each replacing the rating of the same quantity
    /// given before, for the [stress check](crate::spice::stress). A power rating needs
    /// `R` or `D` elements or those measured at their terminals (`Q`, `M`, `J`, `Z`, `S`, `X`), and
    /// a current or RMS current rating these or `C` or `L`, which is checked when the SPICE netlist
    /// is made: it has a 0 V source in series with each terminal measured. Has no effect on
    /// [`SpicePartInfo::Excluded`]. Per part instance, it is
    /// [`PartExt::with_ratings`](crate::parts::PartExt::with_ratings).
    #[must_use]
    pub fn with_ratings(mut self, ratings: Ratings) -> Self {
        if let SpicePartInfo::Elements { ratings: own, .. } = &mut self {
            *own = own.merged(ratings);
        }
        self
    }

    /// Gives `parameter` the tolerance `tolerance`, replacing one given before.
    #[must_use]
    pub(crate) fn with_tolerance_of(mut self, parameter: Parameter, tolerance: Tolerance) -> Self {
        if let SpicePartInfo::Elements { tolerances, .. } = &mut self {
            set_tolerance(tolerances, parameter, tolerance);
        }
        self
    }

    /// Checks the information against the pins of the part.
    pub fn check(&self, part_pins: &PartPins) -> Vec<SpiceProblem> {
        let SpicePartInfo::Elements {
            elements,
            unused_pins,
            ignored_pins,
            ..
        } = self
        else {
            return Vec::new();
        };
        let mut problems = Vec::new();
        if elements.is_empty() {
            problems.push(SpiceProblem::NoElements);
        }
        let mut suffixes = HashSet::new();
        for element in elements {
            problems.extend(element.check());
            problems.extend(element.unknown_params());
            if !suffixes.insert(element.suffix.to_ascii_uppercase()) {
                problems.push(SpiceProblem::DuplicateSuffix {
                    suffix: element.suffix.clone(),
                });
            }
        }
        let used: BTreeSet<&str> = elements
            .iter()
            .flat_map(|element| &element.nodes)
            .chain(unused_pins)
            .chain(ignored_pins)
            .map(String::as_str)
            .collect();
        for pin_id in &used {
            if !part_pins.contains(pin_id) {
                problems.push(SpiceProblem::UnknownPin {
                    pin_id: pin_id.to_string(),
                });
            }
        }
        for pin_id in part_pins.ids() {
            if !used.contains(pin_id.as_str())
                && !part_pins.is_connected_to(pin_id, |other| used.contains(other))
            {
                problems.push(SpiceProblem::UnmappedPin {
                    pin_id: pin_id.clone(),
                });
            }
        }
        problems
    }
}

/// One SPICE element line: `<device><ref><suffix> <nodes...> <args>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpiceElement {
    /// Appended to the element name. Empty for a part with a single element,
    /// `A`, `B`, ... for the units of a multi-unit part.
    pub suffix: String,
    /// The SPICE device letter (`R`, `C`, `V`, `D`, `Q`, `M`, `X`, ...). It selects the element type,
    /// so it must match the model, whatever the reference designator of the part is.
    pub device: char,
    /// Pin IDs of the part in the order of the model's nodes (the counterpart of `Sim.Pins`).
    pub nodes: Vec<String>,
    /// Written after the nodes: the value, model or subcircuit name and parameters
    /// (e.g. `10k`, `DC 5 AC 1`, `1N4148`, `AD8051`).
    pub args: String,
    /// Model definitions the element needs.
    pub models: Vec<ModelSource>,
    /// Parameters set in a copy of its `.model` made for it (see [`SpiceElement::with_model_params`]).
    pub model_params: Vec<(String, String)>,
    /// The name of the `.model` that the one named by the arguments is a copy of.
    pub(crate) original_model: Option<String>,
    /// The parameters of the subcircuit of an `X` element that its arguments may set, if known
    /// (see [`SpiceElement::with_declared_params`]).
    pub declared_params: Option<Vec<String>>,
    /// The ports of the subcircuit of an `X` element, in the order of `nodes`, if known (see
    /// [`SpiceElement::with_declared_ports`]).
    pub declared_ports: Option<Vec<String>>,
    /// The elements of the included model whose node `GND` floats
    /// ([`CircuitWarningKind::FloatingGnd`](crate::error::CircuitWarningKind::FloatingGnd)).
    pub(crate) floating_gnd: Vec<String>,
    /// The ports `GND` that the included model connects to another node
    /// ([`CircuitWarningKind::InnerGndPort`](crate::error::CircuitWarningKind::InnerGndPort)).
    pub(crate) inner_gnd: Vec<InnerGndPort>,
    /// The library with the model named by the arguments, read when the SPICE netlist is made
    /// ([`SpiceElement::from_library`]). The nodes are then in the order of [`LibraryModel::ports`].
    pub library: Option<LibraryModel>,
}

impl SpiceElement {
    /// An element of `device` with the pin IDs `nodes` and `args`, without a suffix or models.
    pub fn new<S: Into<String>>(
        device: char,
        nodes: impl IntoIterator<Item = S>,
        args: impl Into<String>,
    ) -> Self {
        SpiceElement {
            suffix: String::new(),
            device,
            nodes: nodes.into_iter().map(Into::into).collect(),
            args: args.into(),
            models: Vec::new(),
            model_params: Vec::new(),
            original_model: None,
            declared_params: None,
            declared_ports: None,
            floating_gnd: Vec::new(),
            inner_gnd: Vec::new(),
            library: None,
        }
    }

    /// An element of a model of a library that is read only when the SPICE netlist is made, e.g. a
    /// vendor's model that may not be redistributed: everything else (the KiCad netlist, ERC, the
    /// bill of materials) works without the file. `args` is the name of the model, followed by any
    /// parameters (`AMP GAIN=2`), and `pins` maps the pin IDs of the part to the ports of the
    /// `.subckt` by name, in any order.
    ///
    /// ```
    /// use cuprite_wire::spice::{SpiceElement, SpicePartInfo};
    ///
    /// let spice = SpicePartInfo::element(SpiceElement::from_library(
    ///     "${VENDOR_MODELS}/ti/OPAx189.LIB",
    ///     "OPAx189",
    ///     [("3", "IN+"), ("2", "IN-"), ("8", "VCC"), ("4", "VEE"), ("1", "OUT")],
    /// ));
    /// ```
    ///
    /// The element is an `X` element; for a `.model`, whose ports are the terminals of the device
    /// (`A K`, `C B E`, `D G S [B]`, `D G S`), give the device with
    /// [`SpiceElement::with_model_device`].
    ///
    /// [`Netlist::to_spice`](crate::netlist::Netlist::to_spice) reads the library with the files it
    /// includes, and makes the same checks as the part macros: a port without a pin, an unknown
    /// port or parameter, a model ngspice cannot read. Its dialect is detected unless given
    /// ([`ModelLibrary::pspice`]). A missing file is the error
    /// [`SpiceLibraryMissing`](crate::error::CircuitErrorKind::SpiceLibraryMissing), and a model that
    /// cannot be used [`InvalidSpiceModel`](crate::error::CircuitErrorKind::InvalidSpiceModel).
    pub fn from_library<P: Into<String>, Q: Into<String>>(
        library: impl Into<ModelLibrary>,
        args: impl Into<String>,
        pins: impl IntoIterator<Item = (P, Q)>,
    ) -> Self {
        let (nodes, ports): (Vec<String>, Vec<String>) = pins
            .into_iter()
            .map(|(pin, port)| (pin.into(), port.into()))
            .unzip();
        SpiceElement {
            library: Some(LibraryModel::new(library.into(), ports)),
            ..SpiceElement::new('X', nodes, args)
        }
    }

    /// Sets the device of the `.model` of a library ([`SpiceElement::from_library`]), and the letter
    /// of the element with it. A model of another device, such as a `PNP` one for
    /// [`ModelDevice::Npn`], is an error when the SPICE netlist is made. An element without such a
    /// library only gets the letter.
    ///
    /// ```
    /// use cuprite_wire::spice::{ModelDevice, SpiceElement};
    ///
    /// let element = SpiceElement::from_library(
    ///     "${VENDOR_MODELS}/bjt.lib",
    ///     "BC847B",
    ///     [("1", "B"), ("2", "E"), ("3", "C")],
    /// )
    /// .with_model_device(ModelDevice::Npn);
    /// assert_eq!(element.device, 'Q');
    /// ```
    pub fn with_model_device(mut self, device: ModelDevice) -> Self {
        self.device = device.letter();
        if let Some(library) = &mut self.library {
            library.device = Some(device);
        }
        self
    }

    /// Sets the suffix appended to the element name (see [`SpiceElement::suffix`]).
    pub fn with_suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = suffix.into();
        self
    }

    /// Adds a model definition the element needs.
    pub fn with_model(mut self, model: ModelSource) -> Self {
        self.models.push(model);
        self
    }

    /// Sets the parameters `params` (`name`, `value`) of the `.model` of the element for this element
    /// alone. See [`PartExt::with_model_params`](crate::parts::PartExt::with_model_params), which sets
    /// them for all the elements of a part.
    ///
    /// # Panics
    /// As [`PartExt::with_model_params`](crate::parts::PartExt::with_model_params).
    #[track_caller]
    pub fn with_model_params<N: Into<String>, V: Into<String>>(
        mut self,
        params: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        set_params(&mut self.model_params, params);
        self
    }

    /// Declares the parameters of the subcircuit of an `X` element: another parameter in the
    /// arguments, which ngspice would ignore, is then an error when the SPICE netlist is made
    /// ([`SpiceProblem::UnknownParam`]). Needed only for a subcircuit of an included library
    /// ([`ModelSource::include`]), which is not read then; an inline definition is. The part macros
    /// declare them.
    pub fn with_declared_params<S: Into<String>>(
        mut self,
        params: impl IntoIterator<Item = S>,
    ) -> Self {
        self.declared_params = Some(params.into_iter().map(Into::into).collect());
        self
    }

    /// Declares the ports of the subcircuit of an `X` element, in the order of its nodes. ngspice
    /// reads a port named `GND` (in any case) as the ground, whatever it is connected to, so a pin on
    /// it that is not on the ground is then an error when the SPICE netlist is made
    /// ([`CircuitErrorKind::GndPortNotGrounded`](crate::error::CircuitErrorKind::GndPortNotGrounded)).
    /// Needed only for a subcircuit of an included library ([`ModelSource::include`]), which is
    /// not read then; an inline definition is. The part macros declare them.
    pub fn with_declared_ports<S: Into<String>>(
        mut self,
        ports: impl IntoIterator<Item = S>,
    ) -> Self {
        self.declared_ports = Some(ports.into_iter().map(Into::into).collect());
        self
    }

    /// Declares the elements of the included model whose node `GND` floats, found by the part macros.
    #[doc(hidden)]
    pub fn with_floating_gnd<S: Into<String>>(
        mut self,
        elements: impl IntoIterator<Item = S>,
    ) -> Self {
        self.floating_gnd = elements.into_iter().map(Into::into).collect();
        self
    }

    /// Declares a port `GND` that the included model connects to another node, found by the part
    /// macros.
    #[doc(hidden)]
    pub fn with_inner_gnd_port(
        mut self,
        within: &str,
        element: &str,
        subcircuit: &str,
        node: &str,
        port: Option<usize>,
    ) -> Self {
        self.inner_gnd.push(InnerGndPort {
            within: within.to_string(),
            element: element.to_string(),
            subcircuit: subcircuit.to_string(),
            node: node.to_string(),
            port,
        });
        self
    }

    /// The ports `GND` that the subcircuit of an `X` element connects to another node, as far as
    /// they are known.
    pub(crate) fn inner_gnd_ports(&self) -> Vec<InnerGndPort> {
        if self.device != 'X' || !self.inner_gnd.is_empty() {
            return self.inner_gnd.clone();
        }
        let Some((subcircuit, _)) = instance_args(&self.args) else {
            return Vec::new();
        };
        let definitions: Vec<Definition> = (self.models.iter())
            .filter_map(|model| match model {
                ModelSource::Inline { text, .. } => SpiceLib::parse(text).ok(),
                ModelSource::Include { .. } => None,
            })
            .flat_map(|lib| lib.definitions)
            .collect();
        inner_gnd_ports(&subcircuit, &definitions)
    }

    /// The ports named `GND` of the subcircuit of an `X` element, as far as they are known: the
    /// name of the subcircuit, and the port with its index in `nodes`.
    pub(crate) fn gnd_ports(&self) -> Option<(String, Vec<(usize, String)>)> {
        if self.device != 'X' {
            return None;
        }
        let (subcircuit, _) = instance_args(&self.args)?;
        let ports = (self.declared_ports.clone()).or_else(|| self.inline_ports(&subcircuit))?;
        let ports = ports.into_iter().enumerate();
        Some((subcircuit, ports.filter(|(_, port)| is_gnd(port)).collect()))
    }

    /// The ports of `subcircuit` in the inline definitions of the element.
    fn inline_ports(&self, subcircuit: &str) -> Option<Vec<String>> {
        self.inline_definition(subcircuit, |definition| match &definition.kind {
            DefinitionKind::Subckt { ports, .. } => Some(ports.clone()),
            _ => None,
        })
    }

    /// The parameters that the arguments of an `X` element set but its subcircuit does not have,
    /// as far as they are known. `m` (the number of instances in parallel) is one of every
    /// subcircuit.
    fn unknown_params(&self) -> Vec<SpiceProblem> {
        if self.device != 'X' || !self.args.contains('=') {
            return Vec::new();
        }
        let Some((subcircuit, params)) = instance_args(&self.args) else {
            return Vec::new();
        };
        let Some(known) = self.known_params() else {
            return Vec::new();
        };
        params
            .into_iter()
            .filter(|param| {
                !param.eq_ignore_ascii_case("m")
                    && !known.iter().any(|name| name.eq_ignore_ascii_case(param))
            })
            .map(|param| SpiceProblem::UnknownParam {
                subcircuit: subcircuit.clone(),
                param,
                known: known.clone(),
            })
            .collect()
    }

    /// The parameters that the arguments of an `X` element may set, besides `m`, if they are known.
    pub(super) fn known_params(&self) -> Option<Vec<String>> {
        if self.device != 'X' {
            return None;
        }
        (self.declared_params.clone()).or_else(|| self.inline_params(&instance_args(&self.args)?.0))
    }

    /// The parameters of `subcircuit` in the inline definitions of the element.
    fn inline_params(&self, subcircuit: &str) -> Option<Vec<String>> {
        self.inline_definition(subcircuit, Definition::instance_params)
    }

    /// What `read` gives for the definition of `name` in the inline models of the element.
    pub(super) fn inline_definition<T>(
        &self,
        name: &str,
        read: impl Fn(&Definition) -> Option<T>,
    ) -> Option<T> {
        self.models.iter().find_map(|model| {
            let ModelSource::Inline { text, .. } = model else {
                return None;
            };
            let lib = SpiceLib::parse(text).ok()?;
            lib.named(name, None).find_map(&read)
        })
    }

    fn check(&self) -> Vec<SpiceProblem> {
        let mut problems = Vec::new();
        let mut invalid = |reason: String| {
            problems.push(SpiceProblem::InvalidElement {
                suffix: self.suffix.clone(),
                reason,
            })
        };
        if !self.device.is_ascii_uppercase() {
            invalid(format!(
                "device letter {:?} is not an ASCII uppercase letter",
                self.device
            ));
        }
        if let Err(reason) = cuprite_wire_kicad_lib::naming::check_element_suffix(&self.suffix) {
            invalid(reason);
        }
        if let Some(reason) = check_args(&self.args) {
            invalid(format!("arguments {:?} {reason}", self.args));
        }
        if let Some(library) = &self.library
            && library.ports.len() != self.nodes.len()
        {
            invalid(format!(
                "{} nodes for {} ports of the library model",
                self.nodes.len(),
                library.ports.len()
            ));
        }
        for model in &self.models {
            match model {
                ModelSource::Include { path, .. } => {
                    if !path.is_absolute() {
                        invalid(format!("include path {} is not absolute", path.display()));
                    } else if path.to_str().is_none_or(|s| s.contains(['"', '\n', '\r'])) {
                        invalid(format!(
                            "include path {} cannot be written in a deck",
                            path.display()
                        ));
                    }
                }
                ModelSource::Inline { name, text, .. } => {
                    if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c.is_control())
                    {
                        invalid(format!(
                            "model name {name:?} is empty or contains whitespace"
                        ));
                    }
                    if text.trim().is_empty() {
                        invalid(format!("definition of model {name:?} is empty"));
                    }
                }
            }
        }
        problems
    }
}

/// Checks an instance or subcircuit parameter `name=value`: `name` made of ASCII letters, digits
/// and `_`, and `value` one token that can be written in a deck.
pub(crate) fn check_param(name: &str, value: &str) -> Result<(), String> {
    if !crate::spice::subcircuit::is_identifier(name) {
        return Err(format!(
            "a parameter name may only contain ASCII letters, digits and '_': {name:?}"
        ));
    }
    cuprite_wire_kicad_lib::binding::check_param_value(name, value).map_err(|e| e.message)
}

/// Sets the parameters `new` in `params`, each replacing one of the same name.
///
/// # Panics
/// If one cannot be written in a deck ([`check_param`]).
#[track_caller]
pub(crate) fn set_params<N: Into<String>, V: Into<String>>(
    params: &mut Vec<(String, String)>,
    new: impl IntoIterator<Item = (N, V)>,
) {
    for (name, value) in new {
        let (name, value) = (name.into(), value.into());
        if let Err(message) = check_param(&name, &value) {
            panic!("{message}");
        }
        set_named(params, &name, value);
    }
}

/// Sets the entry `name` of `entries` to `value`: replaces the value of an entry of that name
/// (case-insensitively, like SPICE), or appends the entry.
pub(crate) fn set_named<V>(entries: &mut Vec<(String, V)>, name: &str, value: V) {
    match entries
        .iter_mut()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
    {
        Some(entry) => entry.1 = value,
        None => entries.push((name.to_string(), value)),
    }
}

/// `args` with the parameter `name` set to `value`: a token `name=...` (case-insensitively) is
/// replaced, otherwise `name=value` is appended.
pub(crate) fn set_param(args: &str, name: &str, value: &str) -> String {
    let mut found = false;
    let mut tokens: Vec<String> = args
        .split_whitespace()
        .map(|token| match token.split_once('=') {
            Some((key, _)) if key.eq_ignore_ascii_case(name) => {
                found = true;
                format!("{name}={value}")
            }
            _ => token.to_string(),
        })
        .collect();
    if !found {
        tokens.push(format!("{name}={value}"));
    }
    tokens.join(" ")
}

/// Characters that end the element line early or break it.
fn check_args(args: &str) -> Option<&'static str> {
    if args.chars().any(|c| c.is_control()) {
        Some("contain a line break or a control character")
    } else if args.contains([';', '$']) {
        Some("contain a comment character (';' or '$')")
    } else {
        None
    }
}

/// A model definition required by an element.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ModelSource {
    /// A model library written as `.include "<path>"`. The path must be absolute
    /// (e.g. `concat!(env!("CARGO_MANIFEST_DIR"), "/models/x.lib")`), since ngspice resolves
    /// relative paths against its working directory.
    Include {
        /// Absolute path of the library.
        path: PathBuf,
        /// The dialect the library is written in.
        dialect: SpiceDialect,
    },
    /// A `.model` or `.subckt` definition written into the deck. Definitions are deduplicated
    /// by name (case-insensitively, like SPICE); two different definitions with the same name are
    /// an error.
    Inline {
        /// Name of the model or subcircuit, used to deduplicate definitions.
        name: String,
        /// The definition as written into the deck (the `.model` line or the
        /// `.subckt` ... `.ends` block).
        text: String,
        /// The dialect the definition is written in.
        dialect: SpiceDialect,
    },
}

impl ModelSource {
    /// A model library in ngspice's dialect; see [`ModelSource::pspice`] for others.
    pub fn include(path: impl Into<PathBuf>) -> Self {
        ModelSource::Include {
            path: path.into(),
            dialect: SpiceDialect::Ngspice,
        }
    }

    /// A definition in ngspice's dialect; see [`ModelSource::pspice`] for others.
    pub fn inline(name: impl Into<String>, text: impl Into<String>) -> Self {
        ModelSource::Inline {
            name: name.into(),
            text: text.into(),
            dialect: SpiceDialect::Ngspice,
        }
    }

    /// The dialect the model is written in.
    pub fn dialect(&self) -> SpiceDialect {
        match self {
            ModelSource::Include { dialect, .. } | ModelSource::Inline { dialect, .. } => *dialect,
        }
    }

    /// Sets the dialect the model is written in. Decks using a model of another dialect than
    /// ngspice's run ngspice in the matching compatibility mode.
    pub fn with_dialect(mut self, new: SpiceDialect) -> Self {
        match &mut self {
            ModelSource::Include { dialect, .. } | ModelSource::Inline { dialect, .. } => {
                *dialect = new
            }
        }
        self
    }

    /// Marks the model as written for PSpice (e.g. vendor models using `IF(...)`):
    /// decks using it run ngspice in its PSpice compatibility mode.
    pub fn pspice(self) -> Self {
        self.with_dialect(SpiceDialect::Pspice)
    }

    /// Marks the model as written for LTspice: decks using it run ngspice in its LTspice
    /// compatibility mode.
    pub fn ltspice(self) -> Self {
        self.with_dialect(SpiceDialect::Ltspice)
    }
}

pub use cuprite_wire_kicad_lib::spice_lib::Dialect as SpiceDialect;

/// A problem in the SPICE information of a part.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpiceProblem {
    /// `Elements` without any element (use `Excluded` to leave a part out).
    NoElements,
    /// An element cannot be written (`suffix` identifies the element).
    InvalidElement {
        /// Suffix of the element.
        suffix: String,
        /// What is wrong with the element.
        reason: String,
    },
    /// Two elements of the part have the same suffix.
    DuplicateSuffix {
        /// The duplicated suffix.
        suffix: String,
    },
    /// The arguments of an `X` element set a parameter its subcircuit does not have, which ngspice
    /// ignores without an error (unless the subcircuit has no parameters at all).
    UnknownParam {
        /// The name of the subcircuit.
        subcircuit: String,
        /// The unknown parameter.
        param: String,
        /// The parameters of the subcircuit.
        known: Vec<String>,
    },
    /// An element, `unused_pins` or `ignored_pins` refers to a pin the part does not have.
    UnknownPin {
        /// The pin ID the part does not have.
        pin_id: String,
    },
    /// A pin of the part is used by no element and not declared unused or ignored.
    UnmappedPin {
        /// The pin ID of the unmapped pin.
        pin_id: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_parts::strings;

    #[test]
    fn test_check_pins() {
        let info = SpicePartInfo::element(SpiceElement::new('X', ["in", "gnd_a", "x"], "AMP"))
            .with_unused_pins(["nc"]);
        let pins = PartPins::new(
            strings(&["in", "gnd_a", "gnd_b", "nc", "out"]),
            &[strings(&["gnd_a", "gnd_b"])],
        );
        assert_eq!(
            info.check(&pins),
            vec![
                SpiceProblem::UnknownPin { pin_id: "x".into() },
                SpiceProblem::UnmappedPin {
                    pin_id: "out".into()
                },
            ]
        );
        assert!(SpicePartInfo::Excluded.check(&pins).is_empty());
    }

    #[test]
    fn test_check_elements() {
        let pins = PartPins::new(strings(&["1", "2"]), &[]);
        let info = SpicePartInfo::elements([
            SpiceElement::new('r', ["1", "2"], "10k;1%"),
            SpiceElement::new('C', ["1", "2"], "1n")
                .with_suffix("")
                .with_model(ModelSource::include("models/c.lib"))
                .with_model(ModelSource::inline("my model", "")),
        ]);
        let reasons: Vec<_> = info
            .check(&pins)
            .into_iter()
            .map(|problem| match problem {
                SpiceProblem::InvalidElement { reason, .. } => reason,
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            reasons,
            vec![
                "device letter 'r' is not an ASCII uppercase letter".to_string(),
                "arguments \"10k;1%\" contain a comment character (';' or '$')".into(),
                "include path models/c.lib is not absolute".into(),
                "model name \"my model\" is empty or contains whitespace".into(),
                "definition of model \"my model\" is empty".into(),
                "DuplicateSuffix { suffix: \"\" }".into(),
            ]
        );
        assert_eq!(
            SpicePartInfo::elements([]).check(&PartPins::new([], &[])),
            vec![SpiceProblem::NoElements]
        );
    }

    #[test]
    fn test_dialects() {
        let model = ModelSource::include("/m.lib").pspice();
        assert_eq!(model.dialect(), SpiceDialect::Pspice);
        assert_eq!(
            ModelSource::inline("m", ".model m D").dialect(),
            SpiceDialect::Ngspice
        );
    }
}
