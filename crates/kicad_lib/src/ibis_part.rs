//! Checks the pins an `ibis_part!` asks for against an IBIS file at compile time: the component,
//! each pin and its model (or the model chosen from its `[Model Selector]`), the differential
//! pairs and series models, and that each model can be simulated at every corner.

use std::{fmt::Write, path::PathBuf};

use cuprite_wire_ibis::{
    Component, Corner, IbisFile, LookupError, Model, ModelLookupError, PinModel,
    spice::{Parasitics, series_subcircuit, subcircuit},
};

use crate::{
    Error,
    binding::{LibraryRef, existing_deferred_library, existing_library, similar_names},
    deferred::DeferredLibrary,
    resolve::Resolver,
    spice_lib::spice_path,
};

/// What `ibis_part!` asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IbisPartOptions {
    /// The IBIS file, as for `spice_part!`.
    pub library: LibraryRef,
    /// The `[Component]`; `None` for the only one of the file, which must not be deferred then.
    pub component: Option<String>,
    /// The functions to generate, in order.
    pub pins: Vec<IbisPinOption>,
}

/// A function of the generated type: what it returns, of which pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IbisPinOption {
    /// The name of the function.
    pub name: String,
    pub kind: IbisPinKind,
    /// The pin (for a pair, either pin; for a series model, the first pin).
    pub pin: String,
    /// The model chosen from the `[Model Selector]` of the pin (of both pins of a pair).
    pub model: Option<String>,
    /// The models must drive, not only receive.
    pub driver: bool,
}

/// What a function returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IbisPinKind {
    /// The buffer of a pin (`IbisBuffer`).
    Single,
    /// A differential pair of `[Diff Pin]` (`IbisDiffBuffer`).
    Diff,
    /// The series model between `pin` and this pin (`IbisSeries`).
    Series(String),
}

/// The option an error points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbisPartKey {
    Library,
    Component,
    /// The `index`th entry of the pins.
    Pin {
        index: usize,
        field: IbisPinField,
    },
}

/// A part of an entry of the pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbisPinField {
    /// The pin (the first pin of a series model).
    Pin,
    /// The second pin of a series model.
    Pin2,
    Model,
    Driver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IbisPartError {
    pub key: IbisPartKey,
    pub error: Error,
}

/// The part, checked if its file is there. With a deferred file, it does not depend on whether it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IbisPartDef {
    /// The file, which is read (again) at run time.
    pub library: IbisLibrary,
    pub component: String,
    pub pins: Vec<IbisPinDef>,
}

/// The IBIS file of a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IbisLibrary {
    /// A file that has been read.
    File {
        /// The absolute path.
        path: PathBuf,
        /// `[Manufacturer]` of the component.
        manufacturer: Option<String>,
        /// `[IBIS Ver]` and `[File Rev]`.
        ibis_ver: String,
        file_rev: Option<String>,
    },
    /// A file that may be missing.
    Deferred(DeferredLibrary),
}

impl IbisLibrary {
    /// The path as written into netlists and the documentation.
    pub fn path(&self) -> String {
        match self {
            IbisLibrary::File { path, .. } => spice_path(path),
            IbisLibrary::Deferred(library) => library.path(),
        }
    }

    pub fn deferred(&self) -> Option<&DeferredLibrary> {
        match self {
            IbisLibrary::File { .. } => None,
            IbisLibrary::Deferred(library) => Some(library),
        }
    }
}

/// A function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IbisPinDef {
    pub option: IbisPinOption,
    /// The pins and their buffers: one for a pin, the non-inverting then the inverting pin of
    /// a pair; empty for a series model, and if the file is deferred.
    pub buffers: Vec<BufferDef>,
    /// The series model: of a series entry, or between the pins of a pair. `None` if the file is
    /// deferred.
    pub series: Option<String>,
}

