//! Compares a board (`.kicad_pcb`) with the netlist it should have been imported from.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

use cuprite_wire_kicad_lib::sexpr::{self, Sexpr};

use crate::{
    check_footprints::Problems,
    netlist::{Component, Netlist},
    read,
};

/// The format of KiCad 8, the first with the reference and the value as properties.
const OLDEST_VERSION: u32 = 20_240_108;

/// The fields pcbnew does not take from the `fields` of a component. Eeschema writes the last.
const NOT_FIELDS: [&str; 3] = ["Reference", "Value", "Footprint"];

#[derive(Debug, PartialEq)]
pub struct Board {
    footprints: Vec<Footprint>,
}

#[derive(Debug, Default, PartialEq)]
struct Footprint {
    /// `Library:Name`.
    id: String,
    /// Empty for one that is linked to no component.
    path: String,
    /// With the reference and the value.
    fields: HashMap<String, String>,
    dnp: bool,
    exclude_from_bom: bool,
    board_only: bool,
    /// The numbers and the nets, which are empty for none.
    pads: Vec<(String, String)>,
}

impl Board {
    /// Reads the file at `path`.
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = String::from_utf8(read(path)?).map_err(|_| "the file is not UTF-8".to_string());
        text.and_then(|text| Self::parse(&text))
            .map_err(|message| format!("{}: {message}", path.display()))
    }

    fn parse(text: &str) -> Result<Self, String> {
        let root = sexpr::parse_only(text, &["version", "footprint"])
            .map_err(|e| format!("not a KiCad board: {e}"))?;
        if root.head() != Some("kicad_pcb") {
            return Err("not a KiCad board (kicad_pcb ...)".into());
        }
        let version = root.child("version").and_then(|version| version.arg(0));
        if version.and_then(|v| v.parse::<u32>().ok()) < Some(OLDEST_VERSION) {
            return Err(
                "the board is of a version before KiCad 8; save it with a newer one".into(),
            );
        }
        let footprints = root.children("footprint").map(Footprint::new).collect();
        Ok(Board { footprints })
    }
}

impl Footprint {
    fn new(footprint: &Sexpr) -> Self {
        let text = |list: &Sexpr, index| list.arg(index).unwrap_or_default().to_string();
        let attr = |name| (footprint.child("attr")).is_some_and(|attr| attr.has_atom(name));
        Footprint {
            id: text(footprint, 0),
            path: (footprint.child("path")).map_or_else(String::new, |path| text(path, 0)),
            fields: (footprint.children("property"))
                .map(|property| (text(property, 0), text(property, 1)))
                .collect(),
            dnp: attr("dnp"),
            exclude_from_bom: attr("exclude_from_bom"),
            board_only: attr("board_only"),
            pads: (footprint.children("pad"))
                .map(|pad| {
                    // `(net "GND")`, up to KiCad 9 `(net 1 "GND")`.
                    let net = pad.child("net").and_then(|net| net.args().last()?.text());
                    (text(pad, 0), net.unwrap_or_default().to_string())
                })
                .collect(),
        }
    }

    fn field(&self, name: &str) -> &str {
        self.fields.get(name).map_or("", String::as_str)
    }

    fn reference(&self) -> &str {
        self.field("Reference")
    }
}

