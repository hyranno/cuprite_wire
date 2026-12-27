# Getting Started

This guide makes a small board from an empty Cargo project: a connector and a buffered RC
low-pass filter. It describes the filter as a subcircuit, tests it with ERC and with a SPICE
simulation, checks the whole board, and imports it into pcbnew. Each step links to the document
that covers its topic in full.

The complete code is in
[`examples/getting_started/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/getting_started):

```sh
cargo run --example getting_started --features kicad-libraries > getting_started.net
cargo test --example getting_started --features kicad-libraries
```

## 1. What you need

- **Rust** 1.89 or later.
- **ngspice** 44 or later on `PATH`, for the simulations: the `ngspice` package of your Linux
  distribution, `brew install ngspice` on macOS, or the official build or MSYS2's
  `mingw-w64-ucrt-x86_64-ngspice` on Windows (cuprite_wire runs `ngspice_con` there). Platform notes
  are in [`spice_netlist_usage.md`](spice_netlist_usage.md#55-windows-and-macos) section 5.5.
- **KiCad 9 or 10**: pcbnew to import the netlist, and the KiCad symbol and footprint libraries
  if parts are generated from them. `kicad_part!` looks for the libraries in
  `$KICAD10_SYMBOL_DIR` / `$KICAD10_FOOTPRINT_DIR`, then the `KICAD9_` variables, then
  `/usr/share/kicad/symbols` and `/usr/share/kicad/footprints`. On Windows and macOS, set the
  variables to the library directories of your installation.

The devcontainer of this repository (`.devcontainer/`) has all of them.

## 2. A new project

A board is an ordinary Rust crate. A binary crate fits well: `main` writes the netlist, and the
tests sit next to the subcircuits they test.

```sh
cargo new my_board
cd my_board
cargo add cuprite_wire
```

Optional features of `cuprite_wire`:

| Feature | Adds |
|---|---|
| `shared-ngspice` | running decks in the ngspice shared library: co-simulation with Rust models ([`cosimulation.md`](cosimulation.md)) |
| `ibis` | I/O buffers from IBIS models ([`ibis.md`](ibis.md)) |

The example uses this layout:

```text
my_board/
├── Cargo.toml
├── board.snapshot    # the committed snapshot of the netlist (section 7)
└── src/
    ├── main.rs       # the board, its ERC and the netlist output
    └── filter.rs     # a subcircuit and its tests
```

## 3. Parts

A part is a Rust type. They come from three places
([`kicad_part_macro.md`](kicad_part_macro.md), [`spice_part_macro.md`](spice_part_macro.md)):

- `cuprite_wire::basic` has ready-made resistors, capacitors, inductors, diodes, LEDs and op-amps
  with SPICE models. They need no KiCad installation.
- `kicad_part!` generates a part type from a KiCad symbol and footprint at compile time, and
  checks the pins of the symbol against the pads of the footprint:

  ```rust
  use cuprite_wire::kicad_part;

  kicad_part! {
      /// A 1x04 pin header: +5V, GND, the input and the output.
      pub struct Header1x04 {
          symbol: "Connector_Generic:Conn_01x04",
          footprint: "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical",
      }
  }
  ```

  The symbol's documentation, pins and pads are shown by rust-analyzer on the generated type.
- `spice_part!` and the `sim` block of `kicad_part!` attach vendor SPICE models, including
  models written for PSpice or LTspice.

## 4. A subcircuit

A subcircuit is a type implementing `SubcircuitGenerator`. Its interface is a struct of nodes
deriving `Interface`; a board connects to those nodes, and tests give them pin types or sources.
This is `src/filter.rs` ([`circuits.md`](circuits.md) covers parts, nodes, labels and
subcircuits):

```rust
use cuprite_wire::{
    basic::{Capacitor0603, OpAmpSot23, Resistor0603},
    circuit::{CircuitBuilder, Named, Node},
    subcircuit::{Interface, SubcircuitGenerator},
};

/// The nodes a [`BufferedLowPass`] is connected by.
#[derive(Interface)]
pub struct Ports<T = Node> {
    pub input: T,
    pub output: T,
    pub vcc: T,
    pub gnd: T,
}

/// A first-order RC low-pass filter (corner `1 / (2 pi R C)`) buffered by an op-amp.
#[derive(Debug, Clone)]
pub struct BufferedLowPass {
    pub r: &'static str,
    pub c: &'static str,
}

impl SubcircuitGenerator for BufferedLowPass {
    type Options = ();
    type Interface = Ports;

    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: Ports) {
        let r = c.instantiate_part(Named("r", Resistor0603::new(self.r)));
        let cap = c.instantiate_part(Named("c", Capacitor0603::new(self.c)));
        let amp = c.instantiate_part(Named("amp", OpAmpSot23::new("LMV321")));
        let decoupling = c.instantiate_part(Named("c_decoupling", Capacitor0603::new("100n")));
        // The filter.
        c.connect(ports.input, r.p1);
        c.connect(r.p2, cap.p1);
        c.connect(cap.p2, ports.gnd);
        // The follower.
        c.connect(r.p2, amp.in_p);
        c.connect(amp.out, amp.in_n);
        c.connect(amp.out, ports.output);
        // The supply.
        c.connect(ports.vcc, amp.vcc);
        c.connect(ports.gnd, amp.vee);
        c.connect(ports.vcc, decoupling.p1);
        c.connect(ports.gnd, decoupling.p2);
    }
}
```

`Named` gives each part an instance name. Instance names make the UUIDs that pcbnew uses to keep
a footprint linked to its component, so name the parts whose placement you want to keep
([`circuits.md`](circuits.md#4-instance-names)). An instantiated part has a field for
each pin, which the editor completes: `amp.out`, or `r.p1` for a pin that has only a number
([`circuits.md`](circuits.md#3-nodes-parts-and-subcircuits) section 3).

## 5. Testing the subcircuit

The tests go in `filter.rs`, next to the subcircuit, and run with `cargo test`.

**ERC on the subcircuit alone.** `check_subcircuit` runs KiCad's electrical rules check on the
subcircuit, with its ports given the pin types of what drives and reads them on a board
([`erc.md`](erc.md)). A violation points to the lines of the Rust source that placed the parts
and connected their pins.

```rust
const FILTER: BufferedLowPass = BufferedLowPass {
    r: "10k",
    c: "100n",
};

