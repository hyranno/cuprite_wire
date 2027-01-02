//! Runs device models without a circuit ([`DeviceBench`]).

use std::collections::{BTreeMap, BTreeSet};

use super::{
    CosimDevice, CosimInstance, CosimPin, CosimSession, DeviceModels, PinRef, SupplyPinRef,
    peripherals::reached, session::near_stop, warnings::with_warnings,
};
use crate::spice::{
    GROUND, SimulationError, analysis::is_positive, deck::TransientCommand,
    digital::HIZ_RESISTANCE, measure::Signal, shared::Session,
};

/// The number of time points in a row that [`reached`] takes as one time, after which a run is
/// stopped: far more than the models ask for at one time, and reached at once.
const STALLED_POINTS: usize = 1000;

/// The default of [`DeviceBench::with_max_points`].
const MAX_POINTS: usize = 10_000_000;

/// Runs the models of [`CosimDevice`]s without a circuit and without ngspice: the devices are
/// connected to each other with wires, and a closure gives the voltages of the other pins.
///
/// The models are those of a co-simulation ([`SpiceDeck::run_with`]), unchanged, and see the same:
/// the first point at time 0, the edges of the outputs, the thresholds of the inputs, a change of
/// an output at the next time point. There are time points only where something happens (the ends of
/// the edges, the times asked for with `wake_at`, the stop time), so a run is fast enough for tests of
/// hundreds of cases: the errors and timeouts of a driver, a power loss at every moment. The ngspice
/// shared library is not needed.
///
/// ```
/// use cuprite_wire::spice::{
///     cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels},
///     digital::{InputCharacteristics, OutputCharacteristics},
/// };
///
/// /// Lights the LED while the sensor gives more than 1 V.
/// struct Firmware;
/// impl DeviceModel for Firmware {
///     fn step(&mut self, io: &mut DeviceIo<'_>) {
///         let on = io.voltage("sensor") > 1.0;
///         io.set("led", on.into());
///     }
/// }
///
/// let bench = DeviceBench::new([CosimDevice::new("mcu")
///     .input("sensor", InputCharacteristics::cmos(3.3))
///     .output("led", OutputCharacteristics::cmos(3.3))]);
/// let mut firmware = Firmware;
/// let result = bench.run(3e-3, DeviceModels::new().with("mcu", &mut firmware), |io| {
///     io.wake_at(1e-3);
///     let volts = if io.time() < 1e-3 { 0.5 } else { 1.5 };
///     io.set_voltage("mcu", "sensor", volts);
/// })?;
/// let led = result.signal("mcu", "led");
/// assert_eq!(led.value_at(0.5e-3), Some(0.0));
/// assert_eq!(led.value_at(2e-3), Some(3.3));
/// # Ok::<(), cuprite_wire::spice::SimulationError>(())
/// ```
///
/// # The voltages
///
/// The `gnd` pins of all the devices are one ground. At every time point the voltage of a net (the
/// pins connected with [`DeviceBench::connect`]) is what the pins on it make of it as a divider:
/// the outputs behind their output resistance ([`HIZ_RESISTANCE`] in `HiZ`), and the pull resistors
/// and the leakage of the inputs. So an open-drain output with a pull-up works, and two outputs
/// driving against each other give a voltage in between. A control is the voltage of its net, and
/// so is a voltage set by the closure. Capacitances are ignored: there are no time constants, only
/// the edges of the outputs. Simulate the circuit for anything else.
///
/// A supply needs a voltage like any other pin, and its current does not change it. The result has the
/// current the model sets ([`BenchResult::supply_current`]).
///
/// [`SpiceDeck::run_with`]: crate::spice::SpiceDeck::run_with
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceBench {
    devices: Vec<CosimDevice>,
    /// The net of each pin of each device, in `0..net_count`.
    nets: Vec<Vec<usize>>,
    net_count: usize,
    max_points: usize,
}

