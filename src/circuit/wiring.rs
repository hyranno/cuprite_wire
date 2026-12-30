//! Connecting many nodes at once: interfaces ([`CircuitBuilder::connect_interface`]), and rows of nodes
//! by their numbers, such as the pins of two connectors ([`CircuitBuilder::connect_pins`] and
//! [`CircuitBuilder::connect_pin_map`]).

use std::{borrow::Borrow, collections::HashSet, panic::Location};

use super::{CircuitBuilder, Node};
use crate::{
    error::{CircuitError, CircuitErrorKind},
    subcircuit::Interface,
    trace::{Loc, Trace},
};

impl<B> CircuitBuilder<B> {
    /// Connects each node of the interface `a` with the same one of `b`: a bus, or all ports of two
    /// blocks. The types have to be the same, so that no signal is left out or mixed up.
    ///
    /// Make the signals that two blocks share an interface of its own, and that a field of the
    /// [`Interface`] of both:
    ///
    /// ```
    /// use cuprite_wire::{
    ///     circuit::{CircuitBuilder, Node},
    ///     subcircuit::Interface,
    /// };
    ///
    /// #[derive(Interface)]
    /// struct SpiPorts<T = Node> { sck: T, mosi: T, miso: T }
    /// #[derive(Interface)]
    /// struct McuPorts<T = Node> { spi: SpiPorts<T>, led: T }
    /// #[derive(Interface)]
    /// struct HeaderPorts<T = Node> { spi: SpiPorts<T>, reset: T }
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// // As returned by `instantiate_subcircuit`.
    /// let mcu = McuPorts::from_fn(|_| c.add_node());
    /// let header = HeaderPorts::from_fn(|_| c.add_node());
    /// c.connect_interface(&mcu.spi, &header.spi);
    /// ```
    ///
    /// Interfaces of different types do not compile, even with the same fields:
    ///
    /// ```compile_fail,E0308
    /// # use cuprite_wire::{circuit::{CircuitBuilder, Node}, subcircuit::Interface};
    /// # #[derive(Interface)]
    /// # struct SpiPorts<T = Node> { sck: T, mosi: T, miso: T }
    /// # #[derive(Interface)]
    /// # struct OtherPorts<T = Node> { sck: T, mosi: T, miso: T }
    /// # let mut c: CircuitBuilder = CircuitBuilder::new();
    /// # let spi = SpiPorts::from_fn(|_| c.add_node());
    /// # let other = OtherPorts::from_fn(|_| c.add_node());
    /// c.connect_interface(&spi, &other);
    /// ```
    ///
    /// The nodes are connected as they are named. Where the names are seen from each side (`tx` to
    /// `rx`), use [`connect`](Self::connect). For the pins of connectors, see
    /// [`connect_pins`](Self::connect_pins).
    #[track_caller]
    pub fn connect_interface<I: Interface>(&mut self, a: &I, b: &I) {
        let location = Location::caller();
        for (&a, &b) in a.values().into_iter().zip(b.values()) {
            self.connect_at(a, b, location);
        }
    }

    /// Connects the nodes of `a` and `b` in order, like a straight cable between two connectors or
    /// two connectors that mate: the first with the first, and so on.
    ///
    /// `a` and `b` are arrays, slices or iterators of nodes, e.g. the interfaces of two boards, a
    /// part of one (`&ports[..20]`), or its [`values`](crate::subcircuit::Interface::values). If
    /// they have different numbers of nodes, nothing is connected, and it is reported as
    /// [`CircuitErrorKind::PinCountMismatch`]. To connect some of the nodes, or with other
    /// numbers, use [`connect_pin_map`](Self::connect_pin_map).
    ///
    /// ```
    /// use cuprite_wire::{circuit::CircuitBuilder, error::CircuitErrorKind};
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let a = [c.add_node(), c.add_node(), c.add_node()];
    /// let b = [c.add_node(), c.add_node()];
    /// c.connect_pins(&a[..2], b);
    /// assert!(c.build(&()).errors().is_empty());
    ///
    /// c.connect_pins(a, b);
    /// assert_eq!(
    ///     c.build(&()).errors()[0].kind,
    ///     CircuitErrorKind::PinCountMismatch { first: 3, second: 2 }
    /// );
    /// ```
    #[track_caller]
    pub fn connect_pins(
        &mut self,
        a: impl IntoIterator<Item = impl Borrow<Node>>,
        b: impl IntoIterator<Item = impl Borrow<Node>>,
    ) {
        let location = Location::caller();
        let (a, b) = (collect(a), collect(b));
        if a.len() != b.len() {
            self.report(
                CircuitErrorKind::PinCountMismatch {
                    first: a.len(),
                    second: b.len(),
                },
                location,
            );
            return;
        }
        for (a, b) in a.into_iter().zip(b) {
            self.connect_at(a, b, location);
        }
    }

