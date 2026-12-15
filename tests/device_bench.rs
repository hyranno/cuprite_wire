//! `DeviceBench` does not need the ngspice shared library.
//!
//! The only test of this file: the library would stay loaded in the process after another test.

use cuprite_wire::spice::{
    cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels},
    digital::{InputCharacteristics, OutputCharacteristics},
};

struct Inverter;

impl DeviceModel for Inverter {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let level = (!io.read("in")).into();
        io.set("out", level);
    }
}

#[test]
fn test_runs_without_ngspice() {
    let bench = DeviceBench::new([CosimDevice::new("inv")
        .input("in", InputCharacteristics::cmos(3.3))
        .output("out", OutputCharacteristics::cmos(3.3))]);
    let mut inverter = Inverter;
    let models = DeviceModels::new().with("inv", &mut inverter);
    let result = bench
        .run(1e-6, models, |io| io.set_voltage("inv", "in", 0.0))
        .unwrap();
    let out = result.signal("inv", "out");
    assert_eq!(out.value_at(0.5e-6).unwrap(), 3.3);

    // The libraries of the process are listed on Linux only.
    if cfg!(target_os = "linux") {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        assert!(!maps.contains("libngspice"), "{maps}");
    }
}
