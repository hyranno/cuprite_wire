# A supply backed up by a battery, in a browser

An example of `cuprite_wire_web` ([`doc/web.md`](../../doc/web.md)): a circuit simulated by
ngspice in a web page, at the pace of real time, while the page changes its values.

A bench supply feeds a board through a cable of 8 RLC sections; a diode OR takes the higher of it
and a battery of two lithium-ion cells, and a linear regulator makes 3.3 V of it for a load. The
page sets the supply's voltage and internal resistance, the battery's series resistance, the load
current and the regulator's compensation jumper (without it, the regulator oscillates at about
50 Hz), and draws the voltages of the last two seconds.

| File | What it is |
|---|---|
| `src/main.rs` | the circuit, with the device of the page (`panel()`), and `main` running it with a `WebPanel` |
| `src/tests.rs` | the circuit in the native ngspice, with a model in place of the page (`cargo test -p web_backup_supply`) |
| `models.lib` | the SPICE models of the supply, the battery, the regulator and the load |
| `build.rs` | passes the link arguments of `cuprite_wire_web` to the program |
| `www/` | the page (`index.html`, `main.js`) and its Web Worker (`worker.js`) |
| `tests/site.test.mjs` | checks the page put together, and runs the module in Node |

The page is published at <https://hyranno.github.io/cuprite_wire/web_backup_supply/> by the
Pages workflow of the repository.

## Building and trying it

In the devcontainer of the repository (which has Emscripten and the ngspice source):

```sh
cargo xtask wasm
cd target/web/web_backup_supply && python3 -m http.server 8000
```

then open <http://localhost:8000/>. `cargo xtask wasm` builds ngspice for WebAssembly the first
time (`tools/build_ngspice_wasm.sh`, about 80 seconds), builds this program for
`wasm32-unknown-emscripten`, puts the page together in `target/web/web_backup_supply/` (the
directory to publish, e.g. on GitHub Pages) and runs the tests in Node.

Built natively, the program prints its deck: `cargo run -p web_backup_supply`.
