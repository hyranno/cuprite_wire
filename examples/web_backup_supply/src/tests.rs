//! The circuit in the native ngspice shared library, with a model in place of the page.

use cuprite_wire::spice::cosim::{DeviceIo, DeviceModel, DeviceModels, PinIndex};

use super::{deck, panel};

/// A voltage read at a time: (time, the reads of the panel by name).
type Reading = (f64, Vec<(String, f64)>);

/// Sets controls at given times and reads all the pins every millisecond, like the page.
struct Script {
    /// (time, control, value), in order of time.
    changes: Vec<(f64, &'static str, f64)>,
    names: Vec<String>,
    pins: Vec<PinIndex>,
    readings: Vec<Reading>,
}

impl Script {
    fn new(changes: Vec<(f64, &'static str, f64)>) -> Self {
        let device = panel();
        let names: Vec<String> = device.pins().iter().map(|pin| pin.name.clone()).collect();
        let pins = names.iter().map(|name| device.pin_index(name)).collect();
        Script {
            changes,
            names,
            pins,
            readings: Vec::new(),
        }
    }

    /// The reading of `name` at the last read point at or before `time`.
    fn at(&self, time: f64, name: &str) -> f64 {
        let (_, reads) = self
            .readings
            .iter()
            .rfind(|(t, _)| *t <= time + 1e-9)
            .expect("a reading before the time");
        reads
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .expect("a pin of that name")
    }

    /// The lowest and highest reading of `name` between `from` and `to`.
    fn range(&self, from: f64, to: f64, name: &str) -> (f64, f64) {
        let index = self.names.iter().position(|n| n == name).expect("a pin");
        self.readings
            .iter()
            .filter(|(t, _)| (from..=to).contains(t))
            .map(|(_, reads)| reads[index].1)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
    }
}

impl DeviceModel for Script {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let time = io.time();
        let device = panel();
        while let Some(&(at, control, value)) = self.changes.first() {
            if at > time + 1e-9 {
                break;
            }
            io.set_voltage(device.pin_index(control), value);
            self.changes.remove(0);
        }
        let reads = self
            .names
            .iter()
            .zip(&self.pins)
            .map(|(name, &pin)| (name.clone(), io.voltage(pin)))
            .collect();
        self.readings.push((time, reads));
        let next = (time / 1e-3 + 1e-6).floor() + 1.0;
        io.wake_at(next * 1e-3);
    }
}

fn run(stop: f64, changes: Vec<(f64, &'static str, f64)>) -> Script {
    let mut script = Script::new(changes);
    deck(stop)
        .run_with(DeviceModels::new().with("panel", &mut script))
        .expect("the circuit runs");
    script
}

#[test]
fn the_battery_takes_over_when_the_supply_goes() {
    let script = run(0.2, vec![(0.1, "supply_v", 0.0)]);
    // From the supply: 12 V less the drop of the internal resistance and a diode.
    let vin = script.at(0.09, "vin");
    assert!((10.0..11.8).contains(&vin), "vin from the supply: {vin}");
    assert!((script.at(0.09, "vout") - 3.3).abs() < 0.05);
    // From the battery: 0.8 charged, 7.92 V open circuit, less a diode.
    let vin = script.at(0.19, "vin");
    assert!((6.8..7.8).contains(&vin), "vin from the battery: {vin}");
    let (low, high) = script.range(0.1, 0.2, "vout");
    assert!(
        low > 3.2 && high < 3.4,
        "vout while the battery takes over: {low} to {high}"
    );
    assert!(
        script.at(0.19, "soc") < script.at(0.1, "soc"),
        "the battery discharges"
    );
}

#[test]
fn the_regulator_oscillates_without_the_compensation_jumper() {
    let swing = |jumper: f64| {
        let script = run(0.3, vec![(0.0, "jumper", jumper), (0.1, "load", 0.4)]);
        let (low, high) = script.range(0.2, 0.3, "vout");
        high - low
    };
    let closed = swing(1.0);
    assert!(
        closed < 0.05,
        "the output with the jumper closed swings {closed} V"
    );
    let open = swing(0.0);
    assert!(
        open > 1.0,
        "the output with the jumper open swings {open} V"
    );
}
