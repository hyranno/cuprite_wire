# Generating Parts from KiCad Libraries

`kicad_part!` generates a part type (a struct implementing `Part`) from a KiCad (9 or 10) symbol and
footprint. The libraries are read at compile time, and their contents are written into the
generated code, so programs using the parts do not read the libraries at run time.

```rust
use cuprite_wire::kicad_part;

kicad_part! {
    /// A dual op-amp in SOIC-8.
    pub struct Lm358Soic {
        symbol: "Amplifier_Operational:LM358",
        footprint: "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm",
    }
}

kicad_part! {
    pub struct Resistor0603 {
        symbol: "Device:R",
        footprint: "Resistor_SMD:R_0603_1608Metric",
        value: param,
    }
}

let amp = circuit.instantiate_part(Lm358Soic::new());
let r = circuit.instantiate_part(Resistor0603::new("10k"));
circuit.connect(amp.p1, r.p1);
```

Ready-made parts generated from the MIT-licensed library in `libs/` are in `cuprite_wire::basic`
(section 7); they need no KiCad installation.

## 1. Options

Only `symbol` is required. Options are separated by commas. A key of a `{ ... }` map may be given
once.

| Key | Value | Default |
|---|---|---|
| `symbol` | `"Library:Name"` | |
| `footprint` | `"Library:Name"`, or `none` for simulation-only parts | the symbol's `Footprint` property; an error if it is empty |
| `value` | `"text"`, or `param` to take it as a constructor argument | the symbol's `Value` |
| `ref_prefix` | the reference prefix, e.g. `"RN"`: a letter, then letters, digits and `_`, not ending with a digit | the symbol's `Reference` without the trailing `?` and digits; an error if that is no prefix, such as `#SYM` of a logo. `PartExt::with_ref_prefix` gives one instance another |
| `pins` | `{ "1" => "out_a", ... }`: pin IDs by pin (or extra pad) number | the pin numbers |
| `internal_connections` | `[["4", "ep"], ...]`: groups of pin IDs connected inside the part | stacked pins only |
| `extra_pads` | `["9"]`: footprint pads without a symbol pin, made pins of the part | none |
| `pads` | `{ "SH" => "S1" }`: the pads of pins, by pin number, where the footprint has other numbers than the symbol (section 3) | the pin numbers |
| `footprint_pads` | `["1", "2"]`: the pad numbers of a footprint whose file is not there (section 3) | those in the file |
| `unit_pins` | `{ "1" => "out", ... }`: role names of pins in their unit, by pin number, as in `pins` (section 3) | the pin IDs |
| `pin_types` | `{ "8" => power_out, ... }`: electrical types where those of the symbol are wrong, by pin number, as in `pins` (section 3) | the symbol's types |
| `spice` | `auto`, `none` (`spice()` returns `None`) or `excluded` (excluded from the simulation) | `auto` |
| `sim` | a library model mapped to the pins by hand, replacing the symbol's `Sim.*` fields (section 4) | the `Sim.*` fields |
| `ibis` | an IBIS model replacing the symbol's `Sim.*` fields: `{ library, component, pin, model, diff, driver }` (feature `ibis`, section 4) | the `Sim.*` fields |
| `sim_model` | `include` or `inline` (section 4) | `include` |
| `fields` | `{ "MPN" => "..." }`: fields written to the footprint; not `Sim.*`, which come from the symbol, `sim` or `ibis`, nor `Reference`, `Value` and `Footprint`, which pcbnew ignores (use `value` and `footprint`, and `PartExt::with_ref` for an instance) | none |
| `ratings` | `{ power: 0.1, voltage: 75, current: 0.5, rms_current: 0.2 }`: maximum ratings (W, V, A, A RMS) for the stress check; see [Verifying a Circuit in Tests](verification.md#7-ratings-and-stress) | none |
| `symbol_dir` / `footprint_dir` | library directories, relative to the crate (`CARGO_MANIFEST_DIR`) | `$KICAD10_SYMBOL_DIR`, else `$KICAD9_SYMBOL_DIR` (relative to the crate if relative), else `/usr/share/kicad/symbols` (and `FOOTPRINT` / `footprints`) |
| `sim_library_dir` | base of relative `Sim.Library` / `sim` / `ibis` library paths, relative to the crate | the crate |

A library nickname is the file name: `Library:Name` is the symbol `Name` in
`<symbol dir>/Library.kicad_sym`, and the footprint `<footprint dir>/Library.pretty/Name.kicad_mod`.
Library tables (`sym-lib-table`, `fp-lib-table`) are not read.

Text variables in a fixed value are expanded at compile time as KiCad does: `${NAME}` is the field
`NAME` of the part, ignoring case (the symbol's properties such as `Sim.Params` or `Description`,
the footprint, the `sim` block's `Sim.*` fields and `fields`), and `${SIM.PARAMS}`, `${SIM.NAME}`
and the other simulation fields are empty when the part does not have them. For example, the
value of `Simulation_SPICE:OPAMP` is `${SIM.PARAMS}`, which is empty, written `~` to the netlist.
Variables KiCad resolves from the schematic (`${REFERENCE}`, `${UNIT}`, sheet and project
variables) and unknown ones are left as they are. The `libsource` and `footprint`
written to the netlist are these `Library:Name` identifiers, so pcbnew needs a footprint library
with the same nickname.

## 2. The generated type

- `pub struct Name;` with `const fn new()` and `Default`, or `pub struct Name { value }` with
  `fn new(value: impl Into<String>)` for `value: param`. It derives `Debug`, `Clone`, `PartialEq` and `Eq`.
  When the simulation writes the value (section 4), `new` panics if it is not a number.
- `Name::PINS`: the pin IDs. Each pin renamed with `pins` also gets a constant (`out_a` -> `Name::OUT_A`),
  so the given IDs must differ in more than case (`out` and `OUT` are an error) and must not make the
  name of another constant of the type (`pins`; `library`, `component` and `ibis_pin` for an IBIS part).
- `Name::PARAM_VOS`: a constant for each parameter `vos` of the part's subcircuit model
  ([`spice_part_macro.md`](spice_part_macro.md#1-options) section 1).
- The documentation of the type gets the symbol, the footprint, the symbol's description and
  datasheet, and a table of the pins (ID, pad, name, electrical type, unit, and the role in the
  unit for a multi-unit symbol), shown by rust-analyzer.
- `impl Part`: the reference prefix, the pins, the value, the internal connections, `kicad()`
  (footprint, pin numbers / names / types / units, the `units` of the symbol (section 3),
  `lib_source`, `fields`, the `in_bom` / `on_board`
  flags, and the `Datasheet` / `Description` fields of the symbol, written to the netlist and
  shown in the BOM), `spice()` (section 4), and for a multi-unit symbol `unit_pins()` (section 3).
- **Net ties** (`Device:NetTie_2`, ...) are ordinary parts with two passive pins, in ERC as in
  KiCad's: the two nets keep their names and are not merged. What makes a net tie is the
  footprint: KiCad's `NetTie:NetTie-2_*` footprints have `(net_tie_pad_groups "1, 2")`, with which
  pcbnew's DRC accepts the copper joining the two nets. The symbol has no footprint, so give one of
  those (`footprint: "NetTie:NetTie-2_SMD_Pad0.5mm"`). The symbol is `in_bom no`, so the part is
  already left out of the BOM without `exclude_from_bom()`. Where the flag of a symbol is not wanted, clear it
  on the instance with `with_in_bom(true)` or `with_on_board(true)`.

### 2.1 Variants of a part

Parts that differ only in the footprint or in fields do not need a declaration each. Declare the part
once, and override the rest per instance with `PartExt`
([`circuits.md`](circuits.md#21-overriding-an-instance) section 2.1), in a function if it is used
often:

```rust
/// The 10k resistor of the board, with its order number.
fn r_10k() -> impl Part<Pins = Resistor0603Nodes> {
    Resistor0603::new("10k").with_field("MPN", "RC0603FR-0710KL")
}
```

`Resistor0603Nodes` is the struct with the fields of the pins (section 3). With `impl Part` alone, the pins of the
instance are only indexed by their IDs.

**`with_footprint` is not checked against the footprint when compiling.** The macro reads the
footprint given in the declaration, and a pin without a pad, or a pad without a pin, is a compile
error (section 3). A footprint given with `with_footprint` is never read, neither when compiling nor
by `to_kicad`: a name that does not exist, or a pad that is missing, is not an error there, and an
exposed pad that the part does not have is left unconnected. `cargo cuprite check-footprints` finds
all three in the netlist ([`pcbnew.md`](pcbnew.md#2-checking-the-footprints) section 2): run it
in CI. Use `with_footprint` only between footprints with the same pads (0603 and 0805 of a resistor),
and declare another part for a package with other pads. The ratings (`ratings`) stay those of the
declaration too; change them with `with_ratings`.

## 3. Pins and pads

- **Pin IDs are the pin numbers** (`"1"`, `"A3"`), so one pin ID is one pad, as for hand-written
  parts. Pin names are not used as IDs: they are often `~`, `+`, `-`, or shared by several pins.
  Use `pins` to give readable IDs.
- **The instantiated part has a field for each pin** ([`circuits.md`](circuits.md#3-nodes-parts-and-subcircuits)
  section 3): `u.out_a`, `u.p1` for the pin ID `1`. The macro generates the struct `<name>Nodes` for them, and
  `<name>Unit<n>Nodes` for the units, with the visibility of the part. The documentation of a field has the
  pad, the name of the pin in the symbol and its type. A pin ID that cannot be a field (`IN+`) has none, and
  two pins with the same one (`2` and another pin given the ID `p2`) are a compile error: give
  one of them another ID with `pins`.
- Every unit of the symbol is part of the one generated part (the netlist has one component).
  The part lists the units (`KicadPartInfo::units`: the letters `A`, `B`, ..., or the unit's
  `unit_name`) and the unit of each pin, which give the automatic net names KiCad's references
  of the units (`Net-(U1B-OUT)`) and a UUID per unit
  ([`kicad_netlist_usage.md`](kicad_netlist_usage.md)). Pins of unit 0 are shared by all units. A
  pin number defined in several units with the same name and type is one pin (e.g. a supply pin
  repeated in each unit). Only body style 1 is read (De Morgan styles repeat the pins).
- **Roles in units** (`Part::unit_pins`): the pins of a unit are named by their role, so that
  `u.unit2.out`, or `u.unit(2)["out"]`, is the output of the second comparator. A unit
  whose pins are all at positions of pins of an earlier unit (the gates of `74xx:74LS00`, whose
  pins have no names; the amplifiers of `Amplifier_Operational:ADA4084-4xCP`, whose unit 1 also has
  no-connect pins) takes the roles of those pins; any other unit (the power unit, or the first unit
  of another kind) has roles of its own. A role is the name given by `unit_pins`, keyed by pin
  number as `pins` is, else the pin ID (`pins` included, so `u.unit2.out_a` would be unit 2's
  output: name the roles to avoid that). Name only pins of units with their own roles; a role must
  be unique in its unit and differ from the pin IDs of the pins in no unit, which every unit has
  under their pin IDs.

  ```rust
  kicad_part! {
      pub struct Lm339 {
          symbol: "Comparator:LM339",
          footprint: "Package_SO:SOIC-14_3.9x8.7mm_P1.27mm",
          spice: none,
          unit_pins: { "2" => "out", "4" => "in_n", "5" => "in_p" },
      }
  }
  let u = circuit.instantiate_part(Lm339);
  circuit.connect(u.unit3.out, pull_up.p1); // pin 13
  ```

  To place the units in different subcircuits, as on the sheets of a KiCad schematic, use
  `CircuitBuilder::shared_part` and `place_unit`
  ([`circuits.md`](circuits.md#32-parts-with-several-units) section 3.2).
- **Electrical types** come from the symbol. Some symbols have wrong ones, or `unspecified` for most
  pins, so that [ERC](erc.md#2-pin-types) warns about each connection and cannot check the supplies.
  `pin_types` replaces the types of the pins it lists, without a copy of the symbol:

  ```rust
  kicad_part! {
      pub struct Mcu {
          symbol: "MyLib:MCU",
          pin_types: { "1" => power_in, "8" => power_out, "31" => power_in },
      }
  }
  ```

  The types are those of KiCad (`input`, `output`, `power_in`, ...). The part has them for ERC and in the
  netlist (`pintype`), and its generated documentation lists the pins with the type in the symbol. A pin
  that the part does not have, and a type that the pin already has (as after the symbol is fixed), are
  errors. The pins of a stacked pin notation or at the same position are given a type one by one. Which
  hidden pins are connected to a global net (below) still depends on the types in the symbol.
- **Duplicate pins**: KiCad 10 allows several pins with the same number but different names or
  types (e.g. `Diode:BAT54SDW`, whose pad 6 is K of unit 1 and A of unit 2, or `74xx_IEEE:74278`,
  whose pad 6 is the outputs Y4 and ~{P1}). Each of them is a pin of the part, and they are
  connected inside the part. They are ordered as KiCad picks the first of them: by unit, then by
  position in the unit (left to right, then top to bottom), then in file order. The first keeps
  the pad number as its ID (`"6"`), the others get `#2`, `#3`, ... appended (`"6#2"`); in `pins`,
  the pad number renames the first and `"6#2"` the second. Connect the one you like: they are
  the same node. The netlist has one node for the pad, with the first pin's name and type, as
  KiCad writes it, and the model (`Sim.Pins` gives pin numbers) connects the first.
  KiCad itself does not connect such pins, and reports them on different nets in ERC; ERC here
  sees them as pins connected inside the part ([`erc.md`](erc.md#3-rules) section 3), so it does not
  report two outputs among them as conflicting, as KiCad does when they are wired together.
- **Stacked pins** (several pins at the same position of a unit) are connected inside the part,
  as KiCad connects them in a schematic.
- A pin number in **KiCad 10's stacked pin notation** (`[2,13]`, `[1-4]`, `[A1-A3,B2]`) stands for
  several pads: the part gets a pin for each pad (pin IDs `"2"`, `"13"`), in the order of the
  notation, connected inside the part, and the netlist has a node for each of them, as KiCad 10
  writes it. An invalid notation (such as `[1-` or `[A1-B2]`) is an error, where KiCad keeps it as
  one pad number and warns in ERC.
- Symbols derived with `extends` take the pins of their base symbol and its properties overridden
  by their own. An empty `Datasheet` or `Description` of the derived symbol does not override. KiCad
  treats every empty field so, but here an empty `Footprint` stays empty, and is an error unless
  `footprint` is given: the derived symbol may be another package than its base.
- Every pin number must be a pad of the footprint. **Footprint pads without a symbol pin** (exposed
  pads, shields) are an error unless listed in `extra_pads`: an exposed pad that is forgotten is
  left unconnected. A listed pad becomes a pin (ID: its number, or the name given with `pins`) of
  electrical type `passive` (or that given with `pin_types`), which can be connected with
  `internal_connections` (e.g. to the GND pin) or in the circuit. The netlist then has a pad that is
  not a pin of the symbol, which a KiCad schematic cannot produce; pcbnew imports it and connects
  the pad (checked with `tools/check_netlist_import.py tests/golden/kicad_libraries_ep.net`). Pads
  without a number (paste apertures, holes) are ignored.
- **A footprint with other pad numbers than the symbol**, such as one made for an older library or a
  transistor in a package with another pin order, needs no copy of the symbol: `pads` gives the pins their pads.

  ```rust
  kicad_part! {
      pub struct UsbC {
          symbol: "Connector:USB_C_Receptacle_USB2.0_16P",   // the shield is the pin SH
          footprint: "MyLib:USB_C_Receptacle",               // and the pad S1
          pads: { "SH" => "S1" },
      }
  }
  ```

  The pins keep their IDs, and the other options and the model (`Sim.Pins`) still take the numbers of the
  symbol. Only the netlist has the pads (also in automatic net names), and the generated documentation lists the
  pins with their numbers in the symbol. Pins may be swapped (`{ "1" => "2", "2" => "1" }`). A pin or a pad that
  does not exist, two pins on one pad, and a pin whose pad has its number anyway are errors. The pads of a stacked
  pin notation are given one by one; duplicate pins (above) stay on one pad. A KiCad schematic has no such option:
  its netlist for the same symbol has the numbers of the symbol, so a comparison with it reports these pins.
- **Hidden `power_in` pins** (in older and third-party libraries; the KiCad 10 libraries have
  none) are connected to the global net named after the pin, as KiCad connects them: the part
  returns them from `Part::global_labels`, and each instance puts `NetLabel::global(<pin name>)`
  on them. What is connected to such a pin joins that net. ERC treats them as other `power_in`
  pins (the net needs a `power_out` pin or `power_flag`). A hidden `power_in` pin without a name,
  or whose name cannot be a [net label](circuits.md#5-net-names), is an error. The generated
  documentation lists them.
- **Symbols without pins** (`Mechanical:MountingHole`, fiducials, logos) make parts without pins. They are in
  the netlist, so that the import places them, and are excluded from the simulation. The pads are checked as
  for other symbols: a footprint with a numbered pad (`MountingHole:MountingHole_3.2mm_M3_Pad`) needs the
  symbol with a pin (`Mechanical:MountingHole_Pad`), or the pad in `extra_pads`.
- **Footprints that cannot be in the repository**, such as those of a vendor that may not be redistributed:
  name the footprint and list the numbers of its pads, and its file is not needed to compile.

  ```rust
  kicad_part! {
      pub struct NfcConnector {
          symbol: "Connector_Generic:Conn_01x02",
          footprint: "Vendor:NFC_CONNECTOR",
          footprint_pads: ["1", "2", "MP"],
          extra_pads: ["MP"],
      }
  }
  ```

  The symbol and `extra_pads` are checked against the list. Where the file is there, as on the machine of
  someone who has it, a list that differs from its pads is a compile error. Elsewhere nothing tells a wrong list
  or a misspelled name: run `cargo cuprite check-footprints`
  ([`pcbnew.md`](pcbnew.md#2-checking-the-footprints) section 2) where the footprint is.
- Not supported (compile error): power symbols (`power:GND`; use `NetLabel::global`).

## 4. Simulation (`spice()`)

With `spice: auto`, the SPICE description is derived from the symbol, following KiCad (9 and 10 derive
the same elements):

| Symbol | Element |
|---|---|
| `exclude_from_sim` or `Sim.Enable` `0`, or no pins and no `Sim.Device` | `SpicePartInfo::Excluded` |
| no `Sim.*` fields, reference `R`, `C` or `L`, two pins | inferred: the value (`value` must be a number, or `param`) |
| no `Sim.*` fields, other references | no model: `spice()` returns `None` |
| `Sim.Device` `R` `C` `L` | the value, or `Sim.Params` `r=` / `c=` / `l=` |
| `Sim.Device` `V` `I` with `Sim.Type` `DC` (or none) | `DC <value>`, or `Sim.Params` `dc=`; `AC <ac> <ph>` with `ac=` / `ph=` |
| `Sim.Device` `V` `I` with `Sim.Type` `SIN` `PULSE` `EXP` `AM` `SFFM` `PWL` | the waveform of `Sim.Params` (`SIN( 0 1 1k )`), as KiCad writes it (see below) |
| `Sim.Device` `D`, `NPN` `PNP` (Gummel-Poon), `NMOS` `PMOS` (`VDMOS`, `MOS1`), `NJFET` `PJFET` (Shichman-Hodges) | a built-in model `.model __<TypeName>_<hash> <type> <Sim.Params>`, or the `.model` `Sim.Name` of `Sim.Library`. `m`, the number of parallel devices, is written on the element line; `m_` is the `m` of the `.model`, as in KiCad |
| `Sim.Device` `SUBCKT` with `Sim.Library` and `Sim.Name` | `X` element with the `.subckt` and `Sim.Params` as parameters |
| `Sim.Device` `IBIS` (KiCad 10) | the driver or receiver of a pin of an IBIS file (feature `ibis`; section 4.2) |

- Sources take the `Sim.Params` of KiCad's source symbols (`Simulation_SPICE:VSIN`, `VPULSE`, ...),
  in this order, each followed by `ac` and `ph`:

  | `Sim.Type` | `Sim.Params` | Written |
  |---|---|---|
  | `SIN` | `dc ampl f td theta phase` | `DC <dc> SIN( ... )` (`dc` is also the offset) |
  | `PULSE` | `y1 y2 td tr tf tw per np` | `PULSE( ... )` |
  | `EXP` | `y1 y2 td1 tau1 td2 tau2` | `EXP( ... )` |
  | `AM` | `vo vmo vma fm fc td phasem phasec` | `AM( ... )` |
  | `SFFM` | `vo va fm mdi fc phasem phasec` | `SFFM( ... )` |
  | `PWL` | `pwl="t1 v1 t2 v2 ..."` | `PWL( ... )` |

  As in KiCad, the parameters before the last one given are written as `0` (which ngspice reads as
  its default for times such as `tr` and `per`), and the ones after it are left out; `ac=1` writes
  every parameter of the waveform. A `PULSE` without `per` and `np` is a single pulse
  (`per` 0 and `np` 1), as KiCad means it
  ([`doc/dev/spice_netlist_format.md`](dev/spice_netlist_format.md#33-values-and-sources)
  section 3.3). The noise and random sources (`WHITENOISE`, `RANDUNIFORM`, ...) are not supported.
- Values (the `Value`, and `Sim.Params` `r=` / `c=` / `l=` and the numbers of sources) are numbers in
  KiCad's notation, converted to SPICE's as KiCad does: SI prefixes with `M` for mega (`1M` -> `1Meg`;
  SPICE reads `M` as milli), the RKM code (`4k7` -> `4.7k`, `2R2` -> `2.2`), and an optional unit
  (`100nF`, `1kΩ`). Other text is an error (at compile time, or in `new` for `value: param`). The
  parameters of built-in models are converted when they are such numbers, and written as is otherwise
  (expressions); the parameters of subcircuits are written as is.
- The device letter comes from the model (`Q` for `NPN`, `M` for `NMOS`, `X` for `SUBCKT`), and the
  element name gets it prepended when the reference does not start with it (`XU1`, `MQ2`), as in KiCad.
- Nodes follow the model's pin order (D: A K, Q: C B E, M: D G S [B], J: D G S, two-terminal: + -,
  a subcircuit: its `.subckt` line), mapped from the symbol pins by `Sim.Pins` (`1=K 2=A`), or in pin
  order without it. Symbol pins not in `Sim.Pins` (and extra pads) are declared unused.
  A pin in stacked pin notation is one pin of the model (`Sim.Pins` `[4,6]=vee`), connected
  through its first pad; its other pads, connected inside the part, are unused. (KiCad 10.0.8's
  SPICE export leaves such a pin unconnected, `NC-<ref>-<n>`.)
- `Sim.Library` paths: `${KICAD<n>_SYMBOL_DIR}` of any version (`${KICAD9_SYMBOL_DIR}`,
  `${KICAD10_SYMBOL_DIR}`) is the symbol directory used, `${KIPRJMOD}` (KiCad's project directory) is
  `sim_library_dir`, other `${VAR}` are environment variables, and relative paths are relative to
  `sim_library_dir`. The library is read (with the files it `.include`s) to find the model and to
  check the pin mapping against the `.subckt` ports and the model type against `Sim.Device`.
- `sim_model: include` (default) writes `.include "<absolute path>"` in the deck.
  `sim_model: inline` copies the definition, and the top-level definitions it refers to by name,
  into the generated code, so the deck does not depend on the library file. It is an error for a `.model` in an
  `.if` of the library, one that two of its files define differently, and a `.subckt` with an `.include` in its
  body, as the copy might not be what ngspice reads from the library. **Check the license of
  the model library before inlining it** (section 6): vendor models often restrict redistribution.
- A model that is, or uses, a `.subckt`, `.param` or `.func` in an `.if` of the library is an error in every mode, as
  ngspice applies the condition only to a `.model`: move the definition out of the `.if` in a copy of the library.
- Anything else (other `Sim.Device` / `Sim.Type`, `Sim.Params` with expressions, XSPICE
  code models as `Sim.Device`) is a compile error. Choose `spice: none` (not simulated) or
  `spice: excluded` explicitly. To simulate such a part anyway, give its SPICE description by
  hand to an instance with `PartExt::with_spice`, or as SPICE lines with `PartExt::with_behavioral`
  ([`circuits.md`](circuits.md#21-overriding-an-instance) section 2.1). A
  `.subckt` built from XSPICE code models is a `SUBCKT` like any other; files its code models read
  are handled as in [`spice_part_macro.md`](spice_part_macro.md#5-xspice-code-models) section 5.
- Built-in models are named after the generated type and the hash of the model
  (`__Diode_af63f94c86021dd3`, so that types of the same name in different modules never share a
  name with different parameters), while KiCad names them after the reference (`__D1`); the
  definitions are the same.
- The library model is checked as described in
  [`spice_part_macro.md`](spice_part_macro.md#3-checks-and-errors) section 3 (except that pins
  missing from `Sim.Pins` are unused, as in KiCad), and its dialect is detected: models written for
  PSpice or LTspice run in ngspice's compatibility mode
  ([`spice_part_macro.md`](spice_part_macro.md#4-dialects-and-ngspices-compatibility-modes)
  section 4).

### 4.1 The `sim` block

When the symbol has no (or wrong) `Sim.*` fields, e.g. a vendor's symbol,
give the model and the mapping in the macro. The keys are those of `Sim.*`, with the pins mapped
by number to the `.subckt` ports, as in `Sim.Pins`:

```rust
kicad_part! {
    pub struct Vsup {
        symbol: "test:VSUP",
        sim: {
            library: "models/vsup01.lib",
            name: "VSUP01",
            pins: { "1" => "CTR", "2" => "CTS", "3" => "GND", "4" => "VDD", "5" => "SENSE", "6" => "RESET_B" },
            // unused: ["7"], ignored: ["8"], params: { "VTH" => "0.6" }, dialect: pspice,
        },
    }
}
```

`name` may also be a `.model` (of type `D`, `NPN`/`PNP`, `NMOS`/`PMOS`/`VDMOS` or `NJF`/`PJF`).
Its ports are then the terminals of the device, in the order of the element line: `A K` for a
diode, `C B E` for a bipolar transistor, `D G S` for a MOSFET (`D G S B` with a bulk pin; a `VDMOS`
has none), `D G S` for a JFET:

```rust
kicad_part! {
    pub struct LoadFet {
        symbol: "Transistor_FET:IRF540N",
        sim: {
            library: "models/load_fet.lib",   // .model LOADFET VDMOS(Vto=3.2 Kp=20 Cjo=1.1n Is=2p ...)
            name: "LOADFET",
            pins: { "1" => "G", "2" => "D", "3" => "S" },
        },
    }
}
```

For a `VDMOS`, give the capacitances and the body diode in the model: see
[`spice_part_macro.md`](spice_part_macro.md#2-mapping-pins-to-ports) section 2.

Unlike `Sim.Pins`, every pin must be mapped, listed in `unused`, or connected inside the part to a
mapped pin. A list of models with suffixes (`sim: [{ ..., suffix: "A" }, ...]`) uses a
single-amplifier model for each unit. `library: deferred("${VAR}/...")` and
`library: external { ... }` are libraries that may be missing until the SPICE netlist is made
([`vendor_models.md`](vendor_models.md#4-parts-that-work-without-the-model) sections 4 and
5). See [`spice_part_macro.md`](spice_part_macro.md) for the keys, the checks and the dialects, and
for `spice_part!`, which makes a part from a model alone.

### 4.2 IBIS models

With the feature `ibis`, a symbol with `Sim.Device IBIS` is a pin (or a differential
pair) of an IBIS file, as KiCad 10 simulates it, and the generated type holds the part of
`cuprite_wire::spice::ibis` that simulates it ([`ibis.md`](ibis.md)):

| `Sim.Type` | `Sim.Ibis.Diff` | Simulated by | Constructor |
|---|---|---|---|
| `DEVICE` | | `IbisReceiver` | `new(corner)` |
| `DCDRIVER`, `RECTDRIVER`, `PRBSDRIVER` | | `IbisDriver` | `new(corner, sequence)` |
| `DEVICE` | `1` | `IbisDiffReceiver` | `new(corner)` |
| `DCDRIVER`, `RECTDRIVER`, `PRBSDRIVER` | `1` | `IbisDiffDriver` | `new(corner, sequence)` |

- `Sim.Library` is the file (paths as above), `Sim.Name` the `[Component]` (it may be empty when
  the file has one), `Sim.Ibis.Pin` the pin (either pin of a pair), and `Sim.Ibis.Model` the model
  chosen from its `[Model Selector]` (the first one without it). They are checked at compile time
  as by `ibis_part!` ([`ibis_part_macro.md`](ibis_part_macro.md#3-checks-and-errors) section 3); a
  driver's model must drive.
- The model pins are `GND` and `IN/OUT`, or `GND`, `+` and `-` for a pair (`+` is the
  non-inverting pin of `[Diff Pin]`), mapped by `Sim.Pins` by name or by number (`1=1 2=2`, as in
  KiCad's library symbols).
- `new` reads the file again at run time (once, `file()`), so it returns
  `Result<Self, IbisBufferError>`; a driver panics if the sequence has a level its model cannot
  drive. `buffer()` and `sequence()` return what it simulates, and the constants `LIBRARY`,
  `COMPONENT` and `IBIS_PIN` name the model. The type is `Clone` and `PartialEq` only, and
  `value: param` is not supported.
- **The stimulus is not simulated**: the driver plays the `DigitalSequence` given to `new`, not
  `Sim.Params` (`dc`, `ton` `toff` `td` `n`, `f0` `n`). For `DCDRIVER`, and `RECTDRIVER` with `ton`
  and `toff`, `kicad_sequence()` returns the symbol's stimulus as a sequence
  (`Tx::new(corner, Tx::kicad_sequence())`); KiCad's PRBS is not reproduced.
- **One corner** is used for the whole model: the corner given to `new`. KiCad's corners per
  parameter (`Sim.Params` `vcc`, `rpin`, `lpin`, `cpin`) are not supported yet; when the symbol has
  them, the first `new` warns through the `log` crate.
- KiCad 10 knows only the `Sim.Type`s above. The IBIS symbols of KiCad's library
  (`Simulation_SPICE:IBIS_DRIVER`, `IBIS_DEVICE` and their `_DIFF` variants) have an older type
  (`IBISDRIVERDC`, `IBISDEVICE`) and no file, which KiCad 10 replaces once the symbol is edited in
  a schematic; with the macro, give the model with the `ibis` block:

```rust
kicad_part! {
    pub struct McuTx {
        symbol: "Simulation_SPICE:IBIS_DRIVER",
        footprint: none,
        ibis: {
            library: "models/mcu.ibs",
            component: "MCU",   // optional when the file has one
            pin: "12",
            model: "out_8ma",   // from the pin's [Model Selector]; optional
            driver: true,       // false (default): a receiver
            // diff: true,      // a pair of [Diff Pin]
        },
    }
}

let tx = McuTx::new(Corner::Typ, DigitalSequence::new(Level::Low).at(5e-9, Level::High))?;
```

  The block replaces the symbol's `Sim.*` fields, and the part's KiCad fields carry the model as
  KiCad 10 writes it (`Sim.Device IBIS`, `Sim.Type` `DCDRIVER` or `DEVICE`, `Sim.Library`, ...).
- **A file that may be missing** is given in the block with `library: deferred("${VAR}/...")`,
  `external { ... }` or `external("name")`
  ([`ibis_part_macro.md`](ibis_part_macro.md#5-files-that-may-be-missing) section 5), and `component` is
  then required. Only the SPICE netlist needs the file, so the generated type differs:
  - `new(corner)` and `new(corner, sequence)` do not read it, and return the part itself, not a `Result`.
  - `to_spice` reports a missing file as `SpiceLibraryMissing`, and a model that cannot be used, such as a
    driver that cannot play a level of the sequence, as `InvalidSpiceModel`.
  - `buffer()` returns a `Result`, as it reads the file, and `library()` takes the place of `LIBRARY`.

## 5. Rebuilds and errors

- Every file read and environment variable consulted is tracked (`include_bytes!` / `option_env!`
  in the generated code), so changing a library or `KICAD10_SYMBOL_DIR` rebuilds the parts.
  A file that does not exist cannot be tracked: after creating a library that was missing, touch
  the source using the macro (or `cargo clean -p <crate>`) to rebuild.
- Errors are compile errors pointing at the option concerned, e.g.:

  ```
  error: footprint test:SOIC-8-EP has pads without a symbol pin: 9; list them in `extra_pads` (and connect them, e.g. with `internal_connections`)
   --> src/parts.rs:5:20
    |
  5 |         footprint: "test:SOIC-8-EP",
    |                    ^^^^^^^^^^^^^^^^
  ```

- The library reading is in the crate `cuprite_wire_kicad_lib` (`crates/kicad_lib`), which does
  not depend on `proc_macro`; the macro (`crates/macros`) only parses the options and writes the code.

## 6. Licenses of libraries

cuprite_wire is MIT licensed. Libraries used with the macro keep their own licenses:

- **KiCad's libraries** (symbols, footprints, `Simulation_SPICE.sp`) are CC-BY-SA 4.0 with an
  exception that waives the attribution and share-alike conditions for designs using them and for
  "generated files which use data provided as part of the Licensed Material". Code generated by the
  macro and netlists of circuits using the parts are such generated files, as far as we understand it;
  the library files themselves, or excerpts of them, are not. cuprite_wire therefore never copies
  library files into the repository: the macro reads them at compile time, the test fixtures are
  written for this project, and only netlists of circuits using KiCad parts are committed
  (`tests/golden/kicad_libraries*`).
- **Vendor SPICE models** have their own terms. `sim_model: include` (the default) does not copy
  them; `sim_model: inline` does, into your code.
- **Other libraries** (e.g. third-party KiCad libraries under MIT) can be used with `symbol_dir` /
  `footprint_dir`. Check where their data comes from as well as their license.

## 7. The basic library (`libs/`, `cuprite_wire::basic`)

`libs/` holds a small library made for this project under its MIT license: resistor, capacitor and
inductor (0603), diode (SOD-123), LED (0603), single op-amp (SOT-23-5) and dual op-amp (SOIC-8),
with SPICE models (`libs/symbols/cuprite_basic.sp`: a generic diode and LED, and a single-pole
op-amp with a gain of 100k and a gain-bandwidth of 1 MHz, without supply rails,
with the offset voltage as the parameter `vos`, or `vos1` and `vos2` for the dual).
It is made from the common pinouts of the packages and nominal dimensions; nothing is copied from the
KiCad libraries.

`cuprite_wire::basic` has the parts generated from it (`Resistor0603`, `Capacitor0603`,
`Inductor0603`, `DiodeSod123`, `Led0603`, `OpAmpSot23`, `DualOpAmpSoic8`; all take the value as a
constructor argument, the op-amps' models are inlined). They have typical ratings for the stress
check (`ratings`, [Verifying a Circuit in Tests](verification.md#7-ratings-and-stress)). To import
their netlists into pcbnew, add `libs/footprints/cuprite_basic.pretty` to the footprint library table
as `cuprite_basic`: `cargo cuprite footprints` copies it into the project
([`pcbnew.md`](pcbnew.md#1-footprint-libraries) section 1). The check scripts in `tools/`
add it themselves.

## 8. Verifying

How generated parts are checked against KiCad is described in
[`doc/dev/verifying.md`](dev/verifying.md).
