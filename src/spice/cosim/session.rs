//! The state of a co-simulation run: the callbacks of the shared library dispatched to the models.

use std::collections::HashMap;

use super::{
    CosimDevice, CosimInstance, CosimPin, DeviceIo, DeviceModel, Drive, ModelBinding, Peer,
    PinState, supply::SupplyWatch, warnings::DeviceWarnings,
};
use crate::spice::{
    GROUND,
    deck::TransientCommand,
    digital::{Level, OutputCharacteristics, Pwl, StageSource},
    shared::Session,
};

/// The waveforms of the `EXTERNAL` sources of an output pin, a control or a supply.
#[derive(Debug, Clone)]
pub(super) struct OutputWaves {
    drive: Pwl,
    /// `None` for a control and a supply.
    enable: Option<Pwl>,
}

impl OutputWaves {
    /// Outputs start `Low`, bidirectional pins `HiZ`, controls and supplies at their
    /// initial value; `None` for an input.
    pub(super) fn initial(pin: &CosimPin) -> Option<Self> {
        let control = pin.control.as_ref().map(|control| control.initial);
        let supply = pin.supply.as_ref().map(|supply| supply.initial);
        if let Some(initial) = control.or(supply) {
            return Some(OutputWaves {
                drive: Pwl::new(initial),
                enable: None,
            });
        }
        let output = pin.output.as_ref()?;
        Some(OutputWaves {
            drive: Pwl::new(output.low),
            enable: Some(Pwl::new(if pin.input.is_some() { 0.0 } else { 1.0 })),
        })
    }

    /// The DC values of the drive and the enable source (`None` without one) of a pin: what the pin
    /// starts with. `None` for an input.
    pub(super) fn dc_values(pin: &CosimPin) -> Option<(f64, Option<f64>)> {
        Some(Self::initial(pin)?.values_at(0.0))
    }

    /// The voltages of the drive and the enable source (`None` without one) at `time`.
    fn values_at(&self, time: f64) -> (f64, Option<f64>) {
        let enable = self.enable.as_ref().map(|enable| enable.value_at(time));
        (self.drive.value_at(time), enable)
    }

    /// Starts the change of the pin to `drive` at `time`; asks for time points at the ends of
    /// the edges.
    fn apply(&mut self, pin: &CosimPin, time: f64, drive: Drive, breakpoint: &mut dyn FnMut(f64)) {
        if let (Some(output), Some(enable)) = (&pin.output, &mut self.enable) {
            Self::apply_output(&mut self.drive, enable, output, time, drive);
        } else {
            let (target, transition) = match (drive, &pin.control, &pin.supply) {
                (Drive::Voltage(volts), Some(control), _) => (volts, control.transition),
                (Drive::Current(amps), _, Some(supply)) => (amps, supply.transition),
                _ => unreachable!("{drive:?} of the pin {:?}", pin.name),
            };
            self.drive.ramp_to(time, target, |_, _| transition);
        }
        for pwl in std::iter::once(&mut self.drive).chain(&mut self.enable) {
            if let Some(&(end, _)) = pwl.points.last().filter(|&&(end, _)| end > time) {
                breakpoint(end);
            }
            // Only the last ramp is evaluated.
            let excess = pwl.points.len().saturating_sub(2);
            pwl.points.drain(..excess);
        }
    }

    /// When the edge of the output `pin` set to `level` at `time` ends; `None` if it is at the
    /// level already.
    pub(super) fn level_settles_at(&self, pin: &CosimPin, time: f64, level: Level) -> Option<f64> {
        let mut waves = self.clone();
        waves.apply(pin, time, Drive::Level(level), &mut |_| {});
        // In `HiZ`, what the drive does behind the open switch does not matter.
        let drive = (level != Level::HiZ).then_some(&waves.drive);
        let ends = drive.into_iter().chain(&waves.enable);
        ends.filter_map(|pwl| pwl.points.last().map(|&(end, _)| end))
            .filter(|&end| end > time)
            .reduce(f64::max)
    }

    fn apply_output(
        drive_wave: &mut Pwl,
        enable_wave: &mut Pwl,
        output: &OutputCharacteristics,
        time: f64,
        drive: Drive,
    ) {
        let (target, enable) = match drive {
            Drive::Level(Level::Low) => (Some(output.low), 1.0),
            Drive::Level(Level::High) => (Some(output.high), 1.0),
            Drive::Level(Level::HiZ) => (None, 0.0),
            Drive::Voltage(voltage) => (Some(voltage), 1.0),
            Drive::Current(_) => unreachable!("the current of an output"),
        };
        if let Some(target) = target {
            drive_wave.ramp_to(time, target, |from, to| output.edge_duration(from, to));
        }
        let transition = output.enable_transition();
        enable_wave.ramp_to(time, enable, |from, to| transition * (to - from).abs());
    }
}

