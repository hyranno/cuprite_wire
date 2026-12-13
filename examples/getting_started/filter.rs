//! A low-pass filter followed by a voltage follower: one subcircuit, with its tests.

use cuprite_wire::{
    basic::{Capacitor0603, OpAmpSot23, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    subcircuit::{Interface, SubcircuitGenerator},
};

/// The nodes a [`BufferedLowPass`] is connected by.
#[derive(Interface)]
pub struct Ports<T = Node> {
    pub input: T,
    pub output: T,
    pub vcc: T,
    pub gnd: T,
}

/// A first-order RC low-pass filter (corner `1 / (2 pi R C)`) buffered by an op-amp.
#[derive(Debug, Clone)]
pub struct BufferedLowPass {
    pub r: &'static str,
    pub c: &'static str,
}

impl SubcircuitGenerator for BufferedLowPass {
    type Options = ();
    type Interface = Ports;

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: Ports) {
        let r = c.instantiate_part(Named("r", Resistor0603::new(self.r)));
        let cap = c.instantiate_part(Named("c", Capacitor0603::new(self.c)));
        let amp = c.instantiate_part(Named("amp", OpAmpSot23::new("LMV321")));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        // The filter.
        c.connect(ports.input, r["1"]);
        c.connect(r["2"], cap["1"]);
        c.connect(cap["2"], ports.gnd);
        // The follower.
        c.connect(r["2"], amp[OpAmpSot23::IN_P]);
        c.connect(amp[OpAmpSot23::OUT], amp[OpAmpSot23::IN_N]);
        c.connect(amp[OpAmpSot23::OUT], ports.output);
        // The supply.
        c.connect(ports.vcc, amp[OpAmpSot23::VCC]);
        c.connect(ports.gnd, amp[OpAmpSot23::VEE]);
        c.connect(ports.vcc, decoupling["1"]);
        c.connect(ports.gnd, decoupling["2"]);
    }
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        erc::{ErcSettings, check_subcircuit},
        naming::NetLabel,
        parts::PinType,
        spice::{IndependentSource, analysis::Ac, measure::Reference},
    };

    use super::*;

    const FILTER: BufferedLowPass = BufferedLowPass {
        r: "10k",
        c: "100n",
    };

    /// ERC on the subcircuit alone: its ports are given the pin types of what drives and reads
    /// them on a board.
    #[test]
    fn erc() {
        let ports = Ports {
            input: Some(PinType::Output),
            output: Some(PinType::Input),
            vcc: Some(PinType::PowerOut),
            gnd: Some(PinType::PowerOut),
        };
        check_subcircuit(&FILTER, &(), &ports, &ErcSettings::default())
            .unwrap()
            .assert_clean();
    }

    /// The filter in a test bench: a 5 V supply and an AC source at the input. The gain is
    /// 0 dB in the pass band and the corner is at 1 / (2 pi 10k 100n) = 159 Hz.
    #[test]
    fn corner_frequency() {
        let mut bench = CircuitBuilder::new();
        let filter = bench.instantiate_subcircuit(Named("filter", FILTER));
        let supply = bench.instantiate_part(Named("supply", IndependentSource::voltage(5.0)));
        let input =
            bench.instantiate_part(Named("input", IndependentSource::voltage(0.0).with_ac(1.0)));
        bench.connect(supply[IndependentSource::P], filter.vcc);
        bench.connect(input[IndependentSource::P], filter.input);
        for gnd in [
            filter.gnd,
            supply[IndependentSource::N],
            input[IndependentSource::N],
        ] {
            bench.label(gnd, NetLabel::global("GND"));
        }
        bench.label(filter.output, NetLabel::local("OUT"));

        let deck = bench
            .build(&())
            .to_netlist()
            .unwrap()
            .to_spice()
            .unwrap()
            .deck();
        let out = deck.voltage("/OUT").unwrap();
        let ac = Ac::decade(20, 1.0, 100e3).probe(&out);
        let result = deck.analysis(&ac).run().unwrap().result(&ac).unwrap();
        let response = result.response(&out).unwrap();

        let gain = response.gain_at(1.0).unwrap();
        assert!(gain.db.abs() < 0.01, "pass band gain {} dB", gain.db);
        let band = response.band(Reference::Db(0.0), 3.0).unwrap();
        let corner = band.high.unwrap();
        assert!((corner - 159.0).abs() < 2.0, "corner {corner} Hz");
    }
}
