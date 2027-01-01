//! Co-simulation with Rust models of devices, with the `shared-ngspice` feature: a model of a
//! microcontroller (its firmware's control logic) reads the voltages of its pins and drives them
//! while ngspice simulates the circuit.
//!
//! - [`CosimDevice`] is the simulation-only part standing for the device in the test bench. Each
//!   pin has the electrical model of an output ([`OutputCharacteristics`]), of an input
//!   ([`InputCharacteristics`]) or both; outputs are driven by `EXTERNAL` sources that ngspice asks
//!   the model for.
//! - [`DevicePins`] is derived for a struct with a field for each pin of a device: the pins are then
//!   fields in the circuit and constants in the model, and a wrong name or direction is a compile error.
//! - [`DeviceModel`] is the model: [`DeviceModel::step`] is called at every accepted time point of
//!   the transient analysis with a [`DeviceIo`], which reads the pins and changes the outputs.
//! - [`SpiceDeck::run_with`] runs a deck with the models bound to the devices by name
//!   ([`DeviceModels`]), in the ngspice shared library ([`SharedNgspice`]). A model can also drive
//!   other devices, its peers ([`DeviceModels::with_peers`], [`Peer`]), to change them at once.
//! - [`DeviceBench`] runs the same models without a circuit and without ngspice, to test their logic
//!   in many cases, for a time or until a condition is true.
//! - [`FirmwareProcess`] runs a firmware as a program of its own, which a model exchanges bytes with.
//!
//! [`peripherals`] has models of common peripherals (ADC, DAC, PWM, periodic tasks) to build models
//! with.
//!
//! [`OutputCharacteristics`]: crate::spice::digital::OutputCharacteristics
//! [`InputCharacteristics`]: crate::spice::digital::InputCharacteristics
//! [`SharedNgspice`]: crate::spice::SharedNgspice

mod bench;
mod device;
pub mod peripherals;
mod pins;
mod process;
mod session;
mod supply;
mod typed;
mod warnings;

pub use bench::{BenchIo, BenchResult, DeviceBench};
pub use device::{ControlCharacteristics, CosimDevice, CosimPin, PinIndex};
pub use pins::{
    BidirectionalPinRef, DevicePin, DrivenPinRef, FedPins, LevelPinRef, PinRef, ReadPinRef,
    SupplyPinRef, direction,
};
pub use process::{FirmwareProcess, FirmwareProcessError};
pub(crate) use session::CosimSession;
use session::OutputWaves;
pub use supply::SupplyCharacteristics;
pub use typed::{DevicePins, PinCharacteristics, TypedDevice};
use warnings::{DeviceWarnings, with_warnings};

use crate::spice::{
    SharedNgspice, SpiceDeck,
    digital::Level,
    simulation::{Simulation, SimulationError},
};

/// The model of a device: the behavior behind the pins of a [`CosimDevice`].
pub trait DeviceModel {
    /// Called at every accepted time point of a transient analysis, from its first point on
    /// ([`DeviceIo::is_first_point`]), after the voltages of the pins have been read. Changes made
    /// through `io` take effect from this time point on; the state of the model should only change
    /// here.
    ///
    /// Between two calls the outputs keep what was set, so a change between accepted points
    /// needs a time point at that time: ask for one with [`DeviceIo::wake_at`].
    fn step(&mut self, io: &mut DeviceIo<'_>);
}

/// A model shared with the test, which keeps a clone to look at the model or change it during the
/// run (in the condition of [`DeviceBench::run_until`], in a firmware's test) and after it.
///
/// # Panics
/// The step panics if the model is borrowed when it is called: a borrow held across an `.await`
/// of a test, where the run goes on.
impl<T: DeviceModel + ?Sized> DeviceModel for std::rc::Rc<std::cell::RefCell<T>> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let Ok(mut model) = self.try_borrow_mut() else {
            panic!(
                "a shared model (`Rc<RefCell<_>>`) is borrowed while the run calls it at {:e} s: \
                 end the borrow before the next `.await`, as the run goes on there",
                io.time()
            );
        };
        model.step(io);
    }
}

