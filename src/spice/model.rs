//! The `.model` of an element, and the copies of it with other parameters
//! ([`PartExt::with_model_params`](crate::parts::PartExt::with_model_params)).
//!
//! A part shares its `.model` with the others that name it, and that of a library is in a file, so a parameter is
//! changed in a copy with a name of its own, which the element then names.

use std::path::PathBuf;

use cuprite_wire_kicad_lib::{
    binding::library_definition,
    resolve::Resolver,
    spice_lib::{DefinitionKind, ModelStatement, SpiceLib, instance_args},
};

use crate::{
    error::CircuitErrorKind,
    spice::{ModelSource, SpiceDialect, SpiceElement, SpicePartInfo, variation::Parameter},
};

/// The words of the arguments `args` of an element of `device` that may name its `.model`, with their
/// indices among the words of `args`.
fn model_words(device: char, args: &str) -> impl Iterator<Item = (usize, &str)> {
    let words = match device {
        'X' | 'V' | 'I' | 'B' | 'E' | 'F' | 'G' | 'H' | 'K' => 0,
        // `1k rmod`
        'R' | 'C' | 'L' => usize::MAX,
        _ => 1,
    };
    (args.split_whitespace().enumerate())
        .take(words)
        .filter(|(_, word)| !word.contains('='))
}

/// The `.model` that an element of `device` with the arguments `args` names, and the index of its name among the
/// words of `args`. `find` gives the definitions written into the deck by name.
pub(crate) fn written_model<'a>(
    device: char,
    args: &str,
    find: impl Fn(&str) -> Option<&'a str>,
) -> Option<(usize, ModelStatement)> {
    model_words(device, args).find_map(|(word, name)| {
        let lib = SpiceLib::parse(find(name)?).ok()?;
        let definition = lib.find_model(name, None)?;
        Some((word, ModelStatement::parse(&definition.text)?))
    })
}

/// `args` with the word at `index` replaced by `word`.
pub(crate) fn with_word(args: &str, index: usize, word: &str) -> String {
    let mut words: Vec<&str> = args.split_whitespace().collect();
    words[index] = word;
    words.join(" ")
}

/// A name for the model `statement`, a copy of `original`: the same for the same text, so that parts
/// with the same parameters share it. `attempt` gives another one.
pub(crate) fn copy_name(original: &str, statement: &ModelStatement, attempt: u8) -> String {
    let text = statement.with_name(original);
    // FNV-1a, which stays the same in every version of Rust, for the snapshots of netlists.
    let hash = (text.text().bytes().chain((attempt > 0).then_some(attempt)))
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
    format!("{original}_{hash:08x}")
}

/// Whether `args` set the parameter `name`, in any form (`a = 1` too).
pub(crate) fn sets_param(args: &str, name: &str) -> bool {
    instance_args(args)
        .is_some_and(|(_, params)| params.iter().any(|param| param.eq_ignore_ascii_case(name)))
}

/// A `.model` found for an element.
pub(crate) struct Found {
    /// The index of its name among the words of the arguments.
    pub(crate) word: usize,
    /// Its name in the arguments.
    name: String,
    pub(crate) statement: ModelStatement,
    dialect: SpiceDialect,
    /// It is in an included library, which is not in the deck.
    included: bool,
}

impl Found {
    /// The dialect of `copy`, a copy of the model written into the deck. The mode of an inline model applies
    /// to the whole deck, so it is that of the library only if the copy needs it.
    pub(crate) fn dialect_of_copy(&self, copy: &ModelStatement) -> SpiceDialect {
        if copy.needs_dialect() {
            self.dialect
        } else {
            SpiceDialect::Ngspice
        }
    }
}

/// Finds the `.model` that an element of `device` with the arguments `args` names in `models`, reading the
/// libraries. `None` for an element that needs none.
pub(crate) fn find_model(
    device: char,
    args: &str,
    models: &[ModelSource],
) -> Result<Option<Found>, String> {
    let mut resolver = Resolver::new(PathBuf::new(), |name| std::env::var(name).ok());
    let mut reason = None;
    for (word, name) in model_words(device, args) {
        for source in models {
            let definition = match source {
                ModelSource::Inline { text, .. } => {
                    let lib = SpiceLib::parse(text).map_err(|e| e.message)?;
                    (lib.find_model(name, None)
                        .or_else(|| lib.find_subckt(name, None)))
                    .cloned()
                }
                ModelSource::Include { path, .. } => {
                    match library_definition(path, name, &mut resolver) {
                        Ok(definition) => Some(definition),
                        Err(error) => {
                            reason = Some(error.message);
                            None
                        }
                    }
                }
            };
            let Some(definition) = definition else {
                continue;
            };
            let statement = match definition.kind {
                DefinitionKind::Model { .. } => ModelStatement::parse(&definition.text),
                _ => None,
            };
            let Some(statement) = statement else {
                // Another source may have a `.model` of the same name.
                reason = Some(format!("{name} is not a `.model`"));
                continue;
            };
            return Ok(Some(Found {
                word,
                name: name.to_string(),
                statement,
                dialect: source.dialect(),
                included: matches!(source, ModelSource::Include { .. }),
            }));
        }
    }
    if matches!(device, 'R' | 'C' | 'L') {
        return Ok(None);
    }
    match model_words(device, args).next() {
        None => Ok(None),
        Some((_, name)) => Err(reason.unwrap_or_else(|| {
            format!("the part has no definition of its model {name:?} (`SpiceElement::with_model`)")
        })),
    }
}

