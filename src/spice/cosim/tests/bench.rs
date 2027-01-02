//! Runs without a circuit ([`DeviceBench`]), compared with ngspice where both can run the models.

use std::{cell::RefCell, rc::Rc};

use super::{
    super::{
        BenchIo, BenchResult, DeviceBench,
        peripherals::{Adc, Dac, Periodic, Pwm},
    },
    *,
};

fn input() -> InputCharacteristics {
    InputCharacteristics::cmos(3.3)
}

fn output() -> OutputCharacteristics {
    OutputCharacteristics::cmos(3.3)
}

/// `name` with the input `in` and the output `out`.
fn gate(name: &str) -> CosimDevice {
    CosimDevice::new(name)
        .input("in", input())
        .output("out", output())
}

/// A model made of a closure.
struct Model<F>(F);

impl<F: FnMut(&mut DeviceIo<'_>)> DeviceModel for Model<F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        (self.0)(io);
    }
}

/// A model that does nothing.
fn idle() -> Model<fn(&mut DeviceIo<'_>)> {
    Model(|_| {})
}

/// The reason of the error of a run that did not start ngspice.
fn reason(result: Result<BenchResult, SimulationError>) -> String {
    match result {
        Err(SimulationError::Cosimulation { reason, dir: None }) => reason,
        other => panic!("{other:?}"),
    }
}

/// Copies `in` to `out`, and records the edges it reads.
#[derive(Default)]
struct Echo {
    edges: Vec<f64>,
}

impl DeviceModel for Echo {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.rose("in") || io.fell("in") {
            self.edges.push(io.time());
        }
        let level = io.read("in").into();
        io.set("out", level);
    }
}

/// A PWM with a duty of 50 % on `out`.
struct Clock(Pwm);

impl Clock {
    fn new() -> Self {
        let mut pwm = Pwm::new("out", 2e-6, 1e-6);
        pwm.set_duty(0.5);
        Clock(pwm)
    }
}

impl DeviceModel for Clock {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.0.update(io);
    }
}

/// A clock through two devices: the edges reach each after the edge of the output before it, as
/// with ngspice, also with the devices in the unfavorable order.
#[test]
fn test_chain_as_ngspice() {
    let devices = || {
        let clock = CosimDevice::new("clk").output("out", output());
        [gate("b"), gate("a"), clock]
    };
    let mut circuit = CircuitBuilder::new();
    let [b, a, clk] = devices().map(|device| circuit.instantiate_part(device));
    circuit.connect(clk["out"], a["in"]);
    circuit.connect(a["out"], b["in"]);
    circuit.label(b["out"], NetLabel::local("OUT"));
    for device in [&b, &a, &clk] {
        circuit.label(device[CosimDevice::GND], NetLabel::global("GND"));
    }
    let deck = deck_of(&circuit).control(["tran 100n 6u".to_string()]);
    let bench = DeviceBench::new(devices())
        .connect(("clk", "out"), ("a", "in"))
        .connect(("a", "out"), ("b", "in"));

    let edges = |run: &dyn Fn(DeviceModels<'_>)| {
        let (mut a, mut b, mut clk) = (Echo::default(), Echo::default(), Clock::new());
        run(DeviceModels::new()
            .with("a", &mut a)
            .with("b", &mut b)
            .with("clk", &mut clk));
        [a.edges, b.edges]
    };
    let spice = edges(&|models| {
        deck.run_with(models).unwrap();
    });
    let alone = edges(&|models| {
        bench.run(6e-6, models, |_| {}).unwrap();
    });
    for (stage, (spice, alone)) in spice.iter().zip(&alone).enumerate() {
        assert_eq!(alone.len(), 5, "{alone:?}");
        assert_eq!(spice.len(), 5, "{spice:?}");
        for (k, (spice, alone)) in spice.iter().zip(alone).enumerate() {
            // The edges of an output take 2 ns.
            let expected = (k + 1) as f64 * 1e-6 + (stage + 1) as f64 * 2e-9;
            assert!((alone - expected).abs() < 1e-14, "{alone:e} {expected:e}");
            assert!((spice - alone).abs() < 1e-9, "{spice:e} {alone:e}");
        }
    }
}

