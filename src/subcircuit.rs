//! Reusable subcircuits: [`SubcircuitGenerator`] and the [`Interface`] of its nodes.
//!
//! See the guide [Describing circuits](https://github.com/hyranno/cuprite_wire/blob/main/doc/circuits.md#31-subcircuits).

use std::{
    fmt::Debug,
    hash::{Hash, Hasher},
    marker::PhantomData,
};

use dyn_clone::DynClone;
use petgraph::graph::NodeIndex;

use crate::{
    circuit::{CircuitBuilder, ExpandedCircuit, Node, PinNodes},
    naming::{HierPath, short_type_name},
    parts::Part,
    trace::Loc,
};

/// Derives [`Interface`] for a struct with one type parameter `T`, whose fields have the type `T`, that
/// of another interface (`SpiPorts<T>`), or an array of them.
pub use cuprite_wire_macros::Interface;
/// Derives [`ProbePoints`] for a struct whose fields are [`ProbePoint`]s, [`ProbePart`]s, other structs
/// that derive it, or arrays of them.
pub use cuprite_wire_macros::ProbePoints;

/// The interface of a subcircuit: the nodes the circuit around it connects to, in a fixed order.
///
/// A subcircuit's interface is usually a struct generic over the type of its fields, deriving this
/// trait. The same struct holds the nodes inside the subcircuit, the nodes of an instance in the
/// circuit around it, and other values per node, such as the pin types given to
/// [`check_subcircuit`](crate::erc::check_subcircuit):
///
/// ```
/// use cuprite_wire::{circuit::Node, subcircuit::Interface};
///
/// #[derive(Interface)]
/// pub struct FollowerPorts<T = Node> {
///     pub input: T,
///     pub output: T,
///     pub vcc: T,
///     pub gnd: T,
/// }
/// ```
///
/// It is also implemented for arrays (`[Node; 2]`) and for `()` (no interface).
///
/// A field can also be another interface or an array, for the signals that belong together: a bus, or
/// the pins of a connector. [`connect_interface`](CircuitBuilder::connect_interface) connects such a
/// group as a whole. Its values are in the place of the field in the order, with the path to them as
/// their names:
///
/// ```
/// # use cuprite_wire::{circuit::Node, subcircuit::Interface};
/// #[derive(Interface)]
/// pub struct I2cPorts<T = Node> {
///     pub sda: T,
///     pub scl: T,
/// }
///
/// #[derive(Interface)]
/// pub struct McuPorts<T = Node> {
///     pub sensors: [I2cPorts<T>; 2],
///     pub leds: [T; 2],
///     pub gnd: T,
/// }
///
/// assert_eq!(
///     McuPorts::<Node>::names(),
///     ["sensors.0.sda", "sensors.0.scl", "sensors.1.sda", "sensors.1.scl", "leds.0", "leds.1", "gnd"]
/// );
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an interface of `{T}`",
    note = "derive `Interface` for a struct such as `struct Ports<T = Node> {{ input: T, output: T }}`, or use an array of nodes",
    note = "an array of interfaces can be a field of such a struct, but not an interface by itself"
)]
pub trait Interface<T = Node>: Sized {
    /// The same interface holding `U`s.
    type With<U>: Interface<U>;

    /// Creates the interface from its values in order: `f(0)`, `f(1)`, ...
    fn from_fn(f: impl FnMut(usize) -> T) -> Self;

    /// The values in order.
    fn values(&self) -> Vec<&T>;

    /// The names of the values in order: the field names, or the indices of an array. Those in a field
    /// that is an interface or an array follow the name of the field and a `.` (`spi.miso`, `leds.0`).
    /// The name of a field `r#in` is `in`.
    fn names() -> Vec<String>;

