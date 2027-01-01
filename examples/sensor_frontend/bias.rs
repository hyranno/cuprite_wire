//! Mid-supply reference: the AC ground of the single-supply signal chain.

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    parts::PartExt,
    spice::variation::Tolerance,
    subcircuit::{Interface, ProbePoint, ProbePoints, SubcircuitGenerator},
};

use crate::parts::RrioOpAmp;

/// Divides the supply by two, filters it and buffers it with an op-amp. The divider is 1 %, and the
/// op-amp has an input offset voltage of up to 5 mV.
#[derive(Debug, Clone)]
pub struct MidSupply;

/// The interface of [`MidSupply`].
#[derive(Interface)]
pub struct MidSupplyPorts<T = Node> {
    pub vcc: T,
    pub gnd: T,
    pub vref: T,
}

/// The points inside [`MidSupply`] that its tests probe.
#[derive(ProbePoints)]
pub struct MidSupplyProbes {
    /// The filtered divider, before the buffer.
    pub divider: ProbePoint,
}

impl SubcircuitGenerator for MidSupply {
    type Options = ();
    type Interface = MidSupplyPorts;
    type ProbePoints = MidSupplyProbes;

    fn construct_subcircuit(
        &self,
        _options: &(),
        c: &mut CircuitBuilder,
        interface: Self::Interface,
    ) -> MidSupplyProbes {
        let MidSupplyPorts { vcc, gnd, vref } = interface;
        let divider = || Resistor0603::new("100k").with_tolerance(Tolerance::percent(1.0));
        let upper = c.instantiate_part(Named("r_upper", divider()));
        let lower = c.instantiate_part(Named("r_lower", divider()));
        let filter = c.instantiate_part(Named("c_filter", Capacitor0603::new("1u")));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        // The offset is 0 nominally, so its tolerance is absolute (in volts), not in percent.
        let buffer = RrioOpAmp::new()
            .with_spice_params([(RrioOpAmp::PARAM_VOS, "0")])
            .with_param_tolerance(RrioOpAmp::PARAM_VOS, Tolerance::absolute(-5e-3, 5e-3));
        let amp = c.instantiate_part(Named("buffer", buffer));
        // Divider, filtered (corner 3.2 Hz with 50k and 1u).
        c.connect(vcc, upper.p1);
        c.connect(upper.p2, lower.p1);
        c.connect(lower.p2, gnd);
        c.connect(upper.p2, filter.p1);
        c.connect(filter.p2, gnd);
        // Follower.
        c.connect(upper.p2, amp.in_p);
        c.connect(amp.out, amp.in_n);
        c.connect(amp.out, vref);
        // Supply.
        c.connect(vcc, amp.vcc);
        c.connect(gnd, amp.vee);
        c.connect(vcc, decoupling.p1);
        c.connect(gnd, decoupling.p2);
        MidSupplyProbes {
            divider: filter.p1.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        erc::{ErcSettings, check_subcircuit},
        parts::PinType,
        spice::{
            IndependentSource, Waveform,
            analysis::{Op, Tran},
            variation::Samples,
        },
    };

    use super::*;
    use crate::bench::{Bench, SampleFailure, assert_near, assert_no_warnings, run};

    #[test]
    fn erc() {
        let ports = MidSupplyPorts {
            vcc: Some(PinType::PowerOut),
            gnd: Some(PinType::PowerOut),
            vref: Some(PinType::Input),
        };
        check_subcircuit(&MidSupply, &(), &ports, &ErcSettings::default())
            .unwrap()
            .assert_clean();
    }

    /// The reference on `supply`, its output, and the points inside it.
    fn bench(supply: IndependentSource) -> (Bench, Node, MidSupplyProbes) {
        let mut bench = Bench::new(supply);
        let (ports, points) = bench.circuit.instantiate_probed(Named("bias", MidSupply));
        bench.circuit.connect(ports.vcc, bench.vcc);
        bench.circuit.connect(ports.gnd, bench.gnd);
        // A 1 mA load at 2.5 V, as if other stages were biased from the reference.
        let load = bench
            .circuit
            .instantiate_part(Named("load", Resistor0603::new("2.5k")));
        bench.circuit.connect(load.p1, ports.vref);
        bench.circuit.connect(load.p2, bench.gnd);
        (bench, ports.vref, points)
    }

    /// After power-up the reference settles at half the supply, also under load.
    ///
    /// A transient analysis rather than an operating point: with the op-amp inputs swapped, the
    /// operating point would still find the (unstable) balance, while the transient runs away.
    #[test]
    fn half_supply() {
        for supply in [3.3, 5.0] {
            // The supply ramps up in 1 ms.
            let ramp = Waveform::Pwl(vec![(0.0, 0.0), (1e-3, supply)]);
            let (bench, output, _) = bench(IndependentSource::voltage(0.0).with_waveform(ramp));
            // The divider's filter settles with a time constant of 50 ms.
            let deck = bench.deck();
            let vref = deck.voltage(output).unwrap();
            let tran = Tran::new(100e-6, 600e-3).probe(&vref);
            let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
            let last = *result.get(&vref).unwrap().last().unwrap();
            assert_near("vref", last, supply / 2.0, 1e-3);
        }
    }

    /// The filter keeps a step of the supply off the reference: 1 ms after one of 0.5 V, the reference
    /// has moved by 5 mV (0.25 V x 1 ms / 50 ms).
    #[test]
    fn supply_step() {
        let step = Waveform::Pwl(vec![(0.0, 5.0), (1e-3, 5.0), (1.001e-3, 5.5)]);
        let (bench, output, points) = bench(IndependentSource::voltage(5.0).with_waveform(step));
        let deck = bench.deck();
        let (vref, divider) = (
            deck.voltage(output).unwrap(),
            deck.voltage(points.divider).unwrap(),
        );
        let tran = Tran::new(10e-6, 2e-3).probe(&vref).probe(&divider);
        let result = run(&deck.analysis(&tran)).result(&tran).unwrap();
        for probe in [&vref, &divider] {
            let last = *result.get(probe).unwrap().last().unwrap();
            assert_near("after the step", last, 2.505, 0.5e-3);
        }
    }

    /// On 5 V the reference is within 2.5 V ± 30 mV: 25 mV from the 1 % of the divider
    /// (5 V x 99 / 200 = 2.475 V) and 5 mV from the offset of the op-amp.
    #[test]
    fn reference_over_tolerances() {
        let (bench, output, _) = bench(IndependentSource::voltage(5.0));
        let netlist = bench.netlist();
        let results = Samples::corners(&netlist)
            .run(&netlist, |deck| {
                let vref = deck.voltage(output)?;
                let op = Op::new().probe(&vref);
                let sim = deck.analysis(&op).run()?;
                assert_no_warnings(&sim);
                Ok::<_, SampleFailure>(sim.result(&op)?.get(&vref)?)
            })
            .unwrap_or_else(|error| panic!("{error}"));
        let (sample, low) = results.lowest_by(|vref| *vref);
        assert_near(&format!("lowest vref at {sample}"), *low, 2.470, 1e-3);
        let (sample, high) = results.highest_by(|vref| *vref);
        assert_near(&format!("highest vref at {sample}"), *high, 2.530, 1e-3);
    }
}
