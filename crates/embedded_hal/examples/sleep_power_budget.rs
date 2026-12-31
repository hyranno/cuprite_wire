//! The power budget of a sensor node: a lithium cell with a regulator, a divider that measures the voltage
//! of the cell, and a microcontroller that wakes up once in a while. It gives the average current of the
//! cell, the part and the mode that take most of it, and the life of the cell for a longer period than
//! the simulated one.
//!
//! Run with `cargo run -p cuprite_wire_embedded_hal --features async --example sleep_power_budget`,
//! test with `cargo test -p cuprite_wire_embedded_hal --features async --example sleep_power_budget`
//! (both need the ngspice shared library).

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    naming::NetLabel,
    spice::{
        Ammeter, IndependentSource, SpiceOptions,
        analysis::Tran,
        cosim::{DeviceModels, DevicePins, SupplyCharacteristics},
        devices::Behavioral,
        power::{PowerBudget, PowerReport, battery_life_hours},
    },
    subcircuit::SubcircuitGenerator,
};
use cuprite_wire_embedded_hal::{AsyncFirmware, Board, ModeCharges};
use embedded_hal_async::delay::DelayNs;

/// The simulated period, and the time awake in it, in milliseconds.
const PERIOD_MS: u32 = 100;
const AWAKE_MS: u32 = 5;

#[derive(DevicePins)]
struct Mcu {
    vdd: SupplyCharacteristics,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Run,
    DeepSleep,
}

/// The divider that measures the voltage of the cell. It is always on.
#[derive(Debug, Clone)]
struct CellSense;

impl SubcircuitGenerator for CellSense {
    type Options = ();
    type Interface = [Node; 2];
    type ProbePoints = ();

    fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, [upper, lower]: [Node; 2]) {
        let top = c.instantiate_part(Named("top", Resistor0603::new("100k")));
        let bottom = c.instantiate_part(Named("bottom", Resistor0603::new("100k")));
        c.connect(top.p2, bottom.p1);
        c.connect(upper, top.p1);
        c.connect(lower, bottom.p2);
    }
}

/// A 3 V regulator: the current of its output and 1 uA of its own come from its input.
fn regulator() -> Behavioral {
    Behavioral::new(
        ["in", "out", "gnd"],
        [
            "B1 ideal gnd V = min(3, max(V(in, gnd) - 0.2, 0))",
            "Vsense ideal inner 0",
            "R1 inner out 0.5",
            "B2 in gnd I = i(Vsense) + 1u",
        ],
    )
}

struct Results {
    /// The budget of the second period.
    report: PowerReport,
    /// The charge of the microcontroller in the second period.
    charges: ModeCharges<Mode>,
    /// The average current of the cell with a period of 10 minutes.
    slow_average: f64,
}

