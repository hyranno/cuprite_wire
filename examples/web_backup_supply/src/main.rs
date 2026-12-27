//! A supply backed up by a battery, run in a browser with cuprite_wire_web (see README.md).
//!
//! A bench supply feeds a board through a cable of 8 RLC sections; a diode OR takes the higher of
//! it and a battery of two lithium-ion cells, and a linear regulator makes 3.3 V of it for a load.
//! The page sets the supply (voltage and internal resistance), the battery's series resistance,
//! the regulator's compensation jumper and the load current while the circuit runs, and shows the
//! voltages of the supply, the diode OR, the battery, the output and the battery's charge.
//!
//! Built for `wasm32-unknown-emscripten`, `main` runs the circuit for the time given as its
//! argument (one hour by default) in the worker of the page; built natively, it prints the deck.
//! The tests run the same circuit in the native ngspice shared library with a model in place of
//! the page.

use cuprite_wire::{
    basic::{Capacitor0603, DiodeSod123, Inductor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        cosim::{ControlCharacteristics, DevicePins, TypedDevice},
        digital::InputCharacteristics,
    },
    spice_part,
};
use cuprite_wire_web::probe;

spice_part! {
    /// A bench supply: open-circuit voltage `vset` volts, internal resistance `rset` ohms.
    struct BenchSupply {
        library: "models.lib",
        name: "bench_supply",
        // In the deck, not included from the file: the browser has no such file.
        sim_model: inline,
    }
}

spice_part! {
    /// Two lithium-ion cells of 0.05 Ah: the charge on `soc` (1 V when full), the series
    /// resistance `rset` ohms.
    struct Battery {
        library: "models.lib",
        name: "battery",
        // In the deck, not included from the file: the browser has no such file.
        sim_model: inline,
    }
}

spice_part! {
    /// A linear regulator to 3.3 V, with a compensation jumper closed while `on` is above 0.5 V.
    struct Regulator {
        library: "models.lib",
        name: "regulator",
        // In the deck, not included from the file: the browser has no such file.
        sim_model: inline,
    }
}

spice_part! {
    /// A load drawing `iset` amperes.
    struct CurrentLoad {
        library: "models.lib",
        name: "current_load",
        // In the deck, not included from the file: the browser has no such file.
        sim_model: inline,
    }
}

/// The pins of the device standing for the page: its controls (the values the page sets) and the nodes
/// it shows. The page has them by the names of the fields.
#[derive(DevicePins)]
struct Panel {
    supply_v: ControlCharacteristics,
    supply_r: ControlCharacteristics,
    battery_r: ControlCharacteristics,
    jumper: ControlCharacteristics,
    load: ControlCharacteristics,
    supply: InputCharacteristics,
    vin: InputCharacteristics,
    battery: InputCharacteristics,
    vout: InputCharacteristics,
    soc: InputCharacteristics,
}

/// The device standing for the page, whose controls ramp in 1 ms.
fn panel() -> TypedDevice<PanelNodes> {
    let control = |initial| ControlCharacteristics::new(1e-3).with_initial(initial);
    let panel = Panel {
        supply_v: control(12.0),
        supply_r: control(0.5),
        battery_r: control(0.05),
        jumper: control(1.0),
        load: control(0.1),
        supply: probe(),
        vin: probe(),
        battery: probe(),
        vout: probe(),
        soc: probe(),
    };
    panel.device("panel")
}

