//! The models used by the elements of a SPICE netlist.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::PathBuf,
};

use crate::{
    error::{CircuitError, CircuitErrorKind, CircuitWarning},
    spice::{ModelSource, SpiceDialect},
    trace::Trace,
};

/// The models used by the elements.
#[derive(Default)]
pub(super) struct Models<'a> {
    pub(super) includes: BTreeSet<PathBuf>,
    pub(super) dialects: BTreeSet<(SpiceDialect, bool)>,
    /// Lowercase name -> inline definition.
    pub(super) inline: BTreeMap<String, InlineModel<'a>>,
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
                match self.inline.entry(name.to_ascii_lowercase()) {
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
