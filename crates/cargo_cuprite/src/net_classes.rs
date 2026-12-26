//! The net classes of a KiCad project (`.kicad_pro`), which are given to nets by patterns of their names.

use std::{collections::BTreeSet, path::Path};

use regex::Regex;
use serde_json::Value;

use crate::read_as;

/// The most members of a bus that are looked at one by one.
const MAX_BUS: u32 = 4096;

/// A net class and the pattern of the nets it is for.
#[derive(Debug, PartialEq)]
pub struct Assignment {
    pattern: String,
    class: String,
}

/// Reads the assignments of the project of `board`, beside it. There are none without a project.
pub fn read(board: &Path) -> Result<Vec<Assignment>, String> {
    let path = board.with_extension("kicad_pro");
    if !path.exists() {
        return Ok(Vec::new());
    }
    read_as(&path, parse)
}

fn parse(text: &str) -> Result<Vec<Assignment>, String> {
    let project: Value =
        serde_json::from_str(text).map_err(|e| format!("not a KiCad project: {e}"))?;
    // Missing, or null, in the projects of older versions.
    let patterns = project["net_settings"]["netclass_patterns"].as_array();
    let assignment = |entry: &Value| {
        let text = |key: &str| Some(entry[key].as_str()?.to_string());
        Some(Assignment {
            pattern: text("pattern")?,
            class: text("netclass")?,
        })
    };
    Ok((patterns.into_iter().flatten())
        .filter_map(assignment)
        .collect())
}

/// A warning for each of the `assignments` that is for none of the `nets`.
pub fn unused(assignments: &[Assignment], nets: &BTreeSet<&str>) -> Vec<String> {
    (assignments.iter())
        .filter(|assignment| !matches(&assignment.pattern, nets))
        .map(|Assignment { pattern, class }| {
            format!(
                "the pattern {pattern:?} of the net class {class:?} is for no net of the netlist: its rules \
                 have no effect"
            )
        })
        .collect()
}

/// Whether `pattern` is that of one of the `nets`, or may be. As in KiCad, it is both a regular expression
/// and one with the wildcards `*` and `?`, for the whole name, or a bus, which stands for its members.
fn matches(pattern: &str, nets: &BTreeSet<&str>) -> bool {
    if nets.contains(pattern) {
        return true;
    }
    let is_any = |regex: &Regex| {
        // Not `is_match`: only one end of `a|b` is anchored, and KiCad wants the start.
        (nets.iter()).any(|net| regex.find(net).is_some_and(|found| found.start() == 0))
    };
    let start = if pattern.starts_with('^') { "" } else { "^" };
    let end = if pattern.ends_with('$') { "" } else { "$" };
    match Regex::new(&format!("{start}{pattern}{end}")) {
        Ok(regex) if is_any(&regex) => return true,
        Ok(_) => {}
        // KiCad may know it (`(?!...)`, `\1`); others, such as `*A`, are none for it either.
        Err(_) if pattern.contains("(?") || pattern.contains('\\') => return true,
        Err(_) => {}
    }
    let wildcards = regex::escape(pattern)
        .replace(r"\*", ".*")
        .replace(r"\?", ".");
    if Regex::new(&format!("^{wildcards}$")).is_ok_and(|regex| is_any(&regex)) {
        return true;
    }
    if let Some((prefix, first, last, suffix)) = bus_vector(pattern) {
        return last - first > MAX_BUS
            || (first..=last).any(|n| matches(&format!("{prefix}{n}{suffix}"), nets));
    }
    bus_group(pattern).is_some_and(|members| (members.iter()).any(|member| matches(member, nets)))
}

/// The parts of a bus such as `D[0..7]` or `D[0..7]+`: before the number, the first and the last number, and
/// after it.
fn bus_vector(pattern: &str) -> Option<(&str, u32, u32, &str)> {
    let (prefix, rest) = pattern.split_once('[')?;
    let (range, suffix) = rest.split_once(']')?;
    let (first, last) = range.split_once("..")?;
    let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
    let is_bus = first != last
        && !prefix.contains([' ', ']'])
        && suffix.chars().all(|c| "+-PN}".contains(c));
    is_bus.then(|| (prefix, first.min(last), first.max(last), suffix))
}

/// The members of a bus such as `USB{DP DM}`, whose names do not have the one of the bus. KiCad escapes the
/// `/` in them, so that they are never those of local nets (`/DP`).
fn bus_group(pattern: &str) -> Option<Vec<String>> {
    // `~{`, `^{` and `_{` are markup.
    let (open, _) = (pattern.match_indices('{'))
        .find(|(index, _)| !pattern[..*index].ends_with(['~', '^', '_']))?;
    let members = pattern[open + 1..].strip_suffix('}')?;
    let members = (members.split([' ', ',']))
        .filter(|name| !name.is_empty())
        .map(|name| name.replace('/', "{slash}"));
    (!pattern[..open].contains([' ', '[', ']'])).then(|| members.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse() {
        let text = r#"{"net_settings": {"classes": [], "netclass_assignments": null, "netclass_patterns": [
            {"netclass": "HV", "pattern": "/a/*"}, {"pattern": "no class"}]}}"#;
        let expected = Assignment {
            pattern: "/a/*".into(),
            class: "HV".into(),
        };
        assert_eq!(parse(text), Ok(vec![expected]));
        for text in ["{}", r#"{"net_settings": {"netclass_patterns": null}}"#] {
            assert_eq!(parse(text), Ok(vec![]));
        }
        assert!(parse("(").unwrap_err().starts_with("not a KiCad project"));
    }

    /// Compared with `GetEffectiveNetClass` of KiCad 10 (`doc/dev/verifying.md` section 2), but for `(?!`.
    #[test]
    fn test_matches() {
        let nets = BTreeSet::from([
            "/a/b/X",
            "+3.3V",
            "/~{RESET}",
            "/D3",
            "/D5+",
            "Net-(R1-Pad2)",
            "~{INT}",
            "A7",
        ]);
        for pattern in [
            "/a/b/X",
            "+3.3V",
            "/~{RESET}",
            // Wildcards.
            "*X",
            "/a/*",
            "+?.?V",
            "Net-(R1*",
            // Regular expressions.
            "/a/[bc]/X",
            "^/a/.*$",
            "/a/.+|none",
            // Buses.
            "/D[0..7]",
            "/D[7..0]+",
            "{CLK A[6..7]}",
            "BUS{~{INT},CLK}",
            // Not known here.
            "(?!GND).*Y",
        ] {
            assert!(matches(pattern, &nets), "{pattern}");
        }
        for pattern in [
            "",
            "/a/X",
            // Not the whole name.
            "/a",
            "b/X",
            "X|Y",
            "/a/?/Y",
            "*Y",
            "/D[4..5]",
            "{CLK DATA}",
            "BUS{/a/b/X /D3}",
            "/~{CS}",
            "/A/B/X",
        ] {
            assert!(!matches(pattern, &nets), "{pattern}");
        }
    }

    #[test]
    fn test_unused() {
        let assignment = |pattern: &str| Assignment {
            pattern: pattern.into(),
            class: "HV".into(),
        };
        let assignments = ["/x/*", "/a/*"].map(assignment);
        let warnings = unused(&assignments, &BTreeSet::from(["/a/X"]));
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("the pattern \"/x/*\" of the net class \"HV\" is for no net")
        );
    }
}
