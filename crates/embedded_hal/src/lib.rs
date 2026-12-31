#![doc = include_str!("../README.md")]
#![warn(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::format_push_string
)]
#![cfg_attr(docsrs, feature(doc_cfg))]

use std::{
    cell::{Ref, RefCell, RefMut},
    convert::Infallible,
    rc::Rc,
};

use cuprite_wire::spice::{
    cosim::{
        BidirectionalPinRef, DeviceIo, DeviceModel, DrivenPinRef, LevelPinRef, PinIndex, PinRef,
        ReadPinRef,
        peripherals::{Adc, Dac, Periodic, Pwm},
    },
    digital::Level,
};
use embedded_hal::{digital, pwm};

#[cfg(feature = "async")]
mod asynch;
#[cfg(all(feature = "blocking", target_family = "wasm"))]
compile_error!(
    "the feature `blocking` runs the firmware on a stack of its own, which WebAssembly does not \
     have: use `AsyncFirmware` or `Firmware` there"
);
#[cfg(all(feature = "blocking", not(target_family = "wasm")))]
mod blocking;
mod chip;
mod i2c;
mod power;
mod spi;

#[cfg(feature = "async")]
pub use asynch::{AsyncFirmware, Delay};
#[cfg(all(feature = "blocking", not(target_family = "wasm")))]
pub use blocking::{Blocking, BlockingDelay, BlockingTask};
pub use i2c::{I2cBusHandle, I2cChip};
pub use power::{ModeCharge, ModeCharges, PowerLog, PowerModes};
pub use spi::{SpiChip, SpiDeviceHandle, full_duplex};

/// An ADC channel: one conversion per call. `embedded-hal` 1.0 has no ADC trait; a firmware built
/// for the target cannot depend on this crate, so it defines an equivalent trait of its own and
/// the test implements it for [`AdcPin`] with this one.
pub trait AdcChannel {
    /// The resolution of the codes.
    fn bits(&self) -> u32;
    /// Converts the voltage of the pin (`floor(v / reference * 2^bits)`, clamped).
    fn read(&mut self) -> u16;
}

/// A DAC channel. As with [`AdcChannel`], `embedded-hal` 1.0 has no DAC trait: the firmware defines
/// an equivalent trait of its own and the test implements it for [`DacPin`] with this one.
pub trait DacChannel {
    /// The resolution of the codes.
    fn bits(&self) -> u32;
    /// Drives the pin to the voltage of `code` (`code * reference / 2^bits`).
    ///
    /// # Panics
    /// If `code` does not fit in the resolution.
    fn write(&mut self, code: u16);
}

/// What the pins of a [`Board`] read and set during a step.
#[derive(Debug, Default)]
struct State {
    inputs: Vec<Input>,
    /// Each ADC: (converter, the code converted at the step).
    adcs: Vec<(Adc, u16)>,
    outputs: Vec<Output>,
    pwms: Vec<Pwm>,
    dacs: Vec<AnalogOutput>,
    /// The supply pins with power modes, and the loads on them.
    supplies: Vec<power::Supply>,
    loads: Vec<power::Load>,
    /// The chips on SPI and I2C buses.
    chips: Vec<chip::Chip>,
    /// The devices of the chips (the peers of the firmware's device), and their pins while lent.
    peers: Vec<chip::PeerSlot>,
    /// The I2C buses.
    i2c_buses: Vec<i2c::Bus>,
    /// Whether a firmware has started running with the pins.
    started: bool,
    /// Whether a step runs now, rather than a destructor of the firmware outside it.
    running: bool,
    /// The time of the step.
    time: f64,
    /// The time points asked for during the step (by the async waits).
    wakes: Vec<f64>,
    /// The wakers of the async waits, to wake at the next step.
    #[cfg(feature = "async")]
    waiting: Vec<std::task::Waker>,
    /// Whether the future may be woken without end ([`Board::allow_busy_loops`]).
    #[cfg(feature = "async")]
    busy_loops_allowed: bool,
    /// The blocking task that runs now ([`Board::blocking`]).
    #[cfg(all(feature = "blocking", not(target_family = "wasm")))]
    blocking: blocking::Running,
}

/// A pin of the device, looked up by name once per transient analysis.
#[derive(Debug)]
struct Pin {
    name: String,
    index: Option<PinIndex>,
}

