//! Links ngspice and gives the link arguments of the program to the crates depending on this one.
//!
//! For `wasm32-unknown-emscripten`, the program needs `libngspice.a` (built with
//! `tools/build_ngspice_wasm.sh`, in the directory `CUPRITE_NGSPICE_WASM_DIR`) and the link
//! arguments below. Cargo passes the library on to the program, but not link arguments: they reach
//! this crate's own examples only, and the build script of a crate depending on this one as
//! `DEP_CUPRITE_WIRE_WEB_LINK_ARGS` (separated by tabs), to pass on with `cargo::rustc-link-arg`.

use std::{env, path::Path};

/// The environment variable naming the directory of `libngspice.a`.
const NGSPICE_DIR: &str = "CUPRITE_NGSPICE_WASM_DIR";

fn main() {
    println!("cargo::rerun-if-env-changed={NGSPICE_DIR}");
    println!("cargo::rerun-if-changed=js/library.js");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("emscripten") {
        // The crate builds on other targets for its documentation and tests, without ngspice.
        println!("cargo::metadata=link_args=");
        return;
    }
    let Some(dir) = env::var_os(NGSPICE_DIR) else {
        panic!(
            "set {NGSPICE_DIR} to the directory of libngspice.a built for WebAssembly \
             (tools/build_ngspice_wasm.sh in the repository of cuprite_wire)"
        );
    };
    let dir = Path::new(&dir);
    let ngspice = dir.join("libngspice.a");
    assert!(
        ngspice.is_file(),
        "{NGSPICE_DIR} has no libngspice.a: {}",
        dir.display()
    );
    // A library built again is linked again.
    println!("cargo::rerun-if-changed={}", ngspice.display());
    println!("cargo::rustc-link-search=native={}", dir.display());
    println!("cargo::rustc-link-lib=static=ngspice");

    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("js/library.js");
    let args = [
        // ngspice's C++ part (HICUM) needs the C++ runtime.
        "-sDEFAULT_TO_CXX",
        // ngspice needs more than the fixed default heap.
        "-sALLOW_MEMORY_GROWTH=1",
        // A module the worker (js/worker.js) imports and instantiates with its options.
        "-sMODULARIZE=1",
        "-sEXPORT_ES6=1",
        // Calls `onExit` with the exit status of `main` (worker.js tells the page).
        "-sEXIT_RUNTIME=1",
        // The functions the panel calls (src/host.rs).
        "--js-library",
        library.to_str().expect("the path of the crate is UTF-8"),
    ];
    // The published crate has no examples, and Cargo refuses the arguments for them there.
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    if examples.is_dir() {
        println!("cargo::rerun-if-changed=examples");
        for arg in args {
            println!("cargo::rustc-link-arg-examples={arg}");
        }
    }
    println!("cargo::metadata=link_args={}", args.join("\t"));
}