    /// Connects the nodes of `a` and `b` by the table `map` of their numbers, like a cable whose
    /// ends are numbered differently or that has only some of the wires: `(1, 3)` connects the
    /// first node of `a` with the third of `b`. The numbers are from 1, like those of the pins of a
    /// connector.
    ///
    /// `a` and `b` are as in [`connect_pins`](Self::connect_pins). A number that `a` or `b` does
    /// not have is reported as [`CircuitErrorKind::UnknownPinNumber`], and one that is twice on the
    /// same side of the table as [`CircuitErrorKind::DuplicatePinNumber`]; such a pair is not
    /// connected. Where a wire splits to two pins, connect the second one with
    /// [`connect`](Self::connect). The nodes that are not in the table are not reported here; on
    /// the interface of a board, ERC reports those connected to nothing
    /// ([`ErcRule::BoardPortNotConnected`](crate::erc::ErcRule::BoardPortNotConnected)).
    ///
    /// ```
    /// use cuprite_wire::circuit::CircuitBuilder;
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let [a, b] = std::array::from_fn(|_| [(); 4].map(|()| c.add_node()));
    /// // Only the pins 1 and 2, to the pins 3 and 1.
    /// c.connect_pin_map(a, b, [(1, 3), (2, 1)]);
    ///
    /// // A cable that reverses the order: 1 to 4, 2 to 3, ...
    /// let [a, b] = std::array::from_fn(|_| [(); 4].map(|()| c.add_node()));
    /// c.connect_pin_map(a, b, (1..=4).map(|pin| (pin, 5 - pin)));
    /// assert!(c.build(&()).errors().is_empty());
    /// ```
    #[track_caller]
    pub fn connect_pin_map(
        &mut self,
        a: impl IntoIterator<Item = impl Borrow<Node>>,
        b: impl IntoIterator<Item = impl Borrow<Node>>,
        map: impl IntoIterator<Item = (usize, usize)>,
    ) {
        let location = Location::caller();
        let mut a = Side::new("first", collect(a));
        let mut b = Side::new("second", collect(b));
        for pair in map {
            // Both sides are looked up, so that the mistakes of both are reported.
            match (a.take(pair.0, pair), b.take(pair.1, pair)) {
                (Ok(a), Ok(b)) => self.connect_at(a, b, location),
                (a, b) => {
                    for kind in [a.err(), b.err()].into_iter().flatten() {
                        self.report(kind, location);
                    }
                }
            }
        }
    }

    fn report(&mut self, kind: CircuitErrorKind, location: Loc) {
        self.errors
            .push(CircuitError::new(kind, Trace::new(location)));
    }
}

fn collect(nodes: impl IntoIterator<Item = impl Borrow<Node>>) -> Vec<Node> {
    nodes.into_iter().map(|node| *node.borrow()).collect()
}

/// The nodes on one side of a table of pin numbers.
struct Side {
    /// "first" or "second", for the errors.
    name: &'static str,
    nodes: Vec<Node>,
    used: HashSet<usize>,
}

impl Side {
    fn new(name: &'static str, nodes: Vec<Node>) -> Self {
        Side {
            name,
            nodes,
            used: HashSet::new(),
        }
    }

