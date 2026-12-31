//! Firmware that blocks, on a stack of its own (`Board::blocking`).

use std::{
    cell::{Cell, RefCell},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

use cuprite_wire::spice::{
    SimulationError,
    cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModels, SupplyCharacteristics},
    digital::{InputCharacteristics, OutputCharacteristics},
};
use cuprite_wire_embedded_hal::{AsyncFirmware, Blocking, Board, I2cChip, SpiChip};
use embassy_futures::join::join;
use embedded_hal::{
    delay::DelayNs,
    digital::{InputPin, StatefulOutputPin},
    i2c::{self, ErrorKind, I2c},
    spi::{Operation, SpiDevice},
};
use embedded_hal_async::{delay::DelayNs as _, digital::Wait};

/// The MCU (input `in`, output `led`) and the devices of the chips on `board`.
fn bench(board: &Board) -> DeviceBench {
    let mcu = CosimDevice::new("mcu")
        .input("in", InputCharacteristics::cmos(3.3))
        .output("led", OutputCharacteristics::cmos(3.3));
    let chips = board.peer_devices();
    let chips = chips.iter().map(|chip| CosimDevice::new(chip));
    DeviceBench::new(std::iter::once(mcu).chain(chips))
}

/// Runs `task` on [`bench`] with `in` high from 2 ms on.
fn run<R: 'static>(
    board: &Board,
    limit: f64,
    task: impl FnOnce(&Blocking<'_>) -> R + 'static,
) -> Result<R, SimulationError> {
    let drive = |io: &mut cuprite_wire::spice::cosim::BenchIo<'_>| {
        io.wake_at(2e-3);
        io.set_voltage("mcu", "in", if io.time() >= 2e-3 { 3.3 } else { 0.0 });
    };
    let models = DeviceModels::new();
    let task = board.blocking(task);
    let (value, _) = board.block_on(&bench(board), "mcu", limit, models, drive, task)?;
    Ok(value)
}

/// Asserts that `time` is `expected`, or up to 10 ns after it.
#[track_caller]
fn assert_time(time: f64, expected: f64) {
    assert!(
        time > expected - 1e-12 && time < expected + 10e-9,
        "{time} is not {expected}"
    );
}

/// A chip logging the time and the first byte written of each transaction, and answering 42.
#[derive(Clone, Default)]
struct Logger(Rc<RefCell<Vec<(f64, u8)>>>);

impl Logger {
    fn log(&self, io: &DeviceIo<'_>, word: u8) {
        self.0.borrow_mut().push((io.time(), word));
    }
}

impl SpiChip for Logger {
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        match operations {
            [Operation::Write([word, ..])] => self.log(io, *word),
            [Operation::Read(words)] => words.fill(42),
            _ => panic!("{operations:?}"),
        }
    }
}

impl I2cChip for Logger {
    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [i2c::Operation<'_>],
    ) -> Result<(), ErrorKind> {
        match operations {
            [i2c::Operation::Write([word, ..])] => self.log(io, *word),
            _ => panic!("{operations:?}"),
        }
        Ok(())
    }
}

/// A driver written for the blocking traits, which waits in its initialization and measurements.
struct Driver<S, D> {
    spi: S,
    delay: D,
}

impl<S: SpiDevice, D: DelayNs> Driver<S, D> {
    fn new(mut spi: S, mut delay: D) -> Result<Self, S::Error> {
        spi.write(&[1])?;
        delay.delay_ms(10);
        spi.write(&[2])?;
        Ok(Driver { spi, delay })
    }

    fn measure(&mut self) -> Result<u8, S::Error> {
        self.spi.write(&[3])?;
        self.delay.delay_us(500);
        let mut data = [0];
        self.spi.read(&mut data)?;
        Ok(data[0])
    }
}

/// The delays and the transactions of a driver take their time (1 us a byte).
#[test]
fn test_blocking_driver() {
    let (board, logger) = (Board::new(), Logger::default());
    let spi = board.spi_device("chip", 8e6, logger.clone());
    let clock = board.clone();
    let (value, end) = run(&board, 1.0, move |blocking| {
        let mut driver = Driver::new(spi, blocking.delay()).unwrap();
        (driver.measure().unwrap(), clock.time())
    })
    .unwrap();
    assert_eq!(value, 42);
    assert_time(end, 10.504e-3);
    let expected = [(1e-6, 1), (10.002e-3, 2), (10.003e-3, 3)];
    let log = logger.0.borrow();
    assert_eq!(log.len(), expected.len());
    for (&(time, word), (expected_time, expected_word)) in log.iter().zip(expected) {
        assert_eq!(word, expected_word);
        assert_time(time, expected_time);
    }
}