/// A pin and the model it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferDef {
    pub pin: String,
    pub signal_name: String,
    /// The model used.
    pub model: String,
    /// `Model_type`.
    pub model_type: String,
    /// The `[Model Selector]` the pin names, if any.
    pub selector: Option<String>,
    /// Whether the model drives the pin (an output or I/O type), not only receives.
    pub driver: bool,
}

const CORNERS: [Corner; 3] = [Corner::Typ, Corner::Min, Corner::Max];

/// Reads the file and checks the pins asked for. A deferred file is only read for the checks, if it
/// is there.
///
/// # Errors
///
/// An [`IbisPartError`] naming the option if the file cannot be read or parsed, or the component,
/// a pin or a model is missing or does not fit the kind of pin asked for.
pub fn load_ibis_part(
    options: &IbisPartOptions,
    resolver: &mut Resolver,
) -> Result<IbisPartDef, IbisPartError> {
    let at = |key| move |error: Error| IbisPartError { key, error };
    let library = match &options.library {
        LibraryRef::Path(path) => {
            let path =
                existing_library(path, "IBIS file", resolver).map_err(at(IbisPartKey::Library))?;
            return check_file(options, path, resolver);
        }
        LibraryRef::Deferred(library) => library,
    };
    let checked = existing_deferred_library(library, resolver)
        .map_err(at(IbisPartKey::Library))?
        .map(|path| check_file(options, path, resolver))
        .transpose()?;
    let Some(component) = &options.component else {
        let name = checked.map_or("...".to_string(), |part| part.component);
        return Err(at(IbisPartKey::Component)(Error::new(format!(
            "the part must not depend on a deferred library: add `component: {name:?}`"
        ))));
    };
    Ok(IbisPartDef {
        library: IbisLibrary::Deferred(library.clone()),
        component: component.clone(),
        pins: (options.pins.iter())
            .map(|option| IbisPinDef {
                option: option.clone(),
                buffers: Vec::new(),
                series: None,
            })
            .collect(),
    })
}

/// Reads the file at `path` and checks the pins asked for.
fn check_file(
    options: &IbisPartOptions,
    path: PathBuf,
    resolver: &mut Resolver,
) -> Result<IbisPartDef, IbisPartError> {
    let at = |key| move |error: Error| IbisPartError { key, error };
    let file = resolver
        .ibis_file(&path)
        .map_err(at(IbisPartKey::Library))?;
    let component =
        find_component(&file, options.component.as_deref()).map_err(at(IbisPartKey::Component))?;
    let pins = options
        .pins
        .iter()
        .enumerate()
        .map(|(index, option)| check_pin(&file, component, option, index))
        .collect::<Result<_, _>>()?;
    Ok(IbisPartDef {
        library: IbisLibrary::File {
            path,
            manufacturer: component.manufacturer.clone(),
            ibis_ver: file.header.ibis_ver.clone(),
            file_rev: file.header.file_rev.clone(),
        },
        component: component.name.clone(),
        pins,
    })
}

fn component_names(file: &IbisFile) -> String {
    let names: Vec<&str> = file.components.iter().map(|c| c.name.as_str()).collect();
    names.join(", ")
}

fn find_component<'a>(file: &'a IbisFile, name: Option<&str>) -> Result<&'a Component, Error> {
    match name {
        Some(name) => file.find_component(name).map_err(|e| {
            let mut message = format!("{e}; the components of the file: {}", component_names(file));
            let similar = similar_names(name, file.components.iter().map(|c| c.name.as_str()));
            if !similar.is_empty() {
                let _ = write!(message, "; similar names: {}", similar.join(", "));
            }
            Error::new(message)
        }),
        None => match file.components.as_slice() {
            [only] => Ok(only),
            [] => Err(Error::new("the file has no [Component]")),
            _ => Err(Error::new(format!(
                "the file has several components; choose one with `component`: {}",
                component_names(file)
            ))),
        },
    }
}

