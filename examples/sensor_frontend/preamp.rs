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
        c.connect(input, coupling["1"]);
        c.connect(coupling["2"], amp[RrioOpAmp::IN_P]);
        c.connect(amp[RrioOpAmp::IN_P], bias["1"]);
        c.connect(bias["2"], vref);
        // Gain.
        c.connect(amp[RrioOpAmp::OUT], feedback["1"]);
        c.connect(feedback["2"], amp[RrioOpAmp::IN_N]);
        c.connect(amp[RrioOpAmp::IN_N], ground["1"]);
        c.connect(ground["2"], vref);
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
        analysis::{Ac, Tran},
        variation::Samples,
    };

    use super::*;
    use crate::bench::{Bench, assert_near, check_stage, run};

    #[test]
    fn erc() {
        check_stage(&Preamp::default());
    }

    /// The preamp on a 5 V supply with an ideal 2.5 V reference, driven by `input`.
    fn bench(input: IndependentSource) -> Bench {
        Bench::stage(Named("preamp", Preamp::default()), input)
    }

    #[test]
    fn gain_and_high_pass() {
        let bench = bench(IndependentSource::voltage(0.0).with_ac(1.0));
        let sim = bench.simulate([
            "ac dec 20 0.1 100k",
            r#"meas ac gain FIND vdb("/OUT") AT=1k"#,
            r#"meas ac f_low WHEN vdb("/OUT")=17.8 RISE=1"#,
        ]);
        assert_near(
            "gain (dB)",
            sim.expect_value("gain"),
            20.0 * 11f64.log10(),
            0.05,
        );
        // 1 / (2 pi 100k 1u) = 1.59 Hz.
        assert_near("f_low (Hz)", sim.expect_value("f_low"), 1.59, 0.1);
    }

    /// The gain at 1 kHz stays within 11 ± 2 % over the tolerances of the gain resistors and
    /// from -40 °C to 85 °C.
    #[test]
    fn gain_over_tolerances() {
        let bench = bench(IndependentSource::voltage(0.0).with_ac(1.0));
        let netlist = bench.netlist();
        let samples = Samples::corners(&netlist).with_temperatures([-40.0, 25.0, 85.0]);
        let results = samples
            .run(&netlist, |deck| {
                let out = deck.voltage("/OUT")?;
                let ac = Ac::decade(10, 100.0, 10e3).probe(&out);
                let response = deck.analysis(&ac).run()?.result(&ac)?.response(&out)?;
                let gain = response
                    .gain_at(1e3)
                    .ok_or("1 kHz is outside the analysis")?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(10f64.powf(gain.db / 20.0))
            })
            .unwrap_or_else(|error| panic!("{error}"));
        let (sample, low) = results.lowest_by(|gain| *gain);
        assert!(*low > 11.0 * 0.98, "gain {low} at {sample}");
        let (sample, high) = results.highest_by(|gain| *gain);
        assert!(*high < 11.0 * 1.02, "gain {high} at {sample}");
        // The ends: 1 + 99k / 10.1k and 1 + 101k / 9.9k.
        let stats = results.stats(|gain| *gain);
        assert_near("lowest gain", stats.min(), 1.0 + 99.0 / 10.1, 0.01);
        assert_near("highest gain", stats.max(), 1.0 + 101.0 / 9.9, 0.01);
    }

    /// A 10 mV amplitude input gives 110 mV around the reference (this also fails if the
    /// feedback were positive, which the AC analysis alone does not show).
    #[test]
    fn small_signal() {
        let bench =
            bench(IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 0.01, 1e3)));
        let (vmin, vmax) = output_range(&bench);
        assert_near("vmax", vmax, 2.5 + 0.11, 0.003);
        assert_near("vmin", vmin, 2.5 - 0.11, 0.003);
    }

    /// A 0.4 V amplitude input would give 4.4 V; the output clips at the rails.
    #[test]
    fn clips_at_the_rails() {
        let bench =
            bench(IndependentSource::voltage(0.0).with_waveform(Waveform::sin(0.0, 0.4, 1e3)));
        let (vmin, vmax) = output_range(&bench);
        assert_near("vmax", vmax, 4.99, 0.02);
        assert_near("vmin", vmin, 0.01, 0.02);
    }

    /// The range of `OUT` from 1 ms to 3 ms, after the start-up.
    fn output_range(bench: &Bench) -> (f64, f64) {
        let deck = bench.deck();
        let out = deck.voltage("/OUT").unwrap();
        let tran = Tran::new(1e-6, 3e-3).with_start(1e-3).probe(&out);
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        let vout = result.get(&out).unwrap().iter().copied();
        vout.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
    }
}
