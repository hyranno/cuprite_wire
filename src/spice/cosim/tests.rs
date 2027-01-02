//! Co-simulation runs with small models.

mod bench;

use super::{
    ControlCharacteristics, CosimDevice, DeviceIo, DeviceModel, DeviceModels, DeviceWarnings,
    PinIndex, PinState,
};
use crate::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        IndependentSource, Series, SimOptions, SimulationError, SpiceDeck, Waveform,
        analysis::Tran,
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics, Pull,
        },
        tests::chattering_circuit,
    },
    test_parts::{Line, LineDeck, Resistor, deck_of, spice_netlist},
};

/// `device` with its pin `pin` on the line `/LINE`, loaded by `load`, in a [`LineDeck`] of `stop`
/// seconds.
fn line_deck(device: CosimDevice, pin: &str, load: DigitalLoad, stop: f64) -> LineDeck {
    let mut circuit = CircuitBuilder::new();
    let device = circuit.instantiate_part(device);
    let load = circuit.instantiate_part(load);
    circuit.connect(device[pin], load[DigitalLoad::IN]);
    circuit.label(device[pin], NetLabel::local("LINE"));
    circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    LineDeck::new(&circuit, 10e-9, stop)
}

/// Runs `deck` with `models`; the voltage of the line.
fn run(deck: &LineDeck, models: DeviceModels<'_>) -> Line {
    deck.read(&deck.deck.run_with(models).unwrap())
}

/// Sets `out` to the levels of a sequence at its times, waking up for each.
struct Player {
    sequence: DigitalSequence,
    steps: usize,
}

impl DeviceModel for Player {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.steps += 1;
        let time = io.time();
        io.set("out", self.sequence.level_at(time));
        if let Some(&(next, _)) = self.sequence.events().iter().find(|e| e.0 > time) {
            io.wake_at(next);
        }
    }
}

/// Counts its steps and the runs it was used in.
#[derive(Default)]
struct Counter {
    steps: usize,
    starts: usize,
}

impl DeviceModel for Counter {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.steps += 1;
        self.starts += usize::from(io.is_first_point());
        io.set("out", Level::High);
    }
}

/// A co-simulation that does not converge runs again with new models.
#[test]
fn test_retry_with_new_models() {
    let mut circuit = chattering_circuit();
    let output = OutputCharacteristics::cmos(3.3);
    let device = circuit.instantiate_part(CosimDevice::new("mcu").output("out", output));
    let load = circuit.instantiate_part(Resistor("1k"));
    circuit.connect(device["out"], load["1"]);
    for node in [device[CosimDevice::GND], load["2"]] {
        circuit.label(node, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit);
    let tran = Tran::new(1e-6, 1e-3).probe(&deck.voltage("FB").unwrap());
    let deck = deck.analysis(&tran);
    let loose = SimOptions::new().vntol(1.0).abstol(1.0);
    let mut models = Vec::new();
    let sim = deck
        .run_retrying_by(&[SimOptions::new().itl4(20), loose.clone()], |deck| {
            let mut counter = Counter::default();
            let result = deck.run_with(DeviceModels::new().with("mcu", &mut counter));
            models.push(counter);
            result
        })
        .unwrap();
    assert_eq!(sim.retry_options(), Some(&loose));
    let end = sim.result(&tran).unwrap().scale().last().copied().unwrap();
    assert!((end - 1e-3).abs() < 1e-9, "{end}");
    assert_eq!(models.len(), 3);
    for model in &models {
        assert!(model.steps > 0);
        assert_eq!(model.starts, 1);
    }

    // A mistake in the models is not retried.
    let mut runs = 0;
    let error = deck
        .run_retrying_by(&[loose], |deck| {
            runs += 1;
            deck.run_with(DeviceModels::new())
        })
        .unwrap_err();
    assert!(
        matches!(error, SimulationError::Cosimulation { .. }),
        "{error}"
    );
    assert_eq!(runs, 1);
}

/// An output switched at 1 us through 1 kohm into 1 nF: the rise starts at the breakpoint, so the
/// input threshold (70 %) is crossed after ln(1 / 0.3) time constants.
#[test]
fn test_output_at_breakpoint() {
    let input = InputCharacteristics::cmos(3.3).with_capacitance(1e-9);
    let device = CosimDevice::new("mcu")
        .output("out", OutputCharacteristics::cmos(3.3).with_resistance(1e3));
    let deck = line_deck(device, "out", DigitalLoad::new(input.clone()), 6e-6);
    let mut player = Player {
        sequence: DigitalSequence::new(Level::Low).at(1e-6, Level::High),
        steps: 0,
    };
    let line = run(&deck, DeviceModels::new().with("mcu", &mut player));
    assert!(player.steps > 10, "{}", player.steps);
    let read = input.decode(line.time(), line.volts());
    let [(t, Level::High)] = read.events() else {
        panic!("{read:?}");
    };
    assert!((t - 2.204e-6).abs() < 5e-9, "{t}");
}

/// An open-drain output (`HiZ` / `Low`) with a pull-up, on a bidirectional pin that reads the line
/// back: released at 1 us, pulled low at 5 us.
#[test]
fn test_open_drain_reads_back() {
    struct OpenDrain {
        reads: Vec<(f64, bool)>,
    }
    impl DeviceModel for OpenDrain {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            let time = io.time();
            let level = if (1e-6..5e-6).contains(&time) {
                Level::HiZ
            } else {
                Level::Low
            };
            io.set("sda", level);
            io.wake_at(1e-6);
            io.wake_at(5e-6);
            let read = io.read("sda");
            if self.reads.last().is_none_or(|&(_, last)| last != read) {
                self.reads.push((time, read));
            }
        }
    }
    let output = OutputCharacteristics::cmos(3.3);
    let input = InputCharacteristics::cmos(3.3);
    let device = CosimDevice::new("mcu").bidirectional("sda", output, input);
    let pull_up = InputCharacteristics::cmos(3.3)
        .with_capacitance(100e-12)
        .with_pull(Pull::up(3.3, 10e3));
    let deck = line_deck(device, "sda", DigitalLoad::new(pull_up), 6e-6);
    let mut model = OpenDrain { reads: Vec::new() };
    let line = run(&deck, DeviceModels::new().with("mcu", &mut model));
    let at = |t| line.at(t);
    assert!(at(0.5e-6) < 0.05, "{}", at(0.5e-6));
    // 10 kohm and about 105 pF (the load and the input of the pin).
    assert!((at(2e-6) - 3.3 * 0.614).abs() < 0.05, "{}", at(2e-6));
    assert!(at(5.2e-6) < 0.05, "{}", at(5.2e-6));
    // The pin starts in `HiZ`, so it reads the pull-up until the model drives it low.
    let [(0.0, true), (low, false), (rise, true), (fall, false)] = model.reads[..] else {
        panic!("{:?}", model.reads);
    };
    assert!(low < 0.1e-6, "{low}");
    assert!((rise - 2.2e-6).abs() < 0.1e-6, "{rise}");
    assert!((fall - 5e-6).abs() < 0.05e-6, "{fall}");
}