fn check_pin(
    file: &IbisFile,
    component: &Component,
    option: &IbisPinOption,
    index: usize,
) -> Result<IbisPinDef, IbisPartError> {
    let error = |field, error: Error| IbisPartError {
        key: IbisPartKey::Pin { index, field },
        error,
    };
    let lookup = |e: LookupError| {
        let field = match &e {
            LookupError::Model {
                error: ModelLookupError::NotSelectable { .. },
                ..
            } => IbisPinField::Model,
            _ => IbisPinField::Pin,
        };
        error(field, explain(file, component, &e))
    };
    let buffer = |pin: &str| {
        check_buffer(file, component, pin, option.model.as_deref()).map_err(|e| match e {
            Checked::Lookup(e) => lookup(e),
            Checked::Simulation(e) => error(IbisPinField::Pin, e),
        })
    };
    let mut buffers = Vec::new();
    let mut series = None;
    match &option.kind {
        IbisPinKind::Single => {
            buffers.push(buffer(&option.pin)?);
        }
        IbisPinKind::Diff => {
            let diff = component.find_diff_pin(&option.pin).map_err(lookup)?;
            for pin in [&diff.pin, &diff.inv_pin] {
                buffers.push(buffer(pin)?);
            }
            series = check_series(file, component, &diff.pin, &diff.inv_pin)
                .map_err(|e| error(IbisPinField::Pin, e))?;
        }
        IbisPinKind::Series(pin2) => {
            series = check_series_pin(file, component, option, pin2)
                .map_err(|(field, e)| error(field, e))?;
        }
    }
    if option.driver
        && let Some(buffer) = buffers.iter().find(|b| !b.driver)
    {
        return Err(error(
            IbisPinField::Driver,
            Error::new(format!(
                "pin `{}` has the model `{}` ({}), which does not drive; receive it instead",
                buffer.pin, buffer.model, buffer.model_type
            )),
        ));
    }
    Ok(IbisPinDef {
        option: option.clone(),
        buffers,
        series,
    })
}

/// The series model between the pin of `option` and `pin2`, or the field that is wrong.
fn check_series_pin(
    file: &IbisFile,
    component: &Component,
    option: &IbisPinOption,
    pin2: &String,
) -> Result<Option<String>, (IbisPinField, Error)> {
    if option.model.is_some() {
        return Err((
            IbisPinField::Model,
            Error::new("a series model has no [Model Selector] to choose from"),
        ));
    }
    for (pin, field) in [(&option.pin, IbisPinField::Pin), (pin2, IbisPinField::Pin2)] {
        if component.pin(pin).is_none() {
            let e = LookupError::NoPin {
                component: component.name.clone(),
                pin: pin.clone(),
            };
            return Err((field, explain(file, component, &e)));
        }
    }
    let series =
        check_series(file, component, &option.pin, pin2).map_err(|e| (IbisPinField::Pin, e))?;
    if series.is_none() {
        let e = LookupError::NoSeriesPinMapping {
            component: component.name.clone(),
            pin1: option.pin.clone(),
            pin2: pin2.clone(),
        };
        return Err((IbisPinField::Pin, explain(file, component, &e)));
    }
    Ok(series)
}

enum Checked {
    Lookup(LookupError),
    Simulation(Error),
}

/// The buffer of a pin, simulated at every corner.
fn check_buffer(
    file: &IbisFile,
    component: &Component,
    pin: &str,
    choice: Option<&str>,
) -> Result<BufferDef, Checked> {
    let (p, model) = file
        .buffer_model(component, pin, choice)
        .map_err(Checked::Lookup)?;
    let mut driver = false;
    for corner in CORNERS {
        driver = subcircuit("", model, &Parasitics::of_pin(component, p, corner), corner)
            .map_err(|e| Checked::Simulation(cannot_simulate(pin, model, corner, e)))?
            .is_driver();
    }
    let selector = match &p.model {
        PinModel::Named(name) if file.model_selector(name).is_some() => Some(name.clone()),
        _ => None,
    };
    Ok(BufferDef {
        pin: pin.to_string(),
        signal_name: p.signal_name.clone(),
        model: model.name.clone(),
        model_type: model.model_type.name().to_string(),
        selector,
        driver,
    })
}

