//! Supply pins of co-simulated devices (`SupplyCharacteristics`), in a circuit and in a [`DeviceBench`].

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Node},
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, Simulation, Waveform,
        analysis::Tran,
        cosim::{
            ControlCharacteristics, CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels,
            DevicePins, SupplyCharacteristics,
        },
        digital::{InputCharacteristics, Level, OutputCharacteristics},
        measure::Signal,
    },
};

/// A model of a single function.
struct Step<F>(F);

impl<F: FnMut(&mut DeviceIo<'_>)> DeviceModel for Step<F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        (self.0)(io);
    }
}

fn output() -> OutputCharacteristics {
    OutputCharacteristics::cmos(3.3)
}

fn supply() -> SupplyCharacteristics {
    SupplyCharacteristics::new(1e-6)
}

#[derive(DevicePins)]
struct Mcu {
    vdd: SupplyCharacteristics,
    clk: OutputCharacteristics,
    led: OutputCharacteristics,
    line: (OutputCharacteristics, InputCharacteristics),
}

fn mcu(vdd: SupplyCharacteristics) -> Mcu {
    Mcu {
        vdd,
        clk: output(),
        led: output(),
        line: (output(), InputCharacteristics::cmos(3.3)),
    }
}

/// Runs the microcontroller on a battery of the waveform `battery` behind 1 ohm, with 100 pF on `clk`,
/// 1 kohm on `led` and `line` pulled to 3.3 V of another source by 1 kohm. Returns the current of the
/// battery and the voltage of the supply.
fn run(
    vdd: SupplyCharacteristics,
    battery: Waveform,
    tran: Tran,
    model: impl FnMut(&mut DeviceIo<'_>),
) -> (Simulation, Signal, Signal) {
    let mut c = CircuitBuilder::new();
    let battery = c.instantiate_part(IndependentSource::voltage(0.0).with_waveform(battery));
    let other = c.instantiate_part(IndependentSource::voltage(3.3));
    let meter = c.instantiate_part(Ammeter);
    let series = c.instantiate_part(Resistor0603::new("1"));
    let load = c.instantiate_part(Capacitor0603::new("100p"));
    let led = c.instantiate_part(Resistor0603::new("1k"));
    let pull_up = c.instantiate_part(Resistor0603::new("1k"));
    let mcu = c.instantiate_part(mcu(vdd).device("mcu"));
    for (a, b) in [
        (battery.p, meter.p),
        (meter.n, series.p1),
        (series.p2, mcu.vdd),
        (mcu.clk, load.p1),
        (mcu.led, led.p1),
        (mcu.line, pull_up.p1),
        (pull_up.p2, other.p),
    ] {
        c.connect(a, b);
    }
    let grounds: [Node; 5] = [battery.n, other.n, load.p2, led.p2, mcu.gnd];
    for node in grounds {
        c.label(node, NetLabel::global("GND"));
    }
    let deck = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    let deck = deck.deck();
    let (amps, volts) = (
        deck.current(&meter).unwrap(),
        deck.voltage(mcu.vdd).unwrap(),
    );
    let tran = tran.probes([amps.clone(), volts.clone()]);
    let mut model = Step(model);
    let sim = deck
        .analysis(&tran)
        .run_with(DeviceModels::new().with("mcu", &mut model))
        .unwrap();
    let result = sim.result(&tran).unwrap();
    let signals = (
        result.signal(&amps).unwrap(),
        result.signal(&volts).unwrap(),
    );
    (sim, signals.0, signals.1)
}

fn dc(volts: f64) -> Waveform {
    Waveform::Pwl(vec![(0.0, volts)])
}

fn assert_close(actual: f64, expected: f64, relative: f64) {
    assert!(
        (actual - expected).abs() <= relative * expected.abs(),
        "{actual:e} is not {expected:e}"
    );
}

/// 20 mA for 1 ms and 1 uA for 99 ms: the average, and the current asleep to a part in a thousand.
#[test]
fn test_own_current() {
    let (sim, amps, _) = run(
        supply().with_initial(1e-6),
        dc(3.3),
        Tran::new(1e-3, 0.2),
        |io| {
            let phase = (io.time() + 1e-12) % 0.1;
            let start = io.time() - phase;
            io.set_supply_current(Mcu::VDD, if phase < 1e-3 { 20e-3 } else { 1e-6 });
            io.wake_at(start + 1e-3);
            io.wake_at(start + 0.1);
        },
    );
    assert_eq!(sim.warnings(), [""; 0]);
    let period = amps.window(0.1..0.2).unwrap();
    assert_close(period.average(), (20e-3 * 1e-3 + 1e-6 * 99e-3) / 0.1, 1e-3);
    let asleep = amps.window(0.12..0.19).unwrap();
    assert_close(asleep.average(), 1e-6, 1e-3);
}

/// The currents out of the outputs: the charge of 100 pF at 1 MHz and an LED. The ones into the pins
/// are not in it, nor is the leakage in `HiZ`.
#[test]
fn test_currents_of_outputs() {
    let run = |led, line| {
        let (sim, amps, _) = run(supply(), dc(3.3), Tran::new(10e-9, 40e-6), move |io| {
            let half = (io.time() / 0.5e-6 + 1e-6).floor();
            io.set(Mcu::CLK, Level::from(half % 2.0 == 1.0));
            io.wake_at((half + 1.0) * 0.5e-6);
            io.set(Mcu::LED, led);
            io.set(Mcu::LINE, line);
        });
        assert_eq!(sim.warnings(), [""; 0]);
        amps.window(20e-6..40e-6).unwrap().average()
    };
    let clock = 100e-12 * 3.3 * 1e6;
    // The line sinks 3.1 mA of the other source while it is low.
    assert_close(run(Level::Low, Level::Low), clock, 5e-3);
    assert_close(run(Level::High, Level::Low), clock + 3.3 / 1050.0, 5e-3);
    assert_close(run(Level::HiZ, Level::HiZ), clock, 5e-3);
}

/// The leakage of an output in `HiZ` that was high before (3.3 nA) is not drawn from the supply.
#[test]
fn test_no_leakage_in_hiz() {
    let (_, amps, _) = run(supply(), dc(3.3), Tran::new(1e-6, 100e-6), |io| {
        let released = io.time() >= 10e-6;
        io.set(Mcu::LED, if released { Level::HiZ } else { Level::High });
        io.wake_at(10e-6);
    });
    let released = amps.window(50e-6..).unwrap();
    assert!(released.max().value.abs() < 1e-11, "{:?}", released.max());
}

fn high_from_start(io: &mut DeviceIo<'_>) {
    io.set(Mcu::LED, Level::High);
    io.set_supply_current(Mcu::VDD, 1e-3);
}

fn ramp(end: f64) -> Waveform {
    Waveform::Pwl(vec![(0.0, 0.0), (100e-6, end)])
}

/// A supply that rises at the start gives no warning, and the currents do not pull it below 0.
#[test]
fn test_rising_supply() {
    let tran = || Tran::new(1e-6, 200e-6);
    let (sim, amps, volts) = run(supply(), ramp(3.3), tran(), high_from_start);
    assert_eq!(sim.warnings(), [""; 0]);
    assert!(volts.min().value > -1e-6, "{:?}", volts.min());
    assert_close(amps.final_value(), 1e-3 + 3.3 / 1050.0, 1e-3);

    let (_, amps, volts) = run(supply(), dc(0.0), tran(), high_from_start);
    assert!(amps.max().value.abs() < 1e-9, "{:?}", amps.max());
    assert!(volts.min().value > -1e-6, "{:?}", volts.min());
}

const MISMATCH: &str = "the output \"led\" is driven to 3.3 V while its supply \"vdd\" is at ";

/// A supply off the levels of the outputs: from the start, never reaching them, and falling later.
#[test]
fn test_warns_of_levels() {
    let falling = Waveform::Pwl(vec![(0.0, 3.3), (100e-6, 3.3), (101e-6, 2.5)]);
    for battery in [dc(2.5), ramp(2.5), falling.clone()] {
        let tran = || Tran::new(1e-6, 200e-6);
        let (sim, ..) = run(supply(), battery.clone(), tran(), high_from_start);
        let [warning] = sim.warnings() else {
            panic!("{battery:?}: {:?}", sim.warnings());
        };
        assert!(warning.contains(MISMATCH), "{warning}");
        if battery == falling {
            assert!(warning.contains(" at 1.00"), "{warning}");
        }
        let allowed = supply().allow_level_mismatch();
        let (sim, ..) = run(allowed, battery.clone(), tran(), high_from_start);
        assert_eq!(sim.warnings(), [""; 0]);
        // Without an output at its high level, the voltage does not matter.
        let (sim, ..) = run(supply(), battery, tran(), |_| {});
        assert_eq!(sim.warnings(), [""; 0]);
    }
}

#[derive(DevicePins)]
struct Soc {
    vdd: SupplyCharacteristics,
    vddio: SupplyCharacteristics,
    vdda: SupplyCharacteristics,
    tx: OutputCharacteristics,
    leds: [OutputCharacteristics; 2],
    sense: InputCharacteristics,
}

fn soc(vdd: SupplyCharacteristics, vddio: SupplyCharacteristics) -> Soc {
    Soc {
        vdd,
        vddio,
        vdda: supply().with_initial(3e-3).feeds_nothing(),
        tx: output(),
        leds: [(); 2].map(|()| output()),
        sense: InputCharacteristics::cmos(3.3),
    }
}

/// Each supply has the currents of its own outputs.
#[test]
fn test_several_supplies() {
    let mut c = CircuitBuilder::new();
    let source = c.instantiate_part(IndependentSource::voltage(3.3));
    let soc = c.instantiate_part(soc(supply(), supply().feeds(Soc::LEDS)).device("soc"));
    let meters = [soc.vdd, soc.vddio, soc.vdda].map(|pin| {
        let meter = c.instantiate_part(Ammeter);
        c.connect(source.p, meter.p);
        c.connect(meter.n, pin);
        meter
    });
    c.connect(soc.sense, source.p);
    for (pin, ohms) in [(soc.tx, "1k"), (soc.leds[0], "2k"), (soc.leds[1], "2k")] {
        let load = c.instantiate_part(Resistor0603::new(ohms));
        c.connect(pin, load.p1);
        c.label(load.p2, NetLabel::global("GND"));
    }
    c.label(source.n, NetLabel::global("GND"));
    c.label(soc.gnd, NetLabel::global("GND"));
    let netlist = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    let deck = netlist.deck();
    let probes = meters.map(|meter| deck.current(&meter).unwrap());
    let tran = Tran::new(1e-6, 50e-6).probes(probes.clone());
    let mut model = Step(|io: &mut DeviceIo<'_>| {
        io.set(Soc::TX, Level::High);
        io.set_bus(Soc::LEDS, 0b11);
        io.set_supply_current("vdd", 1e-3);
    });
    let sim = deck
        .analysis(&tran)
        .run_with(DeviceModels::new().with("soc", &mut model))
        .unwrap();
    assert_eq!(sim.warnings(), [""; 0]);
    let result = sim.result(&tran).unwrap();
    let ends = probes.map(|probe| result.signal(&probe).unwrap().final_value());
    let expected = [1e-3 + 3.3 / 1050.0, 2.0 * 3.3 / 2050.0, 3e-3];
    for (end, expected) in ends.into_iter().zip(expected) {
        assert_close(end, expected, 1e-3);
    }
}