    /// The node `number` (from 1), in `pair` of the table. An error if there is none or the
    /// number was taken before.
    fn take(&mut self, number: usize, pair: (usize, usize)) -> Result<Node, CircuitErrorKind> {
        let node = number
            .checked_sub(1)
            .and_then(|index| self.nodes.get(index));
        let Some(&node) = node else {
            return Err(CircuitErrorKind::UnknownPinNumber {
                pin: number,
                pair,
                side: self.name,
                count: self.nodes.len(),
            });
        };
        if !self.used.insert(number) {
            return Err(CircuitErrorKind::DuplicatePinNumber {
                pin: number,
                pair,
                side: self.name,
            });
        }
        Ok(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::Named,
        erc::{ErcSettings, ErcViolationKind},
        naming::NetLabel,
        subcircuit::SubcircuitGenerator,
        test_parts::Resistor,
    };

    /// A board with the signals `S1`, `S2` and `S3` on its interface, in the order `signals`.
    #[derive(Debug, Clone)]
    struct Board {
        signals: [usize; 3],
    }

    impl SubcircuitGenerator for Board {
        type Options = ();
        type Interface = [Node; 3];
        type ProbePoints = ();

        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, ports: [Node; 3]) {
            let star = c.add_node();
            for (port, signal) in ports.into_iter().zip(self.signals) {
                let r = c.instantiate_part(Named(&format!("r{signal}"), Resistor("1k")));
                c.connect(r["1"], port);
                c.connect(r["2"], star);
                c.label(port, NetLabel::global(format!("S{signal}")));
            }
        }
    }

    fn boards(signals: [[usize; 3]; 2]) -> (CircuitBuilder, [[Node; 3]; 2]) {
        let mut c = CircuitBuilder::new();
        let mut names = ["a", "b"].into_iter();
        let ports = signals
            .map(|signals| c.instantiate_board(Named(names.next().unwrap(), Board { signals })));
        (c, ports)
    }

    fn violations(c: &CircuitBuilder) -> Vec<ErcViolationKind> {
        let report = c
            .build(&())
            .to_netlist()
            .unwrap()
            .erc(&ErcSettings::default());
        report.violations.iter().map(|v| v.kind().clone()).collect()
    }

    fn errors(c: &CircuitBuilder) -> Vec<CircuitErrorKind> {
        let circuit = c.build(&());
        circuit.errors().iter().map(|e| e.kind.clone()).collect()
    }

    #[test]
    fn test_same_numbers() {
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        c.connect_pins(a, b);
        assert_eq!(violations(&c), []);

        // The values of an interface, and slices.
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        c.connect_pins(a.values(), b);
        assert_eq!(violations(&c), []);
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        c.connect_pins(&a[..1], &b[..1]);
        c.connect_pins(&a[1..], &b[1..]);
        assert_eq!(violations(&c), []);
    }

    #[test]
    fn test_map() {
        // The ends are numbered differently.
        let (mut c, [a, b]) = boards([[1, 2, 3], [2, 3, 1]]);
        c.connect_pin_map(a, b, [(1, 3), (2, 1), (3, 2)]);
        assert_eq!(violations(&c), []);

        // A wrong table connects different signals, which ERC reports.
        let (mut c, [a, b]) = boards([[1, 2, 3], [2, 3, 1]]);
        c.connect_pins(a, b);
        let violations_of_straight = violations(&c);
        assert_eq!(violations_of_straight.len(), 3);
        assert!(
            violations_of_straight
                .iter()
                .all(|kind| matches!(kind, ErcViolationKind::BoardNetNamesDiffer { .. }))
        );
    }

    /// The pins without a wire are reported by ERC, unless they are marked.
    #[test]
    fn test_partial_map() {
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        c.connect_pin_map(a, b, [(1, 1), (3, 3)]);
        assert_eq!(errors(&c), []);
        let not_connected = violations(&c)
            .iter()
            .filter(|kind| matches!(kind, ErcViolationKind::BoardPortNotConnected { .. }))
            .count();
        assert_eq!(not_connected, 2);
        c.no_connect(a[1]);
        c.no_connect(b[1]);
        assert!(
            !violations(&c)
                .iter()
                .any(|kind| matches!(kind, ErcViolationKind::BoardPortNotConnected { .. }))
        );
    }

