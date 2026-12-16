//! Tasks joined into one firmware that wake each other, and the pins of a chip read just after a
//! transaction with it.

use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    pin::pin,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        analysis::Tran,
        cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModels},
        digital::{InputCharacteristics, Level, OutputCharacteristics, Pull},
    },
};
use cuprite_wire_embedded_hal::{
    AsyncFirmware, Board, Delay, I2cChip, InputPinHandle, SpiChip, SpiDeviceHandle,
};
use embassy_futures::{
    join::join,
    select::{Either, select},
    yield_now,
};
use embedded_hal::{
    digital::InputPin,
    i2c::{self, ErrorKind},
    spi::Operation,
};
use embedded_hal_async::{delay::DelayNs, digital::Wait, i2c::I2c, spi::SpiDevice};

/// Runs `future` as the firmware of `mcu` on `bench`, for at most 1 s, with the time of each point in
/// `now`.
fn block_on<T>(
    bench: &DeviceBench,
    board: &Board,
    now: &Cell<f64>,
    future: impl Future<Output = T>,
) -> T {
    let drive = |io: &mut cuprite_wire::spice::cosim::BenchIo<'_>| now.set(io.time());
    board
        .block_on(bench, "mcu", 1.0, DeviceModels::new(), drive, future)
        .unwrap()
        .0
}

/// A bench of a device without pins.
fn mcu_bench() -> DeviceBench {
    DeviceBench::new([CosimDevice::new("mcu")])
}

#[track_caller]
fn assert_time(time: f64, expected: f64) {
    assert!(
        (time - expected).abs() < 1e-12,
        "{time:e} is not {expected:e}"
    );
}