    /// The value named `name` in [`names`](Interface::names), if any, e.g. `value("spi.miso")`.
    ///
    /// Not named `get`, which would hide `get(index)` of arrays (slices) wherever the trait is in
    /// scope.
    ///
    /// Useful to wire a subcircuit from a table of names, such as a pin assignment:
    ///
    /// ```
    /// # use cuprite_wire::{circuit::Node, subcircuit::Interface};
    /// # #[derive(Interface)]
    /// # pub struct I2cPorts<T = Node> { pub sda: T, pub scl: T }
    /// let ports = I2cPorts::<u8>::from_fn(|index| index as u8);
    /// assert_eq!(ports.value("scl"), Some(&1));
    /// assert_eq!(ports.value("miso"), None);
    /// ```
    fn value(&self, name: &str) -> Option<&T> {
        Self::names()
            .iter()
            .position(|candidate| candidate == name)
            .map(|index| self.values()[index])
    }
}

impl<T, const N: usize> Interface<T> for [T; N] {
    type With<U> = [U; N];

    fn from_fn(f: impl FnMut(usize) -> T) -> Self {
        std::array::from_fn(f)
    }

    fn values(&self) -> Vec<&T> {
        self.iter().collect()
    }

    fn names() -> Vec<String> {
        (0..N).map(|index| index.to_string()).collect()
    }
}

impl<T> Interface<T> for () {
    type With<U> = ();

    fn from_fn(_f: impl FnMut(usize) -> T) -> Self {}

    fn values(&self) -> Vec<&T> {
        Vec::new()
    }

    fn names() -> Vec<String> {
        Vec::new()
    }
}

/// An interface value of a subcircuit instance connected to a [`Net`](crate::netlist::Net): the
/// name the subcircuit gives the net.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InterfacePort {
    /// The path of the subcircuit instance, ending with its own name (`/amp/stage#1/` for the
    /// instance `stage#1` in `amp`).
    pub instance: HierPath,
    /// The name of the value in the interface ([`Interface::names`]).
    pub name: String,
    /// For the interface of a board, which net of the board alone the value is on. `None` if that
    /// net has no pin or virtual pin: a wire to the value ends there.
    pub(crate) board_net: Option<usize>,
}

/// The keywords of Rust 2024 that can be the name of a field with `r#`.
const KEYWORDS: [&str; 48] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let",
    "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return",
    "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use",
    "virtual", "where", "while", "yield",
];

/// The name of an interface value ([`Interface::names`]) as it is written in Rust after the interface,
/// for messages: `leds[0]` for `leds.0`, `r#in` for `in`, and `[0]` for `0`, which would be taken for a
/// pin number.
pub(crate) fn port_expression(name: &str) -> String {
    let mut expression = String::new();
    for segment in name.split('.') {
        if segment.bytes().all(|byte| byte.is_ascii_digit()) {
            expression.extend(["[", segment, "]"]);
        } else {
            if !expression.is_empty() {
                expression.push('.');
            }
            if KEYWORDS.contains(&segment) {
                expression.push_str("r#");
            }
            expression.push_str(segment);
        }
    }
    expression
}

/// The values of `G`'s interface holding `U`s, e.g. `FollowerPorts<Option<PinType>>`.
pub type InterfaceWith<G, U> = <<G as SubcircuitGenerator>::Interface as Interface>::With<U>;

/// Generates the contents of a subcircuit.
pub trait SubcircuitGenerator: Debug + Clone {
    /// The options the subcircuit is built with, given to [`construct_subcircuit`] and to the
    /// generators of the subcircuits inside it. Use `()` if there are none.
    ///
    /// [`construct_subcircuit`]: SubcircuitGenerator::construct_subcircuit
    type Options;
    /// The nodes the circuit around the subcircuit connects to.
    type Interface: Interface;
    /// The nets and the parts inside the subcircuit that tests probe: a struct deriving
    /// [`ProbePoints`](derive@ProbePoints), a [`ProbePoint`], a [`ProbePart`], or an array. Use `()` if
    /// there are none.
    type ProbePoints: ProbePoints;

    /// Adds the contents of the subcircuit to `circuit`, which has only the nodes of `interface`.
    /// Returns the points to probe; nothing if they are `()`.
    fn construct_subcircuit(
        &self,
        options: &Self::Options,
        circuit: &mut CircuitBuilder<Self::Options>,
        interface: Self::Interface,
    ) -> Self::ProbePoints;

