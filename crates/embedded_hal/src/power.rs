//! The current a device draws in each of its modes ([`Board::power_modes`]).

use std::{cell::RefCell, fmt, future::Future, rc::Rc};

use cuprite_wire::spice::{
    SimulationError,
    cosim::{DeviceIo, SupplyPinRef},
    measure::Signal,
};

use crate::{Board, Handle, Pin};

/// A supply pin of a [`Board`] with power modes.
#[derive(Debug)]
pub(crate) struct Supply {
    pin: Pin,
    /// The current set last in the analysis.
    amps: Option<f64>,
}

/// The modes of one [`PowerModes`], by the index of their values in it.
#[derive(Debug)]
pub(crate) struct Load {
    /// The index of its supply.
    supply: usize,
    /// The modes entered so far, the initial one first.
    modes: Vec<Mode>,
    /// The mode set with `enter`, then those of the `during` in progress. The last one is current.
    levels: Vec<Level>,
    /// The number of `during` so far, which tells them apart.
    count: usize,
    /// The time and the index of each mode entered in the analysis.
    log: Vec<(f64, usize)>,
    instant_allowed: bool,
    /// The warnings of the step.
    warnings: Vec<String>,
}

#[derive(Debug)]
struct Mode {
    /// Its `Debug` text.
    name: String,
    amps: f64,
}

#[derive(Debug)]
struct Level {
    /// The `during` it is of; 0 for the mode outside them.
    id: usize,
    mode: usize,
    /// When the level was added.
    start: f64,
    /// Whether time has passed in its mode.
    lasted: bool,
}

impl Load {
    fn mode(&self) -> usize {
        self.levels.last().expect("the base level stays").mode
    }

    /// Changes the levels at `time`. `ends` says that the current level ends by itself, so
    /// that its mode was not entered for nothing if time has passed in it before.
    fn change(&mut self, time: f64, ends: bool, change: impl FnOnce(&mut Vec<Level>)) {
        let before = self.mode();
        let entered = self.log.last().map_or(time, |&(entered, _)| entered);
        let level = self.levels.last_mut().expect("the base level stays");
        level.lasted |= time > entered;
        let done = ends && level.lasted;
        change(&mut self.levels);
        let after = self.mode();
        if after == before {
            return;
        }
        if time <= entered && !done && !self.instant_allowed {
            let name = &self.modes[before].name;
            self.warnings.push(format!(
                "the power mode {name} was left at the time it was entered, so its current is not \
                 in the result: code takes no time in the simulation, so give the time it takes on \
                 the target with a delay (`PowerModes::allow_instant_modes` if this is intended)"
            ));
        }
        self.log.push((time, after));
    }

    fn enter(&mut self, time: f64, mode: usize) {
        self.change(time, false, |levels| {
            let level = levels.last_mut().expect("the base level stays");
            level.lasted &= level.mode == mode;
            level.mode = mode;
        });
    }

    /// Starts a `during`; returns its ID.
    fn begin(&mut self, time: f64, mode: usize) -> usize {
        self.count += 1;
        let id = self.count;
        self.change(time, false, |levels| {
            levels.push(Level {
                id,
                mode,
                start: time,
                lasted: false,
            });
        });
        id
    }

    /// Ends the `during` with the ID `id`, unless a power-on has ended it.
    fn end(&mut self, time: f64, id: usize) {
        let Some(index) = self.levels.iter().position(|level| level.id == id) else {
            return;
        };
        if let Some(above) = self.levels.get(index + 1) {
            if time > above.start {
                let (mode, above) = (
                    &self.modes[self.levels[index].mode].name,
                    &self.modes[above.mode].name,
                );
                self.warnings.push(format!(
                    "`during` of the power mode {mode} ended while that of {above}, started within \
                     it, goes on: only one mode of a `PowerModes` counts at a time, so give tasks \
                     that run at the same time a `Board::power_modes` each"
                ));
            }
            self.levels.remove(index);
        } else {
            self.change(time, true, |levels| {
                levels.pop();
            });
        }
    }

