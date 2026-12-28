//! Nodes and ports named `GND`, which ngspice reads as the ground.

use super::{
    Definition, DefinitionKind, first_param, keyword, node_names, statements, strip_comment,
    subckt_header, tokenize,
};

/// Whether `name` is `gnd` in any case, which ngspice reads as the ground (node 0) everywhere, even as
/// a port of a `.subckt`.
pub fn is_gnd(name: &str) -> bool {
    name.eq_ignore_ascii_case("gnd")
}

/// The starts of the lines whose case ngspice 44.2 keeps, as it reads them as commands (`inp_read` in
/// `inpcom.c`), of those that are also elements. The others (`source`, `shell`, `write`, ...) do not
/// make a valid element.
const CASE_KEPT: [&str; 4] = ["cd ", "codemodel", "echo", "load"];

/// The names of the elements in `text` whose node `GND` is not the ground: ngspice looks for `gnd` in
/// lowercase, but keeps the case of a line that starts like a command, such as that of a
/// capacitor `CD`. The node is then `gnd`, which nothing else is connected to, without an error.
/// Continuation lines are not affected, nor is `gnd` in lowercase.
pub fn floating_gnd_elements(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| strip_comment(line).trim_start())
        .filter(|line| {
            let line = line.to_ascii_lowercase();
            CASE_KEPT.iter().any(|start| line.starts_with(start))
        })
        .filter(|line| {
            line.split(|c: char| c.is_whitespace() || "(),".contains(c))
                .any(|token| is_gnd(token) && token != "gnd")
        })
        .map(|line| keyword(line).to_string())
        .collect()
}

/// An `X` element in a model that connects a port named `GND` of another `.subckt` to a node other
/// than the ground, which ngspice ignores ([`is_gnd`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerGndPort {
    /// The `.subckt` the element is in.
    pub within: String,
    pub element: String,
    /// The `.subckt` with the port.
    pub subcircuit: String,
    pub node: String,
    /// The index of the port of the model that the node is, if it is one: the element is correct if
    /// that port is on the ground.
    pub port: Option<usize>,
}

/// The [`InnerGndPort`]s of the `.subckt` `name` and of those it uses, as far as they are in
/// `definitions`.
pub fn inner_gnd_ports<'a>(
    name: &str,
    definitions: impl IntoIterator<Item = &'a Definition>,
) -> Vec<InnerGndPort> {
    let bodies: Vec<Body> = definitions
        .into_iter()
        .filter(|d| matches!(d.kind, DefinitionKind::Subckt { .. }) && !d.encrypted)
        .flat_map(|d| Body::read(&d.text))
        .collect();
    let Some(body) = Body::find(&[&bodies], name) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for port in body.inner_gnd_ports(&[&bodies], &mut Vec::new()) {
        if !found.contains(&port) {
            found.push(port);
        }
    }
    found
}

/// The `X` elements of a `.subckt`.
struct Body {
    name: String,
    ports: Vec<String>,
    /// The name, the nodes and the subcircuit of each.
    instances: Vec<(String, Vec<String>, String)>,
    /// The `.subckt`s defined in it.
    nested: Vec<Body>,
}

impl Body {
    /// The `.subckt`s in `text`.
    fn read(text: &str) -> Vec<Body> {
        // The last one holds what is outside.
        let mut open = vec![Body::new(String::new(), Vec::new())];
        for statement in statements(text) {
            let tokens = tokenize(&statement.text);
            let first = tokens.first().map_or("", String::as_str);
            match first.to_ascii_lowercase().as_str() {
                ".subckt" => {
                    let name = tokens.get(1).cloned().unwrap_or_default();
                    let ports = match subckt_header(tokens.get(2..).unwrap_or_default()) {
                        DefinitionKind::Subckt { ports, .. } => ports,
                        _ => Vec::new(),
                    };
                    open.push(Body::new(name, ports));
                }
                ".ends" if open.len() > 1 => {
                    let body = open.pop().expect("more than one is open");
                    open.last_mut().expect("one is left").nested.push(body);
                }
                keyword if keyword.starts_with('x') => {
                    let names = &tokens[1..1 + first_param(&tokens[1..])];
                    let mut nodes: Vec<String> = (names.iter())
                        .flat_map(|token| node_names(token))
                        .map(str::to_string)
                        .collect();
                    if let Some(subcircuit) = nodes.pop() {
                        let body = open.last_mut().expect("one is always open");
                        (body.instances).push((first.to_string(), nodes, subcircuit));
                    }
                }
                _ => {}
            }
        }
        open.swap_remove(0).nested
    }

    fn new(name: String, ports: Vec<String>) -> Self {
        Body {
            name,
            ports,
            instances: Vec::new(),
            nested: Vec::new(),
        }
    }