    /// Base of automatic instance names (`<base name>#<n>`).
    /// Defaults to the type name without the module path and generic arguments.
    /// It must not be empty or contain `#` or `{`, like an explicit name.
    fn base_name(&self) -> String {
        short_type_name::<Self>()
    }

    /// This generator, for a circuit built with options of another type `B`:
    /// `options_for_generator` derives its options from them. Pass the result to
    /// [`CircuitBuilder::instantiate_subcircuit`].
    fn with_options<B, F>(self, options_for_generator: F) -> WithOptions<Self, F>
    where
        F: Fn(&B) -> Self::Options + Clone,
    {
        WithOptions {
            generator: self,
            options_for_generator,
        }
    }
}

/// The nets ([`ProbePoint`]) and the parts ([`ProbePart`]) inside a subcircuit that tests probe:
/// [`SubcircuitGenerator::ProbePoints`], which [`CircuitBuilder::instantiate_probed`] returns.
///
/// It is derived for a struct. Unlike an [`Interface`], its fields have different types, so that giving a
/// part where a net is needed does not compile:
///
/// ```
/// use cuprite_wire::{
///     basic::Resistor0603,
///     spice::Ammeter,
///     subcircuit::{ProbePart, ProbePoint, ProbePoints},
/// };
///
/// #[derive(ProbePoints)]
/// struct GuardProbes {
///     gate: ProbePoint,
///     r_out: [ProbePart<Resistor0603>; 2],
///     sense: ProbePart<Ammeter>,
/// }
///
/// /// The points of a subcircuit that has guards inside it.
/// #[derive(ProbePoints)]
/// struct SupplyProbes {
///     guards: [GuardProbes; 2],
/// }
/// ```
///
/// It is also implemented for arrays and for `()` (no points).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a set of points to probe",
    label = "neither a net, a part, nor a struct of them that derives `ProbePoints`",
    note = "derive `ProbePoints` (not `Interface`) for a struct without a type parameter, such as `struct Probes {{ fb: ProbePoint, r_out: ProbePart<Resistor0603> }}`, or use `()` if there are none"
)]
pub trait ProbePoints: Sized {
    /// The points in the circuit around the subcircuit, which stand for those in it.
    #[doc(hidden)]
    fn stand_ins(source: &mut StandIns<'_>) -> Self;

    /// Adds the nodes of the points to `nodes`, in the order of `stand_ins`.
    #[doc(hidden)]
    fn add_nodes(&self, nodes: &mut PointNodes);
}

/// Makes the nodes that stand for points. Public only for the code of the derive macro.
#[doc(hidden)]
pub struct StandIns<'a>(&'a mut dyn FnMut() -> Node);

/// The nodes of points; `None` for a part without pins. Public only for the code of the derive macro.
#[doc(hidden)]
pub struct PointNodes(Vec<Option<Node>>);

/// The points made from the nodes that `node` adds, and these nodes in order.
pub(crate) fn stand_ins<P: ProbePoints>(mut node: impl FnMut() -> Node) -> (P, Vec<NodeIndex>) {
    let mut nodes = Vec::new();
    let points = P::stand_ins(&mut StandIns(&mut || {
        let node = node();
        nodes.push(node.index());
        node
    }));
    (points, nodes)
}

impl ProbePoints for () {
    fn stand_ins(_source: &mut StandIns<'_>) -> Self {}

    fn add_nodes(&self, _nodes: &mut PointNodes) {}
}

impl<P: ProbePoints, const N: usize> ProbePoints for [P; N] {
    fn stand_ins(source: &mut StandIns<'_>) -> Self {
        std::array::from_fn(|_| P::stand_ins(source))
    }

    fn add_nodes(&self, nodes: &mut PointNodes) {
        for points in self {
            points.add_nodes(nodes);
        }
    }
}

impl ProbePoints for ProbePoint {
    fn stand_ins(source: &mut StandIns<'_>) -> Self {
        ProbePoint((source.0)())
    }