/// What a pin is told to do.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Drive {
    Level(Level),
    Voltage(f64),
    /// The current of a supply.
    Current(f64),
}

/// The state of a pin during a run.
#[derive(Debug, Clone)]
pub(crate) struct PinState {
    pin: CosimPin,
    /// The voltage at the last accepted point, relative to the `gnd` pin of the device.
    voltage: f64,
    /// The level read at the last accepted point (inputs only).
    read: bool,
    /// The level read at the accepted point before (the same as `read` at the first point).
    previous: bool,
    /// Set by the model during [`DeviceModel::step`].
    request: Option<Drive>,
    /// The level the output was set to last, until it is set to a voltage.
    level: Option<Level>,
    /// What the pin drives (the current, for a supply), up to the last step; `None` for an input.
    waves: Option<OutputWaves>,
}

impl PinState {
    pub(crate) fn new(pin: CosimPin) -> Self {
        PinState {
            waves: OutputWaves::initial(&pin),
            pin,
            voltage: 0.0,
            read: false,
            previous: false,
            request: None,
            level: None,
        }
    }
}

/// The pins of a device during [`DeviceModel::step`].
///
/// Pins are given by the constants of the device ([`DevicePins`]), by name or by [`PinIndex`]
/// ([`PinRef`]). A name is looked up among the pins at every call; a model with many pins can look
/// them up once with [`CosimDevice::pin_index`] or [`DeviceIo::pin_index`].
///
/// The methods panic for a pin the device does not have, the input methods for a pin without
/// [`InputCharacteristics`] and the output methods for a pin without [`OutputCharacteristics`]
/// (a control is set with [`DeviceIo::set_voltage`] only, and a supply with
/// [`DeviceIo::set_supply_current`]). With a constant of the device the direction
/// is checked at compile time.
/// After a panic in a model, the analysis runs to its end without calling the models, with the
/// outputs of all devices back at the levels they start with, and `run_with` resumes the panic when
/// it ends.
///
/// [`InputCharacteristics`]: crate::spice::digital::InputCharacteristics
/// [`OutputCharacteristics`]: crate::spice::digital::OutputCharacteristics
pub struct DeviceIo<'a> {
    time: f64,
    first: bool,
    pins: &'a mut [PinState],
    wakes: &'a mut Vec<f64>,
    warnings: &'a mut DeviceWarnings,
    /// The peers of the model ([`DeviceModels::with_peers`]); `None` while taken.
    peers: &'a mut [Option<Peer>],
}

/// The pins of a peer device ([`DeviceModels::with_peers`]) at an accepted point, taken out of the
/// [`DeviceIo`] of the model with [`DeviceIo::take_peer`].
///
/// The pins are moved, not borrowed, so the model can hand them to the parts of itself that drive
/// them (e.g. the model of a chip on a bus) and use its own pins meanwhile. They must be given back
/// with [`DeviceIo::return_peer`] before [`DeviceModel::step`] returns.
#[derive(Debug)]
pub struct Peer {
    /// The index of the device in the session.
    device: usize,
    name: String,
    time: f64,
    first: bool,
    pins: Vec<PinState>,
    wakes: Vec<f64>,
    warnings: DeviceWarnings,
}

impl Peer {
    /// The name of the device.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The pins of the device, as a model of its own would have them: changes take effect from
    /// this accepted point on, and [`DeviceIo::wake_at`] asks for a time point as for the model.
    /// [`DeviceIo::is_first_point`] is true at the first point of the analysis.
    pub fn io(&mut self) -> DeviceIo<'_> {
        DeviceIo {
            time: self.time,
            first: self.first,
            pins: &mut self.pins,
            wakes: &mut self.wakes,
            warnings: &mut self.warnings,
            peers: &mut [],
        }
    }
}

