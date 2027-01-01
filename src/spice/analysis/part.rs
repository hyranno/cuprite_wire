//! The parts given to the probes: [`PartRef`], [`VoltageSourceRef`] and [`SourceRef`].

use std::{borrow::Cow, rc::Rc, sync::Arc};

#[cfg(doc)]
use crate::spice::{SpiceDeck, analysis::ProbeError, stress::StressReport};
use crate::{
    circuit::PinNodes,
    spice::{
        Ammeter, IndependentSource,
        sources::{AmmeterNodes, IndependentSourceNodes},
    },
    subcircuit::ProbePart,
};

/// A part given to [`SpiceDeck::device_parameter`] and [`StressReport::get`]:
///
/// - a reference to what [`CircuitBuilder::instantiate_part`] returned (`&r`). The part needs no
///   name, and a misspelled variable is a compile error.
/// - a [`ProbePart`] of a subcircuit, for a part inside it.
/// - its instance path, or for a device parameter also the name of its element (`&str`, `String`, ...):
///   for a part inside a subcircuit that does not pass it out.
///
/// A part must be one of the outermost circuit when it was built. Others are errors
/// ([`ProbeError`]), never another part.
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
/// let load = c.instantiate_part(Resistor0603::new("1k"));
/// c.connect(vin.p, load.p1);
/// c.connect(vin.n, load.p2);
/// c.label(vin.n, NetLabel::global("GND"));
/// let deck = c.build(&()).to_netlist()?.to_spice()?.deck();
/// assert_eq!(deck.current(&vin)?.expression(), "i(V1)");
/// assert_eq!(deck.source(&vin)?.element(), "V1");
/// assert_eq!(deck.device_parameter(&load, "p")?.expression(), "@R1[p]");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`CircuitBuilder::instantiate_part`]: crate::circuit::CircuitBuilder::instantiate_part
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a part",
    label = "neither a reference to an instantiated part nor its name",
    note = "give a reference to what `instantiate_part` returned (`&r`), a `ProbePart` of a subcircuit (`points.r`), or the instance path (`\"/sub/r1\"`)"
)]
pub trait PartRef: sealed::Sealed {}

/// A voltage source given to [`SpiceDeck::current`]: a reference to an instantiated
/// [`IndependentSource`] or [`Ammeter`] (`&vin`), a [`ProbePart`] of one, or a name, as in [`PartRef`].
///
/// Other parts are compile errors. A part of another type that has one voltage source is given by
/// its name.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a voltage source",
    label = "neither a reference to an instantiated voltage source nor its name",
    note = "give a reference to an instantiated `IndependentSource` or `Ammeter` (`&vin`), or its name (`\"V1\"`, `\"/sub/vin\"`)",
    note = "to measure the current of another part, put an `Ammeter` in series with it, or probe its `device_parameter`"
)]
pub trait VoltageSourceRef: sealed::Sealed {}

/// An independent source given to [`SpiceDeck::source`]: a reference to an instantiated
/// [`IndependentSource`] (`&vin`), a [`ProbePart`] of one, or a name, as in [`PartRef`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an independent source",
    label = "neither a reference to an instantiated independent source nor its name",
    note = "give a reference to an instantiated `IndependentSource` (`&vin`), or its name (`\"V1\"`, `\"/sub/vin\"`)"
)]
pub trait SourceRef: sealed::Sealed {}

impl<N: PinNodes> PartRef for &N {}
impl<P: ?Sized> PartRef for ProbePart<P> {}
impl<P: ?Sized> PartRef for &ProbePart<P> {}
impl VoltageSourceRef for &IndependentSourceNodes {}
impl VoltageSourceRef for &AmmeterNodes {}
impl SourceRef for &IndependentSourceNodes {}
impl VoltageSourceRef for ProbePart<IndependentSource> {}
impl VoltageSourceRef for &ProbePart<IndependentSource> {}
impl VoltageSourceRef for ProbePart<Ammeter> {}
impl VoltageSourceRef for &ProbePart<Ammeter> {}
impl SourceRef for ProbePart<IndependentSource> {}
impl SourceRef for &ProbePart<IndependentSource> {}

/// Implements the traits for a type of names and references to it. They are listed, since
/// an implementation for every `AsRef<str>` would overlap with that for every [`PinNodes`].
macro_rules! names {
    ($($name:ty),* $(,)?) => { $(
        names!(@one $name);
        names!(@one &$name);
    )* };
    (@one $name:ty) => {
        impl PartRef for $name {}
        impl VoltageSourceRef for $name {}
        impl SourceRef for $name {}
        impl sealed::Sealed for $name {
            fn given(&self) -> sealed::Given<'_> {
                sealed::Given::Name(self.as_ref())
            }
        }
    };
}

names!(&str, String, Cow<'_, str>, Box<str>, Rc<str>, Arc<str>);

pub(crate) mod sealed {
    use crate::{
        circuit::{Node, PartNodes, PinNodes},
        subcircuit::ProbePart,
    };

    /// How a part is given.
    pub enum Given<'a> {
        Name(&'a str),
        Nodes(&'a PartNodes),
        /// The node that stands for the first pin of a part in a subcircuit.
        Point(Option<Node>),
    }

    pub trait Sealed {
        fn given(&self) -> Given<'_>;
    }

    impl<N: PinNodes> Sealed for &N {
        fn given(&self) -> Given<'_> {
            Given::Nodes(self.nodes())
        }
    }

    impl<P: ?Sized> Sealed for ProbePart<P> {
        fn given(&self) -> Given<'_> {
            Given::Point(self.pin())
        }
    }

    impl<P: ?Sized> Sealed for &ProbePart<P> {
        fn given(&self) -> Given<'_> {
            Given::Point(self.pin())
        }
    }
}