    fn add_nodes(&self, nodes: &mut PointNodes) {
        nodes.0.push(Some(self.0));
    }
}

impl<P: ?Sized> ProbePoints for ProbePart<P> {
    fn stand_ins(source: &mut StandIns<'_>) -> Self {
        ProbePart::new(Some((source.0)()))
    }

    fn add_nodes(&self, nodes: &mut PointNodes) {
        nodes.0.push(self.pin);
    }
}

/// A net inside a subcircuit that tests probe, made from the [`Node`] in the subcircuit
/// (`node.into()`) and declared as one of its [`SubcircuitGenerator::ProbePoints`].
/// [`CircuitBuilder::instantiate_probed`] returns the points.
///
/// It is given to the probes and the initial conditions of a
/// [`SpiceDeck`](crate::spice::SpiceDeck) like a node, but nothing can be connected to it: it is not a
/// port, and is not in the KiCad netlist or ERC.
///
/// ```
/// use cuprite_wire::{
///     basic::{Capacitor0603, Resistor0603},
///     circuit::{CircuitBuilder, Node},
///     naming::NetLabel,
///     spice::IndependentSource,
///     subcircuit::{ProbePart, ProbePoint, ProbePoints, SubcircuitGenerator},
/// };
///
/// /// Two RC low-passes in series.
/// #[derive(Debug, Clone)]
/// struct TwoPoles;
///
/// #[derive(ProbePoints)]
/// struct TwoPolesProbes {
///     middle: ProbePoint,
///     resistors: [ProbePart<Resistor0603>; 2],
/// }
///
/// impl SubcircuitGenerator for TwoPoles {
///     type Options = ();
///     type Interface = [Node; 3];
///     type ProbePoints = TwoPolesProbes;
///
///     fn construct_subcircuit(
///         &self,
///         _options: &(),
///         c: &mut CircuitBuilder,
///         [input, output, gnd]: [Node; 3],
///     ) -> TwoPolesProbes {
///         let middle = c.add_node();
///         let resistors = [(input, middle), (middle, output)].map(|(from, to)| {
///             let r = c.instantiate_part(Resistor0603::new("1k"));
///             let cap = c.instantiate_part(Capacitor0603::new("1u"));
///             c.connect(r.p1, from);
///             c.connect(r.p2, to);
///             c.connect(cap.p1, to);
///             c.connect(cap.p2, gnd);
///             (&r).into()
///         });
///         TwoPolesProbes { middle: middle.into(), resistors }
///     }
/// }
///
/// let mut c = CircuitBuilder::new();
/// let ([input, _, gnd], points) = c.instantiate_probed(TwoPoles);
/// let vin = c.instantiate_part(IndependentSource::voltage(5.0));
/// c.connect(vin.p, input);
/// c.connect(vin.n, gnd);
/// c.label(gnd, NetLabel::global("GND"));
/// let deck = c.build(&()).to_netlist()?.to_spice()?.deck();
/// let middle = deck.voltage(points.middle)?;
/// let current = deck.device_parameter(points.resistors[0], "i")?;
/// let deck = deck.initial_condition(points.middle, 5.0)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Connecting something to a point does not compile:
///
/// ```compile_fail,E0308
/// # use cuprite_wire::{circuit::CircuitBuilder, subcircuit::ProbePoint};
/// # let mut c = CircuitBuilder::<()>::new();
/// # let node = c.add_node();
/// # let point: ProbePoint = c.add_node().into();
/// c.connect(node, point);
/// ```
///
/// A subcircuit inside another passes its points on as a field of those of the other
/// (`struct AmpProbes { bias: BiasProbes, .. }`). A part is passed out as a [`ProbePart`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbePoint(Node);

impl ProbePoint {
    pub(crate) fn node(self) -> Node {
        self.0
    }
}

impl From<Node> for ProbePoint {
    fn from(node: Node) -> Self {
        ProbePoint(node)
    }
}

/// A part inside a subcircuit that tests probe, made from what [`CircuitBuilder::instantiate_part`]
/// returned in the subcircuit (`(&r).into()`) and declared as one of its
/// [`SubcircuitGenerator::ProbePoints`]. [`ProbePoint`] has an example.
///
/// It is given like a part of the outermost circuit (`&r`) to what takes a
/// [`PartRef`](crate::spice::analysis::PartRef): `deck.device_parameter(points.r, "i")`,
/// `netlist.with_changed(points.r, ..)`, `report.get(points.r, ..)`; with a pin ID, `(points.r, "1")`, it is a
/// [`PartPinRef`](crate::spice::PartPinRef).
///
/// `P` is the type of the part, also if it was instantiated with a name or with overrides
/// ([`PartExt`](crate::parts::PartExt)). A part of another type does not compile, and
/// [`SpiceDeck::current`](crate::spice::SpiceDeck::current) takes only an
/// [`IndependentSource`](crate::spice::IndependentSource) or an [`Ammeter`](crate::spice::Ammeter):
///
/// ```compile_fail,E0277
/// # use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder, spice::Ammeter, subcircuit::ProbePart};
/// # let mut c = CircuitBuilder::<()>::new();
/// let r = c.instantiate_part(Resistor0603::new("1k"));
/// let sense: ProbePart<Ammeter> = (&r).into();
/// ```
///
/// Without `P`, it is a part of any type: for a `Box<dyn Part>`, or a list of different parts.
///
/// ```
/// # use cuprite_wire::{
/// #     basic::{Capacitor0603, Resistor0603}, circuit::CircuitBuilder, subcircuit::ProbePart,
/// # };
/// # let mut c = CircuitBuilder::<()>::new();
/// let r = c.instantiate_part(Resistor0603::new("1k"));
/// let cap = c.instantiate_part(Capacitor0603::new("1u"));
/// let parts: [ProbePart; 2] = [(&r).into(), (&cap).into()];
/// ```
pub struct ProbePart<P: ?Sized = dyn Part> {
    /// The node of its first pin, by which it is found. `None` if it has no pins.
    pin: Option<Node>,
    _part: PhantomData<fn(&P)>,
}

impl<P: ?Sized> ProbePart<P> {
    fn new(pin: Option<Node>) -> Self {
        ProbePart {
            pin,
            _part: PhantomData,
        }
    }

