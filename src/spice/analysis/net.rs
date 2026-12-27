//! The nets given to the probes: [`NetRef`].

use super::ProbeError;
#[cfg(doc)]
use crate::spice::SpiceDeck;
use crate::{circuit::Node, spice::SpiceNetlist};

/// A net given to the probes of a [`SpiceDeck`]:
///
/// - a [`Node`] of the circuit that was built, such as the pin of a part (`amp.out`), or a node that
///   [`CircuitBuilder::add_node`] or [`CircuitBuilder::instantiate_subcircuit`] returned. The net
///   needs no label, and a misspelled pin is a compile error.
/// - its name (`&str`, `String`, anything `AsRef<str>`), as in [`SpiceNetlist::node`]: for a net
///   inside a subcircuit, by a label or an alias ([`CircuitBuilder::sim_alias`]).
///
/// A node must be one of the outermost circuit when it was built. Others are errors
/// ([`ProbeError`]), never another net.
///
/// ```
/// use cuprite_wire::{
///     basic::Resistor0603,
///     circuit::CircuitBuilder,
///     naming::NetLabel,
///     spice::IndependentSource,
/// };
///
/// let mut c = CircuitBuilder::<()>::new();
/// let vin = c.instantiate_part(IndependentSource::voltage(5.0));
/// let top = c.instantiate_part(Resistor0603::new("1k"));
/// let bottom = c.instantiate_part(Resistor0603::new("1k"));
/// c.connect(vin.p, top.p1);
/// c.connect(top.p2, bottom.p1);
/// c.connect(bottom.p2, vin.n);
/// c.label(vin.n, NetLabel::global("GND"));
/// let deck = c.build(&()).to_netlist()?.to_spice()?.deck();
/// // The two pins are on the same net, which has no label.
/// assert_eq!(deck.voltage(top.p2)?, deck.voltage(bottom.p1)?);
/// let across = deck.voltage_between(top.p1, top.p2)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`CircuitBuilder::add_node`]: crate::circuit::CircuitBuilder::add_node
/// [`CircuitBuilder::instantiate_subcircuit`]: crate::circuit::CircuitBuilder::instantiate_subcircuit
/// [`CircuitBuilder::sim_alias`]: crate::circuit::CircuitBuilder::sim_alias
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a net to probe",
    label = "neither a node nor the name of a net",
    note = "give a node, such as a pin of a part (`amp.out`), or the name of a net (`\"/OUT\"`)"
)]
pub trait NetRef: sealed::Sealed {}

impl<T: AsRef<str>> NetRef for T {}
impl NetRef for Node {}
impl NetRef for &Node {}

mod sealed {
    use super::{Node, ProbeError, SpiceNetlist};

    pub trait Sealed {
        /// The names of the net and of its SPICE node in `netlist`.
        fn find_in<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), ProbeError>;
    }

    impl<T: AsRef<str>> Sealed for T {
        fn find_in<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), ProbeError> {
            let net = self.as_ref();
            match netlist.node(net) {
                Some(node) => Ok((net, node)),
                None => Err(ProbeError::UnknownNet(net.to_string())),
            }
        }
    }

    impl Sealed for Node {
        fn find_in<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), ProbeError> {
            netlist.find_node(*self)
        }
    }

    impl Sealed for &Node {
        fn find_in<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a str), ProbeError> {
            netlist.find_node(**self)
        }
    }
}