/// The differences between `board` and the board after an import of `netlist`.
pub fn check(netlist: &Netlist, board: &Board) -> Problems {
    let mut nets = HashMap::<&str, HashMap<&str, &str>>::new();
    for node in &netlist.nodes {
        let nets = nets.entry(&node.reference).or_default();
        nets.insert(&node.pad, &node.net);
    }
    let mut problems = Problems::default();
    let mut by_path = HashMap::<&str, &Footprint>::new();
    for footprint in &board.footprints {
        let reference = footprint.reference();
        if footprint.path.is_empty() {
            if !footprint.board_only {
                problems.warnings.push(format!(
                    "{reference} ({}) is linked to no component: it is left from one that is gone, or was \
                     added by hand (then set \"Not in schematic\" in its properties)",
                    footprint.id
                ));
            }
        } else if let Some(other) = by_path.get(footprint.path.as_str()) {
            let other = other.reference();
            let message = format!("{other} and {reference} are linked to the same component");
            problems.errors.push(message);
        } else {
            by_path.insert(&footprint.path, footprint);
        }
    }
    let (mut linked, mut missing) = (HashSet::new(), Vec::new());
    for component in &netlist.components {
        let paths = component.paths.iter().map(String::as_str);
        let footprints: Vec<&Footprint> = paths.filter_map(|p| by_path.get(p).copied()).collect();
        linked.extend(footprints.iter().map(|footprint| footprint.path.as_str()));
        match footprints.as_slice() {
            // An import would unlink it; what else is different does not matter then.
            footprints if component.exclude_from_board => {
                (problems.errors).extend(footprints.iter().map(|footprint| {
                    let (reference, value) = (footprint.reference(), footprint.field("Value"));
                    format!(
                        "{reference} ({value}) is on the board, but the netlist excludes it from the board"
                    )
                }));
            }
            [] => missing.push(component),
            [footprint, others @ ..] => {
                for other in others {
                    problems.errors.push(format!(
                        "{} and {} are linked to the same component",
                        footprint.reference(),
                        other.reference()
                    ));
                }
                let nets = nets
                    .remove(component.reference.as_str())
                    .unwrap_or_default();
                let differences = differences(component, &nets, footprint);
                if !differences.is_empty() {
                    let differences = differences.join("; ");
                    (problems.errors).push(format!("{}: {differences}", component.reference));
                }
            }
        }
    }
    let mut gone: Vec<&Footprint> = (board.footprints.iter())
        .filter(|f| !f.path.is_empty() && !linked.contains(f.path.as_str()))
        .collect();
    let mut relinked = false;
    for component in missing {
        let (reference, value) = (&component.reference, &component.value);
        let same = |f: &&Footprint| f.reference() == reference && f.field("Value") == value;
        problems.errors.push(match gone.iter().position(same) {
            Some(index) => {
                gone.remove(index);
                relinked = true;
                format!(
                    "{reference} ({value}) is linked to another component: the instance name of the part \
                     or of a subcircuit it is in has changed"
                )
            }
            None => format!("{reference} ({value}) is not on the board"),
        });
    }
    (problems.errors).extend(gone.iter().map(|footprint| {
        let (reference, value) = (footprint.reference(), footprint.field("Value"));
        format!("{reference} ({value}) is on the board, but not in the netlist")
    }));
    if relinked {
        // Linked by the unique ids, new footprints would be added, to be placed again.
        problems.errors.push(
            "to keep the places of those linked to another component, import with \"Link footprints using \
             symbol references\"; check first that no reference has changed"
                .into(),
        );
    }
    problems
}

/// The text of a field without what KiCad may write differently: `~` is an empty one.
fn field_text(text: &str) -> &str {
    match text.trim() {
        "~" => "",
        text => text,
    }
}

