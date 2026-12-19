//! Runs the program, for what depends on its environment.

use std::{path::Path, process::Command};

const NETLIST: &str = r#"(export (version "E")
  (components
    (comp (ref "R1") (value "1k") (footprint "Std:R") (sheetpath (names "/") (tstamps "/")) (tstamps "a")))
  (nets (net (code "1") (name "A") (node (ref "R1") (pin "1")))))"#;

/// The macros find the libraries of KiCad with `[env]` of `.cargo/config.toml`, and so does the check.
#[test]
fn test_footprint_dir_of_cargo_config() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("footprint_dir_of_cargo_config");
    for (name, content) in [
        (
            ".cargo/config.toml",
            "[env]\nKICAD10_FOOTPRINT_DIR = { value = \"kicad\", relative = true }\n",
        ),
        (
            "kicad/Std.pretty/R.kicad_mod",
            "(footprint \"R\" (pad \"1\" smd rect))",
        ),
        ("a.net", NETLIST),
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-cuprite"))
        .args(["cuprite", "check-footprints", "a.net"])
        .current_dir(&dir)
        .env("CARGO_HOME", dir.join("home"))
        .env_remove("KICAD10_FOOTPRINT_DIR")
        .env_remove("KICAD9_FOOTPRINT_DIR")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    assert_eq!(error, "");
}
