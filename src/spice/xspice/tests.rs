//! Tests with models in C, built with `gcc` against the `cosim.h` of ngspice.

use std::{
    path::{Component, Path, PathBuf},
    process::Command,
};

use super::{DCosim, Verilator, VerilatorError};
use crate::{
    circuit::{CircuitBuilder, Named},
    naming::NetLabel,
    parts::Part,
    spice::{
        IndependentSource, SpicePartInfo,
        analysis::Tran,
        digital::{
            DigitalDriver, DigitalLoad, DigitalSequence, InputCharacteristics, Level,
            OutputCharacteristics,
        },
        temp_dir::TempDir,
    },
    test_parts::deck_of,
};

/// A new empty temporary directory for a test, removed when dropped.
fn test_dir(name: &str) -> TempDir {
    TempDir::new(&format!("xspice-{name}")).unwrap()
}

/// An absolute library path, for the tests not loading it.
const LIBRARY: &str = if cfg!(windows) {
    "C:/lib/libx.so"
} else {
    "/lib/libx.so"
};

/// Builds `tests/fixtures/xspice/<name>.c` into a shared library in a new temporary directory.
/// Returns the directory, to be kept while the library is used, and the library.
fn build_library(name: &str) -> (TempDir, PathBuf) {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xspice");
    let dir = test_dir(name);
    let library = dir.join(format!("lib{name}.so"));
    let status = Command::new("gcc")
        .args(["-shared", "-fPIC", "-I/usr/share/ngspice/scripts/src", "-o"])
        .arg(&library)
        .arg(fixtures.join(format!("{name}.c")))
        .status()
        .expect("gcc runs");
    assert!(status.success(), "gcc failed for {name}.c");
    (dir, library)
}

#[test]
fn test_subcircuit() {
    let part = DCosim::new(LIBRARY)
        .with_sim_args(["design.vvp"])
        .with_delay(2e-9)
        .input(
            "clk",
            InputCharacteristics {
                threshold_low: 1.0,
                threshold_high: 2.0,
                ..InputCharacteristics::cmos(3.3).with_capacitance(0.0)
            },
        )
        .output("q", OutputCharacteristics::cmos(3.3));
    assert_eq!(part.pin_ids(), ["clk", "q", "gnd"]);
    let (name, text) = part.subcircuit();
    assert_eq!(
        text,
        format!(
            ".subckt {name} clk q ref\n\
             EI_clk clk#ai 0 clk ref 1\n\
             AI_clk [clk#ai] [clk#di] adc_clk\n\
             .model adc_clk adc_bridge( in_low=1 in_high=2 )\n\
             AC [clk#di] [q#do] cosim\n\
             .model cosim d_cosim( simulation=\"{LIBRARY}\" sim_args=[\"design.vvp\"] delay=2e-9 )\n\
             AO_q [q#do] [q#ao] dac_q\n\
             .model dac_q dac_bridge( out_low=0 out_high=3.3 out_undef=1.65 t_rise=2e-9 t_fall=2e-9 )\n\
             ED_q q#d ref q#ao 0 1\n\
             RO_q q#d q 50\n\
             .ends {name}\n"
        )
    );
    let no_inputs = DCosim::new(LIBRARY).output("q", OutputCharacteristics::cmos(3.3));
    assert!(no_inputs.subcircuit().1.contains("AC NULL [q#do] cosim\n"));
    assert!(matches!(part.spice(), Some(SpicePartInfo::Elements { .. })));
}

/// The internal nodes of a pin are not the node of another pin (`ai_a` was both the internal node
/// of the input `a` and the node of the output `ai_a`).
#[test]
fn test_internal_nodes_apart_from_pins() {
    let part = DCosim::new(LIBRARY)
        .input("a", InputCharacteristics::cmos(3.3))
        .output("ai_a", OutputCharacteristics::cmos(3.3));
    let (_, text) = part.subcircuit();
    assert!(text.contains("EI_a a#ai 0 a ref 1\n"), "{text}");
    assert!(text.contains("RO_ai_a ai_a#d ai_a 50\n"), "{text}");
}

#[test]
#[should_panic(expected = "the pin name \"REF\" is reserved")]
fn test_pin_named_ref() {
    let _ = DCosim::new(LIBRARY).input("REF", InputCharacteristics::cmos(3.3));
}

