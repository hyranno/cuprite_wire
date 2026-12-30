//! AC-coupled non-inverting preamplifier, biased at the reference.

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named},
    parts::PartExt,
    spice::variation::Tolerance,
    subcircuit::SubcircuitGenerator,
};

use crate::{parts::RrioOpAmp, stage::StagePorts};

/// Gain `1 + feedback / ground` above the input high-pass corner (1.6 Hz with 1u and 100k).
/// The output sits at `vref` without a signal. The gain resistors are 1 %.
#[derive(Debug, Clone)]
pub struct Preamp {
    /// The feedback resistor, from the output to the inverting input.
    pub feedback: &'static str,
    /// The gain-setting resistor, from the inverting input to `vref`.
    pub ground: &'static str,
}

impl Default for Preamp {
    /// A gain of 11 (20.8 dB).
    fn default() -> Self {
        Self {
            feedback: "100k",
            ground: "10k",
        }
    }
}

impl SubcircuitGenerator for Preamp {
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
        let coupling = c.instantiate_part(Named("c_in", Capacitor0603::new("1u")));
        let bias = c.instantiate_part(Named("r_bias", Resistor0603::new("100k")));
        let one_percent = Tolerance::percent(1.0);
        let feedback = Resistor0603::new(self.feedback).with_tolerance(one_percent);
        let feedback = c.instantiate_part(Named("r_feedback", feedback));
        let ground = Resistor0603::new(self.ground).with_tolerance(one_percent);
        let ground = c.instantiate_part(Named("r_ground", ground));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        let amp = c.instantiate_part(Named("amp", RrioOpAmp::new()));
        // Input coupling, biased at the reference.
        c.connect(input, coupling.p1);
        c.connect(coupling.p2, amp.in_p);
        c.connect(amp.in_p, bias.p1);
        c.connect(bias.p2, vref);
        // Gain.
        c.connect(amp.out, feedback.p1);
        c.connect(feedback.p2, amp.in_n);
        c.connect(amp.in_n, ground.p1);
        c.connect(ground.p2, vref);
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
            IndependentSource, Waveform,
            analysis::{Ac, Noise, Tran},
            measure::Reference,
            sources::IndependentSourceNodes,
            stress::{Quantity, StressCheck},
            variation::Samples,
        },
    };

    use super::*;
    use crate::bench::{Bench, SampleFailure, assert_near, assert_no_warnings, check_stage, run};

    #[test]
    fn erc() {
        check_stage(&Preamp::default());
    }

    /// The preamp on a 5 V supply with an ideal 2.5 V reference, driven by `input`, and its
    /// output.
    fn bench(input: IndependentSource) -> (Bench, Node) {
        let (bench, _, output) = bench_with_input(input);
        (bench, output)
    }

    /// The same with the source of the input, which the noise is referred to.
    fn bench_with_input(input: IndependentSource) -> (Bench, IndependentSourceNodes, Node) {
        Bench::stage(Named("preamp", Preamp::default()), input)
    }

    #[test]
    fn gain_and_high_pass() {
        let (bench, output) = bench(IndependentSource::voltage(0.0).with_ac(1.0));
        let deck = bench.deck();
        let out = deck.voltage(output).unwrap();
        let ac = Ac::decade(20, 0.1, 100e3).probe(&out);
        let result = run(&deck.analysis(&ac)).result(&ac).unwrap();
        // The input source has an AC magnitude of 1, so the output is the gain.
        let response = result.response(&out).unwrap();
        let gain = response.gain_at(1e3).unwrap();
        assert_near("gain (dB)", gain.db, 20.0 * 11f64.log10(), 0.05);
        // 1 / (2 pi 100k 1u) = 1.59 Hz, 3 dB below the gain of 11.
        let band = response.band(Reference::Db(gain.db), 3.0).unwrap();
        assert_near("f_low (Hz)", band.low.unwrap(), 1.59, 0.1);
    }

    /// The noise referred to the input is the thermal noise of the gain resistors in parallel
    /// (100k || 10k = 9.09k): sqrt(4 k T R) = 12.3 nV/sqrt(Hz) at 27 °C. The coupling capacitor
    /// shorts the noise of the bias resistor above the high-pass corner. Most of the noise is that
    /// of the resistor to the reference, since the gain amplifies it and not that of the feedback.
    #[test]
    fn input_noise() {
        let (bench, input, output) = bench_with_input(IndependentSource::voltage(0.0).with_ac(1.0));
        let deck = bench.deck();
        let out = deck.voltage(output).unwrap();
        let noise = Noise::decade(&out, &deck.source(&input).unwrap(), 10, 10.0, 100e3).by_part();
        let result = run(&deck.analysis(&noise)).result(&noise).unwrap();
        let density = result.total().input_density_at(1e3).unwrap();
        assert_near("input noise (nV/sqrt(Hz))", density * 1e9, 12.3, 0.5);
        // At the output, in the band the filter passes: 11 x 12.3 nV x sqrt(1.1 kHz) = 4.5 uV.
        let rms = result.total().integrated_output(10.0..1.1e3).unwrap();
        assert_near("output noise (uV rms)", rms * 1e6, 4.5, 0.3);
        // 10^2 x 10k of the resistor to the reference, to 100k of the feedback: 10 of 11 parts.
        let largest = &result.contributions(10.0..1.1e3).unwrap()[0];
        assert_eq!(largest.instance, "/preamp/r_ground");
        assert_near("share of r_ground", largest.share, 10.0 / 11.0, 0.01);
    }

    /// The gain at 1 kHz stays within 11 ± 2 %, and the noise referred to the input below
    /// 14 nV/sqrt(Hz), over the tolerances of the gain resistors and from -40 °C to 85 °C.
    #[test]
    fn limits_over_tolerances() {
        struct Response {
            gain: f64,
            noise: f64,
        }
        let (bench, input, output) = bench_with_input(IndependentSource::voltage(0.0).with_ac(1.0));
        let netlist = bench.netlist();
        let samples = Samples::nominal()
            .chain(Samples::corners(&netlist))
            .chain(Samples::monte_carlo(&netlist, 20, 1))
            .with_temperatures([-40.0, 25.0, 85.0]);
        let results = samples
            .run(&netlist, |deck| {
                let out = deck.voltage(output)?;
                let ac = Ac::decade(10, 100.0, 10e3).probe(&out);
                let noise = Noise::decade(&out, &deck.source(&input)?, 10, 100.0, 10e3);
                let sim = deck.analysis(&ac).analysis(&noise).run()?;
                assert_no_warnings(&sim);
                let response = sim.result(&ac)?.response(&out)?;
                let gain = response.gain_at(1e3).ok_or("1 kHz is outside the AC")?;
                let density = sim.result(&noise)?.input_density_at(1e3);
                Ok::<_, SampleFailure>(Response {
                    gain: 10f64.powf(gain.db / 20.0),
                    noise: density.ok_or("1 kHz is outside the noise")? * 1e9,
                })
            })
            .unwrap_or_else(|error| panic!("{error}"));
        let report = results
            .limits()
            .within("gain", "", 11.0 * 0.98..=11.0 * 1.02, |r| r.gain)
            .at_most("input noise", "nV/sqrt(Hz)", 14.0, |r| r.noise)
            .report();
        assert!(report.passed(), "{report}");
        println!("{report}"); // the margins, with `cargo test -- --nocapture`
        // The ends: 1 + 99k / 10.1k and 1 + 101k / 9.9k.
        let gain = report.get("gain").unwrap();
        assert_near("lowest gain", gain.lowest, 1.0 + 99.0 / 10.1, 0.01);
        assert_near("highest gain", gain.highest, 1.0 + 101.0 / 9.9, 0.01);
    }

    /// A 10 mV amplitude input gives 110 mV around the reference (this also fails if the
    /// feedback were positive, which the AC analysis alone does not show).
    #[test]
    fn small_signal() {
        let (bench, output) =
            bench(IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 0.01, 1e3)));
        let (vmin, vmax) = output_range(&bench, output);
        assert_near("vmax", vmax, 2.5 + 0.11, 0.003);
        assert_near("vmin", vmin, 2.5 - 0.11, 0.003);
    }

    /// A 0.4 V amplitude input would give 4.4 V; the output clips at the rails.
    #[test]
    fn clips_at_the_rails() {
        let (bench, output) =
            bench(IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 0.4, 1e3)));
        let (vmin, vmax) = output_range(&bench, output);
        assert_near("vmax", vmax, 4.99, 0.02);
        assert_near("vmin", vmin, 0.01, 0.02);
    }

    /// The output keeps off the rails up to 4 V peak to peak, which a distortion near 0 shows. The
    /// sine of 4.4 V cut at 2.49 V has 20 %. The op-amp model has no distortion but clipping, so
    /// this says nothing about the small distortion of a real op-amp.
    #[test]
    fn distortion() {
        let thd = |amplitude: f64| {
            let sine = Waveform::sin(0.0, amplitude, 1e3);
            let (bench, output) = bench(IndependentSource::voltage(0.0).with_waveform(sine));
            let deck = bench.deck();
            let out = deck.voltage(output).unwrap();
            let tran = Tran::new(5e-6, 5e-3).with_start(1e-3).probe(&out);
            let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
            result.signal(&out).unwrap().thd(1e3, 10).unwrap()
        };
        assert_near("THD at 110 mV", thd(0.01), 0.0, 1e-5);
        assert_near("THD at 2 V", thd(2.0 / 11.0), 0.0, 1e-5);
        assert_near("THD when clipping", thd(0.4), 0.201, 0.005);
    }

    /// Even when the input drives the output into the rails, no part goes beyond 90 % of its
    /// ratings: the typical ones of the basic resistors and capacitors, and 6 V for the op-amp.
    #[test]
    fn stress_when_clipping() {
        let (bench, _) =
            bench(IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 0.4, 1e3)));
        let deck = bench.deck();
        let check = StressCheck::new(deck.netlist())
            .unwrap()
            .derating(0.9)
            .window(1e-3..);
        let tran = Tran::new(1e-6, 3e-3).probes(check.probes());
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        let report = check.report(&result).unwrap();
        assert!(report.passed(), "{report}");
        // The op-amp sees the whole supply.
        let amp = report.get("/preamp/amp", Quantity::Voltage).unwrap();
        assert_near("op-amp supply (V)", amp.value, 5.0, 1e-6);
        // Only the sources of the bench have no ratings.
        let unrated: Vec<_> = report.unrated().iter().map(|part| &part.instance).collect();
        assert_eq!(unrated, ["/input", "/supply", "/vref"]);
    }

    /// The range of `output` from 1 ms to 3 ms, after the start-up.
    fn output_range(bench: &Bench, output: Node) -> (f64, f64) {
        let deck = bench.deck();
        let out = deck.voltage(output).unwrap();
        let tran = Tran::new(1e-6, 3e-3).with_start(1e-3).probe(&out);
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        let vout = result.get(&out).unwrap().iter().copied();
        vout.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
    }
}
