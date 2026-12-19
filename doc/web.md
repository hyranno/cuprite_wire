# Co-simulation in a Browser

The crate `cuprite_wire_web` runs a circuit in a browser: the circuit, its Rust models and ngspice
are built for `wasm32-unknown-emscripten` as one WebAssembly module, which runs in a Web Worker at
a speed relative to real time while the page changes values of the circuit and shows the voltages
of its nodes. It is meant for a circuit whose design is done: develop and test it on the desktop
as usual, then put it on a web page (e.g. on GitHub Pages) for others to try.

The example
[`examples/web_backup_supply/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/web_backup_supply)
in the repository is a complete page: a supply backed up by a battery, where the page sets the supply,
the battery, the load and a compensation jumper.

## 1. The program

The program is the test bench as on the desktop, with one [`CosimDevice`] standing for the page:
its controls ([`CosimDevice::control`]) are the values the page sets, and its inputs read the
nodes to show (`cuprite_wire_web::probe()`, which does not load them). Its model is a `WebPanel`,
which reads every pin of the device at a fixed interval of simulated time:

```rust,ignore
use cuprite_wire::spice::cosim::{ControlCharacteristics, CosimDevice, DeviceModels};
use cuprite_wire_web::{WebPanel, probe};

fn panel() -> CosimDevice {
    // The supply voltage from the page, starting at 12 V; each change ramps in 1 ms.
    CosimDevice::new("panel")
        .control("supply", ControlCharacteristics::new(1e-3).with_initial(12.0))
        .input("out", probe())
}

fn main() {
    let deck = bench(); // the circuit with panel() in it, as a deck (below)
    let mut panel = WebPanel::new(&panel(), 1e-3); // read every millisecond
    deck.run_with(DeviceModels::new().with("panel", &mut panel)).unwrap();
}
```

A control is an ideal voltage source: a value that is not a voltage (a resistance, a current, a
switch) is read by a behavioral source or a switch of the circuit, as the example's models do.
Its transition time is the same for every change, so a slider moved a little does not make an
edge sharper than a large change would.

The deck:

- runs a transient analysis as long as the page may run (e.g. `tran 1m 3600` for an hour). The
  maximum step is the first value: a smaller one makes the run slower, and the interval of the
  panel already puts a breakpoint at every reading;
- has `.save none` (`.directive(".save none")`), so that ngspice keeps no results: the page has
  read them, and a run keeping them uses up the memory of the module (2 GB) within minutes;
- refers to no file. The module has its own file system, holding only the files the program
  writes: give `spice_part!` and `kicad_part!` models `sim_model: inline`, and do not
  `.include` libraries (the basic parts of `cuprite_wire` are fine).

XSPICE is not built into the WebAssembly ngspice: the parts using code models (IBIS models,
`d_cosim`, digital models of `spice::xspice`) cannot run in the browser.

`WebPanel::new` panics outside `wasm32-unknown-emscripten`. To test the circuit natively, run the
same deck with another model in place of the panel (the example's `src/tests.rs`).

### 1.1 Pace and lag

The panel waits at each reading until it is due at the speed the page asks for (simulated time
over wall time; 0 pauses). A reading later than its lag limit (`WebPanel::with_lag_limit`,
0.2 s by default) does not make the run catch up: the pace moves on, and the page is told how far
it has moved in all. A value set by the page takes effect at the next reading.

What slows the run down most is changing values: every change makes ngspice take small steps
again (an edge ringing in an LC circuit). The page passes the values once a frame (the latest of
each), and the panel only applies those that changed.

## 2. Building

You need:

- Rust's target `wasm32-unknown-emscripten` (`rustup target add wasm32-unknown-emscripten`) and
  [Emscripten](https://emscripten.org/) (the devcontainer of the repository has both);
- ngspice built with Emscripten as a static library: in the repository of cuprite_wire,
  `tools/build_ngspice_wasm.sh` builds it from an ngspice source release into
  `target/ngspice-wasm/src/.libs/libngspice.a` (see [`doc/dev/wasm.md`](dev/wasm.md)).

The build script of the program passes on the link arguments of `cuprite_wire_web` (Cargo does
not pass a library's link arguments to the program):

```rust,ignore
// build.rs
fn main() {
    let args = std::env::var("DEP_CUPRITE_WIRE_WEB_LINK_ARGS").unwrap_or_default();
    for arg in args.split('\t').filter(|arg| !arg.is_empty()) {
        println!("cargo::rustc-link-arg-bins={arg}");
    }
}
```

and `CUPRITE_NGSPICE_WASM_DIR` names the directory of `libngspice.a`:

```sh
CUPRITE_NGSPICE_WASM_DIR=/path/to/libs cargo build --release --target wasm32-unknown-emscripten
```

This writes `<name>.js` and `<name>.wasm` into `target/wasm32-unknown-emscripten/release/`.
The `.wasm` is about 5 MB (1.8 MB compressed).

## 3. The page

The page serves:

| File | What it is |
|---|---|
| `<name>.js`, `<name>.wasm` | the module built from the program |
| `worker.js` | the Web Worker: three lines starting the module (below) |
| `cuprite/client.js`, `cuprite/layout.js`, `cuprite/worker.js` | the JavaScript of `cuprite_wire_web` (its `js/`) |
| `coi-sw.js` | the Service Worker of `cuprite_wire_web`, beside the page (its scope is its directory) |
| the page | its HTML and script, using `CosimClient` |

```js
// worker.js
import createModule from './circuit.js';
import { serve } from './cuprite/worker.js';
serve(createModule);
```

```js
// The page's script (a module)
import { CosimClient, ensureCrossOriginIsolated } from './cuprite/client.js';

if (await ensureCrossOriginIsolated('./coi-sw.js')) {
  const client = new CosimClient({
    createWorker: () => new Worker('./worker.js', { type: 'module' }),
    onSample: (time, reads) => { /* each reading: reads.out is the voltage of the pin "out" */ },
    onFrame: ({ time, lag, shifted, dropped }) => { /* once a frame: draw */ },
    onEnd: ({ status, error, stderr }) => { /* the program ended (an error of ngspice, a panic) */ },
  });
  client.start({ values: { supply: 5 }, speed: 1 });
  slider.oninput = () => client.set('supply', Number(slider.value));
}
```

`client.js` documents the options and methods of `CosimClient`. In short: `start` runs the
program in a new worker (the values given start the controls at time 0, the others start at their
initial value), `set` sets a control by name, `setSpeed` changes the speed (0 pauses, `Infinity`
runs as fast as it can), and `stop` ends the run. A run that ended (or was stopped) is started
again with `start`, from time 0: ngspice cannot be reset within a module.

### 3.1 Where `js/` is

The JavaScript comes with the crate: `js/` is next to the `Cargo.toml` of `cuprite_wire_web`, in
the directory where Cargo keeps it (for a dependency from crates.io, under
`~/.cargo/registry/src/`). `cargo metadata`, run in the package of the program, gives that
directory for the version in `Cargo.lock`, whether the dependency comes from crates.io, a path,
git or `cargo vendor`. A script building the page copies the files from it:

```sh
manifest=$(cargo metadata --format-version 1 \
  | jq -r '.packages[] | select(.name == "cuprite_wire_web") | .manifest_path')
js=$(dirname "$manifest")/js
mkdir -p www/cuprite
cp "$js/client.js" "$js/layout.js" "$js/worker.js" www/cuprite/
cp "$js/coi-sw.js" www/
```

Without `jq`, Node reads the same JSON:

```sh
cargo metadata --format-version 1 | node -e 'console.log(JSON.parse(require("fs").readFileSync(0))
  .packages.find((p) => p.name === "cuprite_wire_web").manifest_path)'
