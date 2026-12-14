//! The supply board: a 5 V regulator with an output connector for each lamp board.

use cuprite_wire::{
    basic::Capacitor0603,
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    subcircuit::{Interface, SubcircuitGenerator},
};

use crate::parts::{Header1x04, Regulator5V};

/// The number of lamp boards the supply board has connectors for.
pub const OUTPUTS: usize = 2;

/// The supply board. Its interface is the pins of its connectors in order:
///
/// | Nodes | Connector | Pins |
/// |---|---|---|
/// | `[..4]` ([`Supply::input`]) | J1 | `VIN`, `GND`, the monitors of the outputs 1 and 2 |
/// | `[4..8]` ([`Supply::output`] 0) | J2 | `+5V`, `GND`, `GND`, `MONITOR` |
/// | `[8..]` ([`Supply::output`] 1) | J3 | the same |
#[derive(Debug, Clone)]
pub struct Supply;

impl Supply {
    /// The pins of J1.
    pub fn input(pins: &[Node; 12]) -> &[Node] {
        &pins[..4]
    }

    /// The pins of the connector of output `index` (from 0).
    pub fn output(pins: &[Node; 12], index: usize) -> &[Node] {
        &pins[4 * (index + 1)..][..4]
    }
}

impl SubcircuitGenerator for Supply {
    type Options = ();
    type Interface = [Node; 12];

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, pins: [Node; 12]) {
        let j1 = c.instantiate_part(Named("j1", Header1x04::new()));
        c.connect_pins(
            Supply::input(&pins),
            ["1", "2", "3", "4"].map(|pin| j1[pin]),
        );
        let (vin, gnd) = (j1["1"], j1["2"]);
        c.label(vin, NetLabel::global("VIN"));
        c.label(gnd, NetLabel::global("GND"));

        let regulator = c.instantiate_part(Named("regulator", Regulator5V::new()));
        let c_in = c.instantiate_part(Named("c_in", Capacitor0603::new("10u")));
        c.connect(regulator["in"], vin);
        c.connect(regulator["gnd"], gnd);
        c.label(regulator["out"], NetLabel::global("+5V"));
        c.connect(c_in["1"], vin);
        c.connect(c_in["2"], gnd);

        for index in 0..OUTPUTS {
            let output =
                c.instantiate_subcircuit(Named(&format!("output{}", index + 1), LampOutput));
            c.connect_pins(Supply::output(&pins, index), output.values());
            c.connect(output.monitor, Supply::input(&pins)[2 + index]);
        }
    }
}

/// The pins of the connector of a [`LampOutput`], in order.
#[derive(Interface)]
struct LampOutputPorts<T = Node> {
    vcc: T,
    gnd: T,
    gnd2: T,
    monitor: T,
}

/// An output connector with its capacitor.
///
/// `+5V` and `GND` are global labels, shared by the outputs. `MONITOR` is a local one, so each
/// output has its own, and ERC still finds the name that the lamp board has for it: the names of
/// a net on different boards are compared without the paths of the subcircuits.
#[derive(Debug, Clone)]
struct LampOutput;

impl SubcircuitGenerator for LampOutput {
    type Options = ();
    type Interface = LampOutputPorts;

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: LampOutputPorts) {
        let j = c.instantiate_part(Named("j", Header1x04::new()));
        c.connect_pins(ports.values(), ["1", "2", "3", "4"].map(|pin| j[pin]));
        c.label(ports.vcc, NetLabel::global("+5V"));
        c.label(ports.gnd, NetLabel::global("GND"));
        c.label(ports.gnd2, NetLabel::global("GND"));
        c.label(ports.monitor, NetLabel::local("MONITOR"));

        let c_out = c.instantiate_part(Named("c_out", Capacitor0603::new("10u")));
        c.connect(c_out["1"], ports.vcc);
        c.connect(c_out["2"], ports.gnd);
    }
}
