# Parts from SPICE Models

Vendor SPICE models (`.lib`, `.sub`, `.cir`, ...) can be used in two ways:

- **`spice_part!`** makes a simulation-only part from a `.subckt` or a `.model`. Its pins are the
  ports of the model; it cannot be exported to KiCad.
- **The `sim` block of `kicad_part!`** attaches a model to a part generated from a KiCad symbol,
  with the pins mapped to the ports by hand. It replaces the symbol's `Sim.*` fields, which vendor
  symbols often lack or get wrong.

```rust
use cuprite_wire::{kicad_part, spice_part};

spice_part! {
    /// TPS3899 voltage supervisor (simulation only).
    pub struct Tps3899Model {
        library: "models/TPS3899DL01.lib",     // relative to the crate, or ${VAR}/...
        name: "TPS3899DL01",
        pins: { "RESET_B" => "reset_n" },      // pin IDs are the port names otherwise
    }
}

kicad_part! {
    /// TPS3899DL01 in SOT-23-6 with TI's PSpice model.
    pub struct Tps3899Dl01Dse {
        symbol: "PTPS3899DL01DSER:PTPS3899DL01DSER",
        symbol_dir: "vendor/ti/tps3899",
        footprint: "DSE0006A:DSE0006A-MFG",
        footprint_dir: "vendor/ti/tps3899",
        pins: { "6" => "reset_n" },
        sim: {
            library: "vendor/ti/tps3899/TPS3899DL01.lib",
            name: "TPS3899DL01",
            // Symbol pin number => .subckt port (the direction of KiCad's Sim.Pins).
            pins: { "1" => "CTR", "2" => "CTS", "3" => "GND", "4" => "VDD", "5" => "SENSE", "6" => "RESET_B" },
        },
    }
}
```

The model library is read at compile time (with the files it includes) to check the mapping;
the body of the model is not interpreted, ngspice reads it. Files read are tracked for rebuilds.

## 1. Options

### `spice_part!`

| Key | Value | Default |
|---|---|---|
| `library` | the library file: relative to the crate, absolute, or with `${VAR}` (environment variables); `deferred("${VAR}/...")` (section 7.3), `external { ... }` or `external("name")` (section 7.4) if it may be missing | required |
| `name` | the `.subckt` or `.model` (case-insensitive) | required |
| `device` | the device of a `.model`, as KiCad's `Sim.Device`: `D`, `NPN`, `PNP`, `NMOS`, `PMOS`, `NJFET` or `PJFET`. An error if the model is another one | that of the model; required for a `.model` with `deferred` or `external` |
| `ports` | `["IN+", ...]`: the ports of the model, all of them, which are the pins in this order | those in the library; required for a `.subckt` with `deferred` or `external` |
| `pins` | `{ "IN+" => "in_p", ... }`: pin IDs by port name | the port names, as written in the library |
| `internal_connections` | `[["a", "b"], ...]`: groups of pin IDs | none |
| `params` | `{ "TD" => "1m" }`: parameters of the `.subckt` | the model's defaults |
| `value` | `"text"` or `param` | the model name |
| `ref_prefix` | reference prefix (a letter, then letters, digits and `_`, not ending with a digit) | `U` for a `.subckt`; `D` for a diode, `Q` for other `.model`s |
| `dialect` | `auto`, `ngspice`, `pspice` or `ltspice` (section 4) | `auto` |
| `sim_model` | `include` or `inline` (as for `kicad_part!`) | `include` |
| `ratings` | maximum ratings, as for `kicad_part!` | none |

Port names such as `IN+` or `1` are not identifiers, so constants (`Tps3899Model::RESET_N`) are
made only for the pins renamed with `pins` (whose IDs must differ in more than case, and must not be `pins`); `PINS` lists
all of them. `kicad()` returns `None`, and
`spice()` returns one element: `X` for a `.subckt`, `D` `Q` `M` `J` for a `.model` of type `D`,
`NPN`/`PNP`, `NMOS`/`PMOS`/`VDMOS`, `NJF`/`PJF` (terminals `A K`, `C B E`, `D G S [B]`, `D G S`).

### The `sim` block of `kicad_part!`

