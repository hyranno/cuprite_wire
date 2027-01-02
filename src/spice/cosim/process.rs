//! A firmware running as a program of its own.

use std::{
    fmt,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Child, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// The time between two looks at a process that is starting or ending.
const POLL: Duration = Duration::from_millis(1);

/// How long a process that has closed the link may take to end.
const ENDING: Duration = Duration::from_secs(1);

/// A firmware running as a program of its own, such as an RTOS built for the computer, which
/// exchanges a fixed number of bytes with a [`DeviceModel`](super::DeviceModel) at each period of
/// simulated time. Dropping it kills the process.
///
/// The program connects to the TCP port of `127.0.0.1` given in the environment variable
/// [`FirmwareProcess::PORT`]. At each period **it sends its outputs, then waits until it has read its
/// inputs**, and [`FirmwareProcess::exchange`] is the other side of it. The clock of the program has to
/// stand still while it waits, so that the two stay in step.
///
/// A firmware that sleeps most of the time can instead send a request with its time only when it
/// uses the hardware: [`FirmwareProcess::receive`] takes the request, and [`FirmwareProcess::send`]
/// answers it when the simulation has come to that time.
///
/// A program that ends, or does not answer in time, is an error and not a test that hangs.
///
/// ```no_run
/// use cuprite_wire::spice::cosim::FirmwareProcess;
/// use std::{fs::File, process::Command, time::Duration};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let console = File::create("console.log")?;
/// let mut firmware = FirmwareProcess::start(
///     Command::new("./firmware").stdout(console),
///     Duration::from_secs(10),
/// )?;
/// let adc: u16 = 1241;
/// let mut duty = [0; 2];
/// firmware.exchange(&mut duty, &adc.to_ne_bytes())?;
/// println!("duty: {}", u16::from_ne_bytes(duty));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct FirmwareProcess {
    process: Killed,
    link: TcpStream,
    timeout: Duration,
    /// The size of the outputs received last, while the firmware waits for its inputs.
    unanswered: Option<usize>,
}