/// A model echoing an input to an output: the output follows the edges of a driver.
#[test]
fn test_echo_input() {
    struct Echo;
    impl DeviceModel for Echo {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            let level = io.read("in").into();
            io.set("out", level);
        }
    }
    let mut circuit = CircuitBuilder::new();
    let sent = DigitalSequence::new(Level::Low).pwm(1e-6, 2e-6, 0.5, 3);
    let driver = circuit.instantiate_part(DigitalDriver::new(
        OutputCharacteristics::cmos(3.3),
        sent.clone(),
    ));
    let device = circuit.instantiate_part(
        CosimDevice::new("mcu")
            .input("in", InputCharacteristics::cmos(3.3))
            .output("out", OutputCharacteristics::cmos(3.3)),
    );
    let input = InputCharacteristics::cmos(3.3);
    let load = circuit.instantiate_part(DigitalLoad::new(input.clone()));
    circuit.connect(driver[DigitalDriver::OUT], device["in"]);
    circuit.connect(device["out"], load[DigitalLoad::IN]);
    circuit.label(device["out"], NetLabel::local("LINE"));
    for gnd in [
        driver[DigitalDriver::GND],
        device[CosimDevice::GND],
        load[DigitalLoad::GND],
    ] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = LineDeck::new(&circuit, 10e-9, 8e-6);
    let line = run(&deck, DeviceModels::new().with("mcu", &mut Echo));
    let read = input.decode(line.time(), line.volts());
    assert_eq!(read.events().len(), sent.events().len(), "{read:?}");
    for (echo, edge) in read.events().iter().zip(sent.events()) {
        assert_eq!(echo.1, edge.1);
        // The echo starts at the first accepted point after the input crosses its threshold.
        assert!(
            echo.0 > edge.0 && echo.0 - edge.0 < 50e-9,
            "{echo:?} {edge:?}"
        );
    }
}

/// A model counting the edges of an input, with the pin looked up once: the edges are seen at the
/// first accepted point after the input crosses its threshold.
#[test]
fn test_edges() {
    struct Edges {
        clk: PinIndex,
        rises: Vec<f64>,
        falls: Vec<f64>,
    }
    impl DeviceModel for Edges {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if io.rose(self.clk) {
                self.rises.push(io.time());
            }
            if io.fell(self.clk) {
                self.falls.push(io.time());
            }
        }
    }
    let mut circuit = CircuitBuilder::new();
    let sent = DigitalSequence::new(Level::Low).pwm(1e-6, 2e-6, 0.5, 3);
    let driver = circuit.instantiate_part(DigitalDriver::new(
        OutputCharacteristics::cmos(3.3),
        sent.clone(),
    ));
    let device = CosimDevice::new("mcu").input("clk", InputCharacteristics::cmos(3.3));
    let mut model = Edges {
        clk: device.pin_index("CLK"),
        rises: Vec::new(),
        falls: Vec::new(),
    };
    let device = circuit.instantiate_part(device);
    circuit.connect(driver[DigitalDriver::OUT], device["clk"]);
    for gnd in [driver[DigitalDriver::GND], device[CosimDevice::GND]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit).control(["tran 10n 8u".to_string()]);
    deck.run_with(DeviceModels::new().with("mcu", &mut model))
        .unwrap();
    let edges = |level| -> Vec<f64> {
        sent.events()
            .iter()
            .filter(|e| e.1 == level)
            .map(|e| e.0)
            .collect()
    };
    for (seen, sent) in [
        (&model.rises, edges(Level::High)),
        (&model.falls, edges(Level::Low)),
    ] {
        assert_eq!(seen.len(), sent.len(), "{seen:?} {sent:?}");
        for (seen, sent) in seen.iter().zip(&sent) {
            assert!(seen > sent && seen - sent < 50e-9, "{seen} {sent}");
        }
    }
}

/// `DeviceIo` without a run: buses and pins by index.
#[test]
fn test_buses() {
    let device = CosimDevice::new("mcu")
        .input("d0", InputCharacteristics::cmos(3.3))
        .input("d1", InputCharacteristics::cmos(3.3))
        .input("d2", InputCharacteristics::cmos(3.3))
        .output("q0", OutputCharacteristics::cmos(3.3))
        .output("q1", OutputCharacteristics::cmos(3.3));
    let mut pins: Vec<PinState> = device.pins().iter().cloned().map(PinState::new).collect();
    for (pin, read) in pins.iter_mut().zip([true, false, true]) {
        pin.read = read;
    }
    let mut wakes = Vec::new();
    let mut io = DeviceIo {
        time: 0.0,
        first: false,
        pins: &mut pins,
        wakes: &mut wakes,
        warnings: &mut DeviceWarnings::default(),
        peers: &mut [],
    };
    assert_eq!(io.read_bus(["d0", "d1", "d2"]), 0b101);
    assert_eq!(io.read_bus(["d2", "d1", "d0"]), 0b101);
    let names: Vec<String> = ["d1", "d2"].map(String::from).into();
    assert_eq!(io.read_bus(&names), 0b10);
    let q = [device.pin_index("q0"), io.pin_index("Q1")];
    assert_eq!(q, [PinIndex(3), PinIndex(4)]);
    io.set_bus(q, 0b10);
    use super::Drive::Level as L;
    let requests: Vec<_> = pins[3..].iter().map(|p| p.request).collect();
    assert_eq!(requests, [Some(L(Level::Low)), Some(L(Level::High))]);
}