    /// Back to the initial mode.
    fn power_on(&mut self) {
        self.levels = vec![base_level()];
    }

    /// Starts the log over for an analysis whose first point is at `time`.
    fn restart(&mut self, time: f64) {
        self.warnings.clear();
        self.log = vec![(time, self.mode())];
        for level in &mut self.levels {
            level.start = time;
            level.lasted = false;
        }
    }
}

fn base_level() -> Level {
    Level {
        id: 0,
        mode: 0,
        start: 0.0,
        lasted: false,
    }
}

impl crate::State {
    pub(crate) fn power_on_loads(&mut self) {
        self.loads.iter_mut().for_each(Load::power_on);
    }

    /// At the first point of an analysis, the supplies draw their initial current again.
    pub(crate) fn restart_loads(&mut self) {
        for supply in &mut self.supplies {
            supply.pin.index = None;
            supply.amps = None;
        }
        for load in &mut self.loads {
            load.restart(self.time);
        }
    }

    /// Sets the currents of the supplies whose modes changed in the step, and gives the warnings.
    pub(crate) fn apply_loads(&mut self, io: &mut DeviceIo<'_>) {
        for (index, supply) in self.supplies.iter_mut().enumerate() {
            let loads = self.loads.iter().filter(|load| load.supply == index);
            let amps = loads.map(|load| load.modes[load.mode()].amps).sum();
            if supply.amps != Some(amps) {
                let pin = supply.pin.index(io);
                io.set_supply_current(pin, amps);
                supply.amps = Some(amps);
            }
        }
        for warning in self.loads.iter_mut().flat_map(|load| &mut load.warnings) {
            io.warn(std::mem::take(warning));
        }
        for load in &mut self.loads {
            load.warnings.clear();
        }
    }
}

