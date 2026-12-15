//! Firmware and chips without a circuit ([`DeviceBench`]).

use std::{cell::RefCell, rc::Rc};

use cuprite_wire::spice::{
    cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModels},
    digital::OutputCharacteristics,
};
use cuprite_wire_embedded_hal::{Board, DacChannel, Firmware, SpiChip};
use embedded_hal::{
    digital::{OutputPin, StatefulOutputPin},
    pwm::SetDutyCycle,
    spi::{Operation, SpiDevice},
};

/// A bench with the device `mcu` with the outputs `led`, `dac` and `pwm`.
fn outputs_bench() -> DeviceBench {
    let output = OutputCharacteristics::cmos(3.3);
    DeviceBench::new([CosimDevice::new("mcu")
        .output("led", output.clone())
        .output("dac", output.clone())
        .output("pwm", output)])
}

/// A firmware made again on the same board starts from power-on: the outputs are as before they
/// are set until it sets them, whatever the one before left.
#[test]
fn test_new_firmware_starts_from_power_on() {
    let board = Board::new();
    let pins = (
        board.output_pin("led"),
        board.dac("dac", 8, 3.3),
        board.pwm("pwm", 1e-6, 100),
    );
    let bench = outputs_bench();
    for power_on in 0..2 {
        let (mut led, mut dac, mut pwm) = pins.clone();
        let mut steps = 0;
        let mut firmware = Firmware::new(
            &board,
            2e-6,
            || (),
            move |()| {
                if steps == 0 {
                    assert!(!led.is_set_high().unwrap(), "power-on {power_on}");
                }
                if steps == 1 {
                    led.set_high().unwrap();
                    dac.write(128);
                    pwm.set_duty_cycle_fully_on().unwrap();
                }
                steps += 1;
            },
        );
        let models = DeviceModels::new().with("mcu", &mut firmware);
        let result = bench.run(5e-6, models, |_| {}).unwrap();
        for (pin, level) in [("led", 3.3), ("dac", 1.65), ("pwm", 3.3)] {
            let signal = result.signal("mcu", pin);
            let before = signal.window(0.0..2e-6).unwrap();
            assert_eq!(before.max().value, 0.0, "{pin} at power-on {power_on}");
            let after = signal.value_at(4.5e-6).unwrap();
            assert!((after - level).abs() < 1e-9, "{pin}: {after}");
        }
    }
}

/// Runs a firmware doing nothing on `board`.
fn run_idle(board: &Board) {
    let mut firmware = Firmware::new(board, 1e-6, || (), |()| {});
    let models = DeviceModels::new().with("mcu", &mut firmware);
    outputs_bench().run(5e-6, models, |_| {}).unwrap();
}

/// What is set before the run would be lost at power-on.
#[test]
#[should_panic(expected = "the pin \"led\" was set before the run")]
fn test_output_set_before_the_run() {
    let board = Board::new();
    board.output_pin("led").set_high().unwrap();
    run_idle(&board);
}

/// As for an output.
#[test]
#[should_panic(expected = "the pin \"dac\" was set before the run")]
fn test_dac_written_before_the_run() {
    let board = Board::new();
    board.dac("dac", 8, 3.3).write(0);
    run_idle(&board);
}

/// As for an output.
#[test]
#[should_panic(expected = "the pin \"pwm\" was set before the run")]
fn test_duty_set_before_the_run() {
    let board = Board::new();
    let mut pwm = board.pwm("pwm", 1e-6, 100);
    pwm.set_duty_cycle(50).unwrap();
    run_idle(&board);
}

/// After a run, a destructor of the firmware may set a pin (to a safe level); the next power-on
/// undoes it.
#[test]
fn test_output_set_after_a_run() {
    let board = Board::new();
    let mut led = board.output_pin("led");
    run_idle(&board);
    led.set_high().unwrap();
    run_idle(&board);
    assert!(!led.is_set_high().unwrap());
}

/// A chip storing the byte written to it, whatever happens to the power; counts its power-ons.
#[derive(Default)]
struct Store {
    value: u8,
    power_ons: usize,
}

impl SpiChip for Store {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.power_ons += 1;
        }
    }

    fn transaction(&mut self, _io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        match operations {
            [Operation::Write([value])] => self.value = *value,
            [Operation::Read([value])] => *value = self.value,
            _ => panic!("{operations:?}"),
        }
    }
}

/// A chip keeps its state from one power-on to the next, and a firmware made again reads it: it
/// counts its steps in the chip, going on from the count of the run before. The test shares the
/// chip, to look at it, and the board tells the time of the steps.
#[test]
fn test_chip_outlives_the_firmware() {
    let board = Board::new();
    let store = Rc::new(RefCell::new(Store::default()));
    let chip = board.spi_device("store", 1e6, store.clone());
    assert_eq!(board.time(), 0.0);
    let bench = DeviceBench::new([CosimDevice::new("mcu"), CosimDevice::new("store")]);
    // Steps at 0, 1, ... us, and the power lost between two of them.
    for (stop, count) in [(2.5e-6, 3), (0.5e-6, 4), (4.5e-6, 9)] {
        let mut chip = chip.clone();
        let make_task = move || {
            let mut count = [0];
            chip.read(&mut count).unwrap();
            (chip, count[0])
        };
        let clock = board.clone();
        let mut firmware = Firmware::new(&board, 1e-6, make_task, move |(chip, count)| {
            *count += 1;
            chip.write(&[*count]).unwrap();
            let steps = (clock.time() / 1e-6).round();
            assert!(
                (clock.time() - steps * 1e-6).abs() < 1e-15,
                "{}",
                clock.time()
            );
        });
        let models = DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware);
        let result = bench.run(stop, models, |_| {}).unwrap();
        assert_eq!(firmware.into_task().unwrap().1, count);
        assert_eq!(board.time(), *result.times().last().unwrap());
        assert_eq!(store.borrow().value, count);
    }
    assert_eq!(store.borrow().power_ons, 3);
}
