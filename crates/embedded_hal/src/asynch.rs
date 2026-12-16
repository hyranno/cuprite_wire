//! The async runner, and the `embedded-hal-async` traits of the pins and SPI devices of a
//! [`Board`], in the simulated time.

use std::{
    cell::RefCell,
    convert::Infallible,
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use cuprite_wire::spice::{
    SimulationError,
    cosim::{
        BenchIo, BenchResult, DeviceBench, DeviceIo, DeviceModel, DeviceModels,
        peripherals::wait_over,
    },
};
use embedded_hal::{
    i2c::{ErrorKind, SevenBitAddress},
    spi::Operation,
};
use embedded_hal_async::{delay::DelayNs, digital::Wait, i2c, spi};

use crate::{
    Board, Handle, I2cBusHandle, InputPinHandle, OpenDrainPinHandle, SpiDeviceHandle, State,
};

/// How many times the future is polled at a time point, as long as it is woken: enough for tasks
/// handing data to each other, and cheap (about 0.1 ms a point) for a task that waits in a busy
/// loop, which is woken without end.
const MAX_POLLS: usize = 1000;

/// A firmware written as a future (an async task, or several joined): a [`DeviceModel`] that
/// makes the future with `make_task` at time 0 of each transient analysis (with `uic`, at its first
/// point, just after time 0), then polls it at every
/// accepted point, with the pins of `board`, until it completes.
///
/// The waits of the future are in the simulated time: [`Delay`] (`DelayNs`) and an async SPI or
/// I2C transaction ([`SpiDeviceHandle`], [`I2cBusHandle`]) end at the first point at or after
/// their end, asked for as a time point; `Wait` on an input ([`InputPinHandle`],
/// [`OpenDrainPinHandle`]) ends at the first point where the input reads as waited for (an edge,
/// after the call). The inputs are read at
/// every point, so an edge is seen at the point after it, as the circuit's time steps resolve it.
///
/// The future is polled again at the same point while it is woken, as a task of an executor: what a
/// task signals to another one joined with it (a signal, a channel, a mutex released) arrives at
/// once, whatever their order. A loop that waits for a flag and yields
/// (`while !done() { yield_now().await }`) is woken without end; after 1000 polls at a point, it
/// goes on at the next one, with a warning in the result ([`DeviceIo::warn`]), once per run. A
/// firmware that waits in such loops says so with [`Board::allow_busy_loops`].
///
/// Compared with [`Firmware`](crate::Firmware):
///
/// - The task runs whenever a wait of it ends, rather than every period, and reads the inputs at
///   every point. A transaction or a delay takes simulated time, rather than none.
/// - The chips on the board's SPI and I2C buses run at every point, before the future, as with
///   [`Firmware`](crate::Firmware).
/// - A future cannot go back to time 0, so a run with several transient analyses makes it again
///   in each, from power-on: the outputs start as before they are set, the PWM duties at 0. The
///   closure is called once per analysis, so it hands the future clones of the pins.
///
/// Several tasks are joined into one future by the firmware (e.g. `embassy_futures::join`). The
/// transactions of different SPI devices may then overlap in time; on a shared bus, the firmware
/// serializes them as it would on the target (e.g. with a mutex around the bus).
pub struct AsyncFirmware<M, F> {
    board: Board,
    make_task: M,
    /// The future of the current transient analysis, until it completes.
    task: Option<Pin<Box<F>>>,
    woken: Arc<Woken>,
}

/// Whether the future was woken since its last poll.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl<M: FnMut() -> F, F: Future<Output = ()>> AsyncFirmware<M, F> {
    /// The firmware whose future `make_task` makes.
    pub fn new(board: &Board, make_task: M) -> Self {
        AsyncFirmware {
            board: board.clone(),
            make_task,
            task: None,
            woken: Arc::default(),
        }
    }

    /// Polls the future at the point of `io`, again while it is woken.
    fn poll(&mut self, io: &mut DeviceIo<'_>) {
        let Some(task) = &mut self.task else { return };
        // What a wait waits for may have come at this point: each looks again.
        let waiting = std::mem::take(&mut self.board.state.borrow_mut().waiting);
        waiting.into_iter().for_each(Waker::wake);
        let waker = Waker::from(self.woken.clone());
        let mut context = Context::from_waker(&waker);
        // The first poll is at every point, for a future that does not use its waker.
        for _ in 0..MAX_POLLS {
            self.woken.0.store(false, Ordering::Relaxed);
            if task.as_mut().poll(&mut context).is_ready() {
                self.task = None;
                return;
            }
            if !self.woken.0.load(Ordering::Relaxed) {
                return;
            }
        }
        if !self.board.state.borrow().busy_loops_allowed {
            io.warn(format!(
                "the firmware was still woken after {MAX_POLLS} polls at one time, so it goes on \
                 at the next time point, here and at later points. Tasks that hand over more than \
                 that at one time are late; but this is right for a task that waits in a loop for \
                 a flag and yields: `Board::allow_busy_loops` silences this warning"
            ));
        }
    }
}

