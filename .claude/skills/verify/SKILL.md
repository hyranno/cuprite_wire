---
name: verify
description: Choose and run the checks of cuprite_wire that `cargo xtask all` leaves out - WebAssembly, the schematic renderers, the vendor model tests, the comparisons with KiCad and pcbnew, regenerating goldens - from the files a change touches. Use before a pull request, after changing netlist, SPICE, schematic, macro, IBIS or web code, or when asked to verify a change against KiCad.
---

# Checks that `cargo xtask all` leaves out

`cargo xtask all` is run by the `pre-push` hook (`pull-request` skill). This skill is for the rest.
The documents say what a check does and how to read its result: open the section before running it.

## 1. Choose

List what the branch changes, with changes not committed yet, and take every row that fits:

```bash
git diff --stat $(git merge-base origin/main HEAD)
```

| Changed | Check | Details |
|---|---|---|
| `crates/web`, `examples/web_backup_supply`, `src/spice/shared.rs`, `tools/build_ngspice_wasm.sh` | `cargo xtask wasm` | `doc/dev/wasm.md` section 2.1 |
| `src/schematic*`, `tests/golden/*_schematic.json`, `cargo cuprite skin` | `cargo xtask schematic`, then look at the drawings | `doc/dev/netlistsvg.md` section 4 |
| the macros, or an API that `tests/vendor_models.rs` or `tests/vendor_ibis.rs` uses | the vendor model tests (CI does not even compile them) | `doc/dev/verifying.md` section 1 |
| the KiCad netlist output | `check_netlist_footprints.py`, `check_netlist_import.py` (with `--relink` if UUIDs or references may change) and `compare_kicad_cli_netlist.py`, in `tools/` | `doc/dev/verifying.md` sections 2 to 4 |
| the SPICE netlist output | `compare_kicad_cli_netlist.py --spice` | `doc/dev/verifying.md` section 4 |
| `cargo cuprite check-footprints`, `check-board` | compare with the result of KiCad | `doc/dev/verifying.md` section 2 |
| output, or messages of the macros, on purpose | regenerate the goldens and the trybuild files, and read the diff | `doc/dev/verifying.md` section 1 |

If no row fits, say so and stop. Do not leave out a row that fits because it is slow: report a check
that could not run, and why.

## 2. Run

Run the chosen checks as parallel calls. Regenerating files is the exception: do it first, alone, and
review `git diff tests/` before the others.

```bash
EM_CACHE=/workspace/.scratch.local/em_cache cargo xtask wasm
cargo xtask schematic
cargo test --features vendor-models,ibis --test vendor_ibis --test vendor_models
python3 tools/check_netlist_import.py tests/golden/basic_parts.net
```

In the sandbox:

- **`EM_CACHE`**: the cache in `/opt/emsdk` is read-only, so `emcc` needs a writable copy. If the
  directory above is missing, make it: `cp -a /opt/emsdk/upstream/emscripten/cache <dir>`.
- **`CUPRITE_VENDOR_MODELS_DIR`**: the vendor tests read the models from it. It is personal, set in
  `.claude/settings.local.json`. If it is not set, tell the user that these tests did not run. Never
  commit the models.
- **KiCad**: `$HOME` is read-only. Set the XDG variables as in the `kicad` skill before running
  `kicad-cli` or pcbnew.
- `cargo xtask wasm` packages the files that git tracks: `git add` a new file of `crates/web` first.

## 3. Judge

- `cargo xtask schematic` passing does not mean that a drawing is right: a dropped port is no error.
  Convert the drawings that changed to PNG with `resvg` and look at them. A warning about a known bug of
  one renderer is not a failure.
- `compare_kicad_cli_netlist.py` also prints differences that are intended. The last line of each
  netlist (`same as kicad-cli`) and the exit code decide.
- A golden is regenerated only for an intended change. Explain each difference in the pull request.
- Report which rows were chosen, which checks ran, and their results.