/// The end of the edges of the levels set in a step: of those that change only, and not of voltages.
#[test]
fn test_levels_settle_at() {
    let mut output = OutputCharacteristics::cmos(3.3);
    (output.rise_time, output.fall_time) = (4e-9, 6e-9);
    let device = CosimDevice::new("chip")
        .output("out", output.clone())
        .output("dac", output.clone())
        .bidirectional("od", output, InputCharacteristics::cmos(3.3))
        .control("ctl", ControlCharacteristics::new(1e-6));
    let settle = |set: &dyn Fn(&mut DeviceIo<'_>)| {
        let mut pins: Vec<PinState> = device.pins().iter().cloned().map(PinState::new).collect();
        let mut io = DeviceIo {
            time: 1e-6,
            first: false,
            pins: &mut pins,
            wakes: &mut Vec::new(),
            warnings: &mut DeviceWarnings::default(),
            peers: &mut [],
        };
        set(&mut io);
        io.levels_settle_at()
            .map(|end| ((end - 1e-6) * 1e9).round())
    };
    assert_eq!(settle(&|_| {}), None);
    // As the pins start.
    assert_eq!(settle(&|io| io.set("out", Level::Low)), None);
    assert_eq!(settle(&|io| io.set("od", Level::HiZ)), None);
    assert_eq!(settle(&|io| io.set("out", Level::High)), Some(4.0));
    // The switch from `HiZ` takes the shorter edge, and the drive is low already.
    assert_eq!(settle(&|io| io.set("od", Level::Low)), Some(4.0));
    let voltages = |io: &mut DeviceIo<'_>| {
        io.set_voltage("dac", 3.3);
        io.set_voltage("ctl", 1.0);
    };
    assert_eq!(settle(&voltages), None);
    let both = |io: &mut DeviceIo<'_>| {
        voltages(io);
        io.set_bus(["out", "od"], 0b01);
    };
    assert_eq!(settle(&both), Some(4.0));
}

#[test]
#[should_panic(expected = "does not fit in 2 pins")]
fn test_bus_overflow() {
    let device = CosimDevice::new("mcu")
        .output("q0", OutputCharacteristics::cmos(3.3))
        .output("q1", OutputCharacteristics::cmos(3.3));
    let mut pins: Vec<PinState> = device.pins().iter().cloned().map(PinState::new).collect();
    let mut wakes = Vec::new();
    let mut io = DeviceIo {
        time: 0.0,
        first: false,
        pins: &mut pins,
        wakes: &mut wakes,
        warnings: &mut DeviceWarnings::default(),
        peers: &mut [],
    };
    io.set_bus(["q0", "q1"], 4);
}

#[test]
#[should_panic(expected = "the voltage of the pin \"q0\" must be between 0 V and 3.3 V: NaN")]
fn test_set_voltage_out_of_range() {
    let device = CosimDevice::new("mcu").output("q0", OutputCharacteristics::cmos(3.3));
    let mut pins: Vec<PinState> = device.pins().iter().cloned().map(PinState::new).collect();
    let mut wakes = Vec::new();
    let mut io = DeviceIo {
        time: 0.0,
        first: false,
        pins: &mut pins,
        wakes: &mut wakes,
        warnings: &mut DeviceWarnings::default(),
        peers: &mut [],
    };
    io.set_voltage("q0", 3.3);
    io.set_voltage("q0", 0.0);
    io.set_voltage("q0", f64::NAN);
}

#[test]
#[should_panic(expected = "the device \"mcu\" has no pin \"x\"")]
fn test_no_pin_index() {
    let _ = CosimDevice::new("mcu")
        .output("q0", OutputCharacteristics::cmos(3.3))
        .pin_index("x");
}

#[test]
fn test_models_must_match_devices() {
    let device = CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3));
    let deck = line_deck(
        device,
        "out",
        DigitalLoad::new(InputCharacteristics::cmos(3.3)),
        1e-6,
    );
    let error = |models| match deck.deck.run_with(models) {
        Err(SimulationError::Cosimulation { reason, dir: None }) => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        error(DeviceModels::new()),
        "no model is given for the device \"mcu\""
    );
    let mut player = Player {
        sequence: DigitalSequence::new(Level::Low),
        steps: 0,
    };
    let mut other = Player {
        sequence: DigitalSequence::new(Level::Low),
        steps: 0,
    };
    assert_eq!(
        error(
            DeviceModels::new()
                .with("mcu", &mut player)
                .with("dsp", &mut other)
        ),
        "the circuit has no device \"dsp\" for a model"
    );
}

/// A panic in a model is resumed after the run, and the next run works.
#[test]
fn test_model_panics() {
    struct Panics;
    impl DeviceModel for Panics {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            io.set("no_such_pin", Level::High);
        }
    }
    let device = CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3));
    let deck = line_deck(
        device,
        "out",
        DigitalLoad::new(InputCharacteristics::cmos(3.3)),
        1e-6,
    );
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        deck.deck
            .run_with(DeviceModels::new().with("mcu", &mut Panics))
    }))
    .unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(message.contains("no pin \"no_such_pin\""), "{message}");
    let mut player = Player {
        sequence: DigitalSequence::new(Level::Low),
        steps: 0,
    };
    deck.deck
        .run_with(DeviceModels::new().with("mcu", &mut player))
        .unwrap();
    assert!(player.steps > 0);
}

/// With the device's `gnd` 1 V above the ground, the pins read and drive relative to it.
#[test]
fn test_reference_above_ground() {
    struct Sensor {
        sense: f64,
    }
    impl DeviceModel for Sensor {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            self.sense = io.voltage("sense");
            io.set("out", Level::High);
        }
    }
    let mut circuit = CircuitBuilder::new();
    let device = circuit.instantiate_part(
        CosimDevice::new("mcu")
            .input("sense", InputCharacteristics::cmos(3.3))
            .output("out", OutputCharacteristics::cmos(3.3)),
    );
    let offset = circuit.instantiate_part(IndependentSource::voltage(1.0));
    let sense = circuit.instantiate_part(IndependentSource::voltage(2.5));
    circuit.connect(device["sense"], sense[IndependentSource::P]);
    circuit.label(device["out"], NetLabel::local("LINE"));
    for vss in [device[CosimDevice::GND], offset[IndependentSource::P]] {
        circuit.label(vss, NetLabel::local("VSS"));
    }
    for gnd in [offset[IndependentSource::N], sense[IndependentSource::N]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = LineDeck::new(&circuit, 10e-9, 1e-6);
    let mut sensor = Sensor { sense: 0.0 };
    let line = run(&deck, DeviceModels::new().with("mcu", &mut sensor));
    assert!((sensor.sense - 1.5).abs() < 1e-6, "{}", sensor.sense);
    let out = line.at(*line.time().last().unwrap());
    assert!((out - 4.3).abs() < 1e-3, "{out}");
}