/// A controller with the devices of an ADC and a DAC as its peers: the same model gives the same
/// reads and the same output as with ngspice.
#[test]
fn test_peers_as_ngspice() {
    let mut spice = Controller::default();
    let mut alone = Controller::default();
    let peers = ["adc", "dac"];
    let line = run(
        &three_devices(["adc", "mcu", "dac"]),
        DeviceModels::new().with_peers("mcu", &peers, &mut spice),
    );
    let bench = DeviceBench::new([
        CosimDevice::new("adc").input("ain", input()),
        CosimDevice::new("mcu").output("led", output()),
        CosimDevice::new("dac").output("out", output()),
    ]);
    let result = bench
        .run(
            60e-6,
            DeviceModels::new().with_peers("mcu", &peers, &mut alone),
            |io| io.set_voltage("adc", "ain", 3.0 * io.time() / 100e-6),
        )
        .unwrap();
    // ngspice may have its last point just before the run due at the stop time.
    assert!(alone.reads.len() >= 6, "{:?}", alone.reads);
    for (spice, alone) in spice.reads.iter().zip(&alone.reads) {
        assert!((spice.0 - alone.0).abs() < 1e-12, "{spice:?} {alone:?}");
        assert!((spice.1 - alone.1).abs() < 1e-9, "{spice:?} {alone:?}");
    }
    let out = result.signal("dac", "out");
    for k in 0..6 {
        let time = 5e-6 + f64::from(k) * 10e-6;
        let volts = out.value_at(time).unwrap();
        assert!((volts - line.at(time)).abs() < 1e-3, "{volts} at {time}");
    }
    // Only the points where something happens: the runs and the ends of the edges.
    assert!(result.times().len() < 20, "{:?}", result.times());
}

