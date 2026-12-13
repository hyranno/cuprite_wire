//! Anti-aliasing low-pass filter in front of the ADC.

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named},
    subcircuit::SubcircuitGenerator,
};

use crate::{parts::RrioOpAmp, stage::StagePorts};

/// Unity-gain Sallen-Key second-order low-pass filter: 10k, 10k, 22n (feedback) and 10n (to
/// `vref`), a natural frequency of 1.07 kHz and a Q of 0.74 (about Butterworth).
#[derive(Debug, Clone)]
pub struct LowPass;

impl SubcircuitGenerator for LowPass {
    type Options = ();
    type Interface = StagePorts;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        interface: Self::Interface,
    ) {
        let StagePorts {
            input,
            vref,
            vcc,
            gnd,
            output,
        } = interface;
        let r1 = c.instantiate_part(Named("r1", Resistor0603::new("10k")));
        let r2 = c.instantiate_part(Named("r2", Resistor0603::new("10k")));
        let c_feedback = c.instantiate_part(Named("c_feedback", Capacitor0603::new("22n")));
        let c_ground = c.instantiate_part(Named("c_ground", Capacitor0603::new("10n")));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        let amp = c.instantiate_part(Named("amp", RrioOpAmp::new()));
        c.connect(input, r1["1"]);
        c.connect(r1["2"], r2["1"]);
        c.connect(r2["2"], amp[RrioOpAmp::IN_P]);
        c.connect(r1["2"], c_feedback["1"]);
        c.connect(c_feedback["2"], output);
        c.connect(amp[RrioOpAmp::IN_P], c_ground["1"]);
        c.connect(c_ground["2"], vref);
        c.connect(amp[RrioOpAmp::OUT], amp[RrioOpAmp::IN_N]);
        c.connect(amp[RrioOpAmp::OUT], output);
        // Supply.
        c.connect(vcc, amp[RrioOpAmp::VCC]);
        c.connect(gnd, amp[RrioOpAmp::VEE]);
        c.connect(vcc, decoupling["1"]);
        c.connect(gnd, decoupling["2"]);
    }
}

#[cfg(test)]
mod tests {
    use cuprite_wire::spice::{
        IndependentSource, Waveform,
        analysis::{Ac, Op, Tran},
        measure::Reference,
    };

    use super::*;
    use crate::bench::{Bench, assert_near, check_stage, run};

    #[test]
    fn erc() {
        check_stage(&LowPass);
    }

    /// The filter on a 5 V supply with an ideal 2.5 V reference, driven by `input`.
    fn bench(input: IndependentSource) -> Bench {
        Bench::stage(Named("filter", LowPass), input)
    }

    #[test]
    fn frequency_response() {
        let bench = bench(IndependentSource::voltage(2.5).with_ac(1.0));
        let deck = bench.deck();
        let out = deck.voltage("/OUT").unwrap();
        let op = Op::new().probe(&out);
        let ac = Ac::decade(50, 10.0, 100e3).probe(&out);
        let sim = run(&deck.analysis(&op).analysis(&ac));
        // The output follows the input at DC.
        let vout = sim.result(&op).unwrap().get(&out).unwrap();
        assert_near("vout", vout, 2.5, 1e-3);
        let response = sim.result(&ac).unwrap().response(&out).unwrap();
        assert_near("pass (dB)", response.gain_at(100.0).unwrap().db, 0.0, 0.1);
        // With Q = 0.74 the -3 dB point is a little above the natural frequency.
        let band = response.band(Reference::Lowest, 3.0).unwrap();
        assert_near("f3db (Hz)", band.high.unwrap(), 1120.0, 50.0);
        // -40 dB/decade: about -40 dB one decade above the corner.
        let stop = response.gain_at(10e3).unwrap().db;
        assert!(stop < -38.0, "stop = {stop} dB");
    }

    /// A 100 mV step settles with a small overshoot (5.7 % for Q = 0.74).
    #[test]
    fn step_response() {
        let step = Waveform::Pulse {
            initial: 2.5,
            pulsed: 2.6,
            delay: 1e-3,
            rise: 1e-6,
            fall: 1e-6,
            width: 1.0,
            period: 2.0,
        };
        let bench = bench(IndependentSource::voltage(2.5).with_waveform(step));
        let deck = bench.deck();
        let out = deck.voltage("/OUT").unwrap();
        let tran = Tran::new(1e-6, 5e-3).probe(&out);
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        // From the step at 1 ms.
        let step = result.signal(&out).unwrap().window(1e-3..).unwrap();
        assert_near("vfinal", step.final_value(), 2.6, 1e-3);
        assert_near("overshoot", step.overshoot(2.6).unwrap(), 0.057, 0.01);
    }
}
