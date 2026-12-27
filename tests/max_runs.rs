//! The limit on the ngspice processes that run at the same time (`CUPRITE_WIRE_MAX_RUNS`), with a
//! script in place of ngspice.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, thread};

use cuprite_wire::{
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{IndependentSource, Ngspice, SimulationError, SpiceDeck},
};

fn set_max_runs(value: &str) {
    // SAFETY: this is the only test in this binary, and no other thread runs when it is called.
    unsafe { std::env::set_var("CUPRITE_WIRE_MAX_RUNS", value) };
}

#[test]
fn test_max_runs() {
    let mut circuit = CircuitBuilder::new();
    let v = circuit.instantiate_part(IndependentSource::voltage(1.0));
    circuit.label(v[IndependentSource::P], NetLabel::global("OUT"));
    circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
    let netlist = circuit.build(&()).to_netlist().unwrap().to_spice().unwrap();
    let deck = SpiceDeck::new(netlist);

    // Each run is a directory in `running` while it lasts, and writes how many there are.
    let dir = std::env::temp_dir().join(format!("cuprite_wire-max-runs-{}", std::process::id()));
    fs::create_dir_all(dir.join("running")).unwrap();
    let program = dir.join("ngspice.sh");
    let script = format!(
        "#!/bin/sh\ncd '{}'\nmkdir running/$$\nls running | wc -l >> counts\nsleep 0.05\n\
         rmdir running/$$\n",
        dir.display()
    );
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let ngspice = Ngspice::new(&program);

    // Threads of one's own are limited too.
    set_max_runs("2");
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| ngspice.run(&deck).unwrap());
        }
    });
    let counts = fs::read_to_string(dir.join("counts")).unwrap();
    let counts: Vec<usize> = (counts.lines())
        .map(|line| line.trim().parse().unwrap())
        .collect();
    assert_eq!(counts.len(), 8);
    assert!(counts.iter().all(|count| *count <= 2), "{counts:?}");

    // A mistake is an error, not the default, and nothing is run.
    set_max_runs("0");
    let error = ngspice.run(&deck).unwrap_err();
    assert!(matches!(error, SimulationError::Io(_)), "{error}");
    assert_eq!(
        error.to_string(),
        "cannot run ngspice: the environment variable CUPRITE_WIRE_MAX_RUNS is \"0\", not a number \
         of runs from 1"
    );
    let after = fs::read_to_string(dir.join("counts")).unwrap();
    assert_eq!(after.lines().count(), 8);

    fs::remove_dir_all(&dir).unwrap();
}
