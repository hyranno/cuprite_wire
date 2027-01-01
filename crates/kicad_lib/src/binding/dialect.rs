//! The dialect of a model, and whether ngspice can read its library in it.

use std::path::{Path, PathBuf};

use super::{BindingField, DialectOption, FieldError, fail, library::LibFile};
use crate::{
    sim::ModelMode,
    spice_lib::{Definition, Dialect, DialectHint, LIMIT, defines_limit, same_section},
};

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

/// The dialect of the model, and why it was chosen: from the hints in the sections read and in the
/// definitions `used` (the model and its dependencies), or outside any definition. ngspice
/// translates a definition only when it is used, so the others do not matter.
pub(super) fn choose_dialect(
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
pub(super) fn check_includes(
    libs: &[LibFile],
    dialect: Dialect,
    mode: ModelMode,
) -> Result<(), FieldError> {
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
