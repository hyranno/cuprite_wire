//! Binding a model of a SPICE library (a `.subckt` or a `.model`) to the pins of a part.
//!
//! The three ways a part gets a library model share this: a symbol's `Sim.*` fields, the `sim`
//! block of `kicad_part!`, and `spice_part!`. Pins are mapped to ports by name; the order of the
//! nodes is always the order of the ports in the `.subckt` line (or of the device's terminals).
//! The bodies of the models are not interpreted, except for the files their XSPICE code models
//! read, which are resolved relative to the library.

use std::{collections::BTreeSet, path::PathBuf};

mod devices;
mod diagnostics;
mod dialect;
mod files;
mod library;
mod model;
mod ports;
#[cfg(test)]
mod tests;

pub(crate) use devices::given_device;
pub use devices::{DEVICE_NAMES, ModelDevice, model_device};
pub(crate) use diagnostics::similar_names;
use diagnostics::{describe_pin, pin_table};
use dialect::{check_includes, choose_dialect};
use files::{check_relative_files, model_files, with_absolute_files};
use library::{check_conditions, check_copied, dependencies, read_library};
use model::{Model, check_device, check_encrypted, find_definition, instance_args, model_of};
pub use model::{check_param_value, library_definition, library_subckt};
pub(crate) use ports::map_ports;

use crate::{
    Error,
    deferred::DeferredLibrary,
    resolve::Resolver,
    sim::{Args, ElementDef, Elements, ModelDef, ModelMode},
    spice_lib::{Definition, Dialect, InnerGndPort, floating_gnd_elements, inner_gnd_ports},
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