#[test]
#[should_panic(expected = "is not absolute")]
fn test_relative_library() {
    let _ = DCosim::new("libx.so");
}

/// The arguments and paths that ngspice would change are refused, which it mostly does without a
/// message.
#[test]
fn test_strings_that_ngspice_changes() {
    let problem = |make: &dyn Fn() -> DCosim| {
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)).err()?;
        Some(panic.downcast_ref::<String>().unwrap().clone())
    };
    let sim = |arg: &str| problem(&|| DCosim::new(LIBRARY).with_sim_args(["x", arg]));
    let lib = |arg: &str| problem(&|| DCosim::new(LIBRARY).with_lib_args(["x", arg]));
    assert!(sim("Abc").unwrap().contains("'A' to lowercase"));
    assert!(sim("").unwrap().contains("empty string"));
    assert!(sim("a\nb").unwrap().contains("control character"));
    for c in "\"%'(),<=>[]{~ ".chars() {
        let arg = format!("a{c}b");
        let message = sim(&arg).unwrap_or_else(|| panic!("{arg:?} is taken"));
        assert!(
            message.contains(&format!("does not read {c:?}")),
            "{message}"
        );
        assert_eq!(lib(&arg), Some(message.replace("simulation", "library")));
    }
    let path = |dir: &str| problem(&|| DCosim::new(LIBRARY.replace("lib/", dir)));
    assert_eq!(path("lib/"), None);
    assert!(path("my lib/").unwrap().contains("a link to it"));
    assert_eq!(
        path("Lib/").is_some(),
        !cfg!(any(windows, target_os = "macos"))
    );
}

/// The other arguments reach the model as they are, from a library whose path has them too.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds code models with gcc, supported on Linux only"
)]
fn test_simulate_arguments() {
    let (dir, library) = build_library("arguments");
    let args = [
        "design.vvp",
        "1e-6",
        "-5",
        "null",
        "a/b//c",
        "width:8",
        "!#$&*+-./",
        ":;?@\\^_`|}",
        "é",
    ];
    let linked = dir.join("!#$&*+-.:;?@\\^_`|}é");
    std::fs::create_dir(&linked).unwrap();
    let linked = linked.join("libarguments.so");
    std::fs::copy(&library, &linked).unwrap();
    let mut bench = CircuitBuilder::new();
    let model = bench.instantiate_part(
        DCosim::new(&linked)
            .with_sim_args(args)
            .with_lib_args(args)
            .output("q", OutputCharacteristics::cmos(3.3)),
    );
    let load = bench.instantiate_part(DigitalLoad::new(InputCharacteristics::cmos(3.3)));
    bench.connect(model["q"], load[DigitalLoad::IN]);
    bench.label(model[DCosim::GND], NetLabel::global("GND"));
    bench.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = deck_of(&bench);
    let tran = Tran::new(1e-6, 2e-6).probe(&deck.voltage(model["q"]).unwrap());
    let sim = deck.analysis(&tran).run().unwrap();
    let printed: Vec<&str> = (sim.log().lines())
        .filter(|line| line.starts_with("sim <") || line.starts_with("lib <"))
        .collect();
    let expected: Vec<String> = ["sim", "lib"]
        .iter()
        .flat_map(|kind| args.iter().map(move |arg| format!("{kind} <{arg}>")))
        .collect();
    assert_eq!(printed, expected, "{}", sim.log());
}

