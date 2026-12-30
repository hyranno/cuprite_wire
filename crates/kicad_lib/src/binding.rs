//! Binding a model of a SPICE library (a `.subckt` or a `.model`) to the pins of a part.
//!
//! The three ways a part gets a library model share this: a symbol's `Sim.*` fields, the `sim`
//! block of `kicad_part!`, and `spice_part!`. Pins are mapped to ports by name; the order of the
//! nodes is always the order of the ports in the `.subckt` line (or of the device's terminals).
//! The bodies of the models are not interpreted, except for the files their XSPICE code models
//! read, which are resolved relative to the library.

use std::{
    collections::BTreeSet,
    fmt::Write,
    path::{Path, PathBuf},
};

mod devices;
mod diagnostics;
mod library;

pub(crate) use devices::given_device;
pub use devices::{DEVICE_NAMES, ModelDevice, model_device};
pub(crate) use diagnostics::similar_names;
use diagnostics::{describe_pin, not_found, pin_table, suggestions};
use library::{LibFile, check_conditions, check_copied, dependencies, read_library};
#[cfg(test)]
use {diagnostics::normalize, library::MAX_LIBRARY_FILES};

use crate::{
    Error,
    deferred::DeferredLibrary,
    resolve::Resolver,
    sim::{Args, ElementDef, Elements, ModelDef, ModelMode},
    spice_lib::{
        Definition, DefinitionKind, Dialect, DialectHint, FileRef, InnerGndPort, LIMIT,
        defines_limit, file_refs, floating_gnd_elements, inner_gnd_ports, same_section, spice_path,
    },
};

/// KiCad's `Sim.Device` of a `.subckt`, which selects it where a `.model` has the same name.
pub const SUBCKT_DEVICE: &str = "SUBCKT";

/// The dialect of a model: detected from the library, or given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialectOption {
    #[default]
    Auto,
    Given(Dialect),
}

/// Where the library of a model is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryRef {
    /// `${VAR}/...` or a path relative to the base of model libraries, read by the macro.
    Path(String),
    /// The library is read when the deck is made, and may be missing until then: the element is made
    /// from the binding alone ([`ModelMode::Deferred`]), so that it does not depend on whether the
    /// file is there.
    Deferred(DeferredLibrary),
}

impl LibraryRef {
    pub fn deferred(&self) -> Option<&DeferredLibrary> {
        match self {
            LibraryRef::Path(_) => None,
            LibraryRef::Deferred(library) => Some(library),
        }
    }
}

impl Default for LibraryRef {
    fn default() -> Self {
        LibraryRef::Path(String::new())
    }
}

impl From<&str> for LibraryRef {
    fn from(path: &str) -> Self {
        LibraryRef::Path(path.to_string())
    }
}

/// A library model and how the pins of a part are connected to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelBinding {
    pub library: LibraryRef,
    /// The name of the `.subckt` or `.model`.
    pub name: String,
    /// Pin of the part (a pin number for KiCad parts) => port of the `.subckt`, or terminal of the
    /// device for a `.model` (`A` `K`, `C` `B` `E`, `D` `G` `S` \[`B`\]).
    pub pins: Vec<(String, String)>,
    /// Pins not connected to the model.
    pub unused: Vec<String>,
    /// Pins not connected to the model although the circuit may connect them.
    pub ignored: Vec<String>,
    /// Parameters of the `.subckt`.
    pub params: Vec<(String, String)>,
    pub dialect: DialectOption,
    /// KiCad's `Sim.Device` of a `.model` (one of [`DEVICE_NAMES`]), which must be that of the model, or
    /// [`SUBCKT_DEVICE`]. `None` for a `.subckt`, or if it is not given for a library that is read.
    pub device: Option<&'static str>,
    /// Appended to the element name when a part has several elements (`XU1A`).
    pub suffix: String,
}

/// The option of a [`ModelBinding`] an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingField {
    Library,
    Name,
    Pins,
    Unused,
    Ignored,
    Params,
    Dialect,
    Device,
    Suffix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingError {
    /// The index of the binding.
    pub element: usize,
    pub field: BindingField,
    /// The index of the entry of the option (of `pins`, `unused`, `ignored` or `params`) the error is about.
    pub entry: Option<usize>,
    pub error: Error,
}

/// A pin of the part, as shown in error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartPin {
    pub id: String,
    pub name: Option<String>,
}

/// The pins of the part being bound.
#[derive(Debug, Clone, Copy)]
pub enum PartPins<'a> {
    Given(&'a [PartPin]),
    /// The part is made from the model: its pins are the ports (`spice_part!`).
    Ports,
}

pub struct BindOptions<'a> {
    pub pins: PartPins<'a>,
    /// Every pin must be mapped, declared unused or ignored, or connected inside the part to a mapped pin.
    /// Otherwise (KiCad's `Sim.Pins`), pins that are not mapped are unused, and without any mapping
    /// the pins are connected to the ports in order.
    pub strict: bool,
    /// Groups of pins connected inside the part.
    pub internal_connections: &'a [Vec<String>],
    /// For the bindings that are not deferred.
    pub mode: ModelMode,
}

/// What a part's documentation shows about its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// The library file, absolute (as given if it is deferred).
    pub path: PathBuf,
    /// The name as defined in the library (as given if it is deferred).
    pub name: String,
    /// The type of a `.model` (lowercase); `None` for a `.subckt`.
    pub model_type: Option<String>,
    /// KiCad's `Sim.Device` for the model: `SUBCKT`, or that of the [`ModelDevice`].
    pub sim_device: &'static str,
    /// The ports in node order.
    pub ports: Vec<String>,
    /// The parameters of the `.subckt` with their defaults (none if the library is deferred).
    pub params: Vec<(String, String)>,
    /// The names of the parameters given in the binding, if the library is deferred.
    pub deferred_params: Vec<String>,
    /// The parameters an instance of the `.subckt` can set ([`Definition::instance_params`]):
    /// those of `params` and those defined in its body.
    pub instance_params: Option<Vec<String>>,
    /// The elements of the model and of those it uses whose node `GND` ngspice does not read as the
    /// ground ([`floating_gnd_elements`]; none if the library is deferred).
    pub floating_gnd: Vec<String>,
    /// The ports `GND` of other `.subckt`s that the model connects to another node
    /// ([`inner_gnd_ports`]; none if the library is deferred).
    pub inner_gnd: Vec<InnerGndPort>,
    pub dialect: Dialect,
    /// Why the dialect was chosen.
    pub dialect_reason: String,
}

/// Binds each of `bindings` to its library model: one element per binding, in order, with the
/// pins of the part mapped to the ports of the model.
///
/// # Errors
///
/// A [`BindingError`] naming the binding and its option if a library or model cannot be found or
/// read, a pin or port is mapped wrongly, a parameter is invalid, or two elements share a suffix.
pub fn bind(
    bindings: &[ModelBinding],
    options: &BindOptions,
    resolver: &mut Resolver,
) -> Result<Elements, BindingError> {
    let mut elements = Vec::new();
    let mut unused: Vec<String> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    for (index, binding) in bindings.iter().enumerate() {
        let (element, unmapped) =
            bind_one(binding, options, resolver).map_err(|e| BindingError {
                element: index,
                field: e.field,
                entry: e.entry,
                error: e.error,
            })?;
        for pin in binding.unused.iter().chain(&unmapped) {
            if !unused.contains(pin) {
                unused.push(pin.clone());
            }
        }
        for pin in &binding.ignored {
            if !ignored.contains(pin) {
                ignored.push(pin.clone());
            }
        }
        elements.push(element);
    }
    let mapped: BTreeSet<&String> = elements.iter().flat_map(|e| &e.nodes).collect();
    check_not_mapped(bindings, &mapped)?;
    for (index, binding) in bindings.iter().enumerate() {
        check_left_out(binding).map_err(|e| BindingError {
            element: index,
            field: e.field,
            entry: e.entry,
            error: e.error,
        })?;
    }
    check_suffixes(bindings)?;
    if let (true, PartPins::Given(pins)) = (options.strict, options.pins) {
        let left_out = |pin: &String| unused.contains(pin) || ignored.contains(pin);
        check_covered(
            pins,
            &elements,
            &mapped,
            left_out,
            options.internal_connections,
        )?;
    }
    Ok(Elements {
        elements,
        unused_pins: unused,
        ignored_pins: ignored,
    })
}

/// An error if a pin in `unused` or `ignored` is `mapped` to a port.
fn check_not_mapped(
    bindings: &[ModelBinding],
    mapped: &BTreeSet<&String>,
) -> Result<(), BindingError> {
    for (index, binding) in bindings.iter().enumerate() {
        for (field, pins, what) in [
            (BindingField::Unused, &binding.unused, "unused"),
            (BindingField::Ignored, &binding.ignored, "ignored"),
        ] {
            if let Some((entry, pin)) =
                (pins.iter().enumerate()).find(|(_, pin)| mapped.contains(pin))
            {
                return Err(BindingError {
                    element: index,
                    field,
                    entry: Some(entry),
                    error: Error::new(format!(
                        "pin {pin:?} is mapped to a port, so it cannot be {what}"
                    )),
                });
            }
        }
    }
    Ok(())
}

/// An error if a suffix is not one of an element, or two elements share it.
fn check_suffixes(bindings: &[ModelBinding]) -> Result<(), BindingError> {
    let mut suffixes = BTreeSet::new();
    for (index, binding) in bindings.iter().enumerate() {
        let suffix = &binding.suffix;
        let error = |message: String| BindingError {
            element: index,
            field: BindingField::Suffix,
            entry: None,
            error: Error::new(message),
        };
        crate::naming::check_element_suffix(suffix).map_err(error)?;
        if !suffixes.insert(suffix.to_ascii_uppercase()) {
            return Err(error(if bindings.len() > 1 && suffix.is_empty() {
                "give each model a distinct `suffix` (e.g. \"A\", \"B\")".into()
            } else {
                format!("suffix {suffix:?} is used twice")
            }));
        }
    }
    Ok(())
}