struct DeviceRun<'m> {
    name: String,
    /// `None` for a peer of another device's model.
    model: Option<&'m mut dyn DeviceModel>,
    /// The indices of the peers of the model.
    peers: Vec<usize>,
    pins: Vec<PinState>,
    /// The nodes of the pins followed by `gnd`, in lowercase as ngspice names the vectors.
    nodes: Vec<String>,
    /// The index of the vector of each node in the current plot (`None` for the ground).
    vectors: Vec<Option<usize>>,
    /// Whether an accepted point of the current plot has been seen.
    started: bool,
    warnings: DeviceWarnings,
    supply_watch: SupplyWatch,
}

impl<'m> DeviceRun<'m> {
    /// The device of `instance` before the run, without its peers ([`bind_peers`]).
    fn new(instance: &CosimInstance, model: Option<&'m mut dyn DeviceModel>) -> Self {
        let device = &instance.device;
        DeviceRun {
            name: device.name().to_string(),
            model,
            peers: Vec::new(),
            pins: (device.pins().iter())
                .map(|pin| PinState::new(pin.clone()))
                .collect(),
            nodes: (instance.nodes.iter())
                .map(|node| node.to_ascii_lowercase())
                .collect(),
            vectors: Vec::new(),
            started: false,
            warnings: DeviceWarnings::new(device.name()),
            supply_watch: SupplyWatch::new(device),
        }
    }
}

impl DeviceRun<'_> {
    fn reset(&mut self) {
        self.supply_watch.end_analysis(&mut self.warnings);
        for pin in &mut self.pins {
            *pin = PinState::new(pin.pin.clone());
        }
        self.started = false;
    }

    /// The first node of a pin (or `gnd`) that is not ground and has no vector in the plot,
    /// e.g. left out by `save`.
    fn missing_node(&self) -> Option<String> {
        let pins = self.pins.iter().map(|pin| pin.pin.name.as_str());
        let (pin, node) = pins
            .chain(["gnd"])
            .zip(&self.nodes)
            .zip(&self.vectors)
            .find(|((_, node), vector)| *node != GROUND && vector.is_none())?
            .0;
        Some(format!(
            "the node {node:?} of the pin {pin:?} of the device {:?} is not in the results \
             (a `save` must include it)",
            self.name
        ))
    }
}

/// Why the models cannot be called at the accepted point `time` after the one at `last`: the
/// models run from the start of the analysis and are called once per time point. The first point
/// is at time 0 unless `starts_after_zero` ([`TransientCommand::starts_after_zero`]).
fn time_error(last: Option<f64>, time: f64, starts_after_zero: bool) -> Option<String> {
    match last {
        None if time != 0.0 && !starts_after_zero => Some(format!(
            "the first point of the transient analysis is at {time:e} s, not 0 \
             (`tran` with a `tstart` is not supported: the models run from the start of the \
             analysis)"
        )),
        Some(last) if time <= last => Some(format!(
            "the transient analysis gave the point at {time:e} s after the one at {last:e} s \
             (`option interp` is not supported: the models need the points ngspice computes)"
        )),
        _ => None,
    }
}

