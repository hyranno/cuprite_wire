use std::sync::atomic::{AtomicUsize, Ordering};

use super::{diagnostics::normalize, library::MAX_LIBRARY_FILES, *};
use crate::{
    deferred::ExternalLibrary,
    spice_lib::spice_path,
    test_util::{fixture_resolver, pairs, strings},
};

/// The pins of a TPS3899-like symbol: neither the order nor all names match VSUP01's ports
/// (`CTR CTS GND RESET_B SENSE VDD`).
fn symbol_pins() -> Vec<PartPin> {
    ["CTR", "CTS", "GND", "VDD", "SENSE", "RESET_N"]
        .iter()
        .enumerate()
        .map(|(i, name)| PartPin {
            id: (i + 1).to_string(),
            name: Some(name.to_string()),
        })
        .collect()
}

const VSUP_PINS: &[(&str, &str)] = &[
    ("1", "CTR"),
    ("2", "CTS"),
    ("3", "GND"),
    ("4", "VDD"),
    ("5", "SENSE"),
    ("6", "RESET_B"),
];

fn vsup(pins: &[(&str, &str)]) -> ModelBinding {
    ModelBinding {
        library: "models/vsup01.lib".into(),
        name: "vsup01".into(),
        pins: pairs(pins),
        ..Default::default()
    }
}

fn run(
    bindings: &[ModelBinding],
    pins: &[PartPin],
    mode: ModelMode,
) -> Result<Elements, BindingError> {
    let options = BindOptions {
        pins: PartPins::Given(pins),
        strict: true,
        internal_connections: &[],
        mode,
    };
    bind(bindings, &options, &mut fixture_resolver())
}

fn error(bindings: &[ModelBinding]) -> (usize, BindingField, String) {
    let e = run(bindings, &symbol_pins(), ModelMode::Include).unwrap_err();
    (e.element, e.field, e.error.message)
}