impl Pin {
    fn new(name: impl Into<String>) -> Self {
        Pin {
            name: name.into(),
            index: None,
        }
    }

    /// The index of the pin in the device of `io`.
    #[track_caller]
    fn index(&mut self, io: &DeviceIo<'_>) -> PinIndex {
        *self.index.get_or_insert_with(|| io.pin_index(&self.name))
    }
}

/// A digital input of a [`Board`].
#[derive(Debug)]
struct Input {
    pin: Pin,
    /// The level read at the step.
    high: bool,
    /// The level read at the step before (for the edges of the async `Wait`).
    previous: bool,
}

/// A digital output of a [`Board`].
#[derive(Debug)]
struct Output {
    pin: Pin,
    /// The level set last; `None` until it is set.
    level: Option<Level>,
    /// The level before it is set, at power-on.
    initial: Option<Level>,
    /// Whether it was set during the step.
    changed: bool,
}

/// A DAC of a [`Board`].
#[derive(Debug)]
struct AnalogOutput {
    dac: Dac,
    /// The code written last; `None` until one is written.
    code: Option<u16>,
    /// Whether it was written during the step.
    changed: bool,
}

/// The pins of a [`CosimDevice`](cuprite_wire::spice::cosim::CosimDevice) as `embedded-hal`
/// objects, and the chips on its SPI and I2C buses ([`Board::spi_device`], [`Board::i2c_bus`]).
/// Create the pins and the buses before the run, move them into the closure making the firmware's
/// task, and run the firmware with [`Firmware`] (a periodic task) or `AsyncFirmware` (a future,
/// with the feature `async`). The pins read the circuit and drive it only while the firmware runs
/// (makes its task or runs it).
///
/// A pin is given by its name, or by a constant of the device
/// ([`DevicePins`](cuprite_wire::spice::cosim::DevicePins), `Mcu::LED`), which has to have the direction
/// of the pin.
///
/// A handle to a pin can be cloned: the clone is the same pin. `AsyncFirmware` makes its future
/// again in each transient analysis, so its closure hands clones to the future.
#[derive(Debug, Clone, Default)]
pub struct Board {
    state: Rc<RefCell<State>>,
}

impl Board {
    /// A board without pins.
    pub fn new() -> Self {
        Self::default()
    }

    /// A digital input (`InputPin`) on a pin with input characteristics.
    ///
    /// # Panics
    /// If a firmware has started running with the board.
    #[track_caller]
    pub fn input_pin(&self, pin: impl ReadPinRef + Into<String>) -> InputPinHandle {
        let mut state = self.new_pin();
        state.inputs.push(Input {
            pin: Pin::new(pin),
            high: false,
            previous: false,
        });
        InputPinHandle(self.handle(state.inputs.len()))
    }

    /// A digital output (`OutputPin`, `StatefulOutputPin`) on a pin with output characteristics.
    /// Until it is set, the pin stays as the device starts it (`Low` for an output, `HiZ` for a
    /// bidirectional pin), and neither `is_set_high` nor `is_set_low` is true; `toggle` sets it high.
    ///
    /// # Panics
    /// If a firmware has started running with the board.
    #[track_caller]
    pub fn output_pin(&self, pin: impl LevelPinRef + Into<String>) -> OutputPinHandle {
        let mut state = self.new_pin();
        state.outputs.push(Output {
            pin: Pin::new(pin),
            level: None,
            initial: None,
            changed: false,
        });
        OutputPinHandle(self.handle(state.outputs.len()))
    }

    /// An open-drain pin (`InputPin`, `OutputPin`, `StatefulOutputPin`) on a bidirectional pin, as
    /// for I2C or a wired-OR line: `set_low` drives it `Low` and `set_high` releases it (`HiZ`), so
    /// a pull-up or another device sets its level then. `is_high` reads the pin, whatever drives it.
    /// It starts released (`is_set_high` is true), as the bidirectional pin starts in `HiZ`.
    ///
    /// # Panics
    /// If a firmware has started running with the board.
    #[track_caller]
    pub fn open_drain_pin(
        &self,
        pin: impl BidirectionalPinRef + Into<String>,
    ) -> OpenDrainPinHandle {
        let pin: String = pin.into();
        let mut state = self.new_pin();
        state.inputs.push(Input {
            pin: Pin::new(pin.as_str()),
            high: false,
            previous: false,
        });
        let input = state.inputs.len() - 1;
        state.outputs.push(Output {
            pin: Pin::new(pin),
            level: Some(Level::HiZ),
            initial: Some(Level::HiZ),
            changed: false,
        });
        OpenDrainPinHandle {
            output: self.handle(state.outputs.len()),
            input,
        }
    }

