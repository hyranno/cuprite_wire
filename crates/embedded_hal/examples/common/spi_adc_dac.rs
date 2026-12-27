//! The test bench of the SPI examples, `spi_adc_dac_firmware` (a periodic task) and
//! `async_adc_dac_firmware` (an async task), which include this file by its path: the models of
//! the chips ([`SpiChip`]), the circuit, and the same without a circuit ([`DeviceBench`]).
//!
//! ```text
//! ramp --> adc: ain   drdy --> mcu: drdy
//!          dac: out --> OUT    mcu: led
//! ```
//!
//! The ADC averages its input over each conversion period, as a delta-sigma converter does
//! (approximated from the voltages at the accepted points), and signals new data with its DRDY
//! output.

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        IndependentSource, Waveform,
        analysis::Tran,
        cosim::{
            DeviceBench, DeviceIo, DeviceModel, DeviceModels, DevicePins, TypedDevice,
            peripherals::Periodic,
        },
        digital::{InputCharacteristics, Level, OutputCharacteristics, Pull},
    },
};
use cuprite_wire_embedded_hal::{Board, InputPinHandle, SpiChip, SpiDeviceHandle, full_duplex};
use embedded_hal::spi::Operation;

/// The commands and the codes shared by the firmware and the chips, as in their data sheets.
pub mod protocol {
    /// ADC: start continuous conversions.
    pub const START: u8 = 0x08;
    /// ADC: read the last conversion (3 bytes, big endian).
    pub const READ_DATA: u8 = 0x10;
    /// DAC: write the code (2 bytes, big endian) and update the output.
    pub const WRITE_UPDATE: u8 = 0x30;
    /// The reference of both chips: the full scale, in volts.
    pub const REFERENCE: f64 = 2.5;
}

/// The pins of the microcontroller.
#[derive(DevicePins)]
pub struct Mcu {
    drdy: InputCharacteristics,
    led: OutputCharacteristics,
}

/// The pins of the ADC.
#[derive(DevicePins)]
struct Adc {
    ain: InputCharacteristics,
    /// Open drain: low when the data is ready.
    drdy: (OutputCharacteristics, InputCharacteristics),
}

/// The pins of the DAC.
#[derive(DevicePins)]
struct Dac {
    out: OutputCharacteristics,
}

/// The clock of the SPI bus, in hertz.
const CLOCK: f64 = 8e6;

/// A 24-bit delta-sigma ADC (device `adc`, [`Adc`]). Once started, it
/// converts the average of `ain` over each `period`, drives DRDY low when the data is ready and
/// releases it when the data is read (the MCU's pull-up holds it high, from power-on).
struct DeltaSigmaAdc {
    period: f64,
    /// The conversions, once started.
    timer: Option<Periodic>,
    /// The integral of `ain` over the current conversion, and the last (time, voltage).
    integral: f64,
    last: (f64, f64),
    /// The last conversion.
    code: u32,
}

impl DeltaSigmaAdc {
    fn new(period: f64) -> Self {
        DeltaSigmaAdc {
            period,
            timer: None,
            integral: 0.0,
            last: (0.0, 0.0),
            code: 0,
        }
    }
}

impl SpiChip for DeltaSigmaAdc {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            // Power-on in each transient analysis: stopped, DRDY released.
            self.timer = None;
        }
        let Some(timer) = &mut self.timer else {
            return;
        };
        // The trapezoid between the accepted points.
        let (time, volts) = (io.time(), io.voltage(Adc::AIN));
        self.integral += (self.last.1 + volts) / 2.0 * (time - self.last.0);
        self.last = (time, volts);
        if timer.due(io) {
            let average = self.integral / self.period;
            let full_scale = f64::from(1 << 24);
            let code = (average / protocol::REFERENCE * full_scale).floor();
            self.code = code.clamp(0.0, full_scale - 1.0) as u32;
            self.integral = 0.0;
            io.set(Adc::DRDY, Level::Low);
        }
    }

    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        full_duplex(operations, 0x00, |mosi, miso| match *mosi {
            [protocol::START] => {
                let now = io.time();
                let mut timer = Periodic::new(self.period, now + self.period);
                // Asks for the time point of the first conversion.
                timer.due(io);
                self.timer = Some(timer);
                self.integral = 0.0;
                self.last = (now, io.voltage(Adc::AIN));
            }
            // The data follows the command.
            [protocol::READ_DATA, _, _, _] => {
                miso[1..].copy_from_slice(&self.code.to_be_bytes()[1..]);
                io.set(Adc::DRDY, Level::HiZ);
            }
            _ => panic!("unknown ADC command: {mosi:02x?}"),
        });
    }
}

/// A 16-bit DAC (device `dac`, [`Dac`]).
struct VoltageDac;