impl Board {
    /// The power modes of a load on the supply `pin` (the CPU, a radio, an ADC), which starts in
    /// `initial`. The modes are an enum of the test, and `current` gives the current of each, in
    /// amperes, from the datasheet or a measurement:
    ///
    /// ```
    /// use cuprite_wire::spice::cosim::{
    ///     DeviceBench, DeviceModels, DevicePins, SupplyCharacteristics,
    /// };
    /// use cuprite_wire_embedded_hal::{Board, Firmware};
    ///
    /// #[derive(DevicePins)]
    /// struct Mcu {
    ///     vdd: SupplyCharacteristics,
    /// }
    ///
    /// #[derive(Debug, Clone, Copy, PartialEq)]
    /// enum Mode {
    ///     Run,
    ///     DeepSleep,
    /// }
    ///
    /// let board = Board::new();
    /// let power = board.power_modes(Mcu::VDD, Mode::Run, |mode| match mode {
    ///     Mode::Run => 20e-3,
    ///     Mode::DeepSleep => 10e-6,
    /// });
    ///
    /// // Awake in one of 10 periods of 1 ms. An async firmware waits in `PowerModes::during`.
    /// let modes = power.clone();
    /// let mut firmware = Firmware::new(&board, 1e-3, || 0, move |tick| {
    ///     modes.enter(if *tick % 10 == 0 { Mode::Run } else { Mode::DeepSleep });
    ///     *tick += 1;
    /// });
    /// let bench = DeviceBench::new([Mcu { vdd: SupplyCharacteristics::new(1e-6) }.device("mcu").into()]);
    /// let models = DeviceModels::new().with("mcu", &mut firmware);
    /// let result = bench.run(20e-3, models, |io| io.set_voltage("mcu", Mcu::VDD, 3.3))?;
    ///
    /// assert!((power.log().time_in(&Mode::Run) - 2e-3).abs() < 1e-9);
    /// let average = result.supply_current("mcu", Mcu::VDD).average();
    /// assert!((average - 2.009e-3).abs() < 2e-6);
    /// # Ok::<(), cuprite_wire::spice::SimulationError>(())
    /// ```
    ///
    /// With a `match`, a mode without a current is a compile error. `current` is called once for each
    /// mode, when it is first entered. The currents of the outputs come on top of it, as with
    /// [`DeviceIo::set_supply_current`].
    ///
    /// Call this again for each load that changes its mode on its own: the currents on a pin
    /// add up. The modes set the whole current of the pin (`with_initial` of its characteristics is
    /// that before the first point), so do not set it in a model around the firmware as well.
    ///
    /// Code takes no time in the simulation. A mode that is left at the time it was entered, such as
    /// `Run` between two sleeps without a delay in it, therefore adds nothing to the charge, and
    /// the run gives a warning ([`PowerModes::allow_instant_modes`]).
    ///
    /// # Panics
    /// If the current of a mode is negative or not finite, or a firmware has started running with
    /// the board. The run panics if the pin is not a supply.
    #[track_caller]
    pub fn power_modes<T: Clone + PartialEq + fmt::Debug>(
        &self,
        pin: impl SupplyPinRef + Into<String>,
        initial: T,
        current: impl Fn(T) -> f64 + 'static,
    ) -> PowerModes<T> {
        let pin = Pin::new(pin);
        let mode = Mode::new(&initial, &current);
        let mut state = self.new_pin();
        let known = state.supplies.iter().position(|s| s.pin.name == pin.name);
        let supply = known.unwrap_or_else(|| {
            state.supplies.push(Supply { pin, amps: None });
            state.supplies.len() - 1
        });
        state.loads.push(Load {
            supply,
            modes: vec![mode],
            levels: vec![base_level()],
            count: 0,
            log: Vec::new(),
            instant_allowed: false,
            warnings: Vec::new(),
        });
        PowerModes {
            handle: self.handle(state.loads.len()),
            values: Rc::new(RefCell::new(vec![initial])),
            current: Rc::new(current),
        }
    }
}

impl Mode {
    #[track_caller]
    fn new<T: Clone + fmt::Debug>(mode: &T, current: &dyn Fn(T) -> f64) -> Self {
        let amps = current(mode.clone());
        assert!(
            amps.is_finite() && amps >= 0.0,
            "the current of the power mode {mode:?} must be finite and not negative: {amps}"
        );
        Mode {
            name: format!("{mode:?}"),
            amps,
        }
    }
}

/// The power modes of a load of the device ([`Board::power_modes`]). A clone is the same load.
///
/// A firmware built for the target cannot depend on this crate: as for an
/// [`AdcChannel`](crate::AdcChannel), it defines a trait of its own (`sleep_ms`), which the test
/// implements with this.
///
/// Each power-on starts in the initial mode: each transient analysis with `AsyncFirmware`, a new
/// firmware with [`Firmware`](crate::Firmware).
pub struct PowerModes<T> {
    handle: Handle,
    /// The value of each mode of the [`Load`].
    values: Rc<RefCell<Vec<T>>>,
    current: Rc<dyn Fn(T) -> f64>,
}

// Not derived, which would need `T: Clone`.
impl<T> Clone for PowerModes<T> {
    fn clone(&self) -> Self {
        PowerModes {
            handle: self.handle.clone(),
            values: self.values.clone(),
            current: self.current.clone(),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for PowerModes<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerModes")
            .field("modes", &self.values.borrow())
            .finish_non_exhaustive()
    }
}

impl<T: Clone + PartialEq + fmt::Debug> PowerModes<T> {
    /// Changes to `mode` until the next change. Within [`PowerModes::during`] it lasts until that
    /// ends at the latest.
    ///
    /// Prefer `during` for a sleep: a firmware that forgets to change back after it draws the
    /// current of the sleep while it runs, and the estimate is too low.
    ///
    /// After the run (in a destructor of the firmware) it does nothing.
    ///
    /// # Panics
    /// Before the run, where it would be lost: give the mode at power-on to [`Board::power_modes`].
    /// If the current of the mode is negative or not finite.
    #[track_caller]
    pub fn enter(&self, mode: T) {
        if self.is_running(&mode) {
            let index = self.index_of(&mode);
            self.with_load(|load, time| load.enter(time, index));
        }
    }