/// Whether `net` is the `expected` one of an unconnected pin. If several pads have its number, pcbnew
/// gives each a net of its own, with `_1`, `_2`, ... at the end of the name.
fn is_unconnected(net: &str, expected: &str) -> bool {
    let number = net
        .strip_prefix(expected)
        .and_then(|rest| rest.strip_prefix('_'));
    expected.starts_with("unconnected-")
        && number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What is different in the `footprint` of `component`, whose pads are on `nets`.
fn differences(
    component: &Component,
    nets: &HashMap<&str, &str>,
    footprint: &Footprint,
) -> Vec<String> {
    let mut differences = Vec::new();
    let mut compare = |what: &str, actual: &str, expected: &str| {
        if actual != expected {
            let message = format!("{what} is {actual:?} on the board, {expected:?} in the netlist");
            differences.push(message);
        }
    };
    compare("the reference", footprint.reference(), &component.reference);
    compare("the footprint", &footprint.id, &component.footprint);
    compare("the value", footprint.field("Value"), &component.value);
    let fields = (component.fields.iter()).filter(|(name, _)| !NOT_FIELDS.contains(&name.as_str()));
    for (name, text) in fields {
        let actual = footprint.field(name);
        if field_text(actual) != field_text(text) {
            compare(&format!("the field {name}"), actual, text);
        }
    }
    for (what, actual, expected) in [
        ("DNP", footprint.dnp, component.dnp),
        (
            "exclude from BOM",
            footprint.exclude_from_bom,
            component.exclude_from_bom,
        ),
    ] {
        let text = |set| if set { "yes" } else { "no" };
        compare(what, text(actual), text(expected));
    }
    // Several pads may have the same number.
    let pads: BTreeSet<&(String, String)> = footprint.pads.iter().collect();
    for (pad, net) in pads {
        match nets.get(pad.as_str()) {
            Some(expected) if is_unconnected(net, expected) => {}
            Some(expected) => compare(&format!("the net of pad {pad}"), net, expected),
            None if net.starts_with("unconnected-") => {}
            None => compare(&format!("the net of pad {pad}"), net, ""),
        }
    }
    let mut missing: Vec<&str> = (nets.keys().copied())
        .filter(|pad| !footprint.pads.iter().any(|(number, _)| number == pad))
        .collect();
    missing.sort_unstable();
    differences.extend(
        missing
            .iter()
            .map(|pad| format!("there is no pad {pad} on the board")),
    );
    differences
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlist::Node;

    /// R1 (two units, on the nets A and B) and the excluded R2.
    fn netlist() -> Netlist {
        let node = |pad: &str, net: &str| Node {
            reference: "R1".into(),
            pad: pad.into(),
            net: net.into(),
        };
        Netlist {
            components: vec![
                Component {
                    reference: "R1".into(),
                    value: "1k".into(),
                    footprint: "lib:R".into(),
                    paths: vec!["/a".into(), "/b".into()],
                    fields: vec![
                        ("MPN".into(), "x".into()),
                        ("Footprint".into(), "lib:R".into()),
                    ],
                    ..Component::default()
                },
                Component {
                    reference: "R2".into(),
                    paths: vec!["/c".into()],
                    exclude_from_board: true,
                    ..Component::default()
                },
            ],
            nodes: vec![node("1", "A"), node("2", "B")],
        }
    }

    const R1: &str = r#"(footprint "lib:R" (property "Reference" "R1") (property "Value" "1k")
        (property "MPN" "x") (path "/a") (attr smd)
        (pad "1" smd rect (net "A")) (pad "1" smd rect (net "A")) (pad "2" smd rect (net "B"))
        (pad "3" smd rect (net "unconnected-(R1-Pad3)")) (pad "" smd rect))"#;

    fn check_board(footprints: &str) -> Problems {
        let text = format!("(kicad_pcb (version 20260206) (segment (net \"A\")) {footprints})");
        check(&netlist(), &Board::parse(&text).unwrap())
    }

    #[test]
    fn test_same() {
        assert_eq!(check_board(R1), Problems::default());
        // Linked by another unit, and the nets of KiCad 9.
        let other = R1
            .replace("\"/a\"", "\"/b\"")
            .replace("(net \"", "(net 1 \"");
        assert_eq!(check_board(&other), Problems::default());
    }

    #[test]
    fn test_differences() {
        for (from, to, expected) in [
            (
                "\"R1\"",
                "\"R7\"",
                "the reference is \"R7\" on the board, \"R1\" in the netlist",
            ),
            (
                "lib:R",
                "lib:C",
                "the footprint is \"lib:C\" on the board, \"lib:R\" in the netlist",
            ),
            (
                "\"1k\"",
                "\"2k\"",
                "the value is \"2k\" on the board, \"1k\" in the netlist",
            ),
            (
                "\"x\"",
                "\"y\"",
                "the field MPN is \"y\" on the board, \"x\" in the netlist",
            ),
            (
                "smd)",
                "smd dnp)",
                "DNP is \"yes\" on the board, \"no\" in the netlist",
            ),
            (
                "smd)",
                "smd exclude_from_bom)",
                "exclude from BOM is \"yes\" on the board, \"no\" in the netlist",
            ),
            (
                "\"B\"",
                "\"C\"",
                "the net of pad 2 is \"C\" on the board, \"B\" in the netlist",
            ),
            (
                "unconnected-(R1-Pad3)",
                "GND",
                "the net of pad 3 is \"GND\" on the board, \"\" in the netlist",
            ),
            (
                "(pad \"2\" smd rect (net \"B\"))",
                "",
                "there is no pad 2 on the board",
            ),
        ] {
            let problems = check_board(&R1.replace(from, to));
            assert_eq!(problems.errors, [format!("R1: {expected}")]);
            assert_eq!(problems.warnings, [""; 0]);
        }
    }

    #[test]
    fn test_written_differently() {
        assert!(is_unconnected(
            "unconnected-(J1-PadMP)_12",
            "unconnected-(J1-PadMP)"
        ));
        assert!(!is_unconnected(
            "unconnected-(J1-PadMP)_",
            "unconnected-(J1-PadMP)"
        ));
        assert!(!is_unconnected(
            "unconnected-(J2-PadMP)_1",
            "unconnected-(J1-PadMP)"
        ));
        assert!(!is_unconnected("/A_1", "/A"));
        assert_eq!(field_text("~"), field_text(" "));
        assert_eq!(field_text("x\n"), "x");
    }

    #[test]
    fn test_links() {
        assert_eq!(check_board("").errors, ["R1 (1k) is not on the board"]);
        // After a change of the instance name.
        let errors = check_board(&R1.replace("\"/a\"", "\"/z\"")).errors;
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].starts_with("R1 (1k) is linked to another component"));
        assert!(errors[1].contains("\"Link footprints using symbol references\""));
        let other = R1.replace("\"/a\"", "\"/z\"").replace("\"R1\"", "\"R9\"");
        let expected = ["R9 (1k) is on the board, but not in the netlist"];
        assert_eq!(check_board(&format!("{R1}{other}")).errors, expected);
        // By the same unit, and by two.
        let expected = ["R1 and R9 are linked to the same component"];
        for path in ["\"/a\"", "\"/b\""] {
            let other = other.replace("\"/z\"", path);
            assert_eq!(check_board(&format!("{R1}{other}")).errors, expected);
        }

        let unlinked = r#"(footprint "lib:H" (property "Reference" "H1") (attr smd))"#;
        let problems = check_board(&format!("{R1}{unlinked}"));
        assert_eq!(problems.errors, [""; 0]);
        assert!(problems.warnings[0].starts_with("H1 (lib:H) is linked to no component"));
        let board_only = unlinked.replace("smd", "smd board_only");
        assert_eq!(
            check_board(&format!("{R1}{board_only}")),
            Problems::default()
        );
    }

    /// pcbnew keeps the footprint of a component that is excluded later, but empties its path.
    #[test]
    fn test_excluded() {
        let r2 = r#"(footprint "lib:C" (property "Reference" "R2") (property "Value" "2k") (path "/c")
            (attr smd) (pad "1" smd rect (net "A")))"#;
        let problems = check_board(&format!("{R1}{r2}"));
        // Not what else is different.
        let expected = ["R2 (2k) is on the board, but the netlist excludes it from the board"];
        assert_eq!(problems.errors, expected);
        assert_eq!(problems.warnings, [""; 0]);

        let imported = r2.replace("(path \"/c\")", "");
        let problems = check_board(&format!("{R1}{imported}"));
        assert_eq!(problems.errors, [""; 0]);
        assert_eq!(problems.warnings.len(), 1, "{problems:?}");
        assert!(problems.warnings[0].starts_with("R2 (lib:C) is linked to no component"));
    }

    #[test]
    fn test_not_a_board() {
        let error = |text| Board::parse(text).unwrap_err();
        assert!(error("(export (version \"E\"))").starts_with("not a KiCad board"));
        assert!(error("(kicad_pcb (version 20221018))").contains("before KiCad 8"));
        assert!(error("(kicad_pcb)").contains("before KiCad 8"));
    }
}
