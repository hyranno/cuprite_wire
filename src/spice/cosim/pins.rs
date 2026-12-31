//! How a pin of a device is given: by its name, by its [`PinIndex`], or as a [`DevicePin`], whose type
//! has its direction.

use std::{fmt, marker::PhantomData};

use super::{CosimPin, PinIndex, device::find_pin};
use direction::{Bidirectional, Driven, Levels, Output, Readable, Supply};

/// The directions of a [`DevicePin`].
pub mod direction {
    use super::sealed::Direction;

    /// An input ([`CosimDevice::input`](super::super::CosimDevice::input)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Input {}

    /// An output ([`CosimDevice::output`](super::super::CosimDevice::output)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Output {}

    /// An output and an input ([`CosimDevice::bidirectional`](super::super::CosimDevice::bidirectional)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Bidirectional {}

    /// A control ([`CosimDevice::control`](super::super::CosimDevice::control)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Control {}

    /// A supply ([`CosimDevice::supply`](super::super::CosimDevice::supply)).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Supply {}

    impl Direction for Input {}
    impl Direction for Output {}
    impl Direction for Bidirectional {}
    impl Direction for Control {}
    impl Direction for Supply {}

    /// The directions that can be read: [`Input`] and [`Bidirectional`].
    pub trait Readable: Direction {}
    impl Readable for Input {}
    impl Readable for Bidirectional {}

    /// The directions that can be driven to a level: [`Output`] and [`Bidirectional`].
    pub trait Levels: Driven {}
    impl Levels for Output {}
    impl Levels for Bidirectional {}

    /// The directions that can be driven to a voltage: [`Output`], [`Bidirectional`] and [`Control`].
    pub trait Driven: Direction {}
    impl Driven for Output {}
    impl Driven for Bidirectional {}
    impl Driven for Control {}
}

/// A pin of a device known at compile time, with its direction `D` (of [`direction`]): the constants
/// that [`#[derive(DevicePins)]`](super::DevicePins) makes (`Mcu::PWM`).
///
/// It is looked up by its name, so one of another device is a panic, unless that device has a pin with
/// the same name.
pub struct DevicePin<D> {
    name: &'static str,
    /// The position in the device the constant was made for, tried first.
    index: usize,
    direction: PhantomData<fn() -> D>,
}

impl<D> DevicePin<D> {
    #[doc(hidden)]
    pub const fn new(name: &'static str, index: usize) -> Self {
        DevicePin {
            name,
            index,
            direction: PhantomData,
        }
    }

    /// The name of the pin.
    pub const fn name(&self) -> &'static str {
        self.name
    }
}

// Not derived, which would need the same of `D`.
impl<D> Clone for DevicePin<D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<D> Copy for DevicePin<D> {}

impl<D> fmt::Debug for DevicePin<D> {
    /// The name, as that of a pin given by it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.name.fmt(f)
    }
}

impl<D> From<DevicePin<D>> for String {
    fn from(pin: DevicePin<D>) -> Self {
        pin.name.to_string()
    }
}

impl<D> From<&DevicePin<D>> for String {
    fn from(pin: &DevicePin<D>) -> Self {
        pin.name.to_string()
    }
}

/// A pin given to the methods of [`DeviceIo`](super::DeviceIo) and [`DeviceBench`](super::DeviceBench):
/// a constant of the device ([`DevicePin`]), its name (`&str`, `String`, anything `AsRef<str>`),
/// case-insensitive, or its [`PinIndex`].
pub trait PinRef: sealed::Sealed {}

/// A pin to read: a [`DevicePin`] of an input or a bidirectional pin, or any other [`PinRef`], whose
/// direction is checked in the run.
#[diagnostic::on_unimplemented(
    message = "this pin cannot be read",
    label = "a `{Self}` is not an input",
    note = "inputs and bidirectional pins are read; `DeviceIo::voltage` gives the voltage of any pin"
)]
pub trait ReadPinRef: PinRef {}

/// A pin to drive to a level: a [`DevicePin`] of an output or a bidirectional pin, or any other
/// [`PinRef`], whose direction is checked in the run.
#[diagnostic::on_unimplemented(
    message = "this pin cannot be driven to a level",
    label = "a `{Self}` is not an output",
    note = "outputs and bidirectional pins are driven to a level; a control is set with `DeviceIo::set_voltage`, and the current of a supply with `DeviceIo::set_supply_current`"
)]
pub trait LevelPinRef: DrivenPinRef {}

/// A pin to drive to a voltage: a [`DevicePin`] of an output, a bidirectional pin or a control, or any
/// other [`PinRef`], whose direction is checked in the run.
#[diagnostic::on_unimplemented(
    message = "this pin cannot be driven to a voltage",
    label = "a `{Self}` is neither an output nor a control",
    note = "outputs, bidirectional pins and controls are driven to a voltage; the current of a supply is set with `DeviceIo::set_supply_current`"
)]
pub trait DrivenPinRef: PinRef {}

