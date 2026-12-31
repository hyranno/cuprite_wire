//! The nets given to the probes: [`NetRef`].

use super::ProbeError;
#[cfg(doc)]
use crate::spice::SpiceDeck;
use crate::{circuit::Node, spice::SpiceNetlist, subcircuit::ProbePoint};

/// A net given to the probes of a [`SpiceDeck`] and to [`SpiceNetlist::node`]:
///
/// - a [`Node`] of the circuit that was built, such as the pin of a part (`amp.out`), or a node that
///   [`CircuitBuilder::add_node`] or [`CircuitBuilder::instantiate_subcircuit`] returned. The net
///   needs no label, and a misspelled pin is a compile error.
/// - a [`ProbePoint`] of a subcircuit, for a net inside it.
/// - its name (`&str`, `String`, anything `AsRef<str>`): for a net
///   inside a subcircuit, by a label or an alias ([`CircuitBuilder::sim_alias`]).
///
/// To put several of them in one list, make them an [`AnyNet`].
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
impl NetRef for ProbePoint {}
impl NetRef for &ProbePoint {}
impl NetRef for AnyNet {}
impl NetRef for &AnyNet {}

/// Any [`NetRef`], for a list with nodes, probe points and names:
///
/// ```
/// # use cuprite_wire::{
/// #     basic::Resistor0603,
/// #     circuit::CircuitBuilder,
/// #     naming::NetLabel,
/// #     spice::{IndependentSource, analysis::AnyNet},
/// # };
/// # let mut c = CircuitBuilder::<()>::new();
/// # let vin = c.instantiate_part(IndependentSource::voltage(5.0));
/// # let load = c.instantiate_part(Resistor0603::new("1k"));
/// # c.connect(vin.p, load.p1);
/// # c.connect(load.p2, vin.n);
/// # c.label(vin.p, NetLabel::local("IN"));
/// # c.label(vin.n, NetLabel::global("GND"));
/// # let mut deck = c.build(&()).to_netlist()?.to_spice()?.deck();
/// let initial: [(AnyNet, f64); 2] = [(load.p1.into(), 5.0), ("/IN".into(), 5.0)];
/// for (net, volts) in initial {
///     deck = deck.initial_condition(net, volts)?;
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnyNet(Net);

/// What an [`AnyNet`] is. Not its public form: its variants would make the compiler write the full paths of
/// the types with the same names in errors.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Net {
    Node(Node),
    Point(ProbePoint),
    Name(String),
}

impl From<Node> for AnyNet {
    fn from(node: Node) -> Self {
        AnyNet(Net::Node(node))
    }
}

impl From<ProbePoint> for AnyNet {
    fn from(point: ProbePoint) -> Self {
        AnyNet(Net::Point(point))
    }
}

impl From<&str> for AnyNet {
    fn from(name: &str) -> Self {
        AnyNet(Net::Name(name.to_string()))
    }
}

impl From<String> for AnyNet {
    fn from(name: String) -> Self {
        AnyNet(Net::Name(name))
    }
}

mod sealed {
    use super::{AnyNet, Net, Node, ProbeError, ProbePoint, SpiceNetlist};

    pub trait Sealed {
        /// The names of the net and of its SPICE node in `netlist`. That of the node borrows only from
        /// `netlist`, for [`SpiceNetlist::node`], which takes the net by value.
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError>;
    }

    impl<T: AsRef<str>> Sealed for T {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            let net = self.as_ref();
            Ok((net, netlist.find_net(net)?))
        }
    }

    impl Sealed for Node {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            netlist.find_node(*self)
        }
    }

    impl Sealed for &Node {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            netlist.find_node(**self)
        }
    }

    impl Sealed for ProbePoint {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            netlist.find_node(self.node())
        }
    }

    impl Sealed for &ProbePoint {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            netlist.find_node(self.node())
        }
    }

    impl Sealed for AnyNet {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            match &self.0 {
                Net::Node(node) => node.find_in(netlist),
                Net::Point(point) => point.find_in(netlist),
                Net::Name(name) => name.find_in(netlist),
            }
        }
    }

    impl Sealed for &AnyNet {
        fn find_in<'a, 'n: 'a>(
            &'a self,
            netlist: &'n SpiceNetlist,
        ) -> Result<(&'a str, &'n str), ProbeError> {
            (**self).find_in(netlist)
        }
    }
}