    /// Runs `future` in `mode`, then goes back to the mode before, also if the future is
    /// cancelled (by a `select`):
    /// `power.during(Mode::DeepSleep, delay.delay_ms(990)).await`.
    ///
    /// In a firmware that blocks, wait for it with `Blocking::wait`.
    ///
    /// These can be nested. In tasks that run at the same time, the mode started last counts; if
    /// they overlap otherwise than nested, the run gives a warning, as each task needs a
    /// [`Board::power_modes`] of its own.
    ///
    /// # Panics
    /// As [`PowerModes::enter`].
    pub async fn during<F: Future>(&self, mode: T, future: F) -> F::Output {
        let _during = self.is_running(&mode).then(|| {
            let index = self.index_of(&mode);
            During {
                handle: &self.handle,
                id: self.with_load(|load, time| load.begin(time, index)),
            }
        });
        future.await
    }

    /// The mode now, or at the end of the run.
    pub fn mode(&self) -> T {
        let index = self.with_load(|load, _| load.mode());
        self.values.borrow()[index].clone()
    }

    /// The modes over the last transient analysis, or so far in the current one.
    pub fn log(&self) -> PowerLog<T> {
        let values = self.values.borrow();
        self.with_load(|load, time| PowerLog {
            entries: load
                .log
                .iter()
                .map(|&(time, mode)| (time, values[mode].clone()))
                .collect(),
            amps: (load.log.iter())
                .map(|&(_, mode)| load.modes[mode].amps)
                .collect(),
            end: time,
        })
    }

    /// Gives no warning about a mode that is left at the time it was entered, for a firmware whose
    /// time in it is short enough to leave out.
    pub fn allow_instant_modes(&self) {
        self.with_load(|load, _| load.instant_allowed = true);
    }

    /// Whether the firmware runs, so that the mode can change to `mode`.
    #[track_caller]
    fn is_running(&self, mode: &T) -> bool {
        let state = self.handle.state();
        assert!(
            state.started,
            "the power mode {mode:?} was entered before the run, where it is lost: give \
             `Board::power_modes` the mode at power-on, or enter it in the firmware"
        );
        state.running
    }

    /// The index of `mode` in the load, which is told its current if it is new.
    #[track_caller]
    fn index_of(&self, mode: &T) -> usize {
        let known = self.values.borrow().iter().position(|value| value == mode);
        known.unwrap_or_else(|| {
            let new = Mode::new(mode, &*self.current);
            self.with_load(|load, _| load.modes.push(new));
            let mut values = self.values.borrow_mut();
            values.push(mode.clone());
            values.len() - 1
        })
    }

    fn with_load<R>(&self, f: impl FnOnce(&mut Load, f64) -> R) -> R {
        self.handle.with_load(f)
    }
}

impl Handle {
    /// Gives `f` the load of this index and the time.
    fn with_load<R>(&self, f: impl FnOnce(&mut Load, f64) -> R) -> R {
        let mut state = self.state_mut();
        let time = state.time;
        f(&mut state.loads[self.index], time)
    }
}

/// A [`PowerModes::during`] in progress, which ends when it is dropped.
struct During<'a> {
    handle: &'a Handle,
    id: usize,
}

impl Drop for During<'_> {
    fn drop(&mut self) {
        // After the run, the log and the mode stay as they were at its end.
        if self.handle.state().running {
            self.handle.with_load(|load, time| load.end(time, self.id));
        }
    }
}