/// A signal between two tasks, as `embassy_sync` has.
#[derive(Default)]
struct Signal {
    set: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Signal {
    fn signal(&self) {
        self.set.set(true);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    async fn wait(&self) {
        poll_fn(|context| {
            if self.set.replace(false) {
                return Poll::Ready(());
            }
            *self.waker.borrow_mut() = Some(context.waker().clone());
            Poll::Pending
        })
        .await;
    }
}

/// A signal reaches a task at the time it is given, also the task polled before the one giving it,
/// for a ping-pong of several signals at one time.
#[test]
fn test_signal_between_tasks() {
    for waiting_first in [true, false] {
        let board = Board::new();
        let mut delay = board.delay();
        let now = Cell::new(0.0);
        let (ping, pong) = (Signal::default(), Signal::default());
        let mut times = Vec::new();
        let waiting = async {
            for _ in 0..10 {
                ping.wait().await;
                times.push(now.get());
                pong.signal();
            }
        };
        let giving = async {
            delay.delay_ms(1).await;
            for _ in 0..10 {
                ping.signal();
                pong.wait().await;
            }
        };
        block_on(&mcu_bench(), &board, &now, async {
            if waiting_first {
                join(waiting, giving).await;
            } else {
                join(giving, waiting).await;
            }
        });
        assert_eq!(times.len(), 10);
        times.iter().for_each(|&time| assert_time(time, 1e-3));
    }
}

/// The waker of a child of [`polled_when_woken`]: passes the wake on to the task.
struct Child {
    woken: AtomicBool,
    task: Mutex<Option<Waker>>,
}

impl Wake for Child {
    fn wake(self: Arc<Self>) {
        self.woken.store(true, Ordering::Relaxed);
        if let Some(task) = self.task.lock().unwrap().take() {
            task.wake();
        }
    }
}

/// Polls `future` only when its own waker was called, as `FuturesUnordered` polls its children.
async fn polled_when_woken<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let child = Arc::new(Child {
        woken: AtomicBool::new(true),
        task: Mutex::new(None),
    });
    poll_fn(|context| {
        *child.task.lock().unwrap() = Some(context.waker().clone());
        if !child.woken.swap(false, Ordering::Relaxed) {
            return Poll::Pending;
        }
        let waker = Waker::from(child.clone());
        future.as_mut().poll(&mut Context::from_waker(&waker))
    })
    .await
}

/// Every wait wakes its task: a delay, a transaction and a wait on an input, each in a child of a
/// combinator that polls only the children woken.
#[test]
fn test_waits_wake_their_task() {
    let bench = adc_bench(false);
    let (board, mut drdy, mut adc, mut delay) = adc_board();
    let now = Cell::new(0.0);
    let mut ends = [0.0; 3];
    let [delayed, read, ready] = &mut ends;
    block_on(&bench, &board, &now, async {
        let waits = join(
            polled_when_woken(async {
                delay.delay_us(5).await;
                *delayed = now.get();
            }),
            polled_when_woken(async {
                adc.write(&[0, 0]).await.unwrap();
                *read = now.get();
            }),
        );
        let edge = polled_when_woken(async {
            drdy.wait_for_high().await.unwrap();
            drdy.wait_for_falling_edge().await.unwrap();
            *ready = now.get();
        });
        join(waits, edge).await;
    });
    for (end, expected) in ends.into_iter().zip([5e-6, 2e-6, 10e-6 + EDGE]) {
        assert_time(end, expected);
    }
}

/// A wait given up by a `select` leaves nothing behind that would end a later one.
#[test]
fn test_dropped_wait() {
    let board = Board::new();
    let (mut short, mut long) = (board.delay(), board.delay());
    let now = Cell::new(0.0);
    block_on(&mcu_bench(), &board, &now, async {
        let first = select(long.delay_us(10), short.delay_us(3)).await;
        assert!(matches!(first, Either::Second(())));
        assert_time(now.get(), 3e-6);
        polled_when_woken(long.delay_us(20)).await;
        assert_time(now.get(), 23e-6);
    });
}

/// Runs `busy`, which waits in a busy loop for a flag, with a task that sets it after 25 us; the
/// time `busy` ends at, and the warnings of the run.
fn run_busy_loop(board: &Board) -> (f64, Vec<String>) {
    let mut delay = board.delay();
    let done = Cell::new(false);
    let busy = async {
        while !done.get() {
            yield_now().await;
        }
        board.time()
    };
    let working = async {
        for _ in 0..5 {
            delay.delay_us(5).await;
        }
        done.set(true);
    };
    let tasks = async { join(busy, working).await.0 };
    let models = DeviceModels::new();
    let (ended, result) = board
        .block_on(&mcu_bench(), "mcu", 1.0, models, |_| {}, tasks)
        .unwrap();
    (ended, result.warnings().to_vec())
}

/// A task waiting in a busy loop does not stop the others: it looks again at every point, and the
/// result says so once, unless the board allows it.
#[test]
fn test_busy_loop() {
    let board = Board::new();
    for _ in 0..2 {
        let (ended, warnings) = run_busy_loop(&board);
        assert_time(ended, 25e-6);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with(
                "the device \"mcu\" at 0e0 s: the firmware was still woken after 1000 polls"
            ) && warnings[0].contains("Board::allow_busy_loops"),
            "{warnings:?}"
        );
    }
    board.allow_busy_loops();
    let (ended, warnings) = run_busy_loop(&board);
    assert_time(ended, 25e-6);
    assert_eq!(warnings, [""; 0]);
}

/// Tasks that hand over at one time less than the limit of the polls give no warning; more are late,
/// which the result or the error of the run says.
#[test]
fn test_many_handovers() {
    let run = |handovers: u32, limit: f64| {
        let board = Board::new();
        let tasks = async {
            for _ in 0..handovers {
                yield_now().await;
            }
            board.time()
        };
        let models = DeviceModels::new();
        board.block_on(&mcu_bench(), "mcu", limit, models, |_| {}, tasks)
    };
    let (ended, result) = run(900, 1.0).unwrap();
    assert_eq!((ended, result.warnings()), (0.0, &[][..]));

    // Goes on at the only other point, that of the limit.
    let (ended, result) = run(1100, 1.0).unwrap();
    assert_eq!((ended, result.warnings().len()), (1.0, 1));

    let error = run(2100, 1.0).unwrap_err().to_string();
    assert!(
        error.contains("was not done by its limit") && error.contains("after 1000 polls"),
        "{error}"
    );
}

/// A chip that warns of every transaction.
struct Grumbler;

impl SpiChip for Grumbler {
    fn step(&mut self, _: &mut DeviceIo<'_>) {}

    fn transaction(&mut self, io: &mut DeviceIo<'_>, _: &mut [Operation<'_, u8>]) {
        io.warn("a transfer during the write cycle");
    }
}

