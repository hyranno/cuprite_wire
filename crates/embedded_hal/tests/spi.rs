//! Chips on SPI buses through a periodic task.

use std::{cell::Cell, rc::Rc};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        analysis::{Probe, Tran},
        cosim::{CosimDevice, DeviceIo, DeviceModels},
        digital::OutputCharacteristics,
    },
};
use cuprite_wire_embedded_hal::{Board, Firmware, SpiChip};
use embedded_hal::spi::{Operation, SpiDevice};

/// A DAC writing the byte it receives, in tenths of a volt, to its pin; counts its steps.
struct Dac {
    pin: &'static str,
    steps: Rc<Cell<usize>>,
}

impl SpiChip for Dac {
    fn step(&mut self, _io: &mut DeviceIo<'_>) {
        self.steps.set(self.steps.get() + 1);
    }

    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        let [Operation::Write([tenths])] = operations else {
            panic!("{operations:?}");
        };
        io.set_voltage(self.pin, f64::from(*tenths) / 10.0);
    }
}

/// A device `afe` with the outputs `a` and `b` (nets `A` and `B`), and an `mcu` without pins; the
/// deck runs 10 us.
fn bench() -> (SpiceDeck, Tran, Probe, Probe) {
    let mut bench = CircuitBuilder::new();
    let output = OutputCharacteristics::cmos(3.3);
    let mcu = bench.instantiate_part(CosimDevice::new("mcu"));
    let afe = bench.instantiate_part(
        CosimDevice::new("afe")
            .output("a", output.clone())
            .output("b", output),
    );
    bench.label(afe["a"], NetLabel::local("A"));
    bench.label(afe["b"], NetLabel::local("B"));
    for gnd in [mcu[CosimDevice::GND], afe[CosimDevice::GND]] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck();
    let (a, b) = (deck.voltage("/A").unwrap(), deck.voltage("/B").unwrap());
    let tran = Tran::new(0.1e-6, 10e-6).probe(&a).probe(&b);
    (deck.analysis(&tran), tran, a, b)
}

/// Two chips on one device: each SPI device reaches its own chip, the device is a peer once, and
/// the chips run at every accepted point, also between the firmware's steps.
#[test]
fn test_chips_sharing_a_device() {
    let steps = Rc::new(Cell::new(0));
    let board = Board::new();
    let mut a = board.spi_device(
        "afe",
        1e6,
        Dac {
            pin: "a",
            steps: steps.clone(),
        },
    );
    let mut b = board.spi_device(
        "afe",
        1e6,
        Dac {
            pin: "b",
            steps: Rc::new(Cell::new(0)),
        },
    );
    assert_eq!(board.peer_devices(), ["afe"]);
    // 1 V and 2 V from time 0, then 3 V on `b` at the step at 5 us.
    let mut mcu = Firmware::new(
        &board,
        5e-6,
        move || {
            a.write(&[10]).unwrap();
            b.write(&[20]).unwrap();
            (b, 0)
        },
        |(b, step): &mut (_, u32)| {
            if *step == 1 {
                b.write(&[30]).unwrap();
            }
            *step += 1;
        },
    );
    let (deck, tran, probe_a, probe_b) = bench();
    let simulation = deck
        .run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))
        .unwrap();
    let result = simulation.result(&tran).unwrap();
    let at = |probe, time| result.interpolate(probe, time).unwrap().unwrap();
    assert!((at(&probe_a, 1e-6) - 1.0).abs() < 1e-3);
    assert!((at(&probe_b, 4e-6) - 2.0).abs() < 1e-3);
    assert!((at(&probe_b, 6e-6) - 3.0).abs() < 1e-3);
    assert!((at(&probe_a, 9e-6) - 1.0).abs() < 1e-3);
    assert_eq!(mcu.task().unwrap().1, 3);
    assert!(steps.get() > 10, "{}", steps.get());
}

/// A transaction before the run has no pins to drive.
#[test]
#[should_panic(expected = "an SPI transaction runs only while the firmware runs")]
fn test_transaction_before_the_run() {
    let board = Board::new();
    let mut dac = board.spi_device(
        "afe",
        1e6,
        Dac {
            pin: "a",
            steps: Rc::new(Cell::new(0)),
        },
    );
    dac.write(&[10]).unwrap();
}