| Key | Value | Default |
|---|---|---|
| `library`, `name`, `device` | as for `spice_part!`; relative paths are relative to `sim_library_dir` | required |
| `pins` | `{ "1" => "CTR", ... }`: symbol pin number (or extra pad) => port | none |
| `unused` | `["7"]`: pins not connected to the model | none |
| `params`, `dialect` | as for `spice_part!` | |
| `suffix` | element suffix (`XU1A`), when there are several models | none |

- Pins are numbers here, before the renaming of the top-level `pins` (as for the other options
  but `internal_connections`).
- `sim` cannot be combined with `spice: none` / `spice: excluded`.
- **Several models**: `sim: [{ ..., suffix: "A" }, { ..., suffix: "B" }]`. Vendors often model a
  dual op-amp as one amplifier; use it once per unit. A pin may be mapped in several models (the
  supply pins); each model checks its own ports (section 3).
- The documentation of the generated type gets a "SPICE port" column in its pin table, and the
  model's file, dialect and parameters, so the mapping can be checked in the editor's hover.
- With a single model, the netlist (`.net`) gets the `Sim.Device`, `Sim.Library` (absolute),
  `Sim.Name`, `Sim.Pins` (and `Sim.Params`) fields KiCad would have, as fields of the component.

## 2. Mapping pins to ports

**Map by name, never by order.** The order of the pin numbers of a symbol has nothing to do with
the order of the ports on the `.subckt` line. In skidl discussion #293, TI's TPS3899DL01 symbol has
the pins 1–6 `CTR CTS GND VDD SENSE RESET_N`, while the model's ports are
`CTR CTS GND RESET_B SENSE VDD`: sorting either does not give the other, and `RESET_N` is called
`RESET_B` in the model. So the mapping is written by hand, as in KiCad's `Sim.Pins`, and the nodes
of the element always follow the `.subckt` line:

```
XU1 <pin 1> <pin 2> <pin 3> <pin 6> <pin 5> <pin 4> TPS3899DL01
```

Mappings are never derived automatically: a wrong mapping simulates, just wrongly. Errors suggest
mappings from the names (section 3) for you to check against the datasheet and copy.

The ports of a `.model` are the terminals of the device (`A K`, `C B E`, `D G S [B]`, `D G S`).

> **`VDMOS` defaults are a power MOSFET's.** ngspice 44.2 gives the parameters a `VDMOS` model
> leaves out the values of an IRF540 (`vdmosset.c`): `Vto=3`, `Kp=35`, and the capacitances
> `Cgs=1.4n`, `Cgdmax=2n`, `Cgdmin=20p` and, for the body diode, `Cjo=500p` (`Is=1e-14`). With
> only `Vto` and `Kp` given, a small-signal MOSFET thus has about 1.7 nF from drain to source and
> 2.6 nF at the gate at 0 V, which slows a node of 100 kΩ down to milliseconds. Write the body diode
> (`Is`, `N`, `Rb`, `Cjo`) and the capacitances (`Cgs`, `Cgdmax`, `Cgdmin`) from the datasheet in
> every `VDMOS` model.

## 3. Checks and errors

Mistakes are compile errors pointing at the option concerned:

1. The library has no such `.subckt` / `.model`. The error lists similar names, and the
   subcircuits no other definition uses (most likely the products of the library).
2. A pin is mapped to a port the model does not have, or a port is mapped twice.
3. A port of the model has no pin. The error shows the pins with their ports, and mappings
   suggested from the names (uppercase, without `~{}/#` and a trailing `_N` `_B` `N` `B`; `+` and
   `-` are kept):

   ```
   error: no pin is mapped to the ports RESET_B of subcircuit TPS3899DL01
          pins and ports:
            1 (CTR)          => CTR
            ...
            6 (~{RESET_N})   => -
          suggested from the names (not applied; check them against the datasheet):
            "6" => "RESET_B",
   ```

4. (`sim` block) A pin of the part is neither mapped, nor in `unused`, nor connected inside the
   part (stacked pins, `internal_connections`) to a mapped pin. Pins are not silently left out:
   that is where vendor mappings go wrong.
5. A parameter is not on the `.subckt` line (`PARAMS:` or `name=value`); the error lists them
   with their defaults. `.model`s take no parameters.
6. The model is encrypted (`$CDNENCSTART` ... `$CDNENCFINISH`), or has `OPTIONAL:` ports (PSpice
   digital parts); ngspice cannot use either.