impl SpiChip for VoltageDac {
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        full_duplex(operations, 0x00, |mosi, _| {
            let [protocol::WRITE_UPDATE, high, low] = *mosi else {
                panic!("unknown DAC command: {mosi:02x?}");
            };
            let code = u16::from_be_bytes([high, low]);
            io.set_voltage(Dac::OUT, f64::from(code) / 65536.0 * protocol::REFERENCE);
        });
    }
}

/// The MCU's board with the chips: the ADC converting every 10 us once started, the DAC, both at
/// 8 MHz, and the ADC's DRDY.
pub struct Chips {
    pub board: Board,
    pub adc: SpiDeviceHandle,
    pub dac: SpiDeviceHandle,
    pub drdy: InputPinHandle,
}

impl Chips {
    pub fn new() -> Self {
        let board = Board::new();
        Chips {
            adc: board.spi_device("adc", CLOCK, DeltaSigmaAdc::new(10e-6)),
            dac: board.spi_device("dac", CLOCK, VoltageDac),
            drdy: board.input_pin(Mcu::DRDY),
            board,
        }
    }
}

/// The devices of the microcontroller, the ADC and the DAC.
fn devices() -> (
    TypedDevice<McuNodes>,
    TypedDevice<AdcNodes>,
    TypedDevice<DacNodes>,
) {
    let (input, output) = (
        InputCharacteristics::cmos(3.3),
        OutputCharacteristics::cmos(3.3),
    );
    // DRDY is open drain (a bidirectional pin starts released), pulled up by the MCU's pin.
    let pulled_up = input.clone().with_pull(Pull::up(3.3, 50e3));
    let mcu = Mcu {
        drdy: pulled_up,
        led: output.clone(),
    };
    let adc = Adc {
        ain: input.clone(),
        drdy: (output.clone(), input),
    };
    let dac = Dac { out: output };
    (mcu.device("mcu"), adc.device("adc"), dac.device("dac"))
}

/// `ain` ramps from 0 V to `RAMP.1` volts over `RAMP.0` seconds.
const RAMP: (f64, f64) = (100e-6, 2.0);

/// Runs `mcu`, simulating the microcontroller with the pins of `board`, for `stop` seconds
/// (`bench(stop, times, board, mcu)`); returns the voltage of `OUT` at `times`.
pub type Bench =
    fn(f64, &[f64], &Board, &mut dyn DeviceModel) -> Result<Vec<f64>, Box<dyn std::error::Error>>;

/// The [`Bench`] without the circuit and without ngspice: DRDY is a wire, and the ramp a function
/// of the time.
#[cfg_attr(not(test), allow(dead_code))]
pub fn run_without_circuit(
    stop: f64,
    times: &[f64],
    board: &Board,
    mcu: &mut dyn DeviceModel,
) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let (mcu_device, adc, dac) = devices();
    let bench = DeviceBench::new([mcu_device.into(), adc.into(), dac.into()])
        .connect(("adc", Adc::DRDY), ("mcu", Mcu::DRDY));
    let models = DeviceModels::new().with_peers("mcu", &board.peer_devices(), mcu);
    let result = bench.run(stop, models, |io| {
        io.set_voltage("adc", Adc::AIN, RAMP.1 * io.time() / RAMP.0);
    })?;
    let out = result.signal("dac", Dac::OUT);
    times
        .iter()
        .map(|&time| out.value_at(time).ok_or("out of the run".into()))
        .collect()
}

/// The [`Bench`] with the circuit, simulated with ngspice.
pub fn run(
    stop: f64,
    times: &[f64],
    board: &Board,
    mcu: &mut dyn DeviceModel,
) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let mut bench = CircuitBuilder::new();
    let (mcu_device, adc, dac) = devices();
    let mcu_device = bench.instantiate_part(mcu_device);
    let (adc, dac) = (bench.instantiate_part(adc), bench.instantiate_part(dac));
    let ramp = bench.instantiate_part(
        IndependentSource::voltage(0.0).with_waveform(Waveform::Pwl(vec![(0.0, 0.0), RAMP])),
    );
    bench.connect(ramp.p, adc.ain);
    bench.connect(adc.drdy, mcu_device.drdy);
    bench.label(mcu_device.led, NetLabel::local("LED"));
    for gnd in [mcu_device.gnd, adc.gnd, dac.gnd, ramp.n] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = bench.build(&()).to_netlist()?.to_spice()?.deck();
    let out = deck.voltage(dac.out)?;
    let tran = Tran::new(1e-6, stop).probe(&out);
    let deck = deck.analysis(&tran);

    let simulation =
        deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), mcu))?;
    let result = simulation.result(&tran)?;
    times
        .iter()
        .map(|&time| {
            result
                .interpolate(&out, time)?
                .ok_or("out of the run".into())
        })
        .collect()
}