impl<M: FnMut() -> F, F: Future<Output = ()>> DeviceModel for AsyncFirmware<M, F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let first = io.is_first_point();
        if first {
            // Before the power-on, as its destructors may set the pins.
            self.task = None;
            self.board.state.borrow_mut().waiting.clear();
            self.board.power_on();
        }
        self.board.begin(io);
        self.board.capture(io);
        if first {
            self.task = Some(Box::pin((self.make_task)()));
        }
        self.poll(io);
        self.board.end(io);
    }
}

impl Board {
    /// A delay (the async `DelayNs`) in the simulated time.
    pub fn delay(&self) -> Delay {
        Delay(self.clone())
    }

    /// Says that the tasks of the firmware wait in busy loops
    /// (`while !done() { yield_now().await }`), so that an [`AsyncFirmware`] or [`Board::block_on`]
    /// with this board does not warn when they are woken without end. They run as without it: the
    /// firmware goes on at the next time point after 1000 polls at one.
    ///
    /// It also hides that tasks which hand over more than that at one time are late, so call it only
    /// for a firmware that has such a loop.
    pub fn allow_busy_loops(&self) {
        self.state.borrow_mut().busy_loops_allowed = true;
    }

    /// Runs `future` without a circuit, as the firmware of the device named `device` of `bench`,
    /// from power-on until it completes; returns what it gives, and the voltages. It is the body
    /// of a test: it calls the driver, checks what it did, makes a chip fail and goes on, with the
    /// waits in the simulated time.
    ///
    /// The future runs as that of an [`AsyncFirmware`], on [`DeviceBench::run_until`]. If it does not
    /// complete by `limit` seconds, that is an error, so the checks in it cannot be missed.
    /// `models` has the models of the other devices; the devices of the chips on the buses of the
    /// board are given to the firmware here. `drive` gives the voltages that do not come from the
    /// devices.
    ///
    /// ```
    /// use cuprite_wire::spice::{
    ///     cosim::{CosimDevice, DeviceBench, DeviceModels},
    ///     digital::OutputCharacteristics,
    /// };
    /// use cuprite_wire_embedded_hal::Board;
    /// use embedded_hal::digital::OutputPin;
    /// use embedded_hal_async::delay::DelayNs;
    ///
    /// /// The firmware's code: a pulse of 10 us.
    /// async fn pulse(led: &mut impl OutputPin, delay: &mut impl DelayNs) -> u32 {
    ///     led.set_high().unwrap();
    ///     delay.delay_us(10).await;
    ///     led.set_low().unwrap();
    ///     10
    /// }
    ///
    /// let bench = DeviceBench::new([
    ///     CosimDevice::new("mcu").output("led", OutputCharacteristics::cmos(3.3))
    /// ]);
    /// let board = Board::new();
    /// let (mut led, mut delay) = (board.output_pin("led"), board.delay());
    /// let (width, result) = board.block_on(&bench, "mcu", 1e-3, DeviceModels::new(), |_| {}, async {
    ///     let width = pulse(&mut led, &mut delay).await;
    ///     delay.delay_us(1).await; // for the edge at the end to be in the result
    ///     width
    /// })?;
    /// assert_eq!(width, 10);
    /// assert_eq!(result.signal("mcu", "led").value_at(5e-6), Some(3.3));
    /// # Ok::<(), cuprite_wire::spice::SimulationError>(())
    /// ```
    ///
    /// The future is made once, so it can borrow the variables of the test. Create the pins before
    /// it, but use them only in it. Another call on the same board is the next power-on, with the
    /// chips as they were left; to lose the power at a certain time, give a `select`
    /// of the future and a delay, or stop a [`DeviceBench::run`] of an [`AsyncFirmware`] there.
    ///
    /// # Errors
    /// [`SimulationError::Cosimulation`] if the future does not complete by `limit`, and as
    /// [`DeviceBench::run`]. The warnings of the run so far, which may tell why, are in its reason.
    ///
    /// # Panics
    /// If `limit` is not finite and positive. A panic of the future (a failed check), of a chip, of
    /// a model or of `drive` is passed on.
    #[track_caller]
    pub fn block_on<F: Future>(
        &self,
        bench: &DeviceBench,
        device: &str,
        limit: f64,
        models: DeviceModels<'_>,
        drive: impl FnMut(&mut BenchIo<'_>),
        future: F,
    ) -> Result<(F::Output, BenchResult), SimulationError> {
        let output = RefCell::new(None);
        let mut task = Some(async {
            let value = future.await;
            *output.borrow_mut() = Some(value);
        });
        let make_task = || task.take().expect("a run of a bench has one power-on");
        let mut firmware = AsyncFirmware::new(self, make_task);
        let models = models.with_peers(device, &self.peer_devices(), &mut firmware);
        let result = bench.run_until(limit, models, drive, || output.borrow().is_some())?;
        let value = output.take().expect("the run ends with the output");
        Ok((value, result))
    }

    /// Waits until the simulated time reaches `deadline`, asking for a time point there.
    async fn sleep_until(&self, deadline: f64) {
        let mut asked = false;
        let start = self.time();
        poll_fn(|context| {
            let mut state = self.state.borrow_mut();
            if wait_over(state.time, start, deadline) {
                return Poll::Ready(());
            }
            if !asked {
                state.wakes.push(deadline);
                asked = true;
            }
            state.wait(context)
        })
        .await;
    }

    /// A transaction of `duration` seconds, carried out at its end by `run`, which returns its result
    /// and when the levels it changed settle. It ends then, so that the firmware does not read the
    /// levels from before it (a data-ready line that the chip has released).
    async fn transfer<T>(&self, duration: f64, run: impl FnOnce() -> (T, Option<f64>)) -> T {
        self.sleep_until(self.time() + duration).await;
        let (result, settled) = run();
        if let Some(settled) = settled {
            self.sleep_until(settled).await;
        }
        result
    }
}

impl State {
    /// Waits for the next step: the task of `context` is woken then.
    fn wait<T>(&mut self, context: &Context<'_>) -> Poll<T> {
        let waker = context.waker();
        if !self.waiting.iter().any(|other| other.will_wake(waker)) {
            self.waiting.push(waker.clone());
        }
        Poll::Pending
    }
}

/// A delay of a [`Board`] (the async `DelayNs`): it ends at the first accepted point at or after
/// its end, which it asks for as a time point.
#[derive(Debug, Clone)]
pub struct Delay(Board);

impl DelayNs for Delay {
    async fn delay_ns(&mut self, ns: u32) {
        let end = self.0.time() + f64::from(ns) * 1e-9;
        self.0.sleep_until(end).await;
    }
}

impl Handle {
    /// Waits until the input of index `input` reads as `ready(previous, now)` asks, at a step
    /// after this one if `edge` (the level before the call is not an edge).
    async fn wait_input(&self, input: usize, edge: bool, ready: impl Fn(bool, bool) -> bool) {
        let called = self.state().time;
        poll_fn(|context| {
            let mut state = self.state_mut();
            let pin = &state.inputs[input];
            if (!edge || state.time > called) && ready(pin.previous, pin.high) {
                Poll::Ready(())
            } else {
                state.wait(context)
            }
        })
        .await;
    }