/// A process that is killed when it is dropped, also if its start fails halfway.
#[derive(Debug)]
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        // An error means that it has ended already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl FirmwareProcess {
    /// The environment variable that gives the program the TCP port of `127.0.0.1` to connect to.
    pub const PORT: &'static str = "CUPRITE_FIRMWARE_PORT";

    /// Starts the program and waits until it has connected. `timeout` is the real time (not the
    /// simulated one) that the program may take to connect, and then for each answer.
    ///
    /// The standard input of the program is empty. Its standard output is that of the test unless
    /// `command` has another, such as a file. Only the process started is killed in the end, so let a
    /// script `exec` the firmware.
    ///
    /// # Errors
    /// If the program cannot be started, ends, or does not connect in time.
    ///
    /// # Panics
    /// If `timeout` is zero.
    #[track_caller]
    pub fn start(command: &mut Command, timeout: Duration) -> Result<Self, FirmwareProcessError> {
        assert!(
            !timeout.is_zero(),
            "the timeout of a firmware process must be positive"
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        command
            .env(Self::PORT, listener.local_addr()?.port().to_string())
            .stdin(Stdio::null());
        let mut process = Killed(command.spawn().map_err(FirmwareProcessError::Start)?);
        let start = Instant::now();
        // `accept` has no timeout, and would not notice that the program has ended.
        let link = loop {
            match listener.accept() {
                Ok((link, _)) => break link,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
            if let Some(status) = process.0.try_wait()? {
                return Err(FirmwareProcessError::Ended(status));
            }
            if start.elapsed() >= timeout {
                return Err(FirmwareProcessError::NotConnected(timeout));
            }
            sleep(POLL);
        };
        // On some systems it is as the listener.
        link.set_nonblocking(false)?;
        link.set_nodelay(true)?;
        link.set_write_timeout(Some(timeout))?;
        Ok(FirmwareProcess {
            process,
            link,
            timeout,
            unanswered: None,
        })
    }

    /// Waits for the outputs of the firmware, which fill `outputs`, then gives it `inputs`:
    /// [`FirmwareProcess::receive`] and [`FirmwareProcess::send`] at the same time of the simulation.
    ///
    /// The firmware has to send and read as many bytes. If it sends fewer, this is
    /// [`FirmwareProcessError::NoAnswer`], and if it sends more at once,
    /// [`FirmwareProcessError::TooLong`]. Let it send its time too, and compare it with
    /// [`DeviceIo::time`](super::DeviceIo::time).
    ///
    /// # Errors
    /// If the firmware has ended, does not send its outputs in time, or sends more. The two are not in
    /// step any more then: start the firmware again. Also if outputs received before are not answered.
    pub fn exchange(
        &mut self,
        outputs: &mut [u8],
        inputs: &[u8],
    ) -> Result<(), FirmwareProcessError> {
        self.receive(outputs)?;
        self.send(inputs)
    }

    /// Waits for the outputs of the firmware, which fill `outputs`, and lets it wait for its inputs
    /// until [`FirmwareProcess::send`]. In between, the simulation can go on to the time at which the
    /// inputs are known, such as that of a conversion of the ADC the firmware has asked for.
    ///
    /// The simulation stands still during this call, which has the timeout given at the start. There is
    /// no timeout from here to `send`.
    ///
    /// # Errors
    /// As [`FirmwareProcess::exchange`], and [`FirmwareProcessError::NotAnswered`] if the outputs
    /// received before are not answered yet.
    pub fn receive(&mut self, outputs: &mut [u8]) -> Result<(), FirmwareProcessError> {
        if self.unanswered.is_some() {
            return Err(FirmwareProcessError::NotAnswered);
        }
        let expected = outputs.len();
        let mut received = 0;
        let start = Instant::now();
        while received < expected {
            // The timeout is for all the outputs, also if they come in pieces.
            let left = self.timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(self.no_answer(received, expected));
            }
            self.link.set_read_timeout(Some(left))?;
            match self.link.read(&mut outputs[received..]) {
                Ok(0) => return Err(self.closed()),
                Ok(count) => received += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if is_timeout(&error) => {
                    return Err(self.no_answer(received, expected));
                }
                Err(error) => return Err(self.failed(error)),
            }
        }
        self.check_waiting(expected)?;
        self.unanswered = Some(expected);
        Ok(())
    }

    /// Gives the firmware `inputs`, the answer to the outputs received last.
    ///
    /// # Errors
    /// If the firmware has ended or has sent more since [`FirmwareProcess::receive`], and
    /// [`FirmwareProcessError::NothingToAnswer`] if it does not wait for inputs: it would take them for
    /// the answer to its next outputs.
    pub fn send(&mut self, inputs: &[u8]) -> Result<(), FirmwareProcessError> {
        let expected = self
            .unanswered
            .take()
            .ok_or(FirmwareProcessError::NothingToAnswer)?;
        self.check_waiting(expected)?;
        self.link
            .write_all(inputs)
            .map_err(|error| self.failed(error))
    }

    /// Checks that the firmware waits for its inputs after `expected` bytes of outputs: there is
    /// nothing more to read then, unless the sizes differ.
    fn check_waiting(&mut self, expected: usize) -> Result<(), FirmwareProcessError> {
        self.link.set_nonblocking(true)?;
        let more = self.link.peek(&mut [0]);
        self.link.set_nonblocking(false)?;
        match more {
            Ok(0) => Err(self.closed()),
            Ok(_) => Err(FirmwareProcessError::TooLong { expected }),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(self.failed(error)),
        }
    }

    /// The error of outputs that are not complete in time.
    fn no_answer(&self, received: usize, expected: usize) -> FirmwareProcessError {
        FirmwareProcessError::NoAnswer {
            received,
            expected,
            timeout: self.timeout,
        }
    }

    /// The error of a link that failed with `error`: that the firmware has ended, if it has.
    fn failed(&mut self, error: io::Error) -> FirmwareProcessError {
        match error.kind() {
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => self.closed(),
            _ => error.into(),
        }
    }

    /// The error of a link closed by the firmware.
    fn closed(&mut self) -> FirmwareProcessError {
        // The system closes the link of a process a moment before the process has ended.
        let start = Instant::now();
        while start.elapsed() < ENDING {
            match self.process.0.try_wait() {
                Ok(Some(status)) => return FirmwareProcessError::Ended(status),
                Ok(None) => sleep(POLL),
                Err(error) => return error.into(),
            }
        }
        FirmwareProcessError::Closed
    }
}

