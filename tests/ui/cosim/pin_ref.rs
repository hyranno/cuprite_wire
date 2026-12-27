// A pin of the wrong direction, or one that the device does not have, is a compile error.
use cuprite_wire::{
    circuit::CircuitBuilder,
    spice::{
        cosim::{
            ControlCharacteristics, DeviceIo, DevicePins,
            peripherals::{Adc, Dac, Pwm},
        },
        digital::{InputCharacteristics, Level, OutputCharacteristics},
    },
};

#[derive(DevicePins)]
struct Mcu {
    pwm: OutputCharacteristics,
    adc: InputCharacteristics,
    sda: (OutputCharacteristics, InputCharacteristics),
    vbat: ControlCharacteristics,
    data: [OutputCharacteristics; 8],
}

fn wrong_direction(io: &mut DeviceIo<'_>) {
    io.set(Mcu::ADC, Level::High);
    io.read(Mcu::PWM);
    io.read_bus(Mcu::DATA);
    io.set(Mcu::VBAT, Level::High);
    io.set_voltage(Mcu::ADC, 1.0);
    Pwm::new(Mcu::ADC, 10e-6, 0.0);
    Dac::new(Mcu::ADC, 12, 3.3);
}

fn no_such_pin(io: &mut DeviceIo<'_>, mcu: Mcu) {
    io.read(Mcu::ACD);
    let mcu = CircuitBuilder::<()>::new().instantiate_part(mcu.device("mcu"));
    let _ = mcu.pmw;
}

fn these_are_right(io: &mut DeviceIo<'_>) {
    io.set(Mcu::SDA, Level::from(io.read(Mcu::SDA)));
    io.set_bus(Mcu::DATA, 0xff);
    io.set_voltage(&Mcu::VBAT, io.voltage(Mcu::PWM));
    io.set("led", Level::High);
    Adc::new(Mcu::ADC, 12, 3.3);
}

fn main() {}