7. The dialect is ambiguous or does not fit the library (section 4).

The symbol's own `Sim.*` fields go through the same checks, except 4: as in KiCad, pins missing
from `Sim.Pins` are unused.

## 4. Dialects and ngspice's compatibility modes

Vendor models are often written for PSpice (TI) or LTspice (Analog Devices). The model text is not
rewritten; ngspice's compatibility mode (`set ngbehavior=...`) reads it. The macros find the dialect
from what the library (and the files it includes) uses, and record it in the element's models
(`ModelSource::include(path).pspice()`):

| Construct | Default mode | PSpice mode |
|---|---|---|
| `.SUBCKT ... PARAMS: A=1`, `X... PARAMS: A=2`, `VALUE = { ... }`, `V(IN+,IN-)`, `.FUNC`, `TABLE`, `**` | ok | ok |
| `IF(c, a, b)`, single `&` / `\|`, `STP(x)` | error | ok |
| `LIMIT(x, lo, hi)` | **silently 0**, or random in a `.param` | ok |
| `.LIB "file"` (PSpice's include) | not read | read |
| `$` after whitespace | comment | not a comment |
| `.lib file section` / `.endl` | read | **broken** |
| `OPTIONAL:` ports, `AKO:` models, encrypted blocks | error | error |

(ngspice 44.2. LTspice's `uplim()` / `dnlim()` need the LTspice mode, which misreads `LIMIT` like the
default mode.)

- `dialect: auto` (default) chooses `pspice` if the library has PSpice constructs (`IF(`, `&`, `|`,
  `STP(`, `LIMIT(`, `.LIB file`), `ltspice` for `uplim(` / `dnlim(`, and `ngspice` otherwise;
  both kinds are an error. The `.if (...)` of ngspice is not an `IF(`. Only the model, the
  definitions it uses and the lines outside any definition (of the sections read) count: ngspice
  translates a definition only when it is used, so a library of many models may mix dialects. The
  documentation of the generated type says what was found. Give the dialect explicitly to override a
  wrong guess.
- `dialect: ngspice` or `ltspice` for a model using `LIMIT(x, lo, hi)` is a compile error, unless
  the model defines the function itself (`.func limit(x, lo, hi) {min(max(x, lo), hi)}`).
  ngspice's own `limit(nominal, variation)`, with two arguments, is not affected.
- `.LIB file` in a library read with `sim_model: include` needs `dialect: pspice`; a library using
  `.lib file section` cannot be included in the PSpice mode (use `sim_model: inline`).
- The netlist collects the dialects of its models (`SpiceNetlist::ngbehavior()`): `ps`, `lt` or
  `ltps`, with `a` appended (`psa`) if such a model is written into the deck (`sim_model: inline`).
  Without `a`, ngspice translates only the included files, so the rest of the deck keeps ngspice's
  own syntax; with it, the whole deck. Other decks run in the default mode.
- `SpiceDeck::run` sets the mode for the run: see
  [`spice_netlist_usage.md`](spice_netlist_usage.md#53-compatibility-mode) section 5.3.
- KiCad 9 sets the mode in the simulator settings ("Compatibility mode", e.g. "PSpice" or
  "PSpice and LTSpice"). Its modes are `psa`, `lta`, `ltpsa` and `hsa` (strings of KiCad 9's
  eeschema), always for the whole netlist. Choose the matching mode there to simulate the schematic
  with the same models.

## 5. XSPICE code models

ngspice's XSPICE code models (`A` elements such as `d_state`, `adc_bridge` and `dac_bridge`) can
be used inside a `.subckt`, which is then the model of the part like any other subcircuit (KiCad's
demo `simulation/up-down-counter` is such a library). A `.model` of a code model cannot be a part
by itself: wrap it in a `.subckt` with the ports the part needs.

Some code models read a file named by a parameter:

| Model type | Parameter |
|---|---|
| `d_state` | `state_file` |
| `d_source` | `input_file` |
| `d_process` | `process_file` |
| `d_cosim` | `simulation` |
| `filesource` | `file` |
| `table2D`, `table3D` | `file` |

ngspice opens these files relative to the directory it runs in (a temporary directory for
`SpiceDeck::run`), not to the library. The macros resolve a relative path against the library file
the `.model` is in (as ngspice does for `.include`), check that the file exists and track it for
rebuilds. Then:

- With `sim_model: inline`, the copied definition gets the absolute path.
- With `sim_model: include` (the default), the library is included as it is, so a relative path is
  a compile error suggesting `sim_model: inline`. Absolute paths in the library are fine.

The file itself is not copied: ngspice reads it when the deck runs, as it reads an included
library. For digital models built by your crate, `spice::xspice::DCosim` is simpler than a
`d_cosim` in a library
([`cosimulation.md`](cosimulation.md#6-digital-models-in-shared-libraries-xspice-d_cosim)
section 6).

## 6. What is not supported

- **Encrypted models** (PSpice's `$CDNENCSTART` blocks). Ask the vendor for an unencrypted model,
  or use a generic model.
- **`OPTIONAL:` ports** and PSpice digital parts (`U` devices, `$G_DPWR` / `$G_DGND`). If an analog
  model has them only for its supply, a copy with the optional ports made regular can be used.
- **Model bodies are not checked**: syntax ngspice cannot read even in its compatibility mode is
  reported when the deck runs (`SimulationError::Ngspice` with the log).
- Verilog-A, the `.model` of an XSPICE code model as a part by itself (wrap it in a
  `.subckt`, section 5) and TINA-TI's own formats.
- Parameters as constructor arguments: `params` are the defaults of the type. Set them for an
  instance with `PartExt::with_spice_params`
  ([`spice_netlist_usage.md`](spice_netlist_usage.md#3-test-benches-and-simulation-only-parts)
  section 3); a parameter the subcircuit does not have is `UnknownSpiceParam` when the SPICE
  netlist is made.
- IBIS models are not SPICE libraries: use `ibis_part!`
  ([`ibis_part_macro.md`](ibis_part_macro.md)).
- Mappings taken from vendor symbol files (`.olb`) or from header comments
  (`* PINOUT ORDER ...`), which follow no common format.

**Convergence options.** Vendor models may need options for ngspice to converge. Parts do not
set options; add them in the test bench, e.g. `netlist.deck().options(SimOptions::new().rshunt(1e12))`
([`spice_netlist_usage.md`](spice_netlist_usage.md#32-simulator-settings-and-convergence)
section 3.2). With TI's LMx58/LM2904 model, the operating point fails without it (gmin and source
stepping), and the transient operating point ngspice falls back to leaves the output above the
supply, without any error: check results against what the circuit can do. Transient models (e.g.
TI's TPS3899 model) are meant for `.tran`, as in the vendor's test bench.

## 7. Licenses of vendor models

Vendor models are usually free to use but restrict redistribution. Keep them out of your
repository unless their terms allow it, and prefer `sim_model: include` (the default), which only
writes the path of the library into the code and the deck. `sim_model: inline` copies the
definitions into your code. Give the path with an environment variable
(`library: "${VENDOR_MODELS}/TPS3899DL01.lib"`) to keep it out of the source.

Which form of `library` to use depends on who builds the part:

| The part is for | `library` | Who needs the model |
|---|---|---|
| one project, or a few of your own | `"${VENDOR_MODELS}/..."` (section 7.1) | everyone who builds it |
| the same, where some builds are without the model | `deferred("${VENDOR_MODELS}/...")` (section 7.3) | those who simulate it |
| others, in a published crate | `external { ... }` (section 7.4) | those who simulate it, with a command to get it |

Section 7.6 has the steps of publishing a crate with such parts and of using one.

### 7.1 Sharing parts between your own projects

Parts with vendor models can be kept in a crate of their own and used by several projects as a git
(or path) dependency. A relative path does not work there: it is relative to the crate of the
parts, which for a git dependency is a checkout made by cargo. Use an environment variable in the
crate of the parts, and set it in each project.

```rust
// The crate of the parts
library: "${VENDOR_MODELS}/ti/OPAx189.LIB",
```

```toml
# .cargo/config.toml of the project
[env]
VENDOR_MODELS = { value = "hardware/vendor", relative = true }   # relative to the directory of .cargo
```

- The variable applies to the macros in the dependencies too, and the deck includes the file of the
  project.
- cargo looks for `.cargo/config.toml` in the directory it is run in and the ones above, not next
  to the `Cargo.toml` of `--manifest-path`. Run from outside the project, the build stops with
  `environment variable VENDOR_MODELS in ... is not set`.
- A variable already set in the shell takes precedence, unless the entry has `force = true`.
- Every build of the project needs the model, also when only the netlist or ERC is used, unless the
  library is deferred (sections 7.3 and 7.4).

Give the version of `cuprite_wire` in the crate of the parts (`cuprite_wire = "0.7.0"`), not `git`
and `rev`. To use an unreleased commit, replace it in the project, for all its dependencies at once:

```toml
# Cargo.toml of the project
[patch.crates-io]
cuprite_wire = { git = "https://github.com/hyranno/cuprite_wire", rev = "..." }
```

If the crate of the parts named a commit itself, a project using another one would have two
versions of `cuprite_wire`, and the parts of one are not parts for the other (`the trait bound ...
is not satisfied`).

### 7.2 Before publishing a crate

Check that no vendor model is in the package:

```sh
cargo package --list
```

`.gitignore` is not enough: cargo applies it only once the `Cargo.toml` is tracked by git, so in a new
repository an ignored model is packaged. Keep the models outside the crate, or exclude their
directory in `Cargo.toml` (`exclude = ["/models/"]`).

### 7.3 Parts that work without the model

With `library: deferred("...")`, the library is read when the SPICE netlist is made. Until then it may
be missing: the part compiles, and ERC, the KiCad netlist, the BOM and the schematic work. So a crate
with the part can be published, and only those who simulate it have to get the model.

```rust
kicad_part! {
    pub struct Opa2189 {
        symbol: "Amplifier_Operational:OPA2189xD",
        sim: [
            { library: deferred("${VENDOR_MODELS}/ti/OPAx189.LIB"), name: "OPAx189", suffix: "A",
              pins: { "3" => "IN+", "2" => "IN-", "8" => "VCC", "4" => "VEE", "1" => "OUT" } },
            { library: deferred("${VENDOR_MODELS}/ti/OPAx189.LIB"), name: "OPAx189", suffix: "B",
              pins: { "5" => "IN+", "6" => "IN-", "8" => "VCC", "4" => "VEE", "7" => "OUT" } },
        ],
    }
}

spice_part! {
    pub struct Opax189Model {
        library: deferred("${VENDOR_MODELS}/ti/OPAx189.LIB"),
        name: "OPAx189",
        ports: ["IN+", "IN-", "VCC", "VEE", "OUT"],   // the pins, as the library may be missing
    }
}
```

- `to_spice` reports a missing library as the error `SpiceLibraryMissing` (all of them at once), and
  never simulates something else in its place.
- **The path** starts with an environment variable (or is absolute). It is looked up where the
  program runs, so a path relative to the crate is a compile error. The variable is read when the
  program runs, and for the checks below when it is compiled: set it in `[env]` (section 7.1).
- **What is generated does not depend on whether the library is there**, so netlists and snapshots
  are the same on every machine, and nothing has to be rebuilt once the library is. `Sim.Library` in
  the netlist is the path as written, whose variables KiCad replaces as well. What only the library
  tells is therefore given in the macro: `ports` (for `spice_part!`), and `device` for a `.model`.
- **Checks**: if the library is there when the part is compiled, all the checks of section 3 are made,
  and leaving out `ports` or `device` gives what to write. Without it, the macro still checks
  that every pin is mapped or `unused` and no port is mapped twice, and `to_spice` makes the others.
- Set `CUPRITE_WIRE_REQUIRE_MODELS=1` where the libraries must be there, such as your own CI: a missing
  one is then a compile error, so that the checks are not skipped unnoticed. It also applies to the
  dependencies.
- `sim_model: inline` cannot be used, as it would copy the model into the code.
- Hand-written parts use `SpiceElement::from_library`
  ([`spice_netlist_usage.md`](spice_netlist_usage.md#2-defining-parts) section 2).

### 7.4 Declaring where to get the model

`deferred` leaves it to the user of the part to find the right file. For a part others use, declare the
library instead: where to get it, and what its files are.

```rust
kicad_part! {
    pub struct Opa189 {
        symbol: "Amplifier_Operational:OPA189xD",
        sim: {
            library: external {
                url: "https://www.ti.com/lit/zip/SBOMAE9",
                page: "https://www.ti.com/product/OPA2189",
                files: {
                    "OPAx189.LIB" => "e7ca1f9b0da954be5dc92d28b902e2fa6b46ca1026214c8a6334357712c935e5",
                },
            },
            name: "OPAx189",
            pins: { "3" => "IN+", "2" => "IN-", "7" => "VCC", "4" => "VEE", "6" => "OUT" },
            unused: ["1", "5", "8"],
        },
    }
}
```

| Key | Value |
|---|---|
| `url` | where the library, or an archive with it, can be downloaded directly (`https://`) |
| `page` | the page to get it from, or with its terms of use. `url`, `page` or both are required |
| `files` | `{ "name" => "SHA-256", ... }`: the library and every file it includes, with their hashes (`cargo cuprite hash <file>` prints them, section 7.5) |
| `entry` | the file with the model, if there are several files |

It works as `deferred` (section 7.3), with these differences:

- **The files** are looked up in `<directory of models>/<hash of files>/<name>`. The directory of
  models is the environment variable `CUPRITE_WIRE_MODELS_DIR` (an absolute path), or else in the cache
  directory of the user:

  | System | Directory of models |
  |---|---|
  | Linux | `$XDG_CACHE_HOME/cuprite_wire/models`, or `~/.cache/cuprite_wire/models` |
  | macOS | `~/Library/Caches/cuprite_wire/models` |
  | Windows | `%LOCALAPPDATA%\cuprite_wire\models` |

  Crates declaring the same files share them, and several versions of a library can be there at once.
- **Nothing is downloaded** by the macros or by `to_spice`, only by `cargo cuprite fetch` (section
  7.5). The error `SpiceLibraryMissing` says which
  files are missing, where to get them and the directory to put them into.
- **Only the declared files are used.** A file with another hash, such as a new version from the
  vendor, is the error `InvalidSpiceModel` when the SPICE netlist is made. A macro takes it as missing:
  the checks are left out, unless `CUPRITE_WIRE_REQUIRE_MODELS` is set. Including a file that is not in
  `files` is an error which shows the line to add.
- `Sim.Library` in the netlist is `${CUPRITE_WIRE_MODELS_DIR}/<hash of files>/<name>`. To simulate with
  KiCad, set the variable in its "Configure Paths" dialog.

**For several parts**, such as the two halves of a dual op-amp or the packages of a device, declare
the library once in the `Cargo.toml` of the crate of the parts, with the same keys, and give its name:

```toml
[package.metadata.cuprite_wire.models.opa2189]
url = "https://www.ti.com/lit/zip/SBOMAE9"
page = "https://www.ti.com/product/OPA2189"
files = { "OPAx189.LIB" = "e7ca1f9b0da954be5dc92d28b902e2fa6b46ca1026214c8a6334357712c935e5" }
```

```rust
library: external("opa2189"),
// library: external("opa2189/OPAx189.LIB"),   // another file than `entry`
```

Hand-written parts give an `ExternalLibrary` to `SpiceElement::from_library`.

IBIS files can be deferred and declared in the same way
([`ibis_part_macro.md`](ibis_part_macro.md#5-files-that-may-be-missing) section 5).

### 7.5 Getting the models

The cargo subcommand `cargo-cuprite` puts the files of the declared libraries (SPICE and IBIS) where
they are looked up. Install it with `cargo install cargo-cuprite`, and run it in the project:

| Command | What it does |
|---|---|
| `cargo cuprite models` | lists the models the project and its dependencies declare, whether they are there, where to get them and which crates use them |
| `cargo cuprite fetch [name]...` | downloads the missing ones, or those named: the name in `Cargo.toml`, a file or a crate. It shows where from and asks first; `--yes` does not ask (for CI) |
| `cargo cuprite add <path>...` | takes the declared files from files, directories and zip archives you downloaded |
| `cargo cuprite hash <file>...` | prints the lines for `files` of a declaration, for a zip archive those of the files in it; with `--toml`, the lines for `Cargo.toml` |

- Read the vendor's terms of use before downloading. A library with only a `page`, and one whose
  vendor asks for a login, has to be downloaded with a browser and given to `add`.
- Files are recognized by their hashes, whatever they are called and in whatever archive they are.
  If none has the declared hash, the command fails and shows the hash of the file with the same
  name: the vendor has probably published a new version, which the author of the part has to check.
- Only `https://` URLs are downloaded, up to 256 MiB, and zip archives unpacked. Extract other
  archives yourself and give the directory to `add`.
- `CUPRITE_WIRE_MODELS_DIR` may be set in `[env]` of `.cargo/config.toml` (section 7.1): the command
  reads it there, as cargo sets it only for builds and for the programs it runs.
- **The declarations are read without compiling the crates**, those of optional dependencies too:
  `external { ... }` in macros, and `ExternalLibrary::new([("name", "SHA-256")])` in Rust code with the
  `.with_url(...)`, `.with_page(...)` and `.with_entry(...)` right after it. Only string literals can be
  read, not a constant or the argument of a `macro_rules!` macro. A declaration with another value is
  reported as a warning, unless the `Cargo.toml` of the same crate declares the same `files`: add it
  there. If the hashes are not literals, the names of the files are compared; a different hash is then
  found only by `to_spice`, as the error `SpiceLibraryMissing`.
- Declarations in code a build script generates, and an `ExternalLibrary` under another name
  (`use ... as`), are not found, and not reported.
- Only crates that depend on `cuprite_wire`, directly or not, are looked at. Declarations in the
  `Cargo.toml` of another crate are skipped with a warning: add the dependency.

### 7.6 Publishing and using a crate of parts

**To publish** a crate with parts whose models are not in it:

1. Download the model, and print its hashes: `cargo cuprite hash <file>`.
2. Declare the library in the part (section 7.4). Give a `page` as well as a `url`, as it is where the
   terms of use are and what is left when the URL changes.
3. Put the model in its place: `cargo cuprite add <file>`, or `cargo cuprite fetch` to try the `url` as
   others will.
4. Build and test with `CUPRITE_WIRE_REQUIRE_MODELS=1`, so that the mapping is checked against the model.
   This also compiles the parts again that were compiled before the model was there.
5. Build once without the models, as the users and docs.rs do: without `CUPRITE_WIRE_REQUIRE_MODELS`, and
   with `CUPRITE_WIRE_MODELS_DIR` set to an empty directory (an absolute path). `cargo package` with
   this setting checks the package itself.
6. Check that no model is in the package (section 7.2), and say in the documentation of the crate which
   parts need `cargo cuprite fetch` to be simulated.

In CI, run `cargo cuprite fetch --yes` before step 4 if the terms of the vendor allow it, and keep the
models out of artifacts and caches that others can read. Tests that make a SPICE netlist of
the parts fail without the models; those of ERC, the KiCad netlist and netlist snapshots do not.

**To use** such a crate, add it as any other dependency. The models are needed only to simulate:

1. `cargo cuprite models` lists what the project needs and where it is from.
2. `cargo cuprite fetch` downloads what has a `url`. Get the rest from the pages it shows, and give the files
   to `cargo cuprite add`.
3. Run the simulation. Nothing has to be compiled again.

**A model of your own beside the vendor's** lets others simulate a circuit without getting anything.
Give it under another name, so that which one is simulated is always visible, and let the
subcircuits that contain the part take it as a parameter:

```rust
impl Opa189 {
    /// With an ideal op-amp instead of TI's model: the gain only, without limits of the output.
    pub fn ideal() -> impl Part + Clone {
        let element = SpiceElement::new('E', ["6", "4", "3", "2"], "1e5");
        Opa189::new().with_spice(SpicePartInfo::element(element).with_unused_pins(["1", "5", "7", "8"]))
    }
}

#[derive(Debug, Clone)]
pub struct Follower<P> {
    pub op_amp: P,
}

impl<P: Part + Clone + 'static> SubcircuitGenerator for Follower<P> {
    type Options = ();
    type Interface = FollowerPorts;
    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: FollowerPorts) {
        let u = c.instantiate_part(self.op_amp.clone());
        // ...
    }
}

// In a test bench:
circuit.instantiate_subcircuit(Follower { op_amp: Opa189::new() });     // TI's model
circuit.instantiate_subcircuit(Follower { op_amp: Opa189::ideal() });
```

## 8. Verifying

How the model handling is tested is described in [`doc/dev/verifying.md`](dev/verifying.md).
