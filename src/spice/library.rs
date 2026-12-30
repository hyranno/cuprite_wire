//! Models of libraries read when the SPICE netlist is made ([`SpiceElement::from_library`]).

use std::path::PathBuf;

use cuprite_wire_kicad_lib::{
    binding::{self, DialectOption, LibraryRef, ModelBinding, PartPin},
    deferred::{DeferredLibrary, ExternalLibrary, Unavailable},
    resolve::Resolver,
    sim::ElementDef,
    spice_lib::DefinitionKind,
};

use crate::{
    error::CircuitErrorKind,
    parts::PartPins,
    spice::{ModelSource, SpiceDialect, SpiceElement, SpicePartInfo},
};

/// A SPICE library that is read when the SPICE netlist is made, and that may be missing until then
/// (see [`SpiceElement::from_library`]).
///
/// It is made from a path (`&str` or `String`). The path may have environment variables
/// (`${VENDOR_MODELS}/amp.lib`), read when the SPICE netlist is made: cargo also sets those of the
/// `[env]` section of `.cargo/config.toml` for `cargo run` and `cargo test`. It must be absolute,
/// as the directory a program runs in changes: start a path in your crate with
/// `concat!(env!("CARGO_MANIFEST_DIR"), "/...")`.
///
/// [`ModelLibrary::external`] is a library declared with where to get it instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLibrary {
    library: DeferredLibrary,
    /// `None` to detect it.
    dialect: Option<SpiceDialect>,
}

impl ModelLibrary {
    /// The library at `path` (see [`ModelLibrary`]), whose dialect is detected from what it uses.
    pub fn new(path: impl Into<String>) -> Self {
        ModelLibrary {
            library: DeferredLibrary::Path(path.into()),
            dialect: None,
        }
    }

    /// A library given by where to get it and the SHA-256 of its files, instead of where it is. Its
    /// files are looked up in the directory of models (see [`ExternalLibrary`]), and nothing is
    /// downloaded: a missing file is the error
    /// [`SpiceLibraryMissing`](crate::error::CircuitErrorKind::SpiceLibraryMissing), which says
    /// where to get it, and another one than that declared
    /// [`InvalidSpiceModel`](crate::error::CircuitErrorKind::InvalidSpiceModel).
    ///
    /// ```
    /// use cuprite_wire::spice::{ExternalLibrary, ModelLibrary, SpiceElement};
    ///
    /// let library = ExternalLibrary::new([(
    ///     "OPAx189.LIB",
    ///     "e7ca1f9b0da954be5dc92d28b902e2fa6b46ca1026214c8a6334357712c935e5",
    /// )])
    /// .with_url("https://www.ti.com/lit/zip/SBOMAE9")
    /// .with_page("https://www.ti.com/product/OPA2189");
    /// let element = SpiceElement::from_library(
    ///     ModelLibrary::external(library).pspice(),
    ///     "OPAx189",
    ///     [("3", "IN+"), ("2", "IN-"), ("8", "VCC"), ("4", "VEE"), ("1", "OUT")],
    /// );
    /// ```
    pub fn external(library: ExternalLibrary) -> Self {
        ModelLibrary {
            library: DeferredLibrary::External(library),
            dialect: None,
        }
    }

    /// The path as given, with its variables; for an external library, its path in
    /// `${CUPRITE_WIRE_MODELS_DIR}`.
    pub fn path(&self) -> String {
        self.library.path()
    }

    /// The declaration of an external library; `None` for a path.
    pub fn declaration(&self) -> Option<&ExternalLibrary> {
        self.library.external()
    }

    /// Where the library is now.
    pub(crate) fn locate(&self) -> Result<PathBuf, Unavailable> {
        let mut resolver = Resolver::new(PathBuf::new(), |name| std::env::var(name).ok());
        let path = resolver.deferred_library(&self.library);
        path.map_err(|e| match e {
            Unavailable::Invalid(reason) if self.library.is_relative() => {
                Unavailable::Invalid(format!(
                    "{reason} (start a path in your crate with \
                     `concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/...\")`)"
                ))
            }
            e => e,
        })
    }

    /// The dialect given for the library; `None` if it is detected.
    pub fn dialect(&self) -> Option<SpiceDialect> {
        self.dialect
    }

    /// Gives the dialect of the library, instead of detecting it.
    #[must_use]
    pub fn with_dialect(mut self, dialect: SpiceDialect) -> Self {
        self.dialect = Some(dialect);
        self
    }

    /// Gives ngspice's own dialect, instead of detecting it.
    #[must_use]
    pub fn ngspice(self) -> Self {
        self.with_dialect(SpiceDialect::Ngspice)
    }

    /// Gives PSpice's dialect (see [`ModelSource::pspice`]), instead of detecting it.
    #[must_use]
    pub fn pspice(self) -> Self {
        self.with_dialect(SpiceDialect::Pspice)
    }