impl SpiceElement {
    /// The definition of its `.model` in its models written into the deck.
    pub(crate) fn written_model(&self) -> Option<ModelStatement> {
        let (_, statement) = written_model(self.device, &self.args, |name| {
            self.models.iter().find_map(|model| match model {
                ModelSource::Inline {
                    name: own, text, ..
                } if own.eq_ignore_ascii_case(name) => (SpiceLib::parse(text).ok()?)
                    .find_model(name, None)
                    .map(|_| text.as_str()),
                _ => None,
            })
        })?;
        Some(statement)
    }

    /// Replaces its model `found` by a copy with [`SpiceElement::model_params`].
    fn copy_model(&mut self, found: Found) {
        let mut statement = found.statement.clone();
        for (name, value) in std::mem::take(&mut self.model_params) {
            statement = statement.with_param(&name, &value);
        }
        let dialect = found.dialect_of_copy(&statement);
        let name = copy_name(&found.name, &statement, 0);
        self.args = with_word(&self.args, found.word, &name);
        // The original stays: its library may define the `.param`s of the copy.
        let copy = ModelSource::inline(&name, statement.with_name(&name).text());
        self.models.push(copy.with_dialect(dialect));
        self.original_model = Some(found.name);
    }
}

/// Gives the elements of `info`, of the part `ref_name`, copies of their `.model`s with their
/// [`SpiceElement::model_params`], and of those in libraries that have a parameter with a tolerance.
pub(crate) fn resolve(info: &mut SpicePartInfo, ref_name: &str) -> Vec<CircuitErrorKind> {
    let SpicePartInfo::Elements {
        elements,
        tolerances,
        ..
    } = info
    else {
        return Vec::new();
    };
    let mut problems = Vec::new();
    let asked = elements.iter().any(|e| !e.model_params.is_empty());
    let mut copied = false;
    for element in elements {
        let names = |params: &[(String, String)]| {
            let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
            names.join(", ")
        };
        if !element.model_params.is_empty() {
            let params = names(&element.model_params);
            let found = if element.device == 'X' {
                let name = instance_args(&element.args).map_or_else(String::new, |(name, _)| name);
                Err(format!(
                    "it is simulated by the subcircuit {name}, not by a `.model` (set a parameter of the \
                     subcircuit with `PartExt::with_spice_params`)"
                ))
            } else {
                find_model(element.device, &element.args, &element.models)
            };
            match found {
                Ok(Some(found)) => {
                    element.copy_model(found);
                    copied = true;
                }
                Ok(None) => {}
                Err(reason) => problems.push(CircuitErrorKind::InvalidModelParams {
                    ref_name: ref_name.to_string(),
                    reason: format!("the model parameters {params} cannot be set: {reason}"),
                }),
            }
            continue;
        }
        let toleranced = tolerances
            .iter()
            .find_map(|(parameter, _)| match parameter {
                Parameter::Named(name) if !sets_param(&element.args, name) => Some(name),
                _ => None,
            });
        // Without a library, the model is in the deck, or the parameter is reported as missing.
        let includes = |model: &ModelSource| matches!(model, ModelSource::Include { .. });
        let Some(name) = toleranced.filter(|_| element.models.iter().any(includes)) else {
            continue;
        };
        match find_model(element.device, &element.args, &element.models) {
            Ok(Some(found)) if found.included => element.copy_model(found),
            Ok(_) => {}
            Err(reason) => problems.push(CircuitErrorKind::InvalidTolerance {
                ref_name: ref_name.to_string(),
                reason: format!(
                    "the element does not set the parameter {name:?} to vary, and its `.model` cannot \
                     be read: {reason}"
                ),
            }),
        }
    }
    if asked && !copied && problems.is_empty() {
        problems.push(CircuitErrorKind::InvalidModelParams {
            ref_name: ref_name.to_string(),
            reason: "model parameters are set, but none of its SPICE elements has a `.model`"
                .to_string(),
        });
    }
    problems.dedup();
    problems
}