    /// A PWM channel (`SetDutyCycle`) on an output pin, with `period` seconds and duty steps of
    /// `1 / max_duty`. A new duty takes effect at the next period, also when it is set by a step
    /// at the time a period starts.
    ///
    /// # Panics
    /// If `period` is not positive or `max_duty` is 0, or a firmware has started running with
    /// the board.
    #[track_caller]
    pub fn pwm(
        &self,
        pin: impl LevelPinRef + Into<String>,
        period: f64,
        max_duty: u16,
    ) -> PwmChannel {
        assert!(max_duty > 0, "the maximum duty cycle must be positive");
        let mut state = self.new_pin();
        state.pwms.push(Pwm::new(pin, period, 0.0));
        PwmChannel {
            handle: self.handle(state.pwms.len()),
            max_duty,
        }
    }

    /// An ADC channel ([`AdcChannel`]) on a pin, converting to `bits` bits with full scale at
    /// `reference` volts. It converts at the start of each step.
    ///
    /// # Panics
    /// If `bits` is not in 1..=16 or `reference` is not positive, or a firmware has started
    /// running with the board.
    #[track_caller]
    pub fn adc(&self, pin: impl PinRef + Into<String>, bits: u32, reference: f64) -> AdcPin {
        check_bits(bits);
        let mut state = self.new_pin();
        state.adcs.push((Adc::new(pin, bits, reference), 0));
        AdcPin(self.handle(state.adcs.len()))
    }

    /// A DAC channel ([`DacChannel`]) on an output pin, of `bits` bits with full scale at
    /// `reference` volts. The voltage changes at the rate of the edges of the pin, behind its output
    /// resistance. Until a code is written, the pin stays as the device starts it (`Low` for an
    /// output, `HiZ` for a bidirectional pin).
    ///
    /// The run panics at its first point if the pin cannot be driven to the voltage of every code
    /// ([`Dac::check`]), whether or not the firmware writes one.
    ///
    /// # Panics
    /// If `bits` is not in 1..=16 or `reference` is not positive, or a firmware has started
    /// running with the board.
    #[track_caller]
    pub fn dac(&self, pin: impl DrivenPinRef + Into<String>, bits: u32, reference: f64) -> DacPin {
        check_bits(bits);
        let mut state = self.new_pin();
        state.dacs.push(AnalogOutput {
            dac: Dac::new(pin, bits, reference),
            code: None,
            changed: false,
        });
        DacPin(self.handle(state.dacs.len()))
    }

    /// The simulated time, in seconds: that of the current step while the firmware runs (in its
    /// task, or in the future given to `block_on`), as [`DeviceIo::time`]. It is 0 before the first
    /// run and the time of the last step after a run; each transient analysis starts again from 0.
    ///
    /// It tells how long something took (a timeout, a write cycle, the period of the data). To wait
    /// until a time, use a delay (the async `DelayNs` of `Board::delay`, with the feature `async`),
    /// which asks for a time point there: a loop that yields until the time has come asks for none,
    /// so it ends at the first point after it, which may be well after.
    pub fn time(&self) -> f64 {
        self.state.borrow().time
    }