/// The modes of a [`PowerModes`] over a transient analysis ([`PowerModes::log`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PowerLog<T> {
    entries: Vec<(f64, T)>,
    /// The current of the mode of each entry.
    amps: Vec<f64>,
    end: f64,
}

impl<T> PowerLog<T> {
    /// The time each mode was entered, in seconds, and the mode, the first at the first point of
    /// the analysis. It is empty before the run. A mode left at once is in it too.
    pub fn entries(&self) -> &[(f64, T)] {
        &self.entries
    }
}

impl<T: PartialEq> PowerLog<T> {
    /// The time spent in `mode`, in seconds, up to the last point.
    pub fn time_in(&self, mode: &T) -> f64 {
        let ends = self.entries.iter().skip(1).map(|&(time, _)| time);
        self.entries
            .iter()
            .zip(ends.chain([self.end]))
            .filter(|((_, entered), _)| entered == mode)
            .map(|((start, _), end)| end - start)
            .sum()
    }
}

impl<T: Clone + PartialEq + fmt::Debug> PowerLog<T> {
    /// The charge that `current` delivers in each mode, in the order they were first entered.
    ///
    /// `current` is the current into **the supply pin of the device**, in the same analysis: put an
    /// [`Ammeter`](cuprite_wire::spice::Ammeter) in series with the pin, on the side of the device from its
    /// decoupling capacitors. The current of the battery cannot be divided among the modes, as the
    /// capacitors deliver the current of a short `Run`, and the battery charges them in the sleep after it.
    /// If a mode has much less charge than its own current gives, [`ModeCharges::warnings`] says so.
    ///
    /// Of a [`Signal::window`], only the time within it counts. The current has that of the outputs and of the
    /// other loads on the pin in it.
    ///
    /// # Errors
    /// [`SimulationError::Analysis`] if the signal and the log have no time in common.
    pub fn charge_by_mode(&self, current: &Signal) -> Result<ModeCharges<T>, SimulationError> {
        let ends = self.entries.iter().skip(1).map(|&(time, _)| time);
        let mut charges: Vec<ModeCharge<T>> = Vec::new();
        let entries = self.entries.iter().zip(&self.amps);
        for (((start, mode), amps), end) in entries.zip(ends.chain([self.end])) {
            let (start, end) = (start.max(current.start()), end.min(current.end()));
            if start >= end {
                continue;
            }
            let charge = current.window(start..end)?.integral();
            let known = charges.iter().position(|of_mode| of_mode.mode == *mode);
            let index = known.unwrap_or_else(|| {
                charges.push(ModeCharge {
                    mode: mode.clone(),
                    time: 0.0,
                    charge: 0.0,
                    own_charge: 0.0,
                });
                charges.len() - 1
            });
            let of_mode = &mut charges[index];
            of_mode.time += end - start;
            of_mode.charge += charge;
            of_mode.own_charge += amps * (end - start);
        }
        if charges.is_empty() {
            return Err(SimulationError::Analysis(format!(
                "the current from {} s to {} s has no time in common with the log of the power modes: \
                 take both from the same transient analysis",
                current.start(),
                current.end()
            )));
        }
        Ok(ModeCharges { charges })
    }
}

/// The charge delivered in a mode ([`PowerLog::charge_by_mode`]).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ModeCharge<T> {
    /// The mode.
    pub mode: T,
    /// The time spent in it, in seconds.
    pub time: f64,
    /// The charge, in coulombs.
    pub charge: f64,
    /// The part of it that is the current of the mode given to [`Board::power_modes`], in coulombs.
    pub own_charge: f64,
}

/// The charge delivered in each mode ([`PowerLog::charge_by_mode`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ModeCharges<T> {
    charges: Vec<ModeCharge<T>>,
}

impl<T> ModeCharges<T> {
    /// The charge in each mode, in the order they were first entered.
    pub fn iter(&self) -> impl Iterator<Item = &ModeCharge<T>> {
        self.charges.iter()
    }

