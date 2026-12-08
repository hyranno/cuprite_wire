#![doc = include_str!("../README.md")]
#![warn(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::format_push_string
)]

mod host;
mod pace;

use cuprite_wire::spice::{
    cosim::{CosimDevice, DeviceIo, DeviceModel, PinIndex},
    digital::InputCharacteristics,
};

use crate::{
    host::{Host, Sample},
    pace::Pacer,
};

/// The lag a read point may have by default before the pace moves on ([`WebPanel::with_lag_limit`]).
pub const DEFAULT_LAG_LIMIT: f64 = 0.2;

/// The characteristics of an input pin that only reads a voltage: no capacitance, pull resistor
/// or leakage, so it does not load the node. Its thresholds (0.3 V and 0.7 V) are only used by
/// [`DeviceIo::read`], which a [`WebPanel`] does not call.
pub fn probe() -> InputCharacteristics {
    InputCharacteristics::cmos(1.0).with_capacitance(0.0)
}

/// A control of the panel: a control pin of the device.
#[derive(Debug, Clone)]
struct Control {
    pin: PinIndex,
    initial: f64,
    /// The value last given to the pin.
    applied: f64,
}

/// The model of a [`CosimDevice`] standing for a page in a browser: the page sets the device's
/// controls ([`CosimDevice::control`]) while the circuit runs and reads the voltages of all its
/// pins (e.g. [`probe`] inputs on the nodes to show) at a fixed interval of simulated time, and
/// the run is held back to a speed relative to real time.
///
/// The program, built for `wasm32-unknown-emscripten`, runs in a Web Worker started by
/// `CosimClient` (`js/client.js` of this crate), which gives the panel the values from the page
/// and the readings to the page through shared memory. Each read point, a breakpoint of ngspice at
/// a multiple of the interval:
///
/// 1. waits until its time is due at the speed the page asks for (simulated time over wall time;
///    0 pauses, infinite runs as fast as it can). A point later than the lag limit
///    ([`WebPanel::with_lag_limit`]) does not make the run catch up: the pace moves on by the
///    lag, and the page is told how far it has moved in all;
/// 2. hands the voltages of the pins to the page;
/// 3. takes the values of the controls the page set and changes the controls whose value changed,
///    in their transition time ([`ControlCharacteristics`]). A value changed between two read
///    points takes effect at the next one; the page only keeps the latest.
///
/// The controls start at their initial value for the operating point, and ramp at time 0 to the
/// values the page set before the run. The panel does not drive the outputs of the device.
/// One panel runs in a module at a time: the page has one shared memory.
///
/// [`ControlCharacteristics`]: cuprite_wire::spice::cosim::ControlCharacteristics
pub struct WebPanel {
    interval: f64,
    controls: Vec<Control>,
    control_names: Vec<String>,
    /// All the pins, in order.
    read_names: Vec<String>,
    read_pins: Vec<PinIndex>,
    values: Vec<f64>,
    reads: Vec<f64>,
    /// The index of the next read point.
    next: u64,
    pacer: Pacer,
    host: Box<dyn Host>,
}

impl WebPanel {
    /// The panel of `device`, reading every `interval` seconds of simulated time.
    ///
    /// # Panics
    /// If `interval` is not positive and finite, or the target is not
    /// `wasm32-unknown-emscripten` (the panel needs the page of the Web Worker).
    #[track_caller]
    pub fn new(device: &CosimDevice, interval: f64) -> Self {
        Self::with_host(device, interval, host::page())
    }

    #[track_caller]
    pub(crate) fn with_host(device: &CosimDevice, interval: f64, host: Box<dyn Host>) -> Self {
        assert!(
            interval.is_finite() && interval > 0.0,
            "the read interval must be positive: {interval}"
        );
        let mut controls = Vec::new();
        let mut control_names = Vec::new();
        for pin in device.pins() {
            if let Some(control) = &pin.control {
                controls.push(Control {
                    pin: device.pin_index(&pin.name),
                    initial: control.initial,
                    applied: control.initial,
                });
                control_names.push(pin.name.clone());
            }
        }
        let read_names: Vec<String> = device.pins().iter().map(|pin| pin.name.clone()).collect();
        let read_pins = read_names
            .iter()
            .map(|name| device.pin_index(name))
            .collect();
        WebPanel {
            interval,
            values: controls.iter().map(|control| control.initial).collect(),
            reads: vec![0.0; read_names.len()],
            read_pins,
            controls,
            control_names,
            read_names,
            next: 0,
            pacer: Pacer::new(DEFAULT_LAG_LIMIT),
            host,
        }
    }

    /// Sets how late, in seconds of wall time, a read point may be before the pace moves on
    /// instead of catching up (by default [`DEFAULT_LAG_LIMIT`]).
    ///
    /// # Panics
    /// If `seconds` is negative or not finite.
    #[track_caller]
    pub fn with_lag_limit(mut self, seconds: f64) -> Self {
        assert!(
            seconds.is_finite() && seconds >= 0.0,
            "the lag limit must not be negative: {seconds}"
        );
        self.pacer.set_lag_limit(seconds);
        self
    }

    /// The read interval, in seconds.
    pub fn interval(&self) -> f64 {
        self.interval
    }

    fn begin(&mut self) {
        self.next = 0;
        self.pacer.reset();
        for (control, value) in self.controls.iter_mut().zip(&mut self.values) {
            control.applied = control.initial;
            *value = control.initial;
        }
        self.host.begin(
            &self.control_names,
            &self.read_names,
            self.interval,
            &mut self.values,
        );
    }
}

impl DeviceModel for WebPanel {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.begin();
        }
        let time = io.time();
        // The breakpoint may land a little before the multiple of the interval.
        let tolerance = self.interval * 1e-6;
        if time < self.next as f64 * self.interval - tolerance {
            return;
        }
        self.pacer.pace(time, self.host.as_mut());
        for (read, &pin) in self.reads.iter_mut().zip(&self.read_pins) {
            *read = io.voltage(pin);
        }
        let sample = Sample {
            time,
            reads: &self.reads,
            lag: self.pacer.lag(),
            shifted: self.pacer.shifted(),
        };
        self.host.exchange(&sample, &mut self.values);
        for (control, &value) in self.controls.iter_mut().zip(&self.values) {
            if value.is_finite() && value != control.applied {
                io.set_voltage(control.pin, value);
                control.applied = value;
            }
        }
        // Computed from the index rather than added up, so that the times do not drift.
        self.next = ((time + tolerance) / self.interval).floor() as u64 + 1;
        io.wake_at(self.next as f64 * self.interval);
    }
}

#[cfg(test)]
mod tests;
