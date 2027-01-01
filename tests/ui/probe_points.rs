// The points of a subcircuit have types: a net is no part, and a part is not one of another type.
use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Node},
    spice::{Ammeter, SpiceDeck},
    subcircuit::{Interface, ProbePart, ProbePoint, ProbePoints, SubcircuitGenerator},
};

#[derive(ProbePoints)]
struct Probes {
    gate: ProbePoint,
    r_out: ProbePart<Resistor0603>,
    sense: ProbePart<Ammeter>,
}

fn probe(deck: &SpiceDeck, points: Probes) {
    let _ = deck.voltage(points.r_out);
    let _ = deck.device_parameter(points.gate, "i");
    let _ = deck.current(points.r_out);
    let _ = deck.source(points.sense);
    // These are right.
    let _ = deck.voltage(points.gate);
    let _ = deck.device_parameter(points.r_out, "i");
    let _ = deck.current(points.sense);
}

fn construct(c: &mut CircuitBuilder) -> Probes {
    let cap = c.instantiate_part(Capacitor0603::new("1u"));
    let meter = c.instantiate_part(Ammeter);
    Probes {
        gate: cap.p1.into(),
        r_out: (&cap).into(),
        sense: (&meter).into(),
    }
}

// The way to declare the points up to 0.12.
#[derive(Interface)]
struct OldProbes<T = ProbePoint> {
    gate: T,
}

#[derive(Debug, Clone)]
struct Old;

impl SubcircuitGenerator for Old {
    type Options = ();
    type Interface = [Node; 1];
    type ProbePoints = OldProbes;

    fn construct_subcircuit(&self, _: &(), _: &mut CircuitBuilder, [gate]: [Node; 1]) -> OldProbes {
        OldProbes { gate: gate.into() }
    }
}

// A node could be connected to.
#[derive(ProbePoints)]
struct NotAPoint {
    gate: Node,
}

#[derive(ProbePoints)]
struct Tuple(ProbePoint);

#[derive(ProbePoints)]
enum NotAStruct {
    A,
}

fn main() {}
