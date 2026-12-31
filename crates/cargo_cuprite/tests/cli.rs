//! Runs the program, for what depends on its environment.

use std::{path::Path, process::Command};

const NETLIST: &str = r#"(export (version "E")
  (components
    (comp (ref "R1") (value "1k") (footprint "Std:R") (sheetpath (names "/") (tstamps "/")) (tstamps "a")))
  (nets (net (code "1") (name "A") (node (ref "R1") (pin "1")))))"#;

/// [`NETLIST`] whose net has a net class.
const CLASS_NETLIST: &str = r#"(export (version "E")
  (components
    (comp (ref "R1") (value "1k") (footprint "Std:R") (sheetpath (names "/") (tstamps "/")) (tstamps "a")))
  (nets (net (code "1") (name "A") (class "HV") (node (ref "R1") (pin "1")))))"#;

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
    let check = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cuprite"))
            .args(["cuprite", "check-footprints", "a.net"])
            .args(arguments)
            .current_dir(&dir)
            .env("CARGO_HOME", dir.join("home"))
            .env_remove("KICAD10_FOOTPRINT_DIR")
            .env_remove("KICAD9_FOOTPRINT_DIR")
            .output()
            .unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        (output.status.success(), error)
    };
    assert_eq!(check(&[]), (true, String::new()));
    assert_eq!(check(&["--deny-warnings"]), (true, String::new()));

    // A footprint with one more pad, which is a warning.
    let more = "(footprint \"R\" (pad \"1\" smd rect) (pad \"2\" smd rect))";
    std::fs::create_dir_all(dir.join("libs/Std.pretty")).unwrap();
    std::fs::write(dir.join("libs/Std.pretty/R.kicad_mod"), more).unwrap();
    let (success, warning) = check(&["--footprints", "libs"]);
    assert!(success);
    assert!(
        warning.starts_with("warning: a.net: R1: no pin"),
        "{warning}"
    );
    let denied = format!("{warning}error: 1 warning (--deny-warnings)\n");
    assert_eq!(
        check(&["--footprints", "libs", "--deny-warnings"]),
        (false, denied)
    );
}

/// `check-board` compares the board, and warns about the net classes of the project beside it, also when
/// the board differs.
#[test]
fn test_check_board() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("check_board");
    std::fs::create_dir_all(&dir).unwrap();
    let board = |value: &str| {
        format!(
            "(kicad_pcb (version 20260206) (footprint \"Std:R\" (property \"Reference\" \"R1\") \
             (property \"Value\" \"{value}\") (path \"/a\") (attr smd) (pad \"1\" smd rect (net \"A\"))))"
        )
    };
    let project = r#"{"net_settings": {"netclass_patterns": [
        {"netclass": "Used", "pattern": "A"}, {"netclass": "HV", "pattern": "/supply/*"}]}}"#;
    for (name, content) in [
        ("a.net", NETLIST),
        ("class.net", CLASS_NETLIST),
        ("same.kicad_pcb", &board("1k")),
        ("other.kicad_pcb", &board("2k")),
        ("other.kicad_pro", project),
        ("classes.kicad_pcb", &board("1k")),
        ("classes.kicad_pro", project),
        ("broken.kicad_pcb", &board("1k")),
        ("broken.kicad_pro", "("),
    ] {
        std::fs::write(dir.join(name), content).unwrap();
    }
    let check_with = |options: &[&str], netlist: &str, board: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-cuprite"))
            .args(["cuprite", "check-board", netlist, board])
            .args(options)
            .current_dir(&dir)
            .output()
            .unwrap();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        (
            output.status.success(),
            text(&output.stdout),
            text(&output.stderr),
        )
    };
    let check = |netlist: &str, board: &str| check_with(&[], netlist, board);
    let run = |board: &str| check("a.net", board);
    let same = |board: &str| format!("{board}: the board is that of the netlist\n");
    let unused = |project: &str| {
        format!(
            "warning: {project}: the pattern \"/supply/*\" of the net class \"HV\" is for no net of the \
             netlist: its rules have no effect\n"
        )
    };
    assert_eq!(
        run("same.kicad_pcb"),
        (true, same("same.kicad_pcb"), String::new())
    );
    assert_eq!(
        run("classes.kicad_pcb"),
        (true, same("classes.kicad_pcb"), unused("classes.kicad_pro"))
    );
    let (success, out, error) = run("other.kicad_pcb");
    assert!(!success);
    assert_eq!(out, "");
    let difference = "R1: the value is \"2k\" on the board, \"1k\" in the netlist\n";
    assert!(
        error.starts_with(&unused("other.kicad_pro")) && error.ends_with(difference),
        "{error}"
    );
    // With `--deny-warnings`, a warning alone fails too; the differences are reported as without it.
    let denied = |board: &str| check_with(&["--deny-warnings"], "a.net", board);
    assert_eq!(denied("same.kicad_pcb"), run("same.kicad_pcb"));
    assert_eq!(denied("other.kicad_pcb"), run("other.kicad_pcb"));
    let error = unused("classes.kicad_pro") + "error: 1 warning (--deny-warnings)\n";
    assert_eq!(
        denied("classes.kicad_pcb"),
        (false, same("classes.kicad_pcb"), error)
    );
    let (success, _, error) = run("broken.kicad_pcb");
    assert!(success);
    assert!(
        error.starts_with("warning: ") && error.contains("not a KiCad project"),
        "{error}"
    );
    // Net classes of the netlist that the project does not have.
    let (success, _, error) = check("class.net", "same.kicad_pcb");
    assert!(success);
    assert!(error.contains("there is no project"), "{error}");
    let (success, _, error) = check("class.net", "classes.kicad_pcb");
    assert!(success);
    let pattern = r#"Add the pattern {"netclass":"HV","pattern":"A"}"#;
    assert!(error.contains(pattern), "{error}");
}