    pub(crate) fn pin(self) -> Option<Node> {
        self.pin
    }
}

// Not derived, as `P` needs none of these traits.
impl<P: ?Sized> Clone for ProbePart<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P: ?Sized> Copy for ProbePart<P> {}

impl<P: ?Sized> Debug for ProbePart<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProbePart").field(&self.pin).finish()
    }
}

impl<P: ?Sized> PartialEq for ProbePart<P> {
    fn eq(&self, other: &Self) -> bool {
        self.pin == other.pin
    }
}

impl<P: ?Sized> Eq for ProbePart<P> {}

impl<P: ?Sized> Hash for ProbePart<P> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.pin.hash(state);
    }
}

fn first_pin(part: &impl PinNodes) -> Option<Node> {
    part.nodes().iter().next().map(|(_, node)| node)
}

impl<P: Part> From<&P::Pins> for ProbePart<P> {
    fn from(part: &P::Pins) -> Self {
        ProbePart::new(first_pin(part))
    }
}

impl<N: PinNodes> From<&N> for ProbePart {
    fn from(part: &N) -> Self {
        ProbePart::new(first_pin(part))
    }
}

/// For a list of points that are different parts.
impl<P: Part> From<ProbePart<P>> for ProbePart {
    fn from(part: ProbePart<P>) -> Self {
        ProbePart::new(part.pin)
    }
}

/// The nodes of `interface` in order.
pub(crate) fn interface_nodes(interface: &impl Interface) -> Vec<NodeIndex> {
    interface
        .values()
        .into_iter()
        .map(|node| node.index())
        .collect()
}

