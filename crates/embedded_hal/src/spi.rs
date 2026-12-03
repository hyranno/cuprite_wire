//! Chips on SPI buses: models of their own, driving the pins of their devices (peers of the
//! firmware's device), reached by the firmware through `SpiDevice`.

use std::convert::Infallible;

use cuprite_wire::spice::cosim::{DeviceIo, Peer};
use embedded_hal::spi::{self, Operation};

use crate::{Board, Handle};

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
    /// A blocking transaction takes no simulated time, `DelayNs` operations included: they are
    /// in `operations` for a chip that checks its timing, but do not advance the time. An async
    /// transaction (with the feature `async`) takes the time of its words at the clock of the
    /// device and of its `DelayNs` operations, and the chip sees it whole at its end (as chip
    /// select rises): a DAC's output changes then, and a conversion read is of that time.
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]);
}

/// A chip of a [`Board`].
pub(crate) struct Chip {
    /// The index of its device in [`State::peers`](crate::State).
    device: usize,
    model: Box<dyn SpiChip>,
}

impl std::fmt::Debug for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chip")
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

/// The device of one or more chips, and its pins while the firmware's model lends them.
#[derive(Debug)]
pub(crate) struct PeerSlot {
    name: String,
    peer: Option<Peer>,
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
        let index = match state.peers.iter().position(|slot| slot.name == device) {
            Some(index) => index,
            None => {
                state.peers.push(PeerSlot {
                    name: device.to_string(),
                    peer: None,
                });
                state.peers.len() - 1
            }
        };
        state.chips.push(Chip {
            device: index,
            model: Box::new(chip),
        });
        SpiDeviceHandle {
            handle: self.handle(state.chips.len()),
            clock,
        }
    }

    /// The names of the devices of the chips ([`Board::spi_device`]), each once, to give to
    /// [`DeviceModels::with_peers`](cuprite_wire::spice::cosim::DeviceModels::with_peers):
    ///
    /// ```rust,ignore
    /// DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware)
    /// ```
    pub fn peer_devices(&self) -> Vec<String> {
        let state = self.state.borrow();
        state.peers.iter().map(|slot| slot.name.clone()).collect()
    }

    /// Takes the pins of the chips' devices out for the step, and runs the chips.
    pub(crate) fn lend_peers(&self, io: &mut DeviceIo<'_>) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        for slot in &mut state.peers {
            slot.peer = Some(io.take_peer(&slot.name));
        }
        for chip in &mut state.chips {
            let peer = state.peers[chip.device].peer.as_mut().expect("lent");
            chip.model.step(&mut peer.io());
        }
    }

    /// Gives the pins of the chips' devices back at the end of the step.
    pub(crate) fn return_peers(&self, io: &mut DeviceIo<'_>) {
        for slot in &mut self.state.borrow_mut().peers {
            io.return_peer(slot.peer.take().expect("lent"));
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
    /// Runs a transaction on the chip, now.
    ///
    /// # Panics
    /// Outside the run.
    #[track_caller]
    pub(crate) fn run(&self, operations: &mut [Operation<'_, u8>]) {
        let mut state = self.handle.state_mut();
        let state = &mut *state;
        let chip = &mut state.chips[self.handle.index];
        let Some(peer) = state.peers[chip.device].peer.as_mut() else {
            panic!(
                "an SPI transaction runs only while the firmware runs: make the task in the \
                 closure given to the firmware (`Firmware::new`, `AsyncFirmware::new`), and run \
                 transactions there or in the task"
            );
        };
        chip.model.transaction(&mut peer.io(), operations);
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