/// Two transient analyses in one run: the time goes back to 0 at the second one, and a periodic
/// task starts over.
#[test]
fn test_two_transient_analyses() {
    struct Tick {
        timer: super::peripherals::Periodic,
        runs: Vec<f64>,
        firsts: usize,
    }
    impl DeviceModel for Tick {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if io.is_first_point() {
                self.firsts += 1;
            }
            if self.timer.due(io) {
                self.runs.push(io.time());
            }
        }
    }
    let device = CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3));
    let deck = line_deck(
        device,
        "out",
        DigitalLoad::new(InputCharacteristics::cmos(3.3)),
        1e-6,
    )
    .deck
    .control(["tran 10n 1u"]);
    let mut tick = Tick {
        timer: super::peripherals::Periodic::new(0.4e-6, 0.0),
        runs: Vec::new(),
        firsts: 0,
    };
    deck.run_with(DeviceModels::new().with("mcu", &mut tick))
        .unwrap();
    assert_eq!(tick.firsts, 2);
    let [0.0, a, b, 0.0, c, d] = tick.runs[..] else {
        panic!("{:?}", tick.runs);
    };
    for (run, expected) in [(a, 0.4e-6), (b, 0.8e-6), (c, 0.4e-6), (d, 0.8e-6)] {
        assert!((run - expected).abs() < 1e-12, "{:?}", tick.runs);
    }
}

/// The operating point of a second transient analysis has the pins as the device starts them, not as
/// the first one left them.
#[test]
fn test_second_analysis_starts_from_initial_levels() {
    let mut knob = Knob { reads: Vec::new() };
    knob_deck()
        .deck
        .control(["tran 10n 5u"])
        .run_with(DeviceModels::new().with("panel", &mut knob))
        .unwrap();
    let starts: Vec<f64> = knob
        .reads
        .iter()
        .filter(|r| r.0 == 0.0)
        .map(|r| r.1)
        .collect();
    let [first, second] = starts[..] else {
        panic!("{starts:?}");
    };
    assert!((first - 1.0).abs() < 1e-6, "{first}");
    assert!((second - 1.0).abs() < 1e-6, "{second}");
}

/// The analyses that do not call the models see the outputs as the device starts them, also after a
/// transient analysis in which the model set them: an output driven `Low` against 50 ohm to 3.3 V, a
/// bidirectional pin in `HiZ` and a control at its initial voltage, which the voltage of `MIX` is
/// multiplied by.
#[test]
fn test_other_analyses_see_initial_levels() {
    use crate::spice::analysis::{Ac, Dc, Op};

    let device = CosimDevice::new("mcu")
        .output("out", OutputCharacteristics::cmos(3.3))
        .bidirectional(
            "io",
            OutputCharacteristics::cmos(3.3),
            InputCharacteristics::cmos(3.3),
        )
        .control("vin", ControlCharacteristics::new(1e-6).with_initial(1.5));
    let mut circuit = CircuitBuilder::new();
    let device = circuit.instantiate_part(device);
    let source = circuit.instantiate_part(IndependentSource::voltage(3.3).with_ac(1.0));
    for (pin, net, other) in [
        ("out", "OUT", source["p"]),
        ("io", "IO", source["p"]),
        ("vin", "VIN", source["n"]),
    ] {
        let resistor = circuit.instantiate_part(Resistor("50"));
        circuit.connect(device[pin], resistor["1"]);
        circuit.connect(resistor["2"], other);
        circuit.label(device[pin], NetLabel::local(net));
    }
    let load = circuit.instantiate_part(Resistor("50"));
    circuit.label(load["1"], NetLabel::local("MIX"));
    circuit.label(source["p"], NetLabel::local("SRC"));
    for gnd in [device[CosimDevice::GND], source["n"], load["2"]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit)
        .directive("Es s 0 /SRC 0 1")
        .directive("Eg g 0 /VIN 0 1")
        .directive("Bmix /MIX 0 V = v(s) * v(g)");
    let [out, io, vin, mix] = ["/OUT", "/IO", "/VIN", "/MIX"].map(|net| deck.voltage(net).unwrap());
    let probes = || [out.clone(), io.clone(), vin.clone(), mix.clone()];
    let op = Op::new().probes(probes());
    let dc = Dc::new(&deck.source("V1").unwrap(), 3.3, 6.6, 3.3).probes(probes());
    let ac = Ac::decade(1, 10.0, 100.0).probes(probes());
    let tran = Tran::new(10e-9, 5e-6).probes(probes());

    struct SetAll;
    impl DeviceModel for SetAll {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            io.set("out", Level::High);
            io.set("io", Level::Low);
            io.set_voltage("vin", 2.5);
        }
    }
    let near = |what: &str, actual: [f64; 4], expected: [f64; 4]| {
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-3, "{what}: {actual:?}, not {expected:?}");
        }
    };
    for after_tran in [false, true] {
        let deck = if after_tran {
            deck.clone().analysis(&tran)
        } else {
            deck.clone()
        };
        let sim = deck
            .analysis(&op)
            .analysis(&dc)
            .analysis(&ac)
            .run_with(DeviceModels::new().with("mcu", &mut SetAll))
            .unwrap();
        let warnings = sim.warnings();
        assert!(
            matches!(warnings, [warning] if warning.contains("takes a switch as open in `ac`")),
            "{warnings:?}"
        );
        let values = sim.result(&op).unwrap();
        near(
            "op",
            probes().map(|p| values.get(&p).unwrap()),
            [1.65, 3.3, 1.5, 4.95],
        );
        let values = sim.result(&dc).unwrap();
        near(
            "dc",
            probes().map(|p| values.get(&p).unwrap()[1]),
            [3.3, 6.6, 1.5, 9.9],
        );
        let values = sim.result(&ac).unwrap();
        // Not of `OUT`: ngspice takes a switch as open in an AC analysis
        // (`doc/dev/spice_netlist_format.md` section 6.7).
        near(
            "ac",
            [&io, &io, &vin, &mix].map(|p| values.get(p).unwrap()[0].norm()),
            [1.0, 1.0, 0.0, 1.5],
        );
        if after_tran {
            let values = sim.result(&tran).unwrap();
            let end = |p| *values.get(&p).unwrap().last().unwrap();
            near("tran", probes().map(end), [3.3, 1.65, 2.5, 8.25]);
        }
    }
}