/// The peripherals run as in a circuit, and start over in each run of the same model.
#[test]
fn test_peripherals() {
    struct Mcu {
        pwm: Pwm,
        tick: Periodic,
        adc: Adc,
        dac: Dac,
        codes: Vec<u32>,
    }
    impl DeviceModel for Mcu {
        fn step(&mut self, io: &mut DeviceIo<'_>) {
            self.pwm.update(io);
            if self.tick.due(io) {
                let code = self.adc.read(io);
                self.dac.write(io, code);
                self.pwm.set_duty(0.25);
                self.codes.push(code);
            }
        }
    }
    let mut mcu = Mcu {
        pwm: Pwm::new("pwm", 10e-6, 0.0),
        tick: Periodic::new(20e-6, 0.0),
        adc: Adc::new("ain", 10, 2.048),
        dac: Dac::new("dac", 10, 2.048),
        codes: Vec::new(),
    };
    let bench = DeviceBench::new([CosimDevice::new("mcu")
        .input("ain", input())
        .output("pwm", output())
        .output("dac", output())]);
    for _ in 0..2 {
        mcu.codes.clear();
        let result = bench
            .run(100e-6, DeviceModels::new().with("mcu", &mut mcu), |io| {
                io.wake_at(50e-6);
                let volts = if io.time() < 50e-6 { 1.0 } else { 2.0 };
                io.set_voltage("mcu", "ain", volts);
            })
            .unwrap();
        assert_eq!(mcu.codes, [500, 500, 500, 1000, 1000, 1000]);
        let pwm = result.signal("mcu", "pwm").window(20e-6..60e-6).unwrap();
        assert!((pwm.average() / 3.3 - 0.25).abs() < 1e-6);
        let dac = result.signal("mcu", "dac");
        assert!((dac.value_at(50e-6).unwrap() - 1.0).abs() < 1e-9);
        assert!((dac.value_at(90e-6).unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(result.times()[0], 0.0);
        assert_eq!(result.times().last(), Some(&100e-6));
    }
}

/// A net is the divider of what is on it: an open-drain line of two devices with a pull-up, and
/// two outputs against each other.
#[test]
fn test_dividers() {
    let open_drain = |name| CosimDevice::new(name).bidirectional("line", output(), input());
    let bench = DeviceBench::new([
        open_drain("a"),
        open_drain("b"),
        CosimDevice::new("mcu").input("in", input().with_pull(Pull::up(3.3, 10e3))),
    ])
    .connect(("a", "line"), ("mcu", "in"))
    .connect(("b", "line"), ("mcu", "in"));
    let levels = |a, b| {
        let (mut a, mut b) = (
            Model(move |io: &mut DeviceIo<'_>| io.set("line", a)),
            Model(move |io: &mut DeviceIo<'_>| io.set("line", b)),
        );
        let mut mcu = idle();
        let models = DeviceModels::new()
            .with("a", &mut a)
            .with("b", &mut b)
            .with("mcu", &mut mcu);
        let result = bench.run(1e-6, models, |_| {}).unwrap();
        let volts = |device, pin| result.signal(device, pin).value_at(1e-6).unwrap();
        assert_eq!(volts("a", "line"), volts("b", "line"));
        assert_eq!(volts("a", "line"), volts("mcu", "in"));
        volts("mcu", "in")
    };
    use Level::{HiZ, High, Low};
    assert!((levels(HiZ, HiZ) - 3.3).abs() < 1e-3);
    assert!((levels(Low, HiZ) - 3.3 * 50.0 / 10050.0).abs() < 1e-3);
    assert!((levels(HiZ, Low) - 3.3 * 50.0 / 10050.0).abs() < 1e-3);
    assert!((levels(High, Low) - 1.65).abs() < 0.01);
}

/// The leakage of an input drops over its pull resistor.
#[test]
fn test_leakage() {
    let pin = input().with_pull(Pull::up(3.3, 100e3)).with_leakage(1e-6);
    let bench = DeviceBench::new([CosimDevice::new("mcu").input("in", pin)]);
    let mut volts = 0.0;
    let mut mcu = Model(|io: &mut DeviceIo<'_>| volts = io.voltage("in"));
    bench
        .run(1e-6, DeviceModels::new().with("mcu", &mut mcu), |_| {})
        .unwrap();
    assert!((volts - 3.2).abs() < 1e-9, "{volts}");
}

/// A control is the voltage of its net, also against an output, and the closure can wire a
/// divider from one pin to another.
#[test]
fn test_control_and_closure() {
    let bench = DeviceBench::new([
        CosimDevice::new("panel").control("vbat", ControlCharacteristics::new(1e-6)),
        CosimDevice::new("mcu").input("sense", input()),
    ]);
    let mut panel = Model(|io: &mut DeviceIo<'_>| io.set_voltage("vbat", 4.0));
    let mut mcu = idle();
    let models = DeviceModels::new()
        .with("panel", &mut panel)
        .with("mcu", &mut mcu);
    let result = bench
        .run(10e-6, models, |io| {
            assert_eq!(io.voltage("mcu", "sense"), None);
            let vbat = io.voltage("panel", "vbat").unwrap();
            io.set_voltage("mcu", "sense", vbat / 2.0);
            assert_eq!(io.voltage("mcu", "sense"), Some(vbat / 2.0));
        })
        .unwrap();
    let sense = result.signal("mcu", "sense");
    assert!((sense.value_at(0.5e-6).unwrap() - 1.0).abs() < 1e-9);
    assert_eq!(sense.value_at(5e-6).unwrap(), 2.0);
}

#[test]
fn test_undriven_pins() {
    let bench = DeviceBench::new([gate("a"), gate("b")]).connect(("a", "in"), ("b", "in"));
    let run = |drive: fn(&mut BenchIo<'_>)| {
        let (mut a, mut b) = (Echo::default(), Echo::default());
        let models = DeviceModels::new().with("a", &mut a).with("b", &mut b);
        bench.run(1e-6, models, drive)
    };
    let error = reason(run(|_| {}));
    assert!(
        error.starts_with(
            "nothing gives the voltage of the pins \"in\" of \"a\", \"in\" of \"b\" at 0e0 s: "
        ),
        "{error}"
    );
    // Set at the first point only.
    let error = reason(run(|io| {
        if io.time() == 0.0 {
            io.set_voltage("a", "in", 3.3);
        }
    }));
    assert!(error.contains("at 2e-9 s"), "{error}");
    run(|io| io.set_voltage("a", "in", 3.3)).unwrap();
}

/// The models must match the devices as in a co-simulation.
#[test]
fn test_bench_models_must_match_devices() {
    let bench = DeviceBench::new([CosimDevice::new("mcu").output("out", output())]);
    assert_eq!(
        reason(bench.run(1e-6, DeviceModels::new(), |_| {})),
        "no model is given for the device \"mcu\""
    );
}

/// A model asking for the next instant at every point.
#[test]
fn test_stalled_time() {
    let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    let mut mcu = Model(|io: &mut DeviceIo<'_>| {
        let time = io.time();
        io.wake_at(if time < 1e-6 { 1e-6 } else { time.next_up() });
    });
    let error = reason(bench.run(1e-3, DeviceModels::new().with("mcu", &mut mcu), |_| {}));
    assert!(
        error.starts_with("the time does not go on from 1.0000000000") && error.contains("wake_at"),
        "{error}"
    );
}

/// An output inverted back to the input of its device oscillates at the time of its edges, until
/// the limit of the points.
#[test]
fn test_ring() {
    let bench = DeviceBench::new([gate("not")]).connect(("not", "out"), ("not", "in"));
    let mut not = Model(|io: &mut DeviceIo<'_>| {
        let level = (!io.read("in")).into();
        io.set("out", level);
    });
    let mut run =
        |bench: &DeviceBench| bench.run(1e-6, DeviceModels::new().with("not", &mut not), |_| {});
    let result = run(&bench).unwrap();
    assert!((500..=502).contains(&result.times().len()));
    let error = reason(run(&bench.with_max_points(100)));
    assert!(
        error.starts_with("the run has 100 time points at 1.9") && error.contains("max_points"),
        "{error}"
    );
}

/// A time asked for at every point is one point, and those near the stop time are left out.
#[test]
fn test_wakes() {
    let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    let stop = 1e-3_f64;
    let mut mcu = Model(|io: &mut DeviceIo<'_>| {
        for time in [3e-4, 1e-4, 3e-4, stop.next_down(), stop, 2.0, f64::INFINITY] {
            io.wake_at(time);
        }
    });
    let result = bench
        .run(stop, DeviceModels::new().with("mcu", &mut mcu), |io| {
            for time in [-1.0, 0.0, 2e-4, stop.next_down(), f64::NAN, f64::INFINITY] {
                io.wake_at(time);
            }
        })
        .unwrap();
    assert_eq!(result.times(), [0.0, 1e-4, 2e-4, 3e-4, stop]);
}

/// Counts its points, one every microsecond.
struct Counter(u32);

impl DeviceModel for Counter {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.0 += 1;
        io.wake_at(io.time() + 1e-6);
    }
}

/// Runs a [`Counter`], shared with the condition, until it has counted `points` or to 10 us.
fn count_until(points: u32) -> Result<BenchResult, SimulationError> {
    let counter = Rc::new(RefCell::new(Counter(0)));
    let mut model = counter.clone();
    let models = DeviceModels::new().with("mcu", &mut model);
    let bench = DeviceBench::new([CosimDevice::new("mcu").output("out", output())]);
    let result = bench.run_until(10e-6, models, |_| {}, || counter.borrow().0 == points);
    // Not called again after the end.
    assert!(counter.borrow().0 <= points);
    result
}

/// A run ends at the point where its condition is true, the one at the limit included.
#[test]
fn test_run_until() {
    let result = count_until(4).unwrap();
    assert_eq!(result.times().len(), 4);
    assert!((result.times()[3] - 3e-6).abs() < 1e-15);
    assert_eq!(result.signal("mcu", "out").value_at(2e-6), Some(0.0));

    let result = count_until(11).unwrap();
    assert_eq!(result.times().last(), Some(&10e-6));
    assert_eq!(count_until(1).unwrap().times(), [0.0]);
}

/// A condition that is not true by the limit is an error, not a run that passes.
#[test]
fn test_run_until_limit() {
    let error = reason(count_until(12));
    assert!(
        error.starts_with("the run was not done by its limit of 1e-5 s"),
        "{error}"
    );
}

/// The warnings of the models are in the result as in that of ngspice, and each run starts over.
#[test]
fn test_warnings() {
    let bench = DeviceBench::new(["mcu", "dac"].map(CosimDevice::new));
    fn models(warner: &mut Warner) -> DeviceModels<'_> {
        DeviceModels::new().with_peers("mcu", &["dac"], warner)
    }
    for _ in 0..2 {
        let result = bench.run(1e-6, models(&mut Warner), |_| {}).unwrap();
        assert_eq!(result.warnings(), WARNINGS);
        assert_eq!(
            result.deny_warnings().unwrap_err().to_string(),
            format!(
                "the run gave warnings, which are denied here:\n  {}",
                WARNINGS.join("\n  ")
            )
        );
    }
    let error = reason(bench.run_until(1e-6, models(&mut Warner), |_| {}, || false));
    let end = format!("\nwarnings of the models:\n  {}", WARNINGS.join("\n  "));
    assert!(
        error.starts_with("the run was not done by its limit") && error.ends_with(&end),
        "{error}"
    );
    let error = reason(
        bench
            .with_max_points(2)
            .run(1e-6, models(&mut Warner), |_| {}),
    );
    assert!(
        error.starts_with("the run has 2 time points") && error.ends_with(&end),
        "{error}"
    );

    let mut counter = Counter(0);
    let models = DeviceModels::new().with("mcu", &mut counter);
    let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    let result = bench.run(1e-6, models, |_| {}).unwrap();
    assert_eq!(result.warnings(), [""; 0]);
    assert!(result.deny_warnings().is_ok());
}

/// Messages that differ at every point are kept up to a number.
#[test]
fn test_many_warnings() {
    let mut mcu = Model(|io: &mut DeviceIo<'_>| {
        io.warn("the same");
        let time = io.time();
        io.warn(format!("now it is {time:e}"));
        io.wake_at(time + 1e-6);
    });
    let models = DeviceModels::new().with("mcu", &mut mcu);
    let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    let result = bench.run(29.5e-6, models, |_| {}).unwrap();
    assert_eq!(result.times().len(), 31);
    let warnings = result.warnings();
    assert_eq!(warnings.len(), 21, "{warnings:?}");
    assert!(warnings[19].contains("now it is 1.8"), "{warnings:?}");
    assert_eq!(
        warnings[20],
        "the device \"mcu\" gave other warnings 12 more times: only the first 20 different ones \
         are kept"
    );
}