/// A subcircuit constructed by its generator.
pub(crate) struct Constructed<C> {
    pub(crate) circuit: C,
    /// The interface nodes in order.
    pub(crate) interface: Vec<Node>,
    /// The nodes of the probe points in order. `None` for a node of another circuit, reported as an
    /// error, and for a part without pins.
    pub(crate) probe_points: Vec<Option<NodeIndex>>,
}

/// Creates a circuit with the interface nodes of `generator`, traced to `location`, and
/// constructs the subcircuit in it.
pub(crate) fn construct<G: SubcircuitGenerator>(
    generator: &G,
    options: &G::Options,
    location: Loc,
) -> Constructed<CircuitBuilder<G::Options>> {
    let mut circuit = CircuitBuilder::new();
    let ports = G::Interface::from_fn(|_| circuit.add_node_at(location));
    let interface = ports.values().into_iter().copied().collect();
    let points = generator.construct_subcircuit(options, &mut circuit, ports);
    let mut nodes = PointNodes(Vec::new());
    points.add_nodes(&mut nodes);
    let probe_points = (nodes.0.into_iter())
        .map(|node| circuit.index_of(node?, location))
        .collect();
    Constructed {
        circuit,
        interface,
        probe_points,
    }
}

pub(crate) trait ErasedSubcircuitGenerator<B>: Debug + DynClone {
    /// Generates the subcircuit for an instance at `location`.
    fn generate(&self, options: &B, location: Loc) -> Constructed<ExpandedCircuit>;
}
dyn_clone::clone_trait_object!(<B> ErasedSubcircuitGenerator<B>);

struct BoundSubcircuitGenerator<B, G, F> {
    generator: G,
    options_for_generator: F,
    _builder_options: PhantomData<fn() -> B>,
}

impl<B, G: Clone, F: Clone> Clone for BoundSubcircuitGenerator<B, G, F> {
    fn clone(&self) -> Self {
        Self {
            generator: self.generator.clone(),
            options_for_generator: self.options_for_generator.clone(),
            _builder_options: PhantomData,
        }
    }
}

impl<B, G, F> Debug for BoundSubcircuitGenerator<B, G, F>
where
    G: Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundSubcircuitGenerator")
            .field("generator", &self.generator)
            .finish_non_exhaustive()
    }
}

impl<B, G, F> ErasedSubcircuitGenerator<B> for BoundSubcircuitGenerator<B, G, F>
where
    G: SubcircuitGenerator + 'static,
    F: Fn(&B) -> G::Options + Clone + 'static,
{
    fn generate(&self, options: &B, location: Loc) -> Constructed<ExpandedCircuit> {
        let options = (self.options_for_generator)(options);
        let constructed = construct(&self.generator, &options, location);
        Constructed {
            circuit: constructed.circuit.expand(&options),
            interface: constructed.interface,
            probe_points: constructed.probe_points,
        }
    }
}

mod bound {
    use super::ErasedSubcircuitGenerator;

    /// A generator bound to the options of the circuit it is instantiated in (`B`), with its base
    /// name. Not nameable outside the crate.
    pub struct BoundGenerator<B> {
        pub(crate) generator: Box<dyn ErasedSubcircuitGenerator<B>>,
        pub(crate) base_name: String,
    }
}
pub(crate) use bound::BoundGenerator;

impl<B> BoundGenerator<B> {
    fn new<G, F>(generator: G, options_for_generator: F) -> Self
    where
        B: 'static,
        G: SubcircuitGenerator + 'static,
        F: Fn(&B) -> G::Options + Clone + 'static,
    {
        BoundGenerator {
            base_name: generator.base_name(),
            generator: Box::new(BoundSubcircuitGenerator {
                generator,
                options_for_generator,
                _builder_options: PhantomData,
            }),
        }
    }
}

/// What [`CircuitBuilder::instantiate_subcircuit`] takes in a circuit built with options of type
/// `B`: a [`SubcircuitGenerator`] with the options `B`, one with its own options
/// ([`SubcircuitGenerator::with_options`]), or either [`Named`](crate::circuit::Named).
pub trait IntoSubcircuit<B> {
    /// The interface of the subcircuit.
    type Interface: Interface;
    /// The points inside the subcircuit to probe.
    type ProbePoints: ProbePoints;

