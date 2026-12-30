//! Tests of the power and the current measured at the terminals of transistors, switches and
//! subcircuits.

use super::{tests::close, *};
use crate::{
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    parts::{Overridden, Part, PartExt},
    spice::{
        IndependentSource, ModelSource, SpiceElement, SpicePartInfo, Waveform,
        analysis::{Dc, Op, Tran},
        devices::{SwitchModel, VoltageSwitchSpdt},
    },
    subcircuit::SubcircuitGenerator,
    test_parts::{CustomPart, Resistor, spice_netlist},
};

const VDMOS: &str = ".model mmod VDMOS(Vto=2 Kp=20 Rd=20m Rs=5m Cgdmax=500p Cgdmin=50p Cgs=800p \
                     Cjo=300p Is=1p Rb=10m)";

/// A part of one element of `device` on the pins `pins`, with an inline model.
fn device(device: char, pins: &[&'static str], model: &str, text: &str) -> CustomPart {
    let element = SpiceElement::new(device, pins.iter().copied(), model)
        .with_model(ModelSource::inline(model, text));
    let mut pin_ids = pins.to_vec();
    pin_ids.dedup();
    CustomPart {
        ref_prefix: if device == 'X' { "U" } else { "Q" },
        pin_ids,
        kicad: None,
        spice: Some(SpicePartInfo::element(element)),
        ..CustomPart::valid()
    }
}

fn mosfet() -> CustomPart {
    device('M', &["D", "G", "S"], "mmod", VDMOS)
}

/// `/q` as a low-side switch: its pin `D` is on `D` with 10 Ω to 10 V, its pin `G` on `G` with
/// 1 kΩ to `gate`, and its pin `S` on the ground.
fn low_side(q: impl Part + 'static, gate: IndependentSource) -> CircuitBuilder {
    let mut c = CircuitBuilder::new();
    let vdd = c.instantiate_part(Named("vdd", IndependentSource::voltage(10.0)));
    let vg = c.instantiate_part(Named("vg", gate));
    let load = c.instantiate_part(Named("load", Resistor("10")));
    let rg = c.instantiate_part(Named("rg", Resistor("1k")));
    let q = c.instantiate_part(Named("q", q));
    c.connect(vdd[IndependentSource::P], load["1"]);
    c.connect(load["2"], q["D"]);
    c.connect(vg[IndependentSource::P], rg["1"]);
    c.connect(rg["2"], q["G"]);
    c.label(vdd[IndependentSource::P], NetLabel::global("VDD"));
    c.label(q["D"], NetLabel::global("D"));
    c.label(q["G"], NetLabel::global("G"));
    for pin in [vdd[IndependentSource::N], vg[IndependentSource::N], q["S"]] {
        c.label(pin, NetLabel::global("GND"));
    }
    c
}

fn all_ratings() -> Ratings {
    Ratings::new().power(1.0).current(2.0).rms_current(1.0)
}

/// The sources are written only for a rating that needs the currents, and are not among the
/// elements of the part.
#[test]
fn test_sources_at_terminals() {
    let gate = || IndependentSource::voltage(10.0);
    let plain = spice_netlist(&low_side(mosfet(), gate()));
    let voltage = mosfet().with_ratings(Ratings::new().voltage(60.0));
    assert_eq!(
        spice_netlist(&low_side(voltage, gate())).to_string(),
        plain.to_string()
    );
    let rated = spice_netlist(&low_side(mosfet().with_ratings(all_ratings()), gate()));
    assert_eq!(
        rated.to_string(),
        plain.to_string().replace(
            "MQ1 D G 0 mmod\n",
            "VMQ1_sense1 D MQ1_sense1 0\n\
             VMQ1_sense2 G MQ1_sense2 0\n\
             VMQ1_sense3 0 MQ1_sense3 0\n\
             MQ1 MQ1_sense1 MQ1_sense2 MQ1_sense3 mmod\n"
        )
    );
    let deck = rated.deck();
    let error = deck.current("/q").unwrap_err().to_string();
    assert!(
        error.contains("the voltage sources are V1 (/vdd), V2 (/vg)"),
        "{error}"
    );
    assert!(deck.device_parameter("/q", "id").is_ok());
}

/// The power of a switching MOSFET is the one that its supplies give it less that of the
/// resistors, which the device parameter `@m[p]` of ngspice is not. The sources do not change
/// the waveforms.
#[test]
fn test_switching_mosfet() {
    let gate = || {
        IndependentSource::voltage(0.0).with_waveform(Waveform::Pulse {
            initial: 0.0,
            pulsed: 10.0,
            delay: 0.0,
            rise: 10e-9,
            fall: 10e-9,
            width: 5e-6,
            period: 10e-6,
        })
    };
    let run = |part: Overridden| {
        let netlist = spice_netlist(&low_side(part, gate()));
        let deck = netlist.deck();
        let check = StressCheck::new(deck.netlist())
            .unwrap()
            .window(10e-6..30e-6);
        let supply = deck.current("/vdd").unwrap();
        let load = deck.device_parameter("/load", "p").unwrap();
        let drain = deck.voltage("D").unwrap();
        let tran = Tran::new(1e-8, 30e-6)
            .with_max_step(1e-8)
            .probes(check.probes())
            .probes([&supply, &load, &drain].map(Clone::clone));
        let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
        let average = |probe: &Probe| {
            let signal = result.signal(probe).unwrap();
            signal.window(10e-6..30e-6).unwrap().average()
        };
        let report = check.report(&result).unwrap();
        let expected = -10.0 * average(&supply) - average(&load);
        (report, expected, result.signal(&drain).unwrap())
    };
    let (report, expected, drain) = run(mosfet().with_ratings(all_ratings()));
    let power = report.get("/q", Quantity::Power).unwrap();
    // The resistor of the gate dissipates what its supply gives.
    assert!(
        close(power.value, expected, 0.05),
        "{power}, not {expected}"
    );
    let current = report.get("/q", Quantity::Current).unwrap();
    assert!(current.value < 1.1 && current.value > 0.9, "{current}");
    let rms = report.get("/q", Quantity::RmsCurrent).unwrap();
    assert!(rms.value < current.value && rms.value > 0.5, "{rms}");

    let (_, unmeasured, plain_drain) = run(mosfet().with_ratings(Ratings::new()));
    assert!(close(unmeasured, expected, 1e-2), "{unmeasured} {expected}");
    assert!(close(plain_drain.average(), drain.average(), 1e-3));
    assert!(close(plain_drain.max().value, drain.max().value, 1e-3));
}

/// A transient analysis with `uic` starts the capacitances of the MOSFET from the voltages of
/// `.ic`, as without the sources.
#[test]
fn test_initial_conditions() {
    let run = |part: Overridden, raw: bool| {
        let netlist = spice_netlist(&low_side(part, IndependentSource::voltage(0.0)));
        let deck = netlist.deck();
        let drain = deck.voltage("D").unwrap();
        let deck = if raw {
            deck.directive(".ic v(g)=5 v(D)=0.1")
        } else {
            let deck = deck.initial_condition("G", 5.0).unwrap();
            deck.initial_condition("D", 0.1).unwrap()
        };
        let tran = Tran::new(1e-8, 1e-6).with_uic().probe(&drain);
        let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
        result.signal(&drain).unwrap()
    };
    let plain = run(mosfet().with_ratings(Ratings::new()), false);
    // The gate holds the MOSFET on; from 0 V, the drain would be at 10 V.
    assert!(plain.average() < 0.5, "{}", plain.average());
    for raw in [false, true] {
        let rated = run(mosfet().with_ratings(all_ratings()), raw);
        assert!(close(rated.average(), plain.average(), 1e-3));
        assert!(close(rated.max().value, plain.max().value, 1e-3));
    }
}

/// The power at the terminals at an operating point: that of the supply less that of the
/// resistors, for every device.
#[test]
fn test_devices() {
    let parts = [
        mosfet(),
        // The source and the bulk are one pin, so one terminal.
        device(
            'M',
            &["D", "G", "S", "S"],
            "nch",
            ".model nch NMOS(vto=1 kp=0.1)",
        ),
        device(
            'Q',
            &["D", "G", "S"],
            "npn1",
            ".model npn1 NPN(is=1e-14 bf=100)",
        ),
        device(
            'J',
            &["D", "G", "S"],
            "njf1",
            ".model njf1 NJF(vto=-2 beta=0.05)",
        ),
        device(
            'Z',
            &["D", "G", "S"],
            "mes1",
            ".model mes1 NMF(vto=-2 beta=0.05)",
        ),
        // The current through 5 Ω goes to the ground node of the deck, not through a pin.
        device(
            'X',
            &["D", "G", "S"],
            "block",
            ".subckt block d g s\nR1 d s 20\nR2 d 0 5\nR3 g s 1k\n.ends",
        ),
    ];
    for part in parts {
        let name = format!("{:?}", part.spice);
        let netlist = spice_netlist(&low_side(
            part.with_ratings(all_ratings()),
            IndependentSource::voltage(2.0),
        ));
        let deck = netlist.deck();
        let check = StressCheck::new(deck.netlist()).unwrap();
        let supplies = ["/vdd", "/vg"].map(|v| deck.current(v).unwrap());
        let resistors = ["/load", "/rg"].map(|r| deck.device_parameter(r, "p").unwrap());
        let op = Op::new()
            .probes(check.probes())
            .probes(supplies.iter().cloned())
            .probes(resistors.iter().cloned());
        let result = deck.analysis(&op).run().unwrap().result(&op).unwrap();
        let get = |probe| result.get(probe).unwrap();
        let expected = -10.0 * get(&supplies[0])
            - 2.0 * get(&supplies[1])
            - get(&resistors[0])
            - get(&resistors[1]);
        let report = check.report_op(&result).unwrap();
        let power = report.get("/q", Quantity::Power).unwrap();
        assert!(power.value > 1e-3, "{name}: {power}");
        assert!(
            close(power.value, expected, 1e-4),
            "{name}: {power}, not {expected}"
        );
        let current = report.get("/q", Quantity::Current).unwrap();
        let drain = -get(&supplies[0]);
        assert!(
            close(current.value, drain, 0.05) && current.value >= drain * 0.999,
            "{name}: {current}, not {drain}"
        );
    }
}

/// Two contacts are two elements: the power is their sum and the current the largest. The control
/// pins take no power.
#[test]
fn test_switch_and_sweep() {
    let mut c = CircuitBuilder::new();
    let vin = c.instantiate_part(Named("vin", IndependentSource::voltage(1.0)));
    let vc = c.instantiate_part(Named("vc", IndependentSource::voltage(5.0)));
    let model = SwitchModel::new(2.5, 1.0, 100.0);
    let s = c.instantiate_part(Named(
        "s",
        VoltageSwitchSpdt::new(model).with_ratings(Ratings::new().power(1.0).current(0.5)),
    ));
    c.connect(vin[IndependentSource::P], s[VoltageSwitchSpdt::COM]);
    c.connect(vc[IndependentSource::P], s[VoltageSwitchSpdt::CP]);
    for pin in [
        vin[IndependentSource::N],
        vc[IndependentSource::N],
        s[VoltageSwitchSpdt::NO],
        s[VoltageSwitchSpdt::NC],
        s[VoltageSwitchSpdt::CN],
    ] {
        c.label(pin, NetLabel::global("GND"));
    }
    let netlist = spice_netlist(&c);
    let deck = netlist.deck();
    let check = StressCheck::new(deck.netlist()).unwrap();
    let dc = Dc::new(&deck.source("/vin").unwrap(), -2.0, 1.0, 0.5).probes(check.probes());
    let result = deck.analysis(&dc).run().unwrap().result(&dc).unwrap();
    let report = check.report(&result).unwrap();
    let power = report.get("/s", Quantity::Power).unwrap();
    assert!(close(power.value, 4.0 + 0.04, 1e-3), "{power}");
    assert_eq!(power.peak_at, Some(-2.0));
    let current = report.get("/s", Quantity::Current).unwrap();
    assert!(close(current.value, 2.0, 1e-3), "{current}");
}

/// A board with a rated subcircuit model of 10 Ω.
#[derive(Debug, Clone)]
struct LoadBoard;

impl SubcircuitGenerator for LoadBoard {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(
        &self,
        _options: &(),
        circuit: &mut CircuitBuilder<()>,
        [p, n]: Self::Interface,
    ) {
        let load = device(
            'X',
            &["1", "2"],
            "load",
            ".subckt load a b\nR1 a b 10\n.ends",
        );
        let load = circuit.instantiate_part(Named("u", load.with_ratings(all_ratings())));
        circuit.connect(p, load["1"]);
        circuit.connect(n, load["2"]);
    }
}

/// The names of the sources of a part on a board can be probed.
#[test]
fn test_board() {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(Named("vin", IndependentSource::voltage(2.0)));
    let [p, n] = c.instantiate_board(Named("load", LoadBoard));
    c.connect(v[IndependentSource::P], p);
    c.connect(v[IndependentSource::N], n);
    c.label(n, NetLabel::global("GND"));
    let netlist = spice_netlist(&c);
    let check = StressCheck::new(&netlist).unwrap();
    let op = Op::new().probes(check.probes());
    let sim = netlist.deck().analysis(&op).run().unwrap();
    let report = check.report_op(&sim.result(&op).unwrap()).unwrap();
    let power = report.get("/load/u", Quantity::Power).unwrap();
    assert!(close(power.value, 0.4, 1e-6), "{power}");
    let current = report.get("/load/u", Quantity::Current).unwrap();
    assert!(close(current.value, 0.2, 1e-6), "{current}");
}
