//! The async runner: waits, delays and SPI transactions in the simulated time.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        analysis::{Probe, Tran},
        cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModels},
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics,
        },
    },
};
use cuprite_wire_embedded_hal::{
    AsyncFirmware, Board, DacChannel, I2cChip, OutputPinHandle, SpiChip,
};
use embassy_futures::select::{Either, select};
use embedded_hal::{
    digital::OutputPin,
    i2c::{self, ErrorKind, NoAcknowledgeSource},
    spi::Operation,
};
use embedded_hal_async::{delay::DelayNs, digital::Wait, i2c::I2c, spi::SpiDevice};

/// A chip logging the time and the first word written of each transaction.
struct Logger(Rc<RefCell<Vec<(f64, u8)>>>);

impl SpiChip for Logger {
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        let Operation::Write([word, ..]) = operations[0] else {
            panic!("not a write: {operations:?}");
        };
        self.0.borrow_mut().push((io.time(), *word));
    }
}

/// The MCU (input `in` driven high from 2.5 us to 6.5 us, output `out` on `/OUT`) and the device
/// `log` of a [`Logger`].
fn deck() -> (SpiceDeck, Probe) {
    let mut bench = CircuitBuilder::new();
    let sent = DigitalSequence::new(Level::Low)
        .at(2.5e-6, Level::High)
        .at(6.5e-6, Level::Low);
    let driver = bench.instantiate_part(DigitalDriver::new(OutputCharacteristics::cmos(3.3), sent));
    let mcu = bench.instantiate_part(
        CosimDevice::new("mcu")
            .input("in", InputCharacteristics::cmos(3.3))
            .output("out", OutputCharacteristics::cmos(3.3)),
    );
    let log = bench.instantiate_part(CosimDevice::new("log"));
    let load = bench.instantiate_part(DigitalLoad::new(InputCharacteristics::cmos(3.3)));
    bench.connect(driver[DigitalDriver::OUT], mcu["in"]);
    bench.connect(mcu["out"], load[DigitalLoad::IN]);
    bench.label(mcu["out"], NetLabel::local("OUT"));
    for gnd in [
        driver[DigitalDriver::GND],
        mcu[CosimDevice::GND],
        log[CosimDevice::GND],
        load[DigitalLoad::GND],
    ] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck();
    let out = deck.voltage("/OUT").unwrap();
    (deck, out)
}

/// Asserts that `time` is within 50 ns after `expected`.
#[track_caller]
fn assert_soon_after(time: f64, expected: f64) {
    assert!(
        time >= expected - 1e-15 && time < expected + 50e-9,
        "{time} is not just after {expected}"
    );
}

/// A wait ends at the point the input reads as waited for (at once for a level it reads already,
/// after the call for an edge); a delay and a transaction end at their end; the future is not
/// polled once it completes.
#[test]
fn test_waits_in_simulated_time() {
    let (deck, out) = deck();
    let tran = Tran::new(10e-9, 12e-6).probe(&out);
    let deck = deck.analysis(&tran);
    let log = Rc::new(RefCell::new(Vec::new()));
    let board = Board::new();
    let input = board.input_pin("in");
    let logger = board.spi_device("log", 8e6, Logger(log.clone()));
    let delay = board.delay();
    let mut firmware = AsyncFirmware::new(&board, || {
        let (mut input, mut logger, mut delay) = (input.clone(), logger.clone(), delay.clone());
        let mut mark = logger.clone();
        let mut mark = move |word: u8| {
            // A blocking transaction: no time.
            embedded_hal::spi::SpiDevice::write(&mut mark, &[word]).unwrap();
        };
        async move {
            mark(0);
            input.wait_for_low().await.unwrap();
            mark(1);
            input.wait_for_rising_edge().await.unwrap();
            mark(2);
            input.wait_for_high().await.unwrap();
            mark(3);
            input.wait_for_falling_edge().await.unwrap();
            mark(4);
            delay.delay_us(1).await;
            mark(5);
            // 16 bits at 8 MHz and 500 ns; the chip sees it at its end.
            logger
                .transaction(&mut [
                    Operation::Write(&[6]),
                    Operation::DelayNs(500),
                    Operation::Write(&[0]),
                ])
                .await
                .unwrap();
            mark(7);
        }
    });
    deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware))
        .unwrap();
    let log = log.borrow();
    let words: Vec<u8> = log.iter().map(|&(_, word)| word).collect();
    assert_eq!(words, [0, 1, 2, 3, 4, 5, 6, 7]);
    let times: Vec<f64> = log.iter().map(|&(time, _)| time).collect();
    assert_eq!(times[0..2], [0.0, 0.0]);
    assert_soon_after(times[2], 2.5e-6);
    assert_eq!(times[3], times[2]);
    assert_soon_after(times[4], 6.5e-6);
    assert_soon_after(times[5], times[4] + 1e-6);
    assert_soon_after(times[6], times[5] + 2.5e-6);
    assert_eq!(times[7], times[6]);
}

