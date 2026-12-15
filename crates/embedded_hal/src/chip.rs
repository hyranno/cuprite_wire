//! The chips of a [`Board`] on its buses (SPI, I2C): models of their own, driving the pins of
//! their devices, which are peers of the firmware's device.

use std::cell::{RefCell, RefMut};

use cuprite_wire::spice::cosim::{DeviceIo, Peer};

use crate::{Board, State, i2c::I2cChip, spi::SpiChip};

/// A chip of a [`Board`].
pub(crate) struct Chip {
    /// The index of its device in [`State::peers`].
    device: usize,
    pub(crate) model: Model,
}

/// The model of a chip, by its bus.
pub(crate) enum Model {
    Spi(Box<dyn SpiChip>),
    I2c(Box<dyn I2cChip>),
}

impl std::fmt::Debug for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bus = match self.model {
            Model::Spi(_) => "SPI",
            Model::I2c(_) => "I2C",
        };
        f.debug_struct("Chip")
            .field("device", &self.device)
            .field("bus", &bus)
            .finish_non_exhaustive()
    }
}

/// The device of one or more chips, and its pins while the firmware's model lends them.
#[derive(Debug)]
pub(crate) struct PeerSlot {
    name: String,
    peer: Option<Peer>,
}

impl State {
    /// Adds a chip on the device named `device`; returns its index in [`State::chips`].
    pub(crate) fn add_chip(&mut self, device: &str, model: Model) -> usize {
        let index = match self.peers.iter().position(|slot| slot.name == device) {
            Some(index) => index,
            None => {
                self.peers.push(PeerSlot {
                    name: device.to_string(),
                    peer: None,
                });
                self.peers.len() - 1
            }
        };
        self.chips.push(Chip {
            device: index,
            model,
        });
        self.chips.len() - 1
    }

    /// The chip of index `chip`, with the pins of its device.
    ///
    /// # Panics
    /// Outside the run (the pins are not lent), with a message naming the `bus`.
    #[track_caller]
    pub(crate) fn chip(&mut self, chip: usize, bus: &str) -> (&mut Model, DeviceIo<'_>) {
        let chip = &mut self.chips[chip];
        let Some(peer) = self.peers[chip.device].peer.as_mut() else {
            panic!(
                "an {bus} transaction runs only while the firmware runs: make the task in the \
                 closure given to the firmware (`Firmware::new`, `AsyncFirmware::new`), and run \
                 transactions there or in the task"
            );
        };
        (&mut chip.model, peer.io())
    }
}

impl Board {
    /// The names of the devices of the chips ([`Board::spi_device`], [`Board::i2c_bus`]), each
    /// once, to give to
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
            let mut io = state.peers[chip.device].peer.as_mut().expect("lent").io();
            match &mut chip.model {
                Model::Spi(model) => model.step(&mut io),
                Model::I2c(model) => model.step(&mut io),
            }
        }
    }

    /// Gives the pins of the chips' devices back at the end of the step.
    pub(crate) fn return_peers(&self, io: &mut DeviceIo<'_>) {
        for slot in &mut self.state.borrow_mut().peers {
            io.return_peer(slot.peer.take().expect("lent"));
        }
    }
}

/// The chip shared with the test (`Rc<RefCell<_>>`), for a step or a transaction at the time of
/// `io`.
///
/// # Panics
/// If the test holds a borrow of it, across an `.await` where the run goes on.
pub(crate) fn borrow_shared<'a, T: ?Sized>(
    chip: &'a RefCell<T>,
    io: &DeviceIo<'_>,
) -> RefMut<'a, T> {
    let Ok(chip) = chip.try_borrow_mut() else {
        panic!(
            "a shared chip (`Rc<RefCell<_>>`) is borrowed while the run calls it at {:e} s: end \
             the borrow before the next `.await`, as the run goes on there",
            io.time()
        );
    };
    chip
}
