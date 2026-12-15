//! The check of the references between the Markdown documents.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Links to the files and the directories of the repository on GitHub, which the READMEs of the
/// crates use for crates.io, and the guides for the examples.
const REPOSITORY: [&str; 2] = [
    "https://github.com/hyranno/cuprite_wire/blob/main/",
    "https://github.com/hyranno/cuprite_wire/tree/main/",
];

/// The headings of a document: the anchor GitHub gives each, with the text.
type Headings = HashMap<String, String>;

/// Checks the links of the Markdown documents in the repository at `root`: the files and the
/// anchors exist, `[..](x.md#anchor) section 2` points at section 2, and the documents under `doc/`
/// refer to each other with links. The guides (`doc/` without `doc/dev/`) refer to the examples with
/// links to GitHub: they are in the package of the crate, which does not contain the examples.
pub fn check(root: &Path) -> Result<(), String> {
    let mut files = Vec::new();
    markdown_files(root, false, &mut files)?;
    for dir in ["doc", "crates", "examples"] {
        markdown_files(&root.join(dir), true, &mut files)?;
    }
    let mut documents = BTreeMap::new();
    for file in files {
        let text = fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        let path = file.strip_prefix(root).unwrap_or(&file).to_path_buf();
        documents.insert(path, without_code_blocks(&text));
    }
    let problems = problems(&documents, |path| root.join(path).exists());
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "wrong references in the documents:\n{}",
            problems.join("\n")
        ))
    }
}

/// Adds the Markdown files in `dir` to `files`.
fn markdown_files(dir: &Path, recursive: bool, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let error = |error| format!("cannot read {}: {error}", dir.display());
    for entry in fs::read_dir(dir).map_err(error)? {
        let path = entry.map_err(error)?.path();
        if path.is_dir() {
            if recursive {
                markdown_files(&path, true, files)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
    }
    Ok(())
}

/// `text` with the lines of fenced code blocks empty, so that the line numbers stay.
fn without_code_blocks(text: &str) -> String {
    let mut in_block = false;
    let mut out = String::new();
    for line in text.lines() {
        let is_fence = line.trim_start().starts_with("```");
        if !is_fence && !in_block {
            out.push_str(line);
        }
        in_block ^= is_fence;
        out.push('\n');
    }
    out
}

fn headings(text: &str) -> Headings {
    let mut headings = Headings::new();
    for line in text.lines() {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let title = title.trim();
        let anchor: String = title
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        // GitHub numbers the anchors of headings with the same text.
        let mut unique = anchor.clone();
        let mut n = 0;
        while headings.contains_key(&unique) {
            n += 1;
            unique = format!("{anchor}-{n}");
        }
        headings.insert(unique, title.to_string());
    }
    headings
}

/// The wrong references in `documents` (path from the root of the repository, text without code
/// blocks), each with its place.
fn problems(documents: &BTreeMap<PathBuf, String>, exists: impl Fn(&Path) -> bool) -> Vec<String> {
    let headings: HashMap<&Path, Headings> = documents
        .iter()
        .map(|(path, text)| (path.as_path(), headings(text)))
        .collect();
    let mut problems = Vec::new();
    for (path, text) in documents {
        let mut report = |offset: usize, message: String| {
            let line = text[..offset].matches('\n').count() + 1;
            problems.push(format!("  {}:{line}: {message}", path.display()));
        };
        let is_guide = path.starts_with("doc") && !path.starts_with("doc/dev");
        for (start, _) in text.match_indices("](") {
            let rest = &text[start + 2..];
            let Some((target, after)) = rest.split_once(')') else {
                continue;
            };
            let on_github = REPOSITORY.iter().find_map(|url| target.strip_prefix(url));
            let (base, link) = match on_github {
                Some(link) => (Path::new(""), link),
                None if target.contains("://") || target.contains(char::is_whitespace) => continue,
                None => (path.parent().unwrap_or(Path::new("")), target),
            };
            let (file, anchor) = link.split_once('#').unwrap_or((link, ""));
            let file = if file.is_empty() {
                path.clone()
            } else {
                normalized(&base.join(file))
            };
            if !exists(&file) {
                report(start, format!("`{target}` does not exist"));
                continue;
            }
            if is_guide && on_github.is_none() && file.starts_with("examples") {
                report(start, format!("link to `{target}` on GitHub"));
                continue;
            }
            let Some(headings) = headings.get(file.as_path()) else {
                continue;
            };
            let heading = headings.get(anchor);
            if !anchor.is_empty() && heading.is_none() {
                report(start, format!("`{target}`: no heading has this anchor"));
                continue;
            }
            if let Some(section) = section_number(after)
                && !heading.is_some_and(|heading| is_section(heading, section))
            {
                report(
                    start,
                    format!("`{target}` does not point at section {section}"),
                );
            }
        }
        if is_guide {
            for (start, _) in text.match_indices("`examples/") {
                let name = text[start + 1..].split('`').next().unwrap_or_default();
                if !text[..start].ends_with('[') {
                    report(start, format!("write `{name}` as a link to GitHub"));
                }
            }
        }
        if path.starts_with("doc") {
            for (start, _) in text.match_indices("`doc/") {
                let name = text[start + 1..].split('`').next().unwrap_or_default();
                if name.ends_with(".md") && !text[..start].ends_with('[') {
                    report(start, format!("write the reference to `{name}` as a link"));
                }
            }
        }
    }
    problems
}

/// `path` without `..` components.
fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            component => out.push(component),
        }
    }
    out
}

