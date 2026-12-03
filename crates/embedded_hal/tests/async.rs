//! The async runner: waits, delays and SPI transactions in the simulated time.

use std::{cell::RefCell, rc::Rc};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        analysis::{Probe, Tran},
        cosim::{CosimDevice, DeviceIo, DeviceModels},
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics,
        },
    },
};
use cuprite_wire_embedded_hal::{AsyncFirmware, Board, SpiChip};
use embedded_hal::{digital::OutputPin, spi::Operation};
use embedded_hal_async::{delay::DelayNs, digital::Wait, spi::SpiDevice};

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