    /// The state, to add a pin to.
    ///
    /// # Panics
    /// If a firmware has started: the pins of a step are read before it runs.
    #[track_caller]
    fn new_pin(&self) -> RefMut<'_, State> {
        let state = self.state.borrow_mut();
        assert!(
            !state.started,
            "the pins of a board must be created before the run: \
             create them first and move them into the closure making the task"
        );
        state
    }

    /// A handle to the last of `len` pins of a kind.
    fn handle(&self, len: usize) -> Handle {
        self.handle_at(len - 1)
    }

    /// A handle to the pin of a kind at `index`.
    fn handle_at(&self, index: usize) -> Handle {
        Handle {
            state: self.state.clone(),
            index,
        }
    }

    /// Starts a step of a firmware's model: the PWM channels, the pins of the chips' devices and
    /// the chips.
    fn begin(&self, io: &mut DeviceIo<'_>) {
        {
            let mut state = self.state.borrow_mut();
            state.time = io.time();
            state.running = true;
        }
        if io.is_first_point() {
            self.restart(io);
        }
        self.update_pwms(io);
        self.lend_peers(io);
    }

    /// Ends a step of a firmware's model: gives the pins of the chips' devices back, asks for the
    /// time points the firmware waits for, and drives the outputs set during the step.
    fn end(&self, io: &mut DeviceIo<'_>) {
        self.return_peers(io);
        for wake in std::mem::take(&mut self.state.borrow_mut().wakes) {
            io.wake_at(wake);
        }
        self.apply(io);
        self.state.borrow_mut().running = false;
    }

    /// Reads the pins for a step.
    fn capture(&self, io: &DeviceIo<'_>) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        for input in &mut state.inputs {
            input.previous = input.high;
            input.high = io.read(input.pin.index(io));
        }
        for (adc, code) in &mut state.adcs {
            *code = adc.read(io) as u16;
        }
    }

    /// At the first point of a transient analysis, the pins of the device start over (`Low` or
    /// `HiZ`): drives the outputs that have been set to their levels again. The pins are looked up
    /// again in the device of the analysis, and the ranges of the DACs are checked against them.
    fn restart(&self, io: &DeviceIo<'_>) {
        let mut state = self.state.borrow_mut();
        for input in &mut state.inputs {
            input.pin.index = None;
        }
        for output in &mut state.outputs {
            output.pin.index = None;
            output.changed |= output.level.is_some();
        }
        for output in &mut state.dacs {
            output.dac.check(io);
            output.changed |= output.code.is_some();
        }
        state.restart_loads();
    }

    /// Power-on of a firmware whose task is about to be made: the outputs as before they are set,
    /// the PWM duties 0 and the initial power modes, whatever an earlier firmware left. From now on no
    /// pins can be created.
    ///
    /// # Panics
    /// If a pin was set before the first run, which would be lost. (After a run it may be set by a
    /// destructor of the firmware, which the power-on undoes.)
    fn power_on(&self) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let first = !std::mem::replace(&mut state.started, true);
        let check = |pin: &str, set: bool| {
            assert!(
                !(first && set),
                "the pin {pin:?} was set before the run, where it drives nothing: set it in the \
                 closure making the task (`Firmware::new`, `AsyncFirmware::new`) or in the task"
            );
        };
        for output in &mut state.outputs {
            check(&output.pin.name, output.level != output.initial);
            output.level = output.initial;
            output.changed = false;
        }
        for output in &mut state.dacs {
            check(output.dac.pin(), output.code.is_some());
            output.code = None;
            output.changed = false;
        }
        for pwm in &mut state.pwms {
            check(pwm.pin(), pwm.duty() != 0.0);
            pwm.set_duty(0.0);
        }
        state.power_on_loads();
    }

    /// Drives the PWM channels, before the step: a period starting now takes the duty set before.
    fn update_pwms(&self, io: &mut DeviceIo<'_>) {
        for pwm in &mut self.state.borrow_mut().pwms {
            pwm.update(io);
        }
    }

    /// Drives the outputs set during the step, and the currents of the supplies.
    fn apply(&self, io: &mut DeviceIo<'_>) {
        let mut state = self.state.borrow_mut();
        for output in &mut state.dacs {
            if let (true, Some(code)) = (std::mem::take(&mut output.changed), output.code) {
                output.dac.write(io, code.into());
            }
        }
        for output in &mut state.outputs {
            if let (true, Some(level)) = (std::mem::take(&mut output.changed), output.level) {
                let pin = output.pin.index(io);
                io.set(pin, level);
            }
        }
        state.apply_loads(io);
    }
}

/// Checks the resolution of a converter, whose codes are `u16`.
#[track_caller]
fn check_bits(bits: u32) {
    assert!(
        (1..=16).contains(&bits),
        "the resolution must be 1 to 16 bits: {bits}"
    );
}