/// The number in ` section 2.1` at the start of `text`, the text after a link.
fn section_number(text: &str) -> Option<&str> {
    let number = text.trim_start().strip_prefix("section")?;
    let number = number.strip_prefix(char::is_whitespace)?;
    let end = number
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(number.len());
    Some(number[..end].trim_end_matches('.')).filter(|number| !number.is_empty())
}

/// Whether `heading` is that of the section `number`: `2. Title` or `2.1 Title`.
fn is_section(heading: &str, number: &str) -> bool {
    let first = heading.split(' ').next().unwrap_or_default();
    first.trim_end_matches('.') == number
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The problems of `doc/a.md` with `text`, next to `doc/dev/b.md` with two sections.
    fn problems_of(text: &str) -> Vec<String> {
        let b = "# B\n\n## 1. The `x` part\n\n### 1.1 More\n";
        let documents = BTreeMap::from([
            (PathBuf::from("doc/a.md"), without_code_blocks(text)),
            (PathBuf::from("doc/dev/b.md"), b.to_string()),
            (PathBuf::from("examples/c.md"), String::new()),
        ]);
        problems(&documents, |path| documents.contains_key(path))
    }

    #[test]
    fn correct_references() {
        let text = "\
# A

[`b.md`](dev/b.md), [`b.md`](dev/b.md#1-the-x-part) section 1, [`b.md`](dev/b.md#11-more)
section 1.1. [b](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/b.md#b), [a](#a),
[`examples/c.md`](https://github.com/hyranno/cuprite_wire/tree/main/examples/c.md),
[`doc/dev/b.md`](../doc/dev/b.md) sections 1 to 2, [x](https://example.com/none.md#none).

```rust
// `doc/dev/b.md`, [x](none.md)
```
";
        assert_eq!(problems_of(text), Vec::<String>::new());
    }

    #[test]
    fn wrong_references() {
        let cases = [
            ("[b](b.md)", "`b.md` does not exist"),
            ("[b](dev/b.md#2-none)", "no heading has this anchor"),
            (
                "[b](dev/b.md#1-the-x-part)\nsection 1.1.",
                "does not point at section 1.1",
            ),
            ("[b](dev/b.md) section 1", "does not point at section 1"),
            ("see `doc/dev/b.md`", "as a link"),
            ("see `examples/c.md`", "as a link to GitHub"),
            ("[c](../examples/c.md)", "on GitHub"),
            (
                "[c](https://github.com/hyranno/cuprite_wire/tree/main/examples/d)",
                "does not exist",
            ),
        ];
        for (text, message) in cases {
            let problems = problems_of(&format!("# A\n\n{text}\n"));
            let [problem] = problems.as_slice() else {
                panic!("{text}: {problems:?}");
            };
            assert!(problem.starts_with("  doc/a.md:3: "), "{problem}");
            assert!(problem.contains(message), "{problem}");
        }
    }
}
