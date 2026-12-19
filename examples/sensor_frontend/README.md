# Example: Sensor Front End

A single-supply (+5 V) analog front end that amplifies and filters a sensor signal for an ADC,
written the way a board is meant to be written with cuprite_wire:

- the board is made of **subcircuits**, each in its own module;
- some parts are **generated from library files** with `kicad_part!`;
- each subcircuit has **tests**: ERC on the subcircuit alone, and SPICE simulations in a test bench
  with simulation-only sources, measuring gains, corners, noise, step responses and distortion,
  comparing them with limits over the tolerances of the parts, and checking the parts against their
  ratings ([`doc/verification.md`](../../doc/verification.md));
- `main` checks the **whole board** with ERC and writes its **KiCad netlist** for pcbnew.
- a **snapshot** of the board's netlist is committed, so a change of the circuit shows in the diff of
  a pull request.

```text
J1 IN ──> [preamp: AC coupling, gain 11] ──> [filter: 2nd-order low-pass, 1.1 kHz] ──> J1 OUT
                     ▲                                  ▲
                     └──────────── [bias: VREF = +5V / 2]
```

## Running

```sh
cargo run --example sensor_frontend > sensor_frontend.net   # ERC, then the netlist
cargo run --example sensor_frontend -- --bom > bom.csv      # ERC, then the bill of materials
cargo run --example sensor_frontend -- --close-values       # values that might be merged
cargo run --example sensor_frontend -- --schematic > board.json            # a drawing of the board
cargo run --example sensor_frontend -- --schematic /preamp/ > preamp.json  # of one subcircuit
cargo test --example sensor_frontend                          # the tests (needs ngspice)
CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test --example sensor_frontend board_snapshot  # update board.snapshot
```

`cargo test` runs these tests too (`test = true` in `Cargo.toml`). If ERC finds an error, `main`
prints it with the place in the source and writes no netlist, e.g. without the power flag of +5V:

```text
error: net "+5V": U1.vcc (power_in) is not driven by any power_out pin (add a `power_flag` if it is powered from outside)
  at examples/sensor_frontend/bias.rs:46:21
  in subcircuit instantiated at examples/sensor_frontend/main.rs:55:22
```

To import the netlist into pcbnew, add these footprint libraries to the footprint library table:
`cuprite_basic` (`libs/footprints/cuprite_basic.pretty`) and `sensor_frontend`
(`examples/sensor_frontend/libs/footprints/sensor_frontend.pretty`). The check scripts in `tools/`
find both: `python3 tools/check_netlist_import.py sensor_frontend.net`.

The drawings are drawn as SVG by netlist2svg (`doc/schematic.md`); in a drawing of a subcircuit,
the nets of its interface are flags named after the fields of the interface (`input`, `vref`,
`output`).

## Files

| File | Contents |
|---|---|
| `main.rs` | the board: connector J1, the subcircuits, power flags; ERC, the netlist and the drawings |
| `parts.rs` | parts generated with `kicad_part!` from `libs/` |
| `bias.rs` | `MidSupply`: divider, filter and follower giving VREF |
| `preamp.rs` | `Preamp`: AC-coupled non-inverting amplifier biased at VREF |
| `filter.rs` | `LowPass`: unity-gain Sallen-Key low-pass filter around VREF |
| `stage.rs` | `StagePorts`: the interface shared by the preamp and the filter |
| `close_values.rs` | `close_values`: suggestions to stock fewer kinds of parts, from the bill of materials |
| `board.snapshot` | the netlist snapshot of the board, which the test `board_snapshot` compares with (`doc/verification.md` section 8) |
| `bench.rs` | the test bench shared by the tests (supply, sources, ngspice) |
| `libs/symbols/sensor_frontend.kicad_sym` | symbols `OPAMP_RRIO` and `CONN_01x04` |
| `libs/footprints/sensor_frontend.pretty/` | the footprint of the pin header |
| `libs/models/rrio_opamp.lib` | the SPICE model of the op-amp |

The libraries are written for this example and released under the license of cuprite_wire (MIT).