/// A run in the model of another one cannot start: it would wait for the one it is in.
#[test]
fn test_run_in_step() {
    struct Nested(Vec<SimulationError>);
    impl DeviceModel for Nested {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if io.is_first_point() {
                let deck = output_deck(&["tran 10n 1u"]);
                let error = crate::spice::SharedNgspice::default().run(&deck);
                self.0.push(error.unwrap_err());
            }
        }
    }
    let mut nested = Nested(Vec::new());
    let run = |model: &mut dyn DeviceModel| {
        output_deck(&["tran 10n 1u"]).run_with(DeviceModels::new().with("mcu", model))
    };
    run(&mut nested).unwrap();
    let [error] = &nested.0[..] else {
        panic!("{:?}", nested.0);
    };
    assert!(
        error.to_string().contains("in a run of this thread"),
        "{error}"
    );

    // The next run of the thread starts, also after a panic of a model.
    struct Panics;
    impl DeviceModel for Panics {
        fn step(&mut self, _: &mut DeviceIo<'_>) {
            panic!("the model");
        }
    }
    let panic = std::panic::AssertUnwindSafe(|| run(&mut Panics));
    assert!(std::panic::catch_unwind(panic).is_err());
    run(&mut Counter::default()).unwrap();
}

/// With `save` leaving out the node of a pin, the pin cannot be read: an error, not 0 V.
#[test]
fn test_pin_not_saved() {
    let mut circuit = CircuitBuilder::new();
    let device = circuit
        .instantiate_part(CosimDevice::new("mcu").input("sense", InputCharacteristics::cmos(3.3)));
    let sense = circuit.instantiate_part(IndependentSource::voltage(2.5));
    circuit.connect(device["sense"], sense[IndependentSource::P]);
    circuit.label(device["sense"], NetLabel::local("SENSE"));
    for gnd in [device[CosimDevice::GND], sense[IndependentSource::N]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit).control([r#"save i(V1)"#, "tran 10n 1u"]);
    struct Probe;
    impl DeviceModel for Probe {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            panic!("called with {} V", io.voltage("sense"));
        }
    }
    match deck.run_with(DeviceModels::new().with("mcu", &mut Probe)) {
        Err(SimulationError::Cosimulation {
            reason,
            dir: Some(dir),
        }) => {
            assert!(reason.contains("/sense"), "{reason}");
            // The run directory is kept for inspection.
            assert!(dir.join("deck.cir").is_file());
            std::fs::remove_dir_all(dir).unwrap();
        }
        other => panic!("{other:?}"),
    }
}

/// A model recording the times it is called at.
#[derive(Default)]
struct Recorder {
    times: Vec<f64>,
}

impl DeviceModel for Recorder {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.times.push(io.time());
    }
}

/// The error of a run of `line_deck` whose analysis is `analysis`, and the times the model was
/// called at.
fn analysis_error(analysis: &[&str]) -> (SimulationError, Vec<f64>) {
    let device = CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3));
    let load = DigitalLoad::new(InputCharacteristics::cmos(3.3));
    let mut circuit = CircuitBuilder::new();
    let device = circuit.instantiate_part(device);
    let load = circuit.instantiate_part(load);
    circuit.connect(device["out"], load[DigitalLoad::IN]);
    circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = deck_of(&circuit).control(analysis.iter().copied());
    let mut recorder = Recorder::default();
    let error = deck
        .run_with(DeviceModels::new().with("mcu", &mut recorder))
        .unwrap_err();
    (error, recorder.times)
}

/// With a `tstart`, the first point ngspice gives is not at time 0: an error, without calling the
/// models at the first point it gives (`is_first_point()` would be true there).
#[test]
fn test_tstart_rejected() {
    let (error, times) = analysis_error(&["tran 10n 1u 0.5u"]);
    let SimulationError::Cosimulation { reason, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(reason.contains("tstart"), "{reason}");
    assert!(times.is_empty(), "{times:?}");
}

/// A `tstart` is rejected with `uic` too, where the first point is not at time 0 either.
#[test]
fn test_tstart_with_uic_rejected() {
    let (error, times) = analysis_error(&["tran 10n 1u 0.5u uic"]);
    let SimulationError::Cosimulation { reason, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(reason.contains("tstart"), "{reason}");
    assert!(times.is_empty(), "{times:?}");
}

/// With `uic`, ngspice gives no point at time 0: the models start at the first point it gives, one
/// small step later, and the timers keep the times counted from 0. Also for a `tran` in a loop,
/// which runs more analyses than the deck has commands.
#[test]
fn test_uic_starts_at_first_point() {
    use super::peripherals::{Periodic, Pwm};
    struct Timers {
        timer: Periodic,
        pwm: Pwm,
        /// The time and the voltage of the line at each first point.
        firsts: Vec<(f64, f64)>,
        runs: Vec<f64>,
        /// The times the PWM output reads changed.
        edges: Vec<f64>,
    }
    impl DeviceModel for Timers {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if io.is_first_point() {
                self.firsts.push((io.time(), io.voltage("held")));
                self.pwm.set_duty(0.25);
            }
            self.pwm.update(io);
            if self.timer.due(io) {
                self.runs.push(io.time());
            }
            if io.rose("pwm") || io.fell("pwm") {
                self.edges.push(io.time());
            }
        }
    }
    let cmos = || InputCharacteristics::cmos(3.3);
    let device = CosimDevice::new("mcu")
        .bidirectional("pwm", OutputCharacteristics::cmos(3.3), cmos())
        .input("held", cmos());
    // A capacitor keeping its initial voltage: `uic` leaves out the operating point of 0 V.
    let load = DigitalLoad::new(cmos().with_capacitance(1e-6));
    let mut circuit = CircuitBuilder::new();
    let device = circuit.instantiate_part(device);
    let load = circuit.instantiate_part(load);
    circuit.connect(device["held"], load[DigitalLoad::IN]);
    circuit.label(device["held"], NetLabel::local("HELD"));
    circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = deck_of(&circuit).directive(".ic v(/HELD)=2").control([
        "repeat 2",
        "tran 10n 1.1u uic",
        "end",
    ]);
    let mut timers = Timers {
        timer: Periodic::new(0.4e-6, 0.0),
        pwm: Pwm::new("pwm", 0.4e-6, 0.0),
        firsts: Vec::new(),
        runs: Vec::new(),
        edges: Vec::new(),
    };
    deck.run_with(DeviceModels::new().with("mcu", &mut timers))
        .unwrap();
    assert_eq!(timers.firsts.len(), 2, "{:?}", timers.firsts);
    for &(time, held) in &timers.firsts {
        assert!(time > 0.0 && time < 1e-9, "{time}");
        assert!((held - 2.0).abs() < 1e-3, "{held}");
    }
    let assert_times = |times: &[f64], expected: [f64; 3], within: f64| {
        assert_eq!(times.len(), 6, "{times:?}");
        for (time, expected) in times.iter().zip(expected.iter().cycle()) {
            assert!((time - expected).abs() < within, "{times:?}");
        }
    };
    assert_times(&timers.runs, [0.0, 0.4e-6, 0.8e-6], 1e-9);
    // Within the edges of the output, which the input reads through its thresholds.
    let (rises, falls): (Vec<_>, Vec<_>) = timers.edges.chunks(2).map(|e| (e[0], e[1])).unzip();
    assert_times(&rises, [0.0, 0.4e-6, 0.8e-6], 5e-9);
    assert_times(&falls, [0.1e-6, 0.5e-6, 0.9e-6], 5e-9);
}

/// Warns at every point: about itself, and as its peer.
struct Warner;

impl DeviceModel for Warner {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        io.warn("the buffer is full");
        if io.time() >= 0.5e-6 {
            io.warn(String::from("it is late"));
        }
        let mut dac = io.take_peer("dac");
        dac.io().warn("the buffer is full");
        io.return_peer(dac);
        io.wake_at(0.5e-6);
    }
}

