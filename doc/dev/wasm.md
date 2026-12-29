# ngspice in WebAssembly

How to build ngspice for `wasm32-unknown-emscripten` and link it into a Rust program using
`SharedNgspice`, with what was observed doing it. Why the program and ngspice are one module, and
how `spice::shared` links it, is in [`design.md`](design.md#4-co-simulation-in-webassembly)
section 4.

Observed with ngspice 44.2, Emscripten 7.0.1 and Node 24, as in the devcontainer.

## 1. Building `libngspice.a`

```sh
tools/build_ngspice_wasm.sh            # writes target/ngspice-wasm/src/.libs/libngspice.a
tools/build_ngspice_wasm.sh --klu      # with the KLU solver, in target/ngspice-wasm-klu
```

The script copies an ngspice source release (by default `/opt/ngspice-src`, which the devcontainer
unpacks) and builds it with `emconfigure` / `emmake` in about 80 seconds. The library is about
9 MB, and is not committed or packaged. What each step works around:

- **`-fwasm-exceptions`** in `CFLAGS`, `CXXFLAGS` and `LDFLAGS`. Rust's emscripten target uses
  WebAssembly exceptions, and so the WebAssembly form of `setjmp` / `longjmp` that ngspice uses
  for its errors. Built with Emscripten's default (JavaScript) form, the Rust program fails to link
  with `undefined symbol: emscripten_longjmp`.
- **A static library from `--with-ngshared`.** The shared library's interface (`sharedspice.h`)
  is only compiled with `--with-ngshared`, which builds `libngspice` with libtool's `-shared`;
  Emscripten's libtool refuses it. The script rewrites `libngspice_la_CFLAGS` and
  `libngspice_la_LDFLAGS` in `src/Makefile` to `-static` (and checks that it did), and passes
  `STATIC=-static` to `make`.
- **`cp -a`**, keeping the timestamps of the source tree. With `cp -r`, `configure.ac` looks newer
  than `configure` and `make` reruns automake, which fails.
- **`-Wno-invalid-specialization`** for C++ (HICUM's `cppduals` specializes `std::is_compound`,
  an error in recent clang).
- **Disabled parts**: XSPICE and OSDI load shared libraries, OpenMP needs threads, and X11,
  readline and FFTW are not available.
- **`CKTminBreak` of the build without XSPICE.** ngspice takes time points asked for within
  `CKTminBreak` of each other as one. With XSPICE that is `1e-10` of the largest time step; without it,
  `5e-5`: 0.5 ns for `tran 10u`, 50 ns for `tran 1m`, longer than the edges of a co-simulated output,
  which were then cut off or late. `.options minbreak` does not change it for the `tran` command
  ([`spice_netlist_format.md`](spice_netlist_format.md#63-callbacks-for-co-simulation) section 6.3),
  so the script writes the value of the XSPICE build into `dctran.c`, and fails if the lines are not
  there (another version of ngspice). Checked by the mode `close` of `panel_check`.
- **A writable Emscripten cache.** `emcc` writes to its cache when it links (generated JavaScript
  and symbol lists), even when the system libraries are already there. In the devcontainer the
  cache is in `/opt/emsdk` and writable by root; where it is not (a sandbox), copy it and set
  `EM_CACHE` to the copy. `emsdk_env.sh` sets `EM_CACHE` itself, so set it again after sourcing
  it; the devcontainer puts Emscripten on `PATH` without it.

## 2. Linking it into a Rust program

A program using `SharedNgspice` built for `wasm32-unknown-emscripten` links the library with a
build script:

```rust
fn main() {
    let dir = "/path/to/target/ngspice-wasm/src/.libs";
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static=ngspice");
    // HICUM is C++: link Emscripten's C++ runtime.
    println!("cargo:rustc-link-arg=-sDEFAULT_TO_CXX");
    // Let the heap grow: ngspice needs more than the fixed default.
    println!("cargo:rustc-link-arg=-sALLOW_MEMORY_GROWTH=1");
}
```

and builds with `cargo build --release --target wasm32-unknown-emscripten`, which writes
`<name>.js` and `<name>.wasm`; `node <name>.js` runs it. The decks are written to Emscripten's
in-memory file system (`/tmp`), which works without options.

Checked this way with ngspice 44.2 and Emscripten 7.0.1 (a deck with a control and a model reading a
pin, in Node): a run, a panic of the model unwinding through the callbacks to `run_with` as on native
targets, and a run in the same module after an error ngspice cannot recover from (`ngSpice_Init`
again).

The module's file system (Emscripten's MEMFS) holds only what the program writes. A deck
including a library by its path on the build machine (`spice_part!` with the default
`sim_model: include`) fails in the module with `Could not find include file`; the example writes
its models into the deck with `sim_model: inline`.

A program using `cuprite_wire_web` gets the library and these arguments from that crate
(`CUPRITE_NGSPICE_WASM_DIR` and `DEP_CUPRITE_WIRE_WEB_LINK_ARGS`, see its README), with those
making a module for its worker (`-sMODULARIZE=1 -sEXPORT_ES6=1 -sEXIT_RUNTIME=1` and its
`--js-library`).

### 2.1 Checking `cuprite_wire_web` in Node

```sh
cargo xtask wasm
```

builds `libngspice.a` if `target/ngspice-wasm` has none newer than the script (or uses
`CUPRITE_NGSPICE_WASM_DIR`), builds the example `panel_check` of `crates/web` and the program of
`examples/web_backup_supply` for `wasm32-unknown-emscripten`, puts that example's page together in
`target/web/web_backup_supply/`, and runs `crates/web/tests/node/client.test.mjs`,
`crates/web/tests/node/panel.test.mjs` and `examples/web_backup_supply/tests/site.test.mjs` with
`node --test`. The first needs no module (`node --test crates/web/tests/node/client.test.mjs` runs it
alone): it gives `CosimClient` a fake worker and writes the readings into the shared memory itself,
checking that a reading the worker is writing over is dropped, that the readings lost are counted, and
what `start` and `stop` in its callbacks do. The second runs `panel_check` in a worker thread with
`CosimClient`, checking the readings, the pace at real time, a value changed and a pause during the
run, the end after a panic (waiting with `Atomics.wait`) and after an error of ngspice, and a new run
after `stop`. The third checks that the files the page's scripts import are in the page, and runs the
example's circuit. Node reads a `.js` file as CommonJS outside a package of ES modules:
`crates/web/js/package.json` declares one for the crate's scripts, and the test copies the module
built by Emscripten as `.mjs`.

It also builds a program with `cuprite_wire_web` as it is published (`xtask/src/packaged_web.rs`): it
packages the crate with `cargo package`, unpacks it in `target/packaged-web/` and builds `panel_check`
as the program of another workspace, with the build script of `examples/web_backup_supply`. The published
crate has no `examples/` and `tests/`, and Cargo refuses some instructions of a build script for targets
the package lacks (`cargo::rustc-link-arg-examples` without an example is an error), which a build in the
repository does not show. The package is made from a copy of the files git tracks, so a new file has to be
added to git (`git add`) to be in it. The program uses the `cuprite_wire` of the repository, as the version may
not be on crates.io yet.

### 2.2 CI and GitHub Pages

The `wasm` job of the CI workflow runs `cargo xtask wasm`, and the Pages workflow
(`.github/workflows/pages.yml`) runs it on every push to `main` and publishes `target/web` on
GitHub Pages (the example at `https://hyranno.github.io/cuprite_wire/web_backup_supply/`; the
repository's Pages deploy from GitHub Actions). Both set up Emscripten and `libngspice.a` with the
composite action `.github/actions/setup-wasm`, which reads the versions of Emscripten and ngspice
(and the checksum of the ngspice release) from the `ARG` lines of `.devcontainer/Dockerfile` and
caches both: updating them there updates CI.

## 3. The KLU solver

ngspice 44.2 compiles KLU by default but uses it only when a deck sets `.options klu`; Sparse 1.3
is the default solver. The script builds without KLU (`--disable-klu`) unless given `--klu`: KLU
is under the LGPL 2.1 (as is `numparam`, which is always built), adds about 0.4 MB to the
`.wasm`, and was not faster for the circuits of the co-simulation.

Measured with a circuit of about 50 nodes (a supply with a cable of 8 RLC sections, a diode OR
with a battery model, a regulator of an error amplifier and an NPN, and a downstream RC), 1 s of
transient analysis through the sync interface with a breakpoint at every read, `.save none`, in
Node. Speed is simulated time over wall time:

| condition | Sparse | KLU (`.options klu`) |
|---|---|---|
| step 1 ms, read every 1 ms | 5.8 to 7.1 | 6.3 to 6.5 |
| step 0.1 ms, read every 0.1 ms | 1.8 | 1.6 |
| read every 1 ms, a value changed every 10 ms | 4.1 to 4.4 | 3.5 to 3.7 |
| read every 1 ms, a value changed every 1 ms | 0.43 | 0.37 |
| step 10 µs, read every 1 ms | 0.9 | 0.8 |

A library built with KLU but run without `.options klu` was as fast as one without it.