#[test]
fn test_subckt() {
    let mut binding = vsup(VSUP_PINS);
    binding.params = pairs(&[("vth", "0.6")]);
    let Elements {
        elements,
        unused_pins: unused,
        ..
    } = run(&[binding.clone()], &symbol_pins(), ModelMode::Include).unwrap();
    let element = &elements[0];
    assert_eq!(element.device, 'X');
    // In the order of the ports, not of the pin numbers.
    assert_eq!(element.nodes, strings(&["1", "2", "3", "6", "5", "4"]));
    assert_eq!(element.args, Args::Fixed("VSUP01 vth=0.6".into()));
    assert_eq!(element.dialect, Dialect::Pspice);
    let info = element.info.as_ref().unwrap();
    assert_eq!(
        info.dialect_reason,
        "detected from `.LIB file` (line 7) of vsup01.lib, `IF(` (line 15) of vsup01.lib, `&` (line 15) of vsup01.lib"
    );
    assert_eq!(info.params, pairs(&[("VTH", "0.5"), ("VDDMIN", "0.8")]));
    assert_eq!(
        element.models,
        vec![ModelDef::Include(
            fixture_resolver().manifest_dir.join("models/vsup01.lib")
        )]
    );
    assert!(unused.is_empty());

    // Inline: the definitions it uses, also from the file included with `.LIB`.
    let Elements { elements, .. } = run(&[binding], &symbol_pins(), ModelMode::Inline).unwrap();
    let names: Vec<&str> = elements[0]
        .models
        .iter()
        .map(|m| match m {
            ModelDef::Inline { name, .. } => name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        [
            "D_VSUP_ESD",
            "VSUP01",
            "VSUP_DRIVE",
            "VSUP_OUTSTAGE",
            "VSUP_RON"
        ]
    );
}

#[test]
fn test_model_and_lenient_pins() {
    let binding = ModelBinding {
        library: "models/clamp.lib".into(),
        name: "CLAMP".into(),
        pins: pairs(&[("2", "a"), ("1", "K")]),
        ..Default::default()
    };
    let pins: Vec<PartPin> = ["1", "2", "3"]
        .iter()
        .map(|id| PartPin {
            id: id.to_string(),
            name: None,
        })
        .collect();
    let options = BindOptions {
        pins: PartPins::Given(&pins),
        strict: false,
        internal_connections: &[],
        mode: ModelMode::Include,
    };
    let Elements {
        elements,
        unused_pins: unused,
        ..
    } = bind(
        std::slice::from_ref(&binding),
        &options,
        &mut fixture_resolver(),
    )
    .unwrap();
    assert_eq!(
        (elements[0].device, &elements[0].nodes),
        ('D', &strings(&["2", "1"]))
    );
    assert_eq!(
        elements[0].info.as_ref().unwrap().model_type.as_deref(),
        Some("d")
    );
    assert_eq!(elements[0].args, Args::Fixed("clamp".into()));
    // KiCad's `Sim.Pins`: the pins that are not mapped are unused.
    assert_eq!(unused, ["3"]);
    // Strict: they must be declared.
    let e = run(std::slice::from_ref(&binding), &pins, ModelMode::Include).unwrap_err();
    assert!(e.error.message.starts_with("pins not mapped to the model: 3; map them in `pins`, or declare them with `unused: [\"3\"]`"), "{}", e.error);
    let mut declared = binding.clone();
    declared.unused = strings(&["3"]);
    assert_eq!(
        run(&[declared], &pins, ModelMode::Include)
            .unwrap()
            .unused_pins,
        ["3"]
    );
    let mut ignored = binding.clone();
    ignored.ignored = strings(&["3"]);
    let ignored = run(&[ignored], &pins, ModelMode::Include).unwrap();
    assert_eq!(ignored.ignored_pins, ["3"]);
    assert!(ignored.unused_pins.is_empty());
    // ... or be connected to a mapped pin inside the part.
    let options = BindOptions {
        pins: PartPins::Given(&pins),
        strict: true,
        internal_connections: &[strings(&["1", "3"])],
        mode: ModelMode::Include,
    };
    assert!(
        bind(
            std::slice::from_ref(&binding),
            &options,
            &mut fixture_resolver()
        )
        .unwrap()
        .unused_pins
        .is_empty()
    );
    // Positional without any mapping.
    let mut positional = binding;
    positional.pins.clear();
    let options = BindOptions {
        pins: PartPins::Given(&pins[..2]),
        strict: false,
        internal_connections: &[],
        mode: ModelMode::Include,
    };
    assert_eq!(
        bind(&[positional], &options, &mut fixture_resolver())
            .unwrap()
            .elements[0]
            .nodes,
        ["1", "2"]
    );
}

#[test]
fn test_unmapped_ports_with_suggestions() {
    let (_, field, message) = error(&[vsup(&VSUP_PINS[..5])]);
    assert_eq!(field, BindingField::Pins);
    assert_eq!(
        message,
        "no pin is mapped to the ports RESET_B of subcircuit VSUP01
pins and ports:
  1 (CTR)          => CTR
  2 (CTS)          => CTS
  3 (GND)          => GND
  4 (VDD)          => VDD
  5 (SENSE)        => SENSE
  6 (RESET_N)      => -
suggested from the names (not applied; check them against the datasheet):
  \"6\" => \"RESET_B\","
    );
    // A pin said to be missing in the model is not suggested.
    for field in [BindingField::Unused, BindingField::Ignored] {
        let mut binding = vsup(&VSUP_PINS[..5]);
        match field {
            BindingField::Unused => binding.unused = strings(&["6"]),
            _ => binding.ignored = strings(&["6"]),
        }
        let (_, _, message) = error(&[binding]);
        assert!(message.starts_with("no pin is mapped"), "{message}");
        assert!(!message.contains("\"6\" => "), "{field:?}: {message}");
    }
    // Without any mapping, every port is suggested.
    let (_, _, message) = error(&[vsup(&[])]);
    assert!(
        message.contains("\"4\" => \"VDD\",\n  \"5\" => \"SENSE\",\n  \"6\" => \"RESET_B\","),
        "{message}"
    );
    assert!(
        normalize("~{RESET}") == "RESET" && normalize("VIN") == "VIN" && normalize("IN+") == "IN+"
    );
}

#[test]
fn test_errors() {
    use BindingField::*;
    let mut pins = VSUP_PINS.to_vec();
    pins[5] = ("6", "RESET_N");
    let (_, field, message) = error(&[vsup(&pins)]);
    assert_eq!(field, Pins);
    assert_eq!(
        message,
        "subcircuit VSUP01 has no port \"RESET_N\"; its ports are CTR CTS GND RESET_B SENSE VDD"
    );
    pins[5] = ("6", "vdd");
    assert_eq!(
        error(&[vsup(&pins)]).2,
        "port VDD is mapped twice (pins \"4\" and \"6\")"
    );
    pins[5] = ("7", "RESET_B");
    assert_eq!(error(&[vsup(&pins)]).2, "the part has no pin \"7\"");
    pins[5] = ("5", "RESET_B");
    assert_eq!(error(&[vsup(&pins)]).2, "pin \"5\" is mapped twice");

    let mut binding = vsup(VSUP_PINS);
    binding.unused = strings(&["6"]);
    assert_eq!(
        error(&[binding]),
        (
            0,
            Unused,
            "pin \"6\" is mapped to a port, so it cannot be unused".into()
        )
    );
    let mut binding = vsup(VSUP_PINS);
    binding.ignored = strings(&["6"]);
    assert_eq!(
        error(&[binding.clone()]),
        (
            0,
            Ignored,
            "pin \"6\" is mapped to a port, so it cannot be ignored".into()
        )
    );
    binding.ignored = strings(&["7"]);
    assert_eq!(
        error(&[binding]),
        (0, Ignored, "the part has no pin \"7\"".into())
    );

    let mut binding = vsup(VSUP_PINS);
    binding.params = pairs(&[("TD", "1m")]);
    assert_eq!(
        error(&[binding.clone()]).2,
        "subcircuit VSUP01 has no parameter \"TD\"; its parameters are VTH=0.5 VDDMIN=0.8"
    );
    binding.params = pairs(&[("VTH", "1 2")]);
    assert_eq!(
        error(&[binding]).2,
        "the value \"1 2\" of VTH cannot be written in a deck"
    );

    let mut binding = vsup(VSUP_PINS);
    binding.name = "VSUP1".into();
    let (_, field, message) = error(&[binding]);
    assert_eq!(field, Name);
    assert!(
        message
            .ends_with("vsup01.lib; similar names: VSUP01; subcircuits not used by others: VSUP01"),
        "{message}"
    );
    let mut binding = vsup(VSUP_PINS);
    binding.library = "models/none.lib".into();
    assert_eq!(error(&[binding]).1, Library);
}

#[test]
fn test_unsupported_models() {
    use BindingField::*;
    let binding = |name: &str| ModelBinding {
        library: "models/vsup_unsupported.lib".into(),
        name: name.into(),
        pins: pairs(&[("1", "IN"), ("2", "OUT")]),
        ..Default::default()
    };
    let pins = &symbol_pins()[..2];
    let error = |binding: ModelBinding| {
        let e = run(&[binding], pins, ModelMode::Include).unwrap_err();
        (e.field, e.error.message)
    };
    assert_eq!(
        error(binding("vsup_digital")),
        (Name, "subcircuit VSUP_DIGITAL has `OPTIONAL:` ports (DPWR, DGND), which ngspice does not support".into())
    );
    assert_eq!(
        error(binding("vsup_locked")),
        (
            Name,
            "subcircuit VSUP_LOCKED is encrypted, which ngspice cannot read; ask the vendor for an unencrypted model"
                .into()
        )
    );
    assert_eq!(
        error(binding("vsup_mixed")),
        (
            Dialect,
            "the library has both PSpice constructs (`IF(` (line 12) of vsup_unsupported.lib) and LTspice \
             constructs (`uplim(` (line 13) of vsup_unsupported.lib); give the dialect with `dialect: pspice` \
             or `dialect: ltspice`"
                .into()
        )
    );
    // The constructs of the other subcircuits do not decide the dialect of one without any.
    let plain = run(&[binding("vsup_plain")], pins, ModelMode::Include).unwrap();
    let info = plain.elements[0].info.as_ref().unwrap();
    assert_eq!(
        (plain.elements[0].dialect, info.dialect_reason.as_str()),
        (
            crate::spice_lib::Dialect::Ngspice,
            "no PSpice or LTspice constructs found"
        )
    );
    let mut given = binding("vsup_mixed");
    given.dialect = DialectOption::Given(crate::spice_lib::Dialect::Ltspice);
    assert_eq!(
        run(&[given], pins, ModelMode::Include).unwrap().elements[0].dialect,
        crate::spice_lib::Dialect::Ltspice
    );

    // `LIMIT` is misread in the other modes, unless the model defines it.
    for dialect in [
        crate::spice_lib::Dialect::Ngspice,
        crate::spice_lib::Dialect::Ltspice,
    ] {
        let mut limit = binding("vsup_limit");
        limit.dialect = DialectOption::Given(dialect);
        let e = run(&[limit], pins, ModelMode::Include).unwrap_err();
        assert_eq!(e.field, Dialect);
        assert!(
            e.error.message.starts_with(
                "the library uses `LIMIT(x, lo, hi)` (line 21 of vsup_unsupported.lib)"
            ),
            "{}",
            e.error.message
        );
        let mut own = binding("vsup_own_limit");
        own.dialect = DialectOption::Given(dialect);
        let elements = run(&[own], pins, ModelMode::Include).unwrap().elements;
        assert_eq!(elements[0].dialect, dialect);
        let info = elements[0].info.as_ref().unwrap();
        assert_eq!(info.params, pairs(&[("LO", "0")]));
        assert_eq!(info.instance_params, Some(strings(&["LO", "HI"])));
    }
    let limit = run(&[binding("vsup_limit")], pins, ModelMode::Include).unwrap();
    assert_eq!(limit.elements[0].dialect, crate::spice_lib::Dialect::Pspice);

    // `.LIB file` is read only in the PSpice mode.
    let mut ngspice = vsup(VSUP_PINS);
    ngspice.dialect = DialectOption::Given(crate::spice_lib::Dialect::Ngspice);
    let e = run(&[ngspice.clone()], &symbol_pins(), ModelMode::Include).unwrap_err();
    assert_eq!(e.field, Dialect);
    assert!(
        e.error
            .message
            .starts_with("the library includes \"vsup01_aux.lib\" with `.LIB`"),
        "{}",
        e.error
    );
    assert!(run(&[ngspice], &symbol_pins(), ModelMode::Inline).is_ok());
}

/// Binds the model `name` of `top.lib`, with the pins `1` and `2` on its ports `ports`, for a library of
/// `files` written to a directory of this `test`.
fn bind_files(
    test: &str,
    files: &[(&str, &str)],
    name: &str,
    ports: [&str; 2],
    device: Option<&'static str>,
    mode: ModelMode,
) -> Result<ElementDef, String> {
    // Another directory each time, since what is read from a path is cached.
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name_of_dir = format!("cuprite_{test}_{}_{count}", std::process::id());
    let dir = std::env::temp_dir().join(name_of_dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let binding = ModelBinding {
        library: dir.join("top.lib").to_str().unwrap().into(),
        name: name.into(),
        pins: pairs(&[("1", ports[0]), ("2", ports[1])]),
        device,
        ..Default::default()
    };
    let result = run(&[binding], &symbol_pins()[..2], mode);
    std::fs::remove_dir_all(&dir).unwrap();
    match result {
        Ok(mut elements) => Ok(elements.elements.remove(0)),
        Err(e) => Err(e.error.message),
    }
}

/// The texts of the definitions copied for `element`.
fn copied(element: &ElementDef) -> Vec<&str> {
    (element.models.iter())
        .map(|m| match m {
            ModelDef::Inline { text, .. } => text.as_str(),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn test_model_and_subckt_of_one_name() {
    const MODEL: &str = ".MODEL D4148 D(Is=1n)\n";
    const SUBCKT: &str = ".SUBCKT D4148 1 2\nD1 1 2 D4148\nR1 1 2 1k\n.ENDS\n";
    for text in [format!("{MODEL}{SUBCKT}"), format!("{SUBCKT}{MODEL}")] {
        let bind = |device, mode| {
            bind_files(
                "one_name",
                &[("top.lib", &text)],
                "d4148",
                ["1", "2"],
                device,
                mode,
            )
        };
        // Neither is taken silently, whichever is first.
        let e = bind(None, ModelMode::Include).unwrap_err();
        assert!(
            e.contains("both a .model and a .subckt")
                && e.contains("`device: D`")
                && e.contains("`device: SUBCKT`"),
            "{e}"
        );
        let model = bind(Some("D"), ModelMode::Include).unwrap();
        assert_eq!(model.device, 'D');
        let subckt = bind(Some(SUBCKT_DEVICE), ModelMode::Include).unwrap();
        assert_eq!(subckt.device, 'X');
    }
}

#[test]
fn test_copied_definitions_of_one_name() {
    let copy = |files: &[(&str, &str)]| {
        bind_files(
            "copied_names",
            files,
            "top",
            ["a", "b"],
            None,
            ModelMode::Inline,
        )
    };
    // The `.model` that the `.subckt` of the same name uses.
    let element = copy(&[(
        "top.lib",
        ".subckt top a b\nD1 a b top\n.ends\n.model top D(Is=1n)\n",
    )]);
    // It is ambiguous without a device.
    assert!(element.unwrap_err().contains("both"));
    let used =
        ".subckt top a b\nX1 a b x\n.ends\n.subckt x a b\nD1 a b x\n.ends\n.model x D(Is=1n)\n";
    let element = copy(&[("top.lib", used)]).unwrap();
    let texts = copied(&element);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts.contains(&".model x D(Is=1n)\n"), "{texts:?}");
    // ngspice reads the last of several `.param`s and `.func`s, but the first `.model` and `.subckt`.
    let twice = "\
.subckt top a b\nR1 a b {f(r)}\nD1 a b d\nX1 a b x\n.ends
.param r=1k\n.param r=2k\n.func f(x) {x*1}\n.func f(x) {x*2}
.model d D(Is=1n)\n.model d D(Is=2n)
.subckt x a b\nR1 a b 1\n.ends\n.subckt x a b\nR1 a b 2\n.ends\n";
    let element = copy(&[("top.lib", twice)]).unwrap();
    let texts = copied(&element);
    assert_eq!(
        texts[..4],
        [
            ".model d D(Is=1n)\n",
            ".func f(x) {x*2}\n",
            ".param r=2k\n",
            ".subckt top a b\nR1 a b {f(r)}\nD1 a b d\nX1 a b x\n.ends\n"
        ]
    );
    assert_eq!(texts[4], ".subckt x a b\nR1 a b 1\n.ends\n");
    // In two files, the first and the last depend on the place of the `.include`.
    let files = |inner| {
        [
            (
                "top.lib",
                ".include \"in.lib\"\n.subckt top a b\nD1 a b d\n.ends\n.model d D(Is=1n)\n",
            ),
            ("in.lib", inner),
        ]
    };
    let e = copy(&files(".model d D(Is=2n)\n")).unwrap_err();
    assert!(e.contains("d is defined differently in"), "{e}");
    assert!(copy(&files(".model d D(Is=1n)\n")).is_ok());
}

#[test]
fn test_conditional_definitions() {
    let bind = |files: &[(&str, &str)], name, ports, mode| {
        bind_files("conditional", files, name, ports, None, mode)
    };
    let models =
        ".param sel=2\n.if (sel == 1)\n.model DD D(Is=1f)\n.else\n.model DD D(Is=9n)\n.endif\n";
    let top = [("top.lib", models)];
    // ngspice chooses the `.model`; a copy would always be the first one.
    assert!(bind(&top, "DD", ["A", "K"], ModelMode::Include).is_ok());
    let e = bind(&top, "DD", ["A", "K"], ModelMode::Inline).unwrap_err();
    assert!(
        e.contains("DD is defined in an `.if` of") && e.contains("`sim_model: include`"),
        "{e}"
    );
    // One that is used, with the `.if` around the `.include`.
    let files = [
        (
            "top.lib",
            ".if(1)\n.include \"d.lib\"\n.endif\n.subckt S a b\nD1 a b DD\n.ends\n",
        ),
        ("d.lib", ".model DD D(Is=1f)\n"),
    ];
    let e = bind(&files, "S", ["a", "b"], ModelMode::Inline).unwrap_err();
    assert!(e.contains("DD is defined in an `.if` of"), "{e}");
    // Those after the `.endif` and in the body of a subcircuit are copied.
    let after = ".if (1)\n.param x=1\n.endif\n.subckt S a b\n.if (1)\nR1 a b 1k\n.endif\n.ends\n";
    assert!(bind(&[("top.lib", after)], "S", ["a", "b"], ModelMode::Inline).is_ok());
    // ngspice applies the condition to no other definition.
    let modes = [ModelMode::Include, ModelMode::Inline];
    for used in [
        ".param x=1\n.endif\n.subckt S a b\nR1 a b {x}\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b\nR1 a b\n+ x\n.ends\n",
        ".param x=1\n.endif\n.param y={2*x}\n.subckt S a b\nR1 a b r={y}\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b r={x}\nR1 a b {r}\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b\nB1 a b I=v(a)*x\n.ends\n",
        ".param x=1\n.endif\n.model DD D(Is={x})\n.subckt S a b\nD1 a b DD\n.ends\n",
        ".func x(y) {y}\n.endif\n.subckt S a b\nR1 a b {x(3)}\n.ends\n",
        ".subckt x a b\nR1 a b 1\n.ends\n.endif\n.subckt S a b\nX1 (a, b) x\n.ends\n",
        ".subckt S a b\nR1 a b 1\n.ends\n.endif\n",
    ] {
        for mode in modes {
            let text = format!(".if (1)\n{used}");
            let e = bind(&[("top.lib", &text)], "S", ["a", "b"], mode).unwrap_err();
            assert!(e.contains("ngspice ignores the condition"), "{used}: {e}");
        }
    }
    // A deferred library, when the deck is made.
    let dir = std::env::temp_dir().join(format!("cuprite_deferred_if_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("top.lib");
    std::fs::write(&path, ".if (1)\n.subckt S a b\nR1 a b 1\n.ends\n.endif\n").unwrap();
    let binding = ModelBinding {
        library: LibraryRef::Deferred(DeferredLibrary::Path(path.to_str().unwrap().into())),
        name: "S".into(),
        pins: pairs(&[("1", "a"), ("2", "b")]),
        ..Default::default()
    };
    let e = bind_deferred(&binding, &symbol_pins()[..2], &mut fixture_resolver());
    std::fs::remove_dir_all(&dir).unwrap();
    let e = e.unwrap_err().message;
    assert!(e.contains("ngspice ignores the condition"), "{e}");
    // The same word as something else.
    for unused in [
        ".param x=1\n.endif\n.subckt S a b\nR1 a x 1k\nR2 x b 1k\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b\nR1 a x 1k\nB1 x b I=v(x,b)\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b x=2\nR1 a b {x}\n.ends\n",
        ".param x=1\n.endif\n.subckt S a b\n.param x=2\nR1 a b {x}\n.ends\n",
        ".param x=1\n.endif\n.func f(x) {2*x}\n.subckt S a b\nR1 a b {f(3)}\n.ends\n",
        ".param x=1\n.endif\n.subckt T a b x=2\nR1 a b {x}\n.ends\n.subckt S a b\nX1 a b T x=3\n.ends\n",
        ".subckt x a b\nR1 a b 1\n.ends\n.endif\n.subckt S a b\nR1 a x 1k\nR2 x b 1k\n.ends\n",
    ] {
        for mode in modes {
            let text = format!(".if (1)\n{unused}");
            let result = bind(&[("top.lib", &text)], "S", ["a", "b"], mode);
            assert!(result.is_ok(), "{unused}: {result:?}");
        }
    }
}

#[test]
fn test_unused_and_ignored() {
    let bind = |unused: &[&str], ignored: &[&str]| {
        let binding = ModelBinding {
            library: "models/opamp.lib".into(),
            name: "NONE".into(),
            unused: strings(unused),
            ignored: strings(ignored),
            ..Default::default()
        };
        check_left_out(&binding).map_err(|e| (e.field, e.entry, e.error.message))
    };
    assert_eq!(bind(&["1", "2"], &["3", "4"]), Ok(()));
    let (field, entry, message) = bind(&["1", "2", "1"], &[]).unwrap_err();
    assert_eq!((field, entry), (BindingField::Unused, Some(2)));
    assert_eq!(message, "pin \"1\" is listed twice in `unused`");
    let (field, entry, _) = bind(&[], &["1", "1"]).unwrap_err();
    assert_eq!((field, entry), (BindingField::Ignored, Some(1)));
    let (field, entry, message) = bind(&["1"], &["2", "1"]).unwrap_err();
    assert_eq!((field, entry), (BindingField::Ignored, Some(1)));
    assert!(message.contains("is in `unused` too"), "{message}");
}

#[test]
fn test_utf_16() {
    let dir = std::env::temp_dir().join(format!("cuprite_utf_16_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, to_bytes) in [
        ("le.lib", u16::to_le_bytes as fn(u16) -> [u8; 2]),
        ("be.lib", u16::to_be_bytes),
    ] {
        let path = dir.join(file);
        let text = "\u{feff}.model clamp D\n";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(to_bytes).collect();
        std::fs::write(&path, bytes).unwrap();
        let e = library_definition(&path, "clamp", &mut fixture_resolver()).unwrap_err();
        assert!(e.message.contains("UTF-16"), "{e}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_include_in_subckt() {
    let files = [
        (
            "top.lib",
            ".subckt S a b\n.include \"inner.lib\"\n.ends\n.subckt T a b\nR1 a b 1k\n.ends\n",
        ),
        (
            "inner.lib",
            ".model DD D(Is=1f)\nD1 a b DD\nB1 a b I={IF(V(a)>1,1,0)}\n",
        ),
    ];
    let bind = |files: &[(&str, &str)], name, ports, mode| {
        bind_files("include_in_subckt", files, name, ports, None, mode)
    };
    let included = bind(&files, "S", ["a", "b"], ModelMode::Include).unwrap();
    assert_eq!(included.dialect, Dialect::Pspice);
    let e = bind(&files, "S", ["a", "b"], ModelMode::Inline).unwrap_err();
    assert!(e.contains("S includes \"inner.lib\" in its body"), "{e}");
    // Another one of the library does not need the file, whose definitions are those of `S`.
    let other = bind(&files, "T", ["a", "b"], ModelMode::Inline).unwrap();
    assert_eq!(other.dialect, Dialect::Ngspice);
    assert!(
        bind(&files, "DD", ["A", "K"], ModelMode::Include)
            .unwrap_err()
            .contains("no .subckt or .model")
    );
    // An `external` library must declare it.
    let dir = std::env::temp_dir().join(format!("cuprite_declared_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let external = ExternalLibrary::new([("top.lib", "0".repeat(64))]);
    let read = read_library(
        &dir.join("top.lib"),
        Some(&external),
        &mut fixture_resolver(),
    );
    std::fs::remove_dir_all(&dir).unwrap();
    let e = read.err().unwrap().message;
    assert!(e.contains("\"inner.lib\", which is not declared"), "{e}");
    // A missing file is found when the part is compiled.
    let e = bind(&files[..1], "S", ["a", "b"], ModelMode::Include).unwrap_err();
    assert!(e.contains("inner.lib"), "{e}");
}

#[test]
fn test_dependency_names_with_operators() {
    let library = |file: &str, text: &str| {
        let dir = std::env::temp_dir().join(format!(
            "cuprite_dependency_names_{}_{file}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("top.lib");
        std::fs::write(&path, text).unwrap();
        let binding = ModelBinding {
            library: path.to_str().unwrap().into(),
            name: "top".into(),
            pins: pairs(&[("1", "a"), ("2", "b")]),
            ..Default::default()
        };
        let result = run(&[binding], &symbol_pins()[..2], ModelMode::Inline);
        std::fs::remove_dir_all(&dir).unwrap();
        result
    };
    let core = |body: &str| {
        format!(".subckt top a b\nX1 a b CORE/NS\n.ends\n.subckt CORE/NS a b\n{body}\n.ends\n")
    };
    // The definition is copied and gives the dialect.
    let elements = library("plain", &core("E1 a b VALUE={IF(V(a)>1,1,0)}")).unwrap();
    let element = &elements.elements[0];
    let names: Vec<_> = element
        .models
        .iter()
        .map(|m| match m {
            ModelDef::Inline { name, .. } => name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["CORE/NS", "top"]);
    assert_eq!(element.dialect, Dialect::Pspice);
    // An encrypted one is an error.
    let e = library("encrypted", &core("$CDNENCSTART\n00\n$CDNENCFINISH")).unwrap_err();
    assert!(
        e.error
            .message
            .starts_with("subcircuit CORE/NS (used by top) is encrypted"),
        "{}",
        e.error
    );
}

#[test]
fn test_code_model_files() {
    let counter = |name: &str| ModelBinding {
        library: "models/xspice/counter2.lib".into(),
        name: name.into(),
        pins: pairs(&[("1", "clk"), ("2", "q0"), ("3", "q1")]),
        ..Default::default()
    };
    let pins = &symbol_pins()[..3];
    // With the separators of the platform, as the resolved paths (the manifest directory
    // ends with `/tests/fixtures`, also on Windows).
    let dir: PathBuf = fixture_resolver()
        .manifest_dir
        .join("models")
        .join("xspice")
        .components()
        .collect();
    let state_file = dir.join("counter2.in");

    // Inlined, the relative paths are made absolute, relative to the file of the definition.
    let mut resolver = fixture_resolver();
    let options = BindOptions {
        pins: PartPins::Given(pins),
        strict: true,
        internal_connections: &[],
        mode: ModelMode::Inline,
    };
    // `..` is kept, as for includes (`states` may be a link).
    let ext_state_file = dir.join("states").join("..").join("counter2.in");
    for (name, path) in [("counter2", &state_file), ("counter2_ext", &ext_state_file)] {
        let elements = bind(&[counter(name)], &options, &mut resolver).unwrap();
        let texts: Vec<&str> = elements.elements[0]
            .models
            .iter()
            .map(|m| match m {
                ModelDef::Inline { text, .. } => text.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        // With `/` on Windows too, since ngspice reads `\` as an escape.
        let expected = format!("state_file = \"{}\")", spice_path(path));
        assert_eq!(
            texts.iter().filter(|t| t.contains(&expected)).count(),
            1,
            "{texts:?}"
        );
    }
    // The state files are tracked for rebuilds.
    for path in [&state_file, &ext_state_file] {
        assert!(resolver.files.contains(path), "{:?}", resolver.files);
    }

    // Included, ngspice would look for them in the directory it runs in.
    let e = run(&[counter("counter2_ext")], pins, ModelMode::Include).unwrap_err();
    assert_eq!(e.field, BindingField::Library);
    assert_eq!(
        e.error.message,
        format!(
            "model count2_ext (d_state, used by counter2_ext) names its state_file by the relative \
             path \"../counter2.in\", which ngspice resolves against the directory it runs in; use \
             `sim_model: inline` (the path is made absolute: {}), or write an absolute path in the \
             library",
            ext_state_file.display()
        )
    );
    let e = run(&[counter("counter2")], pins, ModelMode::Include).unwrap_err();
    assert!(
        e.error
            .message
            .starts_with("model count2 in counter2 (d_state, used by counter2) names"),
        "{}",
        e.error
    );

    let mut missing = counter("missing");
    missing.pins = pairs(&[("1", "clk"), ("2", "q")]);
    let e = run(&[missing], &pins[..2], ModelMode::Inline).unwrap_err();
    assert_eq!(e.field, BindingField::Library);
    assert_eq!(
        e.error.message,
        format!(
            "model nothing (d_state) reads \"missing.in\" ({}), which does not exist",
            dir.join("missing.in").display()
        )
    );
}

#[test]
fn test_include_loop() {
    // A chain of includes longer than the limit is an error, not a silently cut search.
    let dir = std::env::temp_dir().join(format!("cuprite_include_loop_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let count = MAX_LIBRARY_FILES + 1;
    for i in 0..count {
        let text = if i + 1 < count {
            format!(".include l{}.lib\n", i + 1)
        } else {
            ".model clamp D\n".to_string()
        };
        std::fs::write(dir.join(format!("l{i}.lib")), text).unwrap();
    }
    let binding = ModelBinding {
        library: LibraryRef::Path(dir.join("l0.lib").to_string_lossy().into_owned()),
        name: "clamp".into(),
        pins: pairs(&[("1", "A"), ("2", "K")]),
        ..Default::default()
    };
    let pins = &symbol_pins()[..2];
    let e = run(&[binding], pins, ModelMode::Include).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(e.field, BindingField::Library);
    assert!(
        e.error
            .message
            .ends_with("includes more than 256 files; do the includes loop?"),
        "{}",
        e.error
    );
}

#[test]
fn test_several_elements() {
    // Two copies of the same model sharing GND and VDD, like the units of a dual part.
    let pins: Vec<PartPin> = (1..=10)
        .map(|i| PartPin {
            id: i.to_string(),
            name: None,
        })
        .collect();
    let unit = |suffix: &str, first: usize| {
        let ids: Vec<String> = (first..first + 4).map(|i| i.to_string()).collect();
        ModelBinding {
            suffix: suffix.into(),
            ..vsup(&[
                (&ids[0], "CTR"),
                (&ids[1], "CTS"),
                ("9", "GND"),
                ("10", "VDD"),
                (&ids[2], "SENSE"),
                (&ids[3], "RESET_B"),
            ])
        }
    };
    let Elements {
        elements,
        unused_pins: unused,
        ..
    } = run(&[unit("A", 1), unit("B", 5)], &pins, ModelMode::Include).unwrap();
    assert!(unused.is_empty());
    assert_eq!(elements[0].nodes, strings(&["1", "2", "9", "4", "3", "10"]));
    assert_eq!(
        (elements[1].suffix.as_str(), elements[1].nodes[3].as_str()),
        ("B", "8")
    );
    let e = run(&[unit("A", 1), unit("a", 5)], &pins, ModelMode::Include).unwrap_err();
    assert_eq!(
        (e.element, e.field, e.error.message.as_str()),
        (1, BindingField::Suffix, "suffix \"a\" is used twice")
    );
    let e = run(&[unit("", 1), unit("", 5)], &pins, ModelMode::Include).unwrap_err();
    assert_eq!(
        e.error.message,
        "give each model a distinct `suffix` (e.g. \"A\", \"B\")"
    );
    // A pin left out of both is reported with the ports of every element.
    let e = run(&[unit("A", 1)], &pins, ModelMode::Include).unwrap_err();
    assert!(
        e.error
            .message
            .starts_with("pins not mapped to the model: 5, 6, 7, 8;"),
        "{}",
        e.error
    );
    assert!(
        e.error
            .message
            .contains("\n  9                => GND (A)\n"),
        "{}",
        e.error
    );
}
