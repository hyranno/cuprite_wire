//! The lamp board, of which the product has two.

use cuprite_wire::{
    basic::{Capacitor0603, Led0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    subcircuit::SubcircuitGenerator,
};

use crate::parts::Header1x04;

/// The number of LEDs on the board.
pub const LEDS: usize = 5;

/// The pins of J1 in order: `+5V`, `GND`, `GND`, `MONITOR`.
pub type LampPins<T = Node> = [T; 4];

/// LEDs on 5 V, and half of the supply voltage as it arrives at the board on the pin `MONITOR`.
#[derive(Debug, Clone)]
pub struct Lamp;

impl SubcircuitGenerator for Lamp {
    type Options = ();
    type Interface = LampPins;
    type ProbePoints = ();

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, pins: LampPins) {
        let j1 = c.instantiate_part(Named("j1", Header1x04::new()));
        c.connect_pins(pins, ["1", "2", "3", "4"].map(|pin| j1[pin]));
        let [vcc, gnd, gnd2, monitor] = pins;
        c.label(vcc, NetLabel::global("+5V"));
        c.label(gnd, NetLabel::global("GND"));
        c.label(gnd2, NetLabel::global("GND"));
        c.label(monitor, NetLabel::local("MONITOR"));

        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("10u")));
        c.connect(decoupling.p1, vcc);
        c.connect(decoupling.p2, gnd);

        for i in 1..=LEDS {
            let r = c.instantiate_part(Named(&format!("r_led{i}"), Resistor0603::new("220")));
            let led = c.instantiate_part(Named(&format!("led{i}"), Led0603::new("red")));
            c.connect(vcc, r.p1);
            c.connect(r.p2, led.a);
            c.connect(led.k, gnd);
        }

        let upper = c.instantiate_part(Named("r_upper", Resistor0603::new("10k")));
        let lower = c.instantiate_part(Named("r_lower", Resistor0603::new("10k")));
        c.connect(vcc, upper.p1);
        c.connect(upper.p2, monitor);
        c.connect(monitor, lower.p1);
        c.connect(lower.p2, gnd);
    }
}