impl DeviceIo<'_> {
    /// Takes the pins of the peer device `name` out ([`Peer`]), to read and drive them in this
    /// step; give them back with [`DeviceIo::return_peer`] before the step returns.
    ///
    /// # Panics
    /// If the model has no peer named `name` or it is taken (a [`Peer`] has no peers).
    #[track_caller]
    pub fn take_peer(&mut self, name: &str) -> Peer {
        let slot = self
            .peers
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|peer| peer.name == name));
        let Some(slot) = slot else {
            let names: Vec<&str> = self.peers.iter().flatten().map(Peer::name).collect();
            panic!("no peer device {name:?} to take (not taken: {names:?})");
        };
        slot.take().expect("found")
    }

    /// Gives back the pins of a peer taken with [`DeviceIo::take_peer`].
    ///
    /// # Panics
    /// If no peer of the model is taken.
    #[track_caller]
    pub fn return_peer(&mut self, peer: Peer) {
        // The session matches the peers by device after the step, so any empty slot will do.
        let Some(slot) = self.peers.iter_mut().find(|slot| slot.is_none()) else {
            panic!("the peer {:?} is not taken from this model", peer.name);
        };
        *slot = Some(peer);
    }

    /// The time of the accepted point, in seconds.
    pub fn time(&self) -> f64 {
        self.time
    }

    /// Whether this is the first accepted point of the transient analysis: at time 0, or one time
    /// step of ngspice after it in an analysis with `uic`
    /// ([`Tran::with_uic`](crate::spice::analysis::Tran::with_uic)), which has no point at time 0.
    /// A run with several analyses starts over at each: reset the state of the model here.
    pub fn is_first_point(&self) -> bool {
        self.first
    }

    /// The index of the pin named `name` (case-insensitive), as [`CosimDevice::pin_index`].
    ///
    /// # Panics
    /// If the device has no such pin.
    #[track_caller]
    pub fn pin_index(&self, name: &str) -> PinIndex {
        PinIndex(self.index_of(name))
    }

    #[track_caller]
    fn index_of(&self, pin: impl PinRef) -> usize {
        pin.index_in(self.pins.iter().map(|state| &state.pin))
            .unwrap_or_else(|pin| {
                let names: Vec<&str> = self.pins.iter().map(|p| p.pin.name.as_str()).collect();
                panic!("the device has no pin {pin} (pins: {names:?})")
            })
    }

    #[track_caller]
    fn state(&self, pin: impl PinRef) -> &PinState {
        &self.pins[self.index_of(pin)]
    }

    #[track_caller]
    fn input(&self, pin: impl PinRef) -> &PinState {
        let state = self.state(pin);
        assert!(
            state.pin.input.is_some(),
            "the pin {:?} is not an input",
            state.pin.name
        );
        state
    }

    /// The voltage of the pin relative to the `gnd` pin of the device.
    #[track_caller]
    pub fn voltage(&self, pin: impl PinRef) -> f64 {
        self.state(pin).voltage
    }

    /// The level the input reads, with the thresholds and hysteresis of its
    /// [`InputCharacteristics`](crate::spice::digital::InputCharacteristics).
    ///
    /// # Panics
    /// If the pin has no input characteristics.
    #[track_caller]
    pub fn read(&self, pin: impl ReadPinRef) -> bool {
        self.input(pin).read
    }

    /// Whether the input reads high now and read low at the accepted point before. Always false
    /// at the first point of the analysis.
    ///
    /// # Panics
    /// As [`DeviceIo::read`].
    #[track_caller]
    pub fn rose(&self, pin: impl ReadPinRef) -> bool {
        let state = self.input(pin);
        state.read && !state.previous
    }

    /// Whether the input reads low now and read high at the accepted point before. Always false
    /// at the first point of the analysis.
    ///
    /// # Panics
    /// As [`DeviceIo::read`].
    #[track_caller]
    pub fn fell(&self, pin: impl ReadPinRef) -> bool {
        let state = self.input(pin);
        !state.read && state.previous
    }

    /// The levels the inputs read as a number: the first pin is bit 0 (the least significant).
    ///
    /// # Panics
    /// If there are more than 32 pins, or as [`DeviceIo::read`].
    #[track_caller]
    pub fn read_bus<P: ReadPinRef>(&self, pins: impl IntoIterator<Item = P>) -> u32 {
        let mut value = 0;
        for (bit, pin) in pins.into_iter().enumerate() {
            assert!(bit < 32, "a bus has at most 32 pins");
            value |= u32::from(self.read(pin)) << bit;
        }
        value
    }

    /// Drives the outputs to the bits of `value`: the first pin to bit 0 (the least significant),
    /// `High` for 1 and `Low` for 0.
    ///
    /// # Panics
    /// If there are more than 32 pins, `value` does not fit in them, or as [`DeviceIo::set`].
    #[track_caller]
    pub fn set_bus<P: LevelPinRef>(&mut self, pins: impl IntoIterator<Item = P>, value: u32) {
        let indices: Vec<usize> = pins.into_iter().map(|pin| self.index_of(pin)).collect();
        let count = indices.len();
        assert!(count <= 32, "a bus has at most 32 pins: {count}");
        assert!(
            count == 32 || value >> count == 0,
            "the value {value:#x} does not fit in {count} pins"
        );
        for (bit, index) in indices.into_iter().enumerate() {
            self.set(PinIndex(index), Level::from(value >> bit & 1 == 1));
        }
    }

    /// Drives the output to a level, with the edges of its
    /// [`OutputCharacteristics`](crate::spice::digital::OutputCharacteristics).
    #[track_caller]
    pub fn set(&mut self, pin: impl LevelPinRef, level: Level) {
        self.request(pin, Drive::Level(level));
    }

    /// Drives the output to a voltage between its `low` and `high` levels (e.g. a DAC), changing
    /// at the rate of its edges; or sets a control ([`CosimDevice::control`]) to any finite
    /// voltage, ramping to it in its transition time.
    ///
    /// # Panics
    /// If `voltage` is not between the levels of an output or not finite, or the pin is neither
    /// an output nor a control.
    #[track_caller]
    pub fn set_voltage(&mut self, pin: impl DrivenPinRef, voltage: f64) {
        let index = self.index_of(pin);
        let state = &mut self.pins[index];
        if state.pin.control.is_some() {
            assert!(
                voltage.is_finite(),
                "the voltage of the control {:?} must be finite: {voltage}",
                state.pin.name
            );
            state.request = Some(Drive::Voltage(voltage));
        } else {
            self.request(PinIndex(index), Drive::Voltage(voltage));
        }
    }

    /// Sets the current the device itself draws from the supply, in amperes, ramping to it in the
    /// transition time of its [`SupplyCharacteristics`]. The currents out of the outputs that the supply
    /// feeds come on top of it: leave them out.
    ///
    /// # Panics
    /// If the pin is not a supply, or `amps` is negative or not finite.
    #[track_caller]
    pub fn set_supply_current(&mut self, pin: impl SupplyPinRef, amps: f64) {
        let index = self.index_of(pin);
        let state = &mut self.pins[index];
        let name = &state.pin.name;
        assert!(
            state.pin.supply.is_some(),
            "the pin {name:?} is not a supply"
        );
        assert!(
            amps.is_finite() && amps >= 0.0,
            "the current of the supply {name:?} must be finite and not negative: {amps}"
        );
        state.request = Some(Drive::Current(amps));
    }

    /// The voltages the pin can be driven to: between the levels of an output, any (`None`) for a
    /// control.
    ///
    /// # Panics
    /// If the pin is neither an output nor a control.
    #[track_caller]
    fn drive_range(&self, pin: impl PinRef) -> Option<(f64, f64)> {
        let pin = &self.state(pin).pin;
        if pin.control.is_some() {
            return None;
        }
        assert!(
            pin.supply.is_none(),
            "the pin {:?} is a supply: set its current with `set_supply_current`",
            pin.name
        );
        let Some(output) = &pin.output else {
            panic!("the pin {:?} is not an output", pin.name);
        };
        Some((output.low.min(output.high), output.low.max(output.high)))
    }

    #[track_caller]
    fn request(&mut self, pin: impl PinRef, drive: Drive) {
        let index = self.index_of(pin);
        let range = self.drive_range(PinIndex(index));
        let state = &mut self.pins[index];
        let Some((low, high)) = range else {
            panic!(
                "the pin {:?} is a control: set its voltage with `set_voltage`",
                state.pin.name
            );
        };
        if let Drive::Voltage(voltage) = drive {
            assert!(
                (low..=high).contains(&voltage),
                "the voltage of the pin {:?} must be between {low} V and {high} V: {voltage}",
                state.pin.name
            );
        }
        state.request = Some(drive);
    }

    /// When the edges of the outputs set to a level in this step end (the latest of them), if any
    /// has an edge: the other models read the new levels from then on, at the accepted point that
    /// every edge has at its end. `None` if no output was set ([`DeviceIo::set`],
    /// [`DeviceIo::set_bus`]), or only to the level it has already.
    ///
    /// For a model that carries out something for another one within a step, as a chip does a bus
    /// transaction of a firmware, and lets it go on only when it can see the result. Voltages
    /// ([`DeviceIo::set_voltage`]) are not included: the output of a DAC settles on its own.
    pub fn levels_settle_at(&self) -> Option<f64> {
        let ends = self.pins.iter().filter_map(|state| {
            let (Some(Drive::Level(level)), Some(waves)) = (state.request, &state.waves) else {
                return None;
            };
            waves.level_settles_at(&state.pin, self.time, level)
        });
        ends.reduce(f64::max)
    }

    /// Asks for an accepted time point at `time` (a breakpoint of ngspice), so that the model is
    /// called then. Times not after the current one are ignored, and so are times at or after
    /// the stop time of the transient analysis or less than a billionth of it before (the analysis
    /// ends with a point at the stop time anyway, which [`reached`](peripherals::reached) takes as
    /// reaching them): ngspice would take such a breakpoint for the one at the stop time and fail
    /// with "Timestep too small". The stop time is read from the `tran` commands of the deck;
    /// with a stop time that is not a number (a variable), times near it are asked for as they are.
    pub fn wake_at(&mut self, time: f64) {
        if time > self.time {
            self.wakes.push(time);
        }
    }

    /// Gives a warning about the run, for what may be intended or does not stop the model: a use
    /// of a chip against its datasheet, a value out of its range. A test reads it in the result,
    /// [`Simulation::warnings`] or [`BenchResult::warnings`], with the name of the device (that of
    /// the peer for [`Peer::io`]) and the time before it; an error that ends a run in
    /// [`SimulationError::Cosimulation`] has the warnings before it in its reason. It is also logged
    /// at once with [`log::warn!`], which shows it if the run ends with a panic.
    ///
    /// The same message of a device is given once per run, at its first time, so a model can call
    /// this at every point. Leave out what differs at each call (the time is added): only the first
    /// 20 different messages of a device are kept, and one more warning tells how many times it gave
    /// others.
    pub fn warn(&mut self, message: impl AsRef<str>) {
        self.warnings.add(self.time, message.as_ref());
    }
}

