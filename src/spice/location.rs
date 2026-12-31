//! Where the nodes that ngspice names in its messages are in the circuit.

use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

use crate::{
    netlist::{Component, Net},
    spice::SpiceNetlist,
};

/// Where a node that ngspice names in a message is in the circuit: from
/// [`Simulation::warning_nodes`](crate::spice::Simulation::warning_nodes), or in
/// [`SimulationError::Ngspice`](crate::spice::SimulationError::Ngspice). `Display` writes it in one
/// line:
///
/// ```text
/// the node "/mid" is the net "/MID": pin 2 of C1 (/c1), pin 1 of C2 (/c2)
/// the node "xu1.mid" belongs to U1 (/amp/u1)
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodeLocation {
    /// The node as ngspice writes it, e.g. `/mid`, `xu1.mid` (a node inside a model) or
    /// `v1#branch` (the current of a voltage source).
    pub node: String,
    /// The net of the node; `None` for a node of a part, such as one inside its model.
    pub net: Option<String>,
    /// The parts with a pin on the net, also those that are not simulated, or the part the
    /// node belongs to.
    pub parts: Vec<NodePart>,
}

/// A part at a [`NodeLocation`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NodePart {
    /// The instance path ([`Component::instance_path`]).
    pub instance: String,
    /// The reference, e.g. `C1`.
    pub ref_name: String,
    /// The IDs of its pins on the net, or the pin that the node was added at with
    /// [`SpiceNetlist::with_series`]; empty for a node of the part itself.
    pub pins: Vec<String>,
    /// Whether the part has SPICE elements. One without may be why the node floats.
    pub simulated: bool,
}

impl fmt::Display for NodeLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// A supply net has hundreds of parts.
        const SHOWN: usize = 8;
        write!(f, "the node {:?} ", self.node)?;
        match &self.net {
            Some(net) => write!(f, "is the net {net:?}: ")?,
            None => f.write_str("belongs to ")?,
        }
        for (i, part) in self.parts.iter().take(SHOWN).enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            match part.pins.as_slice() {
                [] => {}
                [pin] => write!(f, "pin {pin} of ")?,
                pins => write!(f, "pins {} of ", pins.join(" "))?,
            }
            let note = if part.simulated {
                ""
            } else {
                ", not simulated"
            };
            write!(f, "{} ({}{note})", part.ref_name, part.instance)?;
        }
        if self.parts.len() > SHOWN {
            write!(f, ", ... and {} more parts", self.parts.len() - SHOWN)?;
        }
        Ok(())
    }
}

/// The parts of each of `nets`, keyed by the net name. `simulated` has the
/// instance paths of the parts with elements.
pub(crate) fn parts_of_nets<'a>(
    nets: impl Iterator<Item = &'a Net>,
    components: &[Component],
    simulated: &HashSet<&str>,
) -> BTreeMap<String, Vec<NodePart>> {
    nets.map(|net| {
        let mut parts: Vec<NodePart> = Vec::new();
        let mut last = None;
        for node in &net.nodes {
            // The nodes are sorted by the component.
            if last != Some(node.component) {
                last = Some(node.component);
                let component = &components[node.component];
                let instance = component.instance_path();
                parts.push(NodePart {
                    simulated: simulated.contains(instance.as_str()),
                    instance,
                    ref_name: component.ref_name.clone(),
                    pins: Vec::new(),
                });
            }
            if let Some(part) = parts.last_mut() {
                part.pins.push(node.pin_id.clone());
            }
        }
        (net.name.clone(), parts)
    })
    .collect()
}

/// The locations of the nodes that `messages` of ngspice name, each once, in order.
pub(crate) fn locate<'a>(
    netlist: &SpiceNetlist,
    messages: impl IntoIterator<Item = &'a str>,
) -> Vec<NodeLocation> {
    let mut seen = HashSet::new();
    (messages.into_iter())
        .flat_map(named_nodes)
        .filter(|node| seen.insert(node.to_ascii_lowercase()))
        .filter_map(|node| netlist.locate(node))
        .collect()
}

