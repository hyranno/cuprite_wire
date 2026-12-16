# Schematic Drawings

This document explains how to draw a circuit described with cuprite_wire as a schematic, to look
at what the code describes. cuprite_wire writes the circuit as a Yosys JSON netlist, and
[netlist2svg](https://github.com/johnnycubides/netlist2svg) (or the original
[netlistsvg](https://github.com/nturley/netlistsvg)) lays it out and draws it as an SVG with its
analog skin. The layout is automatic: the drawing shows the parts and how they are connected, not
the arrangement a person would draw in eeschema.

How the renderers read the output, and why it is shaped as it is, is in
[`doc/dev/netlistsvg.md`](dev/netlistsvg.md).

## 1. Writing the drawing

```rust
use cuprite_wire::schematic::SchematicOptions;

let netlist = circuit.build(&()).to_netlist()?;
std::fs::write("board.json", netlist.to_schematic().to_string())?;     // the whole circuit
let preamp = netlist.to_schematic_with(&SchematicOptions::new().subcircuit("/preamp/"))?;
preamp.write(&mut std::fs::File::create("preamp.json")?)?;              // one subcircuit
```

`Schematic` is written with `Display` or `Schematic::write`. The output is deterministic.
[`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend) writes its drawings:

```sh
cargo run --example sensor_frontend -- --schematic > board.json
cargo run --example sensor_frontend -- --schematic /preamp/ > preamp.json
```

## 2. Drawing the SVG

The renderers are Node.js programs (MIT). The devcontainer has both on `PATH`; elsewhere, install
them with npm:

```sh
npm install -g @johnnycubides/netlist2svg@1.2.1 netlistsvg@1.0.2
```

Give the analog skin of the package with `--skin` (the default skin draws logic gates):

```sh
SKINS=$(npm root -g)
netlist2svg board.json --skin $SKINS/@johnnycubides/netlist2svg/skin/analog.svg -o board.svg
netlistsvg board.json --skin $SKINS/netlistsvg/lib/analog.svg -o board.svg
```

- **netlist2svg** (`@johnnycubides/netlist2svg`) is a maintained fork of netlistsvg with current
  dependencies, and it leaves room for the labels. Use it first.
- netlist2svg 1.2.1 fails on some layouts with `Error: Points must be orthogonal`, a bug of the
  renderer ([`doc/dev/netlistsvg.md`](dev/netlistsvg.md#4-checking-a-drawing) section 4). Draw such
  a circuit with **netlistsvg** 1.0.2, which reads the same JSON; its labels may be cut at the edge
  of the drawing. It was last released in 2020, and `npm audit` reports advisories of its
  dependencies (json5, yargs-parser), which concern parsing untrusted input; here the input is the
  JSON cuprite_wire wrote and the skin of the package.

Any SVG viewer or browser shows the result; `resvg` and other SVG renderers convert it to PNG (the
skin asks for the font Courier New: give a monospace font if it is missing).

## 3. Symbols

Each component is drawn with the symbols of the analog skin (`SchematicSymbol`), one for each,
and a box with the pins on none of them. A component with several symbols (the units of a dual
op-amp) is named `U1A`, `U1B`, ... like the units of a KiCad symbol, the box last.

The units of a shared part that are not placed
([`circuits.md`](circuits.md#3-nodes-parts-and-subcircuits) section 3) are not drawn, as in KiCad,
and the others keep their letters: `U1B` if only the second op-amp is placed. A symbol is left out
if one of its pins is not placed, except for the supply pins of an op-amp, which is then drawn
without them. The placed pins on no drawn symbol are in the box (a supply unit placed alone is a
box).

Without symbols given by the part, they are inferred, in this order:

1. **Op-amps** from the KiCad pins: one symbol for each unit whose pins are an input `+`, an input
   `-` and an output, besides the power input pins `V+` and `V-` of the part, in any unit, which are
   drawn on each of them.
2. From the KiCad symbol name and pin names: an **LED** (a name starting with `LED`) or a
   **Schottky diode** (containing `Schottky`) whose pins are `A` and `K`; an **NPN** or **PNP**
   transistor (containing `NPN` / `PNP`) whose pins are `B`, `C` and `E`. A symbol derived from
   another in KiCad (`BC547` from `Q_NPN_CBE`) carries its own name, so it is not recognized.
3. A part simulated as a single **resistor, capacitor, inductor, diode, voltage source or current
   source** (`R`, `C`, `L`, `D`, `V`, `I`) whose two nodes are all its pins: the symbol of the
   element, vertical, its first SPICE node on top (the anode of a diode, the positive terminal of a
   source).

Any other part is a **box** labeled with its reference, its pins named `<pin ID>:<pin name>` (the
pin ID alone if the name is missing, `~` or the ID); output, power output and tri-state pins on the
right, the others on the left. The parts of
`cuprite_wire::basic` get their symbols by these rules.

A part type gives its symbols with `Part::schematic_symbols` (`Some(vec![])` draws it as a box),
an instance with `PartExt::with_schematic_symbols`:

```rust
use cuprite_wire::{basic::DiodeSod123, parts::PartExt, schematic::SchematicSymbol};

let schottky = SchematicSymbol::schottky(DiodeSod123::A, DiodeSod123::K);
c.instantiate_part(DiodeSod123::new("BAT54").with_schematic_symbols([schottky]));
```

The symbols are resistors, capacitors, inductors, crystals, diodes, LEDs, Schottky diodes,
voltage and current sources, NPN and PNP transistors and op-amps (`SchematicSymbol::op_amp`,
`op_amp_with_supplies`); each takes the pin IDs of the part on its terminals. `to_netlist` reports
a pin ID the part does not have (`UnknownPinId`). The terminals of a current source are those of
SPICE: a positive current flows from the positive terminal (on top) through the source to the negative
one, and the symbol has no arrow.

## 4. Supplies and net names

- A net is drawn as a **supply** if it is named by a global label and either the name looks like a
  supply (`+…`, `-…`, `0`, `…GND…`, `VCC…`, `VDD…`, `VSS…`, `VEE…`, `VBAT…`) or a power pin or a
  power flag is on it. Instead of wires, each pin on it gets its own symbol, as power symbols are repeated in a
  KiCad schematic: a ground symbol for `GND`, `0` and `VSS…`, a negative supply for `-…` and
  `VEE…`, a positive supply otherwise, labeled with the net name (also if it has other labels; `supply:GND` on a
  [board](boards.md#1-boards) in the whole circuit). A supply pin drawn on several
  op-amps gets a symbol on each.
- Any other **labeled net** (`NetLabel`) is named by a flag connected to it.
- Nets without a label are drawn as wires without a name.

## 5. Subcircuits

A whole board gets crowded; a subcircuit instance is easier to read alone.
`SchematicOptions::subcircuit` takes the path of the instance (`/preamp/`, `/amp/stage#1/` for a
nested one; the slashes at the ends may be left out, and `/` draws the whole circuit). A path the
circuit does not have is an error (`UnknownSubcircuitError`), which lists the paths it has; an
instance with neither parts nor a connected interface is not among them.

- the drawing has the components inside the instance;
- the nets connected to its interface, or to pins outside, are flags named after the fields of the
  interface (`input`, `vref`, ...), or after the net if it leaves the instance through a global
  label only; a flag is an output if an output, power output or tri-state pin inside drives the net;
- the labels inside are named relative to the instance (`MID` for `/preamp/MID`); supply nets stay
  supply symbols;
- flags that would have the same name get `_2`, `_3`, ...; those of nets leaving the instance are
  named first.

The renderer places the flags around the drawing as the layout goes, not on fixed sides.

## 6. Checking the renderers

`cargo xtask schematic` draws the golden files of the tests (`tests/golden/*_schematic.json`) and
the drawings of [`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend) (the board and each subcircuit) with both renderers
into `target/schematic/`. Both validate the JSON against their schema, and the task fails if a
drawing cannot be made (only a warning for the known error of netlist2svg above). CI runs it on
Linux.
