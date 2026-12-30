//! Compares a board (`.kicad_pcb`) with the netlist it should have been imported from.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

use cuprite_wire_kicad_lib::sexpr::{self, Sexpr};

use crate::{
    netlist::{Component, Netlist},
    problems::Problems,
    read_as,
};

/// The format of KiCad 8, the first with the reference and the value as properties.
const OLDEST_VERSION: u32 = 20_240_108;

/// The fields pcbnew does not take from the `fields` of a component. Eeschema writes the last.
const NOT_FIELDS: [&str; 3] = ["Reference", "Value", "Footprint"];

/// The field with the path of the SPICE model.
const MODEL_FILE: &str = "Sim.Library";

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
        read_as(path, Self::parse)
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
    let mut problems = Problems::default();
    let by_path = footprints_by_path(board, &mut problems);
    let matches = match_components(netlist, &by_path, &mut problems);
    let renamed = renamed_nets(&matches.placed);
    let renumbered = report_differences(&matches.placed, &renamed, &mut problems);
    report_unmatched(board, &matches, &mut problems);
    // Many, and they say little: they come last.
    report_new_names(&renumbered, &renamed, &mut problems);
    problems
}

/// The footprints by the paths of the components they are linked to. Reports those without one, and
/// all but the first of those with the same.
fn footprints_by_path<'a>(
    board: &'a Board,
    problems: &mut Problems,
) -> HashMap<&'a str, &'a Footprint> {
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
    by_path
}

/// A component, its footprint, and the nets of its pads in the netlist.
type Placed<'a> = (&'a Component, &'a Footprint, HashMap<&'a str, &'a str>);

/// The components of a netlist and the footprints of a board that belong together.
struct Matches<'a> {
    placed: Vec<Placed<'a>>,
    /// The components without a footprint.
    missing: Vec<&'a Component>,
    /// The paths of the footprints that are linked to a component of the netlist.
    linked: HashSet<&'a str>,
}

/// Finds the footprints of the components. Reports components that have several, or should have none.
fn match_components<'a>(
    netlist: &'a Netlist,
    by_path: &HashMap<&'a str, &'a Footprint>,
    problems: &mut Problems,
) -> Matches<'a> {
    let mut nets = HashMap::<&str, HashMap<&str, &str>>::new();
    for node in &netlist.nodes {
        let nets = nets.entry(&node.reference).or_default();
        nets.insert(&node.pad, &node.net);
    }
    let mut linked = HashSet::new();
    let (mut placed, mut missing) = (Vec::new(), Vec::new());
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
                placed.push((component, *footprint, nets));
            }
        }
    }
    Matches {
        placed,
        missing,
        linked,
    }
}

/// Reports what is different in the footprints of the `placed` components, apart from the `renamed`
/// nets. Returns the old and the new references of those with no other difference.
fn report_differences<'a>(
    placed: &[Placed<'a>],
    renamed: &BTreeMap<&str, &str>,
    problems: &mut Problems,
) -> Vec<(&'a str, &'a str)> {
    let mut renumbered = Vec::new();
    for (component, footprint, nets) in placed {
        let differences = differences(component, nets, footprint, renamed);
        let (old, new) = (footprint.reference(), component.reference.as_str());
        if !differences.is_empty() {
            let reference = (old != new).then(|| different("the reference", old, new));
            let differences: Vec<String> = reference.into_iter().chain(differences).collect();
            (problems.errors).push(format!("{new}: {}", differences.join("; ")));
        } else if old != new {
            renumbered.push((old, new));
        }
    }
    renumbered
}

