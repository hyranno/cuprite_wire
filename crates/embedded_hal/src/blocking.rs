//! Firmware that blocks: a closure on a stack of its own, as a future for the async runner
//! ([`Board::blocking`]).

use std::{
    cell::RefCell,
    fmt,
    future::{Future, poll_fn},
    mem::ManuallyDrop,
    pin::{Pin, pin},
    ptr::NonNull,
    task::{Context, Poll, Waker},
};

use corosensei::{Coroutine, CoroutineResult, Yielder};
use embedded_hal::delay::DelayNs;

use crate::Board;

/// What the blocking tasks of a [`Board`] do now.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum Running {
    /// No blocking task runs: the firmware is a periodic task or a future.
    #[default]
    None,
    /// The task of this [`Blocking`], which is on the stack of the task.
    Task(NonNull<Blocking<'static>>),
    /// The stack of a task that was dropped is unwound: its destructors cannot wait.
    Unwinding,
}

/// Sets [`State::blocking`](crate::State) back when a blocking task is suspended, ends or panics.
struct Restore<'a> {
    board: &'a Board,
    before: Running,
}

impl<'a> Restore<'a> {
    fn new(board: &'a Board) -> Self {
        let before = board.state.borrow().blocking;
        Restore { board, before }
    }
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.board.state.borrow_mut().blocking = self.before;
    }
}

/// A firmware that blocks, as a future: made by [`Board::blocking`], and run by
/// [`AsyncFirmware`](crate::AsyncFirmware) or [`Board::block_on`].
///
/// Dropped before it completes (at the next power-on, or with the firmware after the run), its
/// stack is unwound, as by a panic, so the destructors of the closure run. A delay or a blocking
/// transaction in a destructor does nothing then (an I2C one is not acknowledged), and
/// [`Blocking::wait`] aborts the process if it has to wait. For code in C see [`leaked`](Self::leaked).
#[must_use = "a future does nothing unless it is run"]
pub struct BlockingTask<R> {
    board: Board,
    /// Dropped by the destructor, unless it is leaked.
    coroutine: ManuallyDrop<Coroutine<Waker, (), R>>,
    leaked: bool,
}

impl<R> BlockingTask<R> {
    /// Leaks the stack, instead of unwinding it, if the task is dropped before it completes. Needed
    /// for **code in C** that waits through a callback: unwinding aborts the process if the
    /// callback is an `extern "C" fn`, or if the C code is built without unwind tables.
    ///
    /// The memory (a stack of 1 MiB, of which only the pages used take memory, and what the values on
    /// it own) is lost until the process ends, at every power-on that ends an unfinished task.
    /// The destructors of the values the closure owns do not run either: keep what has to be cleaned
    /// up, such as a temporary directory, outside the closure.
    pub fn leaked(mut self) -> Self {
        self.leaked = true;
        self
    }
}

impl<R> fmt::Debug for BlockingTask<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlockingTask")
            .field("done", &self.coroutine.done())
            .field("leaked", &self.leaked)
            .finish_non_exhaustive()
    }
}

impl<R> Future for BlockingTask<R> {
    type Output = R;

    /// # Panics
    /// With the panic of the task, or if the task has completed.
    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<R> {
        let this = &mut *self;
        let _restore = Restore::new(&this.board);
        match this.coroutine.resume(context.waker().clone()) {
            CoroutineResult::Yield(()) => Poll::Pending,
            CoroutineResult::Return(value) => Poll::Ready(value),
        }
    }
}

impl<R> Drop for BlockingTask<R> {
    fn drop(&mut self) {
        let suspended = self.coroutine.started() && !self.coroutine.done();
        if self.leaked && suspended {
            return;
        }
        let _restore = Restore::new(&self.board);
        self.board.state.borrow_mut().blocking = Running::Unwinding;
        // SAFETY: the coroutine is not used after this, as `self` is being dropped.
        unsafe { ManuallyDrop::drop(&mut self.coroutine) };
    }
}

/// What the closure of [`Board::blocking`] waits with, in the simulated time.
pub struct Blocking<'a> {
    board: Board,
    yielder: &'a Yielder<Waker, ()>,
    /// The waker of the last poll of the task.
    waker: RefCell<Waker>,
}

impl fmt::Debug for Blocking<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blocking").finish_non_exhaustive()
    }
}

impl Blocking<'_> {
    /// A blocking delay (`DelayNs`), which ends as the async [`Delay`](crate::Delay).
    pub fn delay(&self) -> BlockingDelay<'_> {
        BlockingDelay(self)
    }

    /// Waits for the next accepted point, where the inputs are read again. It is the body of a loop
    /// waiting for a flag or a pin (`while !ready() { blocking.next_point() }`), which hangs the test
    /// without it: the time goes on only while the task waits. To wait for a time, use
    /// [`delay`](Self::delay), as this asks for no time point.
    pub fn next_point(&self) {
        let called = self.board.time();
        self.wait(poll_fn(|context| {
            let mut state = self.board.state.borrow_mut();
            if state.time > called {
                Poll::Ready(())
            } else {
                state.wait(context)
            }
        }));
    }

    /// Waits until `future` completes, and returns what it gives: an edge of a pin
    /// (`blocking.wait(button.wait_for_low())`), or a call of an async driver.
    pub fn wait<F: Future>(&self, future: F) -> F::Output {
        let mut future = pin!(future);
        loop {
            let waker = self.waker.borrow().clone();
            if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
                return value;
            }
            let waker = self.yielder.suspend(());
            self.waker.replace(waker);
            self.enter();
        }
    }

    /// Makes this the task that runs now, until [`Restore`] sets it back.
    fn enter(&self) {
        self.board.state.borrow_mut().blocking = Running::Task(NonNull::from(self).cast());
    }
}

