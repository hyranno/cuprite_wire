//! The files that the XSPICE code models of a library read.

use std::path::{Path, PathBuf};

use super::{BindingField, FieldError, fail};
use crate::{
    resolve::Resolver,
    sim::ModelMode,
    spice_lib::{Definition, FileRef, file_refs, spice_path},
};

/// A file named by a code model, resolved.
pub(super) struct ModelFile {
    reference: FileRef,
    /// The definition it is in.
    definition: String,
    /// Absolute: relative paths are relative to the library file the definition is in.
    path: PathBuf,
}

/// The files named by the code models of the definitions (`d_state`'s `state_file`, ...), for
/// each definition. They must exist, and are tracked for rebuilds.
pub(super) fn model_files(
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
pub(super) fn check_relative_files(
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
pub(super) fn with_absolute_files(text: &str, files: &[ModelFile]) -> String {
    let mut text = text.to_string();
    for file in files.iter().rev() {
        let path = spice_path(&file.path);
        text.replace_range(file.reference.range.clone(), &format!("\"{path}\""));
    }
    text
}