    /// Gives LTspice's dialect (see [`ModelSource::ltspice`]), instead of detecting it.
    #[must_use]
    pub fn ltspice(self) -> Self {
        self.with_dialect(SpiceDialect::Ltspice)
    }
}

impl From<&str> for ModelLibrary {
    fn from(path: &str) -> Self {
        ModelLibrary::new(path)
    }
}

impl From<ExternalLibrary> for ModelLibrary {
    fn from(library: ExternalLibrary) -> Self {
        ModelLibrary::external(library)
    }
}

impl From<String> for ModelLibrary {
    fn from(path: String) -> Self {
        ModelLibrary::new(path)
    }
}

/// The device of a `.model` ([`SpiceElement::with_model_device`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelDevice {
    /// `D`
    Diode,
    /// `NPN`
    Npn,
    /// `PNP`
    Pnp,
    /// `NMOS`, or an N-channel `VDMOS`
    Nmos,
    /// `PMOS`, or a P-channel `VDMOS` (`pchan`)
    Pmos,
    /// `NJF`
    Njfet,
    /// `PJF`
    Pjfet,
}

impl ModelDevice {
    const ALL: [ModelDevice; 7] = [
        ModelDevice::Diode,
        ModelDevice::Npn,
        ModelDevice::Pnp,
        ModelDevice::Nmos,
        ModelDevice::Pmos,
        ModelDevice::Njfet,
        ModelDevice::Pjfet,
    ];

    /// The name in the `device` option of the part macros, which is KiCad's `Sim.Device`.
    pub fn name(self) -> &'static str {
        match self {
            ModelDevice::Diode => "D",
            ModelDevice::Npn => "NPN",
            ModelDevice::Pnp => "PNP",
            ModelDevice::Nmos => "NMOS",
            ModelDevice::Pmos => "PMOS",
            ModelDevice::Njfet => "NJFET",
            ModelDevice::Pjfet => "PJFET",
        }
    }

    /// The letter of the element ([`SpiceElement::device`]).
    pub fn letter(self) -> char {
        match self {
            ModelDevice::Diode => 'D',
            ModelDevice::Npn | ModelDevice::Pnp => 'Q',
            ModelDevice::Nmos | ModelDevice::Pmos => 'M',
            ModelDevice::Njfet | ModelDevice::Pjfet => 'J',
        }
    }
}

/// A model of a library that has not been read: the library, and the ports the nodes of the element
/// are connected to. The name of the model is the first word of [`SpiceElement::args`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LibraryModel {
    /// The library.
    pub library: ModelLibrary,
    /// The port of the model for each of [`SpiceElement::nodes`].
    pub ports: Vec<String>,
    /// The device a `.model` must be ([`SpiceElement::with_model_device`]); `None` for a
    /// `.subckt`.
    pub device: Option<ModelDevice>,
    /// Set if the part reads the library itself, as those of IBIS files do, and could not.
    failure: Option<Failure>,
}

/// Why a part could not read the model of its library.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    /// The model, for the error.
    model: String,
    error: Unavailable,
}

impl LibraryModel {
    pub(crate) fn new(library: ModelLibrary, ports: Vec<String>) -> Self {
        LibraryModel {
            library,
            ports,
            device: None,
            failure: None,
        }
    }

    /// The model `model` that the part could not read: the error when the SPICE netlist is made.
    #[cfg(feature = "ibis")]
    pub(crate) fn failed(mut self, model: String, error: Unavailable) -> Self {
        self.failure = Some(Failure { model, error });
        self
    }
}

impl SpiceElement {
    /// The nodes in the order of the terminals of a diode (`A K`) or a bipolar transistor (`C B E`) if
    /// they are given by name or number for a library that has not been read, else as they are.
    pub(crate) fn nodes_by_terminal(&self) -> Vec<String> {
        let terminals: &[&str] = match self.device {
            'D' => &["A", "K"],
            'Q' => &["C", "B", "E"],
            'M' if self.nodes.len() == 3 => &["D", "G", "S"],
            'M' => &["D", "G", "S", "B"],
            _ => &[],
        };
        let node_of = |(i, terminal): (usize, &&str)| {
            let number = (i + 1).to_string();
            let mut ports = self.library.as_ref()?.ports.iter();
            let place =
                ports.position(|port| port.eq_ignore_ascii_case(terminal) || *port == number)?;
            self.nodes.get(place).cloned()
        };
        let nodes: Option<Vec<String>> = terminals.iter().enumerate().map(node_of).collect();
        nodes
            .filter(|nodes| nodes.len() == self.nodes.len())
            .unwrap_or_else(|| self.nodes.clone())
    }