/// A bidirectional pin: a [`DevicePin`] of one, or any other [`PinRef`], whose direction is checked in
/// the run.
#[diagnostic::on_unimplemented(
    message = "this pin is not bidirectional",
    label = "a `{Self}` is not a bidirectional pin",
    note = "an open-drain pin drives the line and reads it: give its field in the device the type `(OutputCharacteristics, InputCharacteristics)`"
)]
pub trait BidirectionalPinRef: ReadPinRef + LevelPinRef {}

/// A supply: a [`DevicePin`] of one, or any other [`PinRef`], which is checked in the run.
#[diagnostic::on_unimplemented(
    message = "this pin is not a supply",
    label = "a `{Self}` draws no supply current",
    note = "give the supply pin of the device a field of the type `SupplyCharacteristics`"
)]
pub trait SupplyPinRef: PinRef {}

/// The outputs a supply feeds ([`SupplyCharacteristics::feeds`](super::SupplyCharacteristics::feeds)): a
/// [`DevicePin`] of an output or a bidirectional pin, a bus of them (`Mcu::DATA`), or one or several
/// names, which are checked when the device is made.
#[diagnostic::on_unimplemented(
    message = "a supply does not feed this pin",
    label = "a `{Self}` is not an output",
    note = "a supply feeds outputs and bidirectional pins: `Mcu::LED`, a bus `Mcu::DATA`, or their names"
)]
pub trait FedPins: sealed::Names {}

impl<T: sealed::Sealed> PinRef for T {}

/// Implements the traits of the directions for the pins that have none.
macro_rules! checked_in_the_run {
    ($($name:ident),*) => { $(
        impl<T: AsRef<str>> $name for T {}
        impl $name for PinIndex {}
        impl $name for &PinIndex {}
    )* };
}
checked_in_the_run!(
    ReadPinRef,
    LevelPinRef,
    DrivenPinRef,
    BidirectionalPinRef,
    SupplyPinRef
);

impl<D: Readable> ReadPinRef for DevicePin<D> {}
impl<D: Readable> ReadPinRef for &DevicePin<D> {}
impl<D: Levels> LevelPinRef for DevicePin<D> {}
impl<D: Levels> LevelPinRef for &DevicePin<D> {}
impl<D: Driven> DrivenPinRef for DevicePin<D> {}
impl<D: Driven> DrivenPinRef for &DevicePin<D> {}
impl BidirectionalPinRef for DevicePin<Bidirectional> {}
impl BidirectionalPinRef for &DevicePin<Bidirectional> {}
impl SupplyPinRef for DevicePin<Supply> {}
impl SupplyPinRef for &DevicePin<Supply> {}

/// Implements [`FedPins`] for one pin of a type, and for several. The directions are written out, as the
/// message of the compile error would be that of [`Levels`] with one implementation for `DevicePin<D>`.
macro_rules! fed_pins {
    ($($pin:ty),*) => { $(
        impl FedPins for $pin {}
        impl sealed::Names for $pin {
            fn names(self) -> Vec<String> {
                vec![self.into()]
            }
        }
        impl<const N: usize> FedPins for [$pin; N] {}
        impl<const N: usize> sealed::Names for [$pin; N] {
            fn names(self) -> Vec<String> {
                self.into_iter().map(Into::into).collect()
            }
        }
        impl FedPins for Vec<$pin> {}
        impl sealed::Names for Vec<$pin> {
            fn names(self) -> Vec<String> {
                self.into_iter().map(Into::into).collect()
            }
        }
    )* };
}
fed_pins!(DevicePin<Output>, DevicePin<Bidirectional>, &str, String);

pub(super) mod sealed {
    use super::*;

    pub trait Direction {}

    pub trait Names {
        /// The names of the pins.
        fn names(self) -> Vec<String>;
    }

    pub trait Sealed {
        /// The index of the pin in the pins of a device; the error describes a pin it does not have.
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String>;
    }

    fn by_name<'a>(pins: impl Iterator<Item = &'a CosimPin>, name: &str) -> Result<usize, String> {
        find_pin(pins, name).ok_or_else(|| format!("{name:?}"))
    }

    impl<T: AsRef<str>> Sealed for T {
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String> {
            by_name(pins, self.as_ref())
        }
    }

    impl Sealed for PinIndex {
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String> {
            match pins.clone().nth(self.0) {
                Some(_) => Ok(self.0),
                None => Err(format!("{self:?}")),
            }
        }
    }

    impl Sealed for &PinIndex {
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String> {
            (*self).index_in(pins)
        }
    }

    impl<D> Sealed for DevicePin<D> {
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String> {
            match pins.clone().nth(self.index) {
                Some(pin) if pin.name == self.name => Ok(self.index),
                // A pin of another device.
                _ => by_name(pins, self.name),
            }
        }
    }

    impl<D> Sealed for &DevicePin<D> {
        fn index_in<'a>(
            &self,
            pins: impl Iterator<Item = &'a CosimPin> + Clone,
        ) -> Result<usize, String> {
            (*self).index_in(pins)
        }
    }
}
