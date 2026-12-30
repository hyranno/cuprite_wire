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
    /// and after the end of a write buffer shorter than the read buffer of its `Transfer`. If they
    /// matter to the chip (it decodes a command while it sends data), its driver should choose them
    /// with `Transfer` or `TransferInPlace`.
    ///
    /// A driver may split the same bytes into operations in several ways. [`full_duplex`] gives them
    /// as the chip sees them, one byte sent for each one received, with the undefined ones of the
    /// model's choice.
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

/// Runs `f` on the bytes of a transaction as the chip sees them, whatever the operations they are
/// split into: those the firmware sends while the chip select is low (`mosi`), and as many that the
/// chip answers (`miso`, 0x00 until `f` writes them), which are then given to the operations that
/// read. Returns what `f` returns. For use in [`SpiChip::transaction`].
///
/// ```
/// use cuprite_wire::spice::cosim::DeviceIo;
/// use cuprite_wire_embedded_hal::{SpiChip, full_duplex};
/// use embedded_hal::spi::Operation;
///
/// /// Answers the register of the address in the first byte, from the second byte on.
/// struct Registers([u8; 128]);
///
/// impl SpiChip for Registers {
///     fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
///         full_duplex(operations, 0x00, |mosi, miso| match *mosi {
///             [address, _] if address & 0x80 != 0 => {
///                 miso[1] = self.0[usize::from(address & 0x7f)];
///             }
///             [address, value] => self.0[usize::from(address)] = value,
///             _ => io.warn("a transaction that is not of 2 bytes"),
///         });
///     }
/// }
/// ```
///
/// `fill` is the byte sent where embedded-hal leaves it to the implementation of the bus: during a
/// `Read`, and after the end of a write buffer shorter than the read buffer of its `Transfer`. A
/// driver that works with 0x00 and with 0xFF does not depend on it ([below](#another-fill)). The
/// bytes answered during a `Write`, or after the end of a read buffer shorter than the write
/// buffer, are lost, as on the bus.
///
/// `DelayNs` operations have no bytes and are skipped: a chip that checks the time within a
/// transaction looks at `operations` itself.
///
/// # Another `fill`
///
/// To test a driver with another `fill` without a change of the chip's model, wrap the model:
///
/// ```
/// use cuprite_wire::spice::cosim::DeviceIo;
/// use cuprite_wire_embedded_hal::{SpiChip, full_duplex};
/// use embedded_hal::spi::Operation;
///
/// /// `chip`, with `fill` sent where embedded-hal does not define the byte.
/// struct Filled<C> {
///     chip: C,
///     fill: u8,
/// }
///
/// impl<C: SpiChip> SpiChip for Filled<C> {
///     fn step(&mut self, io: &mut DeviceIo<'_>) {
///         self.chip.step(io);
///     }
///
///     fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
///         full_duplex(operations, self.fill, |mosi, miso| {
///             miso.copy_from_slice(mosi);
///             self.chip.transaction(io, &mut [Operation::TransferInPlace(miso)]);
///         });
///     }
/// }
/// ```
///
/// The chip sees every transaction as one `TransferInPlace`, without the `DelayNs` operations, so
/// this is not for a model that looks at them. `fill` is sent only in a `Read` or a `Transfer` with
/// a shorter write buffer: for a driver that uses only `Write` and `TransferInPlace`, a test with
/// both values shows nothing.
pub fn full_duplex<R>(
    operations: &mut [Operation<'_, u8>],
    fill: u8,
    f: impl FnOnce(&[u8], &mut [u8]) -> R,
) -> R {
    let mut mosi = Vec::new();
    for operation in operations.iter() {
        let end = mosi.len() + clocked_words(operation);
        match operation {
            Operation::Write(words) | Operation::Transfer(_, words) => {
                mosi.extend_from_slice(words);
            }
            Operation::TransferInPlace(words) => mosi.extend_from_slice(words),
            Operation::Read(_) | Operation::DelayNs(_) => {}
        }
        mosi.resize(end, fill);
    }
    let mut miso = vec![0x00; mosi.len()];
    let result = f(&mosi, &mut miso);

    let mut rest = miso.as_slice();
    for operation in operations {
        let (answered, after) = rest.split_at(clocked_words(operation));
        rest = after;
        match operation {
            Operation::Read(words)
            | Operation::Transfer(words, _)
            | Operation::TransferInPlace(words) => words.copy_from_slice(&answered[..words.len()]),
            Operation::Write(_) | Operation::DelayNs(_) => {}
        }
    }
    result
}

/// The number of words on the bus during `operation`.
pub(crate) fn clocked_words(operation: &Operation<'_, u8>) -> usize {
    match operation {
        Operation::Read(words) => words.len(),
        Operation::Write(words) => words.len(),
        Operation::Transfer(read, write) => read.len().max(write.len()),
        Operation::TransferInPlace(words) => words.len(),
        Operation::DelayNs(_) => 0,
    }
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
    /// one takes none, except in a task of `Board::blocking`.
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
/// simulated time, except in a task of `Board::blocking`; an async one takes the time of its
/// transfer.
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
        #[cfg(all(feature = "blocking", not(target_family = "wasm")))]
        if let Some(result) = self.handle.board().block_on_transfer(
            async || embedded_hal_async::spi::SpiDevice::transaction(self, operations).await,
            Ok(()),
        ) {
            return result;
        }
        self.run(operations);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the operations on a chip answering 1, 2, 3, ...; returns the bytes sent.
    fn count_up(operations: &mut [Operation<'_, u8>], fill: u8) -> Vec<u8> {
        full_duplex(operations, fill, |mosi, miso| {
            assert_eq!(miso, vec![0; mosi.len()]);
            for (byte, count) in miso.iter_mut().zip(1..) {
                *byte = count;
            }
            mosi.to_vec()
        })
    }

    /// The same bytes on the bus, split in several ways.
    #[test]
    fn test_split_transactions() {
        let mut data = [0xee; 2];
        let mut operations = [Operation::Write(&[0xa0, 0xa1]), Operation::Read(&mut data)];
        assert_eq!(count_up(&mut operations, 0x00), [0xa0, 0xa1, 0, 0]);
        assert_eq!(data, [3, 4]);

        let mut data = [0xee; 2];
        let (first, second) = data.split_at_mut(1);
        let mut operations = [
            Operation::Write(&[0xa0]),
            Operation::DelayNs(100),
            Operation::Write(&[]),
            Operation::Write(&[0xa1]),
            Operation::Read(first),
            Operation::DelayNs(100),
            Operation::Read(second),
        ];
        assert_eq!(count_up(&mut operations, 0x00), [0xa0, 0xa1, 0, 0]);
        assert_eq!(data, [3, 4]);

        let mut data = [0xee; 4];
        let mut operations = [Operation::Transfer(&mut data, &[0xa0, 0xa1])];
        assert_eq!(count_up(&mut operations, 0x00), [0xa0, 0xa1, 0, 0]);
        assert_eq!(data, [1, 2, 3, 4]);

        let mut data = [0xa0, 0xa1, 0, 0];
        let mut operations = [Operation::TransferInPlace(&mut data)];
        assert_eq!(count_up(&mut operations, 0xff), [0xa0, 0xa1, 0, 0]);
        assert_eq!(data, [1, 2, 3, 4]);
    }

    /// A read buffer shorter than the write buffer, and the operations after it.
    #[test]
    fn test_short_read_buffer() {
        let (mut short, mut after) = ([0xee; 1], [0xee; 1]);
        let mut operations = [
            Operation::Transfer(&mut short, &[0xa0, 0xa1, 0xa2]),
            Operation::Read(&mut after),
        ];
        assert_eq!(count_up(&mut operations, 0x00), [0xa0, 0xa1, 0xa2, 0]);
        assert_eq!((short, after), ([1], [4]));
    }

    /// The bytes that embedded-hal does not define.
    #[test]
    fn test_fill() {
        let (mut long, mut data) = ([0; 3], [0; 1]);
        let mut operations = [
            Operation::Transfer(&mut long, &[0xa0]),
            Operation::Read(&mut data),
            Operation::Write(&[0xa1]),
        ];
        let sent = count_up(&mut operations, 0xff);
        assert_eq!(sent, [0xa0, 0xff, 0xff, 0xff, 0xa1]);
        assert_eq!((long, data), ([1, 2, 3], [4]));
    }

    #[test]
    fn test_no_bytes() {
        assert_eq!(count_up(&mut [], 0xff), []);
        let mut operations = [Operation::DelayNs(5), Operation::Read(&mut [])];
        assert_eq!(count_up(&mut operations, 0xff), []);
    }
}