    /// One node may be several pins, e.g. the ground of a board on two pins of its connector.
    #[test]
    fn test_one_node_on_several_pins() {
        let mut c: CircuitBuilder = CircuitBuilder::new();
        let [a, gnd, b1, b2, b3] = std::array::from_fn(|_| c.add_node());
        c.connect_pins([gnd, a, gnd], [b1, b2, b3]);
        c.connect_pin_map([gnd, a, gnd], [b1, b2, b3], [(1, 3), (3, 1)]);
        assert_eq!(errors(&c), []);
        assert_eq!(c.nets.edge_count(), 5);
    }

    #[test]
    fn test_count_mismatch() {
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        let line = line!() + 1;
        c.connect_pins(a, &b[..2]);
        assert_eq!(
            errors(&c),
            [CircuitErrorKind::PinCountMismatch {
                first: 3,
                second: 2
            }]
        );
        assert_eq!(c.nets.edge_count(), 0);
        let circuit = c.build(&());
        let error = &circuit.errors()[0];
        assert_eq!(error.trace.0[0].file(), file!());
        assert_eq!(error.trace.0[0].line(), line);
        assert_eq!(
            error.kind.to_string(),
            "3 pins are connected to 2 pins by their numbers; connect some of them with a table (`connect_pin_map`)"
        );
    }

    #[test]
    fn test_wrong_numbers() {
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        let line = line!() + 1;
        c.connect_pin_map(a, &b[..2], [(1, 1), (0, 3), (1, 2), (2, 1), (2, 2)]);
        let unknown = |pin, side, count| CircuitErrorKind::UnknownPinNumber {
            pin,
            pair: (0, 3),
            side,
            count,
        };
        let duplicate = |pin, pair, side| CircuitErrorKind::DuplicatePinNumber { pin, pair, side };
        assert_eq!(
            errors(&c),
            [
                unknown(0, "first", 3),
                unknown(3, "second", 2),
                duplicate(1, (1, 2), "first"),
                duplicate(1, (2, 1), "second"),
                // The numbers of a pair that is not connected count as used.
                duplicate(2, (2, 2), "first"),
                duplicate(2, (2, 2), "second"),
            ]
        );
        assert_eq!(c.nets.edge_count(), 1);
        let circuit = c.build(&());
        assert!(
            circuit
                .errors()
                .iter()
                .all(|e| e.trace.0[0].file() == file!() && e.trace.0[0].line() == line)
        );
        assert_eq!(
            circuit.errors()[1].kind.to_string(),
            "the pair (0, 3) of the pin map: the second side has no pin 3 (it has 2 pins, numbered from 1)"
        );
        assert_eq!(
            circuit.errors()[2].kind.to_string(),
            "the pair (1, 2) of the pin map: pin 1 of the first side is already in another pair"
        );
    }

    #[test]
    fn test_interface() {
        let (mut c, [a, b]) = boards([[1, 2, 3], [1, 2, 3]]);
        let line = line!() + 1;
        c.connect_interface(&a, &b);
        assert_eq!(violations(&c), []);
        assert_eq!(c.nets.edge_count(), 3);
        assert!(
            c.nets
                .edge_weights()
                .all(|location| location.line() == line)
        );

        let mut other: CircuitBuilder = CircuitBuilder::new();
        c.connect_interface(&[a[0]], &[other.add_node()]);
        assert_eq!(errors(&c), [CircuitErrorKind::ForeignNode]);
    }

    #[test]
    fn test_foreign_node() {
        let mut other: CircuitBuilder = CircuitBuilder::new();
        let mut c: CircuitBuilder = CircuitBuilder::new();
        let (own, foreign) = (c.add_node(), other.add_node());
        c.connect_pins([own], [foreign]);
        c.connect_pin_map([own], [foreign], [(1, 1)]);
        assert_eq!(
            errors(&c),
            [CircuitErrorKind::ForeignNode, CircuitErrorKind::ForeignNode]
        );
    }
}
