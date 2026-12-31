# Verifying the Output

This document describes how cuprite_wire's output is checked against KiCad and ngspice: the tests
run by `cargo test`, and the scripts in `tools/` that drive KiCad. CI runs the checks of
`cargo xtask` (see `CONTRIBUTING.md`). The last section is about the script that generates the basic
library.

## 1. Tests

- **Golden files**: `tests/golden/*.net` and `tests/golden/*.cir` are the expected KiCad netlists
  and SPICE decks of small circuits defined in the tests. After an intended output change,
  regenerate them and review the diff. Some golden tests need features, so run the whole
  workspace with them: `UPDATE_GOLDEN=1 cargo test --workspace --features ibis,shared-ngspice,kicad-libraries`
  (or `--all-features` with `CUPRITE_VENDOR_MODELS_DIR` set, for the vendor models too). Do not add outputs
  generated from the KiCad demos (see the license notes in
  [`kicad_netlist_format.md`](kicad_netlist_format.md)). Golden files write the repository as
  `${CARGO_MANIFEST_DIR}`, which the tools below set for KiCad.
- **Simulations**: `src/spice/tests.rs` and `src/spice/tests/` check analyses against hand-calculated results
  (RC corner frequency and time constant, a divider with an ammeter, an amplifier with a
  subcircuit model). They need `ngspice`
  ([`doc/spice_netlist_usage.md`](../spice_netlist_usage.md#5-running-ngspice) section 5). The CLI
  copies its input with glibc `tmpfile()`, which always writes to `/tmp` and ignores `$TMPDIR`; the
  devcontainer's `ngspice` wrapper (`.devcontainer/tmpfile_shim.c`) redirects it to `$TMPDIR`, so
  the tests also run where `/tmp` is read-only (e.g. the Claude Code sandbox).
- **KiCad libraries**: `cargo test --features kicad-libraries --test kicad_libraries` generates
  parts from the installed KiCad libraries, compares the netlists of a circuit using them with
  `tests/golden/kicad_libraries.*`, and simulates it with KiCad's models. The ignored tests of
  `crates/kicad_lib/tests/kicad_libraries.rs` (`cargo test -p cuprite_wire_kicad_lib -- --ignored`,
  run by `cargo xtask test` unless `--no-kicad`) read every symbol and footprint of the installed
  libraries.
- **SPICE models**: `tests/spice_part.rs` generates parts from the test model
  `crates/kicad_lib/tests/fixtures/models/vsup01.lib`, written for the project in the style of TI's
  models (CRLF, a Windows-1252 comment, `.LIB`, `PARAMS:`, `IF(...)` with `&`). It checks that the
  nodes follow the `.subckt` order rather than the pin numbers, and simulates the supervisor in the
  PSpice mode: swapping two pins in the mapping changes the result, and without the PSpice mode
  ngspice rejects the model.
- **Models that may be missing**: `tests/deferred_models.rs` (and `tests/deferred_ibis.rs` for IBIS
  files) uses the same parts with and without their library. `tests/external_parts/` is a crate of
  parts with the model declared in its `Cargo.toml` or in the macros; its test uses them as another
  crate would, without the files, with them, and with a changed one. It is a crate of its own because
  `external("name")` reads the `Cargo.toml` of the crate.
- **XSPICE code models**: `tests/xspice_models.rs` simulates a counter made of a `d_state` machine
  in a `.subckt` (`crates/kicad_lib/tests/fixtures/models/xspice/`), whose state file is named by
  a relative path, made absolute by `sim_model: inline`.
- **IBIS files**: `crates/ibis/tests/parse.rs` reads a hand-written file
  (`crates/ibis/tests/fixtures/buffers.ibs`) covering the keywords the parser reads and skips,
  and, as an ignored test (`cargo test -p cuprite_wire_ibis -- --ignored`), the IBIS file of the
  KiCad demo `simulation/ibis`.
- **IBIS simulation**: `crates/ibis/tests/spice.rs` simulates the generated subcircuits against
  hand-calculated results (the I-V tables, clamps, terminations, series models, edges) and checks
  that the weights solved from recorded waveforms drive another load as the original model does.
  Its ignored tests (`cargo test -p cuprite_wire_ibis -- --ignored`, run by the KiCad 10 job of CI)
  compare the drivers with KiCad's own IBIS conversion of the demo `simulation/ibis`: the weights
  and the pin voltage. `src/spice/ibis/tests.rs` simulates the parts of `spice::ibis`, and the tests
  of `examples/ibis_signal_integrity/` run the whole path from a `DigitalSequence` through the
  buffers and traces to `decode`. IBIS files of real devices: `tests/vendor_ibis.rs` (opt-in like
  the vendor models below; the files and the checks are listed in the test).
- **Vendor models** (opt-in, not run by CI):
  `CUPRITE_VENDOR_MODELS_DIR=... cargo test --features vendor-models --test vendor_models`
  reads real models from the directory. Do not commit them: their licenses restrict redistribution
  ([`doc/vendor_models.md`](../vendor_models.md#1-licenses-of-vendor-models) section 1; TI's
  TPS3899 model is marked "All rights reserved"). `tests/vendor_models.rs` lists the files it
  expects, TI's TPS3899DL transient model and LMx58/LM2904 model, checked with ngspice 44.2. CI does
  not even compile `tests/vendor_models.rs` and `tests/vendor_ibis.rs` (their macros read the
  files), so a change of an API they use breaks them unnoticed: run both after such a change
  (`--features vendor-models,ibis`). Their parts name the libraries by path and not with `external`,
  because they test what the macros generate from a library they read. `tests/external_parts/`
  tests the rest with files of this project.
- **Compile errors of the macros**: `tests/kicad_part_errors.rs` (trybuild, `tests/ui/*.stderr`)
  and, with the feature `ibis`, `tests/ibis_part_errors.rs` (`tests/ui/ibis/*.stderr`); regenerate
  the messages with `TRYBUILD=overwrite cargo test --test kicad_part_errors` and
  `TRYBUILD=overwrite cargo test --features ibis --test ibis_part_errors`. A message with a note that
  shows where a method is defined can differ between the devcontainer and CI. Test such an error with a
  `compile_fail,E....` doc test instead.
- **Source locations** (`#[track_caller]`): the tests record the line with `let line = line!() + 1;` on
  the line before the traced call, so that rustfmt cannot separate the two. Keep the call short enough that
  its method name stays on that line: a long binding moves the call to the next one.
- **Paths**: build an expected path by joining its components, not from a string with `/`. Resolved paths
  have the separators of the platform, and the tests also run on Windows.
- **S-expression helpers of the tools**: `python3 -m doctest tools/kicad_netlist.py` checks the
  quoting and unescaping shared by the scripts in `tools/` (run by `cargo xtask lint`).

The scripts in `tools/` work with KiCad 9 and 10. They take the version from `kicad-cli --version`
and the library directories from `$KICAD10_SYMBOL_DIR` / `$KICAD9_SYMBOL_DIR` (and `FOOTPRINT`,
`TEMPLATE`), else `/usr/share/kicad`.

## 2. Footprints and pads

`python3 tools/check_netlist_footprints.py NETLIST...` checks with KiCad's `pcbnew` Python module
that every footprint exists in the installed libraries (or in `libs/` and `examples/*/libs/`) and
every `pin` is a pad of it. `--footprints DIR` adds libraries as in section 3.

`cargo cuprite check-footprints` makes the same checks without KiCad, for users. After changing it,
compare the two on the goldens (`tests/golden/*.net`), giving both the same `--footprints`
(`crates/kicad_lib/tests/fixtures/footprints`, and `libs/footprints` for the command): the same
components must have errors.

After changing `cargo cuprite check-board`, run it on boards made by pcbnew: those `--keep` of section 3
leaves (`imported.kicad_pcb`) must not differ from their netlist, and with `--relink` the board of the
first import must differ from the second netlist. For false reports, compare the boards of KiCad's demos
with the netlists of `kicad-cli sch export netlist`, and look at each difference.

It also looks for net classes whose pattern is for no net. The cases of `test_matches` in
`crates/cargo_cuprite/src/net_classes.rs` give the same result in KiCad 10, except that a pattern the
Rust crate `regex` cannot read (`(?!...)`) counts as one that may match (`Match::Maybe`). To ask KiCad about a pattern
(one for each run of Python: a new `BOARD()` still has the patterns set before):

```python
import pcbnew
settings = pcbnew.BOARD().GetDesignSettings().m_NetSettings
settings.SetNetclassPatternAssignment("/a/*", "HV")
print(settings.GetEffectiveNetClass("/a/b/X").GetName())
```

## 3. Import into pcbnew

`python3 tools/check_netlist_import.py [--keep DIR] NETLIST...` imports each netlist with the real
pcbnew GUI and checks the result. pcbnew's netlist reader is not available from Python or
`kicad-cli`, so the script runs pcbnew on a virtual X server (Xvfb, installed in the devcontainer)
with a throwaway KiCad configuration, and a scripting plugin
(`tools/pcbnew_gui/import_netlist_plugin.py`) drives File -> Import -> Netlist... inside pcbnew.
The libraries of `libs/` and `examples/*/libs/` are added to its library tables.

1. The netlist is imported into an empty board, matching footprints by UUID (tstamps). The report
   must have no errors; warnings are printed but do not fail the check.
2. The saved board must match the netlist: references, footprints, values, symbol and sheet paths,
   fields, DNP / exclude-from-BOM flags, and the net, pin function and pin type of every pad.
3. The footprints are moved and the same netlist is imported again: no footprint may be replaced
   or moved (UUIDs are stable).

`--footprints DIR` (repeatable) adds the libraries `DIR/*.pretty`, so that the netlists of another
project can be checked: the directory that `cargo cuprite footprints DIR` writes can be given as it
is. They are used instead of those of the same name in this repository or in KiCad, which is printed.
A `DIR` without libraries, and two with a library of the same name, are errors.

`--keep DIR` keeps the boards, the import reports, a screenshot of the dialog (`report.png`) and
the pcbnew logs. Xvfb listens on TCP (`127.0.0.1`), so that the check also runs where Unix
sockets cannot be created (e.g. the Claude Code sandbox); its keymap directory `/var/lib/xkb` must
be writable.

KiCad 10 loads the libraries in the background, and until that is done footprints are "not found in
any libraries". The plugin waits for the progress bar in the status bar. That the bar is hidden is not
enough: it is hidden before the loading starts too, which on a busy machine is later than the first
look at it. Its value tells the two apart: 0 before, the end of its range after. (With KiCad 9 only a
bar that is shown is waited for.) One run of pcbnew may take `--timeout` seconds (120 by default); the
error then says what it was waiting for, e.g. `timed out waiting for the footprint libraries`, which is
no problem of the netlist. To reproduce a busy machine, run the check and a few endless loops on one
CPU (`taskset -c 0`), with a longer `--timeout`.

`--relink BEFORE AFTER` imports BEFORE, moves the footprints and imports AFTER, a revised
circuit, checking that footprints are linked by UUID: footprints of components still in the
netlist keep their places even if renumbered, new components are added, and the footprints of
components that are removed, or excluded from the board, stay on it. The script follows the footprints
by their own UUIDs, not by their paths, because pcbnew empties the path of a footprint whose component
is gone
([`kicad_netlist_format.md`](kicad_netlist_format.md#32-tstamps-and-component-matching-in-pcbnew)
section 3.2). The golden files `tests/golden/revision_*.net` are such revisions (a named part added
before the others, and an automatically named part inserted before another one, which takes over its
UUID); the third pair removes a part:

```sh
G=tests/golden
python3 tools/check_netlist_import.py --relink \
    $G/revision_before.net $G/revision_named_added.net \
    $G/revision_before.net $G/revision_auto_inserted.net \
    $G/revision_named_added.net $G/revision_before.net
```

`--relink --by-reference BEFORE AFTER` selects "Link footprints using symbol references" for AFTER, for a
circuit of which the instance names, and so the UUIDs, changed but not the references.

Before the second import, each net gets two copper zones, a filled one at a pad and one that is connected
to nothing. Both must be on the new net of the pads after it. That pcbnew reconnects them
matters when a net is renamed with its subcircuit (`/a/X` to `/b/X`).

The IPC API of KiCad 9 and 10 has no netlist import; the `ImportNetlist` command and the headless
`kicad-cli api-server` expected in KiCad 11 may allow a check without the GUI.

## 4. Comparison with Eeschema

`python3 tools/compare_kicad_cli_netlist.py [--keep DIR] NETLIST...` synthesizes a schematic
equivalent to each netlist, exports it with `kicad-cli`, and compares the result with ours. It fails if a
netlist differs or cannot be compared (`skipped`).

- **KiCad netlist** (default): one symbol per component with the pins of its nodes, wires, and a
  global or local label for each named net; unnamed nets are left for KiCad to name. It is exported
  with `kicad-cli sch export netlist`, and the differences in element order, quoting, omission
  rules and net names are printed. What cuprite_wire intentionally omits (`libparts`, the
  `Footprint`/`Datasheet`/`Description` fields, properties repeating fields, ...) is ignored; the
  `datasheet` and `description` of components are compared (the synthesized symbols get them).
  Each subcircuit instance becomes a sheet; local nets reaching other sheets are connected through
  hierarchical labels. A part with several units differs here, as its one symbol has no units (its
  `tstamps`, and names such as `Net-(U2A-+)`): compare it with `--library-symbols`. Two cases are not
  checked: an unnamed net crossing sheets (Eeschema needs a
  label to connect sheets, so it is connected by global labels named after it), and the choice
  among several labels of one net (only the label that named the net is in the netlist).
  cuprite_wire writes the KiCad 9 form of the format, which KiCad 10 reads; with KiCad 10, what
  only its form has is ignored too: the `units` of components, the empty `groups` and `variants`,
  and the `_<pin>` suffix of `pinfunction` (KiCad 10 writes `K_1` for the pin `K` numbered `1`).
- **SPICE** (`--spice`): takes a KiCad netlist and the SPICE deck of the same circuit
  (`NETLIST.cir`), adds `Sim.*` fields from the deck to the synthesized schematic (`Sim.Pins` maps
  the pads to the element's nodes by their nets), exports it with
  `kicad-cli sch export netlist --format spice`, and compares the element lines. KiCad writes the
  ground as `GND` (mapped to `0` for the comparison) and orders elements differently (reported, not
  a difference). Only `R`, `C`, `L` and `X` elements with an inline `.subckt` are supported.
  `tests/golden/kicad_pair.net` / `kicad_pair.cir` is such a pair.
- **Library symbols** (`--library-symbols`, with or without `--spice`): builds the schematic from
  the components' library symbols (with their `Sim.*` fields for `--spice`, replaced by those of
  the netlist for parts with a `sim` block) and compares pin numbers, names and types, the UUIDs of the
  units (in any order), and the SPICE elements KiCad derives from the symbols. `--symbol-dir DIR`
  adds a symbol library directory. `tests/golden/basic_parts.net`,
  `tests/golden/kicad_libraries.net` and (with
  `--symbol-dir crates/kicad_lib/tests/fixtures/symbols`) `tests/golden/spice_part.net` are the same
  as KiCad's.

## 5. The basic library

The symbols and footprints in `libs/` are generated by `python3 tools/generate_basic_library.py` from
the common pinouts of the packages and nominal dimensions; nothing is copied from the KiCad
libraries. Do not edit them by hand: regenerate them after editing the script. `cargo xtask lint` fails if they
are not what the script generates (`generate_basic_library.py --check`). The SPICE models
(`libs/symbols/cuprite_basic.sp`) are written by hand. What the library has is in
[`doc/kicad_part_macro.md`](../kicad_part_macro.md#7-the-basic-library-libs-cuprite_wirebasic)
section 7.