/// An I2C transaction takes its time too (2 bytes of 9 bits), also to an address without a chip.
#[test]
fn test_blocking_i2c() {
    let (board, logger) = (Board::new(), Logger::default());
    let mut bus = board.i2c_bus(100e3).with_chip("chip", 0x48, logger.clone());
    let clock = board.clone();
    let end = run(&board, 1.0, move |_| {
        bus.write(0x48, &[7]).unwrap();
        bus.write(0x49, &[8]).unwrap_err();
        clock.time()
    })
    .unwrap();
    assert_time(end, 360e-6);
    let log = logger.0.borrow();
    assert_eq!(log.len(), 1);
    assert_time(log[0].0, 180e-6);
}

/// A loop looking at a pin at every point, and an async wait, see the edge at 2 ms.
#[test]
fn test_waits_for_a_pin() {
    let board = Board::new();
    let mut input = board.input_pin("in");
    let clock = board.clone();
    let mut polled = input.clone();
    let time = run(&board, 1.0, move |blocking| {
        while polled.is_low().unwrap() {
            blocking.next_point();
        }
        clock.time()
    });
    assert_time(time.unwrap(), 2e-3);
    let clock = board.clone();
    let time = run(&board, 1.0, move |blocking| {
        blocking.wait(input.wait_for_rising_edge()).unwrap();
        clock.time()
    });
    assert_time(time.unwrap(), 2e-3);
}

/// Counts its drops.
struct CountDrops(Rc<Cell<u32>>);

impl Drop for CountDrops {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

/// Runs a firmware that never returns, joined with a timer interrupt every 100 us, for three
/// power-ons of 10.05 ms; returns the interrupts and the drops of the stack.
fn run_endless(leaked: bool) -> (u32, u32) {
    let (board, drops) = (Board::new(), Rc::new(Cell::new(0)));
    let (led, timer, ticks) = (
        board.output_pin("led"),
        board.delay(),
        Rc::new(Cell::new(0)),
    );
    let mut firmware = AsyncFirmware::new(&board, || {
        let (mut led, count) = (led.clone(), CountDrops(drops.clone()));
        let (mut timer, ticks) = (timer.clone(), ticks.clone());
        let main = board.blocking(move |blocking| {
            let _count = count;
            loop {
                led.toggle().unwrap();
                blocking.delay().delay_ms(1);
            }
        });
        let main = if leaked { main.leaked() } else { main };
        let interrupts = async move {
            loop {
                timer.delay_us(100).await;
                ticks.set(ticks.get() + 1);
            }
        };
        async {
            let _: ((), ()) = join(main, interrupts).await;
        }
    });
    for _ in 0..3 {
        let models = DeviceModels::new().with("mcu", &mut firmware);
        let bench = DeviceBench::new([
            CosimDevice::new("mcu").output("led", OutputCharacteristics::cmos(3.3))
        ]);
        let result = bench.run(10.05e-3, models, |_| {}).unwrap();
        let led = result.signal("mcu", "led");
        assert_eq!(led.value_at(0.5e-3), Some(3.3));
        assert_eq!(led.value_at(1.5e-3), Some(0.0));
    }
    drop(firmware);
    (ticks.get(), drops.get())
}

/// A `main` that never returns starts again at each power-on, and its stack is unwound; the
/// interrupts run while it waits.
#[test]
fn test_endless_main() {
    assert_eq!(run_endless(false), (300, 3));
}

/// A leaked stack is not unwound.
#[test]
fn test_leaked() {
    assert_eq!(run_endless(true), (300, 0));
}

/// A task not started, or completed, is dropped as any value, also if it would be leaked.
#[test]
fn test_leaked_but_not_suspended() {
    let (board, drops) = (Board::new(), Rc::new(Cell::new(0)));
    let count = CountDrops(drops.clone());
    drop(board.blocking(move |_| drop(count)).leaked());
    assert_eq!(drops.get(), 1);
    let count = CountDrops(drops.clone());
    let task = board.blocking(move |_| drop(count)).leaked();
    let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    let models = DeviceModels::new();
    board
        .block_on(&bench, "mcu", 1.0, models, |_| {}, task)
        .unwrap();
    assert_eq!(drops.get(), 2);
}

/// A failed check in the task fails the test with its message.
#[test]
fn test_panic() {
    let (board, drops) = (Board::new(), Rc::new(Cell::new(0)));
    let count = CountDrops(drops.clone());
    let failed = catch_unwind(AssertUnwindSafe(|| {
        run(&board, 1.0, move |blocking| {
            let _count = count;
            blocking.delay().delay_ms(1);
            panic!("the check failed");
        })
    }));
    let Err(panic) = failed.map(|_: Result<(), _>| ()) else {
        panic!("the panic was lost");
    };
    assert_eq!(
        panic.downcast_ref::<&str>().copied(),
        Some("the check failed")
    );
    assert_eq!(drops.get(), 1);
}

/// A driver that turns its chips off when it is dropped, and waits for them.
struct TurnsOff<S, B, D: DelayNs>
where
    S: SpiDevice,
    B: I2c,
{
    spi: S,
    i2c: B,
    delay: D,
    acknowledged: Rc<Cell<Option<bool>>>,
}

impl<S: SpiDevice, B: I2c, D: DelayNs> Drop for TurnsOff<S, B, D> {
    fn drop(&mut self) {
        self.spi.write(&[0]).unwrap();
        let answer = self.i2c.write(0x48, &[0]);
        self.acknowledged.set(Some(answer.is_ok()));
        self.delay.delay_ms(1);
    }
}

/// A task that is not done by the limit is an error, and what its destructors do then has no
/// effect: neither a panic (which would abort the process) nor a transaction after the power loss.
#[test]
fn test_destructors_of_an_unfinished_task() {
    let (board, logger) = (Board::new(), Logger::default());
    let spi = board.spi_device("chip", 8e6, logger.clone());
    let i2c = board.i2c_bus(100e3).with_chip("chip", 0x48, logger.clone());
    let acknowledged = Rc::new(Cell::new(None));
    let answer = acknowledged.clone();
    let result = run(&board, 5e-3, move |blocking| {
        let _driver = TurnsOff {
            spi,
            i2c,
            delay: blocking.delay(),
            acknowledged: answer,
        };
        loop {
            blocking.delay().delay_ms(1);
        }
    });
    let result: Result<(), _> = result;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("not done by its limit"), "{error}");
    assert_eq!(acknowledged.get(), Some(false));
    assert!(logger.0.borrow().is_empty());
}