/// Without a circuit, the current is what the model sets, and the voltages are given.
#[test]
fn test_bench() {
    let mut device = CosimDevice::new("panel");
    device = device.control("vbat", ControlCharacteristics::new(1e-6).with_initial(3.3));
    let bench = DeviceBench::new([
        device,
        mcu(supply().with_initial(1e-6)).device("mcu").into(),
    ])
    .connect(("panel", "vbat"), ("mcu", Mcu::VDD));
    let mut panel = Step(|_: &mut DeviceIo<'_>| {});
    let mut model = Step(|io: &mut DeviceIo<'_>| {
        assert_eq!(io.voltage(Mcu::VDD), 3.3);
        io.set(Mcu::LINE, Level::Low);
        if io.time() >= 1e-3 {
            io.set_supply_current(Mcu::VDD, 5e-3);
        }
        io.wake_at(1e-3);
    });
    let models = DeviceModels::new()
        .with("panel", &mut panel)
        .with("mcu", &mut model);
    let result = bench
        .run(2e-3, models, |io| io.set_voltage("mcu", Mcu::LINE, 0.0))
        .unwrap();
    let amps = result.supply_current("mcu", Mcu::VDD);
    assert_eq!(amps.value_at(0.5e-3), Some(1e-6));
    assert_close(amps.value_at(1e-3 + 0.5e-6).unwrap(), 2.5005e-3, 1e-6);
    assert_eq!(amps.value_at(2e-3), Some(5e-3));
    let wrong = std::panic::catch_unwind(|| result.supply_current("mcu", "led"));
    assert!(wrong.is_err());
}

