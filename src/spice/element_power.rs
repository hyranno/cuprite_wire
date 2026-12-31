//! What to record for the power of an element: shared by the [stress check](super::stress) and the
//! [power budget](super::power).

use std::collections::BTreeMap;

use crate::spice::{
    GROUND, SpiceNetlist,
    analysis::{Probe, ProbeError},
    netlist::SimulatedElement,
    terminals::DEVICES,
};

/// The records of a node voltage: the index of its probe, or `None` for the ground.
pub(super) type NodeProbe = Option<usize>;

/// What is recorded for a power term of a part.
#[derive(Debug, Clone)]
pub(super) enum PowerTerm {
    /// The power of a resistor, `@r[p]`.
    Resistor(usize),
    /// The current of an element from its first node to its second (`@d[id]` of a diode), times the
    /// voltage between them.
    Branch {
        current: usize,
        nodes: [NodeProbe; 2],
    },
    /// The current into a terminal times its voltage.
    Terminal { current: usize, node: usize },
}

impl PowerTerm {
    /// The power, from the recorded `value(probe)`.
    pub(super) fn power(&self, value: impl Fn(usize) -> f64) -> f64 {
        let node = |node: NodeProbe| node.map_or(0.0, &value);
        match *self {
            PowerTerm::Resistor(p) => value(p),
            PowerTerm::Branch { current, nodes } => {
                value(current) * (node(nodes[0]) - node(nodes[1]))
            }
            PowerTerm::Terminal { current, node } => value(current) * value(node),
        }
    }
}

/// The probes of a check or a budget, each recorded once.
#[derive(Default)]
pub(super) struct ProbeSet {
    pub(super) probes: Vec<Probe>,
    index: BTreeMap<String, usize>,
}

impl ProbeSet {
    pub(super) fn add(&mut self, probe: Probe) -> usize {
        let next = self.probes.len();
        let index = *self
            .index
            .entry(probe.expression().to_string())
            .or_insert(next);
        if index == next {
            self.probes.push(probe);
        }
        index
    }

    /// Adds the voltage of `node`, a node of `netlist`.
    pub(super) fn add_node(
        &mut self,
        netlist: &SpiceNetlist,
        node: &str,
    ) -> Result<NodeProbe, ProbeError> {
        if node == GROUND {
            Ok(None)
        } else if node.contains('$') {
            Err(ProbeError::UnsupportedNode {
                net: netlist.net_of_node(node).unwrap_or(node).to_string(),
                node: node.to_string(),
            })
        } else {
            Ok(Some(self.add(Probe::node_voltage(node))))
        }
    }
}

/// What to record for the power of an element.
pub(super) enum ElementPower {
    /// The power it dissipates, or delivers if negative.
    Dissipated(Vec<PowerTerm>),
    /// The power into the energy a capacitor or an inductor stores.
    Stored(PowerTerm),
    /// Nothing: it is of a device that has to be measured at its terminals, and is not.
    NoTerminals,
    /// Nothing: ngspice does not tell the current of such an element.
    Unknown,
}

/// What to record for the power of `element`.
pub(super) fn element_power(
    set: &mut ProbeSet,
    netlist: &SpiceNetlist,
    element: &SimulatedElement<'_>,
) -> Result<ElementPower, ProbeError> {
    if !element.terminals.is_empty() {
        let mut terms = Vec::new();
        for terminal in element.terminals {
            // A current into the ground carries no power.
            if let Some(node) = set.add_node(netlist, &terminal.net)? {
                let current = set.add(Probe::source_current(&terminal.source));
                terms.push(PowerTerm::Terminal { current, node });
            }
        }
        return Ok(ElementPower::Dissipated(terms));
    }
    // The name starts with the letter of the device.
    let device = element.name.chars().next().map(|c| c.to_ascii_uppercase());
    let parameter = |parameter| Probe::device_parameter(element.name, parameter);
    let current = match device {
        Some('R') => {
            let power = set.add(parameter("p"));
            return Ok(ElementPower::Dissipated(vec![PowerTerm::Resistor(power)]));
        }
        // `@d[p]` of a diode is infinite, and `@i[p]` and `@i[c]` of a source with a waveform are 0
        // (ngspice 44.2).
        Some('D') => parameter("id"),
        Some('I') => parameter("current"),
        Some('V') => Probe::source_current(element.name),
        Some('B' | 'E' | 'F' | 'G' | 'H' | 'W' | 'C' | 'L') => parameter("i"),
        Some(device) if DEVICES.contains(&device) => return Ok(ElementPower::NoTerminals),
        _ => return Ok(ElementPower::Unknown),
    };
    let [from, to, ..] = element.nodes else {
        return Ok(ElementPower::Unknown);
    };
    let term = PowerTerm::Branch {
        current: set.add(current),
        nodes: [set.add_node(netlist, from)?, set.add_node(netlist, to)?],
    };
    Ok(if matches!(device, Some('C' | 'L')) {
        ElementPower::Stored(term)
    } else {
        ElementPower::Dissipated(vec![term])
    })
}
