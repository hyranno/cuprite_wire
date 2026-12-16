//! A panel on an RC circuit, run in Node by `cargo xtask wasm` (`tests/node/panel.test.mjs`):
//! the control `vin` (from 1 V) drives 10 kohm into 100 nF, and the probe `out` reads that node.
//!
//! Arguments: the mode (`run`, `panic` for a model panicking at 2 ms, `close` for a model asking for
//! two time points 0.2 ns apart, or `error` for a deck ngspice rejects) and the simulated time in
//! seconds.

use std::process::ExitCode;

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        cosim::{ControlCharacteristics, CosimDevice, DeviceIo, DeviceModel, DeviceModels},
    },
};
use cuprite_wire_web::{WebPanel, probe};

fn panel() -> CosimDevice {
    CosimDevice::new("panel")
        .control("vin", ControlCharacteristics::new(1e-4).with_initial(1.0))
        .input("out", probe())
}

fn deck(stop: f64) -> SpiceDeck {
    let mut circuit = CircuitBuilder::new();
    let panel = circuit.instantiate_part(panel());
    let resistor = circuit.instantiate_part(Resistor0603::new("10k"));
    let capacitor = circuit.instantiate_part(Capacitor0603::new("100n"));
    circuit.connect(panel["vin"], resistor["1"]);
    circuit.connect(resistor["2"], capacitor["1"]);
    circuit.connect(resistor["2"], panel["out"]);
    circuit.label(resistor["2"], NetLabel::local("OUT"));
    for gnd in [panel[CosimDevice::GND], capacitor["2"]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    circuit
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck()
        // A run of any length in bounded memory: the results are not read.
        .directive(".save none")
        .control([format!("tran 10u {stop}")])
}

/// The panel, panicking at 2 ms.
struct Panicking(WebPanel);

impl DeviceModel for Panicking {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.0.step(io);
        assert!(io.time() < 2e-3, "the model panicked at {} s", io.time());
    }
}

/// The panel, asking for two time points close to each other.
struct Close {
    panel: WebPanel,
    reached: [bool; 2],
}

impl Close {
    const TIMES: [f64; 2] = [1.5e-3, 1.5e-3 + 0.2e-9];
}

impl DeviceModel for Close {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.panel.step(io);
        for (time, reached) in Self::TIMES.into_iter().zip(&mut self.reached) {
            if io.is_first_point() {
                io.wake_at(time);
            }
            *reached |= (io.time() - time).abs() < 1e-14;
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map_or("run", String::as_str);
    let stop: f64 = args
        .get(2)
        .map_or(0.1, |stop| stop.parse().expect("a time"));
    let mut deck = deck(stop);
    let panel = WebPanel::new(&panel(), 1e-3);
    let result = match mode {
        "run" => {
            let mut panel = panel;
            deck.run_with(DeviceModels::new().with("panel", &mut panel))
        }
        "panic" => {
            let mut model = Panicking(panel);
            deck.run_with(DeviceModels::new().with("panel", &mut model))
        }
        "close" => {
            let mut model = Close {
                panel,
                reached: [false; 2],
            };
            let result = deck.run_with(DeviceModels::new().with("panel", &mut model));
            println!("reached {:?}", model.reached);
            result
        }
        "error" => {
            let mut panel = panel;
            deck = deck.directive("Bbad /OUT 0 V = { 1 + * 2 }");
            deck.run_with(DeviceModels::new().with("panel", &mut panel))
        }
        _ => panic!("unknown mode {mode:?}"),
    };
    match result {
        Ok(_) => {
            println!("done");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