fn message(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
    let panic = std::panic::catch_unwind(f).unwrap_err();
    panic
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_else(|| panic.downcast_ref::<&str>().unwrap().to_string())
}

/// An output that does not belong to exactly one supply, when the device is made.
#[test]
fn test_supply_of_each_output() {
    for (vdd, vddio, expected) in [
        (
            supply(),
            supply(),
            "each of the supplies [\"vdd\", \"vddio\"] could feed the outputs [\"tx\", \"leds0\", \
             \"leds1\"]",
        ),
        (
            supply().feeds(Soc::TX),
            supply().feeds("leds0"),
            "no supply feeds the outputs [\"leds1\"]",
        ),
        (
            supply().feeds(Soc::LEDS),
            supply().feeds("LEDS1"),
            "the supply \"vddio\" feeds \"LEDS1\", and so does \"vdd\"",
        ),
        (
            supply(),
            supply().feeds("sense"),
            "the supply \"vddio\" feeds \"sense\", which is not an output",
        ),
        (
            supply(),
            supply().feeds(["tx", "rx"]),
            "the supply \"vddio\" feeds \"rx\", but there is no such pin",
        ),
    ] {
        let message = message(|| drop(soc(vdd, vddio).device("soc")));
        assert!(message.starts_with("the device \"soc\": "), "{message}");
        assert!(message.contains(expected), "{message}");
    }
    // Two supplies without outputs of their own are no question if none is left.
    let _ = soc(supply(), supply())
        .leds_and_tx_on(supply().feeds(Soc::TX).feeds(Soc::LEDS))
        .device("soc");
}

