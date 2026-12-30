//! The net classes of a KiCad project (`.kicad_pro`), which are given to nets by patterns of their names.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use regex::Regex;
use serde_json::{Value, json};

use crate::read_as;

/// The class every net has, whose rules are used where its other classes have none.
pub const DEFAULT: &str = "Default";

/// The most members of a bus that are looked at one by one.
const MAX_BUS: u32 = 4096;

/// A net class and the pattern of the nets it is for.
#[derive(Debug, PartialEq)]
pub struct Assignment {
    pattern: String,
    class: String,
}

/// The net classes of a project.
#[derive(Debug, Default, PartialEq)]
pub struct Project {
    /// The names of the classes.
    classes: BTreeSet<String>,
    assignments: Vec<Assignment>,
    /// The classes given to nets by name, not by a pattern: a KiCad schematic writes them for its net class
    /// directives.
    by_name: BTreeMap<String, Vec<String>>,
}

/// Reads the project of `board`, beside it, if there is one.
pub fn read(board: &Path) -> Result<Option<Project>, String> {
    let path = board.with_extension("kicad_pro");
    (path.exists()).then(|| read_as(&path, parse)).transpose()
}

fn parse(text: &str) -> Result<Project, String> {
    let project: Value =
        serde_json::from_str(text).map_err(|e| format!("not a KiCad project: {e}"))?;
    let settings = &project["net_settings"];
    // Each is missing, or null, in the projects of some versions.
    let classes = settings["classes"].as_array();
    let patterns = settings["netclass_patterns"].as_array();
    let by_name = settings["netclass_assignments"].as_object();
    let assignment = |entry: &Value| {
        let text = |key: &str| Some(entry[key].as_str()?.to_string());
        Some(Assignment {
            pattern: text("pattern")?,
            class: text("netclass")?,
        })
    };
    // A list, or a text in the projects of older versions.
    let names = |value: &Value| -> Vec<String> {
        let list = value.as_array().map_or(std::slice::from_ref(value), |v| v);
        (list.iter().filter_map(Value::as_str))
            .map(String::from)
            .collect()
    };
    Ok(Project {
        classes: (classes.into_iter().flatten())
            .filter_map(|class| Some(class["name"].as_str()?.to_string()))
            .collect(),
        assignments: (patterns.into_iter().flatten())
            .filter_map(assignment)
            .collect(),
        by_name: (by_name.into_iter().flatten())
            .map(|(net, classes)| (net.clone(), names(classes)))
            .collect(),
    })
}

/// The warnings about `project`, whose netlist has the `nets`, and gives those of `net_classes` classes.
pub fn check(
    project: &Project,
    nets: &BTreeSet<&str>,
    net_classes: &[(String, Vec<String>)],
) -> Vec<String> {
    let mut warnings = unused(&project.assignments, nets);
    let given: BTreeSet<&String> = net_classes
        .iter()
        .flat_map(|(_, classes)| classes)
        .collect();
    warnings.extend(
        (given
            .into_iter()
            .filter(|class| !project.classes.contains(*class)))
        .map(|class| {
            format!("the project has no net class {class:?}, which the netlist gives to nets")
        }),
    );
    for (net, classes) in net_classes {
        warnings.extend(differences(project, net, classes));
    }
    warnings
}

/// A warning for each class that only one of the netlist, which gives `net` the `classes`, and `project` gives
/// it. As in KiCad, a net has the classes of all the patterns that match it, not only of the first.
fn differences(project: &Project, net: &str, classes: &[String]) -> Vec<String> {
    let mut in_project: BTreeSet<&str> = (project.by_name.get(net).into_iter().flatten())
        .map(String::as_str)
        .collect();
    let mut maybe = BTreeSet::new();
    for Assignment { pattern, class } in &project.assignments {
        match matches(pattern, &BTreeSet::from([net])) {
            Match::Yes => _ = in_project.insert(class),
            Match::Maybe => _ = maybe.insert(class.as_str()),
            Match::No => {}
        }
    }
    let missing = (classes.iter().map(String::as_str))
        .filter(|class| !in_project.contains(class) && !maybe.contains(class))
        .map(|class| {
            let pattern = json!({"netclass": class, "pattern": net});
            format!(
                "the net {net:?} has the net class {class:?} in the netlist, but not in the project: its rules \
                 have no effect on the net. Add the pattern {pattern}"
            )
        });
    let other = (in_project.iter())
        .filter(|class| **class != DEFAULT && !classes.iter().any(|c| c == *class))
        .map(|class| {
            format!(
                "the net {net:?} has the net class {class:?} in the project, but not in the netlist, which \
                 gives it {}",
                classes.join(", ")
            )
        });
    missing.chain(other).collect()
}

/// A warning for each of the `assignments` that is for none of the `nets`.
fn unused(assignments: &[Assignment], nets: &BTreeSet<&str>) -> Vec<String> {
    (assignments.iter())
        .filter(|assignment| matches(&assignment.pattern, nets) == Match::No)
        .map(|Assignment { pattern, class }| {
            format!(
                "the pattern {pattern:?} of the net class {class:?} is for no net of the netlist: its rules \
                 have no effect"
            )
        })
        .collect()
}

/// Whether a pattern is that of a net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    No,
    /// KiCad may know it; this program cannot tell.
    Maybe,
    Yes,
}

