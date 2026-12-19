//! Reads the KiCad netlists `cuprite_wire` writes. Only what the checks need is read; it is not a reader
//! for the netlists of any program.

use std::path::Path;

use cuprite_wire_kicad_lib::sexpr::{self, Sexpr};

use crate::read;

/// What the checks need of a netlist.
#[derive(Debug, PartialEq)]
pub struct Netlist {
    pub components: Vec<Component>,
    pub nodes: Vec<Node>,
}

#[derive(Debug, PartialEq)]
pub struct Component {
    pub reference: String,
    /// `Library:Name`.
    pub footprint: String,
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
        let bytes = read(path)?;
        let text = String::from_utf8(bytes).map_err(|_| "the file is not UTF-8".to_string());
        text.and_then(|text| Self::parse(&text))
            .map_err(|message| format!("{}: {message}", path.display()))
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
            .map(|comp| {
                Ok(Component {
                    reference: text_of(comp, "ref")?.into(),
                    footprint: text_of(comp, "footprint")?.into(),
                })
            })
            .collect::<Result<_, String>>()?;
        let mut nodes = Vec::new();
        for net in section("nets")?.children("net") {
            let name = text_of(net, "name")?;
            for node in net.children("node") {
                nodes.push(Node {
                    reference: text_of(node, "ref")?.into(),
                    pad: text_of(node, "pin")?.into(),
                    net: name.into(),
                });
            }
        }
        Ok(Netlist { components, nodes })
    }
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
                   (comp (ref "R1") (value "1k") (footprint "lib:R")))
                 (nets
                   (net (code "1") (name "/a \"b\"") (class "Default")
                     (node (ref "R1") (pin "2") (pintype "passive")))))"#,
        );
        let expected = Netlist {
            components: vec![Component {
                reference: "R1".into(),
                footprint: "lib:R".into(),
            }],
            nodes: vec![Node {
                reference: "R1".into(),
                pad: "2".into(),
                net: "/a \"b\"".into(),
            }],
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
        let no_footprint = "(export (version \"E\")\n (components (comp (ref \"R1\"))) (nets))";
        assert_eq!(
            Netlist::parse(no_footprint).unwrap_err(),
            "2:14: (comp ...) has no (footprint \"...\")"
        );
    }
}