#[test]
fn erc() {
    let ports = Ports {
        input: Some(PinType::Output),
        output: Some(PinType::Input),
        vcc: Some(PinType::PowerOut),
        gnd: Some(PinType::PowerOut),
    };
    check_subcircuit(&FILTER, &(), &ports, &ErcSettings::default())
        .unwrap()
        .assert_clean();
}
```

**A SPICE simulation.** The test puts the subcircuit in a test bench: a circuit of its own with
simulation-only sources. It converts the bench into a SPICE deck, adds a typed analysis, runs
ngspice and measures the result ([`spice_netlist_usage.md`](spice_netlist_usage.md),
[`verification.md`](verification.md)):

```rust
#[test]
fn corner_frequency() {
    let mut bench = CircuitBuilder::new();
    let filter = bench.instantiate_subcircuit(Named("filter", FILTER));
    let supply = bench.instantiate_part(Named("supply", IndependentSource::voltage(5.0)));
    let input =
        bench.instantiate_part(Named("input", IndependentSource::voltage(0.0).with_ac(1.0)));
    bench.connect(supply.p, filter.vcc);
    bench.connect(input.p, filter.input);
    for gnd in [filter.gnd, supply.n, input.n] {
        bench.label(gnd, NetLabel::global("GND"));
    }

    let deck = bench
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck();
    let out = deck.voltage(filter.output).unwrap();
    let ac = Ac::decade(20, 1.0, 100e3).probe(&out);
    let result = deck.analysis(&ac).run().unwrap().result(&ac).unwrap();
    let response = result.response(&out).unwrap();

    let gain = response.gain_at(1.0).unwrap();
    assert!(gain.db.abs() < 0.01, "pass band gain {} dB", gain.db);
    let band = response.band(Reference::Db(0.0), 3.0).unwrap();
    let corner = band.high.unwrap();
    assert!((corner - 159.0).abs() < 2.0, "corner {corner} Hz");
}
```

The global label `GND` is the SPICE ground. The deck probes the voltage of a node of the bench, here the
output of the filter; a net can also be given by its name (`deck.voltage("/OUT")` for the local label
`OUT`). The sources exist only in the bench, so they never reach the board.

From here, tests can also run transient analyses, measure rise times, overshoot and distortion,
vary the parts over their tolerances (corners and Monte Carlo), compare the results with the limits
of a specification, and check that no part goes beyond its ratings: see
[`verification.md`](verification.md).

## 6. The board

`src/main.rs` puts the parts and subcircuits together, checks the whole board with ERC, and writes
the KiCad netlist to stdout:

```rust
mod filter;