/// The nodes and elements that `message` of ngspice is about, as ngspice 44.2 writes them:
/// `singular matrix:  check node a`, `singular matrix:  check nodes a and b`, `trouble with node "a"`,
/// `trouble with dm-instance d1`.
fn named_nodes(message: &str) -> Vec<&str> {
    fn word(text: &str) -> &str {
        text.split_whitespace().next().unwrap_or_default()
    }
    let after = |text: &str| message.split_once(text).map(|(_, rest)| rest);
    let names = if let Some(rest) = after("check nodes ") {
        let mut words = rest.split_whitespace();
        [words.next(), words.nth(1)].into_iter().flatten().collect()
    } else if let Some(rest) = after("check node ") {
        vec![word(rest)]
    } else if let Some(rest) = after("trouble with node \"") {
        rest.split_once('"')
            .map(|(name, _)| name)
            .into_iter()
            .collect()
    } else if let Some(rest) = after("trouble with ").and_then(|r| r.split_once("-instance ")) {
        vec![word(rest.1)]
    } else {
        Vec::new()
    };
    names.into_iter().filter(|name| !name.is_empty()).collect()
}

/// Whether `node`, as ngspice names it, belongs to the element `element`: the element itself, a
/// node inside its subcircuit (`xu1.mid`), an element there (`d.xu1.d1`), or a quantity of one of
/// these (`v1#branch`, `v.xu1.v5#branch`).
pub(crate) fn belongs_to(node: &str, element: &str) -> bool {
    let starts = |node: &str| {
        let Some((head, rest)) = node.split_at_checked(element.len()) else {
            return false;
        };
        head.eq_ignore_ascii_case(element) && (rest.is_empty() || rest.starts_with(['.', '#']))
    };
    // An element in a subcircuit has its device letter before the path.
    starts(node)
        || (node.split_once('.')).is_some_and(|(device, path)| device.len() == 1 && starts(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_named_nodes() {
        let cases: [(&str, &[&str]); 8] = [
            ("Warning: singular matrix:  check node /mid", &["/mid"]),
            (
                "Warning: singular matrix:  check nodes a and xu1.b",
                &["a", "xu1.b"],
            ),
            (
                "doAnalyses: TRAN:  Timestep too small; initial timepoint: trouble with node \"a\"",
                &["a"],
            ),
            (
                "doAnalyses: TRAN:  Timestep too small; time = 1e-06: trouble with dm-instance d.x1.d1",
                &["d.x1.d1"],
            ),
            (
                "doAnalyses: OP:  Timestep too small; cause unrecorded.",
                &[],
            ),
            ("Warning: source stepping failed", &[]),
            ("singular matrix:  check node ", &[]),
            ("trouble with node \"a", &[]),
        ];
        for (message, nodes) in cases {
            assert_eq!(named_nodes(message), nodes, "{message}");
        }
    }

    #[test]
    fn test_belongs_to() {
        for node in [
            "xu1",
            "xu1.mid",
            "xu1.x2.q",
            "d.xu1.d1",
            "v.xu1.v5#branch",
            "xu1#a",
        ] {
            assert!(belongs_to(node, "XU1"), "{node}");
        }
        for node in ["xu10.mid", "xu", "a.b.xu1.mid", "é", "xé1.a", "/xu1.mid"] {
            assert!(!belongs_to(node, "XU1"), "{node}");
        }
        assert!(belongs_to("v1#branch", "V1"));
    }

    #[test]
    fn test_long_location() {
        let part = |i: usize| NodePart {
            instance: format!("/r{i}"),
            ref_name: format!("R{i}"),
            pins: vec!["1".into(), "2".into()],
            simulated: i != 1,
        };
        let location = NodeLocation {
            node: "+5v".into(),
            net: Some("+5V".into()),
            parts: (1..=10).map(part).collect(),
        };
        let text = location.to_string();
        assert!(
            text.starts_with(
                "the node \"+5v\" is the net \"+5V\": pins 1 2 of R1 (/r1, not simulated), \
                 pins 1 2 of R2 (/r2), "
            ),
            "{text}"
        );
        assert!(text.ends_with("R8 (/r8), ... and 2 more parts"), "{text}");
        let location = NodeLocation {
            parts: (1..=8).map(part).collect(),
            ..location
        };
        let text = location.to_string();
        assert!(text.ends_with("pins 1 2 of R8 (/r8)"), "{text}");
    }
}