/// A firmware running as a periodic task: a [`DeviceModel`] that makes the task with `make_task`
/// at time 0 of the first transient analysis, then calls `step(&mut task)` every `period` seconds
/// from time 0, with the pins of `board`.
///
/// The task is made inside the simulation, as the firmware's initialization runs before its loop:
/// what `make_task` reads from the pins is the circuit at time 0, and what it sets drives them from
/// time 0 (with `uic`, from the first point of the analysis, just after time 0). The pins only read
/// and drive the circuit while the firmware runs, so code touching the hardware belongs in
/// `make_task` or `step`: a pin set before the run is a panic in it.
///
/// The chips on the board's SPI and I2C buses ([`SpiChip`], [`I2cChip`]) run at every accepted
/// point, before the firmware; bind the firmware with their devices as peers
/// ([`DeviceModels::with_peers`](cuprite_wire::spice::cosim::DeviceModels::with_peers) and
/// [`Board::peer_devices`]).
///
/// A run with several transient analyses runs the firmware from time 0 in each, without making
/// the task again: the firmware goes on as if the time had jumped back, and the outputs it has set
/// are driven to their levels again. For the next power-on instead, make a new `Firmware` on the same
/// board with clones of the pins: its outputs start as before they are set and its PWM duties at 0,
/// while the chips keep what their models keep (a memory).
///
/// [`DeviceBench`](cuprite_wire::spice::cosim::DeviceBench) runs the firmware and the chips without a
/// circuit, for tests of many cases; `Board::block_on` (feature `async`) runs a test written as a
/// future on one.
///
/// `AsyncFirmware` (feature `async`) runs a firmware written as a future instead: it runs whenever
/// a wait of it ends, its waits and SPI and I2C transactions take simulated time, and it starts
/// over in each transient analysis. `Board::blocking` (feature `blocking`) makes such a future of a
/// firmware that blocks, in `DelayNs` or in a `main` that never returns.
pub struct Firmware<T, M, F> {
    board: Board,
    timer: Periodic,
    make_task: Option<M>,
    task: Option<T>,
    step: F,
}

impl<T, M: FnOnce() -> T, F: FnMut(&mut T)> Firmware<T, M, F> {
    /// The firmware on `board`, whose `step` runs every `period` seconds.
    ///
    /// Each step is a time point of ngspice, which takes small time steps again after it, even if the
    /// firmware does nothing then: a `period` shorter than the firmware needs makes the simulation
    /// slow. With PWM outputs, a multiple of their period costs the least, as the edges are
    /// time points anyway.
    ///
    /// # Panics
    /// If `period` is not positive.
    #[track_caller]
    pub fn new(board: &Board, period: f64, make_task: M, step: F) -> Self {
        Firmware {
            board: board.clone(),
            timer: Periodic::new(period, 0.0),
            make_task: Some(make_task),
            task: None,
            step,
        }
    }

    /// The firmware's state, e.g. to check it after the run; `None` until the run has made it.
    pub fn task(&self) -> Option<&T> {
        self.task.as_ref()
    }

    /// The firmware's state, consuming the firmware; `None` until the run has made it.
    pub fn into_task(self) -> Option<T> {
        self.task
    }
}

impl<T, M: FnOnce() -> T, F: FnMut(&mut T)> DeviceModel for Firmware<T, M, F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if self.make_task.is_some() {
            self.board.power_on();
        }
        self.board.begin(io);
        let due = self.timer.due(io);
        if due || self.make_task.is_some() {
            self.board.capture(io);
        }
        // The first step is at the first point of the first transient analysis.
        if let Some(make_task) = self.make_task.take() {
            self.task = Some(make_task());
        }
        if let (true, Some(task)) = (due, &mut self.task) {
            (self.step)(task);
        }
        self.board.end(io);
    }
}

/// A pin of a kind (the index of its entry in the [`State`] of a [`Board`]).
#[derive(Debug, Clone)]
struct Handle {
    state: Rc<RefCell<State>>,
    index: usize,
}

impl Handle {
    /// The board of the pin.
    fn board(&self) -> Board {
        Board {
            state: self.state.clone(),
        }
    }

    fn state(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    fn state_mut(&self) -> RefMut<'_, State> {
        self.state.borrow_mut()
    }

    /// Sets the output of this index to `level`.
    fn set_output(&self, level: Level) {
        let mut state = self.state_mut();
        let output = &mut state.outputs[self.index];
        output.level = Some(level);
        output.changed = true;
    }

    /// The level the output of this index was set to last.
    fn output_level(&self) -> Option<Level> {
        self.state().outputs[self.index].level
    }

    /// The level the input of index `input` read at the step.
    fn input_high(&self, input: usize) -> bool {
        self.state().inputs[input].high
    }
}

