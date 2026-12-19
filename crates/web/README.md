# cuprite_wire_web

Runs a co-simulation of [cuprite_wire](https://crates.io/crates/cuprite_wire) in a browser: the
circuit, its Rust models and ngspice are built for `wasm32-unknown-emscripten` as one WebAssembly
module, which runs in a Web Worker at a speed relative to real time while the page changes values
of the circuit and shows the voltages of its nodes.

The circuit has a `CosimDevice` standing for the page: its controls are the values the page sets
(e.g. the voltage of a supply), and its inputs read the nodes to show ([`probe`]). Its model is a
[`WebPanel`]:

```rust,no_run
use cuprite_wire::spice::{
    SpiceDeck,
    cosim::{ControlCharacteristics, CosimDevice, DeviceModels},
};
use cuprite_wire_web::{WebPanel, probe};

/// The device of the page in the test bench: the supply voltage from the page, ramping in 1 ms
/// from 12 V, and the output to show.
fn panel() -> CosimDevice {
    CosimDevice::new("panel")
        .control("supply", ControlCharacteristics::new(1e-3).with_initial(12.0))
        .input("out", probe())
}

/// Runs the test bench (with `panel()` in it) read every millisecond.
fn run(deck: &SpiceDeck) {
    let mut panel = WebPanel::new(&panel(), 1e-3);
    deck.run_with(DeviceModels::new().with("panel", &mut panel)).unwrap();
}
```

The page starts the module in a Web Worker with the JavaScript of this crate (`js/`):

```js
// worker.js, next to the module built from the Rust program (circuit.js and circuit.wasm)
import createModule from './circuit.js';
import { serve } from './cuprite/worker.js';
serve(createModule);
```

```js
// The page
import { CosimClient, ensureCrossOriginIsolated } from './cuprite/client.js';
if (await ensureCrossOriginIsolated('./coi-sw.js')) {
  const client = new CosimClient({
    createWorker: () => new Worker('./worker.js', { type: 'module' }),
    onSample: (time, reads) => { /* reads.out: the voltage of the pin "out" */ },
    onEnd: ({ status, error }) => { /* the run ended: start it again with client.start() */ },
  });
  client.start({ values: { supply: 5 }, speed: 1 });
  slider.oninput = () => client.set('supply', +slider.value);
}
```

The page serves `client.js`, `layout.js` and `worker.js` of `js/` under `cuprite/`, and
`coi-sw.js` beside the page. `js/` is next to the `Cargo.toml` of this crate, which
`cargo metadata` finds for the version in `Cargo.lock`; the JavaScript must be of the same
version as the crate:

```sh
cargo metadata --format-version 1 \
  | jq -r '.packages[] | select(.name == "cuprite_wire_web") | .manifest_path'
```

The deck runs a transient analysis as long as the page may run, with `.save none` so that
ngspice keeps no results, and refers to no file: the module has its own file system, so models
are written into the deck (`sim_model: inline`). The guide
[Co-simulation in a browser](https://github.com/hyranno/cuprite_wire/blob/main/doc/web.md) has the
details, and the example
[`examples/web_backup_supply`](https://github.com/hyranno/cuprite_wire/tree/main/examples/web_backup_supply)
a complete page.

## Building

The module links `libngspice.a` built with Emscripten (`tools/build_ngspice_wasm.sh` in the
repository of cuprite_wire), found in the directory `CUPRITE_NGSPICE_WASM_DIR`. The program needs
link arguments that Cargo does not pass on from a library: the build script of the program passes
them from this crate:

```rust,ignore
// build.rs of the program
fn main() {
    let args = std::env::var("DEP_CUPRITE_WIRE_WEB_LINK_ARGS").unwrap_or_default();
    for arg in args.split('\t').filter(|arg| !arg.is_empty()) {
        println!("cargo::rustc-link-arg-bins={arg}");
    }
}
```

```sh
CUPRITE_NGSPICE_WASM_DIR=.../src/.libs cargo build --release --target wasm32-unknown-emscripten
```

The page must be cross-origin isolated for the shared memory between the page and the worker.
On a host that cannot set the headers (e.g. GitHub Pages), `ensureCrossOriginIsolated` registers
`js/coi-sw.js` as a Service Worker adding them, and reloads the page once.

## License

MIT. The module built with ngspice is also under the licenses of ngspice: mainly the Modified BSD
license, and the LGPL for some parts (`numparam`, and KLU when built with it).

[`probe`]: https://docs.rs/cuprite_wire_web/latest/cuprite_wire_web/fn.probe.html
[`WebPanel`]: https://docs.rs/cuprite_wire_web/latest/cuprite_wire_web/struct.WebPanel.html
