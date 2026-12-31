//! Power modes of a firmware ([`Board::power_modes`]).

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource,
        analysis::Tran,
        cosim::{BenchResult, DeviceBench, DeviceModels, DevicePins, SupplyCharacteristics},
    },
};
use cuprite_wire_embedded_hal::{AsyncFirmware, Board, Delay, Firmware, PowerModes};
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use embedded_hal_async::delay::DelayNs;

#[derive(DevicePins)]
struct Mcu {
    vdd: SupplyCharacteristics,
}

fn mcu() -> Mcu {
    Mcu {
        vdd: SupplyCharacteristics::new(1e-6),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Run,
    Sleep,
    DeepSleep,
}

fn amps(mode: Mode) -> f64 {
    match mode {
        Mode::Run => 20e-3,
        Mode::Sleep => 1e-3,
        Mode::DeepSleep => 10e-6,
    }
}

fn modes(board: &Board) -> PowerModes<Mode> {
    board.power_modes(Mcu::VDD, Mode::Run, amps)
}

fn bench() -> DeviceBench {
    DeviceBench::new([mcu().device("mcu").into()])
}

/// Runs the firmware `make_task` makes for `stop` seconds without a circuit.
fn run<F: Future<Output = ()>>(
    board: &Board,
    stop: f64,
    make_task: impl FnMut() -> F,
) -> BenchResult {
    let mut firmware = AsyncFirmware::new(board, make_task);
    let models = DeviceModels::new().with("mcu", &mut firmware);
    bench()
        .run(stop, models, |io| io.set_voltage("mcu", Mcu::VDD, 3.0))
        .unwrap()
}

/// Asserts the modes entered, with the times in milliseconds.
#[track_caller]
fn assert_log(power: &PowerModes<Mode>, expected: &[(f64, Mode)]) {
    let log = power.log();
    let same = log.entries().len() == expected.len()
        && log
            .entries()
            .iter()
            .zip(expected)
            .all(|(a, b)| (a.0 - b.0 * 1e-3).abs() < 1e-9 && a.1 == b.1);
    assert!(same, "{log:?} is not {expected:?}");
}

/// 10 ms awake and 90 ms asleep.
async fn duty_cycle(power: PowerModes<Mode>, mut delay: Delay) {
    loop {
        delay.delay_ms(10).await;
        power.during(Mode::DeepSleep, delay.delay_ms(90)).await;
    }
}

/// The average current of the battery in a circuit is that of the modes, in each of two analyses
/// (power-ons), and the log is that of the last one.
#[test]
fn test_average_in_a_circuit() {
    let mut c = CircuitBuilder::new();
    let battery = c.instantiate_part(IndependentSource::voltage(3.0));
    let meter = c.instantiate_part(Ammeter);
    let series = c.instantiate_part(Resistor0603::new("1"));
    let decoupling = c.instantiate_part(Capacitor0603::new("1u"));
    let mcu = c.instantiate_part(mcu().device("mcu"));
    c.connect(battery.p, meter.p);
    c.connect(meter.n, series.p1);
    c.connect(series.p2, mcu.vdd);
    c.connect(mcu.vdd, decoupling.p1);
    for node in [battery.n, decoupling.p2, mcu.gnd] {
        c.label(node, NetLabel::global("GND"));
    }
    let deck = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    let deck = deck.deck();
    let current = deck.current(&meter).unwrap();
    let trans = [0.2, 0.15].map(|stop| Tran::new(1e-3, stop).probe(&current));
    let deck = deck.analysis(&trans[0]).analysis(&trans[1]);

    let board = Board::new();
    let (power, delay) = (modes(&board), board.delay());
    let mut firmware = AsyncFirmware::new(&board, || duty_cycle(power.clone(), delay.clone()));
    let sim = deck
        .run_with(DeviceModels::new().with("mcu", &mut firmware))
        .unwrap();
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());
    for tran in &trans {
        let signal = sim.result(tran).unwrap().signal(&current).unwrap();
        let average = signal.window(0.0..0.1).unwrap().average();
        let expected = 0.1 * 20e-3 + 0.9 * 10e-6;
        assert!((average / expected - 1.0).abs() < 2e-3, "{average:e}");
        let asleep = signal.window(0.05..0.09).unwrap().average();
        assert!((asleep / 10e-6 - 1.0).abs() < 2e-3, "{asleep:e}");
    }
    let (run, sleep) = (Mode::Run, Mode::DeepSleep);
    assert_log(
        &power,
        &[(0.0, run), (10.0, sleep), (100.0, run), (110.0, sleep)],
    );
    let log = power.log();
    assert!((log.time_in(&Mode::Run) - 20e-3).abs() < 1e-9);
    assert!((log.time_in(&Mode::DeepSleep) - 130e-3).abs() < 1e-9);
    assert_eq!(log.time_in(&Mode::Sleep), 0.0);
}