/// An error if one of `pins` is neither mapped to a port, nor left out on purpose, nor connected
/// to a mapped pin inside the part.
fn check_covered(
    pins: &[PartPin],
    elements: &[ElementDef],
    mapped: &BTreeSet<&String>,
    left_out: impl Fn(&String) -> bool,
    internal_connections: &[Vec<String>],
) -> Result<(), BindingError> {
    let covered = |pin: &String| {
        mapped.contains(pin)
            || left_out(pin)
            || internal_connections.iter().any(|group| {
                group.contains(pin) && group.iter().any(|other| mapped.contains(other))
            })
    };
    let missing: Vec<&PartPin> = pins.iter().filter(|pin| !covered(&pin.id)).collect();
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(|pin| describe_pin(pin)).collect();
        let ids: Vec<String> = missing.iter().map(|pin| format!("{:?}", pin.id)).collect();
        let mut message = format!(
            "pins not mapped to the model: {}; map them in `pins`, or declare them with `unused: [{}]` (`ignored` if the circuit connects them)",
            list.join(", "),
            ids.join(", ")
        );
        message.push_str(&pin_table(pins, |id| {
            elements
                .iter()
                .filter_map(|element| element.port_of(id, str::to_string))
                .collect()
        }));
        return Err(BindingError {
            element: 0,
            field: BindingField::Pins,
            entry: None,
            error: Error::new(message),
        });
    }
    Ok(())
}

/// An error if a pin is in `unused` or `ignored` twice, or in both: an unused pin is one that the circuit does
/// not connect, and an ignored one may be connected.
fn check_left_out(binding: &ModelBinding) -> Result<(), FieldError> {
    use BindingField::{Ignored, Unused};
    for (field, pins, name) in [
        (Unused, &binding.unused, "unused"),
        (Ignored, &binding.ignored, "ignored"),
    ] {
        for (i, pin) in pins.iter().enumerate() {
            if pins[..i].contains(pin) {
                let message = format!("pin {pin:?} is listed twice in `{name}`");
                return Err(fail_at(field, i, message));
            }
            if field == Ignored && binding.unused.contains(pin) {
                let message = format!(
                    "pin {pin:?} is in `unused` too; an ignored pin may be connected in the circuit, and an \
                     unused one may not"
                );
                return Err(fail_at(field, i, message));
            }
        }
    }
    Ok(())
}

/// Binds `binding`, which is deferred, to its library model when the deck is made: the element with
/// the pins in the order of the ports. The model must be one `.include` can give. That every pin of
/// `pins` is used is not checked.
///
/// # Errors
///
/// As [`bind`].
pub fn bind_deferred(
    binding: &ModelBinding,
    pins: &[PartPin],
    resolver: &mut Resolver,
) -> Result<ElementDef, Error> {
    let options = BindOptions {
        pins: PartPins::Given(pins),
        strict: true,
        internal_connections: &[],
        mode: ModelMode::Deferred,
    };
    match bind_read(binding, &options, resolver) {
        Ok((element, _)) => Ok(element),
        Err(e) => Err(e.error),
    }
}

impl ModelMode {
    /// How to give the dialect, for messages.
    fn dialect_option(self, dialect: Dialect) -> String {
        match self {
            ModelMode::Include | ModelMode::Inline => format!("`dialect: {}`", dialect.as_str()),
            // The error may be of a part of a macro or of a hand-written one.
            ModelMode::Deferred => format!(
                "`dialect: {0}` (`ModelLibrary::{0}` for a `SpiceElement`)",
                dialect.as_str()
            ),
        }
    }
}

/// An error about an option of a binding, and the entry of the option it is about, if one.
#[derive(Debug)]
pub(crate) struct FieldError {
    pub(crate) field: BindingField,
    pub(crate) entry: Option<usize>,
    pub(crate) error: Error,
}

impl From<(BindingField, Error)> for FieldError {
    fn from((field, error): (BindingField, Error)) -> Self {
        FieldError {
            field,
            entry: None,
            error,
        }
    }
}

fn fail(field: BindingField, message: String) -> FieldError {
    (field, Error::new(message)).into()
}

/// An error about the `entry`-th entry of the option `field`.
fn fail_at(field: BindingField, entry: usize, message: String) -> FieldError {
    FieldError {
        field,
        entry: Some(entry),
        error: Error::new(message),
    }
}

/// The element of `binding`, and the pins that are neither mapped nor unused.
///
/// A deferred library is read only to check the binding, if it is there.
fn bind_one(
    binding: &ModelBinding,
    options: &BindOptions,
    resolver: &mut Resolver,
) -> Result<(ElementDef, Vec<String>), FieldError> {
    let Some(library) = binding.library.deferred() else {
        return bind_read(binding, options, resolver);
    };
    let path =
        existing_deferred_library(library, resolver).map_err(|e| (BindingField::Library, e))?;
    if path.is_some() {
        let (element, _) = bind_read(binding, options, resolver)?;
        let info = element
            .info
            .expect("a model of a library has its information");
        if binding.device.is_none() && info.model_type.is_some() {
            return Err(fail(
                BindingField::Name,
                format!(
                    "{} is a .model; a deferred one needs its device: add `device: {}`",
                    info.name, info.sim_device
                ),
            ));
        }
    }
    bind_unread(binding, library, options)
}

/// The environment variable that makes a missing deferred library an error of the macros.
pub const REQUIRE_MODELS_ENV: &str = "CUPRITE_WIRE_REQUIRE_MODELS";

/// The path of the deferred library if it is there now, for the macros to check the model. An error if
/// it can never be, or if [`REQUIRE_MODELS_ENV`] is set and it is not.
pub(crate) fn existing_deferred_library(
    library: &DeferredLibrary,
    resolver: &mut Resolver,
) -> Result<Option<PathBuf>, Error> {
    let fail = |message| Err(Error::new(message));
    let path = library.path();
    let checked = match library {
        DeferredLibrary::Path(path) => crate::text_var::expand(path, |_| Ok(None)).map(|_| ()),
        DeferredLibrary::External(library) => library.check().map_err(|e| e.error),
    };
    if let Err(e) = checked {
        return fail(e.message);
    }
    if library.is_relative() {
        return fail(format!(
            "the path {path:?} of a deferred library is relative, but the library is looked up when \
             the program runs, in another directory; start it with an environment variable \
             (`deferred(\"${{VENDOR_MODELS}}/...\")`)"
        ));
    }
    // Files that are not those declared do not tell whether the part is right.
    let missing = match resolver.deferred_library(library) {
        Ok(path) => return Ok(Some(path)),
        Err(e) => e.into_message(),
    };
    if resolver.flag(REQUIRE_MODELS_ENV) {
        return fail(format!(
            "the deferred library {path:?} is missing, and {REQUIRE_MODELS_ENV} is set: {missing}"
        ));
    }
    Ok(None)
}

/// Binds `binding` without its library: to the ports it names, or to the terminals of its device.
/// The result does not depend on whether the library is there.
fn bind_unread(
    binding: &ModelBinding,
    library: &DeferredLibrary,
    options: &BindOptions,
) -> Result<(ElementDef, Vec<String>), FieldError> {
    let name = &binding.name;
    if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(fail(
            BindingField::Name,
            format!("{name:?} is not the name of a model"),
        ));
    }
    let PartPins::Given(part_pins) = options.pins else {
        unreachable!("the pins of a part with a deferred library are given");
    };
    let mapped = || binding.pins.iter().map(|(_, port)| port.as_str());
    let model = match binding.device.filter(|device| *device != SUBCKT_DEVICE) {
        Some(device) => {
            let device = given_device(device, mapped());
            Model {
                what: format!("model {name}"),
                device: device.letter,
                ports: device.terminals.iter().map(|t| t.to_string()).collect(),
                model_type: None,
                sim_device: device.sim_device,
                defaults: None,
            }
        }
        None => {
            let mut ports: Vec<String> = Vec::new();
            for port in mapped() {
                if !ports.iter().any(|p| p.eq_ignore_ascii_case(port)) {
                    ports.push(port.to_string());
                }
            }
            if ports.is_empty() {
                return Err(fail(
                    BindingField::Pins,
                    format!("no pin is mapped to a port of {name}; map them in `pins`"),
                ));
            }
            Model {
                what: format!("subcircuit {name}"),
                device: 'X',
                ports,
                model_type: None,
                sim_device: SUBCKT_DEVICE,
                defaults: None,
            }
        }
    };
    let (nodes, unmapped_pins) = map_ports(
        part_pins,
        &binding.pins,
        [&binding.unused, &binding.ignored],
        &model.ports,
        options.strict,
        &model.what,
    )?;
    let args = instance_args(name, &model, &binding.params, &[])?;
    let (dialect, dialect_reason) = match binding.dialect {
        DialectOption::Auto => (
            Dialect::default(),
            "detected when the SPICE netlist is made",
        ),
        DialectOption::Given(dialect) => (dialect, "given"),
    };
    let element = ElementDef {
        device: model.device,
        suffix: binding.suffix.clone(),
        nodes,
        args: Args::Fixed(args),
        models: vec![ModelDef::Deferred {
            library: library.clone(),
            dialect: binding.dialect,
        }],
        dialect,
        info: Some(ModelInfo {
            path: PathBuf::from(library.path()),
            name: name.clone(),
            model_type: None,
            sim_device: model.sim_device,
            ports: model.ports,
            params: Vec::new(),
            deferred_params: (binding.params.iter())
                .map(|(name, _)| name.clone())
                .collect(),
            instance_params: None,
            floating_gnd: Vec::new(),
            inner_gnd: Vec::new(),
            dialect,
            dialect_reason: dialect_reason.to_string(),
        }),
    };
    Ok((element, unmapped_pins))
}

/// The model of `binding`, whose library is the deferred `library`, if it is there.
pub(crate) fn deferred_model(
    binding: &ModelBinding,
    library: &DeferredLibrary,
    resolver: &mut Resolver,
) -> Result<Option<ModelInfo>, BindingError> {
    let options = BindOptions {
        pins: PartPins::Ports,
        strict: true,
        internal_connections: &[],
        mode: ModelMode::Deferred,
    };
    let model = match existing_deferred_library(library, resolver) {
        Ok(None) => return Ok(None),
        Ok(Some(_)) => bind_read(binding, &options, resolver),
        Err(e) => Err((BindingField::Library, e).into()),
    };
    match model {
        Ok((element, _)) => Ok(element.info),
        Err(e) => Err(BindingError {
            element: 0,
            field: e.field,
            entry: e.entry,
            error: e.error,
        }),
    }
}