impl DeviceBench {
    /// A bench with `devices`, whose pins are not connected. The models are called in this order.
    ///
    /// # Panics
    /// If two devices have the same name, or a device has supplies and an output does not belong to
    /// exactly one of them ([`CosimDevice::supply`]).
    #[track_caller]
    pub fn new(devices: impl IntoIterator<Item = CosimDevice>) -> Self {
        let devices: Vec<CosimDevice> = devices.into_iter().collect();
        for (index, device) in devices.iter().enumerate() {
            assert!(
                devices[..index]
                    .iter()
                    .all(|other| other.name() != device.name()),
                "the bench has the device {:?} more than once",
                device.name()
            );
            device.supplies_of_outputs();
        }
        let mut pins = 0..;
        let nets: Vec<Vec<usize>> = devices
            .iter()
            .map(|device| pins.by_ref().take(device.pins().len()).collect())
            .collect();
        DeviceBench {
            net_count: nets.iter().map(Vec::len).sum(),
            devices,
            nets,
            max_points: MAX_POINTS,
        }
    }

    /// Connects two pins, each given by its device and the pin ([`PinRef`]), with a wire. Connect more pins to
    /// one net by connecting each to a pin on it.
    ///
    /// # Panics
    /// If there is no such device or pin (`gnd` is not one: the devices have a common ground), or
    /// the wire connects two controls, which are ideal voltage sources.
    #[track_caller]
    pub fn connect(mut self, a: (&str, impl PinRef), b: (&str, impl PinRef)) -> Self {
        let (net_a, net_b) = (self.net(a.0, a.1), self.net(b.0, b.1));
        if net_a == net_b {
            return self;
        }
        if let (Some(a), Some(b)) = (self.control(net_a), self.control(net_b)) {
            panic!(
                "the wire connects two controls, which are ideal voltage sources: {a:?} and {b:?}"
            );
        }
        let (kept, removed) = (net_a.min(net_b), net_a.max(net_b));
        for net in self.nets.iter_mut().flatten() {
            if *net == removed {
                *net = kept;
            } else if *net > removed {
                *net -= 1;
            }
        }
        self.net_count -= 1;
        self
    }

    /// Sets the number of time points after which a run is stopped with an error, 10 million by
    /// default: a run with more is likely an oscillation, such as an output inverted back to an
    /// input of its own device, which goes on at every edge.
    ///
    /// # Panics
    /// If `max_points` is less than 2, the first point and the one at the stop time.
    #[track_caller]
    pub fn with_max_points(mut self, max_points: usize) -> Self {
        assert!(
            max_points >= 2,
            "a run has at least 2 time points: {max_points}"
        );
        self.max_points = max_points;
        self
    }

