//! The panics for a wrong key, unit or value point at the code of the user, not inside the library.
//!
//! The only test of this file: it replaces the panic hook, which is global to the process.

use std::{
    panic::{AssertUnwindSafe, catch_unwind, set_hook, take_hook},
    sync::{Arc, Mutex},
};

use cuprite_wire::{
    circuit::{CircuitBuilder, Node, PartNodes},
    naming::NetLabel,
    parts::{Part, UnitPins},
    spice::{IndependentSource, SpiceDeck, analysis::Op},
};

#[derive(Debug, Clone)]
struct Dual;

impl Part for Dual {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "U".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        (1..=4).map(|pin| pin.to_string()).collect()
    }
    fn value(&self) -> String {
        "dual".into()
    }
    fn unit_pins(&self) -> Vec<UnitPins> {
        vec![
            UnitPins::new([("out", "1"), ("in", "2")]),
            UnitPins::new([("out", "3"), ("in", "4")]),
        ]
    }
}

/// A deck of a voltage source, and its positive node.
fn deck() -> (SpiceDeck, Node) {
    let mut c = CircuitBuilder::new();
    let v = c.instantiate_part(IndependentSource::voltage(1.0));
    c.label(v[IndependentSource::P], NetLabel::global("OUT"));
    c.label(v[IndependentSource::N], NetLabel::global("GND"));
    let netlist = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    (SpiceDeck::new(netlist), v[IndependentSource::P])
}

#[test]
fn panics_point_at_the_caller() {
    let mut c: CircuitBuilder = CircuitBuilder::new();
    let nodes = c.instantiate_part(Dual);
    let shared = c.shared_part(Dual);
    let wrong = [("typo", c.add_node())];
    let typo = "typo".to_string();
    let (deck, node) = deck();
    let op = Op::new();

    let location = Arc::new(Mutex::new(None));
    let hook = take_hook();
    let hook_location = Arc::clone(&location);
    set_hook(Box::new(move |info| {
        *hook_location.lock().unwrap() = info.location().map(|l| (l.file().to_string(), l.line()));
    }));
    // Each case with its line; the results are checked after the hook is restored.
    let mut cases = Vec::new();
    macro_rules! case {
        ($name:literal, $code:expr) => {{
            location.lock().unwrap().take();
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                let _ = $code;
            }))
            .is_err();
            cases.push(($name, line!(), panicked, location.lock().unwrap().take()));
        }};
    }
    case!("unit", nodes.unit(3));
    case!("place_unit", c.place_unit(&shared, 3));
    case!("pin", nodes["typo"]);
    case!("connected", c.instantiate_connected(Dual, wrong));
    case!("pin by String", nodes[&typo]);
    case!("role", nodes.unit(1)["typo"]);
    case!("role by String", nodes.unit(1)[&typo]);
    case!("role twice", UnitPins::new([("out", "1"), ("out", "2")]));
    case!("analysis twice", deck.clone().analysis(&op).analysis(&op));
    case!("initial", deck.clone().initial_condition(node, f64::NAN));
    case!("nodeset", deck.clone().nodeset(node, f64::NAN));
    set_hook(hook);

    for (name, line, panicked, location) in cases {
        assert!(panicked, "{name}");
        assert_eq!(location, Some((file!().to_string(), line)), "{name}");
    }
}