/// A model and the devices it drives.
pub(crate) struct ModelBinding<'a> {
    pub(crate) device: String,
    pub(crate) peers: Vec<String>,
    pub(crate) model: &'a mut dyn DeviceModel,
}

/// The models of a run, bound to [`CosimDevice`]s by name.
#[derive(Default)]
pub struct DeviceModels<'a> {
    models: Vec<ModelBinding<'a>>,
}

impl<'a> DeviceModels<'a> {
    /// No models; add them with [`DeviceModels::with`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `model` to the device named `name`. It may be borrowed for a shorter time than the
    /// models bound before, so a function given `DeviceModels` can add a model of its own.
    pub fn with<'b>(
        self,
        name: impl Into<String>,
        model: &'b mut dyn DeviceModel,
    ) -> DeviceModels<'b>
    where
        'a: 'b,
    {
        self.with_peers(name, &[] as &[&str], model)
    }

    /// Binds `model` to the device named `name` and gives it the pins of the devices named in
    /// `peers` too, which have no model of their own: [`DeviceIo::take_peer`].
    ///
    /// The models are called in the order of the devices in the netlist, each after the voltages
    /// of all pins are read, and a change of an output is seen by the other models at the next
    /// accepted point. A model that drives several devices changes them all at once: e.g. the
    /// model of a microcontroller that reads an ADC chip and writes a DAC chip on a bus sees the
    /// input of the ADC at this point and changes the output of the DAC from this point on,
    /// whatever the order of the devices.
    pub fn with_peers<'b, S: AsRef<str>>(
        self,
        name: impl Into<String>,
        peers: &[S],
        model: &'b mut dyn DeviceModel,
    ) -> DeviceModels<'b>
    where
        'a: 'b,
    {
        // A `&'a mut dyn` in a `Vec` is not shortened to `'b` by itself, only one by one.
        let shortened = self.models.into_iter().map(|binding| ModelBinding {
            device: binding.device,
            peers: binding.peers,
            model: binding.model,
        });
        let added = ModelBinding {
            device: name.into(),
            peers: peers.iter().map(|peer| peer.as_ref().to_string()).collect(),
            model,
        };
        DeviceModels {
            models: shortened.chain([added]).collect(),
        }
    }
}