impl Soc {
    fn leds_and_tx_on(mut self, vdda: SupplyCharacteristics) -> Self {
        self.vdda = vdda;
        self
    }
}

/// A device declared by names is checked where it is used.
#[test]
fn test_supplies_of_device_with_names() {
    let device = || {
        CosimDevice::new("mcu")
            .supply("vdd", supply().feeds_nothing())
            .output("led", output())
    };
    let bench = message(|| drop(DeviceBench::new([device()])));
    assert!(
        bench.contains("no supply feeds the outputs [\"led\"]"),
        "{bench}"
    );
    let _ = DeviceBench::new([device().supply("vddio", supply())]);
}

#[test]
fn test_contradictions() {
    let nothing = message(|| drop(supply().feeds_nothing().feeds("led")));
    assert!(nothing.contains("`feeds_nothing` cannot feed"), "{nothing}");
    let feeds = message(|| drop(supply().feeds("led").feeds_nothing()));
    assert!(feeds.contains("cannot feed nothing"), "{feeds}");
}

/// What only the run can tell: a pin given by its name, and the value of the current.
#[test]
fn test_wrong_use_in_the_run() {
    let run = |step: fn(&mut DeviceIo<'_>)| {
        message(move || {
            let device = CosimDevice::new("mcu")
                .supply("vdd", supply())
                .output("led", output());
            let mut model = Step(step);
            let models = DeviceModels::new().with("mcu", &mut model);
            let _ = DeviceBench::new([device])
                .run(1e-6, models, |io| io.set_voltage("mcu", "vdd", 3.3));
        })
    };
    let is_supply = "the pin \"vdd\" is a supply: set its current with `set_supply_current`";
    assert_eq!(run(|io| io.set("vdd", Level::High)), is_supply);
    assert_eq!(run(|io| io.set_voltage("vdd", 1.0)), is_supply);
    assert_eq!(
        run(|io| io.set_supply_current("led", 1.0)),
        "the pin \"led\" is not a supply"
    );
    for amps in [-1e-3, f64::NAN] {
        let message = match amps < 0.0 {
            true => run(|io| io.set_supply_current("vdd", -1e-3)),
            false => run(|io| io.set_supply_current("vdd", f64::NAN)),
        };
        assert!(
            message.contains("must be finite and not negative"),
            "{message}"
        );
    }
}

#[test]
#[should_panic(expected = "the initial current of a supply must be finite and not negative: -1")]
fn test_negative_initial_current() {
    let _ = CosimDevice::new("mcu").supply("vdd", supply().with_initial(-1.0));
}

#[test]
#[should_panic(expected = "the transition time of a supply must be positive: 0")]
fn test_no_transition() {
    let _ = CosimDevice::new("mcu").supply("vdd", SupplyCharacteristics::new(0.0));
}
