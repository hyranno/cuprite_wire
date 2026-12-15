//! Test bench shared by the tests of the subcircuits: a supply and SPICE helpers.

use cuprite_wire::{
    circuit::{CircuitBuilder, Named, Node},
    erc::{ErcSettings, check_subcircuit},
    naming::NetLabel,
    parts::PinType,
    spice::{IndependentSource, Simulation, SpiceDeck, SpiceNetlist},
    subcircuit::{IntoSubcircuit, SubcircuitGenerator},
};

use crate::stage::StagePorts;

/// What the simulation of a sample of the tolerances can fail with.
pub type SampleFailure = Box<dyn std::error::Error + Send + Sync>;

pub struct Bench {
    pub circuit: CircuitBuilder,
    /// The positive supply, driven by an ideal source.
    pub vcc: Node,
    /// The ground (`GND`, the SPICE ground).
    pub gnd: Node,
}

impl Bench {
    /// A bench powered by `supply`, e.g. `IndependentSource::voltage(5.0)`.
    pub fn new(supply: IndependentSource) -> Self {
        let mut circuit = CircuitBuilder::new();
        let vcc = circuit.add_node();
        let gnd = circuit.add_node();
        circuit.label(vcc, NetLabel::local("VCC"));
        circuit.label(gnd, NetLabel::global("GND"));
        let mut bench = Self { circuit, vcc, gnd };
        let supply_node = bench.source("supply", supply);
        bench.circuit.connect(supply_node, vcc);
        bench
    }

    /// Adds a source between a new node (returned) and the ground.
    pub fn source(&mut self, name: &str, source: IndependentSource) -> Node {
        let pins = self.circuit.instantiate_part(Named(name, source));
        self.circuit.connect(pins[IndependentSource::N], self.gnd);
        pins[IndependentSource::P]
    }

    /// A signal stage on a 5 V supply with an ideal 2.5 V reference, driven by `input`, with its
    /// output probed as `OUT`.
    pub fn stage<S: IntoSubcircuit<(), Interface = StagePorts>>(
        stage: S,
        input: IndependentSource,
    ) -> Self {
        let mut bench = Self::new(IndependentSource::voltage(5.0));
        let ports = bench.circuit.instantiate_subcircuit(stage);
        bench.circuit.connect(ports.vcc, bench.vcc);
        bench.circuit.connect(ports.gnd, bench.gnd);
        let vref = bench.source("vref", IndependentSource::voltage(2.5));
        bench.circuit.connect(ports.vref, vref);
        let input = bench.source("input", input);
        bench.circuit.connect(ports.input, input);
        bench.probe(ports.output, "OUT");
        bench
    }

    /// Names a node, so that the deck can refer to it as `v("/<name>")`.
    pub fn probe(&mut self, node: Node, name: &str) {
        self.circuit.label(node, NetLabel::local(name));
    }

    /// The SPICE netlist of the bench.
    pub fn netlist(&self) -> SpiceNetlist {
        let netlist = self.circuit.build(&()).to_netlist().unwrap();
        netlist.to_spice().unwrap()
    }

    /// The deck of the bench, to add analyses to.
    pub fn deck(&self) -> SpiceDeck {
        self.netlist().deck()
    }
}

/// Checks a signal stage with ERC, its input and reference driven and its output read.
#[track_caller]
pub fn check_stage<G: SubcircuitGenerator<Options = (), Interface = StagePorts>>(stage: &G) {
    let ports = StagePorts {
        input: Some(PinType::Output),
        vref: Some(PinType::Output),
        vcc: Some(PinType::PowerOut),
        gnd: Some(PinType::PowerOut),
        output: Some(PinType::Input),
    };
    check_subcircuit(stage, &(), &ports, &ErcSettings::default())
        .unwrap()
        .assert_clean();
}

/// Runs `deck`; panics with the log on failure, and if ngspice gives a warning.
#[track_caller]
pub fn run(deck: &SpiceDeck) -> Simulation {
    let sim = deck.run().unwrap_or_else(|error| panic!("{error}\n{deck}"));
    assert_no_warnings(&sim);
    sim
}

/// Asserts that ngspice gave no warnings: it goes on after one, with results that may be wrong.
#[track_caller]
pub fn assert_no_warnings(sim: &Simulation) {
    assert!(sim.warnings().is_empty(), "{:?}", sim.warnings());
}

/// Asserts that `actual` is within `tolerance` of `expected`.
#[track_caller]
pub fn assert_near(name: &str, actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{name} = {actual}, expected {expected} ± {tolerance}"
    );
}