    /// The charge in all the modes together, in coulombs.
    pub fn total(&self) -> f64 {
        self.charges.iter().map(|of_mode| of_mode.charge).sum()
    }
}

impl<T: PartialEq> ModeCharges<T> {
    /// The charge in `mode`; `None` if no time was spent in it.
    pub fn get(&self, mode: &T) -> Option<&ModeCharge<T>> {
        self.charges.iter().find(|of_mode| of_mode.mode == *mode)
    }
}

impl<T: fmt::Debug> ModeCharges<T> {
    /// The modes with less than 80 % of the charge of their own current, as text: the current is probably not
    /// that into the supply pin, or has the wrong sign. It can also be right, if the supply was off or
    /// the mode was hardly longer than the transition of the pin. A lack too small to matter for the total is left
    /// out, as is everything if no mode has a current of its own.
    pub fn warnings(&self) -> Vec<String> {
        /// A mode of a few transitions loses some of its charge to the next one.
        const LEAST: f64 = 0.8;
        /// The least lack that counts, as a fraction of the own charge of all the modes: the current of a
        /// mode of 0 A can be slightly negative from the rounding of the simulator.
        const LEAST_LACK: f64 = 1e-4;
        let own_total: f64 = self.charges.iter().map(|of_mode| of_mode.own_charge).sum();
        (self.charges.iter())
            .filter(|of_mode| {
                own_total > 0.0
                    && of_mode.charge < LEAST * of_mode.own_charge
                    && of_mode.own_charge - of_mode.charge > LEAST_LACK * own_total
            })
            .map(|of_mode| {
                format!(
                    "the charge in the power mode {:?} is {:.3e} C, but its own current gives {:.3e} C: \
                     give `charge_by_mode` the current into the supply pin of the device, not that of the \
                     battery, which the decoupling capacitors smooth",
                    of_mode.mode, of_mode.charge, of_mode.own_charge
                )
            })
            .collect()
    }
}

impl<T: fmt::Debug> fmt::Display for ModeCharges<T> {
    /// A line for each mode, and the warnings.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.total();
        write!(f, "charge by mode: {total:.4e} C")?;
        for of_mode in &self.charges {
            let percent = if total == 0.0 {
                0.0
            } else {
                of_mode.charge / total * 100.0
            };
            write!(
                f,
                "\n{:.4e} C {percent:>6.1} %  {:?}, {:.4e} s",
                of_mode.charge, of_mode.mode, of_mode.time
            )?;
        }
        for warning in self.warnings() {
            write!(f, "\nwarning: {warning}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 ms in "run" with the current `run`, then 10 ms in "off" of 0 A, and a signal of `amps` in them.
    fn warnings(run: f64, amps: [f64; 2]) -> Vec<String> {
        let log = PowerLog {
            entries: vec![(0.0, "run"), (10e-3, "off")],
            amps: vec![run, 0.0],
            end: 20e-3,
        };
        let [a, b] = amps;
        let current = Signal::new(vec![0.0, 10e-3, 10.001e-3, 20e-3], vec![a, a, b, b]).unwrap();
        log.charge_by_mode(&current).unwrap().warnings()
    }

    #[test]
    fn test_warnings_of_a_mode_without_current() {
        assert_eq!(warnings(20e-3, [20e-3, -1e-15]), [""; 0]);
        assert_eq!(warnings(0.0, [-1e-15, -1e-15]), [""; 0]);
        // The current of a battery that is charged in the mode.
        let wrong = warnings(20e-3, [20e-3, -5e-3]);
        assert!(
            matches!(&wrong[..], [warning] if warning.contains("mode \"off\"")),
            "{wrong:?}"
        );
        // The wrong sign.
        let wrong = warnings(20e-3, [-20e-3, 1e-15]);
        assert!(
            matches!(&wrong[..], [warning] if warning.contains("mode \"run\"")),
            "{wrong:?}"
        );
    }
}