    /// The `.subckt` `name` in `scopes`, the innermost last.
    fn find<'a>(scopes: &[&'a [Body]], name: &str) -> Option<&'a Body> {
        (scopes.iter().rev())
            .find_map(|bodies| bodies.iter().find(|b| b.name.eq_ignore_ascii_case(name)))
    }

    /// See [`inner_gnd_ports`]. `users` are the names of the `.subckt`s using this one.
    fn inner_gnd_ports<'a>(
        &'a self,
        scopes: &[&'a [Body]],
        users: &mut Vec<&'a str>,
    ) -> Vec<InnerGndPort> {
        let mut found = Vec::new();
        if users
            .iter()
            .any(|user| user.eq_ignore_ascii_case(&self.name))
        {
            return found;
        }
        users.push(&self.name);
        let mut scopes = scopes.to_vec();
        scopes.push(&self.nested);
        for (element, nodes, subcircuit) in &self.instances {
            let Some(used) = Body::find(&scopes, subcircuit) else {
                continue;
            };
            // Not understood, or an error of ngspice.
            if used.ports.len() != nodes.len() {
                continue;
            }
            let own = (used.ports.iter().zip(nodes))
                .filter(|(port, node)| is_gnd(port) && !is_ground(node))
                .map(|(_, node)| InnerGndPort {
                    within: self.name.clone(),
                    element: element.clone(),
                    subcircuit: used.name.clone(),
                    node: node.clone(),
                    port: self.port(node),
                });
            found.extend(own);
            for inner in used.inner_gnd_ports(&scopes, users) {
                match inner.port.map(|port| &nodes[port]) {
                    Some(node) if is_ground(node) => {}
                    Some(node) => found.push(InnerGndPort {
                        port: self.port(node),
                        ..inner
                    }),
                    None => found.push(inner),
                }
            }
        }
        users.pop();
        found
    }

    fn port(&self, node: &str) -> Option<usize> {
        (self.ports.iter()).position(|port| port.eq_ignore_ascii_case(node))
    }
}

/// Whether the node `name` is the ground.
fn is_ground(name: &str) -> bool {
    name == "0" || is_gnd(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spice_lib::SpiceLib;

    #[test]
    fn test_inner_gnd_ports() {
        let text = ".subckt TOP in ref com\n\
            X1 in mid INNER\nX2 in REF inner PARAMS: a=1\nX3 in 0 INNER\nX4 in gnd INNER\n\
            X5 in com MIDDLE\nX6 in 0 MIDDLE\nX7 in LOCAL\nX8 a b c INNER\nX9 a b UNKNOWN\n\
            .subckt LOCAL a\nX1 a q INNER\n.ends\n.ends\n\
            .subckt MIDDLE a c\nXM a c INNER\nXR a c MIDDLE\n.ends\n\
            .subckt INNER a GND params: a=0\nC1 a GND 1p\n.ends\n";
        let lib = SpiceLib::parse(text).unwrap();
        let found: Vec<_> = inner_gnd_ports("top", &lib.definitions)
            .into_iter()
            .map(|p| (p.within, p.element, p.node, p.port))
            .collect();
        let entry = |within: &str, element: &str, node: &str, port| {
            (
                within.to_string(),
                element.to_string(),
                node.to_string(),
                port,
            )
        };
        assert_eq!(
            found,
            [
                entry("TOP", "X1", "mid", None),
                entry("TOP", "X2", "REF", Some(1)),
                entry("MIDDLE", "XM", "c", Some(2)),
                entry("LOCAL", "X1", "q", None),
            ]
        );
        assert_eq!(inner_gnd_ports("INNER", &lib.definitions), []);
        assert_eq!(inner_gnd_ports("none", &lib.definitions), []);
    }

    /// A node with the name of the subcircuit is not taken for the subcircuit.
    #[test]
    fn test_inner_gnd_ports_with_a_node_named_like_the_subcircuit() {
        for params in ["", " a=1", " PARAMS: a=1", " params:a=1"] {
            let text = format!(
                ".subckt TOP INNER\nX1 INNER mid INNER{params}\n.ends\n\
                 .subckt INNER a GND params: a=0\nC1 a GND 1p\n.ends\n"
            );
            let lib = SpiceLib::parse(&text).unwrap();
            let found = inner_gnd_ports("TOP", &lib.definitions);
            let nodes: Vec<_> = found.iter().map(|port| port.node.as_str()).collect();
            assert_eq!(nodes, ["mid"], "{params:?}");
        }
    }

    #[test]
    fn test_floating_gnd_elements() {
        // Each checked with ngspice 44.2 (`listing e`).
        for line in [
            "CD in GND 4p",
            "  cd in Gnd 4p",
            "CODEMODEL1 in GND 4p",
            "LOAD in GND 1u",
            "ECHO1 out 0 in GND 2",
        ] {
            let text = format!(".subckt P in GND\nR1 in GND 1k\n{line}\n.ends\n");
            let name = line.split_whitespace().next().unwrap();
            assert_eq!(floating_gnd_elements(&text), [name], "{line}");
        }
        for line in [
            "CD in gnd 4p",
            "CD in\n+ GND 4p",
            "CD\tin GND 4p",
            "CDX in GND 4p",
            "CD in GND1 4p",
            "CD in 0 4p ; to GND",
            "* cd GND",
        ] {
            assert_eq!(floating_gnd_elements(line), [""; 0], "{line}");
        }
    }
}