    /// Runs `models` from power-on at time 0 to `stop` seconds. `drive` is called at every time
    /// point, before the models, to give the voltages that do not come from the devices
    /// ([`BenchIo`]).
    ///
    /// A check in a model (an `assert!` after some steps) that the run does not reach before `stop`
    /// passes unnoticed: use [`DeviceBench::run_until`] for a test with an end of its own.
    ///
    /// The models are borrowed, so they can be run again: a run stopped early and another one is a
    /// power loss and the next power-on, with what the models keep (the contents of a memory).
    /// As in a co-simulation, the pins start over and [`DeviceIo::is_first_point`] is true at the
    /// first point of each run.
    ///
    /// # Errors
    /// [`SimulationError::Cosimulation`] if the models do not match the devices (as
    /// [`SharedNgspice::run_with`]), nothing gives the voltage of a pin, the time does not go on (a
    /// model that asks again and again for the next instant), or there are more time points than
    /// [`DeviceBench::with_max_points`]. The reason ends with the warnings the models gave before
    /// ([`DeviceIo::warn`](super::DeviceIo::warn)).
    ///
    /// # Panics
    /// If `stop` is not finite and positive. A panic of a model or of `drive` is passed on.
    ///
    /// [`DeviceIo::is_first_point`]: super::DeviceIo::is_first_point
    /// [`SharedNgspice::run_with`]: crate::spice::SharedNgspice::run_with
    #[track_caller]
    pub fn run(
        &self,
        stop: f64,
        models: DeviceModels<'_>,
        drive: impl FnMut(&mut BenchIo<'_>),
    ) -> Result<BenchResult, SimulationError> {
        assert!(
            is_positive(stop),
            "the stop time of a run must be finite and positive: {stop}"
        );
        self.try_run(stop, models, drive, || false)
            .map(|(result, _)| result)
            .map_err(|reason| SimulationError::Cosimulation { reason, dir: None })
    }

    /// Runs `models` from power-on as [`DeviceBench::run`] does, until `done` is true. It is asked
    /// at every time point, after the models, and the run ends at the first point where it is
    /// true. A run where it is not true by `limit` seconds is an error, so a test that does not get
    /// to its end fails, whatever the limit; make it generous, as only a failing run takes it all.
    ///
    /// As the models are borrowed, `done` reads what they share with it, such as a `Cell`:
    ///
    /// ```
    /// use std::cell::Cell;
    /// use cuprite_wire::spice::cosim::{
    ///     CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels,
    /// };
    ///
    /// /// Does a step of its work every 10 us.
    /// struct Worker<'a> {
    ///     steps: &'a Cell<u32>,
    /// }
    /// impl DeviceModel for Worker<'_> {
    ///     fn step(&mut self, io: &mut DeviceIo<'_>) {
    ///         self.steps.set(self.steps.get() + 1);
    ///         io.wake_at(io.time() + 10e-6);
    ///     }
    /// }
    ///
    /// let bench = DeviceBench::new([CosimDevice::new("mcu")]);
    /// let steps = Cell::new(0);
    /// let mut worker = Worker { steps: &steps };
    /// let models = DeviceModels::new().with("mcu", &mut worker);
    /// let result = bench.run_until(1.0, models, |_| {}, || steps.get() == 4)?;
    /// assert_eq!(result.times().len(), 4); // at 0, 10, 20 and 30 us
    /// # Ok::<(), cuprite_wire::spice::SimulationError>(())
    /// ```
    ///
    /// An output changed at the last point is not seen in the result, whose signals end there
    /// before its edge: to measure it, let `done` be true at a later point.
    ///
    /// # Errors
    /// [`SimulationError::Cosimulation`] if `done` is not true by `limit`, and as
    /// [`DeviceBench::run`].
    ///
    /// # Panics
    /// If `limit` is not finite and positive. A panic of a model, of `drive` or of `done` is passed
    /// on.
    #[track_caller]
    pub fn run_until(
        &self,
        limit: f64,
        models: DeviceModels<'_>,
        drive: impl FnMut(&mut BenchIo<'_>),
        done: impl FnMut() -> bool,
    ) -> Result<BenchResult, SimulationError> {
        assert!(
            is_positive(limit),
            "the time limit of a run must be finite and positive: {limit}"
        );
        self.try_run(limit, models, drive, done)
            .and_then(|(result, done)| {
                if done {
                    return Ok(result);
                }
                let reason = format!(
                    "the run was not done by its limit of {limit:e} s (the condition of \
                     `run_until` was never true, or the future of `block_on` did not \
                     complete): what it waits for does not happen, or the limit is too short"
                );
                Err(with_warnings(reason, &result.warnings))
            })
            .map_err(|reason| SimulationError::Cosimulation { reason, dir: None })
    }

    /// Runs until `done` is true or to `stop`; also returns whether `done` was.
    fn try_run(
        &self,
        stop: f64,
        models: DeviceModels<'_>,
        drive: impl FnMut(&mut BenchIo<'_>),
        done: impl FnMut() -> bool,
    ) -> Result<(BenchResult, bool), String> {
        let transient = TransientCommand {
            stop: Some(stop),
            starts_after_zero: false,
        };
        let mut session = CosimSession::new(&self.instances(), models.models, vec![transient])?;
        let result = self.run_session(&mut session, stop, drive, done);
        let warnings = session.warnings();
        match result {
            Ok((result, done)) => Ok((BenchResult { warnings, ..result }, done)),
            Err(reason) => Err(with_warnings(reason, &warnings)),
        }
    }

    /// [`DeviceBench::try_run`] with the models in `session`, without their warnings.
    fn run_session(
        &self,
        session: &mut CosimSession<'_>,
        stop: f64,
        mut drive: impl FnMut(&mut BenchIo<'_>),
        mut done: impl FnMut() -> bool,
    ) -> Result<(BenchResult, bool), String> {
        let vectors: Vec<String> = (0..self.net_count)
            .map(net_node)
            .chain(["time".to_string()])
            .collect();
        session.begin_plot("tran1", &vectors);

        let mut result = BenchResult {
            bench: self.clone(),
            times: Vec::new(),
            volts: vec![Vec::new(); self.net_count],
            supply_currents: self.supplies().map(|key| (key, Vec::new())).collect(),
            warnings: Vec::new(),
        };
        let mut pending = PendingTimes::default();
        let mut time = 0.0;
        loop {
            let mut nets = self.solve(session, time);
            drive(&mut BenchIo {
                bench: self,
                time,
                stop,
                nets: &mut nets,
                pending: &mut pending,
            });
            let Some(mut values) = nets.iter().copied().collect::<Option<Vec<f64>>>() else {
                return Err(self.undriven(&nets, time));
            };
            for (volts, &value) in result.volts.iter_mut().zip(&values) {
                volts.push(value);
            }
            for (&(device, pin), amps) in &mut result.supply_currents {
                amps.extend(session.output(device, pin, time).map(|(amps, _)| amps));
            }
            result.times.push(time);
            values.push(time);
            session.accepted(&values, &mut |time| pending.add(time));
            if let Some(reason) = session.take_error() {
                return Err(reason);
            }
            let done = done();
            if done || time >= stop {
                return Ok((result, done));
            }
            self.check_progress(&result.times)?;
            time = pending.next_after(time).unwrap_or(stop);
        }
    }

    /// The devices as a netlist has them.
    fn instances(&self) -> Vec<CosimInstance> {
        self.devices
            .iter()
            .zip(&self.nets)
            .enumerate()
            .map(|(index, (device, nets))| CosimInstance {
                element: format!("XU{}", index + 1),
                nodes: nets
                    .iter()
                    .map(|&net| net_node(net))
                    .chain([GROUND.to_string()])
                    .collect(),
                device: device.clone(),
            })
            .collect()
    }

    /// The voltage of each net as the pins on it give it; `None` if none of them does.
    fn solve(&self, session: &CosimSession<'_>, time: f64) -> Vec<Option<f64>> {
        let mut loads = vec![NetLoad::default(); self.net_count];
        for (d, nets) in self.nets.iter().enumerate() {
            for (p, (&net, pin)) in nets.iter().zip(self.devices[d].pins()).enumerate() {
                if pin.supply.is_some() {
                    continue; // What the pin drives is its current.
                }
                let load = &mut loads[net];
                if let Some((drive, enable)) = session.output(d, p, time) {
                    match (&pin.output, enable) {
                        (Some(output), Some(enable)) => {
                            // As the switch of the output stage.
                            let closed = enable > 0.5;
                            load.add_resistor(
                                drive,
                                if closed {
                                    output.resistance
                                } else {
                                    HIZ_RESISTANCE
                                },
                            );
                        }
                        _ => load.ideal = Some(drive),
                    }
                }
                if let Some(input) = &pin.input {
                    load.current -= input.leakage;
                    if let Some(pull) = input.pull {
                        load.add_resistor(pull.voltage, pull.resistance);
                    }
                }
            }
        }
        loads.iter().map(NetLoad::voltage).collect()
    }

    /// Why a run cannot go on at `time`, where some of `nets` have no voltage.
    fn undriven(&self, nets: &[Option<f64>], time: f64) -> String {
        let pins: Vec<String> = self
            .pins()
            .filter(|&(_, _, net)| nets[net].is_none())
            .map(|(device, pin, _)| format!("{:?} of {:?}", pin.name, device.name()))
            .collect();
        format!(
            "nothing gives the voltage of the pins {} at {time:e} s: connect them to an output, \
             give them a pull resistor, or set their voltage in the closure at every time point",
            pins.join(", ")
        )
    }

    /// Fails if the time does not go on or there are too many points.
    fn check_progress(&self, times: &[f64]) -> Result<(), String> {
        let count = times.len();
        let time = times[count - 1];
        if count > STALLED_POINTS && reached(times[count - 1 - STALLED_POINTS], time) {
            return Err(format!(
                "the time does not go on from {time:e} s: the last {STALLED_POINTS} time points are \
                 at this time (a model or the closure asks for a time just after the current one \
                 with `wake_at` at every point)"
            ));
        }
        if count >= self.max_points {
            return Err(format!(
                "the run has {count} time points at {time:e} s, the most allowed \
                 (`DeviceBench::with_max_points`)"
            ));
        }
        Ok(())
    }

    /// The pins of all the devices with their nets.
    fn pins(&self) -> impl Iterator<Item = (&CosimDevice, &CosimPin, usize)> {
        self.devices.iter().zip(&self.nets).flat_map(|(d, nets)| {
            let pins = d.pins().iter().zip(nets);
            pins.map(move |(pin, &net)| (d, pin, net))
        })
    }

    /// The indices of the supplies: of the device and of the pin.
    fn supplies(&self) -> impl Iterator<Item = (usize, usize)> {
        self.devices.iter().enumerate().flat_map(|(d, device)| {
            let pins = device.pins().iter().enumerate();
            pins.filter(|(_, pin)| pin.supply.is_some())
                .map(move |(p, _)| (d, p))
        })
    }

    /// The control on `net`, if any: its device and its pin.
    fn control(&self, net: usize) -> Option<(&str, &str)> {
        self.pins()
            .find(|(_, pin, n)| *n == net && pin.control.is_some())
            .map(|(device, pin, _)| (device.name(), pin.name.as_str()))
    }

    #[track_caller]
    fn net(&self, device: &str, pin: impl PinRef) -> usize {
        let (device, pin) = self.find(device, pin);
        self.nets[device][pin]
    }

    /// The indices of the device named `device` and of its pin.
    #[track_caller]
    fn find(&self, device: &str, pin: impl PinRef) -> (usize, usize) {
        let Some(index) = self.devices.iter().position(|d| d.name() == device) else {
            let names: Vec<&str> = self.devices.iter().map(CosimDevice::name).collect();
            panic!("the bench has no device {device:?} (devices: {names:?})");
        };
        (index, self.devices[index].index_of(pin))
    }
}

/// The name of the vector of a net.
fn net_node(net: usize) -> String {
    format!("n{net}")
}

/// What the pins on a net do to its voltage.
#[derive(Debug, Clone, Default)]
struct NetLoad {
    /// The voltage of the first resistor, which the currents are relative to: a net with one
    /// output is exactly at its voltage, without a rounding error.
    base: Option<f64>,
    /// The current into the net at the voltage `base`.
    current: f64,
    conductance: f64,
    /// The voltage of a control.
    ideal: Option<f64>,
}

impl NetLoad {
    /// A resistor of `resistance` ohms to `volts`.
    fn add_resistor(&mut self, volts: f64, resistance: f64) {
        let base = *self.base.get_or_insert(volts);
        self.current += (volts - base) / resistance;
        self.conductance += 1.0 / resistance;
    }

    fn voltage(&self) -> Option<f64> {
        let divider = || Some(self.base? + self.current / self.conductance);
        self.ideal.or_else(divider)
    }
}

/// The time points asked for. Each is kept once, so asking for a time at every point does not add
/// up.
#[derive(Debug, Default)]
struct PendingTimes {
    /// The bits of the times, which sort as the times do since these are not negative.
    bits: BTreeSet<u64>,
}

impl PendingTimes {
    /// Adds `time`, which must be positive.
    fn add(&mut self, time: f64) {
        self.bits.insert(time.to_bits());
    }

    /// Takes out the first time after `time`, dropping those before it.
    fn next_after(&mut self, time: f64) -> Option<f64> {
        std::iter::from_fn(|| self.bits.pop_first())
            .map(f64::from_bits)
            .find(|&next| next > time)
    }
}

/// The nets of a [`DeviceBench`] at a time point, for the closure `drive` of
/// [`DeviceBench::run`].
///
/// The methods panic for a device or a pin the bench does not have.
#[derive(Debug)]
pub struct BenchIo<'a> {
    bench: &'a DeviceBench,
    time: f64,
    stop: f64,
    nets: &'a mut [Option<f64>],
    pending: &'a mut PendingTimes,
}

impl BenchIo<'_> {
    /// The time of the point, in seconds.
    pub fn time(&self) -> f64 {
        self.time
    }

    /// The voltage of the pin at this point, as the devices give it or as set before with
    /// [`BenchIo::set_voltage`]; `None` if nothing gives it yet.
    #[track_caller]
    pub fn voltage(&self, device: &str, pin: impl PinRef) -> Option<f64> {
        self.nets[self.bench.net(device, pin)]
    }

    /// Holds the pin, and those connected to it, at `volts` at this time point, whatever the
    /// devices drive it to.
    ///
    /// It is for this point only: set the voltage at every point where it is held. Between two points
    /// the models are not called; for a change at a certain time ask for a point there with
    /// [`BenchIo::wake_at`].
    ///
    /// # Panics
    /// If `volts` is not finite, or a control is on the net, which is an ideal voltage source too.
    #[track_caller]
    pub fn set_voltage(&mut self, device: &str, pin: impl PinRef, volts: f64) {
        let (device, pin) = self.bench.find(device, pin);
        let net = self.bench.nets[device][pin];
        let device = &self.bench.devices[device];
        let (pin, device) = (&device.pins()[pin].name, device.name());
        assert!(
            volts.is_finite(),
            "the voltage of the pin {pin:?} of the device {device:?} must be finite: {volts}"
        );
        if let Some(control) = self.bench.control(net) {
            panic!(
                "the voltage of the pin {pin:?} of the device {device:?} is that of the control \
                 {control:?}"
            );
        }
        self.nets[net] = Some(volts);
    }

    /// Asks for a time point at `time`. Times not after the current one are ignored, and so are
    /// times at or just before the stop time, as by
    /// [`DeviceIo::wake_at`](super::DeviceIo::wake_at).
    pub fn wake_at(&mut self, time: f64) {
        if time > self.time && !near_stop(time, self.stop) {
            self.pending.add(time);
        }
    }
}

/// The voltages of the pins and the supply currents in a run of a [`DeviceBench`], and the warnings of its models.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchResult {
    bench: DeviceBench,
    times: Vec<f64>,
    /// For each net, its voltage at each of the times.
    volts: Vec<Vec<f64>>,
    /// The current of each supply at each of the times, by the indices of the device and the pin.
    supply_currents: BTreeMap<(usize, usize), Vec<f64>>,
    warnings: Vec<String>,
}

impl BenchResult {
    /// The time points, from 0 to the stop time, or to the end of a [`DeviceBench::run_until`].
    pub fn times(&self) -> &[f64] {
        &self.times
    }

