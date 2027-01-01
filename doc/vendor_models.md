# Vendor Models

How to use SPICE and IBIS models of vendors, which usually may not be redistributed: keeping them out
of a repository, sharing the parts that use them, and publishing such parts in a crate. This applies to
the `library` of `spice_part!` and of the `sim` block of `kicad_part!`
([`spice_part_macro.md`](spice_part_macro.md)), and to that of `ibis_part!` and of the `ibis` block
([`ibis_part_macro.md`](ibis_part_macro.md)). The examples are SPICE models; what differs for IBIS files
is in [`ibis_part_macro.md`](ibis_part_macro.md#5-files-that-may-be-missing) section 5.

Which form of `library` to use depends on who builds the part:

| The part is for | `library` | Who needs the model |
|---|---|---|
| one project, or a few of your own | `"${VENDOR_MODELS}/..."` (section 2) | everyone who builds it |
| the same, where some builds are without the model | `deferred("${VENDOR_MODELS}/...")` (section 4) | those who simulate it |
| others, in a published crate | `external { ... }` (section 5) | those who simulate it, with a command to get it |

Section 7 has the steps of publishing a crate with such parts and of using one.

## 1. Licenses of vendor models

Vendor models are usually free to use but restrict redistribution. Keep them out of your
repository unless their terms allow it, and prefer `sim_model: include` (the default), which only
writes the path of the library into the code and the deck. `sim_model: inline` copies the
definitions into your code. Give the path with an environment variable
(`library: "${VENDOR_MODELS}/TPS3899DL01.lib"`) to keep it out of the source.

## 2. Sharing parts between your own projects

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
  library is deferred (sections 4 and 5).

Give the version of `cuprite_wire` in the crate of the parts (`cuprite_wire = "0.13.0"`), not `git`
and `rev`. To use an unreleased commit, replace it in the project, for all its dependencies at once:

```toml
# Cargo.toml of the project
[patch.crates-io]
cuprite_wire = { git = "https://github.com/hyranno/cuprite_wire", rev = "..." }
```

If the crate of the parts named a commit itself, a project using another one would have two
versions of `cuprite_wire`, and the parts of one are not parts for the other (`the trait bound ...
is not satisfied`).

## 3. Before publishing a crate

Check that no vendor model is in the package:

```sh
cargo package --list
```

`.gitignore` is not enough: cargo applies it only once the `Cargo.toml` is tracked by git, so in a new
repository an ignored model is packaged. Keep the models outside the crate, or exclude their
directory in `Cargo.toml` (`exclude = ["/models/"]`).

## 4. Parts that work without the model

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
  program runs, and for the checks below when it is compiled: set it in `[env]` (section 2).
- **What is generated does not depend on whether the library is there**, so netlists and snapshots
  are the same on every machine, and nothing has to be rebuilt once the library is. `Sim.Library` in
  the netlist is the path as written, whose variables KiCad replaces as well. What only the library
  tells is therefore given in the macro: `ports` (for `spice_part!`), and `device` for a `.model`.
- **Checks**: if the library is there when the part is compiled, all the checks of
  [`spice_part_macro.md`](spice_part_macro.md#3-checks-and-errors) section 3 are made,
  and leaving out `ports` or `device` gives what to write. Without it, the macro still checks
  that every pin is mapped or `unused` and no port is mapped twice, and `to_spice` makes the others.
- Set `CUPRITE_WIRE_REQUIRE_MODELS=1` where the libraries must be there, such as your own CI: a missing
  one is then a compile error, so that the checks are not skipped unnoticed. It also applies to the
  dependencies.
- `sim_model: inline` cannot be used, as it would copy the model into the code.
- Hand-written parts use `SpiceElement::from_library`
  ([`spice_netlist_usage.md`](spice_netlist_usage.md#2-defining-parts) section 2).

## 5. Declaring where to get the model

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
| `files` | `{ "name" => "SHA-256", ... }`: the library and every file it includes, with their hashes (`cargo cuprite hash <file>` prints them, section 6) |
| `entry` | the file with the model, if there are several files |

It works as `deferred` (section 4), with these differences:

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
  6). The error `SpiceLibraryMissing` says which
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

## 6. Getting the models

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
  archives, and those nested in more than 2 others, yourself and give the directory to `add`.
- `CUPRITE_WIRE_MODELS_DIR` may be set in `[env]` of `.cargo/config.toml` (section 2): the command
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

## 7. Publishing and using a crate of parts

**To publish** a crate with parts whose models are not in it:

1. Download the model, and print its hashes: `cargo cuprite hash <file>`.
2. Declare the library in the part (section 5). Give a `page` as well as a `url`, as it is where the
   terms of use are and what is left when the URL changes.
3. Put the model in its place: `cargo cuprite add <file>`, or `cargo cuprite fetch` to try the `url` as
   others will.
4. Build and test with `CUPRITE_WIRE_REQUIRE_MODELS=1`, so that the mapping is checked against the model.
   This also compiles the parts again that were compiled before the model was there.
5. Build once without the models, as the users and docs.rs do: without `CUPRITE_WIRE_REQUIRE_MODELS`, and
   with `CUPRITE_WIRE_MODELS_DIR` set to an empty directory (an absolute path). `cargo package` with
   this setting checks the package itself.
6. Check that no model is in the package (section 3), and say in the documentation of the crate which
   parts need `cargo cuprite fetch` to be simulated.

**Footprint libraries** in the crate are of use only where pcbnew finds them. Declare them in its
`Cargo.toml`, so that `cargo cuprite footprints <directory>` copies them into the projects that use the
crate ([`pcbnew.md`](pcbnew.md#1-footprint-libraries) section 1):

```toml
[package.metadata.cuprite_wire]
footprints = ["libs/my_parts.pretty"]   # relative to this Cargo.toml
```

The name of the directory is the nickname the parts use (`my_parts:SOIC-8`). Choose one that no other
crate has: two different libraries with the same name are an error. Check with `cargo package --list`
that the directory is in the package.

In CI, run `cargo cuprite fetch --yes` before step 4 if the terms of the vendor allow it, and keep the
models out of artifacts and caches that others can read. Tests that make a SPICE netlist of
the parts fail without the models; those of ERC, the KiCad netlist and netlist snapshots do not.

**To use** such a crate, add it as any other dependency. The models are needed only to simulate:

1. `cargo cuprite models` lists what the project needs and where it is from.
2. `cargo cuprite fetch` downloads what has a `url`. Get the rest from the pages it shows, and give the files
   to `cargo cuprite add`.
3. Run the simulation. Nothing has to be compiled again.

For pcbnew, `cargo cuprite footprints <directory>` copies the footprint libraries the crate declares.

**A model of your own beside the vendor's** lets others simulate a circuit without getting anything.
Give it under another name, so that which one is simulated is always visible, and let the
subcircuits that contain the part take it as a parameter:

```rust
impl Opa189 {
    /// With an ideal op-amp instead of TI's model: the gain only, without limits of the output.
    pub fn ideal() -> impl Part<Pins = Opa189Nodes> + Clone {
        let element = SpiceElement::new('E', ["6", "4", "3", "2"], "1e5");
        Opa189::new().with_spice(SpicePartInfo::element(element).with_unused_pins(["1", "5", "7", "8"]))
    }
}

#[derive(Debug, Clone)]
pub struct Follower<P> {
    pub op_amp: P,
}

impl<P: Part<Pins = Opa189Nodes> + Clone> SubcircuitGenerator for Follower<P> {
    type Options = ();
    type Interface = FollowerPorts;
    type ProbePoints = ();
    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: FollowerPorts) {
        let u = c.instantiate_part(self.op_amp.clone()); // with the fields of an `Opa189`
        // ...
    }
}

// In a test bench:
circuit.instantiate_subcircuit(Follower { op_amp: Opa189::new() });     // TI's model
circuit.instantiate_subcircuit(Follower { op_amp: Opa189::ideal() });
```
