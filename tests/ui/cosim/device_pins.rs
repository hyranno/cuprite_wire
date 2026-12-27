use cuprite_wire::spice::{
    cosim::DevicePins,
    digital::{InputCharacteristics, OutputCharacteristics},
};

#[derive(DevicePins)]
struct Tuple(InputCharacteristics);

#[derive(DevicePins)]
struct Generic<T> {
    a: T,
}

#[derive(DevicePins)]
struct Ground {
    gnd: InputCharacteristics,
}

#[derive(DevicePins)]
struct Reserved {
    r#ref: InputCharacteristics,
}

#[derive(DevicePins)]
struct NotAscii {
    é: InputCharacteristics,
}

#[derive(DevicePins)]
struct SamePin {
    d1: InputCharacteristics,
    d: [OutputCharacteristics; 2],
}

#[derive(DevicePins)]
struct SameConstant {
    D: InputCharacteristics,
    d: [OutputCharacteristics; 2],
}

const BITS: usize = 4;

#[derive(DevicePins)]
struct Length {
    d: [OutputCharacteristics; BITS],
}

#[derive(DevicePins)]
struct NoPins {
    d: [OutputCharacteristics; 0],
}

#[derive(DevicePins)]
struct NotAPin {
    voltage: f64,
}

fn main() {}