/// The currents of several loads on a pin add up.
#[test]
fn test_loads_add_up() {
    let board = Board::new();
    let (cpu, delay) = (modes(&board), board.delay());
    let radio = board.power_modes("vdd", false, |on| if on { 0.1 } else { 0.0 });
    let result = run(&board, 4e-3, || {
        let (cpu, radio) = (cpu.clone(), radio.clone());
        let (mut a, mut b) = (delay.clone(), delay.clone());
        async move {
            let sleep = async {
                a.delay_ms(1).await;
                cpu.enter(Mode::DeepSleep);
            };
            let send = async {
                b.delay_ms(2).await;
                radio.during(true, b.delay_ms(1)).await;
            };
            join(sleep, send).await;
        }
    });
    assert_eq!(result.warnings(), [] as [String; 0]);
    let current = result.supply_current("mcu", Mcu::VDD);
    for (time, expected) in [(0.5, 20e-3), (1.5, 10e-6), (2.5, 0.10001), (3.5, 10e-6)] {
        let amps = current.value_at(time * 1e-3).unwrap();
        assert!((amps - expected).abs() < 1e-9, "{amps} at {time} ms");
    }
    assert_eq!((cpu.mode(), radio.mode()), (Mode::DeepSleep, false));
}

/// `during` goes back to the mode before it, nested, cancelled, and with an `enter` in it.
#[test]
fn test_during_goes_back() {
    let board = Board::new();
    let (power, delay) = (modes(&board), board.delay());
    let result = run(&board, 10e-3, || {
        let (power, mut delay, mut timeout) = (power.clone(), delay.clone(), delay.clone());
        async move {
            delay.delay_ms(1).await;
            let nested = async {
                delay.delay_ms(1).await;
                power.during(Mode::DeepSleep, delay.delay_ms(1)).await;
            };
            // Both end at 3 ms: `Sleep` has had its time before.
            power.during(Mode::Sleep, nested).await;
            delay.delay_ms(1).await;
            let sleep = power.during(Mode::DeepSleep, std::future::pending::<()>());
            let ended = select(sleep, timeout.delay_ms(1)).await;
            assert!(matches!(ended, Either::Second(())));
            assert_eq!(power.mode(), Mode::Run);
            delay.delay_ms(1).await;
            let changed = async {
                delay.delay_ms(1).await;
                power.enter(Mode::DeepSleep);
                delay.delay_ms(1).await;
            };
            power.during(Mode::Sleep, changed).await;
        }
    });
    assert_eq!(result.warnings(), [] as [String; 0]);
    assert_log(
        &power,
        &[
            (0.0, Mode::Run),
            (1.0, Mode::Sleep),
            (2.0, Mode::DeepSleep),
            (3.0, Mode::Sleep),
            (3.0, Mode::Run),
            (4.0, Mode::DeepSleep),
            (5.0, Mode::Run),
            (6.0, Mode::Sleep),
            (7.0, Mode::DeepSleep),
            (8.0, Mode::Run),
        ],
    );
}

/// Code between two sleeps that takes no time adds nothing to the charge: a warning, also if the mode
/// had its time before, unless it is allowed.
#[test]
fn test_instant_mode() {
    for allowed in [false, true] {
        let board = Board::new();
        let (power, delay) = (modes(&board), board.delay());
        if allowed {
            power.allow_instant_modes();
        }
        let result = run(&board, 5e-3, || {
            let (power, mut delay) = (power.clone(), delay.clone());
            async move {
                delay.delay_ms(1).await;
                loop {
                    power.during(Mode::DeepSleep, delay.delay_ms(1)).await;
                }
            }
        });
        let warnings = result.warnings();
        assert_eq!(warnings.len(), usize::from(!allowed), "{warnings:?}");
        for warning in warnings {
            assert!(
                warning.contains("the power mode Run was left at the time it was entered"),
                "{warning}"
            );
        }
    }
}

/// Two tasks with one `PowerModes`: the mode started last counts, and none is left behind.
#[test]
fn test_overlapping_tasks() {
    let board = Board::new();
    let (power, delay) = (modes(&board), board.delay());
    let result = run(&board, 6e-3, || {
        let (power, mut a, mut b) = (power.clone(), delay.clone(), delay.clone());
        async move {
            let first = async {
                a.delay_ms(1).await;
                power.during(Mode::Sleep, a.delay_ms(2)).await;
            };
            let second = async {
                b.delay_ms(2).await;
                power.during(Mode::DeepSleep, b.delay_ms(2)).await;
            };
            join(first, second).await;
        }
    });
    let warnings = result.warnings();
    assert!(
        warnings.len() == 1 && warnings[0].contains("a `Board::power_modes` each"),
        "{warnings:?}"
    );
    assert_log(
        &power,
        &[
            (0.0, Mode::Run),
            (1.0, Mode::Sleep),
            (2.0, Mode::DeepSleep),
            (4.0, Mode::Run),
        ],
    );
}

/// A firmware dropped in a sleep leaves the log and the mode as they were at the end of the run, and
/// the next power-on starts in the initial mode.
#[test]
fn test_power_on() {
    let board = Board::new();
    let (power, delay) = (modes(&board), board.delay());
    for _ in 0..2 {
        let result = run(&board, 50e-3, || duty_cycle(power.clone(), delay.clone()));
        assert_eq!(result.warnings(), [] as [String; 0]);
        assert_eq!(power.mode(), Mode::DeepSleep);
        assert_log(&power, &[(0.0, Mode::Run), (10.0, Mode::DeepSleep)]);
        let current = result.supply_current("mcu", Mcu::VDD);
        assert!((current.value_at(5e-3).unwrap() - 20e-3).abs() < 1e-9);
    }
}

