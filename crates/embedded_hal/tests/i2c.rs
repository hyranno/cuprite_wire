//! Chips on I2C buses through a periodic task.

use std::{cell::RefCell, rc::Rc};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        analysis::{Probe, Tran},
        cosim::{CosimDevice, DeviceIo, DeviceModels, peripherals::reached},
        digital::OutputCharacteristics,
    },
};
use cuprite_wire_embedded_hal::{Board, Firmware, I2cChip};
use embedded_hal::i2c::{ErrorKind, I2c, NoAcknowledgeSource, Operation};

/// A register driving its pin to its value, in tenths of a volt: a write of one byte sets it, a
/// read gets it.
struct Register {
    pin: &'static str,
    value: u8,
}

impl Register {
    fn new(pin: &'static str) -> Self {
        Register { pin, value: 0 }
    }
}

impl I2cChip for Register {
    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        for operation in operations {
            match operation {
                Operation::Write([value]) => {
                    self.value = *value;
                    io.set_voltage(self.pin, f64::from(*value) / 10.0);
                }
                Operation::Read([value]) => *value = self.value,
                _ => return Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Data)),
            }
        }
        Ok(())
    }
}

/// A chip busy for 3 us after each write, not acknowledging its address then; logs the times of
/// the transactions it acknowledges.
struct Slow {
    busy_until: f64,
    log: Rc<RefCell<Vec<f64>>>,
}

impl I2cChip for Slow {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.busy_until = 0.0;
        }
    }

    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        if !reached(io.time(), self.busy_until) {
            return Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address));
        }
        self.log.borrow_mut().push(io.time());
        if let [Operation::Write([_, ..])] = operations {
            self.busy_until = io.time() + 3e-6;
        }
        Ok(())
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

/// The transactions reach the chip at their address, two chips sharing one device; an address
/// without a chip is not acknowledged.
#[test]
fn test_routes_by_address() {
    let board = Board::new();
    let mut bus = board
        .i2c_bus(400e3)
        .with_chip("afe", 0x20, Register::new("a"))
        .with_chip("afe", 0x21, Register::new("b"));
    assert_eq!(board.peer_devices(), ["afe"]);
    // 1 V and 2 V from time 0, then 3 V on `b` at the step at 5 us, read back.
    let mut mcu = Firmware::new(
        &board,
        5e-6,
        move || {
            bus.write(0x20, &[10]).unwrap();
            bus.write(0x21, &[20]).unwrap();
            let absent = bus.write(0x22, &[30]);
            (bus, 0, absent, 0)
        },
        |(bus, step, _, read): &mut (_, u32, _, u8)| {
            if *step == 1 {
                let mut value = [0];
                bus.write_read(0x21, &[30], &mut value).unwrap();
                *read = value[0];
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
    let (_, steps, absent, read) = mcu.into_task().unwrap();
    assert_eq!(steps, 3);
    assert_eq!(
        absent,
        Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address))
    );
    assert_eq!(read, 30);
}

/// A periodic task polls a busy chip for its acknowledge, once per period.
#[test]
fn test_acknowledge_polling() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let board = Board::new();
    let mut bus = board.i2c_bus(400e3).with_chip(
        "afe",
        0x50,
        Slow {
            busy_until: 0.0,
            log: log.clone(),
        },
    );
    // Writes at 0 us, then polls every 1 us; writes again once acknowledged.
    let mut mcu = Firmware::new(
        &board,
        1e-6,
        move || {
            bus.write(0x50, &[1]).unwrap();
            (bus, 0)
        },
        |(bus, polls): &mut (_, u32)| {
            *polls += 1;
            if bus.write(0x50, &[]).is_ok() {
                bus.write(0x50, &[2]).unwrap();
            }
        },
    );
    let (deck, _, _, _) = bench();
    deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))
        .unwrap();
    // The writes at 0, 3 and 6 us, each after a poll acknowledged at that time, and the poll at
    // 9 us (and at 10 us, the end of the run).
    let log = log.borrow();
    let expected = [0.0, 3.0, 3.0, 6.0, 6.0, 9.0, 9.0];
    assert!(log.len() >= expected.len(), "{log:?}");
    for (time, expected) in log.iter().zip(expected) {
        assert!((time * 1e6 - expected).abs() < 1e-6, "{log:?}");
    }
}

/// A transaction before the run has no pins to drive.
#[test]
#[should_panic(expected = "an I2C transaction runs only while the firmware runs")]
fn test_transaction_before_the_run() {
    let board = Board::new();
    let mut bus = board
        .i2c_bus(400e3)
        .with_chip("afe", 0x20, Register::new("a"));
    bus.write(0x20, &[10]).unwrap();
}

/// Two chips at one address cannot be told apart.
#[test]
#[should_panic(expected = "a chip is at the address 0x20 already")]
fn test_two_chips_at_one_address() {
    let board = Board::new();
    let _ = board
        .i2c_bus(400e3)
        .with_chip("afe", 0x20, Register::new("a"))
        .with_chip("afe", 0x20, Register::new("b"));
}