/// How to write a library that may be missing, for the errors of one that is.
const DEFERRED_HINT: &str = "if it may be missing, as a model that may not be redistributed, use \
    `library: deferred(\"${VAR}/...\")` or `library: external { ... }`, which is read when the program \
    runs";

/// The path of the library `path` (`what`, for the error), which is not deferred. The error of a
/// missing one suggests to defer it.
pub(crate) fn existing_library(
    path: &str,
    what: &str,
    resolver: &mut Resolver,
) -> Result<PathBuf, Error> {
    let missing = match resolver.sim_library_path(path) {
        Ok(path) if path.is_file() => return Ok(path),
        Ok(path) => Error::new(format!("{what} not found ({})", path.display())),
        Err(e) => e,
    };
    Err(Error::new(format!("{missing}; {DEFERRED_HINT}")))
}

/// The path of the library of `binding`.
fn library_path(
    binding: &ModelBinding,
    options: &BindOptions,
    resolver: &mut Resolver,
) -> Result<PathBuf, Error> {
    match &binding.library {
        LibraryRef::Path(path) if options.strict => {
            existing_library(path, "SPICE library", resolver)
        }
        // The `Sim.*` fields of a symbol cannot be deferred.
        LibraryRef::Path(path) => resolver.sim_library_path(path),
        LibraryRef::Deferred(library) => resolver
            .deferred_library(library)
            .map_err(|e| Error::new(e.into_message())),
    }
}

/// Binds `binding` to the model in its library, which is read.
fn bind_read(
    binding: &ModelBinding,
    options: &BindOptions,
    resolver: &mut Resolver,
) -> Result<(ElementDef, Vec<String>), FieldError> {
    use BindingField::Library;
    let deferred = binding.library.deferred();
    let mode = deferred.map_or(options.mode, |_| ModelMode::Deferred);
    let path = library_path(binding, options, resolver).map_err(|e| (Library, e))?;
    let external = deferred.and_then(DeferredLibrary::external);
    let libs = read_library(&path, external, resolver).map_err(|e| (Library, e))?;
    let (found, file) = find_definition(&binding.name, binding.device, mode, &path, &libs)?;
    let model = model_of(&found)?;
    // The `Sim.*` fields of a symbol are checked by their reader, which names them in its errors.
    if options.strict {
        check_device(binding.device, &model, mode)?;
    }
    let dependencies = dependencies(&found, &file, &libs);
    check_encrypted(&found, &dependencies)?;
    check_conditions(&dependencies, &libs).map_err(|e| (Library, e))?;
    let files = model_files(&found, &dependencies, resolver)?;

    let (part_pins, mapping) = match options.pins {
        PartPins::Given(pins) => (pins.to_vec(), binding.pins.clone()),
        PartPins::Ports => (
            model
                .ports
                .iter()
                .map(|port| PartPin {
                    id: port.clone(),
                    name: None,
                })
                .collect(),
            model
                .ports
                .iter()
                .map(|port| (port.clone(), port.clone()))
                .collect(),
        ),
    };
    let (nodes, unmapped_pins) = map_ports(
        &part_pins,
        &mapping,
        [&binding.unused, &binding.ignored],
        &model.ports,
        options.strict,
        &model.what,
    )?;
    let instance_params = found.instance_params();
    let floating_gnd = (dependencies.iter())
        .flat_map(|(definition, _)| floating_gnd_elements(&definition.text))
        .collect();
    let inner_gnd = inner_gnd_ports(&found.name, dependencies.iter().map(|(d, _)| d));
    // Without the library, `to_spice` checks the parameters: it accepts those of the body too.
    let more_params = match mode {
        ModelMode::Deferred => instance_params.as_deref().unwrap_or_default(),
        ModelMode::Include | ModelMode::Inline => &[],
    };
    let args = instance_args(&found.name, &model, &binding.params, more_params)?;
    let (dialect, dialect_reason) = choose_dialect(binding.dialect, mode, &libs, &dependencies)?;
    let models = match mode {
        ModelMode::Include | ModelMode::Deferred => {
            check_includes(&libs, dialect, mode)?;
            check_relative_files(&found, &files, mode)?;
            vec![ModelDef::Include(path.clone())]
        }
        ModelMode::Inline => {
            check_copied(&dependencies, &libs).map_err(|e| (Library, e))?;
            let mut definitions: Vec<Definition> = dependencies
                .into_iter()
                .zip(files)
                .map(|((d, _), files)| Definition {
                    text: with_absolute_files(&d.text, &files),
                    ..d
                })
                .collect();
            definitions.sort_by_key(|d| d.name.to_ascii_lowercase());
            definitions
                .into_iter()
                .map(|d| ModelDef::Inline {
                    name: d.name,
                    text: d.text,
                })
                .collect()
        }
    };
    let element = ElementDef {
        device: model.device,
        suffix: binding.suffix.clone(),
        nodes,
        args: Args::Fixed(args),
        models,
        dialect,
        info: Some(ModelInfo {
            path,
            name: found.name.clone(),
            model_type: model.model_type,
            sim_device: model.sim_device,
            ports: model.ports,
            params: model.defaults.unwrap_or_default(),
            deferred_params: Vec::new(),
            instance_params,
            floating_gnd,
            inner_gnd,
            dialect,
            dialect_reason,
        }),
    };
    Ok((element, unmapped_pins))
}

/// The `.model` named `name` in the library at `path` or the files it includes, or the `.subckt` if there
/// is no such `.model`.
///
/// # Errors
///
/// If a file cannot be read, or none defines it.
pub fn library_definition(
    path: &Path,
    name: &str,
    resolver: &mut Resolver,
) -> Result<Definition, Error> {
    let libs = read_library(path, None, resolver)?;
    let [subckt, model] = find_kinds(name, &libs);
    (model.or(subckt))
        .map(|(definition, _)| definition.clone())
        .ok_or_else(|| not_found(name, path, &libs))
}

/// The `.subckt` named `name` in the library at `path` or the files it includes.
///
/// # Errors
///
/// If a file cannot be read, or none defines it.
pub fn library_subckt(
    path: &Path,
    name: &str,
    resolver: &mut Resolver,
) -> Result<Definition, Error> {
    let libs = read_library(path, None, resolver)?;
    let [subckt, _] = find_kinds(name, &libs);
    subckt
        .map(|(definition, _)| definition.clone())
        .ok_or_else(|| not_found(name, path, &libs))
}

/// The `.subckt` and the `.model` named `name` in `libs`, each with the file it is in.
fn find_kinds<'a>(name: &str, libs: &'a [LibFile]) -> [Option<(&'a Definition, &'a Path)>; 2] {
    let find = |is_kind: fn(&DefinitionKind) -> bool| {
        libs.iter().find_map(|lib| {
            let found = lib.named(name).find(|d| is_kind(&d.kind))?;
            Some((found, lib.path.as_path()))
        })
    };
    [
        find(|kind| matches!(kind, DefinitionKind::Subckt { .. })),
        find(|kind| matches!(kind, DefinitionKind::Model { .. })),
    ]
}

/// The `.subckt` or `.model` named `name` in the library or the files it includes, with the file
/// it is in. The `device` tells which one if there are both; without it, that is an error, except that
/// a deferred library needs the device of a `.model` anyway.
fn find_definition(
    name: &str,
    device: Option<&str>,
    mode: ModelMode,
    path: &Path,
    libs: &[LibFile],
) -> Result<(Definition, PathBuf), FieldError> {
    let (definition, file) = match (find_kinds(name, libs), device) {
        ([Some(subckt), Some(_)], Some(SUBCKT_DEVICE)) => subckt,
        ([Some(_), Some(model)], Some(_)) => model,
        ([Some(subckt), Some(_)], None) if mode == ModelMode::Deferred => subckt,
        ([Some(_), Some((model, _))], None) => {
            let device = model_of(model).map_or("...", |model| model.sim_device);
            return Err(fail(
                BindingField::Name,
                format!(
                    "{} has both a .model and a .subckt named {name:?}; choose one: add `device: {device}` for \
                     the .model, or `device: {SUBCKT_DEVICE}` for the .subckt",
                    path.display()
                ),
            ));
        }
        ([Some(found), None] | [None, Some(found)], _) => found,
        ([None, None], _) => return Err((BindingField::Name, not_found(name, path, libs)).into()),
    };
    Ok((definition.clone(), file.to_path_buf()))
}

/// A file named by a code model, resolved.
struct ModelFile {
    reference: FileRef,
    /// The definition it is in.
    definition: String,
    /// Absolute: relative paths are relative to the library file the definition is in.
    path: PathBuf,
}

/// The files named by the code models of the definitions (`d_state`'s `state_file`, ...), for
/// each definition. They must exist, and are tracked for rebuilds.
fn model_files(
    found: &Definition,
    dependencies: &[(Definition, PathBuf)],
    resolver: &mut Resolver,
) -> Result<Vec<Vec<ModelFile>>, FieldError> {
    dependencies
        .iter()
        .map(|(definition, library)| {
            file_refs(&definition.text)
                .into_iter()
                .map(|reference| {
                    let dir = library.parent().unwrap_or(Path::new(""));
                    let path = resolver.track(&dir.join(&reference.path));
                    if !path.is_file() {
                        return Err(fail(
                            BindingField::Library,
                            format!(
                                "model {} ({}{}) reads {:?} ({}), which does not exist",
                                reference.model,
                                reference.model_type,
                                used_by(definition, found),
                                reference.path,
                                path.display()
                            ),
                        ));
                    }
                    Ok(ModelFile {
                        reference,
                        definition: definition.name.clone(),
                        path,
                    })
                })
                .collect()
        })
        .collect()
}

/// `, used by NAME` when `definition` is not the model itself.
fn used_by(definition: &Definition, found: &Definition) -> String {
    if definition.name.eq_ignore_ascii_case(&found.name) {
        String::new()
    } else {
        format!(", used by {}", found.name)
    }
}