/// Runs a periodic firmware of one step that does nothing.
fn run_idle(board: &Board) {
    let mut firmware = Firmware::new(board, 1.0, || (), |()| {});
    let models = DeviceModels::new().with("mcu", &mut firmware);
    let drive = |io: &mut cuprite_wire::spice::cosim::BenchIo<'_>| {
        io.set_voltage("mcu", Mcu::VDD, 3.0);
    };
    bench().run(1e-3, models, drive).unwrap();
}

/// The log is empty before the run, and the initial mode is in it without a change.
#[test]
fn test_initial_mode() {
    let board = Board::new();
    let power = modes(&board);
    assert!(power.log().entries().is_empty());
    run_idle(&board);
    assert_log(&power, &[(0.0, Mode::Run)]);
    assert!((power.log().time_in(&Mode::Run) - 1e-3).abs() < 1e-12);
}

#[test]
#[should_panic(expected = "the power mode Sleep was entered before the run")]
fn test_enter_before_the_run() {
    modes(&Board::new()).enter(Mode::Sleep);
}

#[test]
#[should_panic(expected = "the current of the power mode Run must be finite and not negative: -1")]
fn test_negative_current() {
    Board::new().power_modes(Mcu::VDD, Mode::Run, |_| -1.0);
}

/// The charge of each mode is that of the current into the supply pin; that of the battery behind a
/// capacitor gives a warning, and one of another time is an error.
#[test]
fn test_charge_by_mode() {
    let mut c = CircuitBuilder::new();
    let battery = c.instantiate_part(IndependentSource::voltage(3.0));
    let esr = c.instantiate_part(Resistor0603::new("50"));
    let cap = c.instantiate_part(Capacitor0603::new("1m"));
    let meter = c.instantiate_part(Ammeter);
    let mcu = c.instantiate_part(mcu().device("mcu"));
    c.connect(battery.p, esr.p1);
    c.connect(esr.p2, cap.p1);
    c.connect(esr.p2, meter.p);
    c.connect(meter.n, mcu.vdd);
    c.label(battery.n, NetLabel::global("GND"));
    c.label(cap.p2, NetLabel::global("GND"));
    c.label(mcu.gnd, NetLabel::global("GND"));
    let deck = c
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck();
    let (pin, from_battery) = (
        deck.current(&meter).unwrap(),
        deck.current(&battery).unwrap(),
    );
    let tran = Tran::new(1e-3, 0.2).probes([pin.clone(), from_battery.clone()]);
    let board = Board::new();
    let power = modes(&board);
    let delay = board.delay();
    let mut firmware = AsyncFirmware::new(&board, || duty_cycle(power.clone(), delay.clone()));
    let models = DeviceModels::new().with("mcu", &mut firmware);
    let sim = deck.analysis(&tran).run_with(models).unwrap();
    let result = sim.result(&tran).unwrap();
    let (pin, from_battery) = (
        result.signal(&pin).unwrap(),
        result.signal(&from_battery).unwrap(),
    );

    let log = power.log();
    let charges = log.charge_by_mode(&pin).unwrap();
    let close = |a: f64, b: f64| (a / b - 1.0).abs() < 5e-3;
    let run = charges.get(&Mode::Run).unwrap();
    assert!(
        close(run.time, 20e-3) && close(run.charge, 400e-6),
        "{charges}"
    );
    let sleep = charges.get(&Mode::DeepSleep).unwrap();
    // The two falls of the current, 1 us each, are in the sleep.
    assert!(close(sleep.charge, 1.8e-6 + 20e-9), "{charges}");
    assert!(close(charges.total(), pin.integral()), "{charges}");
    assert!(charges.get(&Mode::Sleep).is_none());
    assert!(charges.warnings().is_empty(), "{charges}");

    // Only the time in the window counts.
    let part = log
        .charge_by_mode(&pin.window(5e-3..50e-3).unwrap())
        .unwrap();
    assert!(
        close(part.get(&Mode::Run).unwrap().charge, 100e-6),
        "{part}"
    );

    let delivered = cuprite_wire::spice::measure::Signal::new(
        from_battery.scale().to_vec(),
        from_battery.values().iter().map(|amps| -amps).collect(),
    )
    .unwrap();
    for wrong in [&delivered, &from_battery] {
        let warnings = log.charge_by_mode(wrong).unwrap().warnings();
        assert!(
            warnings.iter().any(|w| w.contains("mode Run")),
            "{warnings:?}"
        );
    }

    let later = cuprite_wire::spice::measure::Signal::new(vec![1.0, 2.0], vec![0.0, 0.0]).unwrap();
    let error = log.charge_by_mode(&later).unwrap_err().to_string();
    assert!(error.contains("no time in common"), "{error}");
}
