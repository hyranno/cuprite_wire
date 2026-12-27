//! The part standing for a co-simulated device.

use crate::{
    circuit::PartNodes,
    parts::Part,
    spice::{
        SpicePartInfo,
        digital::{InputCharacteristics, OutputCharacteristics, StageSource},
        spice_number,
        subcircuit::{
            SUBCIRCUIT_REFERENCE, assert_subcircuit_pin, is_identifier, subcircuit_part,
            subcircuit_text,
        },
    },
};
use std::fmt::Write;

use super::{OutputWaves, PinRef};

/// The arguments of a source the models set. A transient analysis adds what the model drives to the
/// DC value `initial` ([`Session::source`]); the other analyses, and the ngspice program, which knows
/// no `EXTERNAL`, take the DC value alone.
///
/// [`Session::source`]: crate::spice::shared::Session::source
fn external(initial: f64) -> String {
    format!("DC {} EXTERNAL", spice_number(initial))
}

/// A pin of a [`CosimDevice`]: an output, an input, or both (a bidirectional GPIO), or a control.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CosimPin {
    /// The pin name: a port of the subcircuit, unique (case-insensitively) among the pins of the device.
    pub name: String,
    /// How the pin drives the circuit, if it is an output.
    pub output: Option<OutputCharacteristics>,
    /// How the pin loads and reads the circuit, if it is an input.
    pub input: Option<InputCharacteristics>,
    /// How the voltage of the pin changes, if it is a control ([`CosimDevice::control`]); a
    /// control is neither an output nor an input.
    pub control: Option<ControlCharacteristics>,
}

/// How the voltage of a control of a [`CosimDevice`] ([`CosimDevice::control`]) changes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ControlCharacteristics {
    /// The voltage until the model sets one, in volts.
    pub initial: f64,
    /// The time every change takes, in seconds, whatever its size: the voltage ramps linearly to
    /// the new value. A small change of a value (e.g. a slider moved during the run) is as gentle
    /// as a large one, and does not ring an LC circuit more than the large one would.
    pub transition: f64,
}

impl ControlCharacteristics {
    /// Changes taking `transition` seconds, starting at 0 V.
    pub fn new(transition: f64) -> Self {
        ControlCharacteristics {
            initial: 0.0,
            transition,
        }
    }

    /// Sets the voltage until the model sets one.
    pub fn with_initial(mut self, initial: f64) -> Self {
        self.initial = initial;
        self
    }

    #[track_caller]
    pub(crate) fn validate(&self) {
        assert!(
            self.initial.is_finite(),
            "the initial voltage of a control must be finite: {}",
            self.initial
        );
        // Ideal steps make the simulation fail to converge.
        assert!(
            self.transition.is_finite() && self.transition > 0.0,
            "the transition time of a control must be positive: {}",
            self.transition
        );
    }
}

/// A pin of a [`CosimDevice`] by its position: what [`CosimDevice::pin_index`] and
/// [`DeviceIo::pin_index`](super::DeviceIo::pin_index) return, to give the pin to the methods of
/// [`DeviceIo`](super::DeviceIo) without looking up its name. It stands for the pin of the device it
/// was taken from; with another device it may name another pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PinIndex(pub(super) usize);

/// The position of the pin named `name` (case-insensitive).
pub(super) fn find_pin<'a>(
    pins: impl IntoIterator<Item = &'a CosimPin>,
    name: &str,
) -> Option<usize> {
    pins.into_iter()
        .position(|pin| pin.name.eq_ignore_ascii_case(name))
}

/// A device whose behavior is a Rust [`DeviceModel`](super::DeviceModel), bound by `name` when
/// the deck is run ([`SpiceDeck::run_with`](crate::spice::SpiceDeck::run_with)). Its pins are those
/// added with [`CosimDevice::output`], [`CosimDevice::input`], [`CosimDevice::bidirectional`] and
/// [`CosimDevice::control`], and `gnd`, the reference of their voltages. Where the pins are known at
/// compile time, [`DevicePins`](super::DevicePins) declares them as the fields of a struct instead.
///
/// It is written as a subcircuit `cuprite_cosim_<name>` (`XU1 <pins...> gnd cuprite_cosim_<name>`).
/// An output pin `p` is an `EXTERNAL` source `VD_p` (at the node `p#d`) behind the switch `SO_p` of
/// the output resistance, opened to high impedance by the `EXTERNAL` source `VE_p` (at `p#e`); an
/// input pin has the elements of [`DigitalLoad`](crate::spice::digital::DigitalLoad) (`CC_p`,
/// `RP_p`, `II_p`). A control `p` is the `EXTERNAL` source `VD_p` alone, at the pin.
///
/// Outputs start `Low`, and bidirectional pins `HiZ`, until the model sets them.
#[derive(Debug, Clone, PartialEq)]
pub struct CosimDevice {
    name: String,
    pins: Vec<CosimPin>,
}