/// Whether `pattern` is that of one of the `nets`. As in KiCad, it is both a regular expression
/// and one with the wildcards `*` and `?`, for the whole name, or a bus, which stands for its members.
fn matches(pattern: &str, nets: &BTreeSet<&str>) -> Match {
    if nets.contains(pattern) {
        return Match::Yes;
    }
    let is_any = |regex: &Regex| {
        // Not `is_match`: only one end of `a|b` is anchored, and KiCad wants the start.
        (nets.iter()).any(|net| regex.find(net).is_some_and(|found| found.start() == 0))
    };
    let start = if pattern.starts_with('^') { "" } else { "^" };
    let end = if pattern.ends_with('$') { "" } else { "$" };
    match Regex::new(&format!("{start}{pattern}{end}")) {
        Ok(regex) if is_any(&regex) => return Match::Yes,
        Ok(_) => {}
        // KiCad may know it (`(?!...)`, `\1`); others, such as `*A`, are none for it either.
        Err(_) if pattern.contains("(?") || pattern.contains('\\') => return Match::Maybe,
        Err(_) => {}
    }
    let wildcards = regex::escape(pattern)
        .replace(r"\*", ".*")
        .replace(r"\?", ".");
    if Regex::new(&format!("^{wildcards}$")).is_ok_and(|regex| is_any(&regex)) {
        return Match::Yes;
    }
    let best = |matches: &mut dyn Iterator<Item = Match>| matches.max().unwrap_or(Match::No);
    if let Some((prefix, first, last, suffix)) = bus_vector(pattern) {
        if last - first > MAX_BUS {
            return Match::Maybe;
        }
        return best(&mut (first..=last).map(|n| matches(&format!("{prefix}{n}{suffix}"), nets)));
    }
    let members = bus_group(pattern).unwrap_or_default();
    best(&mut members.iter().map(|member| matches(member, nets)))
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
        let text = r#"{"net_settings": {"classes": [{"name": "Default"}, {"name": "HV"}],
            "netclass_assignments": {"A": ["HV", "LV"], "B": "HV"}, "netclass_patterns": [
            {"netclass": "HV", "pattern": "/a/*"}, {"pattern": "no class"}]}}"#;
        let expected = Project {
            classes: ["Default", "HV"].map(String::from).into(),
            assignments: vec![Assignment {
                pattern: "/a/*".into(),
                class: "HV".into(),
            }],
            by_name: BTreeMap::from([
                ("A".into(), vec!["HV".into(), "LV".into()]),
                ("B".into(), vec!["HV".into()]),
            ]),
        };
        assert_eq!(parse(text), Ok(expected));
        let null = r#"{"net_settings": {"netclass_patterns": null, "netclass_assignments": null}}"#;
        for text in ["{}", null] {
            assert_eq!(parse(text), Ok(Project::default()));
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
        ] {
            assert_eq!(matches(pattern, &nets), Match::Yes, "{pattern}");
        }
        for pattern in ["(?!GND).*Y", "/D[0..9999]"] {
            assert_eq!(matches(pattern, &nets), Match::Maybe, "{pattern}");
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
            assert_eq!(matches(pattern, &nets), Match::No, "{pattern}");
        }
    }

    /// The classes KiCad 10 gives the nets are in `doc/dev/kicad_netlist_format.md` section 6.4.
    #[test]
    fn test_differences() {
        let project = parse(
            r#"{"net_settings": {"classes": [{"name": "Default"}, {"name": "HV"}, {"name": "USB"}],
                "netclass_assignments": {"/named": ["USB"]}, "netclass_patterns": [
                {"netclass": "HV", "pattern": "/hv*"}, {"netclass": "USB", "pattern": "/hv_usb"},
                {"netclass": "Default", "pattern": "/hv*"}, {"netclass": "RF", "pattern": "(?!x)y"}]}}"#,
        )
        .unwrap();
        let of = |net: &str, classes: &[&str]| {
            let classes: Vec<String> = classes.iter().map(|class| class.to_string()).collect();
            differences(&project, net, &classes)
        };
        for (net, classes) in [
            ("/hv", &["HV"][..]),
            ("/hv_usb", &["HV", "USB"]),
            ("/named", &["USB"]),
            // The pattern may be for the net.
            ("/named", &["RF", "USB"]),
        ] {
            assert_eq!(of(net, classes), [""; 0], "{net}");
        }
        assert_eq!(
            of("/~{A}", &["HV"]),
            [
                "the net \"/~{A}\" has the net class \"HV\" in the netlist, but not in the project: its rules \
                 have no effect on the net. Add the pattern {\"netclass\":\"HV\",\"pattern\":\"/~{A}\"}"
            ]
        );
        assert_eq!(
            of("/hv_usb", &["USB"]),
            [
                "the net \"/hv_usb\" has the net class \"HV\" in the project, but not in the netlist, which \
                 gives it USB"
            ]
        );

        let net_classes = [("/hv".to_string(), vec!["HV".into(), "RF".into()])];
        let nets = BTreeSet::from(["/hv", "/hv_usb"]);
        assert_eq!(
            check(&project, &nets, &net_classes),
            ["the project has no net class \"RF\", which the netlist gives to nets"]
        );
        // A net without classes in the netlist is not compared.
        assert_eq!(check(&project, &nets, &[]), [""; 0]);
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