/// The warnings of [`Warner`]: each once, with its device, at its first time.
const WARNINGS: [&str; 3] = [
    "the device \"mcu\" at 0e0 s: the buffer is full",
    "the device \"dac\" at 0e0 s: the buffer is full",
    "the device \"mcu\" at 5e-7 s: it is late",
];

/// The warnings of the models are those of the simulation, once also in a run of two analyses, and
/// are in the error of a run that fails.
#[test]
fn test_model_warnings() {
    let devices = || {
        let dac = CosimDevice::new("dac").output("out", OutputCharacteristics::cmos(3.3));
        [
            CosimDevice::new("mcu").input("in", InputCharacteristics::cmos(3.3)),
            dac,
        ]
    };
    let mut circuit = CircuitBuilder::new();
    let [mcu, dac] = devices().map(|device| circuit.instantiate_part(device));
    circuit.connect(dac["out"], mcu["in"]);
    circuit.label(dac["out"], NetLabel::local("OUT"));
    for device in [&mcu, &dac] {
        circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    }
    let run = |control: &[&str]| {
        let deck = deck_of(&circuit).control(control.iter().map(|line| line.to_string()));
        deck.run_with(DeviceModels::new().with_peers("mcu", &["dac"], &mut Warner))
    };
    let simulation = run(&["tran 10n 1u", "tran 10n 1u"]).unwrap();
    assert_eq!(simulation.warnings(), WARNINGS);
    let denied = simulation.deny_warnings().unwrap_err().to_string();
    assert!(denied.ends_with(&WARNINGS.join("\n  ")), "{denied}");

    // The second analysis cannot be co-simulated.
    let error = run(&["tran 10n 1u", "tran 10n 1u 0.5u"]).unwrap_err();
    let SimulationError::Cosimulation {
        reason,
        dir: Some(dir),
    } = &error
    else {
        panic!("{error:?}");
    };
    assert!(reason.contains("tstart"), "{reason}");
    let end = format!("\nwarnings of the models:\n  {}", WARNINGS.join("\n  "));
    assert!(reason.ends_with(&end), "{reason}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An error of the session is reported even if ngspice also fails after it.
#[test]
fn test_session_error_comes_before_ngspice_error() {
    let (error, _) = analysis_error(&["tran 10n 1u 0.5u", "let y = no_such_vector + 1"]);
    let SimulationError::Cosimulation {
        reason,
        dir: Some(dir),
    } = &error
    else {
        panic!("{error:?}");
    };
    assert!(reason.contains("tstart"), "{reason}");
    assert!(dir.join("deck.cir").is_file());
    std::fs::remove_dir_all(dir).unwrap();
}

/// With `option interp`, ngspice gives the interpolated points, the same one many times: an error
/// at the first point that does not advance. The option does not carry over to the next run.
#[test]
fn test_interp_rejected() {
    let (error, times) = analysis_error(&["option interp", "tran 100n 1u"]);
    let SimulationError::Cosimulation { reason, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(reason.contains("interp"), "{reason}");
    assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");
    let device = CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3));
    let load = DigitalLoad::new(InputCharacteristics::cmos(3.3));
    let deck = line_deck(device, "out", load, 1e-6);
    let mut recorder = Recorder::default();
    deck.deck
        .run_with(DeviceModels::new().with("mcu", &mut recorder))
        .unwrap();
    assert!(recorder.times.len() > 10, "{:?}", recorder.times);
}

/// `bg_run` would end the run, and remove the circuit, while the analysis goes on in the
/// background thread.
#[test]
fn test_background_run_rejected() {
    let (error, times) = analysis_error(&["Bg_Run tran 10n 1u"]);
    let SimulationError::SharedLibrary(reason) = &error else {
        panic!("{error:?}");
    };
    assert!(reason.contains("\"Bg_Run\""), "{reason}");
    assert!(times.is_empty(), "{times:?}");
}

/// A circuit of three devices in the order of `order`: `adc` with the input `ain` on a ramp of
/// 0 V to 3 V over 100 us, `mcu` with an unused output, and `dac` with the output `out` on `/LINE`.
fn three_devices(order: [&str; 3]) -> LineDeck {
    let mut circuit = CircuitBuilder::new();
    let mut gnds = Vec::new();
    for name in order {
        match name {
            "adc" => {
                let adc = circuit.instantiate_part(
                    CosimDevice::new("adc").input("ain", InputCharacteristics::cmos(3.3)),
                );
                let ramp = circuit.instantiate_part(
                    IndependentSource::voltage(0.0)
                        .with_waveform(Waveform::Pwl(vec![(0.0, 0.0), (100e-6, 3.0)])),
                );
                circuit.connect(adc["ain"], ramp[IndependentSource::P]);
                gnds.extend([adc[CosimDevice::GND], ramp[IndependentSource::N]]);
            }
            "mcu" => {
                let mcu = circuit.instantiate_part(
                    CosimDevice::new("mcu").output("led", OutputCharacteristics::cmos(3.3)),
                );
                gnds.push(mcu[CosimDevice::GND]);
            }
            "dac" => {
                let dac = circuit.instantiate_part(
                    CosimDevice::new("dac").output("out", OutputCharacteristics::cmos(3.3)),
                );
                circuit.label(dac["out"], NetLabel::local("LINE"));
                gnds.push(dac[CosimDevice::GND]);
            }
            _ => unreachable!("{name}"),
        }
    }
    for gnd in gnds {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    LineDeck::new(&circuit, 1e-6, 60e-6)
}

/// Every 10 us, reads `ain` of the peer `adc` and writes 2 V and 1 V by turns to `out` of the
/// peer `dac`, waking up through the peer.
#[derive(Default)]
struct Controller {
    next: f64,
    reads: Vec<(f64, f64)>,
}

impl DeviceModel for Controller {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let time = io.time();
        if io.is_first_point() {
            self.next = 0.0;
        }
        if time < self.next - 1e-15 {
            return;
        }
        let mut adc = io.take_peer("adc");
        let mut dac = io.take_peer("dac");
        self.reads.push((time, adc.io().voltage("ain")));
        let volts = if self.reads.len() % 2 == 1 { 2.0 } else { 1.0 };
        dac.io().set_voltage("out", volts);
        self.next += 10e-6;
        adc.io().wake_at(self.next);
        // In the other order than taken.
        io.return_peer(adc);
        io.return_peer(dac);
    }
}

/// A model with peers reads and drives them at the same accepted point, whatever the order of the
/// devices in the netlist (each with its own model, the order delays one or the other).
#[test]
fn test_peers_change_at_once() {
    let mut lines = Vec::new();
    for order in [["adc", "mcu", "dac"], ["dac", "mcu", "adc"]] {
        let deck = three_devices(order);
        let mut controller = Controller::default();
        let models = DeviceModels::new().with_peers("mcu", &["adc", "dac"], &mut controller);
        lines.push(run(&deck, models));
        let times: Vec<f64> = controller.reads.iter().map(|&(t, _)| t).collect();
        assert!(times.len() >= 6, "{times:?}");
        for (k, &(time, volts)) in controller.reads.iter().enumerate() {
            // Woken through the peer at the times asked for.
            assert!(
                (time - k as f64 * 10e-6).abs() < 1e-12,
                "{order:?}: {times:?}"
            );
            // The voltage of the ramp at this point, not at the one before.
            assert!(
                (volts - 3.0 * time / 100e-6).abs() < 1e-9,
                "{order:?}: {volts} at {time}"
            );
        }
    }
    for line in &lines {
        // Changed at 0 s, 10 us, 20 us, ...
        for (time, volts) in [(5e-6, 2.0), (15e-6, 1.0), (25e-6, 2.0), (35e-6, 1.0)] {
            assert!((line.at(time) - volts).abs() < 1e-3, "{}", line.at(time));
        }
    }
    let crossing = |line: &Line| {
        let (time, volts) = (line.time(), line.volts());
        let i = (1..time.len())
            .find(|&i| time[i] > 10e-6 && volts[i] < 1.5)
            .unwrap();
        time[i]
    };
    assert_eq!(crossing(&lines[0]), crossing(&lines[1]));
}

#[test]
fn test_peers_must_match_devices() {
    let deck = three_devices(["adc", "mcu", "dac"]);
    let error = |models: DeviceModels<'_>| match deck.deck.run_with(models) {
        Err(SimulationError::Cosimulation { reason, dir: None }) => reason,
        other => panic!("{other:?}"),
    };
    let (mut a, mut b) = (Controller::default(), Controller::default());
    assert_eq!(
        error(DeviceModels::new().with_peers("mcu", &["adc"], &mut a)),
        "no model is given for the device \"dac\""
    );
    assert_eq!(
        error(
            DeviceModels::new()
                .with_peers("mcu", &["adc", "dac"], &mut a)
                .with("adc", &mut b)
        ),
        "the device \"adc\" has a model and is a peer of the model of \"mcu\""
    );
    assert_eq!(
        error(DeviceModels::new().with_peers("mcu", &["mcu", "adc", "dac"], &mut a)),
        "the device \"mcu\" has a model and is a peer of the model of \"mcu\""
    );
    assert_eq!(
        error(
            DeviceModels::new()
                .with_peers("mcu", &["adc"], &mut a)
                .with_peers("dac", &["adc"], &mut b)
        ),
        "the device \"adc\" is a peer of the models of both \"mcu\" and \"dac\""
    );
    assert_eq!(
        error(DeviceModels::new().with_peers("mcu", &["adc", "dac", "adc"], &mut a)),
        "the device \"adc\" is given twice as a peer of the model of \"mcu\""
    );
    assert_eq!(
        error(DeviceModels::new().with_peers("mcu", &["adc", "dac", "rom"], &mut a)),
        "the circuit has no device \"rom\" for a peer of the model of \"mcu\""
    );
}

