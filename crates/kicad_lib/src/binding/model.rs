//! Finding a model in a library, and what it is as a device: its ports and its parameters.

use std::{
    collections::BTreeSet,
    fmt::Write,
    path::{Path, PathBuf},
};

use super::{
    BindingField, FieldError, SUBCKT_DEVICE,
    devices::model_device,
    diagnostics::not_found,
    fail, fail_at,
    library::{LibFile, read_library},
};
use crate::{
    Error,
    resolve::Resolver,
    sim::ModelMode,
    spice_lib::{Definition, DefinitionKind},
};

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
pub(super) fn find_definition(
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

/// What a definition is as a device.
pub(super) struct Model {
    /// `subcircuit NAME` / `model NAME`, for messages.
    pub(super) what: String,
    pub(super) device: char,
    /// The ports of the `.subckt`, or the terminals of the device.
    pub(super) ports: Vec<String>,
    pub(super) model_type: Option<String>,
    pub(super) sim_device: &'static str,
    /// The parameters of the `.subckt` with their defaults; `None` if the library was not read.
    pub(super) defaults: Option<Vec<(String, String)>>,
}

pub(super) fn model_of(found: &Definition) -> Result<Model, FieldError> {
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

/// An error if the device given for the model (`Sim.Device`) is not its device.
pub(super) fn check_device(
    given: Option<&str>,
    model: &Model,
    mode: ModelMode,
) -> Result<(), FieldError> {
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

/// An error if the definition or one it uses is encrypted.
pub(super) fn check_encrypted(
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

/// The arguments of the element: the name of the model and the parameters of the `.subckt`, which
/// are those of its line, in `more` (or `m`, if there are any), or any if it was not read.
pub(super) fn instance_args(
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