/// Two blocking tasks wait independently, and a blocking transaction in an async task joined with
/// them takes no time, as without them.
#[test]
fn test_joined_tasks() {
    let (board, logger) = (Board::new(), Logger::default());
    let spi = board.spi_device("chip", 8e6, logger.clone());
    let task = |word: u8, ms: u32| {
        let mut spi = spi.clone();
        board.blocking(move |blocking| {
            for _ in 0..2 {
                blocking.delay().delay_ms(ms);
                spi.write(&[word]).unwrap();
            }
        })
    };
    let (mut timer, mut direct) = (board.delay(), spi.clone());
    let other = async move {
        timer.delay_us(2500).await;
        SpiDevice::write(&mut direct, &[3]).unwrap();
    };
    let all = join(join(task(1, 2), task(2, 3)), other);
    let bench = DeviceBench::new([CosimDevice::new("mcu"), CosimDevice::new("chip")]);
    let models = DeviceModels::new();
    board
        .block_on(&bench, "mcu", 1.0, models, |_| {}, all)
        .unwrap();
    let log = logger.0.borrow();
    let words: Vec<u8> = log.iter().map(|&(_, word)| word).collect();
    assert_eq!(words, [1, 3, 2, 1, 2]);
    for (&(time, _), expected) in log
        .iter()
        .zip([2.001e-3, 2.5e-3, 3.001e-3, 4.002e-3, 6.002e-3])
    {
        assert_time(time, expected);
    }
}

/// A blocking firmware sleeps in a power mode by waiting for `during`; the stack unwound at the end of
/// the run does not change the log.
#[test]
fn test_power_mode() {
    let board = Board::new();
    let power = board.power_modes("vdd", "run", |mode| if mode == "run" { 1e-2 } else { 1e-5 });
    let (modes, delay) = (power.clone(), board.delay());
    let mut firmware = AsyncFirmware::new(&board, || {
        let (modes, mut sleep) = (modes.clone(), delay.clone());
        board.blocking(move |blocking| {
            loop {
                blocking.delay().delay_ms(1);
                blocking.wait(modes.during("sleep", sleep.delay_ms(3)));
            }
        })
    });
    let mcu = CosimDevice::new("mcu").supply("vdd", SupplyCharacteristics::new(1e-6));
    let models = DeviceModels::new().with("mcu", &mut firmware);
    let result = DeviceBench::new([mcu])
        .run(7e-3, models, |io| io.set_voltage("mcu", "vdd", 3.0))
        .unwrap();
    drop(firmware);
    assert_eq!(result.warnings(), [] as [String; 0]);
    let log = power.log();
    assert_eq!(log.entries().len(), 4, "{log:?}");
    assert!((log.time_in(&"run") - 2e-3).abs() < 1e-9, "{log:?}");
    assert!((log.time_in(&"sleep") - 5e-3).abs() < 1e-9, "{log:?}");
}