/// In each transient analysis, the future is made again from power-on: the output starts low,
/// and the future sets it high after 1 us.
#[test]
fn test_two_transient_analyses() {
    let (deck, out) = deck();
    let [first, second] = [(); 2].map(|()| Tran::new(10e-9, 2e-6).probe(&out));
    let deck = deck.analysis(&first).analysis(&second);
    let board = Board::new();
    let output = board.output_pin("out");
    let delay = board.delay();
    // The device `log` needs a model; the firmware does not use it.
    let _logger = board.spi_device("log", 8e6, Logger(Rc::default()));
    let made = RefCell::new(0);
    let mut firmware = AsyncFirmware::new(&board, || {
        *made.borrow_mut() += 1;
        let (mut output, mut delay) = (output.clone(), delay.clone());
        async move {
            delay.delay_us(1).await;
            output.set_high().unwrap();
        }
    });
    let sim = deck
        .run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware))
        .unwrap();
    drop(firmware);
    assert_eq!(*made.borrow(), 2);
    for tran in [&first, &second] {
        let result = sim.result(tran).unwrap();
        let before = result.interpolate(&out, 0.5e-6).unwrap().unwrap();
        let after = result.interpolate(&out, 1.5e-6).unwrap().unwrap();
        assert!(before.abs() < 1e-3, "{before}");
        assert!((after - 3.3).abs() < 1e-3, "{after}");
    }
}

/// With `uic`, the future is made at the first point ngspice gives, just after time 0; a DAC is
/// back to the level before it is written in each analysis, as from power-on.
#[test]
fn test_uic_and_dac() {
    let (deck, out) = deck();
    let [first, second] = [(); 2].map(|()| Tran::new(10e-9, 2e-6).with_uic().probe(&out));
    let deck = deck.analysis(&first).analysis(&second);
    let board = Board::new();
    let (dac, delay) = (board.dac("out", 8, 3.3), board.delay());
    let _logger = board.spi_device("log", 8e6, Logger(Rc::default()));
    let mut firmware = AsyncFirmware::new(&board, || {
        let (mut dac, mut delay) = (dac.clone(), delay.clone());
        async move {
            delay.delay_us(1).await;
            dac.write(64);
        }
    });
    let sim = deck
        .run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware))
        .unwrap();
    for tran in [&first, &second] {
        let result = sim.result(tran).unwrap();
        for (time, expected) in [(0.9e-6, 0.0), (1.1e-6, 0.825)] {
            let volts = result.interpolate(&out, time).unwrap().unwrap();
            assert!((volts - expected).abs() < 1e-3, "{time}: {volts}");
        }
    }
}

/// The time and the sizes of the operations of each transaction.
type I2cLog = Rc<RefCell<Vec<(f64, Vec<usize>)>>>;

/// An I2C chip logging its transactions, reading bytes counting from 1.
struct I2cLogger(I2cLog);

