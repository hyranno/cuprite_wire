use cuprite_wire_ibis::{Corner, IbisFile, parse, spice::Parasitics};

use super::*;
use crate::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{Simulator, analysis::Tran, tests::on_each_simulator},
    test_parts::{Line, LineDeck, deck_of},
};

/// Linear tables of 82.5 ohms (40 mA at 3.3 V), clamps beyond the supply, and edges of 1 ns
/// (dt / 0.6) over the 20-80 % of the swing.
const IBS: &str = "\
[IBIS Ver] 5.0
[File Name] test.ibs
[Component] Chip
[Manufacturer] Nobody
[Package]
R_pkg 0.1 NA NA
L_pkg 2n NA NA
C_pkg 0.5p NA NA
[Pin] signal_name model_name
1 IO io
2 IN in
3 OD od
4 VCC POWER
5 SEL sel
7 OUT out
8 TX+ out
9 TX- out
10 RX+ in
11 RX- in
[Diff Pin] inv_pin vdiff tdelay_typ tdelay_min tdelay_max
8 9 NA -0.5n NA NA
11 10 0.1 NA NA NA
[Series Pin Mapping] pin_2 model_name
10 11 term
[Model Selector] sel
io I/O
in Input
[Model] io
Model_type I/O
Vinl = 0.8
Vinh = 2.0
C_comp 2p NA NA
[Voltage Range] 3.3 NA NA
[Pulldown]
-3.3 -40m NA NA
6.6 80m NA NA
[Pullup]
-3.3 40m NA NA
6.6 -80m NA NA
[GND Clamp]
-3.3 -100m NA NA
-0.6 0 NA NA
6.6 0 NA NA
[POWER Clamp]
-3.3 100m NA NA
-0.6 0 NA NA
6.6 0 NA NA
[Ramp]
dV/dt_r 1.98/0.6n NA NA
dV/dt_f 1.98/0.6n NA NA
[Model] in
Model_type Input
Vinl = 1.0
Vinh = 2.3
C_comp 1p NA NA
[Voltage Range] 3.3 NA NA
[GND Clamp]
-3.3 -100m NA NA
-0.6 0 NA NA
6.6 0 NA NA
[Model] od
Model_type Open_drain
C_comp 2p NA NA
[Pulldown]
-3.3 -40m NA NA
6.6 80m NA NA
[Ramp]
dV/dt_r 1.98/0.6n NA NA
dV/dt_f 1.98/0.6n NA NA
[Model] out
Model_type Output
[Voltage Range] 3.3 NA NA
[Pulldown]
-3.3 -40m NA NA
6.6 80m NA NA
[Pullup]
-3.3 40m NA NA
6.6 -80m NA NA
[Ramp]
dV/dt_r 1.98/0.6n NA NA
dV/dt_f 1.98/0.6n NA NA
[Model] term
Model_type Series
[R Series] 100 NA NA
[END]
";

fn ibs() -> IbisFile {
    parse(IBS).unwrap()
}

fn buffer(pin: &str) -> IbisBuffer {
    IbisBuffer::of_pin(&ibs(), "Chip", pin, Corner::Typ).unwrap()
}

