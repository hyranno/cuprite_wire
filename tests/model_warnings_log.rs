//! The warnings of a model are in the log too, where they are seen if the run panics.
//!
//! The only test of this file: the logger is that of the process.

use std::{panic::catch_unwind, sync::Mutex};

use cuprite_wire::spice::cosim::{CosimDevice, DeviceBench, DeviceIo, DeviceModel, DeviceModels};

static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() == log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            LOGGED.lock().unwrap().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// Warns at every point, and fails at 1 us.
struct Failing;

impl DeviceModel for Failing {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        io.warn("the supply is low");
        io.wake_at(1e-6);
        assert!(io.time() < 1e-6, "failed");
    }
}

#[test]
fn test_logged_before_a_panic() {
    log::set_logger(&Logger).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let run = || {
        let mut model = Failing;
        let models = DeviceModels::new().with("mcu", &mut model);
        DeviceBench::new([CosimDevice::new("mcu")]).run(2e-6, models, |_| {})
    };
    assert!(catch_unwind(run).is_err());
    assert_eq!(
        *LOGGED.lock().unwrap(),
        ["the device \"mcu\" at 0e0 s: the supply is low"]
    );
}
