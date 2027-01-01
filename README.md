# cuprite_wire

[![crates.io](https://img.shields.io/crates/v/cuprite_wire.svg)](https://crates.io/crates/cuprite_wire)
[![docs.rs](https://img.shields.io/docsrs/cuprite_wire)](https://docs.rs/cuprite_wire)
[![CI](https://github.com/hyranno/cuprite_wire/actions/workflows/ci.yml/badge.svg)](https://github.com/hyranno/cuprite_wire/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/crates/l/cuprite_wire.svg)](LICENSE)

Describe electronic circuits in Rust, test them with ERC and SPICE simulations, and hand them to
the KiCad PCB editor (pcbnew) as a netlist.

```rust
use cuprite_wire::{basic::{Capacitor0603, OpAmpSot23, Resistor0603}, circuit::{CircuitBuilder, Named}};

// An RC low-pass filter followed by a voltage follower.
let mut c: CircuitBuilder = CircuitBuilder::new();
let r1 = c.instantiate_part(Named("r1", Resistor0603::new("10k")));
let c1 = c.instantiate_part(Named("c1", Capacitor0603::new("100n")));
let amp = c.instantiate_part(Named("amp", OpAmpSot23::new("LMV321")));
c.connect(r1.p2, c1.p1);
c.connect(r1.p2, amp.in_p);
c.connect(amp.out, amp.in_n);
```

## What it does

- **Circuits as code.** Parts, nets, labels and reusable subcircuits are ordinary Rust values, so a
  board can use functions, loops, generics, modules, documentation comments, version control and
  code review like any other Rust code.
- **Parts from libraries.** `kicad_part!` generates a part type from a KiCad symbol and footprint
  at compile time and checks the pins against the pads; `spice_part!` and the `sim` block attach
  vendor SPICE models. `cuprite_wire::basic` has ready-made resistors, capacitors and so on.
- **Names the compiler knows.** Pins, the ports of subcircuits, nets and parts to probe, the pins of
  co-simulated devices and the parameters of SPICE models are fields, values and constants (`amp.out`,
  `deck.voltage(amp.out)`, `OpAmpSot23::PARAM_VOS`): the editor completes them, and a misspelled one is a compile error
  ([`doc/circuits.md`](doc/circuits.md#34-names-as-types-and-as-strings)).
- **ERC.** The electrical rules of KiCad 10 that depend only on the netlist are checked, on a whole
  board or on a subcircuit alone with its ports given pin types. Violations point to the lines of
  the Rust source that placed the parts and connected their pins.
- **SPICE simulation.** A subcircuit is placed in a test bench with simulation-only sources and
  simulated with ngspice from `cargo test`. Digital stimuli (UART, PWM, open-drain lines) drive it
  through the electrical models of the pins, or through the IBIS models of the I/O buffers
  (feature `ibis`, read by `cuprite_wire_ibis`). Vendor models written for PSpice or LTspice are read
  as they are, through ngspice's compatibility modes; those that may not be redistributed are
  declared by the parts and downloaded with `cargo cuprite`.
  The simulation covers the circuit, not the layout: parasitics of traces and coupling between parts
  are included only where a test bench adds them
  ([`doc/spice_netlist_usage.md`](doc/spice_netlist_usage.md#36-what-is-not-simulated-the-layout) section 3.6).
- **Co-simulation.** A Rust model of a microcontroller's firmware can read and drive the simulated
  circuit in a closed loop, including firmware code written against the `embedded-hal` traits
  (`cuprite_wire_embedded_hal`), and Verilog designs run in the circuit through XSPICE (built with
  Verilator). A co-simulation can also run in a web page, built for WebAssembly, with controls the
  page changes while the circuit runs (`cuprite_wire_web`).
- **Verification.** Tests measure what the simulations give (rise times, overshoot, distortion,
  gains, bandwidths, stability margins, noise), run them over the tolerances of the parts (corners
  and Monte Carlo), and compare them with the limits of a specification in a report that shows the
  margins left. They also check that no part goes beyond its ratings, and the values of parts
  against the E series. A committed snapshot of the netlist shows each change of the circuit in the
  diff of a pull request.
- **KiCad netlist.** The board is exported as a KiCad S-expression netlist (`.net`) that pcbnew
  imports directly. The output is deterministic. A bill of materials is written as CSV in the
  format of KiCad's BOM export.
- **Several boards.** A product of several boards is one circuit: ERC finds missing and crossed
  wires between the boards, a simulation includes the cables, and each board has its own netlist.
- **Schematic drawings.** The circuit, or one subcircuit, is written as a netlist that
  netlist2svg lays out and draws as an SVG, to look at what the code describes.

[`examples/sensor_frontend/`](examples/sensor_frontend/) shows this on a small board: an analog front
end made of subcircuits, each with its own ERC and SPICE tests (measurements, noise, tolerances and
limits, stress), checked as a whole, drawn, and exported to pcbnew. IBIS models and co-simulation have
examples of their own ([Documentation](#documentation)). For whole boards that exist, see
[cuprite_wire_demos](https://github.com/hyranno/cuprite_wire_demos): open-hardware boards rewritten with
cuprite_wire and compared with their KiCad schematics.

```sh
cargo run --example sensor_frontend > sensor_frontend.net   # ERC, then the netlist
cargo test --example sensor_frontend                          # ERC and SPICE tests of the subcircuits
```

## Why

KiCad's schematic editor (eeschema) is an excellent tool, and cuprite_wire relies on KiCad's
libraries, its rules and pcbnew. Still, some boards are easier to write as code than to draw:
repeated or parameterized structures, subcircuits shared between projects, and tests that run on
every change. Writing them in Rust also brings its ecosystem along: Cargo, crates, the type checker,
editors with language servers, and `cargo test` in CI.

SKiDL pioneered describing circuits for KiCad in code, in Python, and is a great project to learn
from. cuprite_wire takes the same idea to Rust, with these aims:

- **Richer types.** Parts are types generated from their libraries, with their pins as fields,
  and subcircuits declare their interfaces, so many mistakes are found by the compiler or by ERC
  with a precise source location.
- **SPICE dialects.** Vendor models are often written for PSpice or LTspice. cuprite_wire talks to
  ngspice directly and selects its compatibility mode from the models, so such models can be used
  without rewriting them.

cuprite_wire is one more option next to these tools, not a replacement for them. Choose whichever
fits your project and your team.

## Requirements

- Rust 1.89 or later
- KiCad 9 or 10: pcbnew to import the netlist, and its libraries if parts are generated from them
  (the netlist is written in KiCad 9's format, which KiCad 10 reads).
  The latest stable major version of KiCad and the one before it are supported; the older one is dropped
  by the release of cuprite_wire that adds support for a new one
- ngspice (44 or later) for the simulations

The devcontainer in `.devcontainer/` has all of them.

### Platforms

| Feature | Linux | Windows, macOS |
|---|---|---|
| circuits, ERC, `kicad_part!`, KiCad netlist | ✅ | ✅ |
| SPICE simulation (ngspice CLI and shared library) | ✅ | ✅ |
| co-simulation with Rust models (`embedded-hal` too) | ✅ | ✅ |
| XSPICE `d_cosim` models built with gcc or Verilator | ✅ | not supported |

CI runs the tests on Linux (the devcontainer), Windows (ngspice from MSYS2) and macOS (ngspice from
Homebrew). Building digital models into shared libraries for XSPICE (C code models, Verilog with
Verilator) is supported on Linux only, where ngspice, Verilator and gcc are installed together; on
Windows, use WSL 2 or the devcontainer for it. Outside Linux, `Verilator::build` reports a missing
program or shim with this note.

## Documentation

| Document | Contents |
|---|---|
| [`doc/getting_started.md`](doc/getting_started.md) | **start here**: from an empty project to a netlist in pcbnew, with tests |
| [`doc/circuits.md`](doc/circuits.md) | describing circuits: parts, labels, subcircuits, errors |
| [`doc/boards.md`](doc/boards.md) | a product of several boards: wiring, ERC and simulation of the whole, a netlist per board |
| [`doc/kicad_netlist_usage.md`](doc/kicad_netlist_usage.md) | exporting a KiCad netlist for pcbnew, bill of materials |
| [`doc/pcbnew.md`](doc/pcbnew.md) | the netlist in pcbnew: footprint libraries, importing again after a change, checking the board (`cargo-cuprite`) |
| [`doc/kicad_part_macro.md`](doc/kicad_part_macro.md) | generating parts from KiCad symbols and footprints |
| [`doc/spice_part_macro.md`](doc/spice_part_macro.md) | parts from SPICE models, dialects |
| [`doc/ibis_part_macro.md`](doc/ibis_part_macro.md) | the pins of IBIS models, checked at compile time |
| [`doc/vendor_models.md`](doc/vendor_models.md) | SPICE and IBIS models that may not be redistributed: sharing and publishing parts that use them, getting the models (`cargo-cuprite`) |
| [`doc/spice_netlist_usage.md`](doc/spice_netlist_usage.md) | test benches and simulation with ngspice |
| [`doc/verification.md`](doc/verification.md) | verifying a circuit in tests: measuring waveforms (also their distortion) and frequency responses, noise; standard values (E series); tolerances, corners and Monte Carlo, limits of several metrics; ratings and stress; netlist snapshots and their differences; the power budget of a board and the life of its battery |
| [`doc/ibis.md`](doc/ibis.md) | I/O buffers from IBIS models, signal integrity |
| [`doc/cosimulation.md`](doc/cosimulation.md) | co-simulation with Rust models of microcontrollers, and Verilog designs (Verilator) |
| [`doc/firmware.md`](doc/firmware.md) | running firmware with the circuit or in a test without one: written with `embedded-hal`, in C or on an RTOS; its current in each power mode |
| [`doc/web.md`](doc/web.md) | co-simulation in a browser (`cuprite_wire_web`) |
| [`doc/erc.md`](doc/erc.md) | the electrical rules check |
| [`doc/schematic.md`](doc/schematic.md) | drawing a circuit as a schematic (netlist2svg) |

The API reference is on [docs.rs](https://docs.rs/cuprite_wire).

Examples:

- [`examples/getting_started/`](examples/getting_started/): the code of the guide
- [`examples/kicad_rc_filter.rs`](examples/kicad_rc_filter.rs) and
  [`examples/spice_rc_filter.rs`](examples/spice_rc_filter.rs): small ones, for KiCad and for SPICE
- [`examples/sensor_frontend/`](examples/sensor_frontend/): the analog front end shown above
- [`examples/comparator_bank.rs`](examples/comparator_bank.rs) (feature `kicad-libraries`): the units of a
  quad comparator, placed in subcircuits
- [`examples/supply_and_lamps/`](examples/supply_and_lamps/) (feature `kicad-libraries`): a product of
  three boards
- [`examples/ibis_signal_integrity/`](examples/ibis_signal_integrity/): links between chips, simulated
  with IBIS models
- [`examples/pwm_dac_feedback.rs`](examples/pwm_dac_feedback.rs) (feature `shared-ngspice`): co-simulation
  with a Rust model of a microcontroller regulating a PWM DAC
- [`examples/firmware_process/`](examples/firmware_process/): the C side of a firmware that runs as a program of
  its own, with the files to copy
- [`examples/web_backup_supply/`](examples/web_backup_supply/): a circuit running in a web page, whose
  values change while it runs

Demos, in a repository of their own:

- [cuprite_wire_demos](https://github.com/hyranno/cuprite_wire_demos): existing open-hardware boards
  rewritten with the published crate, unofficially, and compared with their KiCad schematics

The changes in each release are listed in [`CHANGELOG.md`](CHANGELOG.md).

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). Documents for contributors (the file formats, and how
the output is verified against KiCad and ngspice) are in [`doc/dev/`](doc/dev/).

## License

MIT. See [`LICENSE`](LICENSE).