/// The device whose model each peer belongs to, if the peers are bound right: a peer belongs to
/// one model and has no model of its own.
fn peer_owners(models: &[ModelBinding<'_>]) -> Result<HashMap<String, String>, String> {
    let mut owners = HashMap::new();
    for binding in models {
        for peer in &binding.peers {
            if let Some(other) = owners.insert(peer.clone(), binding.device.clone()) {
                return Err(if other == binding.device {
                    format!(
                        "the device {peer:?} is given twice as a peer of the model of {other:?}"
                    )
                } else {
                    format!(
                        "the device {peer:?} is a peer of the models of both {other:?} and {:?}",
                        binding.device
                    )
                });
            }
        }
    }
    if let Some((binding, owner)) = models
        .iter()
        .find_map(|binding| Some((binding, owners.get(&binding.device)?)))
    {
        return Err(format!(
            "the device {:?} has a model and is a peer of the model of {owner:?}",
            binding.device
        ));
    }
    Ok(owners)
}

/// How close before the stop time of a transient analysis, relative to it, a time point is not
/// asked for: ngspice takes a breakpoint within `CKTminBreak` (by default `1e-10 * tmax`, with
/// `tmax` at most the stop time) before another for the earlier one, and losing the breakpoint
/// at the stop time stops the analysis with "Timestep too small". The analysis ends at its stop
/// time anyway, where [`reached`](super::peripherals::reached) takes the time as reached.
const STOP_MARGIN: f64 = 1e-9;

/// Whether a breakpoint at `time` is left out in an analysis stopping at `stop`: at the stop
/// time, after it or too close before it ([`STOP_MARGIN`]).
pub(super) fn near_stop(time: f64, stop: f64) -> bool {
    time >= stop - stop * STOP_MARGIN
}

/// What an `EXTERNAL` source is of.
struct SourceOf {
    device: usize,
    pin: usize,
    source: StageSource,
    /// Its DC value, which ngspice adds to the value given to it.
    dc: f64,
}

/// The `EXTERNAL` sources of the pins of `instance`, the device with the index `device`, by name.
fn external_sources(device: usize, instance: &CosimInstance) -> Vec<(String, SourceOf)> {
    let mut sources = Vec::new();
    for (pin_index, pin) in instance.device.pins().iter().enumerate() {
        let Some((drive, enable)) = OutputWaves::dc_values(pin) else {
            continue;
        };
        let enable = enable.map(|dc| (StageSource::Enable, dc));
        for (source, dc) in [(StageSource::Drive, drive)].into_iter().chain(enable) {
            sources.push((
                CosimDevice::source_name(&instance.element, source, &pin.name),
                SourceOf {
                    device,
                    pin: pin_index,
                    source,
                    dc,
                },
            ));
        }
    }
    sources
}

/// Gives the devices the indices of their peers. `peer_names` has the device of each model, which is
/// one of `devices`, with the names of its peers.
fn bind_peers(
    devices: &mut [DeviceRun<'_>],
    peer_names: &[(String, Vec<String>)],
) -> Result<(), String> {
    for (owner, names) in peer_names {
        let index = |name: &str| devices.iter().position(|device| device.name == name);
        let peers = (names.iter())
            .map(|peer| {
                index(peer).ok_or_else(|| {
                    format!(
                        "the circuit has no device {peer:?} for a peer of the model of {owner:?}"
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let owner = index(owner).expect("checked");
        devices[owner].peers = peers;
    }
    Ok(())
}

/// The models of a run and the state of their devices.
pub(crate) struct CosimSession<'m> {
    devices: Vec<DeviceRun<'m>>,
    /// By the name of the `EXTERNAL` source.
    sources: HashMap<String, SourceOf>,
    /// The index of the `time` vector, in a transient analysis.
    time: Option<usize>,
    /// The time of the last accepted point of the transient analysis.
    last_time: Option<f64>,
    /// The transient analyses of the deck in the order they run
    /// ([`SpiceDeck::transients`](crate::spice::SpiceDeck::transients)).
    transients: Vec<TransientCommand>,
    /// The number of transient analyses begun.
    begun: usize,
    /// Whether the first point of the current transient analysis may be after time 0.
    starts_after_zero: bool,
    /// The stop time of the current transient analysis, if known.
    stop: Option<f64>,
    wakes: Vec<f64>,
    /// The warnings of the models, in the order they were given.
    warnings: Vec<String>,
    /// Why the models cannot be run (a node of a pin is not in the plot); the models are not
    /// called after it.
    error: Option<String>,
}

impl<'m> CosimSession<'m> {
    /// Why the models could not be run, after the run.
    pub(crate) fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// The warnings of the models in the run, in the order they were given.
    pub(crate) fn warnings(&mut self) -> Vec<String> {
        for device in &mut self.devices {
            device.supply_watch.end_analysis(&mut device.warnings);
            self.warnings.extend(device.warnings.take_new());
        }
        let omitted = self.devices.iter().filter_map(|d| d.warnings.omitted());
        self.warnings.iter().cloned().chain(omitted).collect()
    }

    /// Binds the models to the devices of a netlist by name. `transients` are the
    /// transient analyses in the order they run, to keep breakpoints off their stop times and to
    /// know where they start.
    pub(crate) fn new(
        instances: &[CosimInstance],
        models: Vec<ModelBinding<'m>>,
        transients: Vec<TransientCommand>,
    ) -> Result<Self, String> {
        let owners = peer_owners(&models)?;
        let peer_names: Vec<(String, Vec<String>)> = models
            .iter()
            .map(|binding| (binding.device.clone(), binding.peers.clone()))
            .collect();
        let mut models: Vec<Option<(String, &'m mut dyn DeviceModel)>> = models
            .into_iter()
            .map(|binding| Some((binding.device, binding.model)))
            .collect();
        let mut devices = Vec::new();
        let mut sources = HashMap::new();
        for (index, instance) in instances.iter().enumerate() {
            let name = instance.device.name();
            if let Some(other) = instances[..index]
                .iter()
                .find(|other| other.device.name() == name)
            {
                return Err(format!(
                    "the device {name:?} is in the circuit more than once ({} and {})",
                    other.element, instance.element
                ));
            }
            let model = models
                .iter_mut()
                .find(|entry| entry.as_ref().is_some_and(|(n, _)| n == name))
                .and_then(Option::take)
                .map(|(_, model)| model);
            if model.is_none() && !owners.contains_key(name) {
                return Err(format!("no model is given for the device {name:?}"));
            }
            sources.extend(external_sources(devices.len(), instance));
            devices.push(DeviceRun::new(instance, model));
        }
        if let Some((name, _)) = models.into_iter().flatten().next() {
            return Err(format!("the circuit has no device {name:?} for a model"));
        }
        bind_peers(&mut devices, &peer_names)?;
        Ok(CosimSession {
            devices,
            sources,
            time: None,
            last_time: None,
            transients,
            begun: 0,
            starts_after_zero: false,
            stop: None,
            wakes: Vec::new(),
            warnings: Vec::new(),
            error: None,
        })
    }
}

impl CosimSession<'_> {
    /// The voltages of the drive and the enable source of a pin at `time`; `None` for an input.
    /// The enable is `None` for a control and a supply, whose drive is its current.
    pub(super) fn output(
        &self,
        device: usize,
        pin: usize,
        time: f64,
    ) -> Option<(f64, Option<f64>)> {
        let waves = self.devices[device].pins[pin].waves.as_ref()?;
        Some(waves.values_at(time))
    }

    /// Calls the model of the device `index` at `time`, lending it the pins of its peers.
    fn step(&mut self, index: usize, time: f64, breakpoint: &mut dyn FnMut(f64)) {
        let peer_indices = std::mem::take(&mut self.devices[index].peers);
        let mut peers: Vec<Option<Peer>> = peer_indices
            .iter()
            .map(|&p| {
                let peer = &mut self.devices[p];
                Some(Peer {
                    device: p,
                    name: peer.name.clone(),
                    time,
                    first: !std::mem::replace(&mut peer.started, true),
                    pins: std::mem::take(&mut peer.pins),
                    wakes: Vec::new(),
                    warnings: std::mem::take(&mut peer.warnings),
                })
            })
            .collect();
        let device = &mut self.devices[index];
        let first = !std::mem::replace(&mut device.started, true);
        self.wakes.clear();
        device
            .model
            .as_mut()
            .expect("a device with a model")
            .step(&mut DeviceIo {
                time,
                first,
                pins: &mut device.pins,
                wakes: &mut self.wakes,
                warnings: &mut device.warnings,
                peers: &mut peers,
            });
        let mut missing = peer_indices.clone();
        for mut peer in peers.into_iter().flatten() {
            self.wakes.append(&mut peer.wakes);
            self.devices[peer.device].pins = peer.pins;
            self.devices[peer.device].warnings = peer.warnings;
            missing.retain(|&p| p != peer.device);
        }
        if !missing.is_empty() {
            let names: Vec<&str> = missing
                .iter()
                .map(|&p| self.devices[p].name.as_str())
                .collect();
            panic!(
                "the model of the device {:?} did not give back the peers {names:?} \
                 (`DeviceIo::return_peer`)",
                self.devices[index].name
            );
        }
        for &d in std::iter::once(&index).chain(&peer_indices) {
            self.warnings.extend(self.devices[d].warnings.take_new());
            for pin in &mut self.devices[d].pins {
                if let (Some(drive), Some(waves)) = (pin.request.take(), &mut pin.waves) {
                    pin.level = match drive {
                        Drive::Level(level) => Some(level),
                        Drive::Voltage(_) | Drive::Current(_) => None,
                    };
                    waves.apply(&pin.pin, time, drive, breakpoint);
                }
            }
        }
        self.devices[index].peers = peer_indices;
        for &wake in &self.wakes {
            breakpoint(wake);
        }
    }
}

/// Whether a plot of the type `plot_type` (`tran1`, `op1`) is of a transient analysis.
fn is_transient(plot_type: &str) -> bool {
    plot_type.to_ascii_lowercase().starts_with("tran")
}

impl Session for CosimSession<'_> {
    fn prepare_plot(&mut self, plot_type: &str) {
        // Before the operating point, for it to be that of the pins as they start.
        if is_transient(plot_type) {
            self.devices.iter_mut().for_each(DeviceRun::reset);
        }
    }

    fn begin_plot(&mut self, plot_type: &str, vectors: &[String]) {
        let transient = is_transient(plot_type);
        let index: HashMap<&str, usize> = vectors
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        self.time = index.get("time").copied().filter(|_| transient);
        self.last_time = None;
        if self.time.is_some() {
            let transient = self.transients.get(self.begun);
            self.stop = transient.and_then(|transient| transient.stop);
            // More analyses than commands (a `tran` in a loop of the control block): which one
            // this is is only known if they are all alike.
            self.starts_after_zero = match transient {
                Some(transient) => transient.starts_after_zero,
                None => {
                    let mut all = self.transients.iter();
                    !self.transients.is_empty() && all.all(|t| t.starts_after_zero)
                }
            };
            self.begun += 1;
        }
        for device in &mut self.devices {
            device.vectors = device
                .nodes
                .iter()
                .map(|node| {
                    (node != GROUND)
                        .then(|| index.get(node.as_str()).copied())
                        .flatten()
                })
                .collect();
            if transient && self.error.is_none() {
                self.error = device.missing_node();
            }
        }
    }

    fn accepted(&mut self, values: &[f64], breakpoint: &mut dyn FnMut(f64)) {
        let Some(time) = self.time.and_then(|i| values.get(i).copied()) else {
            return;
        };
        if self.error.is_some() {
            return;
        }
        if let Some(error) = time_error(self.last_time, time, self.starts_after_zero) {
            self.error = Some(error);
            return;
        }
        self.last_time = Some(time);
        // A point after the stop time: the analysis is not the one expected (a `tran` in a loop
        // of the control block).
        if self
            .stop
            .is_some_and(|stop| time > stop + stop * STOP_MARGIN)
        {
            self.stop = None;
        }
        for device in &mut self.devices {
            let voltage = |vector: Option<usize>| vector.and_then(|i| values.get(i)).copied();
            let gnd = voltage(*device.vectors.last().expect("gnd is a node")).unwrap_or(0.0);
            for (pin, &vector) in device.pins.iter_mut().zip(&device.vectors) {
                pin.voltage = voltage(vector).unwrap_or(0.0) - gnd;
                if let Some(input) = &pin.pin.input {
                    if device.started {
                        pin.previous = pin.read;
                        pin.read = input.read(pin.voltage, pin.read);
                    } else {
                        pin.read = input.read_initial(pin.voltage);
                        pin.previous = pin.read;
                    }
                }
                pin.request = None;
            }
            let (pins, warnings) = (&device.pins, &mut device.warnings);
            device.supply_watch.check(time, pins, warnings);
            self.warnings.extend(warnings.take_new());
        }
        let stop = self.stop;
        let breakpoint = &mut |time: f64| {
            if !stop.is_some_and(|stop| near_stop(time, stop)) {
                breakpoint(time);
            }
        };
        for index in 0..self.devices.len() {
            if self.devices[index].model.is_some() {
                self.step(index, time, breakpoint);
            }
        }
    }

    fn source(&mut self, name: &str, time: f64) -> f64 {
        let Some(&SourceOf {
            device,
            pin,
            source,
            dc,
        }) = self.sources.get(name)
        else {
            return 0.0;
        };
        let Some((drive, enable)) = self.output(device, pin, time) else {
            return 0.0;
        };
        let value = match source {
            StageSource::Drive => drive,
            StageSource::Enable => enable.unwrap_or(0.0),
        };
        value - dc
    }
}

impl std::fmt::Debug for CosimSession<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.devices.iter().map(|d| d.name.as_str()).collect();
        f.debug_struct("CosimSession")
            .field("devices", &names)
            .finish_non_exhaustive()
    }
}