/// A blocking delay (`DelayNs`) in the simulated time ([`Blocking::delay`]): it ends at the first
/// accepted point at or after its end, which it asks for as a time point.
#[derive(Debug, Clone)]
pub struct BlockingDelay<'a>(&'a Blocking<'a>);

impl DelayNs for BlockingDelay<'_> {
    fn delay_ns(&mut self, ns: u32) {
        let board = &self.0.board;
        if matches!(board.state.borrow().blocking, Running::Unwinding) {
            return;
        }
        let end = board.time() + f64::from(ns) * 1e-9;
        self.0.wait(board.sleep_until(end));
    }
}

impl Board {
    /// Runs `task`, a firmware that blocks, on a stack of its own, as a future for
    /// [`AsyncFirmware`](crate::AsyncFirmware) or [`Board::block_on`]: a driver on the blocking traits
    /// of `embedded-hal` that calls `delay_ms`, or a `main` that never returns.
    ///
    /// The task gets a [`Blocking`] to wait with. While it waits, the simulation goes on, as at an
    /// `.await` of an async firmware. The blocking transactions of SPI and I2C take the time of
    /// their transfer in the task, as the async ones do. Interrupts are async tasks joined with it,
    /// which run while it waits.
    ///
    /// ```
    /// use cuprite_wire::spice::{
    ///     cosim::{CosimDevice, DeviceBench, DeviceModels},
    ///     digital::OutputCharacteristics,
    /// };
    /// use cuprite_wire_embedded_hal::{AsyncFirmware, Board};
    /// use embedded_hal::{delay::DelayNs, digital::OutputPin};
    ///
    /// /// The firmware's code, which never returns.
    /// fn blink(led: &mut impl OutputPin, delay: &mut impl DelayNs) -> ! {
    ///     loop {
    ///         led.set_high().unwrap();
    ///         delay.delay_ms(1);
    ///         led.set_low().unwrap();
    ///         delay.delay_ms(1);
    ///     }
    /// }
    ///
    /// let bench = DeviceBench::new([
    ///     CosimDevice::new("mcu").output("led", OutputCharacteristics::cmos(3.3))
    /// ]);
    /// let board = Board::new();
    /// let led = board.output_pin("led");
    /// let mut firmware = AsyncFirmware::new(&board, || {
    ///     let mut led = led.clone();
    ///     board.blocking(move |blocking| blink(&mut led, &mut blocking.delay()))
    /// });
    /// let result = bench.run(5e-3, DeviceModels::new().with("mcu", &mut firmware), |_| {})?;
    /// assert_eq!(result.signal("mcu", "led").value_at(2.5e-3), Some(3.3));
    /// # Ok::<(), cuprite_wire::spice::SimulationError>(())
    /// ```
    ///
    /// The closure owns what it uses (`'static`): give it clones of the pins, and share the state a
    /// test looks at with an `Rc`. Its stack has 1 MiB; using more ends the process with a
    /// segmentation fault. Code in C needs [`BlockingTask::leaked`].
    ///
    /// The feature `blocking` is for Linux, macOS and Windows on x86-64, and for Linux and macOS on
    /// AArch64, among others: see the targets of the crate `corosensei`. On WebAssembly it is a
    /// compile error.
    pub fn blocking<R: 'static>(
        &self,
        task: impl FnOnce(&Blocking<'_>) -> R + 'static,
    ) -> BlockingTask<R> {
        let board = self.clone();
        BlockingTask {
            board: self.clone(),
            coroutine: ManuallyDrop::new(Coroutine::new(move |yielder, waker| {
                let blocking = Blocking {
                    board,
                    yielder,
                    waker: RefCell::new(waker),
                };
                blocking.enter();
                task(&blocking)
            })),
            leaked: false,
        }
    }

    /// Runs a blocking transaction as a blocking task has to: waits for the async one that
    /// `transfer` makes, or gives `lost` if the stack of the task is unwound. `None` if no
    /// blocking task runs.
    pub(crate) fn block_on_transfer<T>(
        &self,
        transfer: impl AsyncFnOnce() -> T,
        lost: T,
    ) -> Option<T> {
        let running = self.state.borrow().blocking;
        match running {
            Running::None => None,
            Running::Unwinding => Some(lost),
            // SAFETY: the pointer is in the state only while its task runs (`Restore` takes it out
            // when the task is suspended or ends), so this is called from the task, and `Blocking`
            // is on its stack, in the closure of `Board::blocking` that calls the task. It is
            // only used through shared references.
            Running::Task(blocking) => Some(unsafe { blocking.as_ref() }.wait(transfer())),
        }
    }
}
