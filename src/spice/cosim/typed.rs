//! Devices declared as a struct with a field for each pin ([`DevicePins`]).

use std::{fmt, marker::PhantomData, ops::Deref};

use super::{
    ControlCharacteristics, CosimDevice, SupplyCharacteristics,
    direction::{Bidirectional, Control, Input, Output, Supply},
};
use crate::{
    circuit::PinNodes,
    parts::Part,
    spice::{
        SpicePartInfo,
        digital::{InputCharacteristics, OutputCharacteristics},
    },
};

/// Derives [`DevicePins`] for a struct with a field for each pin of a device.
pub use cuprite_wire_macros::DevicePins;

/// The pins of a [`CosimDevice`] as a struct, so that they are named by fields and constants instead of
/// strings. Derive it for a struct whose fields have the characteristics of the pins:
///
/// | Type of the field | Pin |
/// |---|---|
/// | [`InputCharacteristics`] | an input ([`CosimDevice::input`]) |
/// | [`OutputCharacteristics`] | an output ([`CosimDevice::output`]) |
/// | `(OutputCharacteristics, InputCharacteristics)` | both ([`CosimDevice::bidirectional`]) |
/// | [`ControlCharacteristics`] | a control ([`CosimDevice::control`]) |
/// | [`SupplyCharacteristics`] | a supply ([`CosimDevice::supply`]) |
/// | an array of one of these, `[InputCharacteristics; 4]` | the pins of a bus: `a0` to `a3` for the field `a` |
///
/// The derive makes, for a struct `Mcu`:
///
/// - `McuNodes`, what [`instantiate_part`](crate::circuit::CircuitBuilder::instantiate_part) returns for
///   the device, with the node of each pin in the field of the same name (`mcu.pwm`), and `gnd`;
/// - a constant for each pin (`Mcu::PWM`, an array for a bus), a [`DevicePin`](super::DevicePin), which
///   the model gives to [`DeviceIo`](super::DeviceIo). Reading an output or driving an input
///   is a compile error.
///
/// The pins have the names of the fields; the names as strings are taken too, everywhere.
///
/// ```
/// use cuprite_wire::{
///     circuit::{CircuitBuilder, Named},
///     spice::{
///         cosim::{DeviceIo, DeviceModel, DevicePins},
///         digital::{InputCharacteristics, OutputCharacteristics},
///     },
/// };
///
/// #[derive(DevicePins)]
/// struct Mcu {
///     button: InputCharacteristics,
///     leds: [OutputCharacteristics; 2],
/// }
///
/// struct Firmware;
///
/// impl DeviceModel for Firmware {
///     fn step(&mut self, io: &mut DeviceIo<'_>) {
///         let pressed = !io.read(Mcu::BUTTON);
///         io.set_bus(Mcu::LEDS, if pressed { 0b11 } else { 0b00 });
///     }
/// }
///
/// let mut bench = CircuitBuilder::<()>::new();
/// let mcu = Mcu {
///     button: InputCharacteristics::cmos(3.3),
///     leds: [(); 2].map(|()| OutputCharacteristics::cmos(3.3)),
/// };
/// let mcu = bench.instantiate_part(Named("mcu", mcu.device("mcu")));
/// bench.connect(mcu.leds[0], mcu.leds[1]);
/// assert_eq!(mcu.leds[1], mcu["leds1"]);
/// ```
///
/// The length of an array is a literal, since it gives the pins their names.
pub trait DevicePins: Sized {
    /// The nodes of the pins of an instance.
    type Nodes: PinNodes + 'static;

    #[doc(hidden)]
    #[track_caller]
    fn add_pins(self, device: CosimDevice) -> CosimDevice;

    /// The device with these pins, whose model is bound by `name`.
    ///
    /// # Panics
    /// If `name` is not made of ASCII letters, digits and `_`, the characteristics of a pin are
    /// invalid, or the device has supplies and an output does not belong to exactly one of them
    /// ([`SupplyCharacteristics::feeds`]).
    #[track_caller]
    fn device(self, name: &str) -> TypedDevice<Self::Nodes> {
        let device = self.add_pins(CosimDevice::new(name));
        device.supplies_of_outputs();
        TypedDevice {
            device,
            nodes: PhantomData,
        }
    }
}

/// The characteristics of a pin, as the type of a field of [`DevicePins`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not say what a pin of a device is",
    label = "not the characteristics of a pin",
    note = "a field of `DevicePins` has the type `InputCharacteristics`, `OutputCharacteristics`, `(OutputCharacteristics, InputCharacteristics)`, `ControlCharacteristics` or `SupplyCharacteristics`, or is an array of one of them"
)]
pub trait PinCharacteristics: sealed::Sealed {
    /// The direction of the pin, of [`direction`](super::direction).
    type Direction;

    #[doc(hidden)]
    #[track_caller]
    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice;
}

mod sealed {
    use super::*;

    pub trait Sealed {}
    impl Sealed for InputCharacteristics {}
    impl Sealed for OutputCharacteristics {}
    impl Sealed for (OutputCharacteristics, InputCharacteristics) {}
    impl Sealed for ControlCharacteristics {}
    impl Sealed for SupplyCharacteristics {}
}

impl PinCharacteristics for InputCharacteristics {
    type Direction = Input;

    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice {
        device.input(pin, self)
    }
}

impl PinCharacteristics for OutputCharacteristics {
    type Direction = Output;

    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice {
        device.output(pin, self)
    }
}

impl PinCharacteristics for (OutputCharacteristics, InputCharacteristics) {
    type Direction = Bidirectional;

    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice {
        device.bidirectional(pin, self.0, self.1)
    }
}

impl PinCharacteristics for ControlCharacteristics {
    type Direction = Control;

    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice {
        device.control(pin, self)
    }
}

impl PinCharacteristics for SupplyCharacteristics {
    type Direction = Supply;

    fn add_to(self, device: CosimDevice, pin: &str) -> CosimDevice {
        device.supply(pin, self)
    }
}

/// A [`CosimDevice`] made from [`DevicePins`], with the type `N` of the nodes of its pins.
///
/// It derefs to the `CosimDevice`, and is converted into it (`.into()`) where devices of different types
/// go together ([`DeviceBench::new`](super::DeviceBench::new)).
pub struct TypedDevice<N> {
    device: CosimDevice,
    nodes: PhantomData<fn() -> N>,
}

// Not derived, which would need the same of `N`.
impl<N> Clone for TypedDevice<N> {
    fn clone(&self) -> Self {
        TypedDevice {
            device: self.device.clone(),
            nodes: PhantomData,
        }
    }
}

impl<N> fmt::Debug for TypedDevice<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.device.fmt(f)
    }
}

impl<N> Deref for TypedDevice<N> {
    type Target = CosimDevice;

    fn deref(&self) -> &CosimDevice {
        &self.device
    }
}

impl<N> From<TypedDevice<N>> for CosimDevice {
    fn from(typed: TypedDevice<N>) -> Self {
        typed.device
    }
}

impl<N: PinNodes + 'static> Part for TypedDevice<N> {
    type Pins = N;

    fn ref_prefix(&self) -> String {
        self.device.ref_prefix()
    }
    fn pin_ids(&self) -> Vec<String> {
        self.device.pin_ids()
    }
    fn value(&self) -> String {
        self.device.value()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        self.device.spice()
    }
    fn cosim_device(&self) -> Option<&CosimDevice> {
        self.device.cosim_device()
    }
}