/// A peer not given back is a panic of the model.
#[test]
fn test_peer_not_returned() {
    struct Keeps(Vec<super::Peer>);
    impl DeviceModel for Keeps {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            let adc = io.take_peer("adc");
            io.return_peer(adc);
            self.0.push(io.take_peer("dac"));
        }
    }
    let deck = three_devices(["adc", "mcu", "dac"]);
    let mut model = Keeps(Vec::new());
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        deck.deck
            .run_with(DeviceModels::new().with_peers("mcu", &["adc", "dac"], &mut model))
    }))
    .unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert_eq!(
        message,
        "the model of the device \"mcu\" did not give back the peers [\"dac\"] \
         (`DeviceIo::return_peer`)"
    );
}

/// A peer can be taken once until it is given back.
#[test]
#[should_panic(expected = "no peer device \"adc\" to take (not taken: [\"dac\"])")]
fn test_peer_taken_twice() {
    let peer = |name: &str| {
        Some(super::Peer {
            device: 0,
            name: name.to_string(),
            time: 0.0,
            first: true,
            pins: Vec::new(),
            wakes: Vec::new(),
            warnings: DeviceWarnings::default(),
        })
    };
    let mut wakes = Vec::new();
    let mut peers = [peer("adc"), peer("dac")];
    let mut io = DeviceIo {
        time: 0.0,
        first: true,
        pins: &mut [],
        wakes: &mut wakes,
        warnings: &mut DeviceWarnings::default(),
        peers: &mut peers,
    };
    let _adc = io.take_peer("adc");
    io.take_peer("adc");
}

/// Sets the control `vin` to 2 V at 1 us and to 2.5 V at 3 us; records what it reads of it.
struct Knob {
    reads: Vec<(f64, f64)>,
}

impl DeviceModel for Knob {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let time = io.time();
        self.reads.push((time, io.voltage("vin")));
        if time >= 3e-6 {
            io.set_voltage("vin", 2.5);
        } else if time >= 1e-6 {
            io.set_voltage("vin", 2.0);
        }
        io.wake_at(1e-6);
        io.wake_at(3e-6);
    }
}

fn knob_deck() -> LineDeck {
    let device = CosimDevice::new("panel")
        .control("vin", ControlCharacteristics::new(1e-6).with_initial(1.0));
    line_deck(
        device,
        "vin",
        DigitalLoad::new(InputCharacteristics::cmos(3.3)),
        5e-6,
    )
}

