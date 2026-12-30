// The struct of the pins of a part, or a number, is not a net to probe.
use cuprite_wire::{circuit::CircuitBuilder, spice::{IndependentSource, SpiceDeck}, subcircuit::ProbePoint};

fn probe(deck: &SpiceDeck) {
    let mut c = CircuitBuilder::<()>::new();
    let vin = c.instantiate_part(IndependentSource::voltage(5.0));
    let _ = deck.voltage(vin);
    let _ = deck.voltage_between(vin.p, 0);
    let _ = deck.voltage(vin.out);
    // A node and a name are.
    let _ = deck.voltage(vin.p);
    let _ = deck.voltage_between(&vin.p, "GND");
}

// A point inside a subcircuit is only to probe.
fn connect(c: &mut CircuitBuilder, deck: &SpiceDeck, point: ProbePoint) {
    let node = c.add_node();
    let _ = deck.voltage(point);
    c.connect(node, point);
}

fn main() {}