    /// The warnings the models gave ([`DeviceIo::warn`](super::DeviceIo::warn)), in order, as in
    /// [`Simulation::warnings`](crate::spice::Simulation::warnings). A test of a run that should
    /// have none can use [`BenchResult::deny_warnings`].
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The result itself if the run gave no [`warnings`](BenchResult::warnings), as
    /// [`Simulation::deny_warnings`](crate::spice::Simulation::deny_warnings).
    ///
    /// # Errors
    /// [`SimulationError::Warnings`] with all the warnings, if there is any.
    pub fn deny_warnings(self) -> Result<Self, SimulationError> {
        if self.warnings.is_empty() {
            return Ok(self);
        }
        Err(SimulationError::Warnings {
            warnings: self.warnings,
            nodes: Vec::new(),
        })
    }

    /// The voltage of a pin over the run, to measure. It is linear between the time points: a
    /// voltage the closure changes from one point to the next is a ramp between them.
    ///
    /// # Panics
    /// If the bench has no such device or pin, or the run ended at its first point, time 0
    /// ([`DeviceBench::run_until`]).
    #[track_caller]
    pub fn signal(&self, device: &str, pin: impl PinRef) -> Signal {
        self.signal_of(&self.volts[self.bench.net(device, pin)])
    }

    /// The current the model sets for a supply
    /// ([`DeviceIo::set_supply_current`](super::DeviceIo::set_supply_current)) over the run, in amperes, to
    /// measure. The currents of the outputs are not in it, as there is no circuit they flow into: simulate
    /// the circuit for the whole current.
    ///
    /// # Panics
    /// If the pin is not a supply, and as [`BenchResult::signal`].
    #[track_caller]
    pub fn supply_current(&self, device: &str, pin: impl SupplyPinRef) -> Signal {
        let key = self.bench.find(device, pin);
        let Some(amps) = self.supply_currents.get(&key) else {
            let pin = &self.bench.devices[key.0].pins()[key.1].name;
            panic!("the pin {pin:?} of the device {device:?} is not a supply");
        };
        self.signal_of(amps)
    }

    #[track_caller]
    fn signal_of(&self, values: &[f64]) -> Signal {
        assert!(
            values.len() > 1,
            "the run ended at its first point, time 0: there is no signal to measure"
        );
        Signal::new(self.times.clone(), values.to_vec()).expect("finite values at increasing times")
    }
}
