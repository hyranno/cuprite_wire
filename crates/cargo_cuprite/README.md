# cargo-cuprite

A cargo subcommand for projects made with [cuprite_wire](https://crates.io/crates/cuprite_wire). It
gets the SPICE and IBIS models of vendors which parts declare (`library: external { ... }`), but which
may not be distributed with them, copies the footprint libraries of cuprite_wire and of crates of
parts into the project, checks the netlists for KiCad and the boards made from them, and prepares the
skin for drawing schematics.

```sh
cargo install cargo-cuprite
```

| Command | What it does |
|---|---|
| `cargo cuprite models` | lists the models the project and its dependencies declare, and whether they are there |
| `cargo cuprite fetch [name]...` | downloads the missing ones, after showing where from and asking (`--yes` does not ask) |
| `cargo cuprite add <path>...` | takes the declared files from files, directories and zip archives you downloaded |
| `cargo cuprite hash <file>...` | prints the lines for `files` of a declaration |
| `cargo cuprite footprints <directory>` | copies the footprint libraries of the crates the project uses into a directory of it, and prints the lines for `fp-lib-table` (`--check` only compares the copies) |
| `cargo cuprite check-footprints <netlist>...` | checks that the footprints in netlists for KiCad exist and have the pads the netlists use (`--footprints <directory>` adds the libraries of the project) |
| `cargo cuprite check-board <netlist> <board>` | checks that a board (`.kicad_pcb`) has the components, values and nets of the netlist, as after its import into pcbnew, and warns if its project gives the nets other net classes than the netlist, or has patterns of net classes that are for no net |
| `cargo cuprite skin <skin> <output>` | writes the analog skin of netlist2svg or netlistsvg with symbols of MOSFETs, and without the compaction of the layout that fails for some circuits |

`check-footprints` and `check-board` fail for warnings too with `--deny-warnings`, e.g. in CI.

Only files with the declared SHA-256 are used, and only `https://` URLs. The models are kept in
`$CUPRITE_WIRE_MODELS_DIR`, or in the cache directory of the user. Builds and simulations download
nothing themselves.

See
[`doc/vendor_models.md`](https://github.com/hyranno/cuprite_wire/blob/main/doc/vendor_models.md#6-getting-the-models)
section 6 for the models, and
[`doc/pcbnew.md`](https://github.com/hyranno/cuprite_wire/blob/main/doc/pcbnew.md) for the footprints and the checks,
and [`doc/schematic.md`](https://github.com/hyranno/cuprite_wire/blob/main/doc/schematic.md#2-drawing-the-svg)
section 2 for the skin.

## License

MIT
