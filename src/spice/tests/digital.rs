//! Simulations of digital drivers, loads and sequences.

use crate::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        IndependentSource, Simulator,
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics, Pull,
        },
    },
    test_parts::{Line, LineDeck, Resistor, deck_of},
};

on_each_simulator!(simulate_digital_rc_load, simulate_open_drain, simulate_uart,);

/// A [`DigitalDriver`] and a [`DigitalLoad`] on the line `/LINE`, simulated for `stop` seconds.
fn simulate_line(
    simulator: &dyn Simulator,
    driver: DigitalDriver,
    load: DigitalLoad,
    step: f64,
    stop: f64,
) -> Line {
    let mut circuit = CircuitBuilder::new();
    let driver = circuit.instantiate_part(driver);
    let load = circuit.instantiate_part(load);
    circuit.connect(driver[DigitalDriver::OUT], load[DigitalLoad::IN]);
    circuit.label(driver[DigitalDriver::OUT], NetLabel::local("LINE"));
    circuit.label(driver[DigitalDriver::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = LineDeck::new(&circuit, step, stop);
    deck.read(&simulator.run(&deck.deck).unwrap())
}

/// A driver with 1 kohm output resistance into 1 nF: the rise follows the time constant (1 us),
/// and the input reads `High` when it crosses 70 % of 3.3 V.
fn simulate_digital_rc_load(simulator: &dyn Simulator) {
    let output = OutputCharacteristics::cmos(3.3).with_resistance(1e3);
    let input = InputCharacteristics::cmos(3.3).with_capacitance(1e-9);
    let sent = DigitalSequence::new(Level::Low).at(1e-6, Level::High);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(output, sent),
        DigitalLoad::new(input.clone()),
        10e-9,
        6e-6,
    );
    let v = line.at(2e-6);
    assert!((v - 3.3 * 0.632).abs() < 0.02, "v(2us) = {v}");
    let read = input.decode(line.time(), line.volts());
    assert_eq!(read.initial(), Level::Low);
    let [(t, Level::High)] = read.events() else {
        panic!("{read:?}");
    };
    // 1 us + ln(1 / 0.3) us
    assert!((t - 2.204e-6).abs() < 10e-9, "{t}");
}

/// An open-drain output with a 10 kohm pull-up and 100 pF: released (`HiZ`) at 1 us, it rises
/// with the time constant of the pull-up (1 us); pulled low again at 5 us, it falls at once.
fn simulate_open_drain(simulator: &dyn Simulator) {
    let output = OutputCharacteristics::cmos(3.3);
    let input = InputCharacteristics::cmos(3.3)
        .with_capacitance(100e-12)
        .with_pull(Pull::up(3.3, 10e3));
    let sent = DigitalSequence::new(Level::Low)
        .at(1e-6, Level::HiZ)
        .at(5e-6, Level::Low);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(output, sent),
        DigitalLoad::new(input.clone()),
        10e-9,
        6e-6,
    );
    let at = |t| line.at(t);
    // Driven low through 50 ohm against the pull-up.
    assert!(
        (at(0.5e-6) - 3.3 * 50.0 / 10_050.0).abs() < 1e-3,
        "{}",
        at(0.5e-6)
    );
    assert!((at(2e-6) - 3.3 * 0.632).abs() < 0.03, "{}", at(2e-6));
    assert!((at(4.9e-6) - 3.3).abs() < 0.1, "{}", at(4.9e-6));
    assert!(at(5.1e-6) < 0.05, "{}", at(5.1e-6));
    let read = input.decode(line.time(), line.volts());
    let [(rise, Level::High), (fall, Level::Low)] = read.events() else {
        panic!("{read:?}");
    };
    assert!((rise - 2.204e-6).abs() < 30e-9, "{rise}");
    assert!((fall - 5e-6).abs() < 20e-9, "{fall}");
}

/// UART frames read back at the middle of each bit.
fn simulate_uart(simulator: &dyn Simulator) {
    let baud = 115_200.0;
    let sent = DigitalSequence::new(Level::High).uart(10e-6, baud, b"cuprite!");
    let input = InputCharacteristics::cmos(3.3);
    let line = simulate_line(
        simulator,
        DigitalDriver::new(OutputCharacteristics::cmos(3.3), sent.clone()),
        DigitalLoad::new(input.clone()),
        100e-9,
        sent.end_time() + 20e-6,
    );
    let read = input.decode(line.time(), line.volts());
    for bit in 0..80 {
        let t = 10e-6 + (bit as f64 + 0.5) / baud;
        assert_eq!(read.level_at(t), sent.level_at(t), "bit {bit}");
    }
    assert_eq!(read.events().len(), sent.events().len());
}

/// A driver whose `gnd` is 1 V above the ground drives relative to it.
#[test]
fn test_digital_driver_reference() {
    let mut circuit = CircuitBuilder::new();
    let sequence = DigitalSequence::new(Level::Low).at(1e-6, Level::High);
    let driver = circuit.instantiate_part(DigitalDriver::new(
        OutputCharacteristics::cmos(3.3),
        sequence,
    ));
    let load = circuit.instantiate_part(Resistor("1meg"));
    let offset = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.connect(driver[DigitalDriver::OUT], load["1"]);
    circuit.label(driver[DigitalDriver::OUT], NetLabel::local("LINE"));
    circuit.label(driver[DigitalDriver::GND], NetLabel::local("VSS"));
    circuit.label(load["2"], NetLabel::local("VSS"));
    circuit.label(offset[IndependentSource::P], NetLabel::local("VSS"));
    circuit.label(offset[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&circuit).control([
        "tran 10n 2u",
        r#"let low = v("/LINE")[1]"#,
        r#"let high = v("/LINE")[length(time) - 1]"#,
        "print low high",
    ]);
    let sim = deck.run().unwrap();
    assert!(
        (sim.expect_value("low") - 1.0).abs() < 1e-3,
        "{}",
        sim.log()
    );
    assert!(
        (sim.expect_value("high") - 4.3).abs() < 1e-3,
        "{}",
        sim.log()
    );
}