    /// The device of the `.model` of the element, if the part has it: given for a library, or that of
    /// a definition written into the deck.
    pub(crate) fn model_device(&self) -> Option<ModelDevice> {
        if let Some(library) = &self.library {
            return library.device;
        }
        let model = self.args.split_whitespace().next()?;
        self.inline_definition(model, |definition| {
            let DefinitionKind::Model { model_type } = &definition.kind else {
                return None;
            };
            let device = binding::model_device(model_type, &definition.text)?;
            (ModelDevice::ALL.into_iter()).find(|given| given.name() == device.sim_device)
        })
    }
}

/// `info` of the part `ref_name` with the models of its libraries read: the nodes in the order of the
/// ports, and the library as a [`ModelSource::Include`]. The problems of all the elements, which
/// are left as they are; one that several elements have (the units of an op-amp) is given once.
pub(crate) fn resolve(
    mut info: SpicePartInfo,
    ref_name: &str,
    pins: &PartPins,
) -> (SpicePartInfo, Vec<CircuitErrorKind>) {
    let mut problems = Vec::new();
    if let SpicePartInfo::Elements { elements, .. } = &mut info {
        for element in elements {
            if let Err(problem) = resolve_element(element, ref_name, pins)
                && !problems.contains(&problem)
            {
                problems.push(problem);
            }
        }
    }
    (info, problems)
}

fn resolve_element(
    element: &mut SpiceElement,
    ref_name: &str,
    pins: &PartPins,
) -> Result<(), CircuitErrorKind> {
    let Some(LibraryModel {
        library,
        ports,
        device: model_device,
        failure,
    }) = &element.library
    else {
        return Ok(());
    };
    let args = element.args.trim();
    let (name, params) = match args.split_once(char::is_whitespace) {
        Some((name, params)) => (name, params.trim_start()),
        None => (args, ""),
    };
    let name = failure.as_ref().map_or(name, |failure| &failure.model);
    let missing = |reason: String| CircuitErrorKind::SpiceLibraryMissing {
        ref_name: ref_name.to_string(),
        model: name.to_string(),
        library: library.path(),
        reason,
    };
    let invalid = |reason: String| CircuitErrorKind::InvalidSpiceModel {
        ref_name: ref_name.to_string(),
        model: name.to_string(),
        library: library.path(),
        reason,
    };
    let path = match failure {
        Some(failure) => Err(failure.error.clone()),
        None => library.locate(),
    }
    .map_err(|e| match e {
        Unavailable::Missing(reason) => missing(reason),
        Unavailable::Invalid(reason) => invalid(reason),
    })?;
    let mut resolver = Resolver::new(PathBuf::new(), |name| std::env::var(name).ok());
    let binding = ModelBinding {
        library: LibraryRef::Deferred(library.library.clone()),
        name: name.to_string(),
        pins: element
            .nodes
            .iter()
            .cloned()
            .zip(ports.iter().cloned())
            .collect(),
        dialect: library
            .dialect
            .map_or(DialectOption::Auto, DialectOption::Given),
        device: model_device.map(ModelDevice::name),
        ..ModelBinding::default()
    };
    // The pin IDs of hand-written parts are often the names of the pins.
    let part_pins: Vec<PartPin> = pins
        .ids()
        .iter()
        .map(|id| PartPin {
            id: id.clone(),
            name: Some(id.clone()),
        })
        .collect();
    let ElementDef {
        device,
        nodes,
        dialect,
        info,
        ..
    } = binding::bind_deferred(&binding, &part_pins, &mut resolver)
        .map_err(|e| invalid(e.message))?;
    // The letter alone does not tell the polarity.
    if device != element.device || (device != 'X' && model_device.is_none()) {
        return Err(invalid(match device {
            'X' => format!(
                "it is a subcircuit, which is an X element and not {} (leave out `device`, or \
                 `SpiceElement::with_model_device`)",
                element.device
            ),
            _ => {
                let sim_device = info.as_ref().map_or("...", |info| info.sim_device);
                let given = (ModelDevice::ALL.iter()).find(|given| given.name() == sim_device);
                format!(
                    "it is a .model, whose device must be given (give it with \
                     `device: {sim_device}`, or `SpiceElement::with_model_device(ModelDevice::{})`)",
                    given.map_or("...".to_string(), |given| format!("{given:?}")),
                )
            }
        }));
    }
    let info = info.expect("a model of a library has its information");
    element.args = [info.name.as_str(), params]
        .join(" ")
        .trim_end()
        .to_string();
    element.nodes = nodes;
    element
        .models
        .push(ModelSource::include(path).with_dialect(dialect));
    if element.declared_params.is_none() {
        element.declared_params = info.instance_params;
    }
    if device == 'X' {
        element.declared_ports = Some(info.ports);
    }
    element.floating_gnd = info.floating_gnd;
    element.inner_gnd = info.inner_gnd;
    element.library = None;
    Ok(())
}