#[test]
#[should_panic(expected = "the run ended at its first point")]
fn test_signal_of_one_point() {
    let _ = count_until(1).unwrap().signal("mcu", "out");
}

#[test]
#[should_panic(expected = "the time limit of a run must be finite and positive: inf")]
fn test_time_limit() {
    let _ = DeviceBench::new([]).run_until(f64::INFINITY, DeviceModels::new(), |_| {}, || true);
}

/// A shared model borrowed when the run calls it is a panic, which tells to end the borrow.
#[test]
#[should_panic(
    expected = "a shared model (`Rc<RefCell<_>>`) is borrowed while the run calls it at \
                           0e0 s: end the borrow before the next `.await`"
)]
fn test_shared_model_borrowed() {
    let counter = Rc::new(RefCell::new(Counter(0)));
    let mut model = counter.clone();
    let models = DeviceModels::new().with("mcu", &mut model);
    let _held = counter.borrow();
    let _ = DeviceBench::new([CosimDevice::new("mcu")]).run(1e-6, models, |_| {});
}

/// A function can add a model of its own to the models it is given.
#[test]
fn test_models_with_a_shorter_borrow() {
    fn run_with_echo(models: DeviceModels<'_>) -> usize {
        let mut echo = Echo::default();
        let models = models.with("echo", &mut echo);
        DeviceBench::new([
            CosimDevice::new("clk").output("out", output()),
            gate("echo"),
        ])
        .connect(("clk", "out"), ("echo", "in"))
        .run(6e-6, models, |_| {})
        .unwrap();
        echo.edges.len()
    }
    let mut clock = Clock::new();
    assert_eq!(
        run_with_echo(DeviceModels::new().with("clk", &mut clock)),
        5
    );
}