/// The warning of a chip has the name of its device.
#[test]
fn test_chip_warning() {
    let bench = DeviceBench::new(["mcu", "chip"].map(CosimDevice::new));
    let board = Board::new();
    let mut chip = board.spi_device("chip", 8e6, Grumbler);
    let transfers = async {
        for _ in 0..2 {
            chip.write(&[0]).await.unwrap();
        }
    };
    let models = DeviceModels::new();
    let ((), result) = board
        .block_on(&bench, "mcu", 1.0, models, |_| {}, transfers)
        .unwrap();
    assert_eq!(
        result.warnings(),
        ["the device \"chip\" at 1e-6 s: a transfer during the write cycle"]
    );
}

/// The time of an edge of the outputs.
const EDGE: f64 = 2e-9;

/// An ADC with a data-ready line, low from every 10 us after `start` on until the data is read. A word other
/// than 0 in the transaction sets its DAC instead, to full scale.
#[derive(Default)]
struct Adc {
    /// The time the conversions start.
    start: f64,
    next: f64,
    open_drain: bool,
}

impl Adc {
    /// Releases the data-ready line.
    fn release(&self, io: &mut DeviceIo<'_>) {
        let level = if self.open_drain {
            Level::HiZ
        } else {
            Level::High
        };
        io.set("drdy", level);
    }

    fn run(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.release(io);
            self.next = self.start + 10e-6;
            io.wake_at(self.next);
        }
        if io.time() >= self.next - 1e-13 {
            io.set("drdy", Level::Low);
            self.next += 10e-6;
            io.wake_at(self.next);
        }
    }
}

impl SpiChip for Adc {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.run(io);
    }

    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        match operations {
            [Operation::Write([0, ..])] => self.release(io),
            _ => io.set_voltage("dac", 3.3),
        }
    }
}

impl I2cChip for Adc {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.run(io);
    }

    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        _operations: &mut [i2c::Operation<'_>],
    ) -> Result<(), ErrorKind> {
        self.release(io);
        Ok(())
    }
}

/// The devices of the microcontroller and of the ADC.
fn adc_devices(open_drain: bool) -> [CosimDevice; 2] {
    let (output, input) = (
        OutputCharacteristics::cmos(3.3),
        InputCharacteristics::cmos(3.3),
    );
    let adc = CosimDevice::new("adc").output("dac", output.clone());
    let adc = if open_drain {
        let pulled_up = input.clone().with_pull(Pull::up(3.3, 10e3));
        adc.bidirectional("drdy", output, pulled_up)
    } else {
        adc.output("drdy", output)
    };
    [CosimDevice::new("mcu").input("drdy", input), adc]
}

fn adc_bench(open_drain: bool) -> DeviceBench {
    DeviceBench::new(adc_devices(open_drain)).connect(("mcu", "drdy"), ("adc", "drdy"))
}

/// A board with the data-ready line, the ADC clocked at 8 MHz (1 us per byte) and a delay.
fn adc_board() -> (Board, InputPinHandle, SpiDeviceHandle, Delay) {
    let board = Board::new();
    let drdy = board.input_pin("drdy");
    let adc = board.spi_device("adc", 8e6, Adc::default());
    let delay = board.delay();
    (board, drdy, adc, delay)
}

/// Waits for data and reads it, 4 times, as a driver does; whether the line still read low after each.
async fn read_data(
    drdy: &mut (impl Wait + InputPin),
    delay: &mut impl DelayNs,
    mut read: impl AsyncFnMut(),
) -> Vec<bool> {
    // The line is high from the first edge on.
    delay.delay_us(1).await;
    let mut still_low = Vec::new();
    for _ in 0..4 {
        drdy.wait_for_low().await.unwrap();
        read().await;
        still_low.push(drdy.is_low().unwrap());
    }
    still_low
}