/// The circuit with the panel, as a deck running a transient analysis of `stop` seconds.
fn deck(stop: f64) -> SpiceDeck {
    let mut circuit = CircuitBuilder::new();
    let mut gnd = Vec::new();
    let panel = circuit.instantiate_part(panel());
    gnd.push(panel.gnd);

    let supply = circuit.instantiate_part(BenchSupply);
    circuit.connect(panel.supply_v, supply.vset);
    circuit.connect(panel.supply_r, supply.rset);
    circuit.connect(supply.out, panel.supply);
    circuit.label(supply.out, NetLabel::local("SUPPLY"));
    gnd.push(supply.gnd);

    // The cable: 8 sections of 10 mohm, 0.5 uH and 1 uF.
    let mut end = supply.out;
    for _ in 0..8 {
        let r = circuit.instantiate_part(Resistor0603::new("10m"));
        let l = circuit.instantiate_part(Inductor0603::new("0.5u"));
        let c = circuit.instantiate_part(Capacitor0603::new("1u"));
        circuit.connect(end, r.p1);
        circuit.connect(r.p2, l.p1);
        circuit.connect(l.p2, c.p1);
        gnd.push(c.p2);
        end = l.p2;
    }

    // The diode OR of the cable and the battery.
    let from_cable = circuit.instantiate_part(DiodeSod123::new("D_CABLE"));
    circuit.connect(end, from_cable.a);
    circuit.label(from_cable.k, NetLabel::local("VIN"));
    let battery = circuit.instantiate_part(Battery);
    circuit.connect(panel.battery_r, battery.rset);
    circuit.connect(battery.pos, panel.battery);
    circuit.connect(battery.soc, panel.soc);
    circuit.label(battery.pos, NetLabel::local("BATTERY"));
    circuit.label(battery.soc, NetLabel::local("SOC"));
    gnd.push(battery.neg);
    let from_battery = circuit.instantiate_part(DiodeSod123::new("D_BATTERY"));
    circuit.connect(battery.pos, from_battery.a);
    circuit.label(from_battery.k, NetLabel::local("VIN"));
    let c_in = circuit.instantiate_part(Capacitor0603::new("10u"));
    circuit.label(c_in.p1, NetLabel::local("VIN"));
    gnd.push(c_in.p2);
    circuit.connect(from_battery.k, panel.vin);

    // The regulator, its output capacitor (22 uF with 50 mohm ESR) and the loads.
    let regulator = circuit.instantiate_part(Regulator);
    circuit.label(regulator.r#in, NetLabel::local("VIN"));
    circuit.connect(panel.jumper, regulator.on);
    gnd.push(regulator.gnd);
    let out = regulator.out;
    circuit.label(out, NetLabel::local("VOUT"));
    circuit.connect(out, panel.vout);
    let c_out = circuit.instantiate_part(Capacitor0603::new("22u"));
    let esr = circuit.instantiate_part(Resistor0603::new("50m"));
    circuit.connect(out, c_out.p1);
    circuit.connect(c_out.p2, esr.p1);
    gnd.push(esr.p2);
    let load = circuit.instantiate_part(CurrentLoad);
    circuit.connect(out, load.a);
    circuit.connect(panel.load, load.iset);
    gnd.push(load.gnd);
    let bleeder = circuit.instantiate_part(Resistor0603::new("330"));
    circuit.connect(out, bleeder.p1);
    gnd.push(bleeder.p2);

    for node in gnd {
        circuit.label(node, NetLabel::global("GND"));
    }
    circuit
        .build(&())
        .to_netlist()
        .expect("the circuit has a netlist")
        .to_spice()
        .expect("the circuit has a SPICE netlist")
        .deck()
        // The battery starts 80 % charged.
        .directive(".ic v(/SOC)=0.8")
        // A run of any length in bounded memory: the page reads the voltages as it runs, and the
        // results are not kept.
        .directive(".save none")
        .control([format!("tran 1m {stop}")])
}

#[cfg(target_os = "emscripten")]
fn main() -> std::process::ExitCode {
    use cuprite_wire::spice::cosim::DeviceModels;
    use cuprite_wire_web::WebPanel;

    let stop: f64 = std::env::args().nth(1).map_or(3600.0, |stop| {
        stop.parse().expect("the simulated time in seconds")
    });
    let mut panel = WebPanel::new(&panel(), 1e-3);
    match deck(stop).run_with(DeviceModels::new().with("panel", &mut panel)) {
        Ok(_) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Natively, prints the deck; the program runs in a browser (see README.md).
#[cfg(not(target_os = "emscripten"))]
fn main() {
    print!("{}", deck(3600.0));
}

#[cfg(test)]
mod tests;