// The values are checked to be finite, so equality is reflexive.
impl Eq for CosimDevice {}

impl CosimDevice {
    /// The reference pin the voltages of all pins are relative to.
    pub const GND: &'static str = "gnd";

    /// # Panics
    /// If `name` is not made of ASCII letters, digits and `_`.
    #[track_caller]
    pub fn new(name: &str) -> Self {
        assert!(
            is_identifier(name),
            "the name of a co-simulated device may only contain ASCII letters, digits and '_': {name:?}"
        );
        CosimDevice {
            name: name.to_string(),
            pins: Vec::new(),
        }
    }

    /// Adds an output pin.
    ///
    /// # Panics
    /// If the name is not made of ASCII letters, digits and `_`, is `gnd`, `ref`, `0` or another
    /// pin's name (case-insensitively), or the characteristics are invalid.
    #[track_caller]
    pub fn output(self, pin: &str, output: OutputCharacteristics) -> Self {
        self.pin(pin, Some(output), None)
    }

    /// Adds an input pin (digital or analog: the model reads its voltage too).
    ///
    /// # Panics
    /// As [`CosimDevice::output`].
    #[track_caller]
    pub fn input(self, pin: &str, input: InputCharacteristics) -> Self {
        self.pin(pin, None, Some(input))
    }

    /// Adds a pin that is both an output and an input.
    ///
    /// # Panics
    /// As [`CosimDevice::output`].
    #[track_caller]
    pub fn bidirectional(
        self,
        pin: &str,
        output: OutputCharacteristics,
        input: InputCharacteristics,
    ) -> Self {
        self.pin(pin, Some(output), Some(input))
    }

    /// Adds a control: an ideal voltage source the model sets with
    /// [`DeviceIo::set_voltage`](super::DeviceIo::set_voltage) to any value, e.g. a parameter of
    /// the circuit changed during the run (the voltage of a supply, a value in the expression of a
    /// behavioral source, the control of a switch). It has no output resistance and no high
    /// impedance, and is not read as an input (its voltage is still given by
    /// [`DeviceIo::voltage`](super::DeviceIo::voltage)).
    ///
    /// # Panics
    /// As [`CosimDevice::output`].
    #[track_caller]
    pub fn control(mut self, pin: &str, control: ControlCharacteristics) -> Self {
        control.validate();
        self.add_pin(CosimPin {
            name: pin.to_string(),
            output: None,
            input: None,
            control: Some(control),
        });
        self
    }

    #[track_caller]
    fn pin(
        mut self,
        name: &str,
        output: Option<OutputCharacteristics>,
        input: Option<InputCharacteristics>,
    ) -> Self {
        if let Some(output) = &output {
            output.validate();
        }
        if let Some(input) = &input {
            input.validate();
        }
        self.add_pin(CosimPin {
            name: name.to_string(),
            output,
            input,
            control: None,
        });
        self
    }

    #[track_caller]
    fn add_pin(&mut self, pin: CosimPin) {
        assert_subcircuit_pin(
            &pin.name,
            self.pins.iter().map(|pin| pin.name.as_str()),
            &format!("the device {:?}", self.name),
        );
        self.pins.push(pin);
    }

    /// The name models are bound by.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The pins in the order they were added (the order of [`PinIndex`]), without `gnd`.
    pub fn pins(&self) -> &[CosimPin] {
        &self.pins
    }

    /// The index of the pin named `name` (case-insensitive), to look it up once before the run.
    ///
    /// # Panics
    /// If the device has no such pin (`gnd` is not one).
    #[track_caller]
    pub fn pin_index(&self, name: &str) -> PinIndex {
        PinIndex(self.index_of(name))
    }

    #[track_caller]
    pub(super) fn index_of(&self, pin: impl PinRef) -> usize {
        pin.index_in(self.pins.iter())
            .unwrap_or_else(|pin| panic!("the device {:?} has no pin {pin}", self.name))
    }

    fn subcircuit_name(&self) -> String {
        format!("cuprite_cosim_{}", self.name)
    }

