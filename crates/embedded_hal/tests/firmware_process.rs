//! A firmware in a process of its own that sleeps, and sends a request only when it uses the hardware:
//! the example of section 7.2 of `doc/firmware.md`.
//!
//! The firmware is this test program, started again to run only [`firmware`].

use std::{
    cell::RefCell,
    env,
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    process::{Command, Stdio},
    rc::Rc,
    time::Duration,
};

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        IndependentSource, Waveform,
        analysis::Tran,
        cosim::{DeviceModels, DevicePins, FirmwareProcess, SupplyCharacteristics},
        digital::{InputCharacteristics, OutputCharacteristics},
    },
};
use cuprite_wire_embedded_hal::{AdcChannel, AsyncFirmware, Board};
use embedded_hal::digital::OutputPin;
use embedded_hal_async::delay::DelayNs;

/// Tells this program to be the firmware; without it, [`firmware`] is a test that does nothing.
const ROLE: &str = "TEST_FIRMWARE_ROLE";

/// The time in microseconds, whether the firmware sleeps until then, and the LED from then on.
const REQUEST: usize = 10;

/// The time between two measurements, and that of a measurement, in microseconds.
const PERIOD: u64 = 60_000_000;
const MEASUREMENT: u64 = 10_000;

/// The program of the firmware: it measures a voltage once a minute, and lights the LED above 1.5 V.
#[test]
fn firmware() {
    if env::var_os(ROLE).is_none() {
        return;
    }
    let port: u16 = env::var(FirmwareProcess::PORT).unwrap().parse().unwrap();
    let mut link = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let (mut led, mut adc) = (false, [0; 2]);
    for start in (0u64..).step_by(PERIOD as usize) {
        for (time, asleep) in [(start, start > 0), (start + MEASUREMENT, false)] {
            let request = [time.to_ne_bytes().as_slice(), &[asleep.into(), led.into()]].concat();
            // The test has killed this process, or is about to.
            if link.write_all(&request).is_err() || link.read_exact(&mut adc).is_err() {
                return;
            }
        }
        led = f64::from(u16::from_ne_bytes(adc)) * 3.3 / 4096.0 > 1.5;
    }
}

#[derive(DevicePins)]
struct Mcu {
    vdd: SupplyCharacteristics,
    sense: InputCharacteristics,
    led: OutputCharacteristics,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Run,
    DeepSleep,
}

/// Each request is answered with the voltage of its time, and the firmware sleeps in between.
#[test]
fn test_answers_at_the_time_of_the_request() {
    // A capacitor charged to 3 V with a time constant of 100 s.
    let mut c = CircuitBuilder::new();
    let supply = c.instantiate_part(IndependentSource::voltage(3.0));
    let step = Waveform::Pwl(vec![(0.0, 0.0), (1e-3, 3.0)]);
    let step = c.instantiate_part(IndependentSource::voltage(0.0).with_waveform(step));
    let resistor = c.instantiate_part(Resistor0603::new("100k"));
    let capacitor = c.instantiate_part(Capacitor0603::new("1m"));
    let mcu = c.instantiate_part(
        Mcu {
            vdd: SupplyCharacteristics::new(1e-6),
            sense: InputCharacteristics::cmos(3.0),
            led: OutputCharacteristics::cmos(3.0),
        }
        .device("mcu"),
    );
    c.connect(supply.p, mcu.vdd);
    c.connect(step.p, resistor.p1);
    c.connect(resistor.p2, capacitor.p1);
    c.connect(capacitor.p1, mcu.sense);
    for node in [supply.n, step.n, capacitor.p2, mcu.gnd] {
        c.label(node, NetLabel::global("GND"));
    }
    c.label(mcu.led, NetLabel::local("LED"));
    let deck = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    let deck = deck.deck();
    let led_voltage = deck.voltage("/LED").unwrap();
    let tran = Tran::new(1.0, 200.0).probe(&led_voltage);

    let board = Board::new();
    let (led, adc) = (board.output_pin(Mcu::LED), board.adc(Mcu::SENSE, 12, 3.3));
    let power = board.power_modes(Mcu::VDD, Mode::Run, |mode| match mode {
        Mode::Run => 5e-3,
        Mode::DeepSleep => 2e-6,
    });
    let answers = Rc::new(RefCell::new(Vec::new()));
    let mut mcu = AsyncFirmware::new(&board, || {
        let (mut led, mut adc, mut delay) = (led.clone(), adc.clone(), board.delay());
        let (board, power, answers) = (board.clone(), power.clone(), answers.clone());
        let mut program = Command::new(env::current_exe().unwrap());
        program
            .args(["--exact", "firmware", "--nocapture"])
            .env(ROLE, "")
            .stdout(Stdio::null());
        let mut process = FirmwareProcess::start(&mut program, Duration::from_secs(60)).unwrap();
        async move {
            loop {
                let mut request = [0; REQUEST];
                process.receive(&mut request).unwrap();
                let time_us = u64::from_ne_bytes(request[..8].try_into().unwrap());
                let now_us = (board.time() * 1e6).round() as u64;
                let left_us = time_us.checked_sub(now_us).expect("a request in the past");
                let wait = delay.delay_us(left_us.try_into().unwrap());
                match request[8] {
                    0 => wait.await,
                    _ => power.during(Mode::DeepSleep, wait).await,
                }
                led.set_state((request[9] != 0).into()).unwrap();
                let code = adc.read();
                answers.borrow_mut().push((board.time(), code));
                process.send(&code.to_ne_bytes()).unwrap();
            }
        }
    });
    let sim = deck
        .analysis(&tran)
        .run_with(DeviceModels::new().with("mcu", &mut mcu))
        .unwrap();
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());

    let answers = answers.borrow();
    assert_eq!(answers.len(), 8, "{answers:?}");
    for (i, &(time, code)) in answers.iter().enumerate() {
        let expected = (i / 2) as f64 * 60.0 + (i % 2) as f64 * 0.01;
        assert!((time - expected).abs() < 1e-9, "{time} is not {expected}");
        let voltage = f64::from(code) * 3.3 / 4096.0;
        let charged = 3.0 * (1.0 - (-time / 100.0).exp());
        assert!((voltage - charged).abs() < 5e-3, "{voltage} V at {time} s");
    }
    // 1.35 V at 60 s, 2.10 V at 120 s: the LED is set by the request after that.
    let led = sim.result(&tran).unwrap().signal(&led_voltage).unwrap();
    assert!(led.value_at(179.9).unwrap() < 0.1);
    assert!(led.value_at(180.1).unwrap() > 2.9);
    let awake = power.log().time_in(&Mode::Run);
    assert!((awake - 4.0 * 10e-3).abs() < 1e-6, "{awake}");
}
