# cargo-cuprite

A cargo subcommand for projects made with [cuprite_wire](https://crates.io/crates/cuprite_wire). It
gets the SPICE and IBIS models of vendors which parts declare (`library: external { ... }`), but which
may not be distributed with them.

```sh
cargo install cargo-cuprite
```

| Command | What it does |
|---|---|
| `cargo cuprite models` | lists the models the project and its dependencies declare, and whether they are there |
| `cargo cuprite fetch [name]...` | downloads the missing ones, after showing where from and asking (`--yes` does not ask) |
| `cargo cuprite add <path>...` | takes the declared files from files, directories and zip archives you downloaded |
| `cargo cuprite hash <file>...` | prints the lines for `files` of a declaration |

Only files with the declared SHA-256 are used, and only `https://` URLs. The models are kept in
`$CUPRITE_WIRE_MODELS_DIR`, or in the cache directory of the user. Builds and simulations download
nothing themselves.

See [`doc/spice_part_macro.md`](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_part_macro.md#75-getting-the-models)
section 7.5.

## License

MIT
