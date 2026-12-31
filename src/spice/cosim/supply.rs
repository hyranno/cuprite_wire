//! The supply pins of a device: what they draw, the outputs they feed, and the check of their voltage.

use super::{CosimDevice, FedPins, PinState, warnings::DeviceWarnings};
use crate::spice::digital::Level;

/// The current a supply pin of a [`CosimDevice`] ([`CosimDevice::supply`]) draws, and the outputs it
/// feeds.
///
/// The pin draws the current the model sets ([`DeviceIo::set_supply_current`]), and that out of each
/// output it feeds, such as the current of an LED or the charge of a capacitive load. Below 0.5 V the
/// currents go to 0 with the voltage. A current *into* a pin goes to `gnd`, whatever its level.
///
/// A single supply feeds all the outputs. With several, say which outputs belong to which; one of them
/// can stay without, and has the rest:
///
/// ```
/// use cuprite_wire::spice::{
///     cosim::{DevicePins, SupplyCharacteristics},
///     digital::OutputCharacteristics,
/// };
///
/// #[derive(DevicePins)]
/// struct Mcu {
///     vdd: SupplyCharacteristics,
///     vddio: SupplyCharacteristics,
///     vdda: SupplyCharacteristics,
///     tx: OutputCharacteristics,
///     leds: [OutputCharacteristics; 2],
/// }
///
/// let mcu = Mcu {
///     vdd: SupplyCharacteristics::new(1e-6).with_initial(5e-3), // feeds `tx`
///     vddio: SupplyCharacteristics::new(1e-6).feeds(Mcu::LEDS),
///     vdda: SupplyCharacteristics::new(1e-6).feeds_nothing(),
///     tx: OutputCharacteristics::cmos(3.3),
///     leds: [(); 2].map(|()| OutputCharacteristics::cmos(3.3)),
/// };
/// let mcu = mcu.device("mcu");
/// ```
///
/// The levels of the outputs are those of their [`OutputCharacteristics`], whatever the voltage of the
/// supply. The run gives a warning if an output is at its upper level while its supply is more than
/// 10 % off it ([`Simulation::warnings`]). The time until the supply first gets there is left out, for a
/// supply that rises at the start; if it never does, the warning comes at the end of the analysis.
///
/// [`DeviceIo::set_supply_current`]: super::DeviceIo::set_supply_current
/// [`OutputCharacteristics`]: crate::spice::digital::OutputCharacteristics
/// [`Simulation::warnings`]: crate::spice::Simulation::warnings
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SupplyCharacteristics {
    /// The current until the model sets one, in amperes.
    pub initial: f64,
    /// The time every change takes, in seconds, whatever its size: the current ramps linearly to the
    /// new value.
    pub transition: f64,
    feeds: Feeds,
    level_mismatch_allowed: bool,
}

/// The outputs a supply feeds.
#[derive(Debug, Clone, PartialEq)]
enum Feeds {
    /// Those that no other supply names.
    Others,
    Named(Vec<String>),
    Nothing,
}

impl SupplyCharacteristics {
    /// Changes taking `transition` seconds, starting at 0 A.
    pub fn new(transition: f64) -> Self {
        SupplyCharacteristics {
            initial: 0.0,
            transition,
            feeds: Feeds::Others,
            level_mismatch_allowed: false,
        }
    }

    /// Sets the current until the model sets one, in amperes.
    pub fn with_initial(mut self, amps: f64) -> Self {
        self.initial = amps;
        self
    }

    /// Feeds the outputs `pins`, and no others than those named here: a constant of the device
    /// (`Mcu::LED`), a bus (`Mcu::DATA`), or names. Call it again for more pins. An input is a compile
    /// error.
    ///
    /// # Panics
    /// After [`SupplyCharacteristics::feeds_nothing`].
    #[track_caller]
    pub fn feeds(mut self, pins: impl FedPins) -> Self {
        match &mut self.feeds {
            Feeds::Named(names) => names.extend(pins.names()),
            Feeds::Others => self.feeds = Feeds::Named(pins.names()),
            Feeds::Nothing => panic!("a supply that `feeds_nothing` cannot feed outputs"),
        }
        self
    }

    /// Feeds no outputs, such as the supply of the analog part.
    ///
    /// # Panics
    /// After [`SupplyCharacteristics::feeds`].
    #[track_caller]
    pub fn feeds_nothing(mut self) -> Self {
        assert!(
            !matches!(self.feeds, Feeds::Named(_)),
            "a supply that `feeds` outputs cannot feed nothing"
        );
        self.feeds = Feeds::Nothing;
        self
    }