impl I2cChip for I2cLogger {
    fn transaction(
        &mut self,
        io: &mut DeviceIo<'_>,
        operations: &mut [i2c::Operation<'_>],
    ) -> Result<(), ErrorKind> {
        let mut sizes = Vec::new();
        for operation in operations {
            match operation {
                i2c::Operation::Read(bytes) => {
                    for (byte, value) in bytes.iter_mut().zip(1..) {
                        *byte = value;
                    }
                    sizes.push(bytes.len());
                }
                i2c::Operation::Write(bytes) => sizes.push(bytes.len()),
            }
        }
        self.0.borrow_mut().push((io.time(), sizes));
        Ok(())
    }
}

/// An I2C transaction takes 9 bits per byte at the clock of the bus, with an address byte at the
/// start and at each repeated start, and reaches the chip at its end; also when no chip
/// acknowledges the address.
#[test]
fn test_i2c_transaction_time() {
    let (deck, out) = deck();
    let tran = Tran::new(0.1e-6, 120e-6).probe(&out);
    let deck = deck.analysis(&tran);
    let log = Rc::new(RefCell::new(Vec::new()));
    let board = Board::new();
    // 1 MHz: 9 us per byte.
    let bus = board
        .i2c_bus(1e6)
        .with_chip("log", 0x50, I2cLogger(log.clone()));
    let result = Rc::new(RefCell::new(None));
    let mut firmware = AsyncFirmware::new(&board, || {
        let (mut bus, result) = (bus.clone(), result.clone());
        async move {
            // 3 bytes: 27 us.
            bus.write(0x50, &[1, 2]).await.unwrap();
            // 2 + 3 bytes: 45 us.
            let mut read = [0; 2];
            bus.write_read(0x50, &[3], &mut read).await.unwrap();
            // Adjacent operations of one direction share their address byte: 3 bytes, 27 us.
            bus.transaction(
                0x50,
                &mut [i2c::Operation::Write(&[4]), i2c::Operation::Write(&[5])],
            )
            .await
            .unwrap();
            // No chip: 1 byte, 9 us.
            let absent = bus.write(0x51, &[]).await;
            *result.borrow_mut() = Some((read, absent));
        }
    });
    deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut firmware))
        .unwrap();
    let log = log.borrow();
    let sizes: Vec<&[usize]> = log.iter().map(|(_, sizes)| sizes.as_slice()).collect();
    assert_eq!(sizes, [&[2][..], &[1, 2], &[1, 1]]);
    assert_soon_after(log[0].0, 27e-6);
    assert_soon_after(log[1].0, 72e-6);
    assert_soon_after(log[2].0, 99e-6);
    let (read, absent) = result.borrow_mut().take().unwrap();
    assert_eq!(read, [1, 2]);
    assert_eq!(
        absent,
        Err(ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address))
    );
}

/// Without a circuit: a driver gives up waiting for the data-ready line after its timeout, for
/// every delay of the line around it, also if the line never goes high. The firmware's future does
/// not end then, and the run does.
#[test]
fn test_timeout_without_circuit() {
    const TIMEOUT_US: u32 = 50;
    let bench =
        DeviceBench::new([CosimDevice::new("mcu").input("drdy", InputCharacteristics::cmos(3.3))]);
    let delays = (0..100).map(|k| 1.5e-6 * f64::from(k) + 0.1e-6);
    for ready_at in delays.chain([f64::INFINITY]) {
        let board = Board::new();
        let (drdy, delay) = (board.input_pin("drdy"), board.delay());
        let outcome = Cell::new(None);
        let mut firmware = AsyncFirmware::new(&board, || {
            let (mut drdy, mut delay, outcome) = (drdy.clone(), delay.clone(), &outcome);
            async move {
                let ready = select(drdy.wait_for_high(), delay.delay_us(TIMEOUT_US)).await;
                outcome.set(Some(matches!(ready, Either::First(_))));
                std::future::pending().await
            }
        });
        let models = DeviceModels::new().with("mcu", &mut firmware);
        bench
            .run(200e-6, models, |io| {
                io.wake_at(ready_at.min(1.0));
                let volts = if io.time() >= ready_at { 3.3 } else { 0.0 };
                io.set_voltage("mcu", "drdy", volts);
            })
            .unwrap();
        drop(firmware);
        assert_eq!(outcome.get(), Some(ready_at < 50e-6), "{ready_at}");
    }
}

/// Sets its pin low when it is dropped, as a guard of a power stage.
struct Guard(OutputPinHandle);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.set_low().unwrap();
    }
}

/// The future of the run before is dropped before the next power-on: its destructor does not undo
/// what the new one sets first.
#[test]
fn test_future_dropped_before_power_on() {
    let bench =
        DeviceBench::new([CosimDevice::new("mcu").output("out", OutputCharacteristics::cmos(3.3))]);
    let board = Board::new();
    let out = board.output_pin("out");
    let mut firmware = AsyncFirmware::new(&board, || {
        // Set by the closure, before the future is polled.
        let mut guard = Guard(out.clone());
        guard.0.set_high().unwrap();
        async move {
            let _guard = guard;
            std::future::pending().await
        }
    });
    for _ in 0..2 {
        let models = DeviceModels::new().with("mcu", &mut firmware);
        let result = bench.run(1e-6, models, |_| {}).unwrap();
        assert_eq!(result.signal("mcu", "out").value_at(0.5e-6), Some(3.3));
    }
}
