//! Reading a SPICE library with the files it includes, and the definitions a model uses.

use std::{
    collections::BTreeSet,
    mem::discriminant,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    Error,
    deferred::ExternalLibrary,
    resolve::Resolver,
    spice_lib::{Definition, DefinitionKind, SpiceLib, strip_comment},
};

/// A library file, the section that is read (`None`: outside the sections) and its path.
pub(super) type LibFile = (Arc<SpiceLib>, Option<String>, PathBuf);

/// The most files a library may read with its includes, to stop include loops through paths that
/// keep growing (`.include sub/self.lib` with `sub` a link to `.`).
pub(super) const MAX_LIBRARY_FILES: usize = 256;

/// Reads a library and the files it includes, each with the section that is read. Those of an
/// `external` library must be declared.
pub(super) fn read_library(
    path: &Path,
    external: Option<&ExternalLibrary>,
    resolver: &mut Resolver,
) -> Result<Vec<LibFile>, Error> {
    let mut libs = Vec::new();
    let mut queue = vec![(path.to_path_buf(), None::<String>)];
    let mut seen = BTreeSet::new();
    while let Some((file, section)) = queue.pop() {
        let key = (
            file.clone(),
            section.as_ref().map(|s| s.to_ascii_lowercase()),
        );
        if !seen.insert(key) {
            continue;
        }
        if seen.len() > MAX_LIBRARY_FILES {
            return Err(Error::new(format!(
                "{} includes more than {MAX_LIBRARY_FILES} files; do the includes loop?",
                path.display()
            )));
        }
        if let Some(external) = external {
            external.check_declared(&file, path)?;
        }
        let lib = resolver.spice_lib(&file)?;
        if let Some(section) = &section
            && !lib.sections.iter().any(|s| s.eq_ignore_ascii_case(section))
        {
            return Err(Error::new(format!(
                "{} has no section {section:?}",
                file.display()
            )));
        }
        let dir = file.parent().map(PathBuf::from).unwrap_or_default();
        // Relative paths are relative to the including file, as in ngspice.
        let mut includes: Vec<_> = lib
            .includes(section.as_deref())
            .map(|include| (dir.join(&include.path), include.section.clone()))
            .collect();
        includes.reverse();
        queue.extend(includes);
        libs.push((lib, section, file));
    }
    Ok(libs)
}

/// Whether two definitions are of one kind, such as two `.model`s, and have the same name.
fn is_same(a: &Definition, b: &Definition) -> bool {
    discriminant(&a.kind) == discriminant(&b.kind) && a.name.eq_ignore_ascii_case(&b.name)
}

/// The definition (in `file`) and the top-level definitions (also `.param` / `.func`) it refers
/// to by name, each with the file it is in. A name may be that of a `.model` and of a `.subckt`: which one is
/// meant is not known, so both are returned. Of several definitions of one kind, it is the one that ngspice
/// 44.2 uses if they are in one file: the first `.model` and `.subckt`, and the last `.param` and `.func`.
pub(super) fn dependencies(
    definition: &Definition,
    file: &Path,
    libs: &[LibFile],
) -> Vec<(Definition, PathBuf)> {
    let find_all = |name: &str| {
        let mut found: Vec<(&Definition, &Path)> = Vec::new();
        for (lib, section, path) in libs {
            for definition in lib.named(name, section.as_deref()) {
                let last_counts = matches!(
                    definition.kind,
                    DefinitionKind::Param | DefinitionKind::Func
                );
                match found.iter_mut().find(|(d, _)| is_same(d, definition)) {
                    None => found.push((definition, path)),
                    Some(known) if last_counts && known.1 == path => known.0 = definition,
                    Some(_) => {}
                }
            }
        }
        found
    };
    let mut out: Vec<(Definition, PathBuf)> = Vec::new();
    let mut pending = vec![(definition.clone(), file.to_path_buf())];
    while let Some((def, path)) = pending.pop() {
        if out.iter().any(|(d, _)| is_same(d, &def)) {
            continue;
        }
        for token in referenced_names(&def.text) {
            let referenced = find_all(token).into_iter();
            pending.extend(referenced.map(|(d, path)| (d.clone(), path.to_path_buf())));
        }
        out.push((def, path));
    }
    out
}

/// An error if a copy of `definitions`, the [`dependencies`] of a model, may not be what ngspice would use from the
/// library: which one of two definitions in different files it uses depends on the places of the `.include`s.
pub(super) fn check_copied(
    definitions: &[(Definition, PathBuf)],
    libs: &[LibFile],
) -> Result<(), Error> {
    for (definition, file) in definitions {
        let other = libs.iter().find(|(lib, section, path)| {
            path != file
                && (lib.named(&definition.name, section.as_deref()))
                    .any(|other| is_same(other, definition) && other.text != definition.text)
        });
        if let Some((_, _, other)) = other {
            return Err(Error::new(format!(
                "{} is defined differently in {} and {}, so it cannot be copied; use `sim_model: include`",
                definition.name,
                file.display(),
                other.display(),
            )));
        }
    }
    Ok(())
}

/// Names that a definition may refer to: the words of its text after the keyword and its own name.
/// Names may contain characters that are also operators (`IN+`, `CORE/NS`), so a word is returned as
/// it is, split at the operators but `+` and `-`, and split at those too.
pub(super) fn referenced_names(text: &str) -> impl Iterator<Item = &str> {
    fn parts<'a>(
        word: &'a str,
        separators: &'static [char],
    ) -> impl Iterator<Item = &'a str> + use<'a> {
        let split = word.contains(separators);
        std::iter::once(word)
            .chain(split.then(|| word.split(separators)).into_iter().flatten())
            .filter(|part| !part.is_empty())
    }
    text.lines()
        .filter(|line| !line.trim_start().starts_with('*'))
        .map(strip_comment)
        .flat_map(|line| line.split(|c: char| c.is_whitespace() || "(),={}'\"".contains(c)))
        .filter(|word| !word.is_empty())
        .skip(2)
        .flat_map(|word| {
            parts(
                word,
                &['*', '/', '<', '>', '&', '|', '?', ':', '!', '^', ';'],
            )
        })
        .flat_map(|word| parts(word, &['+', '-']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_referenced_names_skip_comments() {
        let names: Vec<&str> =
            referenced_names(".subckt s a b\nx1 a b inner ; other\n* third\n+ $ fourth\n.ends")
                .collect();
        assert!(names.contains(&"inner"), "{names:?}");
        for comment in ["other", "third", "fourth"] {
            assert!(!names.contains(&comment), "{names:?}");
        }
    }

    #[test]
    fn test_referenced_names_with_operators() {
        // A name may have characters that are operators in an expression.
        let names: Vec<&str> =
            referenced_names(".subckt TOP/NS a b\nX1 a b CORE/NS k={g*VREF}\nD1 a b D:1-X\n.ends")
                .collect();
        for name in ["CORE/NS", "CORE", "g", "VREF", "D:1-X"] {
            assert!(names.contains(&name), "{name} in {names:?}");
        }
        // Not its own name, nor a part of it.
        for name in ["TOP/NS", "TOP", ".subckt"] {
            assert!(!names.contains(&name), "{name} in {names:?}");
        }
        let names: Vec<&str> = referenced_names(".func lim(x) {min(x,VMAX)}").collect();
        assert_eq!(names, ["x", "min", "x", "VMAX"]);
    }
}