/// A digital input of a [`Board`].
#[derive(Debug, Clone)]
pub struct InputPinHandle(Handle);

impl digital::ErrorType for InputPinHandle {
    type Error = Infallible;
}

impl digital::InputPin for InputPinHandle {
    fn is_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.0.input_high(self.0.index))
    }

    fn is_low(&mut self) -> Result<bool, Infallible> {
        self.is_high().map(|high| !high)
    }
}

/// A digital output of a [`Board`].
#[derive(Debug, Clone)]
pub struct OutputPinHandle(Handle);

impl digital::ErrorType for OutputPinHandle {
    type Error = Infallible;
}

impl digital::OutputPin for OutputPinHandle {
    fn set_low(&mut self) -> Result<(), Infallible> {
        self.0.set_output(Level::Low);
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Infallible> {
        self.0.set_output(Level::High);
        Ok(())
    }
}

impl digital::StatefulOutputPin for OutputPinHandle {
    fn is_set_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.0.output_level() == Some(Level::High))
    }

    fn is_set_low(&mut self) -> Result<bool, Infallible> {
        Ok(self.0.output_level() == Some(Level::Low))
    }

    /// Sets the output low if it is set high, and high otherwise: an output not yet set starts
    /// `Low` (or `HiZ`), so its first toggle drives it high. (The default of embedded-hal would
    /// set it low, since it is not set low either.)
    fn toggle(&mut self) -> Result<(), Infallible> {
        let level = if self.0.output_level() == Some(Level::High) {
            Level::Low
        } else {
            Level::High
        };
        self.0.set_output(level);
        Ok(())
    }
}

/// An open-drain pin of a [`Board`]: `High` releases it.
#[derive(Debug, Clone)]
pub struct OpenDrainPinHandle {
    /// The output entry.
    output: Handle,
    /// The index of the input entry.
    input: usize,
}

impl digital::ErrorType for OpenDrainPinHandle {
    type Error = Infallible;
}

impl digital::InputPin for OpenDrainPinHandle {
    fn is_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.output.input_high(self.input))
    }

    fn is_low(&mut self) -> Result<bool, Infallible> {
        self.is_high().map(|high| !high)
    }
}

impl digital::OutputPin for OpenDrainPinHandle {
    fn set_low(&mut self) -> Result<(), Infallible> {
        self.output.set_output(Level::Low);
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Infallible> {
        self.output.set_output(Level::HiZ);
        Ok(())
    }
}

impl digital::StatefulOutputPin for OpenDrainPinHandle {
    fn is_set_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.output.output_level() == Some(Level::HiZ))
    }

    fn is_set_low(&mut self) -> Result<bool, Infallible> {
        Ok(self.output.output_level() == Some(Level::Low))
    }
}

/// A PWM channel of a [`Board`].
#[derive(Debug, Clone)]
pub struct PwmChannel {
    handle: Handle,
    max_duty: u16,
}

impl pwm::ErrorType for PwmChannel {
    type Error = Infallible;
}

impl pwm::SetDutyCycle for PwmChannel {
    fn max_duty_cycle(&self) -> u16 {
        self.max_duty
    }

    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Infallible> {
        let duty = f64::from(duty.min(self.max_duty)) / f64::from(self.max_duty);
        self.handle.state_mut().pwms[self.handle.index].set_duty(duty);
        Ok(())
    }
}

/// An ADC channel of a [`Board`].
#[derive(Debug, Clone)]
pub struct AdcPin(Handle);

impl AdcChannel for AdcPin {
    fn bits(&self) -> u32 {
        self.0.state().adcs[self.0.index].0.bits()
    }

    fn read(&mut self) -> u16 {
        self.0.state().adcs[self.0.index].1
    }
}

/// A DAC channel of a [`Board`].
#[derive(Debug, Clone)]
pub struct DacPin(Handle);

impl DacChannel for DacPin {
    fn bits(&self) -> u32 {
        self.0.state().dacs[self.0.index].dac.bits()
    }

    #[track_caller]
    fn write(&mut self, code: u16) {
        let mut state = self.0.state_mut();
        let output = &mut state.dacs[self.0.index];
        assert!(
            u32::from(code) <= output.dac.max_code(),
            "the code {code} does not fit in the {} bits of the DAC on the pin {:?}",
            output.dac.bits(),
            output.dac.pin()
        );
        output.code = Some(code);
        output.changed = true;
    }
}