/// A control starts at its initial voltage and ramps to each value in its transition time,
/// whatever the size of the change.
#[test]
fn test_control_ramps() {
    let deck = knob_deck();
    let mut knob = Knob { reads: Vec::new() };
    let line = run(&deck, DeviceModels::new().with("panel", &mut knob));
    for (time, expected) in [
        (0.0, 1.0),
        (0.9e-6, 1.0),
        (1.5e-6, 1.5),
        (2.0e-6, 2.0),
        (2.9e-6, 2.0),
        (3.5e-6, 2.25),
        (4.0e-6, 2.5),
        (5.0e-6, 2.5),
    ] {
        let at = line.at(time);
        assert!((at - expected).abs() < 1e-3, "{at} V at {time:e} s");
    }
    let &(_, last) = knob.reads.last().unwrap();
    assert!((last - 2.5).abs() < 1e-3, "{last}");
}

/// With `.save none` the results keep one point, and the models still read every accepted point.
#[test]
fn test_control_with_save_none() {
    let deck = knob_deck();
    let deck = deck.deck.directive(".save none");
    let mut knob = Knob { reads: Vec::new() };
    deck.run_with(DeviceModels::new().with("panel", &mut knob))
        .unwrap();
    assert!(knob.reads.len() > 20, "{}", knob.reads.len());
    let read_at = |time: f64| {
        knob.reads
            .iter()
            .find(|&&(t, _)| t >= time)
            .map(|&(_, v)| v)
            .unwrap()
    };
    assert!((read_at(0.0) - 1.0).abs() < 1e-3);
    assert!((read_at(2.0e-6) - 2.0).abs() < 1e-3);
    assert!((read_at(4.0e-6) - 2.5).abs() < 1e-3);
}

#[test]
#[should_panic(expected = "is a control: set its voltage with `set_voltage`")]
fn test_control_set_level() {
    struct SetLevel;
    impl DeviceModel for SetLevel {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            io.set("vin", Level::High);
        }
    }
    let deck = knob_deck();
    let _ = deck
        .deck
        .run_with(DeviceModels::new().with("panel", &mut SetLevel));
}

#[test]
#[should_panic(expected = "the transition time of a control must be positive: 0")]
fn test_control_without_transition() {
    let _ = CosimDevice::new("panel").control("vin", ControlCharacteristics::new(0.0));
}

/// `CosimDevice` "mcu" with an output into a load, in a deck running `analyses`.
fn output_deck(analyses: &[&str]) -> SpiceDeck {
    let mut circuit = CircuitBuilder::new();
    let device = circuit
        .instantiate_part(CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3)));
    let load = circuit.instantiate_part(DigitalLoad::new(InputCharacteristics::cmos(3.3)));
    circuit.connect(device["out"], load[DigitalLoad::IN]);
    circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    circuit.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    deck_of(&circuit).control(analyses.iter().copied())
}

/// A model asking at every point for a time accumulated by adding 0.1 ms, which comes a little
/// before the stop time (1 - 9.4e-14 s after 10000 additions): within `CKTminBreak` (1e-13 s
/// here) of it, the breakpoint asked for again and again took the place of the stop time and
/// the analysis stopped with "Timestep too small" (`doc/dev/spice_netlist_format.md` 6.3).
#[test]
fn test_wake_just_before_stop() {
    #[derive(Default)]
    struct Accumulate {
        next: f64,
        last: Vec<f64>,
    }
    impl DeviceModel for Accumulate {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if io.is_first_point() {
                self.next = 0.0;
                self.last.push(0.0);
            }
            *self.last.last_mut().unwrap() = io.time();
            if io.time() >= self.next - 1e-12 {
                self.next += 1e-4;
            }
            io.wake_at(self.next);
        }
    }
    // 0.5 - 3.9e-14 s in the second analysis.
    let deck = output_deck(&["tran 1m 1", "tran 1m 0.5"]);
    let mut model = Accumulate::default();
    deck.run_with(DeviceModels::new().with("mcu", &mut model))
        .unwrap();
    assert_eq!(model.last, [1.0, 0.5]);
}

/// The runs of a periodic task over many periods not exact in binary stay at multiples of the
/// period.
#[test]
fn test_periodic_runs_do_not_drift() {
    struct Tick {
        timer: super::peripherals::Periodic,
        runs: Vec<f64>,
    }
    impl DeviceModel for Tick {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            if self.timer.due(io) {
                self.runs.push(io.time());
            }
        }
    }
    let mut tick = Tick {
        timer: super::peripherals::Periodic::new(1e-4, 0.0),
        runs: Vec::new(),
    };
    output_deck(&["tran 1m 1"])
        .run_with(DeviceModels::new().with("mcu", &mut tick))
        .unwrap();
    assert_eq!(tick.runs.len(), 10001);
    for (n, &run) in tick.runs.iter().enumerate() {
        let expected = n as f64 * 1e-4;
        assert!((run - expected).abs() <= 1e-15, "run {n} at {run:e}");
    }
}

/// Records the voltage at its output, which is high.
#[derive(Default)]
struct OwnVoltage(f64);

impl DeviceModel for OwnVoltage {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        io.set("out", Level::High);
        self.0 = io.voltage("out");
    }
}

/// A device reads its pins behind what is in series with them.
#[test]
fn test_series_with_a_pin() {
    let mut circuit = CircuitBuilder::new();
    let output = OutputCharacteristics::cmos(3.3);
    let device = circuit.instantiate_part(CosimDevice::new("mcu").output("out", output));
    let load = circuit.instantiate_part(Resistor("10k"));
    circuit.connect(device["out"], load["1"]);
    for node in [device[CosimDevice::GND], load["2"]] {
        circuit.label(node, NetLabel::global("GND"));
    }
    let deck = (spice_netlist(&circuit))
        .with_series(device["out"], Series::resistance(10e3))
        .unwrap()
        .deck();
    let line = deck.voltage(load["1"]).unwrap();
    let pin = deck.voltage_at_pin(device["out"]).unwrap();
    let tran = Tran::new(1e-8, 1e-6).probe(&line).probe(&pin);
    let mut model = OwnVoltage::default();
    let sim = (deck.analysis(&tran))
        .run_with(DeviceModels::new().with("mcu", &mut model))
        .unwrap();
    let result = sim.result(&tran).unwrap();
    let end = |probe| result.get(probe).unwrap().last().copied().unwrap();
    assert!((end(&line) - 1.65).abs() < 0.05, "{}", end(&line));
    assert!((end(&pin) - 3.3).abs() < 0.05, "{}", end(&pin));
    assert!((model.0 - end(&pin)).abs() < 1e-3, "{}", model.0);
}
