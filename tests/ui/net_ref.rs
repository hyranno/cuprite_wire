// The struct of the pins of a part, or a number, is not a net to probe.
use cuprite_wire::{circuit::CircuitBuilder, spice::{IndependentSource, SpiceDeck}};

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

fn main() {}
