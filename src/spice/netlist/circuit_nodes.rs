//! The nets and the parts of the nodes of a circuit, to find what a [`Node`] or a part is in the
//! SPICE netlist.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use petgraph::graph::NodeIndex;

use crate::{
    circuit::{Node, NodeOwners, NotOwned},
    netlist::Netlist,
    spice::{
        analysis::{Given, GivenPart, ProbeError},
        netlist::PartPinError,
    },
};

/// The nets and the parts of the [`Node`]s of the circuit a [`SpiceNetlist`] was made from.
///
/// [`SpiceNetlist`]: super::SpiceNetlist
#[derive(Debug)]
pub(crate) struct CircuitNodes {
    owners: Arc<NodeOwners>,
    /// The nets with nodes of the outermost circuit.
    nets: Vec<NodeNet>,
    /// The index in `nets` of the net of each node of the outermost circuit that is on a net with
    /// a part pin.
    net_of: HashMap<NodeIndex, usize>,
    /// The instance paths of the parts with a pin in `pin_of`.
    instances: Vec<String>,
    /// The index in `instances` of the part, and the pin ID, of each node that is a pin
    /// ([`Component::circuit_nodes`]).
    ///
    /// [`Component::circuit_nodes`]: crate::netlist::Component::circuit_nodes
    pin_of: HashMap<NodeIndex, (usize, String)>,
}

#[derive(Debug)]
struct NodeNet {
    name: String,
    /// The SPICE node name, if an element uses the net.
    spice_node: Option<String>,
}

impl CircuitNodes {
    /// The nets of `netlist`, with the SPICE node names `nodes` of those used by an element.
    pub(super) fn new(netlist: &Netlist, nodes: &BTreeMap<usize, String>) -> Self {
        let mut nets = Vec::new();
        let mut net_of = HashMap::new();
        for (i, net) in netlist.nets.iter().enumerate() {
            if net.circuit_nodes.is_empty() {
                continue;
            }
            net_of.extend(net.circuit_nodes.iter().map(|&node| (node, nets.len())));
            nets.push(NodeNet {
                name: net.name.clone(),
                spice_node: nodes.get(&i).cloned(),
            });
        }
        let mut instances = Vec::new();
        let mut pin_of = HashMap::new();
        for component in &netlist.components {
            if component.circuit_nodes.is_empty() {
                continue;
            }
            let pins = component.circuit_nodes.iter();
            pin_of.extend(pins.map(|(node, pin)| (*node, (instances.len(), pin.clone()))));
            instances.push(component.instance_path());
        }
        CircuitNodes {
            owners: Arc::clone(&netlist.node_owners),
            nets,
            net_of,
            instances,
            pin_of,
        }
    }

    /// The name `part` is given by, or the instance path of the part with its nodes.
    pub(crate) fn part_name<'a>(&'a self, part: &'a impl GivenPart) -> Result<&'a str, ProbeError> {
        let (pin, without_pin) = match part.given() {
            Given::Name(name) => return Ok(name),
            // A caller may have removed the component from the public field of the netlist.
            Given::Nodes(nodes) => {
                let pin = nodes.iter().next().map(|(_, node)| node);
                (pin, ProbeError::ForeignPart)
            }
            // The point is a node of this circuit also if the part in the subcircuit has no pins.
            Given::Point(pin) => (pin, ProbeError::PartWithoutPins),
        };
        let node = pin.ok_or(ProbeError::PartWithoutPins)?;
        let index = self.owners.index_of(node).map_err(|reason| match reason {
            NotOwned::Foreign => ProbeError::ForeignPart,
            NotOwned::InSubcircuit => ProbeError::PartInSubcircuit,
            NotOwned::AddedLater => ProbeError::PartAddedLater,
        })?;
        let (instance, _) = self.pin_of.get(&index).ok_or(without_pin)?;
        Ok(&self.instances[*instance])
    }

    /// The instance path of the part and the ID of the pin that `node` is.
    pub(super) fn find_pin(&self, node: Node) -> Result<(&str, &str), PartPinError> {
        let index = self.owners.index_of(node).map_err(|reason| match reason {
            NotOwned::Foreign => PartPinError::Probe(ProbeError::ForeignNode),
            NotOwned::InSubcircuit => PartPinError::PinInSubcircuit,
            NotOwned::AddedLater => PartPinError::Probe(ProbeError::NodeAddedLater),
        })?;
        let (instance, pin) = self.pin_of.get(&index).ok_or(PartPinError::NotAPin)?;
        Ok((&self.instances[*instance], pin))
    }

    /// The names of the net of `node` and of its SPICE node.
    pub(super) fn find_node(&self, node: Node) -> Result<(&str, &str), ProbeError> {
        let index = self.owners.index_of(node).map_err(|reason| match reason {
            NotOwned::Foreign => ProbeError::ForeignNode,
            NotOwned::InSubcircuit => ProbeError::NodeInSubcircuit,
            NotOwned::AddedLater => ProbeError::NodeAddedLater,
        })?;
        let net = (self.net_of.get(&index)).ok_or(ProbeError::NodeWithoutPins)?;
        let net = &self.nets[*net];
        match &net.spice_node {
            Some(spice_node) => Ok((&net.name, spice_node)),
            None => Err(ProbeError::UnknownNet(net.name.clone())),
        }
    }
}