    /// Gives no warning about the upper levels of the outputs being off the voltage of this supply, for
    /// outputs that do not follow it, such as those behind a regulator in the device.
    pub fn allow_level_mismatch(mut self) -> Self {
        self.level_mismatch_allowed = true;
        self
    }

    /// The names of the outputs it feeds; `None` for those that no other supply names.
    pub(super) fn outputs(&self) -> Option<&[String]> {
        match &self.feeds {
            Feeds::Others => None,
            Feeds::Named(names) => Some(names),
            Feeds::Nothing => Some(&[]),
        }
    }

    #[track_caller]
    pub(super) fn validate(&self) {
        assert!(
            self.initial.is_finite() && self.initial >= 0.0,
            "the initial current of a supply must be finite and not negative: {}",
            self.initial
        );
        // Ideal steps make the simulation fail to converge.
        assert!(
            self.transition.is_finite() && self.transition > 0.0,
            "the transition time of a supply must be positive: {}",
            self.transition
        );
    }
}

/// How far a supply may be off the upper level of an output, relative to the level.
const LEVEL_TOLERANCE: f64 = 0.1;

/// Finds outputs whose upper level does not fit the voltage of their supply.
#[derive(Debug)]
pub(super) struct SupplyWatch {
    outputs: Vec<WatchedOutput>,
    /// The supplies a warning was given for.
    warned: Vec<usize>,
}

#[derive(Debug)]
struct WatchedOutput {
    pin: usize,
    supply: usize,
    /// The upper level of the output, in volts, and the one it is set to for it.
    volts: f64,
    level: Level,
    /// Whether the supply has been at the level in this analysis.
    supply_arrived: bool,
    /// The first mismatch before the supply arrived: the time and the message.
    early: Option<(f64, String)>,
}

impl SupplyWatch {
    pub(super) fn new(device: &CosimDevice) -> Self {
        let pins = device.pins();
        let supplies = device.supplies_of_outputs();
        let outputs = supplies
            .into_iter()
            .enumerate()
            .filter_map(|(pin, supply)| {
                let supply = supply?;
                let allowed = pins[supply].supply.as_ref()?.level_mismatch_allowed;
                let output = pins[pin].output.as_ref()?;
                let (volts, level) = if output.high > output.low {
                    (output.high, Level::High)
                } else {
                    (output.low, Level::Low)
                };
                // An upper level at `gnd` or below is not that of the supply.
                (!allowed && volts > 0.0).then_some(WatchedOutput {
                    pin,
                    supply,
                    volts,
                    level,
                    supply_arrived: false,
                    early: None,
                })
            });
        SupplyWatch {
            outputs: outputs.collect(),
            warned: Vec::new(),
        }
    }

    /// Checks the voltages of the accepted point at `time`, with what the outputs were set to before.
    pub(super) fn check(&mut self, time: f64, pins: &[PinState], warnings: &mut DeviceWarnings) {
        for output in &mut self.outputs {
            let supply = &pins[output.supply];
            if (supply.voltage - output.volts).abs() <= LEVEL_TOLERANCE * output.volts {
                output.supply_arrived = true;
                output.early = None;
                continue;
            }
            let pin = &pins[output.pin];
            if pin.level != Some(output.level)
                || output.early.is_some()
                || self.warned.contains(&output.supply)
            {
                continue;
            }
            let message = format!(
                "the output {:?} is driven to {} V while its supply {:?} is at {:.3} V, more than \
                 10 % off: the levels of the outputs do not follow the supply, so give them those \
                 at this voltage (`SupplyCharacteristics::allow_level_mismatch` if this is intended)",
                pin.pin.name, output.volts, supply.pin.name, supply.voltage
            );
            if output.supply_arrived {
                warnings.add(time, &message);
                self.warned.push(output.supply);
            } else {
                output.early = Some((time, message));
            }
        }
    }

    /// Gives the warnings for the supplies that never arrived in the analysis that ends, and starts
    /// over for the next one.
    pub(super) fn end_analysis(&mut self, warnings: &mut DeviceWarnings) {
        for output in &mut self.outputs {
            output.supply_arrived = false;
            if let Some((time, message)) = output.early.take()
                && !self.warned.contains(&output.supply)
            {
                warnings.add(time, &message);
                self.warned.push(output.supply);
            }
        }
    }
}