/// The C inverter between a driver and a load, with the device's `gnd` 1 V above the ground:
/// the output follows the inverted input, relative to `gnd`.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds code models with gcc, supported on Linux only"
)]
fn test_simulate_inverter() {
    let (_dir, library) = build_library("inverter");
    let cmos = OutputCharacteristics::cmos(3.3);
    let input = InputCharacteristics::cmos(3.3);
    let mut bench = CircuitBuilder::new();
    let sent = DigitalSequence::new(Level::Low).pwm(1e-6, 2e-6, 0.5, 2);
    let driver = bench.instantiate_part(DigitalDriver::new(cmos.clone(), sent.clone()));
    let inverter = bench.instantiate_part(
        DCosim::new(&library)
            .input("a", input.clone())
            .output("y", cmos),
    );
    let load = bench.instantiate_part(DigitalLoad::new(input.clone()));
    let offset = bench.instantiate_part(IndependentSource::voltage(1.0));
    bench.connect(driver[DigitalDriver::OUT], inverter["a"]);
    bench.connect(inverter["y"], load[DigitalLoad::IN]);
    bench.label(inverter["y"], NetLabel::local("Y"));
    for gnd in [
        driver[DigitalDriver::GND],
        inverter[DCosim::GND],
        load[DigitalLoad::GND],
        offset[IndependentSource::P],
    ] {
        bench.label(gnd, NetLabel::local("VSS"));
    }
    bench.label(offset[IndependentSource::N], NetLabel::global("GND"));
    let deck = deck_of(&bench);
    let probe = deck.voltage_between("/Y", "/VSS").unwrap();
    let tran = Tran::new(10e-9, 6e-6).probe(&probe);
    let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
    let y = result.get(&probe).unwrap();
    assert!((y[y.len() - 1] - 3.3).abs() < 0.01, "{}", y[y.len() - 1]);
    let read = input.decode(result.scale(), y);
    // The model answers its first input, at time 0, after the delays.
    let (first, rest) = read.events().split_first().expect("the output changes");
    assert_eq!(read.initial(), Level::Low, "{read:?}");
    assert!(first.1 == Level::High && first.0 < 10e-9, "{read:?}");
    assert_eq!(rest.len(), sent.events().len(), "{read:?}");
    for (out, edge) in rest.iter().zip(sent.events()) {
        assert_ne!(out.1, edge.1);
        // The delay of the bridges and the model (1 ns each) and the edges.
        assert!(out.0 > edge.0 && out.0 - edge.0 < 10e-9, "{out:?} {edge:?}");
    }
}

/// The bridge of an output whose `low` is above its `high` makes the negated voltage, since
/// `dac_bridge` ignores the edge times otherwise.
#[test]
fn test_subcircuit_inverted_levels() {
    let mut output = OutputCharacteristics::cmos(3.3);
    (output.low, output.high) = (5.0, 0.0);
    let (_, text) = DCosim::new(LIBRARY).output("q", output).subcircuit();
    assert!(
        text.contains("dac_bridge( out_low=-5 out_high=0 out_undef=-2.5 "),
        "{text}"
    );
    assert!(text.contains("ED_q q#d ref q#ao 0 -1\n"), "{text}");
}

/// The edges of an RS-232 output, 12 V for `Low` and -12 V for `High`, take their times: the rise
/// time to `High` and the fall time to `Low`.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds code models with gcc, supported on Linux only"
)]
fn test_simulate_inverted_levels() {
    let (_dir, library) = build_library("inverter");
    let mut output = OutputCharacteristics::cmos(3.3).with_edges(0.4e-6, 0.1e-6);
    (output.low, output.high) = (12.0, -12.0);
    let mut bench = CircuitBuilder::new();
    let driver = bench.instantiate_part(DigitalDriver::new(
        OutputCharacteristics::cmos(3.3),
        DigitalSequence::new(Level::Low)
            .at(2e-6, Level::High)
            .at(4e-6, Level::Low),
    ));
    let inverter = bench.instantiate_part(
        DCosim::new(&library)
            .input("a", InputCharacteristics::cmos(3.3))
            .output("y", output),
    );
    let load = bench.instantiate_part(DigitalLoad::new(InputCharacteristics::cmos(3.3)));
    bench.connect(driver[DigitalDriver::OUT], inverter["a"]);
    bench.connect(inverter["y"], load[DigitalLoad::IN]);
    for gnd in [
        driver[DigitalDriver::GND],
        inverter[DCosim::GND],
        load[DigitalLoad::GND],
    ] {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&bench);
    let probe = deck.voltage(inverter["y"]).unwrap();
    let tran = Tran::new(5e-9, 6e-6).with_max_step(5e-9).probe(&probe);
    let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
    // The first time after `from` at which the voltage is on the other side of `level`.
    let y = result.get(&probe).unwrap();
    let crossing = |from: f64, level: f64| {
        let start = result.scale().partition_point(|&t| t < from);
        let i = (start..y.len()).find(|&i| (y[i] > level) != (y[start] > level));
        result.scale()[i.expect("the output changes")]
    };
    // At `High` (-12 V) before 2 us, `Low` until 4 us. Half of the swing, from 6 V to -6 V.
    let fall = crossing(2e-6, 6.0) - crossing(2e-6, -6.0);
    let rise = crossing(4e-6, -6.0) - crossing(4e-6, 6.0);
    assert!((fall - 0.05e-6).abs() < 0.012e-6, "{fall}");
    assert!((rise - 0.2e-6).abs() < 0.012e-6, "{rise}");
}

