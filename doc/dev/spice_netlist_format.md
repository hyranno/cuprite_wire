# SPICE Netlist Format

This document describes the SPICE netlist that cuprite_wire emits to test circuits with ngspice
(sections 1 to 5), and how ngspice runs it, as observed: its commands, the shared library, its
results and messages (section 6).
The target is ngspice 44.2 (Debian's package, installed in the devcontainer), and the output
follows the shape of KiCad's own SPICE export (`kicad-cli sch export netlist --format spice`) where
it makes sense, so that the two can be compared directly.

> Sources:
>
> 1. Actual output of `kicad-cli sch export netlist --format spice` / `--format spicemodel` from KiCad 9.0.2,
>    and 10.0 where the text says so
> 2. The behavior of the KiCad source code (the Eeschema SPICE exporter), 9.0 and 10.0
> 3. Actual runs of ngspice 44.2 on hand-written decks (the results quoted here were observed in this
>    environment)
> 4. The ngspice manual and source code
>
> See "References" at the end for details.

## 1. Overall structure

A SPICE netlist ("deck") is a line-oriented text file.

```spice
.title my_board                         ; first line: title
.include "models/ad8051.lib"            ; model libraries
.model __D1 D(is=1n)                    ; inline models
.tran 1u 10m                            ; analysis / option directives
V1 /in GND DC 0 SIN( 0 1 1k ) AC 1      ; element lines
R1 /in /out 1k
C1 /out GND 100n
XU1 /out /fb VDD VSS /fb AD8051
.control                                ; optional: ngspice front-end script
...
.endc
.end                                    ; last line
```

KiCad writes the sections in this order:

1. `.title KiCad schematic`
2. `.include "<absolute path>"` for each model library (`Sim.Library`)
3. `.model` lines for built-in models that need one (named `__<ref>`, e.g. `.model __D1 D`)
4. Directives: the text items of the schematic starting with `.` (analyses, `.options`, `.control`
   blocks, ...), verbatim
5. One element line per symbol, in schematic order (not sorted)
6. `.end`

The order of element lines and `.model` lines is insignificant to ngspice;
only the first line (title) and `.end` are positional.

## 2. Lexical rules (ngspice)

| Rule | Detail |
|---|---|
| Title | The **first line is always the title** and is never parsed as a circuit line, whatever it contains. `.title` replaces it. Always emit a title line first. |
| End | `.end` terminates the deck; anything after it is ignored. |
| Comments | A line starting with `*` is a comment. `$` (preceded by whitespace) and `;` start an inline comment. `//` also starts a comment, which matters for net names (see 4). |
| Continuation | A line starting with `+` continues the previous line. |
| Separators | Whitespace, and also `,`. `(` `)` and `=` are significant in many places. |
| Case | **Case-insensitive.** Names are lowercased internally: nodes `/A` and `/a` are the same node (verified). Output vectors are reported in lowercase (`net-_c1-pad1_`). |
| Numbers | Scale suffixes `T G Meg k m u n p f` (case-insensitive; `M` = milli, `Meg` = mega). Trailing letters after a suffix are ignored (`10uF` = `10u`, `1kOhm` = `1k`). |
| Expressions | `{expr}` or `'expr'` with `.param` values; KiCad uses e.g. `R = 'TIME > 300m ? 7 : 8'` for behavioral resistors. |

## 3. Element lines

```
<name> <node1> <node2> ... [<model name>] [<value / params>]
```

The **first letter of the name selects the device type**. Typical letters:

| Letter | Device | Line form (nodes in this order) |
|---|---|---|
| `R` | resistor | `R1 n+ n- 10k` |
| `C` | capacitor | `C1 n+ n- 100n` (optionally `ic=...`) |
| `L` | inductor | `L1 n+ n- 10u` |
| `K` | coupled inductors | `K1 L1 L2 0.99` |
| `V` / `I` | independent source | `V1 n+ n- DC 5 AC 1 SIN( ... )` (current flows from n+ through the source to n-) |
| `E` `F` `G` `H` | controlled sources | `E1 n+ n- nc+ nc- gain` |
| `B` | behavioral source | `B1 n+ n- V = {v(a)*2}` |
| `D` | diode | `D1 anode cathode model` |
| `Q` | BJT | `Q1 C B E [S] model` |
| `M` | MOSFET (incl. VDMOS) | `M1 D G S [B] model` (VDMOS: `D G S`) |
| `J` | JFET | `J1 D G S model` |
| `S` / `W` | switches | `S1 n+ n- nc+ nc- model` |
| `T` | transmission line | `T1 p1+ p1- p2+ p2- z0=50 td=1n` |
| `X` | subcircuit instance | `XU1 node1 node2 ... SUBCKT_NAME [param=val ...]` |
| `A` | XSPICE code model | `A1 [in] [out] model` |

### 3.1 Element naming (KiCad's rule)

KiCad emits the reference as the element name, and **prepends the device letter when the
reference does not already start with it** (case-sensitive check):

| Reference | Device | Element name |
|---|---|---|
| `R1` | R | `R1` |
| `Rload1` | R | `Rload1` |
| `U1` | subcircuit | `XU1` |
| `Q2` | NMOS / VDMOS | `MQ2` |
| `Q9` | subcircuit | `XQ9` |

A mismatch between the letter and the model type is an error in ngspice
(e.g. `Q1 ... model` with a VDMOS model: `incorrect model type`), so the letter must be derived
from the SPICE model of the part, not from its reference designator. Reference uniqueness
then guarantees element-name uniqueness (case-insensitively; avoid references differing only in case).

### 3.2 Pin order

Nodes are written in the **model's pin order**, not in symbol pin number order.
KiCad maps symbol pins to model pins with the `Sim.Pins` field
(e.g. `1=C 2=B 3=E`, `1=K 2=A` for a diode whose symbol pin 1 is the cathode, `2=1 1=2` to swap).
For subcircuits the order is that of the `.subckt` line in the library.
In cuprite_wire, the `nodes` of a `SpiceElement` are the pin IDs of the part in the model's order.

### 3.3 Values and sources

KiCad derives the value either from `Sim.Device`/`Sim.Type`/`Sim.Params`, or, without `Sim.*`
fields, from the reference prefix and the `Value` field (`10k`, `100n`, `DC 5`).
Forms observed in the KiCad 9 output:

| Kind | Example output |
|---|---|
| passive | `R1 /out GND 1k` |
| DC source | `V2 VDD GND DC 10` |
| AC small-signal | `V1 n GND DC 0 AC 1` |
| sine | `V7 n GND DC 0 SIN( 0 1 100Meg 1n 10G )` (`SIN( vo va freq td theta phase )`) |
| pulse | `V4 n GND PULSE( -1 1 2n 30n 2n 50n 100n )` (`v1 v2 td tr tf pw per`) |
| exponential | `V3 n GND EXP( -4 -1 2n 30n 60n 40n )` |
| piecewise linear | `V4 n GND PWL( 0 -1.2 10m -1.2 10.01m -1.6 )` (time/value pairs) |
| noise | `V8 n GND TRNOISE( 100m 500p 0 0 0 0 0 )`, `TRRANDOM( ... )` |
| model reference | `D1 a k 1N4148`, `Q1 c b e Q2N2222` |
| subcircuit with params | `XU1 a b c d e kicad_builtin_opamp POLE=30 GAIN=100k VOFF=10u ROUT=10` |
| behavioral R | `Rload1 a GND R = 'TIME > 350m ? 8 : 89'` |

Note: KiCad converts values from its notation (SI prefixes with `M` for mega, the RKM code) when
it writes the netlist: `4k7` -> `4.7k`, `2R2` -> `2.2`, `1M` -> `1Meg`, `1e3` -> `1k`, `100nF` -> `100n`
(checked with kicad-cli 9). `Sim.Params` values get the prefixes converted (`r=1M` -> `1Meg`) but not
the RKM code (`r=4k7` stays `4k7`, which ngspice reads as 4k). Text it cannot parse is copied as is,
so values like `100uF;16V` appear in its output; ngspice happens to accept them (`;16V` is an inline
comment and the `F` after the suffix is ignored), but cuprite_wire emits clean numeric values.

#### Parameters of a built-in model (`Sim.Params`), and `m`

The parameters of a built-in model of a diode or a transistor are on the element line if ngspice has them
for the element, such as `m` (KiCad 10; its source, read for reference only, `spice_generator.cpp` and
`sim_model_ngspice_data_*.cpp`). Those of the `.model` with the name of such a one have a `_` at the end in
`Sim.Params`: `m=2 m_=0.4` of a diode is `m=2` on its line and `m=0.4`, the grading coefficient of the
junction, in its `.model`.

In ngspice 44.2, `m` in a `.model` never multiplies the current, and has no message: it is a grading
coefficient (diode, `VDMOS`, `NJF`) or ignored (`NMOS` level 1, `NPN`). `m=3` on the line gives three times
the current; `area`, `w`, `l`, `nrd` and `temp` work in the `.model` too, where cuprite_wire writes them.

#### Sources (`Sim.Device` `V` / `I`)

Observed with kicad-cli 10.0.8 by editing the `Sim.*` fields of the sources in a copy of
`demos/simulation/v_i_sources` and exporting it (`kicad-cli sch export netlist --format spice`);
the rules match `SPICE_GENERATOR_SOURCE::ItemLine` and `SIM_MODEL_SOURCE::doSetParamValue` in
`eeschema/sim/sim_model_source.cpp` (read for reference only; KiCad is GPL-3.0).

- Each `Sim.Type` has a fixed list of parameters, followed by `ac` and `ph`:
  `DC` `dc`; `SIN` `dc ampl f td theta phase`; `PULSE` `y1 y2 td tr tf tw per np`;
  `EXP` `y1 y2 td1 tau1 td2 tau2`; `AM` `vo vmo vma fm fc td phasem phasec`;
  `SFFM` `vo va fm mdi fc phasem phasec`; `PWL` `pwl` (a quoted list of time/value pairs).
  An unknown parameter name makes KiCad give up and write `Sim.Params` as is after the nodes
  (`V9 n GND freq=1k`), which ngspice rejects. Names are case-insensitive, `Sim.Type` is not
  (`pulse` is not found). A parameter given twice: the last one wins.
- Setting a parameter fills every empty parameter before it with `0` (with the default of the
  parameter being set when that is a number, which is `0` for all of the above), and the
  parameters after the last one given are left out: `ampl=2 f=1k` gives `SIN( 0 2 1k )`,
  `tau2=3` gives `EXP( 0 0 0 0 0 3 )`, and `ac=1` fills the whole waveform.
- Written: `DC <dc> ` when `dc` is set (for `SIN`, where `dc` is also the offset, whenever any
  parameter is given), then `<FUNC>( <values> ) ` with the values set, then `AC <ac> <ph>` when
  `ac` is set (so `ph=30` alone gives `AC 0 30`). `DC` without `dc` takes the `Value` field
  (`DC 2.345 AC 0 2` for `ph=2`), copied as is when it is not a number (`DC VTRRANDOM`).
  Without parameters a waveform is empty (`SIN( )`), which ngspice cannot read.
- `PULSE` without `per` and `np` (KiCad 10, for ngspice 46, whose default `per` turns one pulse into
  a train): KiCad appends `0 1` (per 0, np 1) after the values set. With fewer than six values set
  they land on the wrong parameters (`y1=3` gives `PULSE( 3 0 1 )`, `td` 1), and a filled `per`
  (`ac=1`) counts as set (`PULSE( 0 1 0 0 0 0 0 0 ) AC 1`). cuprite_wire writes what KiCad means:
  the values up to `tw` and `0 1` whenever neither `per` nor `np` is given.
- ngspice 44.2 reads `0` for `tr`, `tf`, `pw`, `per` of `PULSE` as their defaults (`tstep`,
  `tstop`), and accepts the eighth `np`. `per` 0 with `np` 1 is a single pulse, also in ngspice 46.
  `Waveform::Pulse` therefore refuses 0 and writes an infinite `period` as `0 1`. With an infinite
  `width` it writes `PWL( td y1 td+tr y2 )` instead, as a PWL source keeps its last value in every
  version: `pw` 0 is a default too (`tstop` in 44.2), which may change as that of `per` did.
- Numbers get the SI prefixes converted (`1M` -> `1Meg`) but not the RKM code (`4k7` stays), as for
  other `Sim.Params`; `PWL` values are converted one by one, and `{...}` expressions are kept.
- The noise and random types (`WHITENOISE` -> `TRNOISE( rms dt 0 0 0 0 0 )`, `PINKNOISE`,
  `BURSTNOISE`, `RANDUNIFORM` / `RANDGAUSSIAN` / `RANDEXP` / `RANDPOISSON` -> `TRRANDOM( <n> ... )`)
  are written from named parameters with their own defaults; cuprite_wire does not support them.
  The library's `VAM` / `VSFFM` / `IAM` / `ISFFM` symbols use `Sim.Device SPICE`, not these types.

## 4. Nodes (nets)

- Node names are arbitrary tokens. KiCad uses the net names of the `.net` export
  (see
  [`kicad_netlist_format.md`](kicad_netlist_format.md#61-net-naming-conventions-following-eeschema)
  section 6.1), converted as follows:
  - Eeschema escapes (`{slash}` etc.) are unescaped first.
  - Text markup is then replaced by its text (`NETLIST_EXPORTER_SPICE::ConvertToSpiceMarkup` in
    `eeschema/netlist_exporters/netlist_exporter_spice.cpp` of KiCad 10, read for reference only):
    an overbar `~{CS}` becomes `~CS` ("a different signal than CS"), a subscript `V_{OUT}` or a
    superscript `x^{2}` only its text (`VOUT`, `x2`). Markup nests (`~{A_{1}}` -> `~A1`); one without
    its `}` stays as it is (`~{open`). This applies to every net name, from a label or from a pin
    name: a pin `~{CS}` gives the unnamed net `Net-(U1-~{CS})` and the node `Net-_U1-_CS_`.
    Observed with kicad-cli 10.0 by renaming the label of `demos/simulation/sallen_key` to
    `~{CS}`, `V_{OUT}`, `~{A_{1}}`, `x^{2}`, `~{open` and `~{SYNC}/~{RESET}`
    (nodes `/_CS`, `/VOUT`, `/_A1`, `/x2`, `/_{open`, `/_SYNC/_RESET`). cuprite_wire converts the
    same way (`spice_node_name`); `{` `}` left after it are rejected (below). In cuprite_wire,
    markup comes from labels and pin names, since instance names cannot contain `{`.
  - The characters `% ( ) , [ ] < > ~` and space are replaced by `_`
    (so `Net-(R1-Pad2)` becomes `Net-_R1-Pad2_`, `Net-(U1-+)` becomes `Net-_U1-+_`).
  - A name starting with `//` is rewritten to start with `/root/`, since `//` opens a comment.
  - An unconnected pin with no net name gets `NC-<n>` (n counts from 1). Pins in the `.net` always
    have a net (`unconnected-(R3-Pad2)` for a single pin), and KiCad 9.0.2 writes those as
    `unconnected-_R3-Pad2_` (observed with `tools/compare_kicad_cli_netlist.py --spice`).
- Characters that must not appear in a node name, found by testing ngspice 44.2:
  - `,` — it is a separator (`c,d` is read as two tokens).
  - `=` — it is parsed as a parameter assignment (`x=y` gives `Undefined parameter [y]`).
  - `(` `)` — confuse the parser in many contexts.
  - `{` `}` `'` — expression delimiters: the deck fails to load.
  - `"` — the name is split at it.
  - `;` anywhere — starts an inline comment, the rest of the line is lost.
  - whitespace, a leading `$` (after whitespace it starts a comment), and a leading `//`.
  - Non-ASCII characters are replaced (`/é` becomes `/__`), so different names can be merged.

  A leading `*` or `+` only matters at the start of a line, so `+5V` and `*a` work as nodes.
  `#` `:` `@` `.` `!` `&` `|` `\` `?` and a `$` inside a name also work.
  Hierarchical names with `/` and `-` (`/amp/in`, `Net-_U1-+_`) work as element nodes.
- Characters in the name of an element, found with the name of a resistor (ngspice 44.2):
  - `"` `'` `)` `,` `=` — ngspice stops with an error. `;` starts a comment: the part is left out with a warning.
    `to_spice` rejects these.
  - `$` `%` `&` `(` `*` `+` `-` `<` `>` `[` `]` `^` `` ` `` `|` `~` and non-ASCII characters work, but not for a
    parameter of the element (`@R$1[i]`), which is an error or has no result. They are not rejected.
  - `!` `.` `:` `@` `\` `_` `}` work in both.
- Words that ngspice 44.2 misreads in a node name: with `B1 o 0 V=V(/x/limit)`, `limit` is read as the
  function, as are `gauss`, `agauss`, `unif` and `aunif`. ngspice prints
  `ERROR: Incomplete function limit` and goes on, or stops with a syntax error (or crashes) if more
  parentheses follow, as in `V(/x/limit)*(1+2)`. With `temper`, as in `B1 o 0 V=V(/x/temper)`, it may
  crash (seen in nearly all runs of this line, but not with `V(/x/temper)*2`). It replaces the words in the
  text of the expression (`inp.c`) where `search_identifier` (`inpcom.c`) finds them, delimited by
  operators: `: ! & | \ ? * - + / ^` delimit, but `_ . # $ @` do not. Other names of functions and
  variables (`time`, `hertz`, `max`, `pwl`, `v`, ...) are read correctly. `spice_node_name` adds a `_`,
  the only difference from the names KiCad writes. The test `simulate_misread_names`
  (`src/spice/tests/devices.rs`) runs all of them.
- Because ngspice is case-insensitive, two different net names that differ only in case
  are **silently merged** into one node. `to_spice` reports such a pair as an error
  (`SpiceNodeCollision`).
- Ground: node `0`. ngspice also treats `GND` (any case) as ground; KiCad emits `GND` or `0`
  depending on the power symbol's value. Every circuit needs a ground reference.
- Floating nodes / no DC path to ground: ngspice 44 falls back to gmin/source stepping and
  "transient op", and may report a plausible-looking operating point instead of failing.
  ERC finds unconnected pins and nets that connect only capacitors (`NoDcPath`), but not every
  missing DC path, since the paths inside a model are not known from the netlist; ngspice prints a
  warning for it, which `Simulation::warnings` returns (section 6.8,
  [`design.md`](design.md#12-errors-warnings-and-what-is-not-checked) section 12).

## 5. Models and subcircuits

- `.include "path"` inserts a file verbatim. **Relative paths are resolved against ngspice's
  current working directory, not the deck's directory.** KiCad therefore emits absolute paths.
- The same holds for the files named by parameters of XSPICE code models (such as the state file
  of `d_state`): ngspice 44.2 opens them relative to its working directory, even when
  `sourcepath` is set. cuprite_wire makes them absolute when it copies a `.subckt`
  (`sim_model: inline`, [`doc/spice_part_macro.md`](../spice_part_macro.md)).
- `.lib "path" section` includes one section of a library file.
- `.model NAME TYPE( param=value ... )` defines a device model
  (types: `D NPN PNP NMOS PMOS NJF PJF VDMOS SW CSW R C L` ...; VDMOS takes `NCHAN`/`PCHAN`).
  KiCad emits `.model __<ref> TYPE ...` for parts using a built-in model with parameters
  (e.g. `.model __Q2 VDMOS NCHAN`, `.model __D2 D`), referenced from the element line.
- A subcircuit is defined as

  ```spice
  .subckt NAME port1 port2 ... [param=default ...]
  ...elements, using port names as nodes...
  .ends [NAME]
  ```

  and instantiated with `X<name> node1 node2 ... NAME [param=value ...]`.
  Node names inside a subcircuit are local; node `0` is global.
  `param=value` on the `X` line overrides the default for that instance (also inside a
  subcircuit used by another one); observed with ngspice 44.2 in the default mode and with
  `ngbehavior=ps` and `lt`, which `PartExt::with_spice_params` relies on. To reproduce: a
  `.subckt sub a b params: r=1k` with `R1 a b {r}`, instantiated as `X1 in 0 sub r=2k` next to
  `X2 in2 0 sub`, both driven by 1 V: `op` gives 0.5 mA and 1 mA.
- Which parameters an `X` line sets (ngspice 44.2, the same with `ngbehavior` unset, `ps`, `psa` and
  `lt`; change the deck above to reproduce):
  - A `.param` directly in the body is overridden like one of the `.subckt` line, also if that line
    has none, but not a `.param` of a nested `.subckt`.
  - `m=2` puts two instances in parallel, declared or not. `temp=` and `dtemp=` do nothing.
  - Any other name is ignored **without a message**, or is the fatal error `Mismatch: 0 formal but
    1 actual params` if the subcircuit has no parameters. `to_spice` reports both
    (`UnknownSpiceParam`).
- Names and several definitions (ngspice 44.2, in the deck and in included files):
  - A `.model` and a `.subckt` may have the same name: `X1 a 0 d4148` takes the `.subckt`, and `D1 a 0 d4148` the
    `.model`, also inside that `.subckt`. A `.param` and a `.subckt` of the same name are the fatal error
    `Undefined parameter`.
  - Of several definitions of one name, the first `.model` and `.subckt` count (the latter with `Warning: redefinition
    of .subckt s, ignored`), and the last `.param` and `.func`. `sim_model: inline` copies these.
  - `.if (sel == 1)` ... `.else` ... `.endif` outside the subcircuits chooses a `.model`, but has **no effect** on a
    `.subckt`, `.param` or `.func`: they count as if the lines of the `.if` were not there, whichever branch they are
    in. So a model that is or uses one of these three is an error in every mode (`check_conditions` in
    `crates/kicad_lib/src/binding/library.rs`), and `sim_model: inline` is one for a `.model` too, as the condition is
    not evaluated. As an `.include` has no way around the error, a word that is only a node or the name of something
    else does not count (`spice_lib::uses`).
  - In `R1 a x {x}` the node `x` is not the parameter, but in `R1 a b x` the value is, without braces. A parameter of
    the `.subckt` line or a `.param` in the body hides the global one of the name.
  - The ports of a `.subckt` and the nodes of an `X` line may have parentheses and commas, which separate them like
    spaces: `.subckt s (a b)`, `(a, b)` and `a(1) b` (three ports). A parameter inside the parentheses is a fatal error.
  - An `.include` in the body of a `.subckt` is relative to the file it is in, as others.
  - A file in UTF-16 is the fatal error `UTF-8 syntax error in input deck`.
- The parameters of a `.model` (ngspice 44.2; to reproduce, `M1 d g 0 m` with `V1 d1 0 5`, `R1 d1 d 1` and `V2 g 0 3`,
  or a diode with a current source, and `op`):
  - The last of several values of a parameter counts, also under another name (`Vt0=2 Vto=1`). After the `)` of a
    `VDMOS(...)`, a parameter is ignored without a message, but not after that of an `NMOS(...)`. `=` may have spaces
    around it, and commas may separate the parameters, but a `VDMOS` with commas (`VDMOS(Vto=2.0, Kp=0.2 , Rs=0.1)`)
    makes ngspice **run forever**.
  - An unknown one is ignored with `Warning: Model issue on line 3 :`, the start of the `.model` on the next line,
    and `unrecognized parameter (vtoo) - ignored` on one more for each. The run succeeds.
  - `.model new ako:old ...` is `Unknown model type ako:old - ignored`.
  - In the PSpice mode, `IF(...)` in a `.model` is translated, and `T_MEASURED` becomes `TNOM`: with `ps` in included
    files only, with `psa` in the deck too. Otherwise the first is a fatal error, and the second an unknown parameter.
  - The LTspice mode makes a `D` with any of `Ron`, `Roff`, `Vfwd`, `Vrev`, `Rrev`, `Ilimit`, `Revilimit`, `Epsilon` and
    `Revepsilon` an ideal diode (`.model adi sidiode(...)` in `listing expand`), and the PSpice mode translates
    `VSWITCH` and `ISWITCH`: with `lta` and `psa` in the deck. With `lt` and `ps`, an element of the deck does not find
    such a model of an included file (`can't find model`). In the other modes the diode is a plain one, whose parameters
    are unknown, and the switch is an unknown model type.
  - The last of several values of a parameter on the element line counts too (`X1 a b s r=2k r=3k`).
- `LIMIT(x, lo, hi)` is a function of the PSpice mode only. `B1 o 0 V=limit(V(a),0,1)` with 3 V at `a`
  gives 1 V with `psa`, but 0 V without a message in the default mode and with `lt`, or with `ps`
  (which translates included files only) if the line is in the deck. In a `.param` or `{...}`, the
  default mode reads `limit(nominal, variation)`, which is randomly `nominal + variation` or
  `nominal - variation`, and ignores a third argument; the same line in a deck run with `psa` is a
  fatal error. A `.func limit(x,a,b) {min(max(x,a),b)}`, at the top or in the `.subckt`, works in
  every mode. `uplim`, `IF` and `STP` are errors where they are not known.
- An `F` or `H` source names the `V` element whose current controls it, so it cannot be written
  with the element names of the part alone. `spice::devices::ControlledSource` writes them as the
  subcircuits `cuprite_cccs` / `cuprite_ccvs` (ports `p n cp cn`, `params: gain=1`), holding a
  0 V source `Vsense` from `cp` to `cn` and the `F`/`H` element reading it: the names inside are
  local, and the gain is an instance parameter, so one definition serves every instance.
- `SW` models: a switch is on above `VT + VH` and off below `VT - VH`. The normally closed contact
  of `VoltageSwitchSpdt` swaps the control nodes and negates `VT` with the same `VH`, which turns
  it on exactly when the other contact is off (below `VT - VH`).
- KiCad ships its own generic subcircuits in `/usr/share/kicad/symbols/Simulation_SPICE.sp`
  (e.g. `kicad_builtin_opamp`), referenced by symbols from `Simulation_SPICE.kicad_sym`.
- Vendor models written for PSpice/LTspice may need a compatibility mode
  (`set ngbehavior=ps` / `lt` in `.spiceinit`).

### 5.1 Subcircuit export (`spicemodel`)

`kicad-cli ... --format spicemodel` writes the same items wrapped in a subcircuit
(`.subckt <sheet name>` ... `.ends`) with directives (except the simulation commands) placed inside.
cuprite_wire has no such output.

## 6. Analyses and the control block

Dot analyses (one per line, executed by `run` or in batch mode):

| Directive | Meaning |
|---|---|
| `.op` | DC operating point |
| `.dc V1 0 5 0.1` | DC sweep of a source |
| `.ac dec 10 1 1Meg` | small-signal AC sweep (needs an `AC` magnitude on a source) |
| `.tran tstep tstop [tstart [tmax]] [uic]` | transient |
| `.noise v(out) V1 dec 10 1 1Meg` | small-signal noise (needs an `AC` magnitude on the input source) |
| `.tf`, `.pz`, `.sens`, `.disto` | other analyses |
| `.options ...` | simulator options (`reltol`, `abstol`, `gmin`, `method=gear` ...) |
| `.ic v(node)=val`, `.nodeset` | initial conditions / hints |
| `.meas tran NAME ...` | measurements printed after the analysis |
| `.save`, `.probe` | which vectors to keep (KiCad emits `.save all`, `.probe alli`, `.probe p(R1)` as options) |

For automated tests a `.control` ... `.endc` block (ngspice front-end script) is the most useful,
since it can run analyses in sequence and write machine-readable output:

```spice
.control
set filetype=ascii
set wr_singlescale              $ one shared x column
set wr_vecnames                 $ header line with vector names
set numdgt=15                   $ 16 digits instead of 9
ac dec 10 1 1Meg
meas ac f3db WHEN vdb("/out")=-3
wrdata ac.txt vdb("/out") vp("/out")
tran 1u 1m
meas tran vmax MAX v("/out")
wrdata tran.txt v("/out") i(V1)
op
print all
quit
.endc
```

Without a `.control` block, `ngspice -b` runs the analyses of the dot directives and prints the
`.meas` results. With one, only the commands of the block run
(`Note: Simulation executed from .control section`; ngspice 44.2).

KiCad copies `.control` blocks from schematic text items verbatim; in cuprite_wire, `SpiceDeck`
writes the block after the netlist, from its typed analyses and `SpiceDeck::control` commands.

### 6.1 The shared library (libngspice)

Verified with libngspice 44.2 (`libngspice0`, `ngSpice_Init` and `ngSpice_Command`):

- `source <path>` reads a deck and runs its `.control` block, as `ngspice -b` does. `quit` in the
  block calls the `ControlledExit` callback instead of returning, so a deck for the library has none.
  Unlike `ngspice -b`, it does not run the dot analyses of a deck without a `.control` block;
  `run` after it does, and prints the `.meas` results.
- The library runs in the working directory of the process (`cd` would change it for every thread),
  so relative `wrdata` paths land there. Paths with quotes are taken literally (`"a b/x.txt"`
  fails with `"a b/x.txt": No such file or directory`, which is not an `Error` line), so paths
  with whitespace cannot be written.
- `set ngbehavior=psa` before `source` selects the mode (`Note: Compatibility modes selected: ps a`),
  and `unset ngbehavior` goes back to the default mode for the next deck. `set ngbehavior=` (empty)
  is an error.
- Output arrives line by line in the `SendChar` callback, prefixed with `stdout ` or `stderr `.
- A syntax error in an expression prints `Error: ngspice.dll cannot recover and awaits to be reset or
  detached`, calls `ControlledExit` (status 1) and makes `ngSpice_Command` return 1. Unloading the
  library (`dlclose`) and loading it again prints the banner again and runs the next deck normally.
- `remcirc` and `destroy all` free the circuit and the plots after a run, but the front-end
  variables stay: `option interp` in one run made the next run send interpolated points. The
  library is therefore loaded for each run and unloaded after it, which takes a few milliseconds.
  Unsetting a list of variables instead would miss what `define` and `alias` leave.
- With a `tstart` in `tran`, `SendData` starts at the first point after `tstart`; with
  `option interp`, it sends the interpolated points, the same time many times (and the breakpoints
  asked for print `breakpoint in the past`). Co-simulation rejects both.

### 6.2 Node `gnd` and XSPICE bridges

Verified with ngspice 44.2:

- A node named `gnd` is the ground (node 0) everywhere, also as a port of a subcircuit:
  in `.subckt sub gnd`, elements on `gnd` connect to the ground, not to the node the port is
  connected to. Generated subcircuits name their reference port `ref` instead, and `to_spice`
  reports a port `GND` that is not on the ground (`GndPortNotGrounded`). `set no_auto_gnd` in `.spiceinit`
  makes `gnd` a node like the others, but is not used: a `GND` that is not a port then floats, silently,
  in the models relying on it, and `.global gnd` to connect them takes precedence over the port again.
- ngspice replaces `gnd` in lowercase only, after changing the lines to lowercase except those
  that start like some commands (`inp_read` in `inpcom.c`). In a line `CD in GND 4p`, or one of an
  element whose name starts with `CODEMODEL`, `ECHO` or `LOAD`, `GND` becomes a node `gnd` without
  another connection (`listing e` shows `c.x1.cd s gnd 4p`), and at most `singular matrix: check node gnd`
  is printed. `gnd` in lowercase, a tab after `CD` and a `GND` on a continuation line are read correctly.
  `to_spice` warns (`FloatingGnd`).
- `dac_bridge` ignores a differential output (`[%vd(out ref)]`): its output is relative to the
  ground. cuprite_wire puts unity-gain `E` sources around the bridges instead.
- `dac_bridge` ignores `t_rise` and `t_fall` if `out_low` is above `out_high`: with `out_low=12
  out_high=-12 t_rise=0.2u` the output changes in about 1 ns. `DCosim` has the bridge make the negated
  voltage then, and turns it back with the `E` source after it (`test_simulate_inverted_levels` in
  `src/spice/xspice/tests.rs`).
- `d_cosim` takes `NULL` for a missing port vector; an empty vector `[]` is an error
  (`Array connection must have at least one port`). Its model parameters are `simulation`,
  `sim_args`, `lib_args`, `delay`, `queue_size` and `irreversible`.
- The strings of a `d_cosim` model (`simulation`, `sim_args`, `lib_args`) do not reach it as they
  are written, though they are quoted: uppercase ASCII letters become lowercase; an empty string is
  left out; `%`, `<`, `>`, `~` and `[` are strings of their own (`"a<b"` gives `a`, `<` and `b`);
  `(`, `)` and mostly `=` and `,` only separate (`"(p)"` gives `p`); and `]` ends the array, with a
  warning about the rest. The run succeeds with all of these. A space, `{`, `'`, `a,b` and `a=b`
  with names are errors (`Cannot compute substitute`). The other printable ASCII characters and
  non-ASCII ones arrive. `DCosim` refuses all that do not (`string_problem` in
  `src/spice/xspice.rs`; those that arrive are checked by `test_simulate_arguments`).
- The files of the other code models (`state_file` of `d_state`, `input_file` of `d_source`, `file` of `filesource`
  and `table2d`) are read with their uppercase letters, spaces and all others but `'`, `=` and `{`, which are
  errors.
- A model with `method = Normal` and no inputs is still stepped at every time point, with
  `vtime` set to the time it may advance to.

### 6.3 Callbacks for co-simulation

Verified with libngspice 44.2 (`ngSpice_Init` with `SendData` / `SendInitData`,
`ngSpice_Init_Sync` with `GetVSRCData`, `ngSpice_SetBkpt`):

- A voltage source `V1 a b DC 0 EXTERNAL` takes its value from `GetVSRCData(&value, time, name, ...)`.
  Inside a subcircuit the name has the instance path, in lowercase: `VPA0` in `XU1` is `v.xu1.vpa0`.
  In a transient analysis, its operating point included, the DC value is added to it (`vsrcload.c`).
  `op`, `dc` and `ac` do not call it and take the DC value alone. So the co-simulation writes what a
  pin starts with as the DC value and gives the difference from it. Without `DC`, `op` would call it,
  but then source stepping does not scale the source.
- `SendInitData` comes before the operating point of a `tran`, and the first `SendData` after it: what
  the sources give at time 0 has to be put back in `SendInitData`, or the operating point of a second
  `tran` has the values the first one ended with.
- `GetVSRCData` is called about twice per accepted point (Newton iterations and trial points), but
  never with a time before the last accepted point.
- `SendInitData` is called when a plot starts, with its type (`op1`, `tran1`) and vectors;
  `SendData` is called for every accepted point with the values of all vectors: node voltages
  named by the node in lowercase (`/line` for `/LINE`, `xu1.d` inside `XU1`), branch currents
  (`v.xu1.vpa0#branch`) and, in a transient analysis, the scale `time`. A deck running `op` and then
  `tran` gives two plots.
- `ngSpice_SetBkpt(time)` puts a time point at `time`. It works from inside `SendData`; before a
  circuit is loaded it fails with `Error: no circuit loaded.`. Without a breakpoint, a source
  changed at an accepted point only takes effect from the next one: a step meant for 1 us landed
  about 8 ns late with `tran 10n`, and exactly on time with a breakpoint.
- The callbacks run in the thread that called `ngSpice_Command` (the run is not in the background
  thread unless `bg_run` is used).
- A breakpoint asked for just before the stop time can stop the analysis: the run fails with `Timestep too
  small; time = 1, timestep = 0`. Seen with ngspice 44.2, reproduced by `test_wake_just_before_stop` in
  `src/spice/cosim/tests.rs`.
  - ngspice keeps the breakpoints in a sorted table that starts as `[0, tstop]`. A new one within
    `CKTminBreak` before an existing one takes its place ("very close together - take earlier point"), the
    stop time included. When a breakpoint is passed, it is removed; with only two left, the second moves
    first and the stop time is put back as the second.
  - So one request near the stop time is repaired. But asking for the same time again (every point, as a
    model asking for its next sample at each step does) replaces the stop time a second time, and a later
    breakpoint asked for after that point leaves the table without the stop time and out of order.
  - In the XSPICE build (libngspice) `CKTminBreak` is `10 * delmin`, `delmin` is `1e-11 * tmax`, and `tmax`
    is the step of `tran` or `(tstop - tstart) / 50` if smaller: `1e-13` s for `tran 1m 1`. A build without
    XSPICE has `5e-5 * tmax` instead ([`wasm.md`](wasm.md#1-building-libngspicea)). Adding `1e-4` 10000
    times gives `1 - 9.4e-14`, within it.
  - `.options minbreak` changes it for a `.tran` run with `run` only: for a `tran` command the options are
    copied to a new task without it (`cktntask.c`), and `TRANinit` sets `delmin` whatever the options.
  - The table is handled in `CKTsetBreak` (`cktsetbk.c`), `CKTclrBreak` (`cktclrbk.c`), `DCtran`
    (`dctran.c`) and `TRANinit` (`traninit.c`).
  - The co-simulation leaves out the breakpoints at, after or less than `1e-9 * tstop` before the stop
    time, reading `tstop` from the `tran` commands of the deck (the shared library gives no access to it),
    and `Periodic` computes its runs as `start + n * period`.

### 6.4 Vectors, `wrdata` and `meas`

Verified with ngspice 44.2:

- In front-end commands, quote node names containing `/` or `-`: `v("/out")`, `vdb("Net-_U1-+_")`.
- `\` in a front-end command escapes the next character and is dropped: `echo a\nb` prints `anb`, and
  `wrdata a\b.txt v(1)` writes `ab.txt`. So paths are written with `/` on Windows too
  (`spice_path`), in the commands and, for one way of writing them, in `.include` lines, the library of
  `d_cosim` and the `Sim.Library` field.
- `meas` and `wrdata` work on the **current plot** (the last analysis run).
  Running `op` and then `meas ac ...` fails (`measure limited to tran, dc, sp, or ac analysis`);
  measure right after each analysis, or switch with `setplot`.
- `ac lin 2 100 200` computes 100 Hz only, without a message (`No. of Data Rows : 1`); `ac lin 3` and more
  are right, and so is `noise lin 2`. `Ac::linear` with 2 points writes `ac lin 3` and leaves out the
  frequency in the middle. With the same start and stop, `ac lin` computes one point whatever the number.
- `dc V1 0 1 3`, whose step is larger than the range, computes the start only, without a message.
  `Dc::new` refuses it.
- Branch currents are available only for voltage sources (`i(V1)`, vector `v1#branch`).
  To measure a current elsewhere, insert a 0 V source in series.
- `wrdata` output: a header line (with `wr_vecnames`), then whitespace-separated columns,
  the first being the scale (time/frequency); paths are relative to the working directory.
- `wrdata` writes 9 digits by default, so that the times of a 100 ps edge at 100 ms are all the same.
  `set numdgt=15` gives 16 digits (one before the point), and files about 1.4 times as large. It also
  applies to `print`, not to `meas`.
- With `wr_singlescale`, `wrdata` after `op` writes the first vector of the plot (a node voltage) as
  the scale column, before the requested vectors.
- The header of `wrdata` keeps the case of the expression but drops the quotes (`v("/OUT")` is
  written as `v(/OUT)`), and a complex vector (AC) is written as two columns under the same name.
  `real(v("/OUT")) imag(v("/OUT"))` writes the parts as two named real columns.
- `wrdata` reads its vectors as one expression list: `v(a) -v(b)` is the single vector
  `v(a)-v(b)`. Parenthesize a negated vector: `(-v(b))`.
- `$` in a node name starts a variable in front-end commands even inside quotes
  (`v("/a$b")` fails with `Error: b: no such variable.`), so such a node cannot be probed.
  The ground `0` has no vector (`v(0)`: `Error: no such vector 0`).
- `meas ... WHEN` takes a vector or `vdb(<node>)`, not an expression like `db(v("/out"))`
  (`Error: no such vector as db(v("/out"))`).
- `write` without a file writes `rawspice.raw` in the working directory.
- `vp(<node>)` and `vdb(<node>)` take a node, not a vector: `vp(v("/out"))` fails with
  `Error: bad v() syntax`. `vp()` and `ph()` are wrapped to -π..π (radians unless `set units=degrees`);
  `cph()` is continuous (three RC stages reach -4.7 rad). `group_delay(<vector>)` is `-dφ/dω` in
  seconds; it matches a second-order central difference within 1 % inside the scale (50 points
  per decade), but takes a cruder difference at the ends (it was negative at the last point of
  three RC stages).
- `wrdata` after a `tran` with a `tstart` writes only the points from `tstart` on. With `uic` and no
  initial conditions, the first point of an RC low-pass driven by 1 V DC (10 kΩ and 100 pF,
  `tran 10n 1u uic`) is 1e-4 V at the capacitor, not exactly 0.
- The first point of a `tran` with `uic` is one small time step after time 0, for the callbacks of the
  shared library too: for `tran 10n 1u uic` with an RC low-pass, 1e-10 s with a DC or `SIN` source and
  1e-11 s with a `PULSE` with edges of 1 ns. No point at time 0 is given
  (`test_uic_starts_at_first_point` in `src/spice/cosim/tests.rs`), unlike without `uic`. With a
  `tstart`, the first point is at about the `tstart`, with or without `uic`
  (`tran 10n 1u 0.5u uic`). So the time of the first point does not tell the two apart, and the
  co-simulation reads them from the `tran` command.

### 6.5 Temperature and the operating point

Verified with ngspice 44.2:

- `.temp 125` wins over `.options temp=50` in either order; of two `.temp` lines, the last wins.
  Reproduce with a diode in series with a resistor and `print v(b)` after `op`.
- `.options ramptime=` does not ramp independent sources: in `vsrcload.c` and `isrcload.c` the
  ramp factor (`cm_analog_ramp_factor`) applies only `#ifdef XSPICE_EXP`, which the release builds
  do not define; it is used by a few XSPICE code models. A `V1 a 0 DC 5` with
  `.options ramptime=1m` stays at 5 V from the first point of `tran`, with or without `uic`.
- `optran <noopiter> <gminsteps> <srcsteps> <step> <stop> <ramp>` (front-end command,
  `src/spicelib/analysis/optran.c`) sets how `CKTop` finds an operating point: `0 0 0` skips the
  Newton iteration and the stepping and goes to a transient analysis of `<step>`/`<stop>`, during
  which `CKTsrcFact` rises as `0.5 * (1 - cos(pi * t / ramp))`. ngspice's initialization
  (`frontend/init.c`) sets `optran 1 1 1 100n 10u 0`, so by default the transient operating point
  is the last fallback after source stepping. The operating point is the end of the transient
  analysis: an RC filter (τ = 1 ms) driven by 1 V gave 0.095 V with a stop time of 100 µs. Given in
  a control block, the command applies to the loaded circuit; its step, stop and ramp are static
  variables of the library, which the shared library keeps until it is unloaded.
- TI's TLV6001 macro model (`examples/optran/TLV6001-test.cir` in the ngspice source, with
  `set ngbehavior=ps`) fails the gmin and source stepping: with `optran 1 1 1 0 10u 0` (no
  transient fallback) `op` prints `Error: The operating point could not be simulated
  successfully` and `tran` starts from 3.24 V at the output; with `optran 0 0 0 100n 10u 5u` the
  output is 0.58 V.

### 6.6 Noise

Verified with ngspice 44.2:

- `noise v(<out>[,<ref>]) <source> <dec|oct|lin> <points> <start> <stop>` (front-end command or
  `.noise`) reads its output like a dot directive: the nodes go **unquoted**, `v(/out,/in)`,
  `v(Net-_U1-+_)` and `v(0,/in)` work, while `v("/out")` finds no node and writes a density of 0,
  and `v("/out","/in")` crashes ngspice (`Internal Error: incomplete CKTunsetup()`). A current
  output (`i(V1)`) is a syntax error. The input source needs an AC value; without one ngspice
  prints `Warning: Noise input source v1 has no AC value`, `doAnalyses: ac input not found` and
  `noise simulation(s) aborted`. The AC magnitude does not change `inoise_spectrum`.
- `noise` makes two plots: the density curves (`noise1`: `frequency`, `onoise_spectrum`,
  `inoise_spectrum`, in V/√Hz) and the integrated noise (`noise2`: `onoise_total`, `inoise_total`,
  one value each), which is the current plot after the analysis. The plot names count up with
  each analysis (`noise3`, `noise4`, ...); `setplot previous` goes back to the curves whatever
  their name. One `wrdata` cannot mix vectors of different lengths (`No data written`).
  `onoise_total` is the sum, over the noise sources of every element, of each source integrated
  as a power of the frequency between the points (`Nintegrate` in
  `src/spicelib/analysis/ninteg.c`, called by each device's `*noise.c`); the input total weights
  each source by the inverse squared gain at the point. Reproduce with `V1 in 0 DC 0 AC 1`,
  `R1 in out 1k`, `C1 out 0 1n` and `noise v(out) V1 dec 2 1 1Meg` (`onoise_total` 1.874e-6, below
  the kT/C of 2.035e-6 since the band stops at 1 MHz).
- With a last argument `<pts_per_summary>`, the density curves also have the noise of each element at the
  output, `onoise_r1`, `onoise_rb:r1`, `onoise_q.xu1.q3` for one in a subcircuit, at every
  `<pts_per_summary>`th frequency only, so 1 keeps all of them. Of an element with several
  sources of noise there is one more vector for each (`onoise_r1_thermal`, `onoise_r1_1overf`,
  `onoise_q1_ic`). The squares of the vectors of the elements add up to that of `onoise_spectrum`.
  - Elements without noise (capacitors, ideal sources) have no vector. `wrdata` with the name of a
    vector that does not exist writes no file, so the names must be known first; `wrdata <file> all`
    writes every vector, with the names in the header (and `frequency` twice).
  - The names do not tell a source of noise from an element: `R1` and `R1_thermal` give two
    vectors `onoise_r1_thermal`. The names of the elements are in `listing e`, also those inside
    the models.

### 6.7 Elements and device parameters

Verified with ngspice 44.2:

- A lossless transmission line (`T1 p1 n1 p2 n2 z0=50 td=1n`) does not limit the time step by
  its delay: a `tran` gave the same number of points with `td` of 1 ps and of 10 ns.
- A parameter wins over the value of an `R`, `C` or `L` element: `R1 a 0 10k r=22k` is 22 kΩ, and
  `resistance=`, `c=` and `l=` do the same (`print @r1[resistance]` after `op`).
- A device parameter (`@r1[p]`, `@d1[id]`, `@r.x1.r2[p]` for an element in the subcircuit
  instance `x1`; the element name in any case) is a vector of an analysis only if it is saved
  before it (`save all @r1[p]`; `save` alone keeps only the listed vectors). Without the `save`,
  `wrdata @r1[p]` after a `tran` writes, without a warning, the value the instance holds at the
  end at every point, and `print @r1[p]` after `op` the operating point's value. The `save` stays
  in effect for the analyses after it; an `ac` after it still has its node voltages. An unknown
  parameter (`@r1[foo]`) is `Error: no such vector`. `show r1` lists the parameters of an
  instance after an analysis. In ngspice 44.2 the power of a diode (`@d1[p]`) is `inf` at the
  operating point and in a `tran`, while `@d1[id]` (the current) is right; the power of a
  resistor (`@r1[p]`) and of a bipolar transistor (`@q1[p]`) are right, and those of a capacitor
  and an inductor are the signed power of the stored energy. Reproduce with `V1 in 0 1`,
  `R1 in b 100`, `D1 b 0 dmod`, `.model dmod d`, then `op` and `show d1`.
- The power of a `VDMOS` (`@m1[p]`) is right at DC, but wrong while it switches, and so is its
  current (`@m1[id]`) at the edges. In the deck below, the sum over the terminals of their voltage
  times their current is 42 mW on average and 3.9 W at its peak, while `@m1[p]` is 200 mW and
  14.6 W. In the same circuit, `@q1[p]` of a bipolar transistor is within 1 % of the terminals on
  average (it leaves out the power into the capacitances), and `@d1[id]` of a diode has the
  current of its capacitance: within 0.1 % on average, with single points at an edge 5 % off.

  ```text
  Vdd vdd 0 10
  Vg g0 0 PULSE(0 10 0 10n 10n 490n 1u)
  Rg g0 g 10
  Rl vdd d 10
  Vd d di 0
  Vgs g gi 0
  Vs 0 si 0
  M1 di gi si mmod
  .model mmod VDMOS(Vto=2 Kp=20 Rd=20m Rs=5m Cgdmax=500p Cgdmin=50p Cgs=800p Cjo=300p Is=1p Rb=10m)
  .control
  save all @m1[p]
  tran 1n 10u 0 1n
  wrdata m.txt v(d) v(g) i(vd) i(vgs) @m1[p]
  .endc
  ```
- The current from the first node to the second is `@x[i]` for `B`, `E`, `F`, `G`, `H`, `W`, `C` and `L`, and
  `@i1[current]` for `I`; times the voltage between the nodes it is the power the element takes. For an `I` source with
  a waveform (`I2 0 c PULSE(0 1m 1u 1n 1n 1 2)`), `@i2[c]` is the DC value and `@i2[p]` is 0. A `B` element has no `p`.
- A 0 V source in series with a terminal does not change the waveforms, also with `rshunt`, except
  for a `tran` with `uic`: it starts the capacitances of a device from the `.ic` of its own nodes,
  so those behind the source start from 0 V. With an `.ic` on both nodes the result is the same to
  the last digit. Without `uic`, the operating point gives both nodes the voltage.
- **A switch (`S` with a model `SW`, `W` with `CSW`) is open in `ac`**, and in `noise`, `pz` and `sp`,
  whatever its control, `ON` on its line or a `tran` before it: `acan.c` loads
  the devices with `MODEINITSMSIG` after the operating point, where `swload.c` takes the state from
  `CKTstate1`, which the operating point does not fill. `op` is right. Reproduce with the CLI:
  `Ve e 0 1`, `S1 out 0 e 0 m`, `.model m SW(vt=0.5 ron=50 roff=1e9)`, `Vs s 0 DC 1 AC 1`,
  `R1 s out 50`: `op` gives `v(out)` = 0.5 V and `ac dec 1 10 100` a gain of 1. `dc` and `tf` are
  right. So is an XSPICE switch (`aswitch`), which ngspice makes of a PSpice `VSWITCH` with `Von` and
  `Voff` and of an `ISWITCH` in its PSpice mode.
- `listing e > <file>`, with the circuit loaded, writes the circuit with the subcircuits expanded, the
  included files read and the PSpice switches converted, as `    38 : s.x1.s2 a out c 0 x1:sn`, the title
  first. It lists no definition that is not used, works in the shared library and prints nothing.
  `src/spice/switches.rs` finds the switches in it for the warning of `Simulation::warnings`. A
  `.control` block with only this command and no `quit` leaves the analyses of the dot directives
  running after it in batch mode. ngspice splits the file name at a space.

### 6.8 Errors and warnings

Verified with ngspice 44.2:

- Errors are printed as `Error ...` lines (`Error: unknown subckt: ...`, `Error: measure  half
  when(WHEN) : out of interval`); warnings do not stop the run. `SpiceDeck::run` fails if
  ngspice exits with an error, or prints a line starting with the word `Error` (in any case) or
  ending with `simulation(s) aborted`. A value whose name starts with the word is no error
  (`meas tran error_max ...` prints `error_max = 1.0e+00`), nor is `PPerror: ...`, which is followed
  by an `Error` line.
- Lines that tell why a run failed, as ngspice 44.2 prints them: `doAnalyses: TRAN:  Timestep too
  small; time = ..., timestep = ...: trouble with node "1"` followed by `tran simulation(s)
  aborted`; `Warning: singular matrix:  check node c` (repeated at each stepping);
  `doAnalyses: Too many iterations without convergence` with `op simulation(s) aborted`; and
  `DC solution failed -` before the table of the last node voltages.
- An analysis that does not converge ends with one of two `doAnalyses:` lines, whatever the analysis:
  `doAnalyses: <OP|AC|DC|TRAN>:  Timestep too small; ...` (also for an operating point, whose last
  method is a transient analysis), or `doAnalyses: Too many iterations without convergence` with that
  method disabled (`optran 1 1 1 0 0 0`). `SimulationError::is_convergence` looks for them. Other
  failures have other texts (`doAnalyses: ac input not found`, `doAnalyses: no such device`). The
  warnings before the line (`singular matrix`, `... stepping failed`) do not tell: they also
  precede an operating point that is found. Two voltage sources in parallel give
  `Timestep too small; cause unrecorded.`, like a convergence problem. To reproduce:
  `B1 a 0 V = v(a) > 0.5 ? 0 : 1` with `R1 a 0 1k` and `op`, `ac` or `tran`.
- Of an option in several `.options` lines, the last one wins, so a retry only adds a line.
- Warnings of runs that succeed (exit status 0, with values), which `Simulation::warnings` collects:
  a node without a DC path to ground (`V1 in 0 1`, `C1 in mid 1n`, `C2 mid 0 1n` and `op`; or a
  current source into a capacitor) prints `Warning: singular matrix:  check node mid` several
  times and `Warning: Dynamic gmin stepping failed`, `Warning: True gmin stepping failed`,
  `Warning: source stepping failed`, and then finds an operating point by a transient analysis. A
  second `op` in the same deck may print nothing and give another voltage (0.5 V, then 0 V).
  `.ic v(nosuch)=1` prints `Warning : IC on non-existent node - nosuch, ignored` (with a space
  before the colon) and the line of the deck on the next line (`   Please check line .ic ...`).
- Names of nodes in these messages, which `src/spice/location.rs` looks up, are in lowercase: the node of a net
  (`/mid`), a node in a subcircuit (`xu1.mid`, `xu1.x2.q`), or the current of a voltage source
  (`v2#branch`, in a subcircuit `v.xu1.v5#branch`). A device is named as
  `trouble with <model>-instance <device>` (from the source, `CKTtrouble`; not seen in a run).
- `x^3`, `x**3` and `pow(x,3)` in a `B` source are `|x|^3` in the default mode: with `V1 a 0 -2`,
  `B1 b 0 V=V(a)^3` gives 8. `pwr(V(a),3)` and `V(a)*V(a)*V(a)` give -8.
- Silent in ngspice 44.2: an `ac` without a source with an AC value (every vector is 0), and an
  unknown name in `.options`.

### 6.9 Verilog in `d_cosim`

- Verilog through Verilator (Verilator 5.032): `vlnggen` runs `verilator --Mdir <obj> --prefix Vlng
  --CFLAGS -fpic --cc <sources>`, turns the `VL_IN8(&clk,0,0);` / `VL_OUT8(&q,1,0);` /
  `VL_INOUT...` declarations of `Vlng.h` into lines `VL_DATA(8,clk,0,0)` (no `;`) of `inputs.h`,
  `outputs.h` and `inouts.h` in `<obj>`, builds with `--build --exe verilator_main.cpp
  verilator_shim.cpp` and links `verilator_shim.o verilated.o verilated_threads.o Vlng__ALL.a` with
  `g++ --shared`. The shim numbers the bits of each port from its most significant bit, inouts after
  the outputs, and sets bits with `1 << n` on `int`, so ports wider than 32 bits do not work.
- Verilator changes the names of ports in `Vlng.h`: the second of two `_` in a row, a character other than an ASCII
  letter, digit or `_`, and a digit at the start become `__0` and two hexadecimal digits (`a__b` is
  `a___05Fb`, `a$b` is `a__024b`, `é` is `__0c3__0a9`), and a keyword of C++ gets the prefix `__SYM__`
  (`__SYM__delete`, with the warning `SYMRSVDWORD`, an error without `-Wno-fatal` or `-Wno-SYMRSVDWORD`).
  `read_ports` in `src/spice/xspice/verilator.rs` changes them back.
- Icarus Verilog through `ivlng.so` does not work with Debian trixie's packages: the `ivlng.so` of
  ngspice 44.2 has no dynamic symbols (`d_cosim` reports `undefined symbol: Cosim_setup`), and the
  `iverilog` 12 package has no `libvvp.so`, which the shim loads.

### 6.10 Time steps: `trtol` and `abstol`

Verified with ngspice 44.2:

- `trtol` is 7 by default (`cktntask.c`). If the circuit has an `A` element and `trtol` is above 1, ngspice takes
  1 and prints `Reducing trtol to 1 for xspice 'A' devices` (`cktdojob.c`), for the default and for a value in
  `.options` alike. The front-end variable `xtrtol`, an integer, replaces it (`Override trtol to 20 ...`). To
  reproduce, count the points of an RC filter (1 kΩ, 50 nF, then 1 mH and 1 kΩ) at a pulse of 1 kHz, with
  `tran 10u 5m 0 1m`, with and without an `A` element:

  | | no `A` | with `A` | with `A`, `set xtrtol=20` |
  |---|---|---|---|
  | `trtol=0.5` | 612 | 612 | 612 |
  | default | 347 | 507 | 253 |
  | `trtol=20` | 253 | 507 | 253 |

  The models of a co-simulation in Rust add no `A` element
  ([`doc/cosimulation.md`](../cosimulation.md#5-the-netlist-and-the-run) section 5); `d_cosim` does.
- `trtol` enters only the truncation error (`cktterr.c`), not the convergence of the iteration (`niconv.c`,
  `asrcconv.c`), which takes `abstol` for the currents of voltage sources and inductors, and of `B` sources.
- In a switched converter (48 V to 12 V, 10 A, 100 kHz, `tran 1u 5m 0 1u`), `trtol=20` gave 23107 points instead
  of 25042 and an output of 11.7889 V instead of 11.7887 V; `abstol=1e-6` changed neither.
- In the steady state of an averaged converter of 250 W, a 0 V source in series with 0.1 mΩ and a capacitor of
  100 µF took up to 37 more points with the default `abstol` than with `abstol=1e-6`.
- **`Timestep too small` in a steady state** needs time points that are forced, by the edges of a source connected to
  nothing else or by `ngSpice_SetBkpt`: at a breakpoint ngspice goes back to order 1 and cuts the step to a tenth or
  less (`dctran.c`). This deck stops at 1.0065 ms, and runs without `Vtick`:

  ```spice
  * A MOSFET that is off, at a constant voltage
  Csolar sol 0 1.12m ic=37.6
  Rp sol 0 1meg
  Vs sol d1 0
  Ld d1 di 2.5n
  M1 di g 0 fet
  Rg g 0 10k
  .model fet VDMOS(Vto=3.33 Kp=110 Rd=2.3m Rs=0.3m Rg=1.4 Cgs=5.9n Cgdmax=1.8n Cgdmin=0.041n A=0.15
  + Cjo=8.4n M=0.5 VJ=0.8 Is=5e-11 N=1.05 Rb=3m)
  Vtick tick 0 PULSE(0 1 1m 1n 1n 0.5m 1m)
  Rtick tick 0 1k
  .control
  tran 1m 0.3 0 1m uic
  .endc
  .end
  ```

  Whether a run stops depends on the time of the edges, so compare several: here edges of 0.1, 1, 10, 100 ns and 1 µs
  with periods of 1, 0.83, 0.61, 0.5, 0.29 and 0.13 ms, for 0.1 s. Runs of the 30 that ended, of this deck and of
  a converter of 250 W with its control circuit (about 190 lines, of a user). The others stopped, or took more than
  5 to 6 s (their number in parentheses):

  | options | this deck | converter |
  |---|---|---|
  | default | 18 | 3 |
  | `trtol=20` | 24 (1) | 2 |
  | `method=gear` | 17 | 23 |
  | `abstol=1e-6` | 24 | 26 (4) |
  | `abstol=1e-6 trtol=20` | 29 | 28 (2) |
  | `method=gear abstol=1e-6` | 24 | 30 |
  | default, `Rd d1 di 20` across `Ld` | 30 | |

  The leads of the MOSFETs of the converter have such a resistor already. One of 1 kΩ across its main inductor
  (54 µH) let 9 runs end instead of 3. So what helps depends on the circuit. `abstol=1e-9` did not help this deck (16).
- A switch (`vh=0`) in series with a wire of 0.05 to 0.5 µH, opened by the integral of its own squared current, stops
  with `Timestep too small; ...: trouble with sx-instance sf`, also with the three options. With other values it
  runs and chatters at the threshold: a fuse model carried 98 A until the end instead of opening. With a
  hysteresis, or a resistance that rises within 1 ms, it opened in every run. The test `melting_fuse` has
  the latter.
- A long `PWL` takes time that grows with the square of its length: `VSRCload` and `VSRCaccept` (`vsrcload.c`,
  `vsrcacct.c`) search its points from the first one at each call. The time points are those of a `PULSE` with the same
  edges. A clock of 16 MHz with edges of 2 ns at 6 RC stages, `tran 1u <stop> 0 1u`:

  | stop | time points | `PULSE` | `PWL` |
  |---|---|---|---|
  | 75 us | 37176 | 0.10 s | 0.25 s |
  | 150 us | 74376 | 0.18 s | 0.47 s |
  | 300 us | 148776 | 0.28 s | 1.7 s |
  | 600 us | 297576 | 0.55 s | 5.5 s |

  After its last point a `PWL` costs nothing, so its changes near the start of a long run are cheap.

## 7. Minimal form

```spice
.title rc_lowpass
V1 /in 0 DC 0 AC 1
R1 /in /out 1k
C1 /out 0 1u
.ac dec 10 10 100k
.end
```

## 8. What cuprite_wire writes

See [`doc/spice_netlist_usage.md`](../spice_netlist_usage.md) for the netlist cuprite_wire writes
(section 6), its node names (section 4) and running ngspice (section 5), and
[`verifying.md`](verifying.md) for the comparison with KiCad's export.

## References

| # | Source | Used for | License |
|---|---|---|---|
| 1 | Actual output of KiCad 9.0.2 `kicad-cli sch export netlist --format spice` / `spicemodel` (run on the bundled demos under `demos/simulation`) | Section order, element/node naming, source syntax | The output itself is not reproduced. Examples in this document were written for this project, with value forms reduced to the syntax. |
| 2 | KiCad source `eeschema/netlist_exporters/netlist_exporter_spice.cpp` (9.0 branch) <https://gitlab.com/kicad/code/kicad/-/blob/9.0/eeschema/netlist_exporters/netlist_exporter_spice.cpp> | Output order, net-name character replacement, `//` handling, `NC-<n>` naming | GPL-2.0-or-later |
| 3 | KiCad source `eeschema/sim/spice_generator.cpp` (9.0 branch) <https://gitlab.com/kicad/code/kicad/-/blob/9.0/eeschema/sim/spice_generator.cpp> | Element-name prefixing rule | GPL-2.0-or-later |
| 4 | KiCad 10 source `eeschema/netlist_exporters/netlist_exporter_spice.cpp` and `eeschema/sim/sim_model_source.cpp` <https://gitlab.com/kicad/code/kicad> | Text markup in net names (section 4), lines of sources (section 3.3) | GPL-3.0 |
| 5 | ngspice 44.2 (`libngspice0`), runs of test decks written for this document | Case-insensitivity, forbidden characters, floating-node behavior, `meas`/`wrdata` behavior | The tests and results are this project's own. |
| 6 | ngspice User's Manual <https://ngspice.sourceforge.io/docs/ngspice-html-manual/manual.xhtml> | General syntax, element and analysis forms | Manual of the ngspice project; text is not reproduced |
| 7 | ngspice 44 source <https://sourceforge.net/projects/ngspice/>: `cktsetbk.c`, `cktclrbk.c`, `dctran.c`, `traninit.c`, `cktntask.c`; `vsrcload.c`, `isrcload.c`; `optran.c`, `frontend/init.c`; `ninteg.c`; `acan.c`, `swload.c` | The breakpoint table and the options of a task (section 6.3); external sources and ramps (6.3, 6.5); the operating point (6.5); integrated noise (6.6); switches in `ac` (6.7) | Read for reference only; no code is reproduced |

### License notes

- This document does not reproduce code or text from the sources above; it describes facts
  (the syntax of SPICE and the observable behavior of the tools) independently.
- **Do not copy or port KiCad source code** into the implementation (the GPL would propagate).
- Do not commit reference outputs generated from the KiCad demos or their model libraries
  (the vendor `.lib` files have their own licenses). Create test circuits and expected outputs in this project.
- Vendor SPICE models used in tests must be checked for redistribution terms before being committed.
- Do not commit KiCad library files (symbols, footprints, `Simulation_SPICE.sp`) or excerpts of them;
  `kicad_part!` reads them at compile time (see
  [`doc/kicad_part_macro.md`](../kicad_part_macro.md#6-licenses-of-libraries) section 6).
