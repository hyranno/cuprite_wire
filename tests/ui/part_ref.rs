// A part that is no voltage or independent source, or a pin of a part, is not one to probe.
use cuprite_wire::{
    basic::Resistor0603,
    circuit::CircuitBuilder,
    spice::{Ammeter, IndependentSource, SpiceDeck, stress::{Quantity, StressReport}},
};

fn probe(deck: &SpiceDeck, report: &StressReport) {
    let mut c = CircuitBuilder::<()>::new();
    let vin = c.instantiate_part(IndependentSource::voltage(5.0));
    let meter = c.instantiate_part(Ammeter);
    let r = c.instantiate_part(Resistor0603::new("1k"));
    let _ = deck.current(&r);
    let _ = deck.source(&meter);
    let _ = deck.device_parameter(r.p1, "p");
    let _ = report.get(r.p1, Quantity::Power);
    let _ = deck.current(vin);
    // These are.
    let _ = deck.current(&vin);
    let _ = deck.current(&meter);
    let _ = deck.source(&vin);
    let _ = deck.device_parameter(&r, "p");
    let _ = report.get(&r, Quantity::Power);
    let _ = deck.current("V1");
}

fn main() {}