/// An error for a file named by a relative path in an included library: ngspice would open it
/// relative to the directory it runs in.
fn check_relative_files(
    found: &Definition,
    files: &[Vec<ModelFile>],
    mode: ModelMode,
) -> Result<(), FieldError> {
    let Some(file) = files
        .iter()
        .flatten()
        .find(|file| Path::new(&file.reference.path).is_relative())
    else {
        return Ok(());
    };
    let reference = &file.reference;
    let in_definition = if file.definition.eq_ignore_ascii_case(&reference.model) {
        String::new()
    } else {
        format!(" in {}", file.definition)
    };
    let path = file.path.display();
    let instead = if mode == ModelMode::Deferred {
        format!("write an absolute path in the library ({path})")
    } else {
        format!(
            "use `sim_model: inline` (the path is made absolute: {path}), or write an absolute path in \
             the library"
        )
    };
    Err(fail(
        BindingField::Library,
        format!(
            "model {}{in_definition} ({}, used by {}) names its {} by the relative path {:?}, which \
             ngspice resolves against the directory it runs in; {instead}",
            reference.model, reference.model_type, found.name, reference.param, reference.path,
        ),
    ))
}

/// `text` with the files of its code models written as absolute paths.
fn with_absolute_files(text: &str, files: &[ModelFile]) -> String {
    let mut text = text.to_string();
    for file in files.iter().rev() {
        let path = spice_path(&file.path);
        text.replace_range(file.reference.range.clone(), &format!("\"{path}\""));
    }
    text
}

/// What a definition is as a device.
struct Model {
    /// `subcircuit NAME` / `model NAME`, for messages.
    what: String,
    device: char,
    /// The ports of the `.subckt`, or the terminals of the device.
    ports: Vec<String>,
    model_type: Option<String>,
    sim_device: &'static str,
    /// The parameters of the `.subckt` with their defaults; `None` if the library was not read.
    defaults: Option<Vec<(String, String)>>,
}

/// An error if the device given for the model (`Sim.Device`) is not its device.
fn check_device(given: Option<&str>, model: &Model, mode: ModelMode) -> Result<(), FieldError> {
    let (what, sim_device) = (&model.what, model.sim_device);
    // The error may be of a part of a macro or of a hand-written one.
    let by_hand = match mode {
        ModelMode::Deferred => " (`SpiceElement::with_model_device` in a hand-written part)",
        ModelMode::Include | ModelMode::Inline => "",
    };
    match given {
        Some(given) if given != sim_device => Err(fail(
            BindingField::Device,
            match &model.model_type {
                Some(model_type) => format!(
                    "{what} has the type {model_type:?}; use `device: {sim_device}`, not {given}{by_hand}"
                ),
                None => format!("{what} is not a .model; leave out `device`{by_hand}"),
            },
        )),
        _ => Ok(()),
    }
}

fn model_of(found: &Definition) -> Result<Model, FieldError> {
    match &found.kind {
        DefinitionKind::Subckt {
            ports,
            optional_ports,
            params,
        } => {
            let what = format!("subcircuit {}", found.name);
            if !optional_ports.is_empty() {
                let names: Vec<&str> = optional_ports
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect();
                return Err(fail(
                    BindingField::Name,
                    format!(
                        "{what} has `OPTIONAL:` ports ({}), which ngspice does not support",
                        names.join(", ")
                    ),
                ));
            }
            Ok(Model {
                what,
                device: 'X',
                ports: ports.clone(),
                model_type: None,
                sim_device: SUBCKT_DEVICE,
                defaults: Some(params.clone()),
            })
        }
        DefinitionKind::Model { model_type } => {
            let what = format!("model {}", found.name);
            let device = model_device(model_type, &found.text).ok_or_else(|| {
                fail(
                    BindingField::Name,
                    format!(
                        "{what} has the type {model_type:?}; supported types are D, NPN, PNP, NMOS, PMOS, VDMOS, NJF and PJF"
                    ),
                )
            })?;
            Ok(Model {
                what,
                device: device.letter,
                ports: device.terminals.iter().map(|t| t.to_string()).collect(),
                model_type: Some(model_type.clone()),
                sim_device: device.sim_device,
                defaults: None,
            })
        }
        _ => unreachable!("only subcircuits and models are looked for"),
    }
}

/// An error if the definition or one it uses is encrypted.
fn check_encrypted(
    found: &Definition,
    dependencies: &[(Definition, PathBuf)],
) -> Result<(), FieldError> {
    let Some((locked, _)) = dependencies.iter().find(|(d, _)| d.encrypted) else {
        return Ok(());
    };
    let detail = if locked.name.eq_ignore_ascii_case(&found.name) {
        String::new()
    } else {
        format!(" (used by {})", found.name)
    };
    Err(fail(
        BindingField::Name,
        format!(
            "{} {}{detail} is encrypted, which ngspice cannot read; ask the vendor for an unencrypted model",
            if matches!(locked.kind, DefinitionKind::Model { .. }) {
                "model"
            } else {
                "subcircuit"
            },
            locked.name
        ),
    ))
}

/// Maps the pins of a part to the ports of a model (`what`, for messages): `mapping` is pin =>
/// port, ports are matched case-insensitively or else by number (from 1), and every port needs a
/// pin. Not `strict`, an empty
/// mapping connects the pins in order (KiCad without `Sim.Pins`).
///
/// Returns the pins in port order and, not `strict`, the pins neither mapped nor in `unused` or
/// `ignored`.
pub(crate) fn map_ports(
    part_pins: &[PartPin],
    mapping: &[(String, String)],
    [unused, ignored]: [&[String]; 2],
    ports: &[String],
    strict: bool,
    what: &str,
) -> Result<(Vec<String>, Vec<String>), FieldError> {
    use BindingField::{Ignored, Pins, Unused};
    let part_pin = |id: &str| part_pins.iter().any(|pin| pin.id == id);
    let mut nodes: Vec<Option<String>> = vec![None; ports.len()];
    if mapping.is_empty() && !strict {
        if part_pins.len() != ports.len() {
            return Err(fail(
                Pins,
                format!(
                    "the symbol has {} pins but {what} has {} ({}); add Sim.Pins",
                    part_pins.len(),
                    ports.len(),
                    ports.join(" ")
                ),
            ));
        }
        for (node, pin) in nodes.iter_mut().zip(part_pins) {
            *node = Some(pin.id.clone());
        }
    }
    let mut seen_pins = BTreeSet::new();
    for (entry, (pin, port)) in mapping.iter().enumerate() {
        if !part_pin(pin) {
            return Err(fail_at(Pins, entry, format!("the part has no pin {pin:?}")));
        }
        if !seen_pins.insert(pin) {
            return Err(fail_at(Pins, entry, format!("pin {pin:?} is mapped twice")));
        }
        let index = port_index(ports, port).ok_or_else(|| {
            fail_at(
                Pins,
                entry,
                format!(
                    "{what} has no port {port:?}; its ports are {}",
                    ports.join(" ")
                ),
            )
        })?;
        if let Some(other) = nodes[index].replace(pin.clone()) {
            return Err(fail_at(
                Pins,
                entry,
                format!(
                    "port {} is mapped twice (pins {other:?} and {pin:?})",
                    ports[index]
                ),
            ));
        }
    }
    for (field, pins) in [(Unused, unused), (Ignored, ignored)] {
        if let Some((entry, pin)) = pins.iter().enumerate().find(|(_, pin)| !part_pin(pin)) {
            return Err(fail_at(
                field,
                entry,
                format!("the part has no pin {pin:?}"),
            ));
        }
    }
    let left_out = |pin: &String| unused.contains(pin) || ignored.contains(pin);
    check_ports_mapped(part_pins, ports, &nodes, left_out, what)?;
    let nodes: Vec<String> = nodes.into_iter().map(Option::unwrap).collect();
    let unmapped_pins = if strict {
        Vec::new()
    } else {
        part_pins
            .iter()
            .filter(|pin| !nodes.contains(&pin.id) && !left_out(&pin.id))
            .map(|pin| pin.id.clone())
            .collect()
    };
    Ok((nodes, unmapped_pins))
}

/// The index of the port `port`: by name (case-insensitively), or by its number (from 1) as KiCad
/// also reads `Sim.Pins`.
fn port_index(ports: &[String], port: &str) -> Option<usize> {
    ports
        .iter()
        .position(|p| p.eq_ignore_ascii_case(port))
        .or_else(|| {
            port.parse::<usize>()
                .ok()
                .filter(|n| (1..=ports.len()).contains(n))
                .map(|n| n - 1)
        })
}

/// An error if a port has no pin in `nodes` (in port order), which suggests the pins that are
/// neither mapped nor `left_out`.
fn check_ports_mapped(
    part_pins: &[PartPin],
    ports: &[String],
    nodes: &[Option<String>],
    left_out: impl Fn(&String) -> bool,
    what: &str,
) -> Result<(), FieldError> {
    let unmapped_ports: Vec<&str> = ports
        .iter()
        .zip(nodes)
        .filter(|(_, node)| node.is_none())
        .map(|(port, _)| port.as_str())
        .collect();
    if unmapped_ports.is_empty() {
        return Ok(());
    }
    let mut message = format!(
        "no pin is mapped to the ports {} of {what}",
        unmapped_ports.join(", ")
    );
    message.push_str(&pin_table(part_pins, |pin| {
        nodes
            .iter()
            .position(|node| node.as_deref() == Some(pin))
            .map(|index| ports[index].clone())
            .into_iter()
            .collect()
    }));
    let free_pins: Vec<&PartPin> = part_pins
        .iter()
        .filter(|pin| !nodes.contains(&Some(pin.id.clone())) && !left_out(&pin.id))
        .collect();
    message.push_str(&suggestions(&free_pins, &unmapped_ports));
    Err(fail(BindingField::Pins, message))
}

/// The arguments of the element: the name of the model and the parameters of the `.subckt`, which
/// are those of its line, in `more` (or `m`, if there are any), or any if it was not read.
fn instance_args(
    name: &str,
    model: &Model,
    params: &[(String, String)],
    more: &[String],
) -> Result<String, FieldError> {
    let what = &model.what;
    let fail = |message| fail(BindingField::Params, message);
    if model.device != 'X' && !params.is_empty() {
        return Err(fail(format!(
            "{what} is a .model; parameters are for subcircuits"
        )));
    }
    let mut args = name.to_string();
    let mut seen = BTreeSet::new();
    for (entry, (name, value)) in params.iter().enumerate() {
        let fail = |message| fail_at(BindingField::Params, entry, message);
        if let Some(defaults) = &model.defaults
            && !defaults.iter().any(|(p, _)| p.eq_ignore_ascii_case(name))
            && !more.iter().any(|p| p.eq_ignore_ascii_case(name))
        {
            let known: Vec<String> = defaults.iter().map(|(p, v)| format!("{p}={v}")).collect();
            return Err(fail(if known.is_empty() {
                format!("{what} has no parameters")
            } else {
                format!(
                    "{what} has no parameter {name:?}; its parameters are {}",
                    known.join(" ")
                )
            }));
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(fail(format!("parameter {name:?} is given twice")));
        }
        check_param_value(name, value).map_err(|e| FieldError {
            field: BindingField::Params,
            entry: Some(entry),
            error: e,
        })?;
        let _ = write!(args, " {name}={value}");
    }
    Ok(args)
}

