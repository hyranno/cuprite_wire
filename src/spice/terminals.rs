//! 0 V sources in series with the terminals of an element, which measure its currents.
//!
//! The stress check and the power budget need the power and the current of transistors and subcircuits. A subcircuit
//! has no device parameters, and those of some transistor models are wrong while they switch, so
//! the netlist measures at the terminals instead (see section 6.7 of
//! [SPICE Netlist Format](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/spice_netlist_format.md)).

use std::collections::{BTreeMap, HashSet};

/// The devices measured at their terminals, every node of which is a terminal.
pub(crate) const DEVICES: [char; 6] = ['Q', 'M', 'J', 'Z', 'S', 'X'];

/// A terminal of an element with a 0 V source in series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Terminal {
    /// The name of the source. Its current is the one into the terminal.
    pub(crate) source: String,
    /// The node of the net.
    pub(crate) net: String,
    /// The node between the source and the element.
    pub(crate) inner: String,
    /// The places of the terminal in the nodes of the element: several if a pin is used for
    /// several nodes, such as the source and the bulk of a MOSFET.
    pub(crate) places: Vec<usize>,
}

/// The names in use, in lowercase as ngspice compares them.
pub(crate) struct Names(HashSet<String>);

impl Names {
    pub(crate) fn new<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        Names(names.map(str::to_ascii_lowercase).collect())
    }

    /// `name`, with `_` appended until it is not in use; it is in use from now on.
    fn unused(&mut self, mut name: String) -> String {
        while !self.0.insert(name.to_ascii_lowercase()) {
            name.push('_');
        }
        name
    }
}

/// The terminals of the element `element` with the pins `pins` on the nodes `nodes`.
pub(crate) fn terminals(
    element: &str,
    pins: &[String],
    nodes: &[String],
    element_names: &mut Names,
    node_names: &mut Names,
) -> Vec<Terminal> {
    let mut places: BTreeMap<&str, usize> = BTreeMap::new();
    let mut terminals: Vec<Terminal> = Vec::new();
    for (place, (pin, net)) in pins.iter().zip(nodes).enumerate() {
        let number = terminals.len() + 1;
        let index = *places.entry(pin).or_insert(number - 1);
        if index < terminals.len() {
            terminals[index].places.push(place);
            continue;
        }
        terminals.push(Terminal {
            source: element_names.unused(format!("V{element}_sense{number}")),
            net: net.clone(),
            inner: node_names.unused(format!("{element}_sense{number}")),
            places: vec![place],
        });
    }
    terminals
}

/// The `.ic` or `.nodeset` lines that give the inner nodes of `terminals` the voltages `directive`
/// gives their nets.
///
/// An analysis with `uic` starts from the voltages of the nodes: without them, the capacitances of
/// the element would start from 0 V.
pub(crate) fn initial_voltages<'a>(
    directive: &str,
    terminals: impl Iterator<Item = &'a Terminal> + Clone,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut command = None;
    for line in directive.lines() {
        let line = line.trim_start();
        let rest = if let Some(rest) = line.strip_prefix('+') {
            rest
        } else {
            let (word, rest) = line.split_at(line.find(char::is_whitespace).unwrap_or(line.len()));
            command = [".ic", ".nodeset"]
                .into_iter()
                .find(|c| word.eq_ignore_ascii_case(c));
            rest
        };
        let Some(command) = command else { continue };
        for (node, value) in node_voltages(rest) {
            for terminal in terminals.clone() {
                if terminal.net.eq_ignore_ascii_case(node) {
                    lines.push(format!("{command} v(\"{}\")={value}", terminal.inner));
                }
            }
        }
    }
    lines
}

/// The nodes and the values of `v(<node>)=<value> ...`.
fn node_voltages(mut text: &str) -> Vec<(&str, &str)> {
    let mut voltages = Vec::new();
    while let Some(start) = text.find(['v', 'V']) {
        text = &text[start + 1..];
        let Some((node, rest)) = text
            .trim_start()
            .strip_prefix('(')
            .and_then(|rest| rest.split_once(')'))
        else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        // An expression can have spaces.
        let end = if value.starts_with('{') {
            value.find('}').map(|end| end + 1)
        } else {
            value.find(char::is_whitespace)
        };
        let (value, rest) = value.split_at(end.unwrap_or(value.len()));
        if !value.is_empty() {
            voltages.push((node.trim().trim_matches('"'), value));
        }
        text = rest;
    }
    voltages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Names {
        Names::new(names.iter().copied())
    }

    #[test]
    fn test_terminals() {
        let strings = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let pins = strings(&["D", "G", "S", "S"]);
        let nodes = strings(&["/OUT", "/OUT", "0", "0"]);
        let terminals = terminals(
            "MQ1",
            &pins,
            &nodes,
            &mut names(&["MQ1", "vmq1_SENSE2"]),
            &mut names(&["/OUT", "0", "mq1_sense1", "MQ1_sense1_"]),
        );
        let found: Vec<(&str, &str, &str, &[usize])> = terminals
            .iter()
            .map(|t| {
                (
                    t.source.as_str(),
                    t.net.as_str(),
                    t.inner.as_str(),
                    t.places.as_slice(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("VMQ1_sense1", "/OUT", "MQ1_sense1__", &[0][..]),
                ("VMQ1_sense2_", "/OUT", "MQ1_sense2", &[1]),
                ("VMQ1_sense3", "0", "MQ1_sense3", &[2, 3]),
            ]
        );
    }

    #[test]
    fn test_initial_voltages() {
        let terminal = |net: &str, inner: &str| Terminal {
            source: format!("V{inner}"),
            net: net.into(),
            inner: inner.into(),
            places: vec![0],
        };
        let terminals = [
            terminal("/v", "a"),
            terminal("/OUT", "b"),
            terminal("/v", "c"),
        ];
        let lines = |directive| initial_voltages(directive, terminals.iter());
        assert_eq!(
            lines(".IC V(\"/v\")=5 v( /out ) = {2 * x} v(/other)=1"),
            [".ic v(\"a\")=5", ".ic v(\"c\")=5", ".ic v(\"b\")={2 * x}"]
        );
        assert_eq!(
            lines(".options reltol=1e-4\n.nodeset\n+ v(/out)=1m\n.tran 1u 1m\n+ v(/out)=3"),
            [".nodeset v(\"b\")=1m"]
        );
        assert!(lines(".ic v(/out)").is_empty());
        assert!(lines("").is_empty());
    }
}