    /// The explicit instance name, if any, and the bound generator.
    #[doc(hidden)]
    fn into_named_subcircuit(self) -> (Option<String>, BoundGenerator<B>);
}

impl<B, G> IntoSubcircuit<B> for G
where
    B: Clone + 'static,
    G: SubcircuitGenerator<Options = B> + 'static,
{
    type Interface = G::Interface;
    type ProbePoints = G::ProbePoints;

    fn into_named_subcircuit(self) -> (Option<String>, BoundGenerator<B>) {
        (None, BoundGenerator::new(self, B::clone))
    }
}

/// A [`SubcircuitGenerator`] whose options are derived from the options of the circuit it is
/// instantiated in, made by [`SubcircuitGenerator::with_options`].
#[derive(Clone)]
pub struct WithOptions<G, F> {
    generator: G,
    options_for_generator: F,
}

impl<G: Debug, F> Debug for WithOptions<G, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WithOptions")
            .field("generator", &self.generator)
            .finish_non_exhaustive()
    }
}

impl<B, G, F> IntoSubcircuit<B> for WithOptions<G, F>
where
    B: 'static,
    G: SubcircuitGenerator + 'static,
    F: Fn(&B) -> G::Options + Clone + 'static,
{
    type Interface = G::Interface;
    type ProbePoints = G::ProbePoints;

    fn into_named_subcircuit(self) -> (Option<String>, BoundGenerator<B>) {
        (
            None,
            BoundGenerator::new(self.generator, self.options_for_generator),
        )
    }
}

/// A subcircuit instantiated in a [`CircuitBuilder`], expanded when the circuit is built with
/// options of type `B`.
pub(crate) struct SubcircuitInstance<B = ()> {
    pub(crate) generator: Box<dyn ErasedSubcircuitGenerator<B>>,
    /// The nodes in the circuit around the instance, connected to the subcircuit's interface nodes
    /// in order.
    pub(crate) interface: Vec<NodeIndex>,
    /// The names of the interface values ([`Interface::names`]), in the order of `interface`.
    pub(crate) interface_names: Vec<String>,
    /// The nodes in the circuit around the instance that stand for its probe points, in order. They
    /// are connected to nothing. Empty if it was instantiated without them.
    pub(crate) probe_points: Vec<NodeIndex>,
    /// Explicit or automatic instance name.
    pub(crate) name: String,
    /// Whether the subcircuit is a board
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board)).
    pub(crate) is_board: bool,
    /// Where the subcircuit was instantiated.
    pub(crate) location: Loc,
}

impl<B> Clone for SubcircuitInstance<B> {
    fn clone(&self) -> Self {
        Self {
            generator: dyn_clone::clone_box(&*self.generator),
            interface: self.interface.clone(),
            interface_names: self.interface_names.clone(),
            probe_points: self.probe_points.clone(),
            name: self.name.clone(),
            is_board: self.is_board,
            location: self.location,
        }
    }
}

