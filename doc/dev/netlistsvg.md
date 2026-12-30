# netlistsvg and the Schematic Output

This document is for maintainers of `cuprite_wire::schematic`. It records how netlistsvg reads the
Yosys JSON netlist that `Netlist::to_schematic` writes, how to check a drawing, and why the output
is shaped as it is.

> Sources:
>
> 1. The source of netlistsvg 1.0.2 (`lib/Cell.ts`, `lib/Skin.ts`, `lib/elkGraph.ts`,
>    `lib/analog.svg`, `lib/yosys.schema.json5`), from the npm package
> 2. Actual runs of netlistsvg 1.0.2 and netlist2svg 1.2.1 (`@johnnycubides/netlist2svg`) on the
>    output, rendered to PNG to look at
> 3. The changelog of netlist2svg 1.2.1

## 1. The tools

- [netlistsvg](https://github.com/nturley/netlistsvg) (MIT) draws an SVG from a Yosys JSON
  netlist, laid out by ELK (elkjs). Its last release, 1.0.2, is from 2020 and uses elkjs 0.3;
  `npm audit` reports its json5 (high, no fix) and yargs-parser (moderate).
- [netlist2svg](https://github.com/johnnycubides/netlist2svg) (`@johnnycubides/netlist2svg`, MIT)
  is a maintained fork with current dependencies (elkjs 0.11 in 1.2.1; `npm audit` reports
  moderate issues of glob and minimatch). 1.2.0 added hierarchical netlists (submodules drawn
  inline, enabled by `--config`). It reads the same JSON; the drawings of both are laid out the
  same, and netlist2svg leaves room for the labels, which netlistsvg cuts at the edge.

The output is kept readable by both, so that it does not depend on either. The documentation
([`doc/schematic.md`](../schematic.md)) recommends netlist2svg with a changed skin; both fail on
some layouts, netlistsvg on more of them (section 4). The devcontainer installs both, with the
versions pinned in its Dockerfile (`SCHEMATIC_RENDERERS`), and CI installs the same versions from
there. The input is JSON that cuprite_wire writes and a skin from the package, so the advisories of
the parsers do not apply to untrusted input.

## 2. How netlistsvg reads the netlist

- It draws one module: the one with the attribute `top`, or the first.
- A cell whose `type` is an alias of a skin template is drawn with it; any other cell is a
  *generic* box. The analog skin (`lib/analog.svg`, `skin/analog.svg` in netlist2svg) has these
  templates (alias: ports):

  | Alias | Ports | Labels |
  |---|---|---|
  | `r_h`/`r_v`, `c_h`/`c_v`, `l_h`/`l_v` | `A`, `B` | ref, value |
  | `v`, `i` | `+` (top), `-` | ref, value |
  | `d_h`/`d_v`, `d_sk_h`/`d_sk_v`, `d_led_h`/`d_led_v` | `+` (anode), `-` | ref |
  | `q_npn`, `q_pnp` | `C` (top), `B` (left), `E` (bottom) | ref |
  | `op` | `+`, `-` (left), `OUT` (right), `VCC` (top), `VEE` (bottom) | ref |
  | `xtal` | `A`, `B` | ref |
  | `transformer_1p_1s` | `L1.1`, `L1.2`, `L2.1`, `L2.2` | ref |
  | `vcc` / `vee` / `gnd` | `A` | name |
  | `$_inputExt_` / `$_outputExt_` (module ports) | `Y` / `A` | the port name |

- **The PNP symbol** of both skins has the arrow, which marks the emitter, at the port on top, which it names
  `C`. → `to_schematic` connects the emitter to the port `C` and the collector to `E`, so that the drawing
  is right. Check it when updating a renderer: a skin with the names corrected would turn it around.
- **Port directions.** The ports of a template take their direction from their position: top is an
  input, bottom an output, left and right are *lateral*. If a cell has a port that is not at the
  top or bottom (an op-amp, a transistor's base), the directions of *all* its ports are read from
  `port_directions` instead, and a port without one is **dropped silently** (its wires
  disappear). `port_directions` only allows `input` and `output`. → `to_schematic` writes a
  direction for every port, matching the template (top `input`, bottom `output`).
- **Wires.** For each net (bit), netlistsvg draws edges from the outputs to the inputs, or from the
  outputs through the laterals to the inputs; a net with a single port gets no wire. The layout
  of the analog skin goes down (`org.eclipse.elk.direction="DOWN"`), so the vertical templates
  (`_v`) fit it.
- **Generic boxes.** The analog skin sets `genericsLaterals`: every port of a box is lateral, inputs
  on the left and outputs on the right, in the order of the cell. The box is labeled with the
  cell's **type**, not its `ref` attribute; `value` is not shown. → a box gets the reference as
  its type (references never match an alias).
- **Labels.** A template's `ref` label shows the cell's name (the attribute `ref` is overwritten),
  `value` and `name` show the attributes.
- **Net names.** `netnames` is in the schema but not drawn. A module port is drawn as a flag with
  its name, so the labeled nets are module ports.
- Cell attributes starting with `org.eclipse.elk.` are passed to ELK as layout options
  (`org.eclipse.elk.x` / `y` fix the position).
- The output is deterministic: the same JSON gives the same SVG.

## 3. The shape of the output

The rules the drawing follows (which symbol a part gets, how a box names its pins, which nets are
supplies, how the flags of a subcircuit are named) are in
[`doc/schematic.md`](../schematic.md#3-symbols) sections 3 to 5. This section has how they are
written as cells, and the reasons.

- **Cells.** A component is one cell for each symbol, and a box for the pins on none of them, named
  by the reference, with a letter if there are several.
- **Units that are not placed** have no pins in the KiCad netlist, so they are not drawn. Their
  symbols still count for the letters, so that `U1B` stays the second op-amp. The supplies of an
  op-amp do not keep it from being drawn, as they are often in a unit of their own.
- **Inferred symbols.**
  - The supplies of an op-amp are looked for in the whole part: `OPAMP_DUAL` of the basic library
    and `LM2904` of KiCad have them in a separate unit, a single op-amp in its only unit.
  - Most single op-amps have further pins (`OP07`, `TL071`, `NE5534`), and so do instrumentation and current-sense
    amplifiers, whose `+` and `-` are not the inputs of an op-amp: the output depends on a gain and a
    reference. In the libraries of KiCad 10, the pins for these are what tells them apart: another output, a power
    pin besides `V+` and `V-`, or a name (`REF1`, `Ref`, `Rg`, `R1`, `GND`). A list of the names an op-amp
    may have would be longer (`NULL`, `BAL`, `VOS`, `COMP`, `C/B`, `STRB`, `~{SHDN}`, `~{PD}`, `~{DIS}`, ...). What
    the rule lets through wrongly still shows its further connected pins, in the box. Comparators with a single
    output are drawn as op-amps, as in KiCad.
  - A symbol derived from another (`BC547` from `Q_NPN_CBE`) does not tell what it is by its name, and
    KiCad's netlist and `lib_source` carry the derived name. Only `kicad_part!` sees the library, so it
    generates `Part::schematic_symbols` (`crates/kicad_lib/src/part/schematic.rs`), rather than a new
    field of `KicadPartInfo`, which would break the struct literals of hand-written parts. As the symbols of
    a part come before the inferred ones, it generates none where the inference has an answer, except for a Schottky
    diode simulated as a `D` element, which the inference would draw as a plain diode.
  - The original symbol does not tell a diode (KiCad 10: `1N4148` from `1N4001`, `1N5819` from `SB120`).
    `Sim.Device` is `D` for the plain ones only; the Schottky, Zener and TVS diodes of the library `Diode`
    have none, hence the name of the library. Its DIACs have the pins `A` and `K` too, and are told by
    their keywords. Some Schottky diodes (`PMEG…`, SiC) say so in the description only.
  - The two-terminal elements come from the SPICE information first, which says what such a part is and in
    which order its pins go. The KiCad symbol says it only by its name, so that is used last, for the
    parts the simulation does not describe (excluded ones), and only for the library `Device`, whose
    names are known: with KiCad 10, every symbol there named `R`, `C`, `L`, `D` or `Crystal`, or with one of
    these before a `_`, that has two pins is a drawing of that element (`D_TVS` has no `A` and `K`,
    and stays a box). The library `cuprite_basic` has the same names; without it, a basic part would become a box
    when its simulation is replaced by one of several elements.
- **MOSFETs.** The skins have no symbol for them, so `cargo cuprite skin` adds `q_nmos` and `q_pmos`
  (`crates/cargo_cuprite/src/skin_symbols.svg`, drawn for this project) to the skin of the user.
  - A cell whose type is not in the skin is a box labeled with the type, so with the skin of the package all
    MOSFETs would be named `q_nmos`, without their references, and `to_schematic` cannot know the skin. Hence the
    symbols are drawn only with `SchematicOptions::mosfet_symbols`, which takes the text of the skin and fails
    if it lacks them. A flag would leave the mistake to the documentation, and a warning could not tell the
    right skin from a wrong one.
  - The ports are named by the terminals (`D`, `G`, `S`), and `q_pmos` has the source on top.
  - About 230 of the 600 symbols in `Transistor_FET` (KiCad 10) have several pins `S` or `D`. The symbol has one of
    them; the others are left out only when they are on its net, compared by net and not by bit, as each
    pin on a supply has its own.
  - `kicad_part!` gives the symbol also where the inference has an answer, as the two agree. The description must
    have `MOS`: the junction FETs of the library are `N-Channel FET` with the same pins. The symbol is one of an
    enhancement-mode MOSFET, so depletion-mode ones are boxes.
- The two-terminal symbols are the vertical ones (`_v`), which fit the downward layout.
- The pins of a box have the pin ID, which is what the code uses, and the name, which is what the
  symbol shows.
- **The sides of a box.** Tried on an MCU with 12 pins: with only the outputs on the right, grouping the pins
  on the left hardly helped, as nearly all pins of an IC are there and their wires cross. With the
  bidirectional pins on the right too, most crossings were gone. The groups depend on the type and
  the name of a pin and not on its net, which would tear the pins of a connector apart.
- **`DNP` is in the name of the cell**, not in its value: diodes, transistors, op-amps, crystals and boxes
  do not show the value (section 2). The skins have no way to cross a symbol out or to color it.
- **Pins left open.** The skins have no cross either, and a cell of an unknown type is a large box.
  The name of a pin is shown on a box only, so the pins of symbols get a flag (a module port)
  instead. The names of module ports are keys of a JSON object, hence `NC_2`, `NC_3`.
  The pins on no symbol of a part that has one are left out instead: a box with nothing but open pins
  says less than it takes room, and would rename the op-amp from `U1` to `U1A`. This depends on the nets, so
  it is decided where the cells are made and not in the inference, and holds for symbols given by the part too. If
  no symbol of the part is drawn, its open pins are, as the part would be missing otherwise.
- The symbols are given by the part rather than by options of `kicad_part!`, so that every kind of
  part has them and an instance can replace them like its other information
  ([`design.md`](design.md#1-part-types-and-instance-overrides) section 1); the parts of the basic
  library get theirs by the inference.
- **Supplies.** Each pin on a supply net gets its own bit and its own `vcc` / `vee` / `gnd` cell
  (named `#PWR<n>`, as `#` cannot be in a reference), as KiCad schematics repeat power symbols
  instead of drawing the wires: with wires, the supply nets connect everything and the layout gets
  unreadable.
- The other labeled nets are module ports named after the net.
- **A subcircuit instance drawn alone** has the components whose path starts with its path.
  - An unknown path is an error rather than an empty drawing, which looks like a problem of the
    renderer. The known paths come from the components and from `Net::interface_ports`.
  - A net crossing the boundary is a module port named after the interface value
    (`Net::interface_ports`, recorded when the subcircuit is merged into the circuit around it,
    since the netlist has no other trace of the interface). Without the names, the ports would show
    automatic net names such as `Net-(U1--)`.
  - The direction of such a port comes from the pins inside, as the pin types given to
    `check_subcircuit` are not in the netlist. The wires of an `input` start from the flag. The
    direction only sets the direction of the wires; ELK places the flags of both directions
    anywhere around the drawing (seen with sensor_frontend's subcircuits in both tools).
- Each subcircuit is drawn as its own module rather than as Yosys submodules of one netlist:
  netlistsvg draws a single module, and the hierarchy of netlist2svg 1.2 (submodules drawn
  inline) is specific to it.
- The JSON is written by hand (escaping strings only), to keep the crate free of a JSON
  dependency.

## 4. Checking a drawing

The tests compare the JSON with golden files (`tests/golden/*_schematic.json`); they do not need
Node. `cargo xtask schematic` draws the goldens and the drawings of `examples/sensor_frontend/`
(the board, and `bias`, `preamp` and `filter` alone) with both renderers into
`target/schematic/<name>.<renderer>.svg`, with the skins changed by `cargo cuprite skin`
(`target/schematic/<renderer>_skin.svg`). The renderers validate the JSON against their schema
(`lib/yosys.schema.json5`), so the task catches output they would reject; it cannot catch a
dropped port (section 2), so look at the drawings after changing the output. It finds the skins
from the programs on `PATH`, which are links into their npm packages. CI runs it in the
`schematic` job (Linux only); `cargo xtask all` leaves it out, as it needs Node and the renderers.

Outside the devcontainer, install the renderers where `cargo xtask schematic` finds them, or run
one by hand:

```sh
npm install --prefix /tmp/nsvg @johnnycubides/netlist2svg@1.2.1 netlistsvg@1.0.2
PATH=/tmp/nsvg/node_modules/.bin:$PATH cargo xtask schematic
/tmp/nsvg/node_modules/.bin/netlist2svg tests/golden/basic_parts_schematic.json \
    --skin target/schematic/netlist2svg_skin.svg -o basic_parts.svg
```

**Failures of the layout.** The analog skins set `org.eclipse.elk.layered.compaction.postCompaction.strategy="4"`.
With it, netlist2svg 1.2.1 fails on some boxes with pins on both sides with `java.lang.IllegalStateException:
Invalid hitboxes for scanline constraint calculation` (elkjs). The smallest case found is
`two_sided_box_schematic.json`: two outputs, two inputs on one net, and a flag on each net; with a single
input on that net it is drawn. The strategies 1, 2, 3 and 5 fail as well, `"0"` (none) does not. netlistsvg 1.0.2
fails on it with `java.lang.ClassCastException`, also with `"0"`. The directions of the flags do not matter.
Of 150 random netlists of 3 to 9 symbols and boxes:

| Renderer | Strategy | Drawn | Failed |
|---|---|---|---|
| netlist2svg 1.2.1 | `"4"` | 130 | 19 hitboxes, 1 orthogonal |
| netlist2svg 1.2.1 | `"0"` | 150 | - |
| netlistsvg 1.0.2 | `"4"` or `"0"` | 107 | 43 `ClassCastException` |

The drawings without the compaction were as wide and 9 % higher (median; sensor_frontend 23 %). So
`cargo cuprite skin` ([`doc/schematic.md`](../schematic.md#2-drawing-the-svg) section 2) turns it off
from the start, and `cargo xtask schematic` runs the same command. The pins of boxes stay on both sides, which
removed most crossings (section 3).

netlist2svg 1.2.1 also fails on some layouts with `Error: Points must be orthogonal` (from
`removeDummyEdges` in `built/drawModule.js`, which moves the junction of a net with three or more
ends to the bend point nearest to it, for every edge of the net, though the edges may come from
other sides). It depends on the layout, not on a particular cell: `basic_parts_schematic.json` is
drawn, but the same circuit fails with its op-amps as boxes (`with_schematic_symbols([])`) and its
LED as a plain diode (seen with the compaction). netlistsvg 1.0.2 draws both.

`cargo xtask schematic` reports this error of netlist2svg and the `ClassCastException` of netlistsvg as
warnings, not failures, so that CI does not fail on the bugs of the renderers; one of them must still draw
the netlist, and the error of the hitboxes is a failure. When a warning appears, look for a newer
renderer before working around it.

For netlistsvg, install `netlistsvg@1.0.2` and use `target/schematic/netlistsvg_skin.svg`.

**Looking at a drawing.** The devcontainer has `resvg` to convert an SVG to PNG, for tools that show only
images. Give it a monospace font that is installed, since the skin asks for Courier New, and a
background, since the drawing has none:

```sh
resvg --monospace-family "DejaVu Sans Mono" --background white --zoom 2 \
    target/schematic/basic_parts.netlist2svg.svg basic_parts.png
```

Its warnings about `@media` and selectors concern parts of the style sheet of the skin that it does not
support; the drawing is right without them.