fn run() -> Result<Results, Box<dyn std::error::Error>> {
    let mut c = CircuitBuilder::new();
    let cell = c.instantiate_part(Named("cell", IndependentSource::voltage(3.7)));
    let ldo = c.instantiate_part(Named("ldo", regulator()));
    let [sense_top, sense_bottom] = c.instantiate_subcircuit(Named("sense", CellSense));
    let decoupling = c.instantiate_part(Named("decoupling", Capacitor0603::new("10u")));
    // On the side of the microcontroller from the capacitor, to divide the charge among the modes.
    let meter = c.instantiate_part(Named("meter", Ammeter));
    let mcu = c.instantiate_part(Named(
        "mcu",
        Mcu {
            vdd: SupplyCharacteristics::new(1e-6),
        }
        .device("mcu"),
    ));
    c.connect(cell.p, ldo["in"]);
    c.connect(cell.p, sense_top);
    c.connect(ldo["out"], decoupling.p1);
    c.connect(ldo["out"], meter.p);
    c.connect(meter.n, mcu.vdd);
    for node in [cell.n, ldo["gnd"], sense_bottom, decoupling.p2, mcu.gnd] {
        c.label(node, NetLabel::global("GND"));
    }

    let board = Board::new();
    let power = board.power_modes(Mcu::VDD, Mode::Run, |mode| match mode {
        Mode::Run => 8e-3,
        Mode::DeepSleep => 5e-6,
    });
    let delay = board.delay();
    let mut firmware = AsyncFirmware::new(&board, || {
        let (power, mut delay) = (power.clone(), delay.clone());
        async move {
            loop {
                delay.delay_ms(AWAKE_MS).await;
                let sleep = delay.delay_ms(PERIOD_MS - AWAKE_MS);
                power.during(Mode::DeepSleep, sleep).await;
            }
        }
    });

    let netlist = c.build(&()).to_netlist()?;
    let deck = netlist
        .to_spice_with(&SpiceOptions::new().measure_power())?
        .deck();
    let period = f64::from(PERIOD_MS) * 1e-3;
    let budget = PowerBudget::new(deck.netlist())?;
    let current = deck.current(&meter)?;
    let tran = Tran::new(100e-6, 2.0 * period)
        .probes(budget.probes())
        .probe(&current);
    let models = DeviceModels::new().with("mcu", &mut firmware);
    let result = deck.analysis(&tran).run_with(models)?.result(&tran)?;

    let second = period..2.0 * period;
    let charges = power
        .log()
        .charge_by_mode(&result.signal(&current)?.window(second.clone())?)?;
    // A period of 10 minutes: the wake-up of this one, and the current at its end for the rest.
    let asleep = budget.clone().window(1.9 * period..).report(&result)?;
    let sleep_amps = asleep.supply(&cell)?.average_current;
    let report = budget.window(second).report(&result)?;
    let slow_average = report
        .supply(&cell)?
        .average_current_every(600.0, sleep_amps);
    Ok(Results {
        report,
        charges,
        slow_average,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Results {
        report,
        charges,
        slow_average,
    } = run()?;
    println!("{report}\n\n{charges}\n");
    let average = report.supply("/cell")?.average_current;
    for (period, amps) in [("0.1 s", average), ("10 min", slow_average)] {
        // 80 % of 500 mAh, for the self-discharge and the cold.
        let days = battery_life_hours(0.8 * 0.5, amps) / 24.0;
        println!("a period of {period}: {:.1} uA, {days:.0} days", amps * 1e6);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual / expected - 1.0).abs() < 5e-3,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn test_budget() {
        let Results {
            report,
            charges,
            slow_average,
        } = run().unwrap();
        assert!(report.warnings().is_empty(), "{report}");
        assert!(charges.warnings().is_empty(), "{charges}");

        // The microcontroller, the divider and the regulator itself.
        let mcu = 8e-3 * 0.05 + 5e-6 * 0.95;
        let always = 3.7 / 200e3 + 1e-6;
        assert_close(
            report.supply("/cell").unwrap().average_current,
            mcu + always,
        );
        assert_close(
            report.subcircuit("/sense").unwrap().average,
            3.7 * 3.7 / 200e3,
        );
        assert_close(report.part("/mcu").unwrap().average, 3.0 * mcu);
        // The voltage across the regulator, the loss in its 0.5 ohm and its own current.
        let regulator = 0.7 * mcu + 0.5 * 8e-3 * 8e-3 * 0.05 + 3.7e-6;
        assert_close(report.part("/ldo").unwrap().average, regulator);

        assert_close(charges.get(&Mode::Run).unwrap().charge, 8e-3 * 5e-3);
        // With the fall of the current, which takes 1 us.
        assert_close(
            charges.get(&Mode::DeepSleep).unwrap().charge,
            5e-6 * 95e-3 + 8e-3 * 0.5e-6,
        );

        // Most of the current is that of the divider if the board wakes up rarely.
        assert_close(slow_average, 5e-6 + always + (8e-3 - 5e-6) * 5e-3 / 600.0);
    }
}
