//! Which [`Node`]s are those of a built circuit.

use petgraph::graph::NodeIndex;

use super::{BuilderId, Node};

/// The builders whose nodes are in a built circuit. The nodes of the outermost circuit keep their
/// indices when the subcircuits are merged into it, so a [`Node`] of it can still be found.
#[derive(Debug, Clone)]
pub(crate) struct NodeOwners {
    /// The builder of the outermost circuit and those it was cloned from, oldest first, each with the
    /// number of its nodes that are in the circuit. [`CircuitBuilder::build`] expands a clone, so
    /// the builder it was called on is one of them, with its nodes at that time.
    ///
    /// [`CircuitBuilder::build`]: super::CircuitBuilder::build
    own: Vec<(BuilderId, usize)>,
    /// The builders of the subcircuits.
    subcircuits: Vec<BuilderId>,
}

/// Why a [`Node`] is not one of the outermost circuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotOwned {
    /// It is of a builder that has nothing to do with the circuit.
    Foreign,
    /// It is inside a subcircuit.
    InSubcircuit,
    /// Its builder made it after the circuit was built, or after the clone that was built.
    AddedLater,
}

impl NodeOwners {
    /// The owners of the nodes of a circuit without subcircuits.
    pub(super) fn new(own: Vec<(BuilderId, usize)>) -> Self {
        NodeOwners {
            own,
            subcircuits: Vec::new(),
        }
    }

    /// Adds those of a subcircuit merged into the circuit.
    pub(super) fn add_subcircuit(&mut self, other: NodeOwners) {
        let own = other.own.into_iter().map(|(id, _)| id);
        self.subcircuits.extend(own.chain(other.subcircuits));
    }

    /// The number of nodes of the outermost circuit, which are the first ones of the built circuit.
    pub(crate) fn node_count(&self) -> usize {
        self.own.last().map_or(0, |&(_, count)| count)
    }

    /// The index of `node` in the built circuit.
    pub(crate) fn index_of(&self, node: Node) -> Result<NodeIndex, NotOwned> {
        if let Some(&(_, count)) = self.own.iter().find(|(id, _)| *id == node.builder) {
            return if node.index.index() < count {
                Ok(node.index)
            } else {
                Err(NotOwned::AddedLater)
            };
        }
        if self.subcircuits.contains(&node.builder) {
            Err(NotOwned::InSubcircuit)
        } else {
            Err(NotOwned::Foreign)
        }
    }
}