    fn subcircuit(&self) -> String {
        let ports: Vec<&str> = self.pins.iter().map(|p| p.name.as_str()).collect();
        let mut body = String::new();
        for pin in &self.pins {
            let p = &pin.name;
            let sources = OutputWaves::dc_values(pin)
                .map(|(drive, enable)| (external(drive), enable.map(external)));
            if let (Some(output), Some((drive, enable))) = (&pin.output, &sources) {
                body.push_str(&output.stage_lines(p, 'V', drive, enable.as_deref()));
            }
            if let Some(input) = &pin.input {
                body.push_str(&input.load_lines(p));
            }
            if let (Some(_), Some((drive, _))) = (&pin.control, &sources) {
                let _ = writeln!(
                    body,
                    "{} {p} {SUBCIRCUIT_REFERENCE} {drive}",
                    StageSource::Drive.element('V', p)
                );
            }
        }
        subcircuit_text(&self.subcircuit_name(), &ports, &body)
    }

    /// The name of the `EXTERNAL` source `source` of a pin (`VD_p` drive, `VE_p` enable) as the
    /// callbacks of ngspice give it for the element `element` (`XU1`): `v.xu1.vd_p`.
    pub(crate) fn source_name(element: &str, source: StageSource, pin: &str) -> String {
        format!("v.{element}.{}", source.element('V', pin)).to_ascii_lowercase()
    }
}

impl Part for CosimDevice {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "U".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        self.pins
            .iter()
            .map(|p| p.name.clone())
            .chain([Self::GND.to_string()])
            .collect()
    }
    fn value(&self) -> String {
        self.name.clone()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(subcircuit_part(
            self.pin_ids(),
            self.subcircuit_name(),
            self.subcircuit(),
            [],
        ))
    }
    fn cosim_device(&self) -> Option<&CosimDevice> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subcircuit() {
        let device = CosimDevice::new("mcu")
            .output("pa0", OutputCharacteristics::cmos(3.3))
            .input(
                "adc",
                InputCharacteristics::cmos(3.3).with_capacitance(10e-12),
            );
        assert_eq!(device.pin_ids(), ["pa0", "adc", "gnd"]);
        assert_eq!(
            device.subcircuit(),
            ".subckt cuprite_cosim_mcu pa0 adc ref\n\
             VD_pa0 pa0#d ref DC 0 EXTERNAL\n\
             VE_pa0 pa0#e ref DC 1 EXTERNAL\n\
             SO_pa0 pa0#d pa0 pa0#e ref hiz_pa0\n\
             .model hiz_pa0 SW( vt=0.5 vh=0 ron=50 roff=1e9 )\n\
             CC_adc adc ref 1e-11\n\
             .ends cuprite_cosim_mcu\n"
        );
        assert_eq!(
            CosimDevice::source_name("XU1", StageSource::Drive, "PA0"),
            "v.xu1.vd_pa0"
        );
    }

    #[test]
    fn test_control_subcircuit() {
        let device = CosimDevice::new("panel")
            .control("vin", ControlCharacteristics::new(1e-3).with_initial(2.5));
        assert_eq!(
            device.subcircuit(),
            ".subckt cuprite_cosim_panel vin ref\n\
             VD_vin vin ref DC 2.5 EXTERNAL\n\
             .ends cuprite_cosim_panel\n"
        );
    }

    #[test]
    #[should_panic(expected = "already has a pin \"GND\"")]
    fn test_pin_named_gnd() {
        let _ = CosimDevice::new("mcu").input("GND", InputCharacteristics::cmos(3.3));
    }

    /// The node of the pin `d_p` is not the drive node of the output `p`.
    #[test]
    fn test_internal_nodes_apart_from_pins() {
        let device = CosimDevice::new("mcu")
            .output("p", OutputCharacteristics::cmos(3.3))
            .input("d_p", InputCharacteristics::cmos(3.3));
        let text = device.subcircuit();
        assert!(text.contains("VD_p p#d ref DC 0 EXTERNAL\n"), "{text}");
        assert!(text.contains("CC_d_p d_p ref 5e-12\n"), "{text}");
    }

    #[test]
    #[should_panic(expected = "the pin name \"0\" is reserved")]
    fn test_pin_named_0() {
        let _ = CosimDevice::new("mcu").output("0", OutputCharacteristics::cmos(3.3));
    }

    #[test]
    #[should_panic(expected = "may only contain ASCII letters")]
    fn test_invalid_name() {
        let _ = CosimDevice::new("my mcu");
    }
}