    async fn wait_for_high(&self, input: usize) {
        self.wait_input(input, false, |_, high| high).await;
    }

    async fn wait_for_low(&self, input: usize) {
        self.wait_input(input, false, |_, high| !high).await;
    }

    async fn wait_for_rising_edge(&self, input: usize) {
        self.wait_input(input, true, |previous, high| high && !previous)
            .await;
    }

    async fn wait_for_falling_edge(&self, input: usize) {
        self.wait_input(input, true, |previous, high| !high && previous)
            .await;
    }

    async fn wait_for_any_edge(&self, input: usize) {
        self.wait_input(input, true, |previous, high| high != previous)
            .await;
    }
}

/// Waits on an input in the simulated time: a level ends the wait at once if the input reads so
/// already; an edge, at the first point after the call where the input reads changed.
impl Wait for InputPinHandle {
    async fn wait_for_high(&mut self) -> Result<(), Infallible> {
        self.0.wait_for_high(self.0.index).await;
        Ok(())
    }

    async fn wait_for_low(&mut self) -> Result<(), Infallible> {
        self.0.wait_for_low(self.0.index).await;
        Ok(())
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), Infallible> {
        self.0.wait_for_rising_edge(self.0.index).await;
        Ok(())
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), Infallible> {
        self.0.wait_for_falling_edge(self.0.index).await;
        Ok(())
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), Infallible> {
        self.0.wait_for_any_edge(self.0.index).await;
        Ok(())
    }
}

/// Waits on the pin, whatever drives it, as [`InputPinHandle`] does.
impl Wait for OpenDrainPinHandle {
    async fn wait_for_high(&mut self) -> Result<(), Infallible> {
        self.output.wait_for_high(self.input).await;
        Ok(())
    }