#[test]
#[should_panic(expected = "the bench has the device \"a\" more than once")]
fn test_device_twice() {
    let _ = DeviceBench::new([gate("a"), gate("b"), gate("a")]);
}

#[test]
#[should_panic(expected = "the bench has no device \"c\" (devices: [\"a\", \"b\"])")]
fn test_unknown_device() {
    let _ = DeviceBench::new([gate("a"), gate("b")]).connect(("a", "out"), ("c", "in"));
}

#[test]
#[should_panic(expected = "the device \"b\" has no pin \"clk\"")]
fn test_unknown_pin() {
    let _ = DeviceBench::new([gate("a"), gate("b")]).connect(("a", "out"), ("b", "clk"));
}

fn panel(name: &str) -> CosimDevice {
    CosimDevice::new(name).control("v", ControlCharacteristics::new(1e-6))
}

#[test]
#[should_panic(expected = "connects two controls")]
fn test_connected_controls() {
    let _ = DeviceBench::new([panel("a"), gate("g"), panel("b")])
        .connect(("a", "v"), ("g", "in"))
        .connect(("b", "v"), ("g", "in"));
}

#[test]
#[should_panic(
    expected = "the voltage of the pin \"in\" of the device \"g\" is that of the \
                           control (\"a\", \"v\")"
)]
fn test_set_voltage_of_control() {
    let (mut a, mut g) = (idle(), idle());
    let models = DeviceModels::new().with("a", &mut a).with("g", &mut g);
    let _ = DeviceBench::new([panel("a"), gate("g")])
        .connect(("a", "v"), ("g", "in"))
        .run(1e-6, models, |io| io.set_voltage("g", "in", 1.0));
}

#[test]
#[should_panic(expected = "the stop time of a run must be finite and positive: 0")]
fn test_stop_time() {
    let _ = DeviceBench::new([]).run(0.0, DeviceModels::new(), |_| {});
}