/// Checks that a parameter value can be written in a deck as one token. Expressions (`{...}`,
/// `'...'`) are left to ngspice.
///
/// # Errors
///
/// If the value is empty or has whitespace, control characters, `;`, `$`, `\` or `"`.
pub fn check_param_value(name: &str, value: &str) -> Result<(), Error> {
    if value.is_empty()
        || value.contains(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, ';' | '$' | '\\' | '"')
        })
    {
        return Err(Error::new(format!(
            "the value {value:?} of {name} cannot be written in a deck"
        )));
    }
    Ok(())
}

/// The dialect of the model, and why it was chosen: from the hints in the sections read and in the
/// definitions `used` (the model and its dependencies), or outside any definition. ngspice
/// translates a definition only when it is used, so the others do not matter.
fn choose_dialect(
    option: DialectOption,
    mode: ModelMode,
    libs: &[LibFile],
    used: &[(Definition, PathBuf)],
) -> Result<(Dialect, String), FieldError> {
    let applies = |hint: &DialectHint, lib: &LibFile| {
        same_section(hint.section.as_deref(), lib.section.as_deref())
            && match (&lib.subckt, &hint.definition) {
                // All of the file is in the body of the subcircuit.
                (Some(name), _) => (used.iter()).any(|(d, _)| d.name.eq_ignore_ascii_case(name)),
                (None, Some(name)) => (used.iter())
                    .any(|(d, path)| *path == lib.path && d.name.eq_ignore_ascii_case(name)),
                (None, None) => true,
            }
    };
    let hints: Vec<(&Path, &DialectHint)> = libs
        .iter()
        .flat_map(|lib| {
            (lib.lib.hints.iter())
                .filter(move |hint| applies(hint, lib))
                .map(move |hint| (lib.path.as_path(), hint))
        })
        .collect();
    let describe = |hints: &[&(&Path, &DialectHint)]| -> String {
        let list: Vec<String> = hints
            .iter()
            .take(3)
            .map(|(file, hint)| {
                format!(
                    "{hint} of {}",
                    file.file_name().unwrap_or_default().to_string_lossy()
                )
            })
            .collect();
        list.join(", ")
    };
    let of = |dialect| {
        hints
            .iter()
            .filter(|(_, hint)| hint.dialect == dialect)
            .collect::<Vec<_>>()
    };
    let (pspice, ltspice) = (of(Dialect::Pspice), of(Dialect::Ltspice));
    // The only construct that ngspice misreads without an error.
    if let DialectOption::Given(dialect @ (Dialect::Ngspice | Dialect::Ltspice)) = option
        && let Some((file, hint)) = hints.iter().find(|(_, hint)| hint.what == LIMIT)
        && !used.iter().any(|(d, _)| defines_limit(&d.text))
    {
        return Err(fail(
            BindingField::Dialect,
            format!(
                "the library uses `LIMIT(x, lo, hi)` (line {} of {}), which ngspice reads only in its \
                 PSpice mode: with {} it would be 0 or a random value, without an error; \
                 use {}, or define `.func limit(x, lo, hi) {{min(max(x, lo), hi)}}` in \
                 the subcircuit",
                hint.line,
                file.file_name().unwrap_or_default().to_string_lossy(),
                mode.dialect_option(dialect),
                mode.dialect_option(Dialect::Pspice),
            ),
        ));
    }
    Ok(match option {
        DialectOption::Given(dialect) => (dialect, "given".to_string()),
        DialectOption::Auto => match (pspice.is_empty(), ltspice.is_empty()) {
            (true, true) => (
                Dialect::Ngspice,
                "no PSpice or LTspice constructs found".to_string(),
            ),
            (false, true) => (
                Dialect::Pspice,
                format!("detected from {}", describe(&pspice)),
            ),
            (true, false) => (
                Dialect::Ltspice,
                format!("detected from {}", describe(&ltspice)),
            ),
            (false, false) => {
                return Err(fail(
                    BindingField::Dialect,
                    format!(
                        "the library has both PSpice constructs ({}) and LTspice constructs ({}); \
                         give the dialect with {} or {}",
                        describe(&pspice),
                        describe(&ltspice),
                        mode.dialect_option(Dialect::Pspice),
                        mode.dialect_option(Dialect::Ltspice),
                    ),
                ));
            }
        },
    })
}