```

The JavaScript must be of the same version as the crate the module is built with: copy it each
time the page is built rather than once. The module checks it: with JavaScript of another
version, the run ends as it starts, with status 101 and the versions in the `stderr` of `onEnd`. The
other files of `js/` are not for the page: `library.js` is linked into the module (it is among the
link arguments of section 2) and `package.json` marks the files as modules for Node.

### 3.2 Cross-origin isolation

The page and the worker share memory (`SharedArrayBuffer`), which browsers allow only in a page
that is cross-origin isolated: served with the headers

```text
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

On a host that cannot set them (GitHub Pages), `ensureCrossOriginIsolated` registers `coi-sw.js`
as a Service Worker adding them to every response, and reloads the page once. Service Workers
need HTTPS or `localhost`: to try a page on your machine, serve its directory, e.g. with
`python3 -m http.server`, and open `http://localhost:8000/`. Resources from other origins (images,
scripts) need to allow it (`Cross-Origin-Resource-Policy` or CORS); keep them on the same host.

## 4. Licenses

The module contains ngspice, under its own licenses: mainly the Modified BSD license, and the
LGPL (version 2 or later) for `numparam`, which is always built in (and the LGPL 2.1 for KLU,
when built with `tools/build_ngspice_wasm.sh --klu`). Publishing the module distributes them:

- keep ngspice's copyright notices and license (its `COPYING`) with the page, e.g. a page or a
  file linked from it;
- the LGPL lets its users replace the library: as the module is linked statically, make the
  program's source (or its object files) and the way to build it available, so that the module
  can be linked again with a changed ngspice. An open-source program whose repository has the
  build steps does this.

This is a summary, not legal advice: the license texts decide.

[`CosimDevice`]: https://docs.rs/cuprite_wire/latest/cuprite_wire/spice/cosim/struct.CosimDevice.html
[`CosimDevice::control`]: https://docs.rs/cuprite_wire/latest/cuprite_wire/spice/cosim/struct.CosimDevice.html#method.control