## Parts from files

`parts.rs` reads the symbols, footprints and model at compile time:

- `RrioOpAmp`: the symbol has no `Sim.*` fields, as vendor symbols often do, so a `sim` block maps
  each symbol pin to a port of the `.subckt` by name. Its footprint is the SOT-23-5 of the basic
  library (`footprint_dir: "libs/footprints"`). The model clips the output at the supply rails
  and has a parameter for its offset voltage, `vos`.
  `ratings: { voltage: 6 }` gives it a maximum supply for the stress check; the resistors and
  capacitors of `cuprite_wire::basic` have typical ratings of their own.
- `Header1x04`: excluded from simulation by its symbol (`exclude_from_sim`); its footprint is in the
  example's own footprint library.

The other parts (resistors, capacitors) are the ready-made ones of `cuprite_wire::basic`.

## Subcircuits and their interfaces

Each subcircuit has an interface struct deriving `Interface` (`MidSupplyPorts`, and `StagePorts`
shared by the preamp and the filter). Instantiating
the subcircuit returns its nodes in the board by name, and the ERC test gives the same fields their
pin types:

```rust
let preamp = board.instantiate_subcircuit(Named("preamp", Preamp::default()));
board.connect(preamp.vref, bias.vref);
```

The supply (`vcc`, `gnd`) is part of each interface, so a test can drive it and ERC can see where
it comes from. The board names the nets (`+5V`, `GND`, `IN`, `VREF`, `AMP`, `OUT`); the names of
nets inside a subcircuit are prefixed with its instance name (`/preamp/...`).

## Fewer kinds of parts

`--close-values` lists the values of the bill of materials that are close to another value of the same
kind of part, each with its references, as `12k (x1: R8) -> 10k (x3: R5,R6,R7)`: the value used less
becomes the one used more. Close means a ratio of at most 1.25, which neighbors in E12 have. It
prints none for this board.

These are suggestions, not mistakes: the value may matter. Change it and run the tests (ERC and
SPICE), which tell whether the circuit still works, as far as they cover what the value sets.

Parts are compared only if the other columns of the bill of materials are equal. It does not show
everything: the 1 % of the gain resistors here is a tolerance for the simulation (`with_tolerance`),
not a field. In a board where such parts must be told apart, give them a field
(`with_field("Tolerance", "1%")`) and the BOM a column for it (`BomOptions::with_field`).

## Tests

| Subcircuit | ERC (`check_subcircuit`) | Simulation |
|---|---|---|
| `bias` | supply ports `power_out`, VREF read as `input` | power-up transient: VREF settles at half of 3.3 V and 5 V, under a 1 mA load; operating point: VREF within 2.5 V ± 30 mV over the corners of its 1 % divider and the ±5 mV offset of the op-amp |
| `preamp` | input and VREF driven (`output`) | AC: gain 20.8 dB and high-pass corner 1.6 Hz; noise: 12.3 nV/√Hz at the input; a report of the limits, the gain within 11 ± 2 % and the input noise below 14 nV/√Hz, over the corners of its 1 % resistors, random samples and -40 °C to 85 °C; transient: 110 mV out for 10 mV in, clipping at the rails, the distortion (THD) without and with clipping, and no part over 90 % of its ratings while clipping |
| `filter` | input and VREF driven (`output`) | AC: 0 dB pass band, -3 dB at 1.12 kHz, < -38 dB at 10 kHz; the corner within 1 kHz to 1.25 kHz over its 1 % resistors and 5 % capacitors, from the worst corners and random samples; step response: final value and 5.7 % overshoot |
| board (`main.rs`) | the whole board, clean | (the connector is not simulated); every R and C value in E12; the netlist matches `board.snapshot` |

The test benches use ideal sources (`IndependentSource`) for the supply, VREF and the input; they
cannot be exported to KiCad, which keeps them out of the board. Analyses that only look at a
small-signal or DC solution do not notice an op-amp wired with positive feedback (the operating
point finds the unstable balance, and the AC gain has almost the same magnitude), so each
op-amp is also checked with a transient analysis.
