//! The models used by the elements of a SPICE netlist.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::PathBuf,
};

use cuprite_wire_kicad_lib::spice_lib::SpiceLib;

use crate::{
    error::{CircuitError, CircuitErrorKind, CircuitWarning},
    spice::{ModelSource, SpiceDialect},
    trace::Trace,
};

/// The name of an inline definition in lowercase, and whether it is a `.model`: ngspice takes a `.model` and a
/// `.subckt` of the same name.
pub(super) type ModelKey = (String, bool);

/// The key of the inline definition `text` with the name `name`.
fn key(name: &str, text: &str) -> ModelKey {
    let is_model = SpiceLib::parse(text).is_ok_and(|lib| {
        lib.find_model(name, None).is_some() && lib.find_subckt(name, None).is_none()
    });
    (name.to_ascii_lowercase(), is_model)
}

/// The text of the inline definition in `models` that has the `.model` named `name`.
pub(super) fn text_of_model<'a>(
    models: &'a BTreeMap<ModelKey, String>,
    name: &str,
) -> Option<&'a str> {
    let name = name.to_ascii_lowercase();
    let model = models.get(&(name.clone(), true));
    model
        .or_else(|| models.get(&(name, false)))
        .map(String::as_str)
}

/// The models used by the elements.
#[derive(Default)]
pub(super) struct Models<'a> {
    pub(super) includes: BTreeSet<PathBuf>,
    pub(super) dialects: BTreeSet<(SpiceDialect, bool)>,
    pub(super) inline: BTreeMap<ModelKey, InlineModel<'a>>,
    /// Lowercase name of an included model -> its elements with a floating node `GND`.
    pub(super) floating_gnd: BTreeMap<String, CircuitWarning>,
}

pub(super) struct InlineModel<'a> {
    pub(super) name: String,
    pub(super) text: String,
    /// The trace of the first component using it.
    pub(super) trace: &'a Trace,
}

impl<'a> Models<'a> {
    /// Adds a model used by the component at `trace`. Reports an inline model defined
    /// differently by another component.
    pub(super) fn add(
        &mut self,
        model: &ModelSource,
        trace: &'a Trace,
        errors: &mut Vec<CircuitError>,
    ) {
        self.dialects
            .insert((model.dialect(), matches!(model, ModelSource::Inline { .. })));
        match model {
            ModelSource::Include { path, .. } => {
                self.includes.insert(path.clone());
            }
            ModelSource::Inline { name, text, .. } => {
                let text = text.trim_end().to_string();
                match self.inline.entry(key(name, &text)) {
                    Entry::Vacant(entry) => {
                        entry.insert(InlineModel {
                            name: name.clone(),
                            text,
                            trace,
                        });
                    }
                    Entry::Occupied(entry) if entry.get().text != text => {
                        errors.push(
                            CircuitError::new(
                                CircuitErrorKind::SpiceModelConflict { name: name.clone() },
                                trace.clone(),
                            )
                            .with_note(
                                "first defined by the part instantiated here",
                                entry.get().trace.clone(),
                            ),
                        );
                    }
                    Entry::Occupied(_) => {}
                }
            }
        }
    }
}
