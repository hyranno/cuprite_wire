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
[`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend)
writes its drawings:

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

Make a skin from the analog skin of the package with `cargo cuprite skin` (`cargo install cargo-cuprite`), and
give it with `--skin` (the default skin draws logic gates):

```sh
SKINS=$(npm root -g)
cargo cuprite skin $SKINS/@johnnycubides/netlist2svg/skin/analog.svg analog.svg
netlist2svg board.json --skin analog.svg -o board.svg
```

The command adds the symbols of MOSFETs (section 3) and turns off the compaction of the layout, on which
netlist2svg fails for some circuits. Make the skin again after updating the renderer.

The drawing is about a tenth higher than with the skin as it is, up to a quarter on a large board, and as
clear. With the skin as it is, a box with pins on both sides, such as a USB connector, can fail with
`Invalid hitboxes for scanline constraint calculation`, and other layouts with `Points must be orthogonal`.

- **netlist2svg** (`@johnnycubides/netlist2svg`) is a maintained fork of netlistsvg with current
  dependencies, and it leaves room for the labels. Use it first.
- **netlistsvg** 1.0.2 reads the same JSON, with a skin made from its own
  (`$SKINS/netlistsvg/lib/analog.svg`). It is
  worth a try if netlist2svg still fails with the skin above
  ([`doc/dev/netlistsvg.md`](dev/netlistsvg.md#4-checking-a-drawing) section 4), but it fails on more
  layouts (`java.lang.ClassCastException`), among them those of the hitboxes, whatever the skin. Its labels
  may be cut at the edge of the drawing. It was last released in 2020, and `npm audit` reports advisories
  of its dependencies (json5, yargs-parser), which concern parsing untrusted input; here the input is the
  JSON cuprite_wire wrote and the skin of the package.

Any SVG viewer or browser shows the result; `resvg` and other SVG renderers convert it to PNG (the
skin asks for the font Courier New: give a monospace font if it is missing).

## 3. Symbols

Each component is drawn with the symbols of the analog skin (`SchematicSymbol`), one for each,
and a box with the pins on none of them. A component with several symbols (the units of a dual
op-amp) is named `U1A`, `U1B`, ... like the units of a KiCad symbol, the box last.

The units of a shared part that are not placed
([`circuits.md`](circuits.md#32-parts-with-several-units) section 3.2) are not drawn, as in KiCad,
and the others keep their letters: `U1B` if only the second op-amp is placed. A symbol is left out
if one of its pins is not placed, except for the supply pins of an op-amp, which is then drawn
without them. The placed pins on no drawn symbol are in the box (a supply unit placed alone is a
box).

Without symbols given by the part, they are inferred, in this order:

1. **Op-amps** from the KiCad pins: one symbol for each unit with one input `+`, one input `-` and one
   output. The power input pins `V+` and `V-` of the part, in any unit, are drawn on each of them. The unit may
   have further pins, for the offset, the compensation or the shutdown, but it is a box if one of them is
   an output or a power pin, or is named like a gain or reference pin of an instrumentation or
   current-sense amplifier (`REF…`, `VREF…`, `RG…`, `R1`, `GAIN…`, `GND…`).
2. From the KiCad symbol name and pin names: an **LED** (a name starting with `LED`) or a
   **Schottky diode** (containing `Schottky`) whose pins are `A` and `K`; an **NPN** or **PNP**
   transistor (containing `NPN` / `PNP`) whose pins are `B`, `C` and `E`.
3. A part simulated as a single **resistor, capacitor, inductor, diode, voltage source or current
   source** (`R`, `C`, `L`, `D`, `V`, `I`) whose two nodes are all its pins: the symbol of the
   element, vertical, its first SPICE node on top (the anode of a diode, the positive terminal of a
   source). Likewise a single **bipolar transistor** (`Q`) with three nodes, if the part tells whether it
   is an NPN or a PNP: with `SpiceElement::with_model_device`, or a `.model` written into the deck.
4. A part with two pins whose KiCad symbol is `R`, `C`, `L`, `D` or `Crystal` of the library `Device` or of
   `cuprite_wire::basic`, or a variant of one (`R_US`, `C_Polarized`, `D_Zener`): that symbol, pad 1 on top
   (left for a crystal), the anode of a diode on top. This is for parts whose simulation does not tell what
   they are, such as those excluded from it or simulated as several elements
   (`PartExt::with_behavioral`). The symbols have no polarity mark for capacitors and no Zener form.

Most part numbers in KiCad's libraries are symbols derived from another (`BC547` from `Q_NPN_CBE`), whose own
names tell nothing. `kicad_part!` reads what they are from the library, and the part gives its symbol:

- a **transistor** with the pins `B`, `C` and `E` whose `Sim.Device` is `NPN` or `PNP`, or whose original
  symbol has one of these in its name;
- a **diode** with the pins `A` and `K` whose `Sim.Device` is `D`, or which is in the library `Diode` (a Zener or
  a unidirectional TVS diode too; not a DIAC). It is a Schottky diode if the keywords, the description or
  the name of the original symbol say `Schottky`, also if it is simulated as a `D` element.

A transistor or diode with more pins (a second collector, a dual transistor) is a box.

### MOSFETs

The skins of the renderers have no symbol of a MOSFET, so MOSFETs are boxes, unless you give the skin made by
`cargo cuprite skin` (section 2), which has them:

```rust
let skin = std::fs::read_to_string("analog.svg")?;
let options = SchematicOptions::new().mosfet_symbols(&skin)?;
std::fs::write("board.json", netlist.to_schematic_with(&options)?.to_string())?;
```

A skin without the symbols is an error (`MissingSkinSymbolsError`). Give the renderer the same file: with a skin
without them, it would draw boxes labeled `q_nmos` or `q_pmos`, without the references of the MOSFETs.

The drain of an N-channel MOSFET and the source of a P-channel one are on top, and the body diode is drawn. These
parts are MOSFETs:

- a part with one pin `G` and all others named `D` or `S`, if `NMOS` or `PMOS` is in the name of its KiCad symbol,
  or if `kicad_part!` finds it in `Sim.Device`, or its polarity in the names, keywords or description of the symbol
  in the library (`2N7002`, `AO3401A`);
- a part with three pins simulated as a single `M` element, the bulk on the source, whose model tells the polarity,
  as for bipolar transistors;
- a part given `SchematicSymbol::nmos` or `pmos`.

The further pads of a terminal (the three source pads of a power MOSFET) are not drawn if they have the same pin name
and are on the same net. If one is on another net or open without a mark, the MOSFET is a box, which shows it.
Junction FETs, depletion-mode and dual MOSFETs, and those with a separate bulk or Kelvin source pin are boxes.

Any other part, such as a crystal with four pins, is a **box** labeled with its reference, its pins named
`<pin ID>:<pin name>` (the pin ID alone if the name is missing, `~` or the ID). The parts of
`cuprite_wire::basic` get their symbols by these rules.

The pins of a box are grouped by their electrical type, in the order of the part within a group:

- on the right, from the top: power outputs, outputs and tri-state pins, bidirectional pins;
- on the left: supplies, inputs, other pins, and grounds and negative supplies. A power input is a ground or
  negative supply by its name (`GND`, `VSS`, `VEE`, `V-`); a passive pin counts as a supply if its name
  looks like one (section 4), as KiCad's symbols make the further pins of a supply passive.

What a pin is connected to does not matter, so a connector keeps the order of its pins. A pin
with a wrong type is on the wrong side: `pin_types` of `kicad_part!` corrects it
([`kicad_part_macro.md`](kicad_part_macro.md)).

A part type gives its symbols with `Part::schematic_symbols` (`Some(vec![])` draws it as a box),
an instance with `PartExt::with_schematic_symbols`:

```rust
use cuprite_wire::{basic::DiodeSod123, parts::PartExt, schematic::SchematicSymbol};

let schottky = SchematicSymbol::schottky(DiodeSod123::A, DiodeSod123::K);
c.instantiate_part(DiodeSod123::new("BAT54").with_schematic_symbols([schottky]));
```

The symbols are resistors, capacitors, inductors, crystals, diodes, LEDs, Schottky diodes,
voltage and current sources, NPN and PNP transistors, MOSFETs (`nmos`, `pmos`) and op-amps (`SchematicSymbol::op_amp`,
`op_amp_with_supplies`); each takes the pin IDs of the part on its terminals. `to_netlist` reports
a pin ID the part does not have (`UnknownPinId`). The terminals of a current source are those of
SPICE: a positive current flows from the positive terminal (on top) through the source to the negative
one, and the symbol has no arrow.

### Marks

- A part that is **not populated** (`PartExt::dnp`) has `DNP` after its reference (`R2 DNP`).
- A pin **left open on purpose** (`CircuitBuilder::no_connect`) has `(NC)` after its name on a box
  (`7:PB1 (NC)`), and a flag `NC` (`NC_2`, ...) on a symbol. The flags of different numbers are not connected.
  A pin on a labeled net has the flag of the label instead, and a mark on a net with
  several pins, which ERC reports, is not drawn.
- Such a pin, and an open pin of the type `no_connect`, **is not drawn** if the part has a symbol and the pin is
  not on it: an op-amp whose offset pins are left open is the symbol alone. A pin that is open without a mark,
  or on a labeled net, is in the box, so that a forgotten one is seen.
- The markup of KiCad in the names of pins and nets is written as plain text: `~{RESET}` as `~RESET`,
  `V_{CCA}` as `VCCA`.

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
instance with neither parts nor a connected interface is not among them. `Netlist::subcircuit_paths`
returns these paths. Drawing each of them leaves out no block that is added to the board later:

```rust
for path in netlist.subcircuit_paths() {
    let drawing = netlist.to_schematic_with(&SchematicOptions::new().subcircuit(&path))?;
    let file = path.trim_matches('/').replace('/', "-");
    std::fs::write(format!("{file}.json"), drawing.to_string())?;
}
```

In the drawing of a subcircuit:

- only the components inside the instance are drawn;
- the nets connected to its interface, or to pins outside, are flags named after the fields of the
  interface (`input`, `vref`, ...), or after the net if it leaves the instance through a global
  label only; a flag is an output if an output, power output or tri-state pin inside drives the net;
- the labels inside are named relative to the instance (`MID` for `/preamp/MID`); supply nets stay
  supply symbols;
- flags that would have the same name get `_2`, `_3`, ...; those of nets leaving the instance are
  named first.

The renderer places the flags around the drawing as the layout goes, not on fixed sides.