/// A model without inputs, configured by its simulation argument: a 250 kHz oscillator.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds code models with gcc, supported on Linux only"
)]
fn test_simulate_oscillator() {
    let (_dir, library) = build_library("oscillator");
    let mut bench = CircuitBuilder::new();
    let oscillator = bench.instantiate_part(
        DCosim::new(&library)
            .with_sim_args(["2e-6"])
            .output("q", OutputCharacteristics::cmos(3.3)),
    );
    let input = InputCharacteristics::cmos(3.3);
    let load = bench.instantiate_part(DigitalLoad::new(input.clone()));
    bench.connect(oscillator["q"], load[DigitalLoad::IN]);
    bench.label(oscillator["q"], NetLabel::local("Q"));
    bench.label(oscillator[DCosim::GND], NetLabel::global("GND"));
    bench.label(load[DigitalLoad::GND], NetLabel::global("GND"));
    let deck = deck_of(&bench);
    let probe = deck.voltage("/Q").unwrap();
    let tran = Tran::new(10e-9, 9e-6).probe(&probe);
    let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
    let read = input.decode(result.scale(), result.get(&probe).unwrap());
    let times: Vec<f64> = read.events().iter().map(|e| e.0).collect();
    assert_eq!(read.initial(), Level::Low, "{read:?}");
    assert_eq!(times.len(), 4, "{read:?}");
    // The model is called at the time points of the analysis (10 ns apart at most).
    for (k, t) in times.iter().enumerate() {
        let expected = 2e-6 * (k + 1) as f64;
        assert!(t - expected > 0.0 && t - expected < 20e-9, "{read:?}");
    }
}

/// A 2-bit counter in Verilog, built with Verilator: clocked every 1 us after a reset, it counts
/// 1, 2, 3, 0 with the carry at 3. The second build comes from the cache.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_simulate_verilog_counter() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xspice/counter.v");
    let dir = test_dir("counter");
    let build = || {
        Verilator::new([&source])
            .cache_dir(dir.join("cache"))
            .build()
            .unwrap()
    };
    let model = build();
    assert_eq!(build(), model);
    let input = InputCharacteristics::cmos(3.3);
    let cmos = OutputCharacteristics::cmos(3.3);
    let part = model.part(&input, &cmos);
    assert_eq!(part.pin_ids(), ["clk", "rst", "q_1", "q_0", "carry", "gnd"]);

    let mut bench = CircuitBuilder::new();
    let counter = bench.instantiate_part(Named("counter", part));
    let clock = bench.instantiate_part(DigitalDriver::new(
        cmos.clone(),
        DigitalSequence::new(Level::Low).pwm(1e-6, 1e-6, 0.5, 5),
    ));
    let reset = bench.instantiate_part(DigitalDriver::new(
        cmos.clone(),
        DigitalSequence::new(Level::High).at(0.5e-6, Level::Low),
    ));
    bench.connect(clock[DigitalDriver::OUT], counter["clk"]);
    bench.connect(reset[DigitalDriver::OUT], counter["rst"]);
    let mut gnds = vec![
        counter[DCosim::GND],
        clock[DigitalDriver::GND],
        reset[DigitalDriver::GND],
    ];
    for (pin, label) in [("q_1", "Q1"), ("q_0", "Q0"), ("carry", "C")] {
        let load = bench.instantiate_part(DigitalLoad::new(input.clone()));
        bench.connect(counter[pin], load[DigitalLoad::IN]);
        bench.label(counter[pin], NetLabel::local(label));
        gnds.push(load[DigitalLoad::GND]);
    }
    for gnd in gnds {
        bench.label(gnd, NetLabel::global("GND"));
    }
    let deck = deck_of(&bench);
    let probes = ["/Q1", "/Q0", "/C"].map(|net| deck.voltage(net).unwrap());
    let tran = Tran::new(10e-9, 5.5e-6).probes(probes.clone());
    let result = deck.analysis(&tran).run().unwrap().result(&tran).unwrap();
    let levels = probes
        .each_ref()
        .map(|probe| input.decode(result.scale(), result.get(probe).unwrap()));
    use Level::{High as H, Low as L};
    // After the clock edges at 1, 2, 3 and 4 us.
    for (time, q1, q0, carry) in [
        (1.5e-6, L, H, L),
        (2.5e-6, H, L, L),
        (3.5e-6, H, H, H),
        (4.5e-6, L, L, L),
    ] {
        assert_eq!(
            levels.each_ref().map(|read| read.level_at(time)),
            [q1, q0, carry],
            "at {time} s"
        );
    }
}