impl SharedNgspice {
    /// Runs the deck with the models of its [`CosimDevice`]s. Every device needs a model or is a
    /// peer of one ([`DeviceModels::with_peers`]), and every model a device.
    ///
    /// # Errors
    /// [`SimulationError::Cosimulation`] if the models do not match the devices (including a peer
    /// that has a model of its own or is a peer of two models) or the results
    /// lack the node of a device's pin (a `save` leaving it out), even if ngspice also failed,
    /// and the errors of [`SharedNgspice::run`].
    ///
    /// # Panics
    /// Resumes a panic of a model after the run.
    pub fn run_with(
        &self,
        deck: &SpiceDeck,
        models: DeviceModels<'_>,
    ) -> Result<Simulation, SimulationError> {
        let mut session = CosimSession::new(
            deck.netlist().cosim_devices(),
            models.models,
            deck.transients(),
        )
        .map_err(|reason| SimulationError::Cosimulation { reason, dir: None })?;
        let mut result = self.run_session(deck, Some(&mut session));
        if let Ok(simulation) = &mut result {
            simulation.add_warnings(session.warnings());
        }
        // The error of the session comes first: an error of ngspice may follow from it.
        let Some(reason) = session.take_error() else {
            return result;
        };
        let dir = match result {
            Ok(simulation) => Some(simulation.keep_dir()),
            Err(SimulationError::Ngspice { dir, .. }) => Some(dir),
            Err(_) => None,
        };
        let reason = with_warnings(reason, &session.warnings());
        Err(SimulationError::Cosimulation { reason, dir })
    }
}

impl SpiceDeck {
    /// Runs the deck with the models of its [`CosimDevice`]s in the ngspice shared library
    /// ([`SharedNgspice::default`]).
    ///
    /// # Errors
    /// See [`SharedNgspice::run_with`].
    ///
    /// # Panics
    /// See [`SharedNgspice::run_with`].
    pub fn run_with(&self, models: DeviceModels<'_>) -> Result<Simulation, SimulationError> {
        SharedNgspice::default().run_with(self, models)
    }
}

/// A [`CosimDevice`] in a netlist: its element (`XU1`) and the nodes of its pins, in the order of
/// [`CosimDevice::pins`] followed by `gnd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CosimInstance {
    pub(crate) element: String,
    pub(crate) nodes: Vec<String>,
    pub(crate) device: CosimDevice,
}

#[cfg(test)]
mod tests;
