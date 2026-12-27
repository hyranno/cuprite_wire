//! Devices declared with `#[derive(DevicePins)]`, in a circuit and in a [`DeviceBench`].

use cuprite_wire::{
    circuit::{CircuitBuilder, Named},
    parts::{Part, PartExt},
    spice::{
        cosim::{
            ControlCharacteristics, CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels,
            DevicePins,
            peripherals::{Adc, Dac},
        },
        digital::{InputCharacteristics, Level, OutputCharacteristics, Pull},
    },
};

#[derive(DevicePins)]
struct Sram {
    /// Chip select, active low.
    cs: InputCharacteristics,
    address: [InputCharacteristics; 4],
    data: [OutputCharacteristics; 8],
    r#in: (OutputCharacteristics, InputCharacteristics),
    vref: ControlCharacteristics,
}

fn sram() -> Sram {
    let (input, output) = (
        InputCharacteristics::cmos(3.3),
        OutputCharacteristics::cmos(3.3),
    );
    Sram {
        cs: input.clone(),
        address: [(); 4].map(|()| input.clone()),
        data: [(); 8].map(|()| output.clone()),
        r#in: (output, input.with_pull(Pull::up(3.3, 10e3))),
        vref: ControlCharacteristics::new(1e-9),
    }
}

/// The same device declared with strings.
fn sram_by_names() -> CosimDevice {
    let pins = sram();
    let mut device = CosimDevice::new("sram").input("cs", pins.cs);
    for (bit, pin) in pins.address.into_iter().enumerate() {
        device = device.input(&format!("address{bit}"), pin);
    }
    for (bit, pin) in pins.data.into_iter().enumerate() {
        device = device.output(&format!("data{bit}"), pin);
    }
    device
        .bidirectional("in", pins.r#in.0, pins.r#in.1)
        .control("vref", pins.vref)
}

#[test]
fn test_same_device_as_with_names() {
    let device = sram().device("sram");
    assert_eq!(*device, sram_by_names());
    assert_eq!(device.spice(), sram_by_names().spice());
    assert_eq!(CosimDevice::from(device), sram_by_names());
}

/// The constants are the pins at their positions, in the order of the fields.
#[test]
fn test_constants() {
    let names: Vec<&str> = [Sram::CS.name()]
        .into_iter()
        .chain(Sram::ADDRESS.iter().map(|pin| pin.name()))
        .chain(Sram::DATA.iter().map(|pin| pin.name()))
        .chain([Sram::IN.name(), Sram::VREF.name()])
        .collect();
    let device = sram().device("sram");
    let pins: Vec<&str> = device.pins().iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!(names, pins);
    assert_eq!(format!("{:?}", Sram::CS), "\"cs\"");
}

#[test]
fn test_nodes() {
    let mut circuit = CircuitBuilder::<()>::new();
    let sram = circuit.instantiate_part(Named("sram", sram().device("sram").dnp()));
    assert_eq!(sram.cs, sram["cs"]);
    assert_eq!(sram.address[3], sram["address3"]);
    assert_eq!(sram.data[7], sram["data7"]);
    assert_eq!(sram.r#in, sram["in"]);
    assert_eq!(sram.gnd, sram[CosimDevice::GND]);
    assert_eq!(sram.ids().count(), 16);
}

struct SramModel {
    memory: [u8; 16],
}

impl DeviceModel for SramModel {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {
            io.set_voltage(Sram::VREF, 1.5);
            io.set(Sram::IN, Level::Low);
        }
        if io.fell(Sram::CS) {
            let address = io.read_bus(Sram::ADDRESS) as usize;
            io.set_bus(Sram::DATA, self.memory[address].into());
            io.set(Sram::IN, Level::HiZ);
        }
    }
}

#[test]
fn test_model_and_bench() {
    let mut model = SramModel { memory: [0; 16] };
    model.memory[5] = 0xa6;
    let bench = DeviceBench::new([sram().device("sram").into()]);
    let result = bench
        .run(1e-6, DeviceModels::new().with("sram", &mut model), |io| {
            io.wake_at(0.5e-6);
            let cs = if io.time() < 0.5e-6 { 3.3 } else { 0.0 };
            io.set_voltage("sram", Sram::CS, cs);
            for (bit, pin) in Sram::ADDRESS.iter().enumerate() {
                io.set_voltage("sram", pin, if 5 >> bit & 1 == 1 { 3.3 } else { 0.0 });
            }
        })
        .unwrap();
    let at = |pin, time| result.signal("sram", pin).value_at(time).unwrap();
    let data = Sram::DATA.map(|pin| at(pin, 1e-6) > 1.65);
    assert_eq!(
        data,
        [false, true, true, false, false, true, false, true],
        "0xa6 from bit 0"
    );
    let vref = result.signal("sram", Sram::VREF);
    assert_eq!(vref.value_at(0.9e-6), Some(1.5));
    let released = result.signal("sram", Sram::IN);
    assert!(released.value_at(0.4e-6).unwrap() < 0.1);
    assert!(released.value_at(0.9e-6).unwrap() > 3.2);
}

#[derive(DevicePins)]
struct Other {
    data3: InputCharacteristics,
    cs: InputCharacteristics,
    only_here: InputCharacteristics,
}

fn other() -> CosimDevice {
    let input = || InputCharacteristics::cmos(3.3);
    let pins = Other {
        data3: input(),
        cs: input(),
        only_here: input(),
    };
    pins.device("other").into()
}

/// A model of a single function.
struct Step<F>(F);

impl<F: FnMut(&mut DeviceIo<'_>)> DeviceModel for Step<F> {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        (self.0)(io);
    }
}

fn run_other(step: impl FnMut(&mut DeviceIo<'_>)) {
    let bench = DeviceBench::new([other()]).connect(("other", Other::DATA3), ("other", "cs"));
    let mut model = Step(step);
    bench
        .run(1e-6, DeviceModels::new().with("other", &mut model), |io| {
            io.set_voltage("other", Other::CS, 3.0);
            io.set_voltage("other", Other::ONLY_HERE, 1.0);
        })
        .unwrap();
}

/// A constant of another device never stands for the pin that is at its position there.
#[test]
fn test_constant_of_another_device() {
    // `cs` is the first pin of `Sram` and the second of `Other`, whose third one is at 1 V.
    run_other(|io| assert_eq!((io.voltage(Sram::CS), io.read(Sram::CS)), (3.0, true)));
}

#[test]
#[should_panic(
    expected = "the device has no pin \"vref\" (pins: [\"data3\", \"cs\", \"only_here\"])"
)]
fn test_constant_of_another_device_without_the_pin() {
    run_other(|io| {
        io.voltage(Sram::VREF);
    });
}

/// The direction is of the declaration it comes from: the device is still checked in the run.
#[test]
#[should_panic(expected = "the pin \"data3\" is not an output")]
fn test_constant_of_another_device_with_another_direction() {
    run_other(|io| io.set(Sram::DATA[3], Level::High));
}

#[test]
#[should_panic(expected = "the device \"other\" has no pin \"vref\"")]
fn test_bench_without_the_pin() {
    let _ = DeviceBench::new([other()]).connect(("other", Sram::VREF), ("other", Other::CS));
}

#[test]
fn test_peripherals_take_constants() {
    assert_eq!(Adc::new(Sram::CS, 12, 3.3), Adc::new("cs", 12, 3.3));
    assert_eq!(Dac::new(Sram::VREF, 12, 3.3).pin(), "vref");
}