/// The entries of a cache directory that are builds in progress (or kept after a failure).
fn staging_dirs(cache: &Path) -> Vec<String> {
    std::fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("build-"))
        .collect()
}

/// A design Verilator rejects is reported with its log, and its build directory is kept.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_error() {
    let dir = test_dir("broken");
    let source = dir.join("broken.v");
    std::fs::write(
        &source,
        "module broken(input a, output y);\n  assign y = ;\nendmodule\n",
    )
    .unwrap();
    let error = Verilator::new([&source])
        .cache_dir(dir.join("cache"))
        .build()
        .unwrap_err();
    assert!(
        matches!(&error, VerilatorError::Command { log, dir, .. }
            if log.contains("broken.v:2") && dir.as_ref().is_some_and(|dir| dir.is_dir())),
        "{error}"
    );
}

/// A design whose ports cannot be pins is reported, and its build directory is removed.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_port_error() {
    let dir = test_dir("gnd-port");
    let source = dir.join("buffer.v");
    std::fs::write(
        &source,
        "module buffer(input gnd, input a, output y);\n  assign y = a;\nendmodule\n",
    )
    .unwrap();
    let cache = dir.join("cache");
    let error = Verilator::new([&source])
        .cache_dir(&cache)
        .build()
        .unwrap_err();
    assert!(
        matches!(&error, VerilatorError::Ports(reason) if reason.contains("\"gnd\"")),
        "{error}"
    );
    assert_eq!(staging_dirs(&cache), Vec::<String>::new());
}

/// A Verilog buffer in `dir`.
fn write_buffer(dir: &Path) -> PathBuf {
    let source = dir.join("buffer.v");
    std::fs::write(
        &source,
        "module buffer(input a, output y);\n  assign y = a;\nendmodule\n",
    )
    .unwrap();
    source
}

/// A missing shim is reported with the setting to change, before Verilator is run (outside Linux
/// with the note that the build is supported on Linux only).
#[test]
fn test_verilator_missing_shim() {
    let dir = test_dir("missing-shim");
    let source = write_buffer(&dir);
    let error = Verilator::new([&source])
        .program(dir.join("no-such-verilator"))
        .shim_dir(dir.join("no-such-shim"))
        .cache_dir(dir.join("cache"))
        .build()
        .unwrap_err();
    let message = error.to_string();
    assert!(
        matches!(&error, VerilatorError::Io(e) if e.kind() == std::io::ErrorKind::NotFound),
        "{message}"
    );
    assert!(
        message.contains("verilator_shim.cpp") && message.contains("`shim_dir`"),
        "{message}"
    );
    assert_eq!(
        message.contains("Linux only"),
        cfg!(not(target_os = "linux")),
        "{message}"
    );
}

/// A missing Verilator is reported with its name (outside Linux with the note that the build is
/// supported on Linux only).
#[test]
fn test_verilator_missing_program() {
    let dir = test_dir("missing-verilator");
    let source = write_buffer(&dir);
    let shim = dir.join("shim");
    std::fs::create_dir(&shim).unwrap();
    std::fs::write(shim.join("verilator_shim.cpp"), "").unwrap();
    std::fs::write(shim.join("verilator_main.cpp"), "").unwrap();
    let error = Verilator::new([&source])
        .program(dir.join("no-such-verilator"))
        .shim_dir(&shim)
        .cache_dir(dir.join("cache"))
        .build()
        .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("cannot run") && message.contains("no-such-verilator"),
        "{message}"
    );
    assert_eq!(
        message.contains("Linux only"),
        cfg!(not(target_os = "linux")),
        "{message}"
    );
}