/// A line the chip releases in a transaction reads as released just after it, so that a driver
/// waiting for the line again does not read the same data twice.
#[test]
fn test_level_changed_by_transaction() {
    for open_drain in [false, true] {
        let now = Cell::new(0.0);
        let chip = || Adc {
            open_drain,
            ..Adc::default()
        };
        let bench = adc_bench(open_drain);
        let board = Board::new();
        let (mut drdy, mut delay) = (board.input_pin("drdy"), board.delay());
        let mut spi = board.spi_device("adc", 8e6, chip());
        let read = async || spi.write(&[0, 0]).await.unwrap();
        let still_low = block_on(&bench, &board, &now, read_data(&mut drdy, &mut delay, read));
        assert_eq!(still_low, [false; 4]);
        // The data is ready at 40 us, seen at the end of the edge; the transaction takes 2 us.
        assert_time(now.get(), 42e-6 + 2.0 * EDGE);

        let board = Board::new();
        let (mut drdy, mut delay) = (board.input_pin("drdy"), board.delay());
        let mut i2c = board.i2c_bus(9e6).with_chip("adc", 0x48, chip());
        let read = async || i2c.write(0x48, &[0]).await.unwrap();
        let still_low = block_on(&bench, &board, &now, read_data(&mut drdy, &mut delay, read));
        assert_eq!(still_low, [false; 4]);
        assert_time(now.get(), 42e-6 + 2.0 * EDGE);
    }
}

/// As [`test_level_changed_by_transaction`], after 50 s of simulated time, of which a billionth is far
/// more than the time of an edge; and a short delay takes its time there.
#[test]
fn test_level_changed_by_transaction_late() {
    let now = Cell::new(0.0);
    let board = Board::new();
    let (mut drdy, mut delay) = (board.input_pin("drdy"), board.delay());
    let late = Adc {
        start: 50.0,
        ..Adc::default()
    };
    let mut spi = board.spi_device("adc", 8e6, late);
    let drive = |io: &mut cuprite_wire::spice::cosim::BenchIo<'_>| now.set(io.time());
    let bench = adc_bench(false);
    let future = async {
        delay.delay_ms(50_000).await;
        let read = async || spi.write(&[0, 0]).await.unwrap();
        let still_low = read_data(&mut drdy, &mut delay, read).await;
        let read = now.get();
        delay.delay_ns(40).await;
        (still_low, read, now.get())
    };
    let ((still_low, read, end), _) = board
        .block_on(&bench, "mcu", 60.0, DeviceModels::new(), drive, future)
        .unwrap();
    assert_eq!(still_low, [false; 4]);
    assert_time(read, 50.0 + 42e-6 + 2.0 * EDGE);
    assert_time(end, read + 40e-9);
}

/// As [`test_level_changed_by_transaction`], in a circuit simulated with ngspice.
#[test]
fn test_level_changed_by_transaction_in_circuit() {
    let mut circuit = CircuitBuilder::new();
    let [mcu, adc] = adc_devices(false).map(|device| circuit.instantiate_part(device));
    circuit.connect(mcu["drdy"], adc["drdy"]);
    circuit.label(mcu["drdy"], NetLabel::local("DRDY"));
    for gnd in [mcu[CosimDevice::GND], adc[CosimDevice::GND]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    let netlist = circuit.build(&()).to_netlist().unwrap();
    let deck = netlist.to_spice().unwrap().deck();
    let line = deck.voltage("/DRDY").unwrap();
    let deck = deck.analysis(&Tran::new(100e-9, 45e-6).probe(&line));

    let (board, drdy, adc, delay) = adc_board();
    let result = Rc::new(RefCell::new(None));
    let mut firmware = AsyncFirmware::new(&board, || {
        let (mut drdy, mut adc, mut delay) = (drdy.clone(), adc.clone(), delay.clone());
        let result = result.clone();
        async move {
            let read = async || adc.write(&[0, 0]).await.unwrap();
            let still_low = read_data(&mut drdy, &mut delay, read).await;
            *result.borrow_mut() = Some(still_low);
        }
    });
    deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware))
        .unwrap();
    assert_eq!(result.take(), Some(vec![false; 4]));
}

/// A transaction does not wait for a voltage the chip sets, nor for a level it has already.
#[test]
fn test_transaction_without_level_change() {
    let (board, _, mut adc, _) = adc_board();
    let now = Cell::new(0.0);
    block_on(&adc_bench(false), &board, &now, async {
        adc.write(&[1]).await.unwrap();
        assert_time(now.get(), 1e-6);
        adc.write(&[0]).await.unwrap();
        assert_time(now.get(), 2e-6);
    });
}
