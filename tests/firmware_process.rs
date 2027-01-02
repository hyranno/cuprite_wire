//! A firmware in a process of its own (`FirmwareProcess`).
//!
//! The firmware is this test program, started again to run only [`firmware`], or the one in C of
//! `examples/firmware_process/`.

#[path = "../examples/common/pwm_dac.rs"]
mod pwm_dac;

use std::{
    env,
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};

use cuprite_wire::spice::cosim::{
    DeviceIo, DeviceModel, FirmwareProcess, FirmwareProcessError,
    peripherals::{Adc, Periodic, Pwm},
};
use pwm_dac::{Mcu, bench};

/// What the firmware does; without it, [`firmware`] is a test that does nothing.
const ROLE: &str = "TEST_FIRMWARE_ROLE";
/// A port the firmware connects to, to see when it has ended.
const WITNESS: &str = "TEST_FIRMWARE_WITNESS";

/// The time and the duty.
const OUTPUTS: usize = 10;
/// The period of the exchanges, in microseconds.
const PERIOD: u64 = 5;

fn connect(variable: &str) -> TcpStream {
    let port: u16 = env::var(variable).unwrap().parse().unwrap();
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()
}

/// The program of the firmware: the control loop of the example `pwm_dac_firmware`.
#[test]
fn firmware() {
    let Ok(role) = env::var(ROLE) else { return };
    let role = role.as_str();
    let mut witness = env::var_os(WITNESS).map(|_| connect(WITNESS));
    match role {
        "ends at once" => std::process::exit(3),
        "does not connect" => sleep(Duration::from_secs(60)),
        _ => {}
    }
    let mut link = connect(FirmwareProcess::PORT);
    let (mut integral, mut duty, mut adc) = (0i64, 0u16, [0; 2]);
    for time in (0u64..).step_by(PERIOD as usize) {
        let mut outputs = [time.to_ne_bytes().as_slice(), &duty.to_ne_bytes()].concat();
        if time == 100 {
            match role {
                "ends" => std::process::exit(3),
                "hangs" => sleep(Duration::from_secs(60)),
                "closes" => {
                    drop(link);
                    sleep(Duration::from_secs(60));
                    return;
                }
                "sends less" => outputs.truncate(OUTPUTS - 1),
                "sends more" => outputs.push(0),
                "sends slowly" => {
                    for byte in &outputs {
                        sleep(Duration::from_millis(500));
                        if link.write_all(&[*byte]).is_err() {
                            return;
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        if let (0, "ends later" | "sends more later") = (time, role) {
            let witness = witness.as_mut().unwrap();
            link.write_all(&outputs).unwrap();
            // The test has received the outputs.
            witness.read_exact(&mut [0]).unwrap();
            if role == "ends later" {
                drop(link);
                std::process::exit(3);
            }
            link.write_all(&[0]).unwrap();
            witness.write_all(&[0]).unwrap();
            sleep(Duration::from_secs(60));
            return;
        }
        // The test has killed this process, or is about to.
        if link.write_all(&outputs).is_err() || link.read_exact(&mut adc).is_err() {
            return;
        }
        if time % 20 == 0 {
            integral += (1241 - i64::from(u16::from_ne_bytes(adc))) * 20;
            integral = integral.clamp(0, 65535);
            duty = (integral * 1000 / 65535) as u16;
        }
    }
}

/// The command that runs [`firmware`] with a role.
fn command(role: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", "firmware", "--nocapture"])
        .env(ROLE, role)
        .stdout(Stdio::null());
    command
}

/// Enough for a busy computer where the firmware answers.
const LONG: Duration = Duration::from_secs(60);

/// Exchanges until an error, which has to come at the time of 100 us.
fn error_of(role: &str, timeout: Duration) -> FirmwareProcessError {
    let mut process = FirmwareProcess::start(&mut command(role), timeout).unwrap();
    let mut outputs = [0; OUTPUTS];
    for _ in 0..100 / PERIOD {
        process.exchange(&mut outputs, &[0; 2]).unwrap();
    }
    process.exchange(&mut outputs, &[0; 2]).unwrap_err()
}

/// The microcontroller whose firmware is the process.
struct Model {
    command: Command,
    /// The size of the outputs, which start with the time and the duty.
    outputs: usize,
    process: Option<FirmwareProcess>,
    pwm: Pwm,
    adc: Adc,
    exchange: Periodic,
}

impl DeviceModel for Model {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            self.process = Some(FirmwareProcess::start(&mut self.command, LONG).unwrap());
        }
        self.pwm.update(io);
        if self.exchange.due(io) {
            let mut outputs = vec![0; self.outputs];
            let adc = self.adc.read(io) as u16;
            let process = self.process.as_mut().unwrap();
            process.exchange(&mut outputs, &adc.to_ne_bytes()).unwrap();
            let time = u64::from_ne_bytes(outputs[..8].try_into().unwrap());
            assert_eq!(time, (io.time() * 1e6).round() as u64);
            let duty = u16::from_ne_bytes(outputs[8..10].try_into().unwrap());
            self.pwm.set_duty(f64::from(duty) / 1000.0);
        }
    }
}

/// The firmware regulates the circuit, from its power-on in each run.
fn assert_regulates(command: Command, outputs: usize) {
    let mut model = Model {
        command,
        outputs,
        process: None,
        pwm: Pwm::new(Mcu::PWM, 10e-6, 0.0),
        adc: Adc::new(Mcu::ADC, 12, 3.3),
        exchange: Periodic::new(PERIOD as f64 * 1e-6, 0.0),
    };
    let bench = bench(3e-3).unwrap();
    for _ in 0..2 {
        model.pwm.set_duty(0.0);
        let (_, out) = bench.run(&mut model).unwrap();
        assert!((out - 1.0).abs() < 0.1, "{out}");
    }
}

#[test]
fn test_regulates_a_circuit() {
    assert_regulates(command("runs"), OUTPUTS);
}

/// Compiles `source` with the link that the guide gives to copy, to a program named `name`.
#[cfg(unix)]
fn compile(source: &str, name: &str) -> String {
    let root = env!("CARGO_MANIFEST_DIR");
    let link = format!("{root}/examples/firmware_process");
    let program = format!("{}/{name}", env!("CARGO_TARGET_TMPDIR"));
    let output = Command::new("cc")
        .args([
            "-std=gnu11",
            "-Wall",
            "-Wextra",
            "-Wpedantic",
            "-Werror",
            "-o",
            &program,
            "-I",
            &link,
            &format!("{root}/{source}"),
            &format!("{link}/link_host.c"),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    program
}

/// The link and the firmware in C that the guide gives to copy.
#[cfg(unix)]
#[test]
fn test_firmware_in_c() {
    let program = compile("examples/firmware_process/firmware.c", "firmware_process_c");
    assert_regulates(Command::new(&program), 16);

    // Without a test to connect to, it ends and tells why.
    let output = Command::new(program)
        .env_remove(FirmwareProcess::PORT)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains(FirmwareProcess::PORT), "{message}");
}

/// A signal while the firmware in C waits for its inputs does not end it.
#[cfg(unix)]
#[test]
fn test_signals_in_c() {
    let source = "tests/fixtures/firmware_process/signals.c";
    let program = compile(source, "firmware_process_signals");
    let mut process = FirmwareProcess::start(&mut Command::new(program), LONG).unwrap();
    let mut outputs = [0; 2];
    for inputs in 1..=20u16 {
        process
            .exchange(&mut outputs, &inputs.to_ne_bytes())
            .unwrap();
        assert_eq!(u16::from_ne_bytes(outputs), inputs - 1);
        // Some periods of the signal.
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn test_ends() {
    let error = error_of("ends", LONG);
    let FirmwareProcessError::Ended(status) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(status.code(), Some(3));
    assert!(error.to_string().starts_with("the firmware has ended: "));
}

#[test]
fn test_closes_the_link() {
    let error = error_of("closes", LONG);
    assert!(matches!(error, FirmwareProcessError::Closed), "{error:?}");
}

#[test]
fn test_hangs() {
    let error = error_of("hangs", Duration::from_secs(3));
    assert!(
        matches!(error, FirmwareProcessError::NoAnswer { received: 0, .. }),
        "{error:?}"
    );
}

#[test]
fn test_sends_less() {
    let error = error_of("sends less", Duration::from_secs(3));
    assert!(
        matches!(
            error,
            FirmwareProcessError::NoAnswer {
                received: 9,
                expected: 10,
                ..
            }
        ),
        "{error:?}"
    );
}

/// The timeout is for the whole answer, not for each piece of it.
#[test]
fn test_sends_slowly() {
    let error = error_of("sends slowly", Duration::from_secs(3));
    assert!(
        matches!(
            error,
            FirmwareProcessError::NoAnswer {
                received: 1..=9,
                expected: 10,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn test_sends_more() {
    let error = error_of("sends more", LONG);
    assert!(
        matches!(error, FirmwareProcessError::TooLong { expected: 10, .. }),
        "{error:?}"
    );
}

/// The two halves of an exchange, in this order only.
#[test]
fn test_receive_and_send() {
    let mut process = FirmwareProcess::start(&mut command("runs"), LONG).unwrap();
    let mut outputs = [0; OUTPUTS];
    for period in 0..3 {
        let error = process.send(&[0; 2]).unwrap_err();
        assert!(
            matches!(error, FirmwareProcessError::NothingToAnswer),
            "{error:?}"
        );
        process.receive(&mut outputs).unwrap();
        let time = u64::from_ne_bytes(outputs[..8].try_into().unwrap());
        assert_eq!(time, period * 2 * PERIOD);
        for error in [
            process.receive(&mut outputs).unwrap_err(),
            process.exchange(&mut outputs, &[0; 2]).unwrap_err(),
        ] {
            assert!(
                matches!(error, FirmwareProcessError::NotAnswered),
                "{error:?}"
            );
        }
        // These mistakes have sent nothing, so the two are still in step.
        process.send(&[0; 2]).unwrap();
        process.exchange(&mut outputs, &[0; 2]).unwrap();
    }
}

/// What the firmware does between its outputs and the answer is an error of the answer.
#[test]
fn test_changes_before_the_answer() {
    for role in ["ends later", "sends more later"] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let mut process = FirmwareProcess::start(command(role).env(WITNESS, port), LONG).unwrap();
        let (mut witness, _) = listener.accept().unwrap();
        process.receive(&mut [0; OUTPUTS]).unwrap();
        witness.write_all(&[0]).unwrap();
        // Until the firmware has sent more or has ended.
        let _ = witness.read(&mut [0]);
        let error = process.send(&[0; 2]).unwrap_err();
        match role {
            "ends later" => assert!(matches!(error, FirmwareProcessError::Ended(_)), "{error:?}"),
            _ => assert!(
                matches!(error, FirmwareProcessError::TooLong { expected: 10, .. }),
                "{error:?}"
            ),
        }
    }
}

#[test]
fn test_does_not_start() {
    let error = FirmwareProcess::start(&mut Command::new("no-such-firmware"), LONG).unwrap_err();
    assert!(matches!(error, FirmwareProcessError::Start(_)), "{error:?}");

    let error = FirmwareProcess::start(&mut command("ends at once"), LONG).unwrap_err();
    assert!(matches!(error, FirmwareProcessError::Ended(_)), "{error:?}");

    let timeout = Duration::from_millis(200);
    let error = FirmwareProcess::start(&mut command("does not connect"), timeout).unwrap_err();
    assert!(
        matches!(error, FirmwareProcessError::NotConnected(_)),
        "{error:?}"
    );
    assert!(error.to_string().contains(FirmwareProcess::PORT));
}

/// Dropping it ends the process, which closes its connection to the witness.
#[test]
fn test_drop_ends_the_process() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let process = FirmwareProcess::start(command("hangs").env(WITNESS, port), LONG).unwrap();
    let (mut witness, _) = listener.accept().unwrap();
    witness
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let error = witness.read(&mut [0]).unwrap_err();
    assert!(
        matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        "{error:?}"
    );
    drop(process);
    witness.set_read_timeout(Some(LONG)).unwrap();
    match witness.read(&mut [0]) {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
    }
}

#[test]
#[should_panic(expected = "the timeout of a firmware process must be positive")]
fn test_zero_timeout() {
    let _ = FirmwareProcess::start(&mut command("runs"), Duration::ZERO);
}