/// A cache directory whose path ngspice changes is reported before the build; a link to it can be
/// used.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_uppercase_cache_dir() {
    let dir = test_dir("uppercase");
    let source = write_buffer(&dir);
    let cache = dir.join("Cache");
    let build = |cache: &Path| Verilator::new([&source]).cache_dir(cache).build();
    let message = build(&cache).unwrap_err().to_string();
    assert!(
        message.contains("'C' to lowercase") && message.contains("`cache_dir`"),
        "{message}"
    );
    assert!(!cache.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, symlink};
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&cache)
            .unwrap();
        let link = dir.join("link");
        symlink(&cache, &link).unwrap();
        assert!(build(&link).unwrap().library().starts_with(&link));
    }
}

/// The pins have the names of the ports in the Verilog source, which Verilator changes in C++. The
/// shim is compiled with those of C++.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_encoded_port_names() {
    let dir = test_dir("names");
    let source = dir.join("names.v");
    std::fs::write(
        &source,
        "module names(input a__b, input a$b, input delete, output [1:0] y__o);\n  \
         assign y__o = {a__b & a$b, delete};\nendmodule\n",
    )
    .unwrap();
    let model = Verilator::new([&source])
        .arg("-Wno-SYMRSVDWORD")
        .cache_dir(dir.join("cache"))
        .build()
        .unwrap();
    let names: Vec<&str> = model.inputs().iter().map(|port| &*port.name).collect();
    assert_eq!(names, ["a__b", "a$b", "delete"]);
    let part = model.part(
        &InputCharacteristics::cmos(3.3),
        &OutputCharacteristics::cmos(3.3),
    );
    assert_eq!(
        part.pin_ids(),
        ["a__b", "a__024b", "delete", "y__o_1", "y__o_0", "gnd"]
    );
}

/// A source that is not UTF-8 (a Latin-1 comment) can be built.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_latin1_source() {
    let dir = test_dir("latin1");
    let source = dir.join("buffer.v");
    let mut text = b"// caf\xe9\n".to_vec();
    text.extend_from_slice(b"module buffer(input a, output y);\n  assign y = a;\nendmodule\n");
    std::fs::write(&source, text).unwrap();
    Verilator::new([&source])
        .cache_dir(dir.join("cache"))
        .build()
        .unwrap();
}

/// Relative paths are resolved against the current directory: the sources, the cache directory
/// (the library is absolute) and the include directories in the arguments. A change to an
/// included file is a new build.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "Verilator builds are supported on Linux only"
)]
fn test_verilator_relative_paths_and_includes() {
    let dir = test_dir("include");
    std::fs::create_dir(dir.join("inc")).unwrap();
    std::fs::write(
        dir.join("top.v"),
        "`include \"width.vh\"\n\
         module top(input clk, output reg [W-1:0] q);\n\
         always @(posedge clk) q <= q + 1;\n\
         endmodule\n",
    )
    .unwrap();
    std::fs::write(dir.join("inc/width.vh"), "localparam W = 2;\n").unwrap();
    // The test directory relative to the current directory.
    let cwd = std::env::current_dir().unwrap();
    let relative: PathBuf = cwd
        .components()
        .skip(1)
        .map(|_| Component::ParentDir)
        .chain(dir.components().skip(1))
        .collect();
    let build = || {
        Verilator::new([relative.join("top.v")])
            .arg(format!("-I{}", relative.join("inc").display()))
            .cache_dir(relative.join("cache"))
            .build()
            .unwrap()
    };
    let model = build();
    assert!(model.library().is_absolute(), "{model:?}");
    assert_eq!(model.outputs()[0].width(), 2);
    assert_eq!(build(), model);

    std::fs::write(dir.join("inc/width.vh"), "localparam W = 3 ;\n").unwrap();
    let changed = build();
    assert_eq!(changed.library(), model.library());
    assert_eq!(changed.outputs()[0].width(), 3);
    assert_eq!(staging_dirs(&dir.join("cache")), Vec::<String>::new());
}