/// An error if ngspice cannot read the includes of an included library in `dialect`.
fn check_includes(libs: &[LibFile], dialect: Dialect, mode: ModelMode) -> Result<(), FieldError> {
    let (or_inline, instead_of_section) = match mode {
        ModelMode::Deferred => ("", "use a library without sections"),
        ModelMode::Include | ModelMode::Inline => {
            (" or `sim_model: inline`", "use `sim_model: inline`")
        }
    };
    let includes = libs
        .iter()
        .flat_map(|lib| lib.lib.includes(lib.section.as_deref()));
    for include in includes {
        if include.pspice && dialect != Dialect::Pspice {
            return Err(fail(
                BindingField::Dialect,
                format!(
                    "the library includes {:?} with `.LIB`, which ngspice reads only in its PSpice mode; \
                     use {}{or_inline}",
                    include.path,
                    mode.dialect_option(Dialect::Pspice),
                ),
            ));
        }
        if let Some(section) = &include.section
            && dialect == Dialect::Pspice
        {
            return Err(fail(
                BindingField::Dialect,
                format!(
                    "the library reads section {section} of {:?} with `.lib`, which ngspice's PSpice mode \
                     does not support; {instead_of_section}",
                    include.path
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::deferred::ExternalLibrary;
    use crate::test_util::{fixture_resolver, pairs, strings};

    /// The pins of a TPS3899-like symbol: neither the order nor all names match VSUP01's ports
    /// (`CTR CTS GND RESET_B SENSE VDD`).
    fn symbol_pins() -> Vec<PartPin> {
        ["CTR", "CTS", "GND", "VDD", "SENSE", "RESET_N"]
            .iter()
            .enumerate()
            .map(|(i, name)| PartPin {
                id: (i + 1).to_string(),
                name: Some(name.to_string()),
            })
            .collect()
    }

    const VSUP_PINS: &[(&str, &str)] = &[
        ("1", "CTR"),
        ("2", "CTS"),
        ("3", "GND"),
        ("4", "VDD"),
        ("5", "SENSE"),
        ("6", "RESET_B"),
    ];

    fn vsup(pins: &[(&str, &str)]) -> ModelBinding {
        ModelBinding {
            library: "models/vsup01.lib".into(),
            name: "vsup01".into(),
            pins: pairs(pins),
            ..Default::default()
        }
    }

    fn run(
        bindings: &[ModelBinding],
        pins: &[PartPin],
        mode: ModelMode,
    ) -> Result<Elements, BindingError> {
        let options = BindOptions {
            pins: PartPins::Given(pins),
            strict: true,
            internal_connections: &[],
            mode,
        };
        bind(bindings, &options, &mut fixture_resolver())
    }

    fn error(bindings: &[ModelBinding]) -> (usize, BindingField, String) {
        let e = run(bindings, &symbol_pins(), ModelMode::Include).unwrap_err();
        (e.element, e.field, e.error.message)
    }

    #[test]
    fn test_subckt() {
        let mut binding = vsup(VSUP_PINS);
        binding.params = pairs(&[("vth", "0.6")]);
        let Elements {
            elements,
            unused_pins: unused,
            ..
        } = run(&[binding.clone()], &symbol_pins(), ModelMode::Include).unwrap();
        let element = &elements[0];
        assert_eq!(element.device, 'X');
        // In the order of the ports, not of the pin numbers.
        assert_eq!(element.nodes, strings(&["1", "2", "3", "6", "5", "4"]));
        assert_eq!(element.args, Args::Fixed("VSUP01 vth=0.6".into()));
        assert_eq!(element.dialect, Dialect::Pspice);
        let info = element.info.as_ref().unwrap();
        assert_eq!(
            info.dialect_reason,
            "detected from `.LIB file` (line 7) of vsup01.lib, `IF(` (line 15) of vsup01.lib, `&` (line 15) of vsup01.lib"
        );
        assert_eq!(info.params, pairs(&[("VTH", "0.5"), ("VDDMIN", "0.8")]));
        assert_eq!(
            element.models,
            vec![ModelDef::Include(
                fixture_resolver().manifest_dir.join("models/vsup01.lib")
            )]
        );
        assert!(unused.is_empty());

        // Inline: the definitions it uses, also from the file included with `.LIB`.
        let Elements { elements, .. } = run(&[binding], &symbol_pins(), ModelMode::Inline).unwrap();
        let names: Vec<&str> = elements[0]
            .models
            .iter()
            .map(|m| match m {
                ModelDef::Inline { name, .. } => name.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            names,
            [
                "D_VSUP_ESD",
                "VSUP01",
                "VSUP_DRIVE",
                "VSUP_OUTSTAGE",
                "VSUP_RON"
            ]
        );
    }

    #[test]
    fn test_model_and_lenient_pins() {
        let binding = ModelBinding {
            library: "models/clamp.lib".into(),
            name: "CLAMP".into(),
            pins: pairs(&[("2", "a"), ("1", "K")]),
            ..Default::default()
        };
        let pins: Vec<PartPin> = ["1", "2", "3"]
            .iter()
            .map(|id| PartPin {
                id: id.to_string(),
                name: None,
            })
            .collect();
        let options = BindOptions {
            pins: PartPins::Given(&pins),
            strict: false,
            internal_connections: &[],
            mode: ModelMode::Include,
        };
        let Elements {
            elements,
            unused_pins: unused,
            ..
        } = bind(
            std::slice::from_ref(&binding),
            &options,
            &mut fixture_resolver(),
        )
        .unwrap();
        assert_eq!(
            (elements[0].device, &elements[0].nodes),
            ('D', &strings(&["2", "1"]))
        );
        assert_eq!(
            elements[0].info.as_ref().unwrap().model_type.as_deref(),
            Some("d")
        );
        assert_eq!(elements[0].args, Args::Fixed("clamp".into()));
        // KiCad's `Sim.Pins`: the pins that are not mapped are unused.
        assert_eq!(unused, ["3"]);
        // Strict: they must be declared.
        let e = run(std::slice::from_ref(&binding), &pins, ModelMode::Include).unwrap_err();
        assert!(e.error.message.starts_with("pins not mapped to the model: 3; map them in `pins`, or declare them with `unused: [\"3\"]`"), "{}", e.error);
        let mut declared = binding.clone();
        declared.unused = strings(&["3"]);
        assert_eq!(
            run(&[declared], &pins, ModelMode::Include)
                .unwrap()
                .unused_pins,
            ["3"]
        );
        let mut ignored = binding.clone();
        ignored.ignored = strings(&["3"]);
        let ignored = run(&[ignored], &pins, ModelMode::Include).unwrap();
        assert_eq!(ignored.ignored_pins, ["3"]);
        assert!(ignored.unused_pins.is_empty());
        // ... or be connected to a mapped pin inside the part.
        let options = BindOptions {
            pins: PartPins::Given(&pins),
            strict: true,
            internal_connections: &[strings(&["1", "3"])],
            mode: ModelMode::Include,
        };
        assert!(
            bind(
                std::slice::from_ref(&binding),
                &options,
                &mut fixture_resolver()
            )
            .unwrap()
            .unused_pins
            .is_empty()
        );
        // Positional without any mapping.
        let mut positional = binding;
        positional.pins.clear();
        let options = BindOptions {
            pins: PartPins::Given(&pins[..2]),
            strict: false,
            internal_connections: &[],
            mode: ModelMode::Include,
        };
        assert_eq!(
            bind(&[positional], &options, &mut fixture_resolver())
                .unwrap()
                .elements[0]
                .nodes,
            ["1", "2"]
        );
    }

    #[test]
    fn test_unmapped_ports_with_suggestions() {
        let (_, field, message) = error(&[vsup(&VSUP_PINS[..5])]);
        assert_eq!(field, BindingField::Pins);
        assert_eq!(
            message,
            "no pin is mapped to the ports RESET_B of subcircuit VSUP01
pins and ports:
  1 (CTR)          => CTR
  2 (CTS)          => CTS
  3 (GND)          => GND
  4 (VDD)          => VDD
  5 (SENSE)        => SENSE
  6 (RESET_N)      => -
suggested from the names (not applied; check them against the datasheet):
  \"6\" => \"RESET_B\","
        );
        // A pin said to be missing in the model is not suggested.
        for field in [BindingField::Unused, BindingField::Ignored] {
            let mut binding = vsup(&VSUP_PINS[..5]);
            match field {
                BindingField::Unused => binding.unused = strings(&["6"]),
                _ => binding.ignored = strings(&["6"]),
            }
            let (_, _, message) = error(&[binding]);
            assert!(message.starts_with("no pin is mapped"), "{message}");
            assert!(!message.contains("\"6\" => "), "{field:?}: {message}");
        }
        // Without any mapping, every port is suggested.
        let (_, _, message) = error(&[vsup(&[])]);
        assert!(
            message.contains("\"4\" => \"VDD\",\n  \"5\" => \"SENSE\",\n  \"6\" => \"RESET_B\","),
            "{message}"
        );
        assert!(
            normalize("~{RESET}") == "RESET"
                && normalize("VIN") == "VIN"
                && normalize("IN+") == "IN+"
        );
    }

    #[test]
    fn test_errors() {
        use BindingField::*;
        let mut pins = VSUP_PINS.to_vec();
        pins[5] = ("6", "RESET_N");
        let (_, field, message) = error(&[vsup(&pins)]);
        assert_eq!(field, Pins);
        assert_eq!(
            message,
            "subcircuit VSUP01 has no port \"RESET_N\"; its ports are CTR CTS GND RESET_B SENSE VDD"
        );
        pins[5] = ("6", "vdd");
        assert_eq!(
            error(&[vsup(&pins)]).2,
            "port VDD is mapped twice (pins \"4\" and \"6\")"
        );
        pins[5] = ("7", "RESET_B");
        assert_eq!(error(&[vsup(&pins)]).2, "the part has no pin \"7\"");
        pins[5] = ("5", "RESET_B");
        assert_eq!(error(&[vsup(&pins)]).2, "pin \"5\" is mapped twice");

        let mut binding = vsup(VSUP_PINS);
        binding.unused = strings(&["6"]);
        assert_eq!(
            error(&[binding]),
            (
                0,
                Unused,
                "pin \"6\" is mapped to a port, so it cannot be unused".into()
            )
        );
        let mut binding = vsup(VSUP_PINS);
        binding.ignored = strings(&["6"]);
        assert_eq!(
            error(&[binding.clone()]),
            (
                0,
                Ignored,
                "pin \"6\" is mapped to a port, so it cannot be ignored".into()
            )
        );
        binding.ignored = strings(&["7"]);
        assert_eq!(
            error(&[binding]),
            (0, Ignored, "the part has no pin \"7\"".into())
        );

        let mut binding = vsup(VSUP_PINS);
        binding.params = pairs(&[("TD", "1m")]);
        assert_eq!(
            error(&[binding.clone()]).2,
            "subcircuit VSUP01 has no parameter \"TD\"; its parameters are VTH=0.5 VDDMIN=0.8"
        );
        binding.params = pairs(&[("VTH", "1 2")]);
        assert_eq!(
            error(&[binding]).2,
            "the value \"1 2\" of VTH cannot be written in a deck"
        );

        let mut binding = vsup(VSUP_PINS);
        binding.name = "VSUP1".into();
        let (_, field, message) = error(&[binding]);
        assert_eq!(field, Name);
        assert!(
            message.ends_with(
                "vsup01.lib; similar names: VSUP01; subcircuits not used by others: VSUP01"
            ),
            "{message}"
        );
        let mut binding = vsup(VSUP_PINS);
        binding.library = "models/none.lib".into();
        assert_eq!(error(&[binding]).1, Library);
    }

    #[test]
    fn test_unsupported_models() {
        use BindingField::*;
        let binding = |name: &str| ModelBinding {
            library: "models/vsup_unsupported.lib".into(),
            name: name.into(),
            pins: pairs(&[("1", "IN"), ("2", "OUT")]),
            ..Default::default()
        };
        let pins = &symbol_pins()[..2];
        let error = |binding: ModelBinding| {
            let e = run(&[binding], pins, ModelMode::Include).unwrap_err();
            (e.field, e.error.message)
        };
        assert_eq!(
            error(binding("vsup_digital")),
            (Name, "subcircuit VSUP_DIGITAL has `OPTIONAL:` ports (DPWR, DGND), which ngspice does not support".into())
        );
        assert_eq!(
            error(binding("vsup_locked")),
            (
                Name,
                "subcircuit VSUP_LOCKED is encrypted, which ngspice cannot read; ask the vendor for an unencrypted model"
                    .into()
            )
        );
        assert_eq!(
            error(binding("vsup_mixed")),
            (
                Dialect,
                "the library has both PSpice constructs (`IF(` (line 12) of vsup_unsupported.lib) and LTspice \
                 constructs (`uplim(` (line 13) of vsup_unsupported.lib); give the dialect with `dialect: pspice` \
                 or `dialect: ltspice`"
                    .into()
            )
        );
        // The constructs of the other subcircuits do not decide the dialect of one without any.
        let plain = run(&[binding("vsup_plain")], pins, ModelMode::Include).unwrap();
        let info = plain.elements[0].info.as_ref().unwrap();
        assert_eq!(
            (plain.elements[0].dialect, info.dialect_reason.as_str()),
            (
                crate::spice_lib::Dialect::Ngspice,
                "no PSpice or LTspice constructs found"
            )
        );
        let mut given = binding("vsup_mixed");
        given.dialect = DialectOption::Given(crate::spice_lib::Dialect::Ltspice);
        assert_eq!(
            run(&[given], pins, ModelMode::Include).unwrap().elements[0].dialect,
            crate::spice_lib::Dialect::Ltspice
        );

        // `LIMIT` is misread in the other modes, unless the model defines it.
        for dialect in [
            crate::spice_lib::Dialect::Ngspice,
            crate::spice_lib::Dialect::Ltspice,
        ] {
            let mut limit = binding("vsup_limit");
            limit.dialect = DialectOption::Given(dialect);
            let e = run(&[limit], pins, ModelMode::Include).unwrap_err();
            assert_eq!(e.field, Dialect);
            assert!(
                e.error.message.starts_with(
                    "the library uses `LIMIT(x, lo, hi)` (line 21 of vsup_unsupported.lib)"
                ),
                "{}",
                e.error.message
            );
            let mut own = binding("vsup_own_limit");
            own.dialect = DialectOption::Given(dialect);
            let elements = run(&[own], pins, ModelMode::Include).unwrap().elements;
            assert_eq!(elements[0].dialect, dialect);
            let info = elements[0].info.as_ref().unwrap();
            assert_eq!(info.params, pairs(&[("LO", "0")]));
            assert_eq!(info.instance_params, Some(strings(&["LO", "HI"])));
        }
        let limit = run(&[binding("vsup_limit")], pins, ModelMode::Include).unwrap();
        assert_eq!(limit.elements[0].dialect, crate::spice_lib::Dialect::Pspice);

        // `.LIB file` is read only in the PSpice mode.
        let mut ngspice = vsup(VSUP_PINS);
        ngspice.dialect = DialectOption::Given(crate::spice_lib::Dialect::Ngspice);
        let e = run(&[ngspice.clone()], &symbol_pins(), ModelMode::Include).unwrap_err();
        assert_eq!(e.field, Dialect);
        assert!(
            e.error
                .message
                .starts_with("the library includes \"vsup01_aux.lib\" with `.LIB`"),
            "{}",
            e.error
        );
        assert!(run(&[ngspice], &symbol_pins(), ModelMode::Inline).is_ok());
    }

    /// Binds the model `name` of `top.lib`, with the pins `1` and `2` on its ports `ports`, for a library of
    /// `files` written to a directory of this `test`.
    fn bind_files(
        test: &str,
        files: &[(&str, &str)],
        name: &str,
        ports: [&str; 2],
        device: Option<&'static str>,
        mode: ModelMode,
    ) -> Result<ElementDef, String> {
        // Another directory each time, since what is read from a path is cached.
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name_of_dir = format!("cuprite_{test}_{}_{count}", std::process::id());
        let dir = std::env::temp_dir().join(name_of_dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let binding = ModelBinding {
            library: dir.join("top.lib").to_str().unwrap().into(),
            name: name.into(),
            pins: pairs(&[("1", ports[0]), ("2", ports[1])]),
            device,
            ..Default::default()
        };
        let result = run(&[binding], &symbol_pins()[..2], mode);
        std::fs::remove_dir_all(&dir).unwrap();
        match result {
            Ok(mut elements) => Ok(elements.elements.remove(0)),
            Err(e) => Err(e.error.message),
        }
    }

    /// The texts of the definitions copied for `element`.
    fn copied(element: &ElementDef) -> Vec<&str> {
        (element.models.iter())
            .map(|m| match m {
                ModelDef::Inline { text, .. } => text.as_str(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn test_model_and_subckt_of_one_name() {
        const MODEL: &str = ".MODEL D4148 D(Is=1n)\n";
        const SUBCKT: &str = ".SUBCKT D4148 1 2\nD1 1 2 D4148\nR1 1 2 1k\n.ENDS\n";
        for text in [format!("{MODEL}{SUBCKT}"), format!("{SUBCKT}{MODEL}")] {
            let bind = |device, mode| {
                bind_files(
                    "one_name",
                    &[("top.lib", &text)],
                    "d4148",
                    ["1", "2"],
                    device,
                    mode,
                )
            };
            // Neither is taken silently, whichever is first.
            let e = bind(None, ModelMode::Include).unwrap_err();
            assert!(
                e.contains("both a .model and a .subckt")
                    && e.contains("`device: D`")
                    && e.contains("`device: SUBCKT`"),
                "{e}"
            );
            let model = bind(Some("D"), ModelMode::Include).unwrap();
            assert_eq!(model.device, 'D');
            let subckt = bind(Some(SUBCKT_DEVICE), ModelMode::Include).unwrap();
            assert_eq!(subckt.device, 'X');
        }
    }

    #[test]
    fn test_copied_definitions_of_one_name() {
        let copy = |files: &[(&str, &str)]| {
            bind_files(
                "copied_names",
                files,
                "top",
                ["a", "b"],
                None,
                ModelMode::Inline,
            )
        };
        // The `.model` that the `.subckt` of the same name uses.
        let element = copy(&[(
            "top.lib",
            ".subckt top a b\nD1 a b top\n.ends\n.model top D(Is=1n)\n",
        )]);
        // It is ambiguous without a device.
        assert!(element.unwrap_err().contains("both"));
        let used =
            ".subckt top a b\nX1 a b x\n.ends\n.subckt x a b\nD1 a b x\n.ends\n.model x D(Is=1n)\n";
        let element = copy(&[("top.lib", used)]).unwrap();
        let texts = copied(&element);
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(texts.contains(&".model x D(Is=1n)\n"), "{texts:?}");
        // ngspice reads the last of several `.param`s and `.func`s, but the first `.model` and `.subckt`.
        let twice = "\
.subckt top a b\nR1 a b {f(r)}\nD1 a b d\nX1 a b x\n.ends
.param r=1k\n.param r=2k\n.func f(x) {x*1}\n.func f(x) {x*2}
.model d D(Is=1n)\n.model d D(Is=2n)
.subckt x a b\nR1 a b 1\n.ends\n.subckt x a b\nR1 a b 2\n.ends\n";
        let element = copy(&[("top.lib", twice)]).unwrap();
        let texts = copied(&element);
        assert_eq!(
            texts[..4],
            [
                ".model d D(Is=1n)\n",
                ".func f(x) {x*2}\n",
                ".param r=2k\n",
                ".subckt top a b\nR1 a b {f(r)}\nD1 a b d\nX1 a b x\n.ends\n"
            ]
        );
        assert_eq!(texts[4], ".subckt x a b\nR1 a b 1\n.ends\n");
        // In two files, the first and the last depend on the place of the `.include`.
        let files = |inner| {
            [
                (
                    "top.lib",
                    ".include \"in.lib\"\n.subckt top a b\nD1 a b d\n.ends\n.model d D(Is=1n)\n",
                ),
                ("in.lib", inner),
            ]
        };
        let e = copy(&files(".model d D(Is=2n)\n")).unwrap_err();
        assert!(e.contains("d is defined differently in"), "{e}");
        assert!(copy(&files(".model d D(Is=1n)\n")).is_ok());
    }

    #[test]
    fn test_conditional_definitions() {
        let bind = |files: &[(&str, &str)], name, ports, mode| {
            bind_files("conditional", files, name, ports, None, mode)
        };
        let models =
            ".param sel=2\n.if (sel == 1)\n.model DD D(Is=1f)\n.else\n.model DD D(Is=9n)\n.endif\n";
        let top = [("top.lib", models)];
        // ngspice chooses the `.model`; a copy would always be the first one.
        assert!(bind(&top, "DD", ["A", "K"], ModelMode::Include).is_ok());
        let e = bind(&top, "DD", ["A", "K"], ModelMode::Inline).unwrap_err();
        assert!(
            e.contains("DD is defined in an `.if` of") && e.contains("`sim_model: include`"),
            "{e}"
        );
        // One that is used, with the `.if` around the `.include`.
        let files = [
            (
                "top.lib",
                ".if(1)\n.include \"d.lib\"\n.endif\n.subckt S a b\nD1 a b DD\n.ends\n",
            ),
            ("d.lib", ".model DD D(Is=1f)\n"),
        ];
        let e = bind(&files, "S", ["a", "b"], ModelMode::Inline).unwrap_err();
        assert!(e.contains("DD is defined in an `.if` of"), "{e}");
        // Those after the `.endif` and in the body of a subcircuit are copied.
        let after =
            ".if (1)\n.param x=1\n.endif\n.subckt S a b\n.if (1)\nR1 a b 1k\n.endif\n.ends\n";
        assert!(bind(&[("top.lib", after)], "S", ["a", "b"], ModelMode::Inline).is_ok());
        // ngspice applies the condition to no other definition.
        let modes = [ModelMode::Include, ModelMode::Inline];
        for used in [
            ".param x=1\n.endif\n.subckt S a b\nR1 a b {x}\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b\nR1 a b\n+ x\n.ends\n",
            ".param x=1\n.endif\n.param y={2*x}\n.subckt S a b\nR1 a b r={y}\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b r={x}\nR1 a b {r}\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b\nB1 a b I=v(a)*x\n.ends\n",
            ".param x=1\n.endif\n.model DD D(Is={x})\n.subckt S a b\nD1 a b DD\n.ends\n",
            ".func x(y) {y}\n.endif\n.subckt S a b\nR1 a b {x(3)}\n.ends\n",
            ".subckt x a b\nR1 a b 1\n.ends\n.endif\n.subckt S a b\nX1 (a, b) x\n.ends\n",
            ".subckt S a b\nR1 a b 1\n.ends\n.endif\n",
        ] {
            for mode in modes {
                let text = format!(".if (1)\n{used}");
                let e = bind(&[("top.lib", &text)], "S", ["a", "b"], mode).unwrap_err();
                assert!(e.contains("ngspice ignores the condition"), "{used}: {e}");
            }
        }
        // A deferred library, when the deck is made.
        let dir = std::env::temp_dir().join(format!("cuprite_deferred_if_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("top.lib");
        std::fs::write(&path, ".if (1)\n.subckt S a b\nR1 a b 1\n.ends\n.endif\n").unwrap();
        let binding = ModelBinding {
            library: LibraryRef::Deferred(DeferredLibrary::Path(path.to_str().unwrap().into())),
            name: "S".into(),
            pins: pairs(&[("1", "a"), ("2", "b")]),
            ..Default::default()
        };
        let e = bind_deferred(&binding, &symbol_pins()[..2], &mut fixture_resolver());
        std::fs::remove_dir_all(&dir).unwrap();
        let e = e.unwrap_err().message;
        assert!(e.contains("ngspice ignores the condition"), "{e}");
        // The same word as something else.
        for unused in [
            ".param x=1\n.endif\n.subckt S a b\nR1 a x 1k\nR2 x b 1k\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b\nR1 a x 1k\nB1 x b I=v(x,b)\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b x=2\nR1 a b {x}\n.ends\n",
            ".param x=1\n.endif\n.subckt S a b\n.param x=2\nR1 a b {x}\n.ends\n",
            ".param x=1\n.endif\n.func f(x) {2*x}\n.subckt S a b\nR1 a b {f(3)}\n.ends\n",
            ".param x=1\n.endif\n.subckt T a b x=2\nR1 a b {x}\n.ends\n.subckt S a b\nX1 a b T x=3\n.ends\n",
            ".subckt x a b\nR1 a b 1\n.ends\n.endif\n.subckt S a b\nR1 a x 1k\nR2 x b 1k\n.ends\n",
        ] {
            for mode in modes {
                let text = format!(".if (1)\n{unused}");
                let result = bind(&[("top.lib", &text)], "S", ["a", "b"], mode);
                assert!(result.is_ok(), "{unused}: {result:?}");
            }
        }
    }

    #[test]
    fn test_unused_and_ignored() {
        let bind = |unused: &[&str], ignored: &[&str]| {
            let binding = ModelBinding {
                library: "models/opamp.lib".into(),
                name: "NONE".into(),
                unused: strings(unused),
                ignored: strings(ignored),
                ..Default::default()
            };
            check_left_out(&binding).map_err(|e| (e.field, e.entry, e.error.message))
        };
        assert_eq!(bind(&["1", "2"], &["3", "4"]), Ok(()));
        let (field, entry, message) = bind(&["1", "2", "1"], &[]).unwrap_err();
        assert_eq!((field, entry), (BindingField::Unused, Some(2)));
        assert_eq!(message, "pin \"1\" is listed twice in `unused`");
        let (field, entry, _) = bind(&[], &["1", "1"]).unwrap_err();
        assert_eq!((field, entry), (BindingField::Ignored, Some(1)));
        let (field, entry, message) = bind(&["1"], &["2", "1"]).unwrap_err();
        assert_eq!((field, entry), (BindingField::Ignored, Some(1)));
        assert!(message.contains("is in `unused` too"), "{message}");
    }

    #[test]
    fn test_utf_16() {
        let dir = std::env::temp_dir().join(format!("cuprite_utf_16_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, to_bytes) in [
            ("le.lib", u16::to_le_bytes as fn(u16) -> [u8; 2]),
            ("be.lib", u16::to_be_bytes),
        ] {
            let path = dir.join(file);
            let text = "\u{feff}.model clamp D\n";
            let bytes: Vec<u8> = text.encode_utf16().flat_map(to_bytes).collect();
            std::fs::write(&path, bytes).unwrap();
            let e = library_definition(&path, "clamp", &mut fixture_resolver()).unwrap_err();
            assert!(e.message.contains("UTF-16"), "{e}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_include_in_subckt() {
        let files = [
            (
                "top.lib",
                ".subckt S a b\n.include \"inner.lib\"\n.ends\n.subckt T a b\nR1 a b 1k\n.ends\n",
            ),
            (
                "inner.lib",
                ".model DD D(Is=1f)\nD1 a b DD\nB1 a b I={IF(V(a)>1,1,0)}\n",
            ),
        ];
        let bind = |files: &[(&str, &str)], name, ports, mode| {
            bind_files("include_in_subckt", files, name, ports, None, mode)
        };
        let included = bind(&files, "S", ["a", "b"], ModelMode::Include).unwrap();
        assert_eq!(included.dialect, Dialect::Pspice);
        let e = bind(&files, "S", ["a", "b"], ModelMode::Inline).unwrap_err();
        assert!(e.contains("S includes \"inner.lib\" in its body"), "{e}");
        // Another one of the library does not need the file, whose definitions are those of `S`.
        let other = bind(&files, "T", ["a", "b"], ModelMode::Inline).unwrap();
        assert_eq!(other.dialect, Dialect::Ngspice);
        assert!(
            bind(&files, "DD", ["A", "K"], ModelMode::Include)
                .unwrap_err()
                .contains("no .subckt or .model")
        );
        // An `external` library must declare it.
        let dir = std::env::temp_dir().join(format!("cuprite_declared_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let external = ExternalLibrary::new([("top.lib", "0".repeat(64))]);
        let read = read_library(
            &dir.join("top.lib"),
            Some(&external),
            &mut fixture_resolver(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let e = read.err().unwrap().message;
        assert!(e.contains("\"inner.lib\", which is not declared"), "{e}");
        // A missing file is found when the part is compiled.
        let e = bind(&files[..1], "S", ["a", "b"], ModelMode::Include).unwrap_err();
        assert!(e.contains("inner.lib"), "{e}");
    }

    #[test]
    fn test_dependency_names_with_operators() {
        let library = |file: &str, text: &str| {
            let dir = std::env::temp_dir().join(format!(
                "cuprite_dependency_names_{}_{file}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("top.lib");
            std::fs::write(&path, text).unwrap();
            let binding = ModelBinding {
                library: path.to_str().unwrap().into(),
                name: "top".into(),
                pins: pairs(&[("1", "a"), ("2", "b")]),
                ..Default::default()
            };
            let result = run(&[binding], &symbol_pins()[..2], ModelMode::Inline);
            std::fs::remove_dir_all(&dir).unwrap();
            result
        };
        let core = |body: &str| {
            format!(".subckt top a b\nX1 a b CORE/NS\n.ends\n.subckt CORE/NS a b\n{body}\n.ends\n")
        };
        // The definition is copied and gives the dialect.
        let elements = library("plain", &core("E1 a b VALUE={IF(V(a)>1,1,0)}")).unwrap();
        let element = &elements.elements[0];
        let names: Vec<_> = element
            .models
            .iter()
            .map(|m| match m {
                ModelDef::Inline { name, .. } => name.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(names, ["CORE/NS", "top"]);
        assert_eq!(element.dialect, Dialect::Pspice);
        // An encrypted one is an error.
        let e = library("encrypted", &core("$CDNENCSTART\n00\n$CDNENCFINISH")).unwrap_err();
        assert!(
            e.error
                .message
                .starts_with("subcircuit CORE/NS (used by top) is encrypted"),
            "{}",
            e.error
        );
    }

    #[test]
    fn test_code_model_files() {
        let counter = |name: &str| ModelBinding {
            library: "models/xspice/counter2.lib".into(),
            name: name.into(),
            pins: pairs(&[("1", "clk"), ("2", "q0"), ("3", "q1")]),
            ..Default::default()
        };
        let pins = &symbol_pins()[..3];
        // With the separators of the platform, as the resolved paths (the manifest directory
        // ends with `/tests/fixtures`, also on Windows).
        let dir: PathBuf = fixture_resolver()
            .manifest_dir
            .join("models")
            .join("xspice")
            .components()
            .collect();
        let state_file = dir.join("counter2.in");

        // Inlined, the relative paths are made absolute, relative to the file of the definition.
        let mut resolver = fixture_resolver();
        let options = BindOptions {
            pins: PartPins::Given(pins),
            strict: true,
            internal_connections: &[],
            mode: ModelMode::Inline,
        };
        // `..` is kept, as for includes (`states` may be a link).
        let ext_state_file = dir.join("states").join("..").join("counter2.in");
        for (name, path) in [("counter2", &state_file), ("counter2_ext", &ext_state_file)] {
            let elements = bind(&[counter(name)], &options, &mut resolver).unwrap();
            let texts: Vec<&str> = elements.elements[0]
                .models
                .iter()
                .map(|m| match m {
                    ModelDef::Inline { text, .. } => text.as_str(),
                    other => panic!("{other:?}"),
                })
                .collect();
            // With `/` on Windows too, since ngspice reads `\` as an escape.
            let expected = format!("state_file = \"{}\")", spice_path(path));
            assert_eq!(
                texts.iter().filter(|t| t.contains(&expected)).count(),
                1,
                "{texts:?}"
            );
        }
        // The state files are tracked for rebuilds.
        for path in [&state_file, &ext_state_file] {
            assert!(resolver.files.contains(path), "{:?}", resolver.files);
        }

        // Included, ngspice would look for them in the directory it runs in.
        let e = run(&[counter("counter2_ext")], pins, ModelMode::Include).unwrap_err();
        assert_eq!(e.field, BindingField::Library);
        assert_eq!(
            e.error.message,
            format!(
                "model count2_ext (d_state, used by counter2_ext) names its state_file by the relative \
                 path \"../counter2.in\", which ngspice resolves against the directory it runs in; use \
                 `sim_model: inline` (the path is made absolute: {}), or write an absolute path in the \
                 library",
                ext_state_file.display()
            )
        );
        let e = run(&[counter("counter2")], pins, ModelMode::Include).unwrap_err();
        assert!(
            e.error
                .message
                .starts_with("model count2 in counter2 (d_state, used by counter2) names"),
            "{}",
            e.error
        );

        let mut missing = counter("missing");
        missing.pins = pairs(&[("1", "clk"), ("2", "q")]);
        let e = run(&[missing], &pins[..2], ModelMode::Inline).unwrap_err();
        assert_eq!(e.field, BindingField::Library);
        assert_eq!(
            e.error.message,
            format!(
                "model nothing (d_state) reads \"missing.in\" ({}), which does not exist",
                dir.join("missing.in").display()
            )
        );
    }

    #[test]
    fn test_include_loop() {
        // A chain of includes longer than the limit is an error, not a silently cut search.
        let dir = std::env::temp_dir().join(format!("cuprite_include_loop_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let count = MAX_LIBRARY_FILES + 1;
        for i in 0..count {
            let text = if i + 1 < count {
                format!(".include l{}.lib\n", i + 1)
            } else {
                ".model clamp D\n".to_string()
            };
            std::fs::write(dir.join(format!("l{i}.lib")), text).unwrap();
        }
        let binding = ModelBinding {
            library: LibraryRef::Path(dir.join("l0.lib").to_string_lossy().into_owned()),
            name: "clamp".into(),
            pins: pairs(&[("1", "A"), ("2", "K")]),
            ..Default::default()
        };
        let pins = &symbol_pins()[..2];
        let e = run(&[binding], pins, ModelMode::Include).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(e.field, BindingField::Library);
        assert!(
            e.error
                .message
                .ends_with("includes more than 256 files; do the includes loop?"),
            "{}",
            e.error
        );
    }

    #[test]
    fn test_several_elements() {
        // Two copies of the same model sharing GND and VDD, like the units of a dual part.
        let pins: Vec<PartPin> = (1..=10)
            .map(|i| PartPin {
                id: i.to_string(),
                name: None,
            })
            .collect();
        let unit = |suffix: &str, first: usize| {
            let ids: Vec<String> = (first..first + 4).map(|i| i.to_string()).collect();
            ModelBinding {
                suffix: suffix.into(),
                ..vsup(&[
                    (&ids[0], "CTR"),
                    (&ids[1], "CTS"),
                    ("9", "GND"),
                    ("10", "VDD"),
                    (&ids[2], "SENSE"),
                    (&ids[3], "RESET_B"),
                ])
            }
        };
        let Elements {
            elements,
            unused_pins: unused,
            ..
        } = run(&[unit("A", 1), unit("B", 5)], &pins, ModelMode::Include).unwrap();
        assert!(unused.is_empty());
        assert_eq!(elements[0].nodes, strings(&["1", "2", "9", "4", "3", "10"]));
        assert_eq!(
            (elements[1].suffix.as_str(), elements[1].nodes[3].as_str()),
            ("B", "8")
        );
        let e = run(&[unit("A", 1), unit("a", 5)], &pins, ModelMode::Include).unwrap_err();
        assert_eq!(
            (e.element, e.field, e.error.message.as_str()),
            (1, BindingField::Suffix, "suffix \"a\" is used twice")
        );
        let e = run(&[unit("", 1), unit("", 5)], &pins, ModelMode::Include).unwrap_err();
        assert_eq!(
            e.error.message,
            "give each model a distinct `suffix` (e.g. \"A\", \"B\")"
        );
        // A pin left out of both is reported with the ports of every element.
        let e = run(&[unit("A", 1)], &pins, ModelMode::Include).unwrap_err();
        assert!(
            e.error
                .message
                .starts_with("pins not mapped to the model: 5, 6, 7, 8;"),
            "{}",
            e.error
        );
        assert!(
            e.error
                .message
                .contains("\n  9                => GND (A)\n"),
            "{}",
            e.error
        );
    }
}