impl<B> Debug for SubcircuitInstance<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubcircuitInstance")
            .field("interface", &self.interface)
            .field("name", &self.name)
            .field("is_board", &self.is_board)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Interface, Debug, PartialEq)]
    struct Ports<T = Node> {
        input: T,
        output: T,
    }

    #[test]
    fn test_derived_interface() {
        let ports = Ports::<usize>::from_fn(|index| index);
        assert_eq!(
            ports,
            Ports {
                input: 0,
                output: 1
            }
        );
        assert_eq!(ports.values(), [&ports.input, &ports.output]);
        assert_eq!(<Ports as Interface>::names(), ["input", "output"]);
        let mut labels = ["a", "b"].into_iter();
        let labels: <Ports as Interface>::With<&str> =
            Interface::from_fn(|_| labels.next().unwrap());
        assert_eq!(labels.values(), [&"a", &"b"]);
    }

    /// A raw identifier is a way to write the name, not a part of it.
    #[test]
    fn test_raw_field_names() {
        #[derive(Interface)]
        struct Raw<T = Node> {
            r#in: T,
            r#type: [T; 1],
        }
        assert_eq!(<Raw as Interface>::names(), ["in", "type.0"]);
        let ports = Raw::<usize>::from_fn(|index| index);
        assert_eq!(ports.value("in"), Some(&0));
        assert_eq!(ports.value("r#in"), None);
        assert_eq!((ports.r#in, ports.r#type), (0, [1]));
    }

    const LANES: usize = 2;

    #[derive(Interface, Debug, PartialEq)]
    struct Nested<T = Node> {
        first: T,
        lanes: [Ports<T>; LANES],
        table: [[T; 2]; 2],
        none: [T; 0],
        ports: Ports<T>,
        last: T,
    }

    #[test]
    fn test_nested_interface() {
        let nested = Nested::<usize>::from_fn(|index| index);
        let ports = |input| Ports {
            input,
            output: input + 1,
        };
        assert_eq!(
            nested,
            Nested {
                first: 0,
                lanes: [ports(1), ports(3)],
                table: [[5, 6], [7, 8]],
                none: [],
                ports: ports(9),
                last: 11,
            }
        );
        assert_eq!(
            nested.values(),
            (0..12).collect::<Vec<_>>().iter().collect::<Vec<_>>()
        );
        let names = <Nested as Interface>::names();
        assert_eq!(
            names,
            [
                "first",
                "lanes.0.input",
                "lanes.0.output",
                "lanes.1.input",
                "lanes.1.output",
                "table.0.0",
                "table.0.1",
                "table.1.0",
                "table.1.1",
                "ports.input",
                "ports.output",
                "last",
            ]
        );
        assert_eq!(nested.value("lanes.1.input"), Some(&3));
        assert_eq!(nested.value("lanes"), None);
        let other: <Nested as Interface>::With<String> =
            Interface::from_fn(|index| names[index].clone());
        assert_eq!(other.lanes[1].output, "lanes.1.output");
    }

    /// The types that a `macro_rules!` macro passes on are the same as those written out.
    #[test]
    fn test_interface_made_by_a_macro() {
        macro_rules! ports {
            ($name:ident<$param:ident> { $($field:ident: $ty:ty,)* }) => {
                #[derive(Interface)]
                struct $name<$param = Node> {
                    $($field: $ty,)*
                }
            };
        }
        ports!(Made<T> { one: T, pair: [T; 2], ports: Ports<T>, });
        assert_eq!(
            <Made as Interface>::names(),
            ["one", "pair.0", "pair.1", "ports.input", "ports.output"]
        );
        let made = Made::<usize>::from_fn(|index| index);
        assert_eq!((made.one, made.pair, made.ports.output), (0, [1, 2], 4));
    }

    #[test]
    fn test_port_expression() {
        for (name, expression) in [
            ("gnd", "gnd"),
            ("0", "[0]"),
            ("spi.miso", "spi.miso"),
            ("lanes.0.input", "lanes[0].input"),
            ("table.1.0", "table[1][0]"),
            ("in", "r#in"),
            ("stage.in", "stage.r#in"),
        ] {
            assert_eq!(port_expression(name), expression);
        }
    }

    #[test]
    fn test_array_and_unit_interfaces() {
        let nodes = <[usize; 3]>::from_fn(|index| index);
        assert_eq!(nodes, [0, 1, 2]);
        assert_eq!(nodes.values(), nodes.iter().collect::<Vec<_>>());
        assert_eq!(<[Node; 3] as Interface>::names(), ["0", "1", "2"]);
        assert_eq!(nodes.value("1"), Some(&1));
        assert_eq!(nodes.value("3"), None);
        // The trait in scope leaves `get(index)` of arrays to the slice.
        assert_eq!(nodes.get(1), Some(&1));
        <() as Interface>::from_fn(|_| unreachable!());
        assert!(Interface::<Node>::values(&()).is_empty());
        assert!(<() as Interface>::names().is_empty());
    }
}
