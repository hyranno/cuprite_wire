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
(`doc/schematic.md`) recommends netlist2svg, and netlistsvg for the layouts netlist2svg 1.2.1
fails on (section 4): netlistsvg has drawn every netlist tried so far. The devcontainer installs
both, with the versions pinned in its Dockerfile (`SCHEMATIC_RENDERERS`), and CI installs the same
versions from there. The input is JSON that cuprite_wire writes and a skin from the package, so
the advisories of the parsers do not apply to untrusted input.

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

- A component is drawn with the symbols of `Part::schematic_symbols` (or
  `PartExt::with_schematic_symbols`), one cell for each, and a box with the pins on none of them.
  A component with one cell names it by its reference, one with several appends `A`, `B`, ... in
  order (the box last), like the units of a KiCad symbol.
- The units of a shared part that are not placed have no pins in the KiCad netlist, so they are not
  drawn: a symbol is left out if one of its pins is not placed, but still counted for the letters,
  so that `U1B` stays the second op-amp. The supplies of an op-amp are the exception: they are often
  in a unit of their own, and only their terminals are left out. The placed pins that are then on
  no symbol form a box (the supply unit alone).
- Without symbols from the part, they are inferred, in this order:
  1. From the KiCad pins, op-amps: one for each unit with an `input` pin `+`, an `input` pin `-`
     and an `output` pin, besides the `power_in` pins `V+` and `V-`, which are drawn on each of
     them (`OPAMP_DUAL` of the basic library and `LM2904` of KiCad have them in a separate unit,
     a single op-amp in its only unit).
  2. From the KiCad symbol name (`lib_source`) and pin names: an LED (a name starting with `LED`)
     or a Schottky diode (with `Schottky`) with pins `A` and `K`, an NPN or PNP transistor (with
     `NPN` / `PNP`) with pins `B`, `C` and `E`. A symbol derived from another (`BC547` from
     `Q_NPN_CBE`) does not tell what it is by its name, so it is not inferred: KiCad's netlist and
     `lib_source` carry the derived name.
  3. A part simulated as a single two-terminal element (`R`, `C`, `L`, `D`, `V`, `I`) whose nodes
     are all its pins gets its symbol, the first SPICE node at the top (the anode of a diode, `+`
     of a source). The SPICE information says what such a part is and in which order its pins
     go, which the KiCad symbol does not say in a form that can be read reliably.
- The two-terminal symbols are the vertical ones (`_v`), which fit the downward layout.
- Any other part is a box. Its pins are named `<pin ID>:<KiCad pin name>` (the pin ID alone if the
  name is missing, `~` or the ID): the pin ID is what the code uses, the name what the symbol
  shows. `Output`, `PowerOut` and `TriState` pins are on the right, the others on the left.
- The symbols are given by the part rather than by options of `kicad_part!`, so that every kind of
  part has them and an instance can replace them like its other information (`doc/dev/design.md`
  section 1); the parts of the basic library get theirs by the inference above.
- A net is a supply if it has a global label and the name looks like a supply (`+…`, `-…`, `0`,
  `…GND…`, `VCC…`, `VDD…`, `VSS…`, `VEE…`, `VBAT…`), or a power pin or power flag is on it. Each pin
  on it gets its own bit and its own `vcc` / `vee` / `gnd` cell (named `#PWR<n>`, as `#` cannot be
  in a reference), as KiCad schematics repeat power symbols instead of drawing the wires: with
  wires, the supply nets connect everything and the layout gets unreadable. A supply pin drawn
  on several cells (the supplies of op-amp units) gets a symbol on each cell.
- The other labeled nets (local, or global without a supply name) are module ports named after
  the net.
- A subcircuit instance drawn alone (`SchematicOptions::subcircuit`) has the components whose path
  starts with its path. An unknown path is an error rather than an empty drawing, which looks like
  a problem of the renderer. The known paths come from the components and from
  `Net::interface_ports`, so an instance with neither parts nor a connected interface is unknown. A net with a pin outside, or connected to the instance's interface, is a
  module port named after the interface value (`Net::interface_ports`, recorded when the
  subcircuit is merged into the circuit around it, since the netlist has no other trace of the
  interface), or after the net if it crosses through a global label only. Without the names,
  the ports would show automatic net names such as `Net-(U1--)`. A port is an `output` if an
  `Output`, `PowerOut` or `TriState` pin inside is on the net, an `input` (whose wires start from
  the flag) otherwise: the pin types given to `check_subcircuit` are not in the netlist. The
  direction only sets the direction of the wires; ELK places the flags of both directions
  anywhere around the drawing (seen with sensor_frontend's subcircuits in both tools). The
  labels inside are named relative to the subcircuit (`MID` for `/a/MID`). Port names are made
  unique with `_2`, `_3`, ..., the interface ports first. Supply nets stay supply symbols.
- Each subcircuit is drawn as its own module rather than as Yosys submodules of one netlist:
  netlistsvg draws a single module, and the hierarchy of netlist2svg 1.2 (submodules drawn
  inline) is specific to it.
- The JSON is written by hand (escaping strings only), to keep the crate free of a JSON
  dependency.

## 4. Checking a drawing

The tests compare the JSON with golden files (`tests/golden/*_schematic.json`); they do not need
Node. `cargo xtask schematic` draws the goldens and the drawings of `examples/sensor_frontend/`
(the board, and `bias`, `preamp` and `filter` alone) with both renderers into
`target/schematic/<name>.<renderer>.svg`. The renderers validate the JSON against their schema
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
    --skin /tmp/nsvg/node_modules/@johnnycubides/netlist2svg/skin/analog.svg -o basic_parts.svg
```

netlist2svg 1.2.1 fails on some layouts with `Error: Points must be orthogonal` (from
`removeDummyEdges` in `built/drawModule.js`, which moves the junction of a net with three or more
ends to the bend point nearest to it, for every edge of the net, though the edges may come from
other sides). It depends on the layout, not on a particular cell: `basic_parts_schematic.json` is
drawn, but the same circuit fails with its op-amps as boxes (`with_schematic_symbols([])`) and its
LED as a plain diode. netlistsvg 1.0.2 draws both.
`cargo xtask schematic` reports this error of netlist2svg as a warning, not a failure, so
that CI does not fail on the renderer's bug; netlistsvg must still draw the netlist. When it
appears, look for a newer netlist2svg before working around it.

For netlistsvg, install `netlistsvg@1.0.2` and use `node_modules/netlistsvg/lib/analog.svg`.
To get a PNG, any SVG renderer does (for example `resvg`, with a monospace font given by
`--monospace-family`, since the skin asks for Courier New).
