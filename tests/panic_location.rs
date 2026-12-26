//! The panics for a wrong key or unit point at the code of the user, not inside the library.
//!
//! The only test of this file: it replaces the panic hook, which is global to the process.

use std::{
    panic::{AssertUnwindSafe, catch_unwind, set_hook, take_hook},
    sync::{Arc, Mutex},
};

use cuprite_wire::{
    circuit::{CircuitBuilder, PartNodes},
    parts::{Part, UnitPins},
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

#[test]
fn panics_point_at_the_caller() {
    let mut c: CircuitBuilder = CircuitBuilder::new();
    let nodes = c.instantiate_part(Dual);
    let shared = c.shared_part(Dual);
    let typo = "typo".to_string();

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
    case!("pin by String", nodes[&typo]);
    case!("role", nodes.unit(1)["typo"]);
    case!("role by String", nodes.unit(1)[&typo]);
    case!("role twice", UnitPins::new([("out", "1"), ("out", "2")]));
    set_hook(hook);

    for (name, line, panicked, location) in cases {
        assert!(panicked, "{name}");
        assert_eq!(location, Some((file!().to_string(), line)), "{name}");
    }
}