/// Whether a read ended by its timeout: the kind depends on the system.
fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// An error of a [`FirmwareProcess`].
#[derive(Debug)]
#[non_exhaustive]
pub enum FirmwareProcessError {
    /// The program cannot be started.
    Start(io::Error),
    /// The program has not connected to the port in [`FirmwareProcess::PORT`] in this time.
    NotConnected(Duration),
    /// The program has ended.
    Ended(ExitStatus),
    /// The program has closed the link, but still runs.
    Closed,
    /// The program has not sent all its outputs in time.
    #[non_exhaustive]
    NoAnswer {
        /// The number of bytes it has sent.
        received: usize,
        /// The number of bytes of its outputs.
        expected: usize,
        /// The time it had.
        timeout: Duration,
    },
    /// The program has sent more bytes than its outputs have, without waiting for its inputs.
    #[non_exhaustive]
    TooLong {
        /// The number of bytes of its outputs.
        expected: usize,
    },
    /// The test receives the next outputs before it has answered the last ones, for which the program
    /// waits.
    NotAnswered,
    /// The test sends inputs without having received outputs since the last ones.
    NothingToAnswer,
    /// The link to the program failed.
    Io(io::Error),
}

impl From<io::Error> for FirmwareProcessError {
    fn from(error: io::Error) -> Self {
        FirmwareProcessError::Io(error)
    }
}

impl fmt::Display for FirmwareProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FirmwareProcessError::Start(error) => write!(f, "cannot start the firmware: {error}"),
            FirmwareProcessError::NotConnected(timeout) => write!(
                f,
                "the firmware has not connected in {timeout:?} to the port of 127.0.0.1 given in the \
                 environment variable {}",
                FirmwareProcess::PORT
            ),
            FirmwareProcessError::Ended(status) => write!(f, "the firmware has ended: {status}"),
            FirmwareProcessError::Closed => {
                write!(f, "the firmware has closed the link, but still runs")
            }
            FirmwareProcessError::NoAnswer {
                received,
                expected,
                timeout,
            } => write!(
                f,
                "the firmware has sent {received} of the {expected} bytes of its outputs in \
                 {timeout:?}: it hangs, sends fewer bytes, or waits for its inputs before it sends \
                 its outputs or for more bytes of them"
            ),
            FirmwareProcessError::TooLong { expected } => write!(
                f,
                "the firmware has sent more than the {expected} bytes of its outputs: it sends more \
                 bytes, or does not wait for its inputs"
            ),
            FirmwareProcessError::NotAnswered => write!(
                f,
                "the firmware waits for the answer to its last outputs: call `send` before the next \
                 `receive` or `exchange`"
            ),
            FirmwareProcessError::NothingToAnswer => write!(
                f,
                "the firmware does not wait for inputs: call `receive` before each `send`"
            ),
            FirmwareProcessError::Io(error) => {
                write!(f, "the link to the firmware failed: {error}")
            }
        }
    }
}

impl std::error::Error for FirmwareProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FirmwareProcessError::Start(error) | FirmwareProcessError::Io(error) => Some(error),
            _ => None,
        }
    }
}
