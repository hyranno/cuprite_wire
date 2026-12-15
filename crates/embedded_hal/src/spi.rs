//! Chips on SPI buses, reached by the firmware through `SpiDevice`.

use std::{cell::RefCell, convert::Infallible, rc::Rc};

use cuprite_wire::spice::cosim::DeviceIo;
use embedded_hal::spi::{self, Operation};

use crate::{
    Board, Handle,
    chip::{Model, borrow_shared},
};

/// The model of a chip on an SPI bus (an ADC, a DAC, a sensor), driving the pins of a
/// [`CosimDevice`](cuprite_wire::spice::cosim::CosimDevice) of its own, as a firmware would see
/// it at the level of transactions: the clock and data lines are not in the circuit, while the
/// chip's analog pins and its other digital pins (e.g. a data-ready output) are.
///
/// A chip is put on a [`Board`] with [`Board::spi_device`]. The firmware's model has the pins of
/// the chip's device as a peer ([`DeviceModels::with_peers`] with [`Board::peer_devices`]), so a
/// transaction reads and drives them at the time of the firmware's step, whatever the order of
/// the devices in the netlist: a value written to a DAC is in the circuit from that point on, and
/// a conversion read from an ADC is of the voltages at that point.
///
/// [`DeviceModels::with_peers`]: cuprite_wire::spice::cosim::DeviceModels::with_peers
pub trait SpiChip {
    /// Called at every accepted point, before the firmware, with the pins of the chip's device:
    /// what the chip does on its own (conversions, timers, a data-ready output). The default does
    /// nothing. As for a model of its own, [`DeviceIo::is_first_point`] is true at the first point
    /// of each transient analysis, and [`DeviceIo::wake_at`] asks for a time point. An output set
    /// at time 0 reaches the firmware's inputs at the next point: until then a pin is as the
    /// device starts it (`Low`, or `HiZ` for a bidirectional pin with a pull-up in the circuit).
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let _ = io;
    }

    /// One transaction of the firmware (chip select low, the operations, chip select high), with
    /// the pins of the chip's device at the time of the firmware's step. The chip fills the words
    /// read (`Read`, the read buffer of `Transfer`, `TransferInPlace`).
    ///
    /// embedded-hal leaves to the implementation of the bus which words are sent during a `Read`
    /// and after the end of a write buffer shorter than the read buffer of its `Transfer`. A model
    /// takes them as 0x00. If they matter to the chip (it decodes a command while it sends data),
    /// its driver should choose them with `Transfer` or `TransferInPlace`, as another
    /// implementation may send others, such as 0xFF.
    ///
    /// A blocking transaction takes no simulated time, `DelayNs` operations included: they are
    /// in `operations` for a chip that checks its timing, but do not advance the time. An async
    /// transaction (with the feature `async`) takes the time of its words at the clock of the
    /// device and of its `DelayNs` operations, and the chip sees it whole at its end (as chip
    /// select rises): a DAC's output changes then, and a conversion read is of that time.
    /// If the chip sets an output to another level ([`DeviceIo::set`]), the transaction ends with
    /// the edge, so the firmware reads the new level after it; a blocking one ends before it.
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]);
}

/// A chip shared with the test, which keeps a clone to look at the chip or change it (make it fail)
/// during the run and after it.
///
/// # Panics
/// A step or a transaction panics if the chip is borrowed then: a borrow held across an `.await`
/// of a test, where the run goes on.
impl<T: SpiChip + ?Sized> SpiChip for Rc<RefCell<T>> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        borrow_shared(self, io).step(io);
    }

    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        borrow_shared(self, io).transaction(io, operations);
    }
}

impl Board {
    /// An SPI device (`SpiDevice`, with its own chip select) reaching the chip `chip`, whose pins
    /// are those of the [`CosimDevice`](cuprite_wire::spice::cosim::CosimDevice) named `device`,
    /// clocked at `clock` hertz. The clock sets the time an async transaction takes; a blocking
    /// one takes none.
    /// Several chips may share a device (e.g. a device for a whole analog front end); their
    /// [`SpiChip::step`]s are called in the order of their creation.
    ///
    /// The device must be a peer of the firmware's device: bind the firmware with
    /// [`DeviceModels::with_peers`](cuprite_wire::spice::cosim::DeviceModels::with_peers) and
    /// [`Board::peer_devices`].
    ///
    /// # Panics
    /// If `clock` is not positive, or a firmware has started running with the board.
    #[track_caller]
    pub fn spi_device(
        &self,
        device: &str,
        clock: f64,
        chip: impl SpiChip + 'static,
    ) -> SpiDeviceHandle {
        assert!(clock > 0.0, "the clock must be positive: {clock}");
        let mut state = self.new_pin();
        let chip = state.add_chip(device, Model::Spi(Box::new(chip)));
        SpiDeviceHandle {
            handle: self.handle_at(chip),
            clock,
        }
    }
}

/// An SPI device of a [`Board`] (`SpiDevice`, and the async `SpiDevice` with the feature
/// `async`): its transactions go to a chip ([`SpiChip`]). A blocking transaction takes no
/// simulated time; an async one takes the time of its transfer.
#[derive(Debug, Clone)]
pub struct SpiDeviceHandle {
    pub(crate) handle: Handle,
    /// The clock, in hertz (the time of an async transaction).
    #[cfg_attr(not(feature = "async"), allow(dead_code))]
    pub(crate) clock: f64,
}

impl SpiDeviceHandle {
    /// Runs a transaction on the chip, now; returns when the levels it changed settle
    /// ([`DeviceIo::levels_settle_at`]).
    ///
    /// # Panics
    /// Outside the run.
    #[track_caller]
    pub(crate) fn run(&self, operations: &mut [Operation<'_, u8>]) -> Option<f64> {
        let mut state = self.handle.state_mut();
        let (Model::Spi(chip), mut io) = state.chip(self.handle.index, "SPI") else {
            unreachable!("not an SPI chip");
        };
        chip.transaction(&mut io, operations);
        io.levels_settle_at()
    }
}

impl spi::ErrorType for SpiDeviceHandle {
    type Error = Infallible;
}

impl spi::SpiDevice for SpiDeviceHandle {
    /// # Panics
    /// Outside the run: a transaction reads and drives the chip's pins, so it runs only while
    /// the firmware runs.
    #[track_caller]
    fn transaction(&mut self, operations: &mut [Operation<'_, u8>]) -> Result<(), Infallible> {
        self.run(operations);
        Ok(())
    }
}
