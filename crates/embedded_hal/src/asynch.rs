//! The async runner, and the `embedded-hal-async` traits of the pins and SPI devices of a
//! [`Board`], in the simulated time.

use std::{
    convert::Infallible,
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context, Poll, Waker},
};

use cuprite_wire::spice::cosim::{DeviceIo, DeviceModel, peripherals::reached};
use embedded_hal::{
    i2c::{ErrorKind, SevenBitAddress},
    spi::Operation,
};
use embedded_hal_async::{delay::DelayNs, digital::Wait, i2c, spi};

use crate::{Board, Handle, I2cBusHandle, InputPinHandle, OpenDrainPinHandle, SpiDeviceHandle};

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
}

impl<M: FnMut() -> F, F: Future<Output = ()>> AsyncFirmware<M, F> {
    /// The firmware whose future `make_task` makes.
    pub fn new(board: &Board, make_task: M) -> Self {
        AsyncFirmware {
            board: board.clone(),
            make_task,
            task: None,
        }
    }
}

impl<M: FnMut() -> F, F: Future<Output = ()>> DeviceModel for AsyncFirmware<M, F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let first = io.is_first_point();
        if first {
            // Before the power-on, as its destructors may set the pins.
            self.task = None;
            self.board.power_on();
        }
        self.board.begin(io);
        self.board.capture(io);
        if first {
            self.task = Some(Box::pin((self.make_task)()));
        }
        if let Some(task) = &mut self.task {
            // Polled at every point, so nothing needs waking.
            let mut context = Context::from_waker(Waker::noop());
            if task.as_mut().poll(&mut context).is_ready() {
                self.task = None;
            }
        }
        self.board.end(io);
    }
}

impl Board {
    /// A delay (the async `DelayNs`) in the simulated time.
    pub fn delay(&self) -> Delay {
        Delay(self.clone())
    }

    /// The time of the step.
    fn now(&self) -> f64 {
        self.state.borrow().time
    }

    /// Waits until the simulated time reaches `deadline`, asking for a time point there.
    async fn sleep_until(&self, deadline: f64) {
        let mut asked = false;
        poll_fn(|_| {
            let mut state = self.state.borrow_mut();
            if reached(state.time, deadline) {
                return Poll::Ready(());
            }
            if !asked {
                state.wakes.push(deadline);
                asked = true;
            }
            Poll::Pending
        })
        .await;
    }
}

/// A delay of a [`Board`] (the async `DelayNs`): it ends at the first accepted point at or after
/// its end, which it asks for as a time point.
#[derive(Debug, Clone)]
pub struct Delay(Board);

impl DelayNs for Delay {
    async fn delay_ns(&mut self, ns: u32) {
        let end = self.0.now() + f64::from(ns) * 1e-9;
        self.0.sleep_until(end).await;
    }
}

impl Handle {
    /// Waits until the input of index `input` reads as `ready(previous, now)` asks, at a step
    /// after this one if `edge` (the level before the call is not an edge).
    async fn wait_input(&self, input: usize, edge: bool, ready: impl Fn(bool, bool) -> bool) {
        let called = self.state().time;
        poll_fn(|_| {
            let state = self.state();
            let pin = &state.inputs[input];
            if (!edge || state.time > called) && ready(pin.previous, pin.high) {
                Poll::Ready(())
            } else {
                Poll::Pending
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
/// sees it at its end.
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
        let end = board.now() + self.duration(operations);
        board.sleep_until(end).await;
        self.run(operations);
        Ok(())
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
/// it at its end.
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
        let end = board.now() + self.duration(operations);
        board.sleep_until(end).await;
        self.run(address, operations)
    }
}