/// The name of the series model between the pins, simulated at every corner, if any.
fn check_series(
    file: &IbisFile,
    component: &Component,
    pin1: &str,
    pin2: &str,
) -> Result<Option<String>, Error> {
    let model = file
        .series_model(component, pin1, pin2)
        .map_err(|e| Error::new(e.to_string()))?;
    let Some(model) = model else {
        return Ok(None);
    };
    for corner in CORNERS {
        series_subcircuit("", model, corner)
            .map_err(|e| cannot_simulate(pin1, model, corner, e))?;
    }
    Ok(Some(model.name.clone()))
}

fn cannot_simulate(pin: &str, model: &Model, corner: Corner, error: impl ToString) -> Error {
    Error::new(format!(
        "pin `{pin}`: model `{}` cannot be simulated at the {} corner: {}",
        model.name,
        match corner {
            Corner::Typ => "typ",
            Corner::Min => "min",
            Corner::Max => "max",
        },
        error.to_string()
    ))
}

/// The message of a lookup error, with what the file has instead.
fn explain(file: &IbisFile, component: &Component, error: &LookupError) -> Error {
    let mut message = error.to_string();
    match error {
        LookupError::NoPin { pin, .. } => {
            let by_signal: Vec<String> = component
                .pins
                .iter()
                .filter(|p| p.signal_name.eq_ignore_ascii_case(pin))
                .map(|p| format!("`{}`", p.name))
                .collect();
            if !by_signal.is_empty() {
                let _ = write!(
                    message,
                    "; pins are named by number: the signal `{pin}` is on the pin {}",
                    by_signal.join(", ")
                );
            } else if pin.chars().count() >= 3 {
                // Short pin numbers are all alike.
                let similar = similar_names(pin, component.pins.iter().map(|p| p.name.as_str()));
                if !similar.is_empty() {
                    let _ = write!(message, "; similar pins: {}", similar.join(", "));
                }
            }
        }
        LookupError::Model {
            error: ModelLookupError::NotSelectable { name, .. },
            ..
        } => match file.model_selector(name) {
            Some(selector) => {
                let _ = write!(message, "; the models of [Model Selector] `{name}`:");
                for option in &selector.options {
                    let _ = write!(message, "\n  {}", option.model);
                    if !option.description.is_empty() {
                        let _ = write!(message, "  ({})", option.description);
                    }
                }
            }
            None => {
                let _ = write!(
                    message,
                    "; the pin uses the model `{name}`, which is not a [Model Selector]"
                );
            }
        },
        LookupError::NoDiffPin { .. } => {
            let pairs: Vec<String> = component
                .diff_pins
                .iter()
                .map(|d| format!("{}/{}", d.pin, d.inv_pin))
                .collect();
            if pairs.is_empty() {
                message.push_str("; the component has no [Diff Pin]");
            } else {
                let _ = write!(message, "; the pairs: {}", pairs.join(", "));
            }
        }
        LookupError::NoSeriesPinMapping { .. } => {
            let mappings: Vec<String> = component
                .series_pin_mappings
                .iter()
                .map(|m| format!("{}-{} ({})", m.pin1, m.pin2, m.model))
                .collect();
            if mappings.is_empty() {
                message.push_str("; the component has no [Series Pin Mapping]");
            } else {
                let _ = write!(message, "; the mappings: {}", mappings.join(", "));
            }
        }
        _ => {}
    }
    Error::new(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::fixture_resolver;

    fn pin(name: &str, kind: IbisPinKind, pin: &str, model: Option<&str>) -> IbisPinOption {
        IbisPinOption {
            name: name.into(),
            kind,
            pin: pin.into(),
            model: model.map(Into::into),
            driver: false,
        }
    }

    fn options(component: Option<&str>, pins: Vec<IbisPinOption>) -> IbisPartOptions {
        IbisPartOptions {
            library: "models/ibis_part.ibs".into(),
            component: component.map(Into::into),
            pins,
        }
    }

    fn load(options: &IbisPartOptions) -> Result<IbisPartDef, IbisPartError> {
        load_ibis_part(options, &mut fixture_resolver())
    }

    /// The key and message of the error.
    fn error(options: &IbisPartOptions) -> (IbisPartKey, String) {
        let e = load(options).unwrap_err();
        (e.key, e.error.message)
    }

    fn pin_key(index: usize, field: IbisPinField) -> IbisPartKey {
        IbisPartKey::Pin { index, field }
    }

    #[test]
    fn test_load() {
        let mut resolver = fixture_resolver();
        let part = load_ibis_part(
            &options(
                Some("Chip"),
                vec![
                    pin("tx", IbisPinKind::Single, "3", None),
                    pin("io", IbisPinKind::Single, "4", Some("in_cmos")),
                    pin("io_default", IbisPinKind::Single, "4", None),
                    pin("rx", IbisPinKind::Diff, "2", None),
                    pin("term", IbisPinKind::Series("8".into()), "7", None),
                ],
            ),
            &mut resolver,
        )
        .unwrap();
        let IbisLibrary::File {
            path,
            manufacturer,
            file_rev,
            ..
        } = &part.library
        else {
            panic!("{:?}", part.library);
        };
        assert!(path.ends_with("tests/fixtures/models/ibis_part.ibs"));
        assert!(path.is_absolute());
        assert_eq!(resolver.files, std::slice::from_ref(path));
        assert_eq!(part.component, "Chip");
        assert_eq!(manufacturer.as_deref(), Some("Example Corp."));
        assert_eq!(file_rev.as_deref(), Some("1.2"));
        let models = |i: usize| -> Vec<(&str, &str)> {
            part.pins[i]
                .buffers
                .iter()
                .map(|b| (b.pin.as_str(), b.model.as_str()))
                .collect()
        };
        assert_eq!(models(0), [("3", "out_3s")]);
        assert_eq!(part.pins[0].buffers[0].model_type, "3-state");
        assert_eq!(part.pins[0].buffers[0].signal_name, "TX");
        assert_eq!(models(1), [("4", "in_cmos")]);
        assert_eq!(part.pins[1].buffers[0].selector.as_deref(), Some("io_sel"));
        // The first model of the selector is the default.
        assert_eq!(models(2), [("4", "out_3s")]);
        // A pair given by its inverting pin: the non-inverting pin first, and the termination.
        assert_eq!(models(3), [("1", "in_cmos"), ("2", "in_cmos")]);
        assert_eq!(part.pins[3].series.as_deref(), Some("term"));
        assert!(models(4).is_empty());
        assert_eq!(part.pins[4].series.as_deref(), Some("term"));
    }

    #[test]
    fn test_component() {
        let (key, message) = error(&options(None, vec![]));
        assert_eq!(key, IbisPartKey::Component);
        assert_eq!(
            message,
            "the file has several components; choose one with `component`: Chip, Other"
        );
        let (key, message) = error(&options(Some("chip"), vec![]));
        assert_eq!(key, IbisPartKey::Component);
        assert_eq!(
            message,
            "no [Component] `chip`; the components of the file: Chip, Other; similar names: Chip"
        );
    }

    #[test]
    fn test_library() {
        let mut opts = options(None, vec![]);
        opts.library = "models/none.ibs".into();
        let (key, message) = error(&opts);
        assert_eq!(key, IbisPartKey::Library);
        assert!(message.starts_with("IBIS file not found ("), "{message}");
        assert!(message.contains("deferred("), "{message}");
        opts.library = "models/amp.lib".into();
        let (key, message) = error(&opts);
        assert_eq!(key, IbisPartKey::Library);
        assert!(message.contains("amp.lib: "), "{message}");
    }

    /// A deferred file is checked if it is there, and the part is the same either way.
    #[test]
    fn test_deferred() {
        let resolver = |models: Option<&'static str>| {
            Resolver::new("/crate", move |name| {
                models.filter(|_| name == "MODELS").map(str::to_string)
            })
        };
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/models");
        let load = |models, component: Option<&str>, p: &str| {
            let mut options = options(component, vec![pin("f", IbisPinKind::Single, p, None)]);
            let library = DeferredLibrary::Path("${MODELS}/ibis_part.ibs".into());
            options.library = LibraryRef::Deferred(library);
            load_ibis_part(&options, &mut resolver(models))
        };
        let part = load(None, Some("Chip"), "3").unwrap();
        assert_eq!(part.library.path(), "${MODELS}/ibis_part.ibs");
        assert!(part.pins[0].buffers.is_empty());
        assert_eq!(load(Some(fixtures), Some("Chip"), "3").unwrap(), part);
        assert!(load(None, Some("Chip"), "TX").is_ok());
        let e = load(Some(fixtures), Some("Chip"), "TX").unwrap_err();
        assert_eq!(e.key, pin_key(0, IbisPinField::Pin));
        let e = load(None, None, "3").unwrap_err();
        assert_eq!(e.key, IbisPartKey::Component);
        assert!(e.error.message.contains("add `component: \"...\"`"));
    }

    #[test]
    fn test_pin_errors() {
        let one =
            |kind, p: &str, model| error(&options(Some("Chip"), vec![pin("f", kind, p, model)]));
        assert_eq!(
            one(IbisPinKind::Single, "TX", None),
            (
                pin_key(0, IbisPinField::Pin),
                "component `Chip` has no pin `TX`; pins are named by number: the signal `TX` is on the pin `3`"
                    .into()
            )
        );
        assert_eq!(
            one(IbisPinKind::Single, "5", None),
            (
                pin_key(0, IbisPinField::Pin),
                "pin `5` has no model: it is a POWER pin".into()
            )
        );
        assert_eq!(
            one(IbisPinKind::Single, "4", Some("fast")),
            (
                pin_key(0, IbisPinField::Model),
                "pin `4` has no model: `fast` is not a model of `io_sel`; the models of [Model Selector] `io_sel`:\
                 \n  out_3s  (3-state output)\n  in_cmos  (CMOS input)"
                    .into()
            )
        );
        assert_eq!(
            one(IbisPinKind::Single, "3", Some("in_cmos")).1,
            "pin `3` has no model: `in_cmos` is not a model of `out_3s`; the pin uses the model `out_3s`, which is not a [Model Selector]"
        );
        let (key, message) = one(IbisPinKind::Single, "6", None);
        assert_eq!(key, pin_key(0, IbisPinField::Pin));
        assert!(
            message.starts_with("pin `6`: model `broken` cannot be simulated at the typ corner: "),
            "{message}"
        );
        assert_eq!(
            one(IbisPinKind::Diff, "3", None).1,
            "pin `3` of component `Chip` is not in [Diff Pin]; the pairs: 1/2"
        );
        assert_eq!(
            one(IbisPinKind::Series("1".into()), "7", None),
            (
                pin_key(0, IbisPinField::Pin),
                "component `Chip` has no [Series Pin Mapping] between pins `7` and `1`; the mappings: 2-1 (term), 7-8 (term)"
                    .into()
            )
        );
        assert_eq!(
            one(IbisPinKind::Series("9".into()), "7", None).0,
            pin_key(0, IbisPinField::Pin2)
        );
        assert_eq!(
            one(IbisPinKind::Series("8".into()), "7", Some("term")).0,
            pin_key(0, IbisPinField::Model)
        );
    }
}
