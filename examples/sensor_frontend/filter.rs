//! Anti-aliasing low-pass filter in front of the ADC.

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named},
    parts::PartExt,
    spice::variation::Tolerance,
    subcircuit::SubcircuitGenerator,
};

use crate::{parts::RrioOpAmp, stage::StagePorts};

/// Unity-gain Sallen-Key second-order low-pass filter: 10k, 10k, 22n (feedback) and 10n (to
/// `vref`), a natural frequency of 1.07 kHz and a Q of 0.74 (about Butterworth). The resistors are
/// 1 %, the capacitors of the filter 5 % (C0G).
#[derive(Debug, Clone)]
pub struct LowPass;

impl SubcircuitGenerator for LowPass {
    type Options = ();
    type Interface = StagePorts;
    type ProbePoints = ();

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
        let resistor = || Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0));
        let capacitor = |value| Capacitor0603::new(value).with_tolerance(Tolerance::percent(5.0));
        let r1 = c.instantiate_part(Named("r1", resistor()));
        let r2 = c.instantiate_part(Named("r2", resistor()));
        let c_feedback = c.instantiate_part(Named("c_feedback", capacitor("22n")));
        let c_ground = c.instantiate_part(Named("c_ground", capacitor("10n")));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        let amp = c.instantiate_part(Named("amp", RrioOpAmp::new()));
        c.connect(input, r1.p1);
        c.connect(r1.p2, r2.p1);
        c.connect(r2.p2, amp.in_p);
        c.connect(r1.p2, c_feedback.p1);
        c.connect(c_feedback.p2, output);
        c.connect(amp.in_p, c_ground.p1);
        c.connect(c_ground.p2, vref);
        c.connect(amp.out, amp.in_n);
        c.connect(amp.out, output);
        // Supply.
        c.connect(vcc, amp.vcc);
        c.connect(gnd, amp.vee);
        c.connect(vcc, decoupling.p1);
        c.connect(gnd, decoupling.p2);
    }
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        circuit::Node,
        spice::{
            IndependentSource, SpiceDeck, Waveform,
            analysis::{Ac, Op, Tran},
            measure::Reference,
            variation::Samples,
        },
    };

    use super::*;
    use crate::bench::{Bench, SampleFailure, assert_near, assert_no_warnings, check_stage, run};

    #[test]
    fn erc() {
        check_stage(&LowPass);
    }

    /// The filter on a 5 V supply with an ideal 2.5 V reference, driven by `input`, and its
    /// output.
    fn bench(input: IndependentSource) -> (Bench, Node) {
        let (bench, _, output) = Bench::stage(Named("filter", LowPass), input);
        (bench, output)
    }

    #[test]
    fn frequency_response() {
        let (bench, output) = bench(IndependentSource::voltage(2.5).with_ac(1.0));
        let deck = bench.deck();
        let out = deck.voltage(output).unwrap();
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

    /// The -3 dB corner stays within 1 kHz to 1.25 kHz over the tolerances.
    ///
    /// The worst corners are found from one value changed at a time, which also works for a
    /// circuit with too many tolerances for `Samples::corners`. Random samples check that no
    /// combination of the values is worse.
    #[test]
    fn cutoff_over_tolerances() {
        let (bench, output) = bench(IndependentSource::voltage(2.5).with_ac(1.0));
        let netlist = bench.netlist();
        let cutoff = |deck: SpiceDeck| -> Result<f64, SampleFailure> {
            let out = deck.voltage(output)?;
            let ac = Ac::decade(50, 10.0, 10e3).probe(&out);
            let sim = deck.analysis(&ac).run()?;
            assert_no_warnings(&sim);
            let response = sim.result(&ac)?.response(&out)?;
            let band = response.band(Reference::Lowest, 3.0);
            Ok(band.and_then(|band| band.high).ok_or("no -3 dB corner")?)
        };
        let results = Samples::nominal()
            .chain(Samples::one_at_a_time(&netlist))
            .run_with_worst_corners(&netlist, cutoff, &[&|f| *f])
            .unwrap_or_else(|error| panic!("{error}"));
        // The capacitor to the reference matters the most: it lowers both the natural frequency
        // and the Q.
        let sensitivities = results.sensitivities(|f| *f);
        assert_eq!(sensitivities[0].instance, "/filter/c_ground");
        assert!(sensitivities.iter().all(|s| s.is_monotonic()));

        let report = (results.limits())
            .within("cutoff", "Hz", 1000.0..=1250.0, |f| *f)
            .report();
        assert!(report.passed(), "{report}");

        let worst = results.stats(|f| *f);
        let random = (Samples::monte_carlo(&netlist, 50, 1).run(&netlist, cutoff))
            .unwrap_or_else(|error| panic!("{error}"))
            .stats(|f| *f);
        assert!(
            random.min() >= worst.min() && random.max() <= worst.max(),
            "{random:?}"
        );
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
            width: f64::INFINITY,
            period: f64::INFINITY,
        };
        let (bench, output) = bench(IndependentSource::voltage(2.5).with_waveform(step));
        let deck = bench.deck();
        let out = deck.voltage(output).unwrap();
        let tran = Tran::new(1e-6, 5e-3).probe(&out);
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        // From the step at 1 ms.
        let step = result.signal(&out).unwrap().window(1e-3..).unwrap();
        assert_near("vfinal", step.final_value(), 2.6, 1e-3);
        assert_near("overshoot", step.overshoot(2.6).unwrap(), 0.057, 0.01);
    }
}
