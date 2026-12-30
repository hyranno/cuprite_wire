//! Chips on I2C buses, reached by the firmware through `I2c` at their addresses.

use std::{cell::RefCell, rc::Rc};

use cuprite_wire::spice::cosim::DeviceIo;
use embedded_hal::i2c::{self, ErrorKind, NoAcknowledgeSource, Operation, SevenBitAddress};

use crate::{
    Board, Handle,
    chip::{Model, borrow_shared},
};

/// The model of a chip on an I2C bus (an EEPROM, a sensor, a port expander), driving the pins of
/// a [`CosimDevice`](cuprite_wire::spice::cosim::CosimDevice) of its own, as a firmware would see
/// it at the level of transactions: SCL and SDA are not in the circuit, while the chip's other
/// pins (analog inputs, an alert output) are.
///
/// A chip is put on a bus at its address with [`I2cBusHandle::with_chip`]. As with an
/// [`SpiChip`](crate::SpiChip), the firmware's model has the pins of the chip's device as a peer
/// ([`DeviceModels::with_peers`] with [`Board::peer_devices`]), so a transaction reads and drives
/// them at the time of the firmware's step, whatever the order of the devices in the netlist.
///
/// [`DeviceModels::with_peers`]: cuprite_wire::spice::cosim::DeviceModels::with_peers
pub trait I2cChip {
    /// Called at every accepted point, before the firmware, with the pins of the chip's device:
    /// what the chip does on its own (conversions, a write cycle). The default does nothing. As for
    /// [`SpiChip::step`](crate::SpiChip::step), [`DeviceIo::is_first_point`] is true at the first
    /// point of each transient analysis (power-on), and an output set at time 0 reaches the
    /// firmware's inputs at the next point.
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let _ = io;
    }

    /// One transaction of the firmware addressed to the chip (a start condition, the operations
    /// with a repeated start where the direction changes, a stop condition), with the pins of the
    /// chip's device at the time of the firmware's step. The chip fills the bytes read, or does
    /// not acknowledge: `Err(ErrorKind::NoAcknowledge(..))`, e.g. its address during an EEPROM's
    /// write cycle, which the firmware polls for.
    ///
    /// A blocking transaction takes no simulated time. An async transaction (with the feature
    /// `async`) takes the time of its bytes at the clock of the bus, 9 bits each (the
    /// acknowledge included) with an address byte at the start and at each repeated start, and
    /// the chip sees it whole at its end (at the stop condition), as for an SPI chip. It takes
    /// that time also when the chip does not acknowledge.
    ///
    /// # Errors
    /// What the firmware gets for the transaction (`I2c` errors are [`ErrorKind`]s).
    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind>;
}

/// A chip shared with the test, as for an [`SpiChip`](crate::SpiChip).
///
/// # Panics
/// A step or a transaction panics if the chip is borrowed then: a borrow held across an `.await`
/// of a test, where the run goes on.
impl<T: I2cChip + ?Sized> I2cChip for Rc<RefCell<T>> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        borrow_shared(self, io).step(io);
    }

    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        borrow_shared(self, io).transaction(io, operations)
    }
}

/// An I2C bus of a [`Board`].
#[derive(Debug)]
pub(crate) struct Bus {
    /// The clock, in hertz (the time of an async transaction).
    #[cfg_attr(not(feature = "async"), allow(dead_code))]
    pub(crate) clock: f64,
    /// Each chip: its address, and its index in [`State::chips`](crate::State).
    chips: Vec<(SevenBitAddress, usize)>,
}

impl Board {
    /// An I2C bus (`I2c`, 7-bit addresses) clocked at `clock` hertz, without chips: put them on it
    /// with [`I2cBusHandle::with_chip`]. The clock sets the time an async transaction takes; a
    /// blocking one takes none, except in a task of `Board::blocking`. A transaction to an address
    /// without a chip is not acknowledged.
    ///
    /// # Panics
    /// If `clock` is not positive, or a firmware has started running with the board.
    #[track_caller]
    pub fn i2c_bus(&self, clock: f64) -> I2cBusHandle {
        assert!(clock > 0.0, "the clock must be positive: {clock}");
        let mut state = self.new_pin();
        state.i2c_buses.push(Bus {
            clock,
            chips: Vec::new(),
        });
        I2cBusHandle {
            handle: self.handle(state.i2c_buses.len()),
        }
    }
}

/// An I2C bus of a [`Board`] (`I2c`, and the async `I2c` with the feature `async`): its
/// transactions go to the chip ([`I2cChip`]) at their address. A blocking transaction takes no
/// simulated time, except in a task of `Board::blocking`; an async one takes the time of its
/// transfer.
///
/// A clone is the same bus, as for the pins.
#[derive(Debug, Clone)]
pub struct I2cBusHandle {
    pub(crate) handle: Handle,
}

impl I2cBusHandle {
    /// Puts the chip `chip` on the bus at `address`, with the pins of the
    /// [`CosimDevice`](cuprite_wire::spice::cosim::CosimDevice) named `device`. The device must be
    /// a peer of the firmware's device ([`Board::peer_devices`]), and may be shared with other
    /// chips, as for [`Board::spi_device`].
    ///
    /// # Panics
    /// If `address` is not a 7-bit address or a chip is at it already, or a firmware has started
    /// running with the board.
    #[track_caller]
    #[must_use]
    pub fn with_chip(
        self,
        device: &str,
        address: SevenBitAddress,
        chip: impl I2cChip + 'static,
    ) -> Self {
        assert!(address <= 0x7f, "not a 7-bit address: {address:#x}");
        let board = self.handle.board();
        let mut state = board.new_pin();
        let bus = &state.i2c_buses[self.handle.index];
        assert!(
            bus.chips.iter().all(|&(at, _)| at != address),
            "a chip is at the address {address:#04x} already"
        );
        let chip = state.add_chip(device, Model::I2c(Box::new(chip)));
        state.i2c_buses[self.handle.index]
            .chips
            .push((address, chip));
        drop(state);
        self
    }

    /// The clock of the bus, in hertz.
    #[cfg(feature = "async")]
    pub(crate) fn clock(&self) -> f64 {
        self.handle.state().i2c_buses[self.handle.index].clock
    }

    /// Runs a transaction on the chip at `address`, now; also returns when the levels it changed
    /// settle ([`DeviceIo::levels_settle_at`]).
    ///
    /// # Panics
    /// Outside the run, if a chip is at the address.
    #[track_caller]
    pub(crate) fn run(
        &self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> (Result<(), ErrorKind>, Option<f64>) {
        let mut state = self.handle.state_mut();
        let chips = &state.i2c_buses[self.handle.index].chips;
        let Some(&(_, chip)) = chips.iter().find(|&&(at, _)| at == address) else {
            let absent = ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address);
            return (Err(absent), None);
        };
        let (Model::I2c(chip), mut io) = state.chip(chip, "I2C") else {
            unreachable!("not an I2C chip");
        };
        let result = chip.transaction(&mut io, operations);
        (result, io.levels_settle_at())
    }
}

impl i2c::ErrorType for I2cBusHandle {
    type Error = ErrorKind;
}

impl i2c::I2c for I2cBusHandle {
    /// # Panics
    /// Outside the run: a transaction reads and drives the chip's pins, so it runs only while
    /// the firmware runs.
    #[track_caller]
    fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        #[cfg(all(feature = "blocking", not(target_family = "wasm")))]
        if let Some(result) = self.handle.board().block_on_transfer(
            async || embedded_hal_async::i2c::I2c::transaction(self, address, operations).await,
            Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address)),
        ) {
            return result;
        }
        self.run(address, operations).0
    }
}