/// Reports the components without a footprint, and the linked footprints without a component.
fn report_unmatched(board: &Board, matches: &Matches<'_>, problems: &mut Problems) {
    let mut gone: Vec<&Footprint> = (board.footprints.iter())
        .filter(|f| !f.path.is_empty() && !matches.linked.contains(f.path.as_str()))
        .collect();
    let mut relinked = false;
    for component in &matches.missing {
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
}

/// Reports the references and the automatic net names that differ, each as the old and the new one.
fn report_new_names(
    renumbered: &[(&str, &str)],
    renamed: &BTreeMap<&str, &str>,
    problems: &mut Problems,
) {
    if renumbered.is_empty() && renamed.is_empty() {
        return;
    }
    problems.errors.push(format!(
        "only the reference, or an automatic net name, differs (on the board -> in the netlist; \
         components: {}, nets: {}):",
        renumbered.len(),
        renamed.len()
    ));
    let components = (renumbered.iter()).map(|(old, new)| format!("  {old} -> {new}"));
    let nets = (renamed.iter()).map(|(old, new)| format!("  net {old} -> {new}"));
    problems.errors.extend(components.chain(nets));
}

/// The nets of the board, and their names in the netlist, of which only the automatic name differs
/// (`Net-(R1-Pad2)`), as the pads on them are the same.
fn renamed_nets<'a>(placed: &[Placed<'a>]) -> BTreeMap<&'a str, &'a str> {
    let mut new_names = BTreeMap::<&str, BTreeSet<&str>>::new();
    let mut old_names = HashMap::<&str, BTreeSet<&str>>::new();
    for (_, footprint, nets) in placed {
        for (pad, old) in &footprint.pads {
            let new = nets.get(pad.as_str()).copied().unwrap_or_default();
            new_names.entry(old).or_default().insert(new);
            old_names.entry(new).or_default().insert(old);
        }
    }
    let is_renamed = |old: &str, new: &str| {
        let both = |form: &str| old.starts_with(form) && new.starts_with(form);
        let is_only = || new_names[old].len() == 1 && old_names[new].len() == 1;
        // There may be several unconnected pads with one number (`is_unconnected`).
        old != new
            && (both("Net-(") && is_only() || both("unconnected-(") && !is_unconnected(old, new))
    };
    (new_names.iter())
        .filter_map(|(old, names)| Some((*old, *names.first()?)))
        .filter(|(old, new)| is_renamed(old, new))
        .collect()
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

fn different(what: &str, actual: &str, expected: &str) -> String {
    format!("{what} is {actual:?} on the board, {expected:?} in the netlist")
}

/// The last part of a path, also of one written on another system.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// What is different in the `footprint` of `component`, whose pads are on `nets`, apart from the
/// reference and the `renamed` nets.
fn differences(
    component: &Component,
    nets: &HashMap<&str, &str>,
    footprint: &Footprint,
    renamed: &BTreeMap<&str, &str>,
) -> Vec<String> {
    let mut differences = Vec::new();
    let mut compare = |what: &str, actual: &str, expected: &str| {
        if actual != expected {
            differences.push(different(what, actual, expected));
        }
    };
    compare("the footprint", &footprint.id, &component.footprint);
    compare("the value", footprint.field("Value"), &component.value);
    let fields = (component.fields.iter()).filter(|(name, _)| !NOT_FIELDS.contains(&name.as_str()));
    for (name, text) in fields {
        let actual = footprint.field(name);
        // The directory of a model depends on the machine, and on the version of the crate it is in.
        let is_same_model = name == MODEL_FILE && file_name(actual) == file_name(text);
        if !is_same_model && field_text(actual) != field_text(text) {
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
            Some(expected) if renamed.get(net.as_str()) == Some(expected) => {}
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
            net_classes: Vec::new(),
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

    const RENUMBERED: &str = "only the reference, or an automatic net name, differs (on the board -> in the \
                              netlist; components: ";

    #[test]
    fn test_renumbered() {
        let errors = |footprints: &str| check_board(footprints).errors;
        let r7 = R1.replace("\"R1\"", "\"R7\"");
        let expected = [&format!("{RENUMBERED}1, nets: 0):"), "  R7 -> R1"];
        assert_eq!(errors(&r7), expected);
        // With another difference it is one line.
        let expected = "R1: the reference is \"R7\" on the board, \"R1\" in the netlist; the value is \"2k\" \
                        on the board, \"1k\" in the netlist";
        assert_eq!(errors(&r7.replace("\"1k\"", "\"2k\"")), [expected]);
    }

    #[test]
    fn test_renamed_nets() {
        let component = |reference: &str| Component {
            reference: reference.into(),
            paths: vec![format!("/{reference}")],
            ..Component::default()
        };
        let node = |reference: &str, net: &str| Node {
            reference: reference.into(),
            pad: "1".into(),
            net: net.into(),
        };
        let netlist = Netlist {
            components: ["R1", "R2", "R3", "R4"].map(component).into(),
            nodes: vec![
                node("R1", "Net-(R1-Pad1)"),
                node("R2", "Net-(R1-Pad1)"),
                node("R3", "unconnected-(R3-Pad1)"),
                node("R4", "/A"),
            ],
            net_classes: Vec::new(),
        };
        let errors = |nets: [&str; 4]| {
            let footprints: String = (nets.iter().enumerate())
                .map(|(i, net)| {
                    let i = i + 1;
                    format!(
                        "(footprint \"\" (property \"Reference\" \"R{i}\") (path \"/R{i}\") \
                         (pad \"1\" smd rect (net \"{net}\")))"
                    )
                })
                .collect();
            let text = format!("(kicad_pcb (version 20260206) {footprints})");
            check(&netlist, &Board::parse(&text).unwrap()).errors
        };
        let expected = [
            &format!("{RENUMBERED}0, nets: 2):"),
            "  net Net-(R8-Pad1) -> Net-(R1-Pad1)",
            "  net unconnected-(R9-Pad1)_1 -> unconnected-(R3-Pad1)",
        ];
        let automatic = ["Net-(R8-Pad1)", "Net-(R8-Pad1)", "unconnected-(R9-Pad1)_1"];
        let [r1, r2, r3] = automatic;
        assert_eq!(errors([r1, r2, r3, "/A"]), expected);

        // Connected differently, although the names look alike.
        let r3 = "unconnected-(R3-Pad1)";
        for nets in [[r1, "Net-(R2-Pad1)", r3, "/A"], [r1, r2, r3, r1]] {
            let errors = errors(nets);
            assert!(
                !errors.is_empty() && errors.iter().all(|e| e.contains("the net of pad 1")),
                "{errors:?}"
            );
        }
        // A name of a label is not automatic.
        let errors = errors(["Net-(R1-Pad1)", "Net-(R1-Pad1)", r3, "/B"]);
        assert_eq!(
            errors,
            ["R4: the net of pad 1 is \"/B\" on the board, \"/A\" in the netlist"]
        );
    }

    #[test]
    fn test_model_file() {
        let mut netlist = netlist();
        let model = "/home/me/.cargo/git/checkouts/parts-1a2b/3c4d5e6/libs/shunt.lib";
        (netlist.components[0].fields).push((MODEL_FILE.into(), model.into()));
        let errors = |model: &str| {
            let property = format!("(property \"Sim.Library\" \"{model}\") (path");
            let text = format!(
                "(kicad_pcb (version 20260206) {})",
                R1.replace("(path", &property)
            );
            check(&netlist, &Board::parse(&text).unwrap()).errors
        };
        assert_eq!(errors("/other/9f8e7d6/libs/shunt.lib"), [""; 0]);
        assert_eq!(errors(r"C:\\parts\\shunt.lib"), [""; 0]);
        for other in ["/other/shunt2.lib", ""] {
            let errors = errors(other);
            assert_eq!(errors.len(), 1);
            assert!(
                errors[0].starts_with("R1: the field Sim.Library is "),
                "{errors:?}"
            );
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
