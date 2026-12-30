//! Reads the KiCad netlists `cuprite_wire` writes. Only what the checks need is read; it is not a reader
//! for the netlists of any program.

use std::path::Path;

use cuprite_wire_kicad_lib::sexpr::{self, Sexpr};

use crate::{net_classes, read_as};

/// What the checks need of a netlist.
#[derive(Debug, PartialEq)]
pub struct Netlist {
    pub components: Vec<Component>,
    pub nodes: Vec<Node>,
    /// The nets with net classes other than `Default`, with these classes.
    pub net_classes: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Component {
    pub reference: String,
    pub value: String,
    /// `Library:Name`.
    pub footprint: String,
    /// The path of each unit, as pcbnew writes it into the footprint. It takes the first for a new
    /// footprint, and finds an existing one by any of them.
    pub paths: Vec<String>,
    /// Names and texts.
    pub fields: Vec<(String, String)>,
    pub dnp: bool,
    pub exclude_from_bom: bool,
    pub exclude_from_board: bool,
}

/// A pad of a component on a net.
#[derive(Debug, PartialEq)]
pub struct Node {
    pub reference: String,
    pub pad: String,
    pub net: String,
}

impl Netlist {
    /// Reads the file at `path`.
    pub fn read(path: &Path) -> Result<Self, String> {
        read_as(path, Self::parse)
    }

    fn parse(text: &str) -> Result<Self, String> {
        let not_a_netlist =
            "not a KiCad netlist as cuprite_wire writes it, (export (version \"E\") ...)";
        let root = sexpr::parse(text).map_err(|e| format!("{not_a_netlist}: {e}"))?;
        if root.head() != Some("export") || text_of(&root, "version") != Ok("E") {
            return Err(not_a_netlist.into());
        }
        let section = |name: &str| {
            (root.child(name)).ok_or_else(|| format!("{not_a_netlist}: there is no ({name} ...)"))
        };
        let components = (section("components")?.children("comp"))
            .map(component)
            .collect::<Result<_, String>>()?;
        let (mut nodes, mut net_classes) = (Vec::new(), Vec::new());
        for net in section("nets")?.children("net") {
            let name = text_of(net, "name")?;
            let classes = text_of(net, "class").unwrap_or_default().split(',');
            let classes: Vec<String> = classes
                .filter(|class| !["", net_classes::DEFAULT].contains(class))
                .map(String::from)
                .collect();
            if !classes.is_empty() {
                net_classes.push((name.into(), classes));
            }
            for node in net.children("node") {
                nodes.push(Node {
                    reference: text_of(node, "ref")?.into(),
                    pad: text_of(node, "pin")?.into(),
                    net: name.into(),
                });
            }
        }
        Ok(Netlist {
            components,
            nodes,
            net_classes,
        })
    }
}

fn component(comp: &Sexpr) -> Result<Component, String> {
    let child = |name: &str| {
        (comp.child(name)).ok_or_else(|| format!("{}: (comp ...) has no ({name} ...)", comp.pos()))
    };
    let sheet = text_of(child("sheetpath")?, "tstamps")?;
    let units = child("tstamps")?.args().iter().filter_map(Sexpr::text);
    let fields = (comp.child("fields").into_iter())
        .flat_map(|fields| fields.children("field"))
        .map(|field| {
            let text = field.arg(1).unwrap_or_default();
            Ok((text_of(field, "name")?.into(), text.into()))
        })
        .collect::<Result<_, String>>()?;
    let flag = |name| (comp.children("property")).any(|p| text_of(p, "name") == Ok(name));
    Ok(Component {
        reference: text_of(comp, "ref")?.into(),
        value: text_of(comp, "value")?.into(),
        footprint: text_of(comp, "footprint")?.into(),
        paths: units.map(|unit| format!("{sheet}{unit}")).collect(),
        fields,
        dnp: flag("dnp"),
        exclude_from_bom: flag("exclude_from_bom"),
        exclude_from_board: flag("exclude_from_board"),
    })
}

/// The text of the child `(name "text")` of `list`.
fn text_of<'a>(list: &'a Sexpr, name: &str) -> Result<&'a str, String> {
    (list.child(name).and_then(|child| child.arg(0))).ok_or_else(|| {
        let head = list.head().unwrap_or_default();
        format!("{}: ({head} ...) has no ({name} \"...\")", list.pos())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse() {
        let netlist = Netlist::parse(
            r#"(export (version "E")
                 (components
                   (comp (ref "R1") (value "1k") (footprint "lib:R")
                     (fields (field (name "MPN") "x") (field (name "Empty")))
                     (property (name "dnp"))
                     (sheetpath (names "/s/") (tstamps "/a/")) (tstamps "b" "c")))
                 (nets
                   (net (code "1") (name "/a \"b\"") (class "Default")
                     (node (ref "R1") (pin "2") (pintype "passive")))
                   (net (code "2") (name "B") (class "HV,USB,Default"))))"#,
        );
        let expected = Netlist {
            components: vec![Component {
                reference: "R1".into(),
                value: "1k".into(),
                footprint: "lib:R".into(),
                paths: vec!["/a/b".into(), "/a/c".into()],
                fields: vec![("MPN".into(), "x".into()), ("Empty".into(), String::new())],
                dnp: true,
                ..Component::default()
            }],
            nodes: vec![Node {
                reference: "R1".into(),
                pad: "2".into(),
                net: "/a \"b\"".into(),
            }],
            net_classes: vec![("B".into(), vec!["HV".into(), "USB".into()])],
        };
        assert_eq!(netlist, Ok(expected));
    }

    #[test]
    fn test_not_a_netlist() {
        for text in [
            "",
            "* SPICE\nR1 a b 1k\n",
            "(kicad_pcb (version 20260206))",
            "(export (version \"D\") (components) (nets))",
            "(export (version \"E\") (components))",
        ] {
            let message = Netlist::parse(text).unwrap_err();
            assert!(message.starts_with("not a KiCad netlist"), "{message}");
        }
        let no_footprint = "(export (version \"E\")\n (components (comp (ref \"R1\") (value \"1\") \
                            (sheetpath (tstamps \"/\")) (tstamps \"a\"))) (nets))";
        assert_eq!(
            Netlist::parse(no_footprint).unwrap_err(),
            "2:14: (comp ...) has no (footprint \"...\")"
        );
    }
}