#[test]
fn test_of_pin_errors() {
    let error = |component, pin| {
        IbisBuffer::of_pin(&ibs(), component, pin, Corner::Typ)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(error("Other", "1"), "no [Component] `Other`");
    assert_eq!(error("Chip", "99"), "component `Chip` has no pin `99`");
    assert_eq!(
        error("Chip", "4"),
        "pin `4` has no model: it is a POWER pin"
    );
    let model_error = |pin, model| {
        IbisBuffer::of_pin_model(&ibs(), "Chip", pin, model, Corner::Typ)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        model_error("5", "od"),
        "pin `5` has no model: `od` is not a model of `sel`"
    );
    assert_eq!(
        model_error("1", "in"),
        "pin `1` has no model: `in` is not a model of `io`"
    );
}

#[test]
fn test_model_selector() {
    // The first model of the selector is the default.
    let default = IbisBuffer::of_pin(&ibs(), "Chip", "5", Corner::Typ).unwrap();
    assert_eq!(default.model_name(), "io");
    let chosen = IbisBuffer::of_pin_model(&ibs(), "Chip", "5", "in", Corner::Typ).unwrap();
    assert_eq!(chosen.model_name(), "in");
    assert!(!chosen.is_driver());
    // A pin naming a model takes the model's own name.
    let io = IbisBuffer::of_pin_model(&ibs(), "Chip", "1", "io", Corner::Typ).unwrap();
    assert_eq!(io, buffer("1"));
}

/// An input without `Vinl` and `Vinh` takes the defaults of the specification, noted; `[Model
/// Spec]` still overrides one of them.
#[test]
fn test_default_thresholds() {
    let ibs = parse(
        "[IBIS Ver] 5.0\n[File Name] t.ibs\n\
         [Model] in\nModel_type Input\nC_comp 1p NA NA\n[Voltage Range] 3.3 NA NA\n\
         [Model Spec]\nVinh 1.7 NA NA\n[END]\n",
    )
    .unwrap();
    let buffer = IbisBuffer::new(ibs.model("in").unwrap(), &Parasitics::NONE, Corner::Typ).unwrap();
    let input = buffer.input().unwrap();
    assert_eq!((input.threshold_low, input.threshold_high), (0.8, 1.7));
    assert_eq!(
        buffer.notes(),
        ["the model lacks Vinl: the default 0.8 V of the specification is assumed"]
    );
}

/// The keywords that are not simulated and `Polarity Inverting` are noted; only the keywords are
/// logged.
#[test]
fn test_unsupported_notes() {
    let model = |extra: &str| {
        let text = format!(
            "[IBIS Ver] 5.0\n[Model] in\nModel_type Input\nVinl = 0.8\nVinh = 2.0\n\
             C_comp 1p NA NA\n{extra}\n[END]\n"
        );
        parse(&text).unwrap().models.remove(0)
    };
    let notes = |model: &Model| {
        let buffer = IbisBuffer::new(model, &Parasitics::NONE, Corner::Typ).unwrap();
        buffer.notes().to_vec()
    };

    let submodel = model("[Add Submodel]\nhold All\n[ISSO_PU]\n0 1 NA NA");
    let expected = [
        "[Add Submodel] is not supported: the submodels (bus hold, dynamic clamps) are left out",
        "[ISSO PU] is not supported: the supplies of the buffer are ideal",
    ];
    assert_eq!(notes(&submodel), expected);
    assert_eq!(
        unsupported_warning(&submodel).unwrap(),
        format!("IBIS model `in`: {}; {}", expected[0], expected[1])
    );

    let inverting = model("Polarity Inverting");
    let [note] = &notes(&inverting)[..] else {
        panic!("{:?}", notes(&inverting));
    };
    assert!(note.contains("`Polarity Inverting`"), "{note}");
    assert_eq!(unsupported_warning(&inverting), None);

    // Neither a subparameter that is read nor one for measurements is noted.
    let quiet = model(
        "Polarity Non-Inverting\nEnable Active-Low\n[Unknown]\n[Model Spec]\nS_overshoot_high 4 NA NA",
    );
    assert!(!quiet.skipped.is_empty());
    assert_eq!(notes(&quiet), [] as [String; 0]);
}

#[test]
fn test_buffer() {
    let io = buffer("1");
    assert_eq!(io.model_name(), "io");
    assert!(io.is_driver());
    assert_eq!(io.edges().unwrap().rising.duration(), 1e-9);
    assert_eq!(io.notes(), [] as [String; 0]);
    let input = io.input().unwrap();
    assert_eq!((input.threshold_low, input.threshold_high), (0.8, 2.0));
    assert_eq!(input.capacitance, 2e-12);
    assert!(io.name.starts_with("cuprite_ibis_model_"), "{}", io.name);
    assert!(
        io.text
            .contains(&format!("\n.subckt {} pin ref ku kd\n", io.name)),
        "{}",
        io.text
    );
    // The package is part of the definition.
    let ibs = ibs();
    let bare = IbisBuffer::new(ibs.model("io").unwrap(), &Parasitics::NONE, Corner::Typ).unwrap();
    assert_ne!(bare.name, io.name);
    assert_eq!(buffer("1").name, io.name);

    let od = buffer("3");
    assert!(od.input().is_none());
    assert!(od.can_drive(Level::Low) && od.can_drive(Level::HiZ));
    assert!(!od.can_drive(Level::High));
    let out = buffer("7");
    assert!(!out.can_drive(Level::HiZ));
    assert!(!buffer("2").can_drive(Level::Low));
}

#[test]
fn test_diff_buffer() {
    let ibs = ibs();
    let tx = IbisDiffBuffer::of_pin(&ibs, "Chip", "9", Corner::Typ).unwrap();
    assert_eq!(tx.p(), &buffer("8"));
    assert_eq!(tx.n(), &buffer("9"));
    assert_eq!((tx.vdiff(), tx.tdelay()), (None, -0.5e-9));
    assert!(tx.notes().is_empty(), "{:?}", tx.notes());
    assert_eq!(tx.termination(), None);
    // The inverting pin comes first in the row; the termination is mapped from 10 to 11.
    let rx = IbisDiffBuffer::of_pin(&ibs, "Chip", "10", Corner::Typ).unwrap();
    assert_eq!(rx.p(), &buffer("11"));
    assert_eq!((rx.vdiff(), rx.tdelay()), (Some(0.1), 0.0));
    // A delay does not matter to an input pair.
    assert!(rx.notes().is_empty(), "{:?}", rx.notes());
    let term = rx.termination().unwrap();
    assert_eq!(term.model_name(), "term");
    assert_eq!(
        term,
        &IbisSeries::of_pins(&ibs, "Chip", "11", "10", Corner::Typ).unwrap()
    );
    assert!(
        term.name.starts_with("cuprite_ibis_series_"),
        "{}",
        term.name
    );
    assert!(term.text.contains("\nRS pin1 pin2 1e2\n"), "{}", term.text);

    assert_eq!(
        IbisDiffBuffer::of_pin(&ibs, "Chip", "1", Corner::Typ)
            .unwrap_err()
            .to_string(),
        "pin `1` of component `Chip` is not in [Diff Pin]"
    );
    assert_eq!(
        IbisDiffBuffer::of_pin_model(&ibs, "Chip", "8", "in", Corner::Typ)
            .unwrap_err()
            .to_string(),
        "pin `8` has no model: `in` is not a model of `out`"
    );
    assert_eq!(
        IbisSeries::of_pins(&ibs, "Chip", "8", "9", Corner::Typ)
            .unwrap_err()
            .to_string(),
        "component `Chip` has no [Series Pin Mapping] between pins `8` and `9`"
    );
    assert_eq!(
        IbisSeries::new(ibs.model("in").unwrap(), Corner::Typ)
            .unwrap_err()
            .to_string(),
        "model `in`: a series subcircuit needs a `Series` model, not `Input`"
    );
}

#[test]
fn test_diff_buffer_defaults() {
    let ibs = parse(
        &IBS.replace(
            "11 10 0.1 NA NA NA\n",
            "11 10 NA NA NA NA\n1 12 NA NA NA NA\n7 13 NA 1n NA NA\n",
        )
        .replace("[Diff Pin]", "12 IO2 io\n13 OUT2 out\n[Diff Pin]"),
    )
    .unwrap();
    let pair = |pin, corner| IbisDiffBuffer::of_pin(&ibs, "Chip", pin, corner).unwrap();
    let threshold = "[Diff Pin] gives no vdiff: the default 0.2 V of the specification is assumed";
    let delay = "[Diff Pin] gives no tdelay_typ: the default 0 s of the specification is assumed";

    let rx = pair("10", Corner::Typ);
    assert_eq!(
        (rx.vdiff(), rx.notes()),
        (Some(0.2), &[threshold.to_string()][..])
    );
    let io = pair("1", Corner::Typ);
    assert_eq!((io.vdiff(), io.tdelay()), (Some(0.2), 0.0));
    assert_eq!(io.notes(), [threshold, delay]);

    // `NA` as tdelay_min is 0, and as tdelay_max the typical delay.
    assert!(pair("7", Corner::Typ).notes().is_empty());
    let min = pair("7", Corner::Min);
    assert_eq!((min.vdiff(), min.tdelay()), (None, 0.0));
    assert_eq!(min.notes(), [delay.replace("_typ", "_min")]);
    let max = pair("7", Corner::Max);
    assert_eq!((max.tdelay(), max.notes()), (1e-9, &[][..]));
}

#[test]
#[should_panic(expected = "must be finite")]
fn test_diff_buffer_rejects_nan() {
    IbisDiffBuffer::new(buffer("8"), buffer("9"), Some(f64::NAN), 0.0);
}

#[test]
fn test_diff_driver_subcircuit() {
    let tx = IbisDiffBuffer::of_pin(&ibs(), "Chip", "8", Corner::Typ).unwrap();
    let driver = IbisDiffDriver::new(
        tx.clone(),
        DigitalSequence::new(Level::Low).at(1e-9, Level::High),
    );
    // The delay is that of the non-inverting pin relative to the inverting one: at -0.5 ns, the
    // inverting pin plays the complement 0.5 ns later.
    let (start, end) = (1e-9 + 0.5e-9, 1e-9 + 0.5e-9 + 1e-9);
    assert_eq!(
        driver.body(),
        format!(
            "VKUP kuP ref PWL( 0 0 1e-9 0 2e-9 1 )\n\
             VKDP kdP ref PWL( 0 1 1e-9 1 2e-9 0 )\n\
             XBP p ref kuP kdP {0}\n\
             VKUN kuN ref PWL( 0 1 {start:e} 1 {end:e} 0 )\n\
             VKDN kdN ref PWL( 0 0 {start:e} 0 {end:e} 1 )\n\
             XBN n ref kuN kdN {0}\n",
            tx.p().name
        )
    );
    // A positive delay delays the non-inverting pin.
    let late = IbisDiffDriver::new(
        IbisDiffBuffer::new(tx.p().clone(), tx.n().clone(), None, 0.5e-9),
        DigitalSequence::new(Level::Low).at(1e-9, Level::High),
    );
    assert!(
        late.body()
            .starts_with(&format!("VKUP kuP ref PWL( 0 0 {start:e} 0 {end:e} 1 )\n")),
        "{}",
        late.body()
    );
    let Some(SpicePartInfo::Elements { elements, .. }) = driver.spice() else {
        panic!()
    };
    assert_eq!(elements[0].nodes, ["p", "n", "gnd"]);
    // Both buffers and the wrapper.
    assert_eq!(elements[0].models.len(), 3);

    let rx = IbisDiffBuffer::of_pin(&ibs(), "Chip", "10", Corner::Typ).unwrap();
    let Some(SpicePartInfo::Elements { elements, .. }) = IbisDiffReceiver::new(rx.clone()).spice()
    else {
        panic!()
    };
    let ModelSource::Inline { text, .. } = &elements[0].models[3] else {
        panic!()
    };
    assert!(
        text.contains(&format!(
            "\nXBP p ref {0}\nXBN n ref {0}\nXT p n {1}\n",
            rx.p().name,
            rx.termination().unwrap().name
        )),
        "{text}"
    );
}

#[test]
fn test_diff_driver_open_drain() {
    // An open drain pin releases where it would drive high.
    let od = buffer("3");
    let pair = IbisDiffBuffer::new(od.clone(), od.clone(), None, 0.0);
    let driver = IbisDiffDriver::new(pair, DigitalSequence::new(Level::Low));
    assert_eq!(
        driver.body(),
        format!(
            "VKUP kuP ref PWL( 0 0 )\nVKDP kdP ref PWL( 0 1 )\nXBP p ref kuP kdP {0}\n\
             VKUN kuN ref PWL( 0 0 )\nVKDN kdN ref PWL( 0 0 )\nXBN n ref kuN kdN {0}\n",
            od.name
        )
    );
}

#[test]
#[should_panic(expected = "the IBIS model `out` (Output) cannot drive HiZ")]
fn test_diff_driver_hiz_not_driven() {
    let pair = IbisDiffBuffer::new(buffer("1"), buffer("7"), None, 0.0);
    let _ = IbisDiffDriver::new(pair, DigitalSequence::new(Level::HiZ));
}

#[test]
#[should_panic(expected = "the IBIS model `out` (Output) cannot drive HiZ")]
fn test_driver_level_not_driven() {
    let _ = IbisDriver::new(
        buffer("7"),
        DigitalSequence::new(Level::Low).at(1e-9, Level::HiZ),
    );
}

#[test]
#[should_panic(expected = "the IBIS model `in` (Input) does not drive")]
fn test_driver_of_input() {
    let _ = IbisDriver::new(buffer("2"), DigitalSequence::new(Level::Low));
}

#[test]
fn test_driver_subcircuit() {
    let io = buffer("1");
    let driver = IbisDriver::new(
        io.clone(),
        DigitalSequence::new(Level::Low).at(1e-9, Level::High),
    );
    let (name, text) = driver.subcircuit();
    assert!(name.starts_with("cuprite_ibis_"), "{name}");
    assert_eq!(
        text,
        format!(
            ".subckt {name} out ref\n\
             VKU ku ref PWL( 0 0 1e-9 0 2e-9 1 )\n\
             VKD kd ref PWL( 0 1 1e-9 1 2e-9 0 )\n\
             XB out ref ku kd {}\n\
             .ends {name}\n",
            io.name
        )
    );
    let Some(SpicePartInfo::Elements { elements, .. }) = driver.spice() else {
        panic!()
    };
    assert_eq!(elements[0].models.len(), 2);
    // An I/O receiver turns the driver off; an input is its subcircuit.
    let Some(SpicePartInfo::Elements { elements, .. }) = IbisReceiver::new(io.clone()).spice()
    else {
        panic!()
    };
    let ModelSource::Inline { text, .. } = &elements[0].models[1] else {
        panic!()
    };
    assert!(
        text.contains(&format!("\nXB in ref ref ref {}\n", io.name)),
        "{text}"
    );
    let input = buffer("2");
    let Some(SpicePartInfo::Elements { elements, .. }) = IbisReceiver::new(input.clone()).spice()
    else {
        panic!()
    };
    assert_eq!(elements[0].args, input.name);
    assert_eq!(elements[0].models.len(), 1);
}

on_each_simulator!(
    simulate_ibis_line,
    simulate_ibis_open_drain,
    simulate_ibis_diff_line
);

/// The driver and the receiver on the line `/LINE`, with a 1 kohm pull-up if `pull_up`, simulated for
/// `stop` seconds.
fn simulate(
    simulator: &dyn Simulator,
    driver: IbisDriver,
    receiver: IbisReceiver,
    pull_up: bool,
    stop: f64,
) -> Line {
    let mut circuit = CircuitBuilder::new();
    let driver = circuit.instantiate_part(driver);
    let receiver = circuit.instantiate_part(receiver);
    circuit.connect(driver[IbisDriver::OUT], receiver[IbisReceiver::IN]);
    circuit.label(driver[IbisDriver::OUT], NetLabel::local("LINE"));
    circuit.label(driver[IbisDriver::GND], NetLabel::global("GND"));
    circuit.label(receiver[IbisReceiver::GND], NetLabel::global("GND"));
    if pull_up {
        // 1 kohm to 3.3 V, written as its Norton equivalent.
        let load = circuit.instantiate_part(crate::spice::digital::DigitalLoad::new(
            InputCharacteristics::cmos(3.3)
                .with_capacitance(0.0)
                .with_pull(crate::spice::digital::Pull::up(3.3, 1e3)),
        ));
        circuit.connect(driver[IbisDriver::OUT], load["in"]);
        circuit.label(load["gnd"], NetLabel::global("GND"));
    }
    let deck = LineDeck::new(&circuit, 10e-12, stop);
    deck.read(&simulator.run(&deck.deck).unwrap())
}

/// The I/O buffer drives the input buffer, which reads the levels back with its thresholds.
fn simulate_ibis_line(simulator: &dyn Simulator) {
    let rx = buffer("2");
    let sent = DigitalSequence::new(Level::Low)
        .at(5e-9, Level::High)
        .at(25e-9, Level::Low)
        .at(45e-9, Level::HiZ);
    let line = simulate(
        simulator,
        IbisDriver::new(buffer("1"), sent),
        IbisReceiver::new(rx.clone()),
        false,
        60e-9,
    );
    let at = |t| line.at(t);
    // Unloaded, the line settles at the rails.
    assert!(at(4e-9).abs() < 1e-3, "{}", at(4e-9));
    assert!((at(20e-9) - 3.3).abs() < 1e-3, "{}", at(20e-9));
    assert!(at(40e-9).abs() < 1e-3, "{}", at(40e-9));
    let read = rx.input().unwrap().decode(line.time(), line.volts());
    assert_eq!(read.initial(), Level::Low);
    let [(rise, Level::High), (fall, Level::Low)] = read.events() else {
        panic!("{read:?}");
    };
    // The edges take 1 ns, delayed by the package and the capacitances.
    assert!(*rise > 5.5e-9 && *rise < 7e-9, "{rise}");
    assert!(*fall > 25.5e-9 && *fall < 27e-9, "{fall}");
}

/// The open drain buffer against a pull-up into an I/O receiver: low through 82.5 ohms, high
/// once released.
fn simulate_ibis_open_drain(simulator: &dyn Simulator) {
    let sent = DigitalSequence::new(Level::HiZ)
        .at(10e-9, Level::Low)
        .at(30e-9, Level::HiZ);
    let line = simulate(
        simulator,
        IbisDriver::new(buffer("3"), sent),
        IbisReceiver::new(buffer("1")),
        true,
        60e-9,
    );
    let at = |t| line.at(t);
    assert!((at(9e-9) - 3.3).abs() < 1e-3, "{}", at(9e-9));
    let low = 3.3 * 82.5 / 1082.5;
    assert!((at(28e-9) - low).abs() < 1e-3, "{}", at(28e-9));
    assert!((at(59e-9) - 3.3).abs() < 0.05, "{}", at(59e-9));
}

/// The differential driver into the receiver with its 100 ohm termination: the voltage between
/// the pins is that of the termination between the two 82.5 ohm drivers.
fn simulate_ibis_diff_line(simulator: &dyn Simulator) {
    let ibs = ibs();
    let tx = IbisDiffBuffer::of_pin(&ibs, "Chip", "8", Corner::Typ).unwrap();
    let rx = IbisDiffBuffer::of_pin(&ibs, "Chip", "10", Corner::Typ).unwrap();
    let vdiff = rx.vdiff().unwrap();
    let sent = DigitalSequence::new(Level::Low)
        .at(5e-9, Level::High)
        .at(25e-9, Level::Low);
    let mut circuit = CircuitBuilder::new();
    let driver = circuit.instantiate_part(IbisDiffDriver::new(tx, sent));
    let receiver = circuit.instantiate_part(IbisDiffReceiver::new(rx));
    circuit.connect(driver[IbisDiffDriver::P], receiver[IbisDiffReceiver::P]);
    circuit.connect(driver[IbisDiffDriver::N], receiver[IbisDiffReceiver::N]);
    circuit.label(driver[IbisDiffDriver::P], NetLabel::local("P"));
    circuit.label(driver[IbisDiffDriver::N], NetLabel::local("N"));
    for gnd in [driver[IbisDiffDriver::GND], receiver[IbisDiffReceiver::GND]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit);
    let [p, n] = ["/P", "/N"].map(|net| deck.voltage(net).unwrap());
    let tran = Tran::new(10e-12, 40e-9).probes([p.clone(), n.clone()]);
    let result = simulator
        .run(&deck.analysis(&tran))
        .unwrap()
        .result(&tran)
        .unwrap();
    let v = |probe, t| result.interpolate(probe, t).unwrap().unwrap();
    let diff = |t| v(&p, t) - v(&n, t);
    // R_pkg (0.1 ohm) is in series with each driver.
    let swing = 3.3 * 100.0 / (2.0 * 82.6 + 100.0);
    assert!((diff(4e-9) + swing).abs() < 1e-3, "{}", diff(4e-9));
    assert!((diff(20e-9) - swing).abs() < 1e-3, "{}", diff(20e-9));
    assert!((diff(39e-9) + swing).abs() < 1e-3, "{}", diff(39e-9));
    // The common mode stays at half the supply.
    let common = v(&p, 20e-9) - swing / 2.0;
    assert!((common - 1.65).abs() < 1e-3, "{common}");
    // The receiver reads high from the time the difference crosses vdiff, after the edge starts.
    let scale = result.scale();
    let (p, n) = (result.get(&p).unwrap(), result.get(&n).unwrap());
    let rise = (0..scale.len())
        .find(|&i| p[i] - n[i] > vdiff)
        .map(|i| scale[i])
        .unwrap();
    assert!(rise > 5.5e-9 && rise < 7e-9, "{rise}");
}