/// The whole board.
fn board() -> CircuitBuilder {
    let mut board = CircuitBuilder::new();
    let j1 = board.instantiate_part(Named("j1", Header1x04::new()));
    let filter = board.instantiate_subcircuit(Named(
        "filter",
        BufferedLowPass {
            r: "10k",
            c: "100n",
        },
    ));

    board.label(j1.p1, NetLabel::global("+5V"));
    board.label(j1.p2, NetLabel::global("GND"));
    // The supply comes in through the connector's passive pins: flag it for ERC, as with
    // KiCad's PWR_FLAG.
    board.power_flag(j1.p1);
    board.power_flag(j1.p2);

    board.connect(j1.p1, filter.vcc);
    board.connect(j1.p2, filter.gnd);
    board.connect(j1.p3, filter.input);
    board.connect(filter.output, j1.p4);
    board.label(j1.p3, NetLabel::local("IN"));
    board.label(j1.p4, NetLabel::local("OUT"));
    board
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let netlist = board().build(&()).to_netlist()?;
    let report = netlist.erc(&ErcSettings::default());
    if !report.is_clean() {
        eprintln!("{report}");
    }
    if report.has_errors() {
        eprintln!("ERC failed; the netlist is not written");
        return Ok(ExitCode::FAILURE);
    }
    netlist
        .to_kicad()?
        .with_source("src/main.rs")
        .write(&mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}
```

`to_netlist()` and `to_kicad()` report every error they find at once (a duplicate instance name,
a part without a footprint, ...), each with the line of the source that caused it
([`circuits.md`](circuits.md#6-errors-and-warnings)). The output is deterministic: the same circuit
always gives the same bytes.

## 7. Tests of the board

The board gets tests too: ERC on the whole board, and a **snapshot** of its netlist committed to
the repository ([`verification.md`](verification.md#8-netlist-snapshots)):

```rust
#[test]
fn board_erc() {
    board()
        .build(&())
        .to_netlist()
        .unwrap()
        .erc(&ErcSettings::default())
        .assert_clean();
}

#[test]
fn board_snapshot() {
    let netlist = board().build(&()).to_netlist().unwrap();
    netlist
        .snapshot()
        .assert_matches(concat!(env!("CARGO_MANIFEST_DIR"), "/board.snapshot"));
}
```

The snapshot is a text file listing the components and the pins of each net. After a change of
the circuit, the test fails with the differences (a part added, a pin moved to another net, a value
changed) until the snapshot is written again:

```sh
CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test board_snapshot
```

Committed with the change, the snapshot shows in the diff of a pull request what the change did to
the board, in a form that can be reviewed.

## 8. Into pcbnew

```sh
cargo run > my_board.net
```

1. Make the footprint libraries the netlist names known to pcbnew. The parts of
   `cuprite_wire::basic` use the footprint library `cuprite_basic`, which is in the crate. Copy it
   into the project, e.g. into `libs` beside the `.kicad_pro` file:

   ```sh
   cargo install cargo-cuprite
   cargo cuprite footprints libs
   ```

   This takes the library from the version of `cuprite_wire` that the project uses, and those that other
   crates of parts declare. Add the lines it prints to the `fp-lib-table` file beside the `.kicad_pro`
   file, or the directories in Preferences → Manage Footprint Libraries (Project Specific Libraries).
   The paths are relative to the KiCad project, so the copies and the table can be committed. Run the
   command again after an update of the crates: it replaces what changed, also changes of your own, and
   warns of footprints the crates do not have. `cargo cuprite footprints --check libs` fails if the
   copies differ, for CI. Footprints of the KiCad libraries need nothing more.

   Up to version 0.8.0, `cuprite_wire` does not declare its library, and the command says so: copy
   `libs/footprints/cuprite_basic.pretty` by hand, from this repository or the source that Cargo
   downloaded (`~/.cargo/registry/src/*/cuprite_wire-<version>/`).
2. Check that the footprints exist and have the pads the netlist uses:

   ```sh
   cargo cuprite check-footprints --footprints libs my_board.net
   ```

   `--footprints` names the directory of the copies; libraries in it come before those of KiCad, which are
   looked up as by `kicad_part!` (`KICAD10_FOOTPRINT_DIR`, `KICAD9_FOOTPRINT_DIR`, then
   `/usr/share/kicad/footprints`; the variables may be in `[env]` of `.cargo/config.toml`). A footprint or
   a pad that is missing is an error, and the command fails, for CI. A pad that no pin of the part is on,
   such as a forgotten exposed pad, is a warning. It reads only the files, so KiCad need not be installed
   if all the libraries are in `libs`.
3. In pcbnew, open the board and import the netlist (File → Import → Netlist...).
4. Place and route as usual.

After a change of the circuit, export the netlist again and import it into the same board. pcbnew
links each footprint to its component by UUID, so the footprints already placed keep their places,
new ones are added and the nets are updated (removing footprints is an option of the import
dialog). The UUIDs come from the instance names (section 4), not from the reference designators,
which may be numbered differently after parts are added. To keep those too, e.g. for a board that is
already made, see [`circuits.md`](circuits.md#41-references) section 4.1.

To find a board that was not imported again, e.g. in CI, compare it with the netlist:

```sh
cargo run > my_board.net
cargo cuprite check-footprints --footprints libs my_board.net
cargo cuprite check-board my_board.net my_board.kicad_pcb
```

`check-board` fails if a component is missing on the board, or is not in the netlist any more or excluded
from the board in it, or if a reference, value, field, footprint, flag (DNP, exclude from BOM) or the
net of a pad differs. An automatic net name that changed counts too: the import updates it. Where only
references or automatic net names differ, as after a part was added before the others, they are listed at the
end. Of the path of a SPICE model (`Sim.Library`) only the name of the file is compared. A
footprint linked to no component is a warning; for one you added by hand, set
"Not in schematic" in its properties, or make it a part of the circuit, as a mounting hole can be
([`kicad_part_macro.md`](kicad_part_macro.md#3-pins-and-pads) section 3). The placement and the tracks are not checked;
`kicad-cli pcb drc` does that. The board must be saved by KiCad 8 or newer.

If an instance name changed, or that of a subcircuit, the footprints of the parts in it are no longer
found by their UUIDs, and an import would add new ones to be placed again. `check-board` says which those
are. Import once with "Link footprints using symbol references" selected in the dialog: the footprints
with the same reference keep their places and get the new UUIDs. Make no other change that renumbers
the parts before it. Copper zones follow the nets that are renamed with a subcircuit (`/a/X` to `/b/X`),
but the net classes do not: `check-board` reads the project (`.kicad_pro`) beside the board, and warns of
patterns of net classes that are for no net any more, whose clearances and widths DRC would no longer check.

The footprint of a part removed from the circuit, or excluded from the board, stays there unless that
option is on, but it is no longer linked to a component. If the part comes back in a later netlist,
pcbnew adds a new footprint beside the old one, to be placed again. To leave a part unpopulated, keep
it in the circuit and mark it with `.dnp()` ([`circuits.md`](circuits.md#21-overriding-an-instance)
section 2.1): its footprint stays linked.

The netlist can also be written as a bill of materials in the
format of KiCad's BOM export ([`kicad_netlist_usage.md`](kicad_netlist_usage.md#6-bill-of-materials)).

## 9. Where to go next

| To | Read |
|---|---|
| use more of the circuit description: labels, net names, generics, errors | [`circuits.md`](circuits.md) |
| describe a product of several boards | [`boards.md`](boards.md) |
| generate parts from KiCad or vendor libraries | [`kicad_part_macro.md`](kicad_part_macro.md), [`spice_part_macro.md`](spice_part_macro.md) |
| configure ERC or understand a violation | [`erc.md`](erc.md) |
| write test benches, analyses and simulator settings | [`spice_netlist_usage.md`](spice_netlist_usage.md) |
| measure waveforms, check tolerances, limits and ratings, and compare snapshots in tests | [`verification.md`](verification.md) |
| look at the circuit as a drawing | [`schematic.md`](schematic.md) |
| simulate digital I/O with IBIS models | [`ibis_part_macro.md`](ibis_part_macro.md), [`ibis.md`](ibis.md) |
| run firmware models against the circuit | [`cosimulation.md`](cosimulation.md), [`web.md`](web.md) |
| see a larger board with several subcircuits and their tests | [`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend) |
| see existing open-hardware boards rewritten with cuprite_wire, next to their KiCad schematics | [cuprite_wire_demos](https://github.com/hyranno/cuprite_wire_demos) |