    async fn wait_for_low(&mut self) -> Result<(), Infallible> {
        self.output.wait_for_low(self.input).await;
        Ok(())
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), Infallible> {
        self.output.wait_for_rising_edge(self.input).await;
        Ok(())
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), Infallible> {
        self.output.wait_for_falling_edge(self.input).await;
        Ok(())
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), Infallible> {
        self.output.wait_for_any_edge(self.input).await;
        Ok(())
    }
}

impl SpiDeviceHandle {
    /// The time of a transaction: its words at the clock (8 bits each) and its delays.
    fn duration(&self, operations: &[Operation<'_, u8>]) -> f64 {
        let word = 8.0 / self.clock;
        operations
            .iter()
            .map(|operation| match operation {
                Operation::Read(words) => words.len() as f64 * word,
                Operation::Write(words) => words.len() as f64 * word,
                Operation::Transfer(read, write) => read.len().max(write.len()) as f64 * word,
                Operation::TransferInPlace(words) => words.len() as f64 * word,
                Operation::DelayNs(ns) => f64::from(*ns) * 1e-9,
            })
            .sum()
    }
}

/// A transaction takes the time of its transfer (see [`SpiChip::transaction`]), and the chip
/// sees it at its end. If the chip changes the level of an output then, the transaction ends with
/// the edge, so that the pins read after it are as the chip left them.
///
/// [`SpiChip::transaction`]: crate::SpiChip::transaction
impl spi::SpiDevice for SpiDeviceHandle {
    /// # Panics
    /// Outside the run.
    async fn transaction(
        &mut self,
        operations: &mut [Operation<'_, u8>],
    ) -> Result<(), Infallible> {
        let board = self.handle.board();
        board
            .transfer(self.duration(operations), || (Ok(()), self.run(operations)))
            .await
    }
}

impl I2cBusHandle {
    /// The time of a transaction: 9 bits per byte at the clock (the acknowledge included), with an
    /// address byte at the start and wherever the direction changes (a repeated start).
    fn duration(&self, operations: &[i2c::Operation<'_>]) -> f64 {
        let mut bytes = 0;
        let mut reading = None;
        for operation in operations.iter() {
            let (read, len) = match operation {
                i2c::Operation::Read(data) => (true, data.len()),
                i2c::Operation::Write(data) => (false, data.len()),
            };
            if reading != Some(read) {
                bytes += 1;
                reading = Some(read);
            }
            bytes += len;
        }
        bytes as f64 * 9.0 / self.clock()
    }
}

/// A transaction takes the time of its transfer (see [`I2cChip::transaction`]), and the chip sees
/// it at its end. It ends with the edges of the chip's outputs, as an SPI transaction.
///
/// [`I2cChip::transaction`]: crate::I2cChip::transaction
impl i2c::I2c for I2cBusHandle {
    /// # Panics
    /// Outside the run, if a chip is at the address.
    async fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [i2c::Operation<'_>],
    ) -> Result<(), ErrorKind> {
        let board = self.handle.board();
        board
            .transfer(self.duration(operations), || self.run(address, operations))
            .await
    }
}
