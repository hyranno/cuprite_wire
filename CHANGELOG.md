# Changelog

All notable changes to the crates of this workspace (`cuprite_wire`, `cuprite_wire_macros`,
`cuprite_wire_kicad_lib`, `cuprite_wire_embedded_hal`, `cuprite_wire_ibis`, `cuprite_wire_web` and
`cargo-cuprite`) are documented in this file. The crates are released together with the same version.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crates
follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (before 1.0, a minor version may
break the API).

## [Unreleased]

## [0.13.1] - 2027-01-02

### Added

- `spice::devices::Resistor`, `Capacitor` and `Inductor`: ideal parts for test benches, given by a number
  (`Resistor::new(290.0)`) instead of a line in a `Behavioral`. Their references (`RIDEAL1`, ...) do not change those
  of the circuit under test. `doc/spice_netlist_usage.md` section 3.
- `Signal::map`: the signal with a function of its values, e.g. the average of the positive part of a current.
  `doc/verification.md` section 1.2.
- `SpiceNetlist::node_at_pin` returns the node name of a part at its pin, behind what `with_series` added, to write
  in a directive. `doc/spice_netlist_usage.md` section 3.6.
- `CircuitBuilder::instantiate_connected` instantiates a part and connects its pins, given as pairs of a pin ID and
  a node. `doc/circuits.md` section 3, which also tells why a function that adds parts needs `#[track_caller]`.
- `PartExt::with_in_bom` and `with_on_board` clear the flags that the KiCad symbol of a part has, or set them.
  `PartExt::with_ref_prefix` gives one instance another reference prefix. `doc/circuits.md` sections 2.1 and 4.1.
- `Netlist::subcircuit_paths` lists the subcircuits that `SchematicOptions::subcircuit` can draw.
  `doc/schematic.md` section 5.
- `deny_warnings` of `Simulation`, `BenchResult`, `SpiceNetlist` and `KicadBom` returns the value itself
  if it has no warnings, and an error with all of them otherwise: `deck.run()?.deny_warnings()?`. The error is the
  new `SimulationError::Warnings`, with where the nodes are, or `error::DeniedWarnings`. `doc/verification.md`
  section 1.5.
- `Netlist::deny_warnings` does the same for the warnings of `to_netlist`. It lets those pass that the circuit allows
  with `erc_allow`; the new `netlist::DenyOptions` also follows `ErcSettings`, accepts other warnings by their
  kind, or denies the allowed ones too. An `accept` that accepts nothing is an error, unless the options allow
  it. `doc/circuits.md` section 6.
- `ErcReport::assert_allowances_used` fails a test if an ERC allowance excluded nothing. `doc/erc.md` section 4.
- `cosim::FirmwareProcess::receive` and `send` are the two halves of `exchange`, to answer a request of the firmware at a
  later time of the simulation: for a firmware that sleeps, and sends a request only when it uses the hardware.
  `doc/firmware.md` section 7.

### Changed

- `kicad_part!` tells to give a `ref_prefix` if the `Reference` of the symbol is not a prefix (`#SYM`).
- The error of two SPICE elements with the same name also tells to change the reference prefixes: `SW1` and `RSW1` of two
  resistors are both `RSW1`. It was only about the names of boards.

### Fixed

- `to_spice` reports a reference with a character that ngspice cannot read in the name of an element (`" ' ) , ; =`), as
  `CircuitErrorKind::InvalidSpiceElementName`. With `;`, ngspice left the part out with a warning, and the results were
  wrong.

## [0.13.0] - 2027-01-01

### Changed

- **Breaking:** `SpiceNetlist::node` takes a net as the probes do, also a node or a `ProbePoint`
  (`netlist.node(filter.output)?`), and returns a `Result` with the `ProbeError` of the probes instead of an
  `Option`, which tells why there is no node. `unwrap`, `expect` and `?` in a function that returns a
  `Box<dyn Error>` work as they are; replace `is_some()` by `is_ok()`, `Some("0")` in a comparison by `Ok("0")`, and
  `ok_or(..)?` by `?`. `doc/spice_netlist_usage.md` section 4.
- **Breaking:** the `ProbePoints` of a subcircuit implement the new trait `subcircuit::ProbePoints` instead of
  `Interface<ProbePoint>`. For a struct, derive `ProbePoints` instead of `Interface`, and replace the type parameter
  by the types: `struct Probes<T = ProbePoint> { fb: T, cc: LoopProbes<T> }` becomes
  `struct Probes { fb: ProbePoint, cc: LoopProbes }`. `()` and arrays of `ProbePoint` stay as they are.

### Added

- A subcircuit can pass out the parts inside it that tests probe, as `ProbePart<Resistor0603>` fields of its
  `ProbePoints` (`r_sense: (&r_sense).into()`). They are given like a part of the outermost circuit, e.g.
  `deck.device_parameter(points.r_sense, "i")`, instead of by an instance path. A net in place of a part, or a part
  of another type, is a compile error. `doc/spice_netlist_usage.md` section 4.1.
- `to_netlist` warns about a local label with the name of a global label on another net, such as
  `NetLabel::local("GND")` and `NetLabel::global("GND")` (`CircuitWarningKind::SameLocalGlobalName`): they are the
  different nets `/GND` and `GND`. `doc/circuits.md` section 5.
- `SpiceNetlist::with_series` puts a resistance or an inductance (`Series`) between a pin of a part and its net, only in
  the simulation: the path to a decoupling capacitor, the trace to a sense resistor. The circuit under test needs no
  change, also for a part inside a subcircuit. `SpiceDeck::voltage_at_pin` probes the voltage at the part, and
  `PowerReport::in_series` is the power of the added resistances. `doc/spice_netlist_usage.md` section 3.6.
- `SpiceNetlist::with_matching` makes values move together over their tolerance and differ only by a smaller one: the
  resistors of a network (`netlist.with_matching(Tolerance::percent(0.025), [&r1, &r2])?`), or two devices in one
  package. Corners, worst corners and Monte Carlo samples then have the ratio of the datasheet.
  `Sensitivity::in_common` tells the effect of what they have in common. `doc/verification.md` section 5.4.
- `NoiseByPartResult::contributions_at` and `contribution_at` give the noise density of each part at a frequency
  (`result.contribution_at(&r1, 1e3)?`), at the output and referred to the input, to compare with a limit in
  nV/√Hz. `doc/verification.md` section 3.1.
- `cargo cuprite check-footprints` and `check-board` fail also for warnings with `--deny-warnings`, for CI.
  `doc/pcbnew.md` section 4.
- `cargo cuprite check-footprints` tells if a footprint is missing because a library given with `--footprints` hides
  the one of KiCad with the same name, and what to do. `doc/pcbnew.md` section 2.
- `SimOptions::trtol` sets how long the time steps may be. `Simulation::warnings` tells if ngspice ignores the
  value, which it does in a circuit with XSPICE devices. The guide tells which options fit a circuit of amperes,
  and how to simulate a fuse that melts. `doc/spice_netlist_usage.md` section 3.2.
- `cosim::FirmwareProcess` runs a firmware as a program of its own, such as an RTOS built for the computer, and
  exchanges its inputs and outputs with the model of a device at each period. A program that ends or does not answer is
  an error, not a test that hangs. The C side to copy into a firmware is in `examples/firmware_process/`, and the
  guide tells how to build it with Zephyr. `doc/firmware.md` section 7.

## [0.12.0] - 2026-12-31

### Added

- The `Display` of a `StressReport` has a note where a voltage or a current is over its limit only at the first
  points of an analysis with `Tran::with_uic`: this may be a jump from initial values that do not fit together.
  The check fails as before.
- The guide to co-simulation tells how to run a firmware written in C with the circuit
  (`doc/cosimulation.md` section 4.5), and what a short period of `Firmware` costs (section 4.2).
- Schematics can have symbols of MOSFETs: `SchematicOptions::mosfet_symbols` draws them, inferred from the KiCad
  symbol or the simulation, or given with `SchematicSymbol::nmos` and `pmos`. It takes the skin the SVG is
  drawn with, made by the new command `cargo cuprite skin`, and fails if the skin lacks the symbols. Without the
  option, MOSFETs are boxes as before.
- `cargo cuprite skin` makes the skin for the drawings from the one of netlist2svg or netlistsvg. It replaces the
  `sed` command of the guide.
- `spice::run_cases_named` is `run_cases` with a closure that names a case, which then needs no `Debug`: cases may
  have closures or parts.
- `SpiceNetlist::with_changed_by` sets a value or a parameter of a part relative to the one it has
  (`netlist.with_changed_by(&q1, Parameter::Named("Vto".into()), |vto| vto + 1.0)?`), so that the test needs no copy
  of the value in the library.
- A subcircuit can return the points inside it that tests probe, as a struct (`SubcircuitGenerator::ProbePoints`, of
  `ProbePoint`s). `CircuitBuilder::instantiate_probed` and `instantiate_probed_board` give them to the test, for
  `deck.voltage(points.divider)` and `initial_condition`: a misspelled point is a compile error, unlike the name
  `"/bias/DIVIDER"`. The points are in no netlist and not in ERC, and nothing can be connected to them.
- `spice::analysis::AnyNet` holds a node, a probe point or the name of a net, for one list with all of them, such as
  a table of initial conditions.
- `Noise::by_part` also records the noise of each part: `NoiseByPartResult::contributions` lists the RMS noise at the
  output and the share of each part within a band, the largest first, and `contribution(&r1, band)` gives that of
  one part.
- `pads` of `kicad_part!` gives pins the pads of a footprint that has other numbers than the symbol
  (`pads: { "SH" => "S1" }`), such as a footprint made for an older library. The pins keep their IDs.
- `CircuitBuilder::allow_board_names` allows the names that boards give one net
  (`c.allow_board_names(node, ["LCD_SCL", "SCL"])`). `erc_allow` with `ErcRule::BoardNetNamesDiffer` allows any
  names, so that it hides swapped wires.
- `CircuitBuilder::net_class` gives a net a net class of the KiCad project (`c.net_class(vbus, "H_PWR")`). It is in
  the netlist, in snapshots (`class H_PWR`) and in `NetlistDiff::changed_classes`. pcbnew does not take the classes
  from a netlist: `cargo cuprite check-board` warns if the project of the board does not give the net the class,
  with the pattern to add, or gives it another one. The outputs of circuits without net classes do not change.
- `Board::blocking` of `cuprite_wire_embedded_hal` (new feature `blocking`) runs a firmware that blocks: a driver on
  the blocking traits of `embedded-hal` that calls `delay_ms`, or a `main` that never returns, also one in C. It is a
  future on a stack of its own, for `AsyncFirmware` and `Board::block_on`, and its delays and transactions take
  simulated time. The feature adds the dependency `corosensei`, and is not for WebAssembly.
- Supply pins of co-simulated devices: a field of `DevicePins` of the type `SupplyCharacteristics` (or
  `CosimDevice::supply`) draws the current the model sets with `DeviceIo::set_supply_current`, and the currents out
  of the outputs, which came from nowhere before. A device can have several, with `feeds` to say which outputs belong
  to which. The run gives a warning if the voltage of the supply does not fit the levels of the outputs
  (`allow_level_mismatch` silences it). `BenchResult::supply_current` is the current in a `DeviceBench`. The
  netlists of devices without a supply pin do not change.
- `Board::power_modes` of `cuprite_wire_embedded_hal` gives the current of a supply pin in each mode of the firmware,
  an enum of the test (`Run`, `DeepSleep`). `PowerModes::during` runs a wait in a mode and goes back to the one
  before, `enter` changes it, and `log` has the time in each. The currents of several loads on a pin add up. A mode
  left at the time it was entered, whose charge would be missing, gives a warning (`allow_instant_modes` silences it).
- `spice::power::PowerBudget` divides the power of the supplies among the parts: the average current of a battery
  (`report.supply(&battery)`), the power and the share of a part or a subcircuit, and a table of all of them. It warns if
  the window stores energy, if a part that is no source delivers power, or if power is not accounted for. It takes a
  netlist made with the new `SpiceOptions::measure_power`. `battery_life_hours` and `SupplyPower::average_current_every`
  estimate the life of a battery, also for a period too long to simulate.
- `PowerLog::charge_by_mode` of `cuprite_wire_embedded_hal` divides the current into a supply pin among the power modes.

### Changed

- **Breaking:** `SubcircuitGenerator` has the associated type `ProbePoints`. Add `type ProbePoints = ();` to each
  implementation; nothing else changes.
- `SpiceNetlist::with_changed` also changes a parameter of a `.model` in a library, in a copy of the model for this
  part. It was an error unless the part had a copy already.
- In schematics, an op-amp with further pins, for the offset, the compensation or the shutdown (`OP07`, `TL071`,
  `NE5534`), is drawn with the symbol of an op-amp, no longer as a box. Units with another output or power pin, or
  with a gain or reference pin, stay boxes.
- In schematics, the pins that a part with a symbol does not have on it are left out if they are left open with
  `no_connect` or by their type `no_connect`. They were in a box of their own.
- `Resistor0603`, `Capacitor0603`, `Inductor0603` and `DiodeSod123` of `cuprite_wire::basic` keep their symbols in
  schematics when their simulation is replaced (`PartExt::with_behavioral`). They became boxes.

### Fixed

- A program using `cuprite_wire_web` from crates.io builds for `wasm32-unknown-emscripten`. Cargo stopped with
  ``invalid instruction `cargo::rustc-link-arg-examples` ``: the build script gave link arguments for the
  examples, which the published crate does not have.

## [0.11.0] - 2026-12-29

### Added

- `SpiceDeck::voltage`, `voltage_between`, `initial_condition` and `nodeset` take a node of the circuit as well as
  the name of a net (`deck.voltage(filter.output)`, `deck.voltage(amp.out)`): the net needs no label for the
  test, and a misspelled pin is a compile error. A node that is not of the circuit, is inside a
  subcircuit, was added after `build`, or is connected to no part is an error, never another net
  (`ProbeError::ForeignNode`, `NodeInSubcircuit`, `NodeAddedLater`, `NodeWithoutPins`).
  `spice::analysis::NetRef` is the trait of what they take.
- `SpiceDeck::current`, `source` and `device_parameter`, and `StressReport::get`, take an instantiated part as
  well as its name (`deck.current(&vin)`, `report.get(&r_sense, Quantity::Power)`): the part needs no name for the
  test. `current` takes only an `IndependentSource` or an `Ammeter`, and `source` only an `IndependentSource`; others
  are compile errors. A part that is not of the circuit, is inside a subcircuit, or was added after `build` is an
  error (`ProbeError::ForeignPart`, `PartInSubcircuit`, `PartAddedLater`, `PartWithoutPins`; `None` from
  `StressReport::get`). `spice::analysis::VoltageSourceRef`, `SourceRef` and `PartRef` are the traits of what they take.
- `#[derive(DevicePins)]` declares the pins of a co-simulated device as a struct, whose field types say what each pin is
  (`pwm: OutputCharacteristics`). The pins are fields in the circuit (`mcu.pwm`, `sram.address[2]`) and constants
  in the model (`Mcu::PWM`, `Sram::ADDRESS`), so that the editor completes them, and a misspelled pin, reading an
  output or driving an input is a compile error. `DeviceIo`, `DeviceBench`, `Adc`, `Dac`, `Pwm` and the `Board` of
  `cuprite_wire_embedded_hal` take the constants; names and `PinIndex`es are taken as before.
- `spice_part!` and `kicad_part!` make a constant for each parameter on the `.subckt` line of a model
  (`OpAmpSot23::PARAM_VOS`), for `PartExt::with_spice_params` and `with_param_tolerance`: the editor completes it with
  its default, and a misspelled one is a compile error. With `deferred` and `external`, the parameters given in
  `params` have one. A pin ID that would make the same constant (`param_vos`) is an error.
- `kicad_part!` gives the schematic symbols of transistors and diodes whose own names do not tell what they are,
  which were drawn as boxes: symbols derived from an NPN or PNP transistor (`BC547` from `Q_NPN_CBE`) or with
  such a `Sim.Device`, and the diodes of the library `Diode` or with `Sim.Device` `D` (`1N4148`, `1N5819` as a Schottky
  diode). A part simulated as a single `Q` element is drawn as a transistor if it tells its device
  (`SpiceElement::with_model_device`, or a `.model` written into the deck). `with_schematic_symbols([])` draws
  a box as before.
- `PartExt::with_behavioral` simulates a part by SPICE lines written in place
  (`Inductor0603::new("10u").with_behavioral(["L1 1 a 10u", "R1 a 2 6.8m"])`), which needed a `Behavioral` made
  only for its SPICE description. `spice::devices::BehavioralModel` is the model with parameters and ignored
  pins.
- `Netlist::to_spice` warns about the ratings of a part that the elements given by `with_spice` cannot be
  checked for (`CircuitWarningKind::RatingsNotMeasured`).
- `SpiceNetlist::with_changed` sets the value or a parameter of a part for a simulation to a number, without a
  tolerance (`netlist.with_changed(&r_upper, Parameter::Value, 56e3)?`), which `vary` cannot do. A tolerance of the
  part applies to the new value. `spice::variation::ChangeError` is its error, and
  `CircuitWarningKind::ChangeNotInTransient` the warning for a source whose waveform stays.
- `PartExt::with_model_params` sets parameters in the `.model` of a part, also of one in a library, for this
  part alone (`Mosfet2N7002::new().with_model_params([("Vto", "2.5")])`), which `with_spice_params` cannot do. The
  netlist has a copy of the model under another name. `SpiceElement::with_model_params` sets those of one
  element. `CircuitErrorKind::InvalidModelParams` is the error for a part without a `.model`.
- `PartExt::with_param_tolerance` and `SpiceNetlist::with_changed` take a parameter of the `.model` of a part
  (`with_param_tolerance("Vto", Tolerance::absolute(-1.0, 0.5))`), if the element does not set one of this name.
  `with_changed` needs the model in the deck, which that of a library is with a parameter or a tolerance.
- `spice::run_cases` runs a closure on each of a list of cases in parallel, such as loads or supply voltages the
  circuit is built anew for, which are not `Samples` of one netlist. The results are in the order of the cases, and an
  error (`CaseError`) or a panic tells the case.
- The environment variable `CUPRITE_WIRE_MAX_RUNS` sets how many ngspice processes may run at the same time.
- The guide `doc/pcbnew.md`: footprint libraries, importing a netlist again after a change, and checking the board
  with `cargo cuprite`. Most of it was in `doc/getting_started.md` section 8.

### Changed

- **Breaking:** `PartExt::with_spice` keeps the maximum ratings of the part (`ratings` of the macros, those of `basic`),
  except for the quantities the new description has a rating of. They were lost, which took the part out of the
  stress check without a message. A `StressCheck` may now report such a part, and its netlist may have the 0 V sources that measure
  its currents.
- **Breaking:** the voltage of a part in the stress check counts the pins that its model leaves out (`with_unused_pins`,
  `with_ignored_pins`, `unused` and `ignored` of the macros), if their nets are simulated. An op-amp of 5.5 V on 12 V passed if its
  model has no supply pins. A `StressCheck` may now report such a part.
- **Breaking:** a pin that no line of a `Behavioral` names, such as one misspelled in the lines, is no longer a port of its
  subcircuit, and `to_spice` warns if the circuit connects it to a simulated part (`UnusedPinsConnected`).
  `Behavioral::with_ignored_pins` declares those where that is intended. A `Behavioral` whose lines name none
  of its pins panics.
- A pin of a `Behavioral` can be named `GND`, which panicked. If it is not on the ground, it is the error
  `GndPortNotGrounded` of `to_spice`.
- **Breaking:** the parameters `net`, `p` and `n` of `SpiceDeck::voltage`, `voltage_between`, `initial_condition` and
  `nodeset` are `impl NetRef` instead of `&str`. Names are
  given as before (`&str`, `&String`, `String`). An argument converted to an inferred type (`name.into()`,
  `name.as_ref()`), or a reference to a pointer to a `String` (`&Arc<String>`), needs `name.as_str()` or `&*name`;
  and clippy suggests `format!(...)` for `&format!(...)`.
- **Breaking:** likewise, the names given to `SpiceDeck::current`, `source` and `device_parameter`, and to
  `StressReport::get`, are `impl VoltageSourceRef`, `SourceRef` and `PartRef` instead of `&str`. `&str`, `String`,
  `Cow<str>`, `Box<str>`, `Rc<str>`, `Arc<str>` and references to them are taken as before; for another type that
  dereferences to `str`, give `&*name`.
- **Breaking:** the pins given to `DeviceIo::read`, `rose`, `fell`, `read_bus`, `set`, `set_bus` and `set_voltage` are
  `impl ReadPinRef`, `LevelPinRef` or `DrivenPinRef` instead of `impl PinRef`. All that was taken before is
  still taken; a generic function of your own that passes on an `impl PinRef` needs the trait of the method.
- **Breaking:** `cosim::PinRef` can no longer be used as `dyn PinRef`. Use a generic parameter, or a `PinIndex` or a
  `String` for pins of different kinds.
- **Breaking:** the pins given to `Adc::new`, `Dac::new` and `Pwm::new` have to be `AsRef<str>` or a constant besides
  `Into<String>`, and those given to the methods of `DeviceBench`, `BenchIo`, `BenchResult` and `Board` are generic
  instead of `&str`: a reference to another type that dereferences to `str` needs `&*name` or `name.as_str()`.
- `Ngspice::run` runs at most as many ngspice processes at the same time as there are CPUs, over all threads of
  the process; further runs wait. Tests running in parallel that each ran `Samples` started up to the square of that.
- **Breaking:** `Dc::new` panics if the step is larger than the range (0 to 1 V by 3 V), of which ngspice computes
  the start only without a message.
- **Breaking:** `SpiceDeck::voltage_between` is an error (`ProbeError::SameNet`) if both nodes are on one net, also
  under two names: it was a probe that is always 0.
- **Breaking:** `DigitalSequence::uart` panics if the sequence is `Low` before the first frame, whose start bit then had
  no edge: a receiver read other bytes. A sequence that is `HiZ` is taken, for a line with a pull-up.
- **Breaking:** `InputCharacteristics::decode` panics with the reason for a negative time (the scale of a DC sweep) and a voltage
  that is not finite, also where they led to no level change or to the panic of `DigitalSequence::push`.
- **Breaking:** `DCosim::new`, `with_sim_args` and `with_lib_args` panic for a path or an argument that ngspice does not pass
  on as it is: with an uppercase ASCII letter (`Abc` arrived as `abc`; allowed in paths on Windows and macOS), a space or one of
  ``"%'(),<=>[]{~`` (`x=8` arrived as `x` and `8`), or an empty argument, which was left out. Most of these ran without a message.
  `Verilator::build` returns an error for such a cache directory, from which ngspice could not load the library.
- **Breaking:** `spice_part!` and `kicad_part!` report a library with a `.model` and a `.subckt` of the name given, of
  which they took the first one without a message: a `.subckt` after its `.model` was simulated as the bare diode.
  Choose with `device`, which now takes `SUBCKT` too. The `Sim.Device` of a symbol chooses by itself.
- **Breaking:** `sim_model: inline` is an error for a definition between an `.if` and its `.endif` in the library: the first one
  was copied whatever the condition is, so a part could have another model than with `sim_model: include`.
- **Breaking:** the files that the body of a `.subckt` includes are read too: a missing one, and one that `files` of an
  `external` library does not declare, are errors when the part is compiled, and `sim_model: inline` is an error for such a
  `.subckt`, whose copy did not find the file. Their PSpice and LTspice constructs count for the dialect.
- **Breaking:** a parameter given twice in the `Sim.Params` of a symbol (`dc=high dc=low`) is an error for every
  `Sim.Device`, as it was for sources: the first or the last one counted, depending on the device.
- **Breaking:** a model that is or uses a `.subckt`, `.param` or `.func` in an `.if` of its library is an error, also with `sim_model:
  include` and for deferred libraries (in `to_spice`): ngspice ignores the condition for these, and takes the first `.subckt` and the last
  `.param` and `.func` whatever it is.
- **Breaking:** `kicad_part!`, `spice_part!` and `ibis_part!` report options that did nothing or contradict each other:
  `sim: []`, `ratings: {}`, an `ibis_part!` without pins, a pad twice in `extra_pads` (it made the pins `5` and
  `5#2`), and a pin twice in `unused` or `ignored`, or in both.
- **Breaking:** `cuprite_wire_ibis::parse` reports an `R_fixture` that is not positive, whose waveform gave wrong edges, a row of
  `[Diff Pin]` with one pin twice, a part of `C_comp` (`C_comp_pullup`, ...) given twice, and keywords of a `[Component]` or a `[Model]`
  after a `[Model Selector]`, which were skipped (`[Diff Pin]` was then said to be missing).
- **Breaking:** `IbisFile::series_model`, `IbisSeries::of_pins`, `IbisDiffBuffer` and `ibis_part!` report several rows of
  `[Series Pin Mapping]` between the same pins (`LookupError::SeveralSeriesPinMappings`), of which only the first model was used.
- **Breaking:** `cargo cuprite hash`, `check-footprints` and `check-board` report `--manifest-path`, which they do not use: a
  path that does not exist was ignored.
- **Breaking:** `cargo cuprite hash` fails for an archive that is nested in more than 2 others, after the lines of the other files:
  it is not opened, which was not told. `add` warns about it, and `fetch` tells it if the model is still missing.

### Fixed

- With `SharedNgspice`, the relative files of `wrdata`, `write` and `wrs2p` after the first line of a string of
  several lines given to `SpiceDeck::control` were written in the working directory of the process, where
  `Simulation::table` did not find them. They are now in the run directory, as with the program.
- The panics of `SpiceDeck::analysis`, `initial_condition` and `nodeset` (an analysis added twice, a voltage that is
  not finite) pointed inside the library. They now point at the code of the caller.
- A tolerance on a parameter that the arguments of an element set twice (`r=2k r=3k`) varied the first value, of which
  ngspice takes no notice. It now varies the last one.
- The warning of ngspice about a parameter that a `.model` does not have was `Warning: Model issue on line 3 :` in
  `Simulation::warnings`, without the model and the parameter, which are on the next lines of its output.
- PNP transistors were drawn with the emitter and the collector exchanged: the skins of the renderers have the arrow of the
  emitter at the port they name `C`. The emitter is now on top.
- `doc/schematic.md`: netlist2svg failed on some boxes with pins on both sides, such as a USB connector
  (`Invalid hitboxes for scanline constraint calculation`), since the bidirectional pins are drawn on the right, and
  netlistsvg fails on them too. The guide now uses the skin without the compaction of the layout,
  with which netlist2svg draws them.
- `Ac::linear` with 2 points computed only the first, as `ac lin 2` of ngspice does without a message.
- The rise and fall times of an `OutputCharacteristics` whose `low` is above its `high` (an RS-232 output) were
  exchanged in `DigitalDriver` and `CosimDevice`, and ignored in `DCosim`, whose output was a step.
- `DigitalSequence::pwm` panicked for a duty just below 1, such as 0.1 added 10 times, since the end of a pulse was
  rounded to after the start of the next one.
- The pins of a `Verilator` design and `Port::name` had the names that Verilator gives the ports in C++ where they
  differ from the Verilog source: the port `a__b` was the pin `a___05Fb`, and `delete` was `__SYM__delete`.
- `sim_model: inline` left out a `.model` with the name of a `.subckt` that the part uses too, and ngspice failed. The
  models of an element (`ModelSource::inline`) may be a `.model` and a `.subckt` of the same name, which was the error
  `SpiceModelConflict`.
- `sim_model: inline` copied the first of several definitions of a `.param` or a `.func`, while ngspice uses the last one
  of a library. Definitions that differ between two files of a library, where the place of the `.include` decides,
  are an error.
- The ports of a `.subckt` line with parentheses or commas (`.subckt S1 (a b)`) were read with them, as `(a` and `b)`.
- The device of a `.model` of a `VDMOS` with `pchan` at the start of a continuation line (`+pchan Vto=-2`) was `NMOS`, so that
  the correct `device: PMOS` was an error.
- The parameter `m` in the `Sim.Params` of a built-in diode or transistor, the number of parallel devices, was written into the
  `.model`, where ngspice ignored it or read it as the grading coefficient of the junction: `m=3` gave a third of the
  current. It is now on the element line, and `m_` is the grading coefficient, as in KiCad.
- An IBIS driver never switched at a corner where the column of its waveform has a value in one row only, or if the
  times of the waveform are all 0 or less. Such a waveform is not used, and is in `IbisBuffer::notes`.
- `[C Comp Corner]` of an IBIS model was ignored. It replaces `C_comp` and `C_comp_*` of the `[Model]`. `[C Comp Model]`,
  which is not simulated, is in `Model::unsupported_keywords` and `IbisBuffer::notes`.
- A `private` field of a symbol was read as a field named `private`, so that `Sim.*` fields marked so were ignored.
- Pins shared by all units of a symbol were not connected to the pins at the same place in a unit, nor were pins repeated in
  several units in any but the first, as KiCad connects them.
- A SPICE library in UTF-16, which ngspice cannot read, is an error that says so, not one about a missing `.subckt`.
- `cargo cuprite models`, `fetch` and `add` skipped the declarations in a module named `target` (`src/target/mod.rs`) without a
  message.
- `cargo cuprite` took an entry of `[env]` in `.cargo/config.toml` as a whole from the nearest file, while cargo merges `value`,
  `force` and `relative` of all the files: it could look for the models in another directory than the build.
- `cargo cuprite fetch --yes --help` was an error about `--yes`. `--help` and `--version` work with any option.
- `cargo cuprite hash --toml` wrote the names of files with some characters, such as an ideographic space, with escapes that
  are not of TOML.
- `cargo cuprite footprints` took every `.pretty` off the name of a library `a.pretty.pretty` in the line for `fp-lib-table`.

## [0.10.0] - 2026-12-27

### Added

- The pins of an instantiated part are fields (`amp.out`, `r.p1` for the pin `1`, `u.unit2.out` for a unit), so
  that the editor lists them with their pads, names and types, and a misspelled pin is a compile error. The parts
  of `kicad_part!`, `spice_part!` and `basic` have them, and the simulation parts with fixed pins
  (`IndependentSource`, `Diode`, ...). `circuit::PinNodes` is the trait of these types.
- `Netlist::to_spice` reports a pin on a port named `GND` of its `.subckt` whose net is not the ground
  (`CircuitErrorKind::GndPortNotGrounded`): ngspice connects the port to the ground whatever the
  circuit says, which gave plausible but wrong results. Rename the port in the model, or use
  `SpiceOptions::ground_net`. `SpiceElement::with_declared_ports` gives the ports of a hand-written
  `ModelSource::include`.
- `Netlist::to_spice` warns about the elements of a model whose node `GND` floats because ngspice
  reads their line as a command, such as `CD OUT GND 4p` (`CircuitWarningKind::FloatingGnd`), and
  about a port `GND` of a subcircuit that a model connects to another node than the ground, which
  ngspice ignores (`CircuitWarningKind::InnerGndPort`).
- `Netlist::to_spice` warns about pins that the model of a part does not have although the circuit
  connects them to simulated parts (`CircuitWarningKind::UnusedPinsConnected`), such as those of a third
  switch left in `unused`: the signal ended there without a message.
  `SpicePartInfo::with_ignored_pins`, and `ignored` in the `sim` block of `kicad_part!`, declare the
  pins where that is intended.
- `cargo cuprite check-board` warns about patterns of net classes, in the project (`.kicad_pro`) beside the
  board, that are for no net of the netlist: after a subcircuit is renamed, DRC silently stops checking their
  clearances and widths.
- `CircuitBuilder::erc_allow_pin` allows an ERC rule for one pin of a part, such as an output or a GPIO that is
  grounded on purpose. `erc_allow` allows it on the whole net, which hides an output of another part
  shorted to the same ground. `ErcReport::unused_allowances` lists the allowances of both kinds that
  excluded nothing.
- `pin_types` of `kicad_part!` corrects the electrical types of pins, for symbols with wrong or
  `unspecified` ones.
- The ERC rule `ErcRule::NoDcPath` (a warning) reports a net that connects only capacitors, such as the
  middle of two in series: nothing sets its DC voltage, and ngspice failed with a singular matrix.
  Circuits that were clean may get this warning; `erc_allow` excludes it where it is intended.
- The violations of ERC have notes at the lines that connected or labeled their pins. They pointed only
  to the line of the part, which does not tell the connection of a part with many pins.
- The violations of `check_subcircuit` on a net without a label have a note with the ports it is
  (`net "Net-(D1-A)" is the port vsys`).
- A field of a struct deriving `Interface` can be another interface (`SpiPorts<T>`), an array
  (`[T; 26]`), or an array of interfaces, for a bus or the pins of a connector. The names of the values are
  the paths to them (`spi.miso`, `digital.0`).
- `CircuitBuilder::connect_interface` connects two interfaces of the same type as a whole. Leaving a
  signal out, or connecting it to another one, is no longer possible there, and different types are a
  compile error.
- `kicad_part!` accepts symbols without pins, such as `Mechanical:MountingHole`, fiducials and logos. They are
  in the netlist and excluded from the simulation.
- `footprint_pads` of `kicad_part!` lists the pads of a footprint whose file cannot be in the repository. The
  symbol is checked against the list, and the list against the file where it is there.
- `PartExt::with_footprint` also takes the text `"Library:Name"`. One of another form is the error
  `CircuitErrorKind::InvalidFootprint` of `to_netlist`.
- Net labels, and the names of hidden `power_in` pins, can have KiCad's text markup (`~{RESET}`, `V_{OUT}`,
  `x^{2}`), which was the error `InvalidName`.
- `PartExt::with_ref` gives a part its reference (`with_ref("R4")`), such as the one printed on a board that
  is already made. The automatic references skip it.
- `BuiltCircuit::with_references` keeps the references of an earlier version of the circuit, from its
  `NetlistSnapshot` or a table by instance path (`circuit::References`): a part added in the middle
  no longer renumbers those after it. Warnings tell which references were not kept.
- `SpiceOptions::exclude_unsupported` leaves the parts without SPICE information out of a simulation, for a test
  bench that needs only a few parts of a circuit. `SpiceNetlist::excluded` lists them.
- `SpiceDeck::run_retrying_if` takes what to retry with other simulator options, also a run that succeeded with
  warnings.
- `AcResult::max_transfer` gives the highest ratio of an output to an input, for the limit of a crosstalk or
  a leakage. An output of exactly 0, which `transfer` rejects, is allowed.
- `Simulation::warning_nodes`, the log and the message of `SimulationError::Ngspice` tell where the nodes that
  ngspice names are in the circuit: the net with the parts on it, by their instance paths, or the part
  whose model has the node.
- Schematic drawings mark the parts that are not populated (`R2 DNP`) and the pins with a no-connect mark
  (`(NC)` after the name on a box, a flag `NC` on a symbol).
- Schematic drawings infer the symbol of a part with two pins from its KiCad symbol in the library `Device`
  (`R`, `C`, `L`, `D`, `Crystal` and their variants) where its SPICE description does not tell it. A
  resistor excluded from the simulation was drawn as a box.

### Changed

- Schematic drawings have the bidirectional pins of a box on the right, and group the pins on each side by
  type: supplies, inputs, other pins and grounds on the left. Names are written without the markup of KiCad
  (`~{RESET}` as `~RESET`, `V_{CCA}` as `VCCA`).
- `PartExt::with_footprint` is generic over its argument. Code that gives it a `LibId` still compiles, except
  where the type was inferred: write `"Library:Name"` instead of `"Library:Name".parse().unwrap()`.
- **Breaking**: `CircuitBuilder::instantiate_part` returns a type chosen by the part (`Part::Pins`), a struct
  with a field for each pin for the parts of `kicad_part!` and `spice_part!`, instead of `PartNodes` (see Added). Code that
  indexes the result (`u["out"]`) or uses its methods still compiles. To migrate:
  - Add `type Pins = PartNodes;` (`circuit::PartNodes`) to each hand-written `impl Part`.
  - Where a `PartNodes` is needed, such as in an array of different parts, write `&*u`.
  - `Overridden` has a type parameter. Write `impl IntoPart` for the parameter of a function that takes
    one, and `impl Part<Pins = Resistor0603Nodes>` for its result. It can no longer be made with a
    literal: use the methods of `PartExt`, or change the `overrides` of `PartExt::into_overridden`.
    A function that returns any part with overrides is `fn f<P: Part>(part: P) -> Overridden<P::Pins>`; with
    the bound `P: Part + PartExt` it does not compile.
  - Arms of a `match` or an `if` with different parts have different types: see `doc/circuits.md` section 3.
  - The macros generate the types `<part>Nodes` and `<part>Unit<n>Nodes`: rename a type of yours with the
    same name. Two pins that would have the same field, such as `2` and another pin with the ID `p2`, are
    a compile error: change the ID in `pins`.
  - The fields can wait: update with the pin IDs as they are, and check that the netlists are the same. Then
    replace all of `u["out"]` with `u.out` (`u["1"]` with `u.p1`, `u["in"]` with `u.r#in`) by search and replace, and
    put back those that do not compile, such as the pins of a `Box<dyn Part>`, an `impl Part` or a `Behavioral`.
- `cargo cuprite check-board` lists the components of which only the reference differs, and the nets of which
  only the automatic name does, at the end, so that they do not hide the other differences.
- `cargo cuprite check-board` compares only the name of the file in the field `Sim.Library`. The directory,
  which differs between machines and versions of a crate, made the check fail.

### Fixed

- A net named `LIMIT`, `TEMPER`, `GAUSS`, `AGAUSS`, `UNIF` or `AUNIF`, also in a subcircuit
  (`/x/LIMIT`), made ngspice fail or crash if the expression of a `B` source used it. Its node in the SPICE
  netlist now ends with a `_` (`/x/LIMIT_`); the name of the net does not change.
- `kicad_part!`, `cargo cuprite check-footprints` and `check-board` read the footprints and boards with teardrops
  that the release candidates of KiCad 9.0.0 wrote without a parenthesis (`(curved_edges no)filter_ratio 0.9)`),
  as KiCad does, instead of the error "unexpected text after the top-level expression".
- The name of a field `r#in` of a struct deriving `Interface` is `in` in `Interface::names`, `Interface::value`
  and the messages with the name of a port (`port in`). It was `r#in`: change the names given to `value`.

## [0.9.0] - 2026-12-19

### Added

- `values::pairs` and `values::divider` choose pairs from a list of values (those in stock, of a kit, or
  already on the board), as `ESeries::pairs` and `ESeries::divider` do from a series.
- `KicadBom::close_values` suggests how to stock fewer kinds of parts: the values of resistors,
  capacitors and inductors that a value used more often is close to, and the pairs of other values that
  make them with at most half the error in series or in parallel. `CloseValueOptions` sets how close,
  the columns that do not tell parts apart (`ignoring("MPN")`), and the values that are not to be
  replaced (`keeping("3.9n")`). It was a part of the example `sensor_frontend`.
- `NetlistDiff::renumbered` gives the components whose reference changed, with the old and the new one.
- `Samples::run_with_worst_corners` runs the samples, then the worst corners of each metric found from
  them, and gives the results of both. `SampleResults::chain` joins the results of two runs.
- `full_duplex` of `cuprite_wire_embedded_hal` gives the model of an SPI chip the bytes of a transaction
  as the chip sees them, however the driver splits them into operations, and the byte sent where
  embedded-hal does not define it is the model's choice.
- `cargo cuprite footprints <directory>` copies the footprint libraries of `cuprite_wire` and of the
  other crates a project uses into a directory of it, and prints the lines for `fp-lib-table`, so that
  the KiCad project opens on every machine. With `--check` it fails if the copies differ. A crate
  declares its libraries with `footprints = ["libs/my_parts.pretty"]` in
  `[package.metadata.cuprite_wire]` of its `Cargo.toml`.
- `cargo cuprite check-footprints <netlist>...` checks that the footprints in netlists for KiCad exist
  and have the pads the netlists use, which nothing did for hand-written parts and `with_footprint`
  before the import into pcbnew. It warns of pads that no pin is on, such as a forgotten exposed pad.
  `--footprints <directory>` adds the libraries of the project.
- `cargo cuprite check-board <netlist> <board>` checks that a board (`.kicad_pcb`) is as after an import
  of the netlist: the components, their references, values, fields and footprints, and the nets of the
  pads. In CI it finds a circuit that was changed without importing the netlist again.

### Changed

- The summary of a `NetlistDiff`, also in the message of `NetlistSnapshot::assert_matches`, lists the
  components of which only the reference changed, and the nets whose automatic name did, in a section at
  the end.
- The `Display` of a `NetlistDiff` does not end with a newline any more, as that of the other reports:
  write it with `println!`, not `print!`.

## [0.8.0] - 2026-12-19

### Added

- `SpiceElement::from_library` is an element of a SPICE library that is read only when the SPICE
  netlist is made, with the pins mapped to the ports by name. ERC, the KiCad netlist, the BOM and
  the schematic need no file, so a part with a vendor's model that may not be redistributed can be
  shared. The path may have environment variables, and `to_spice` makes the checks the macros
  make. A missing library is the error `SpiceLibraryMissing` (those of all the parts are reported
  at once, and once for a part with several elements of the same model), and a model that does not fit `InvalidSpiceModel`. `ModelLibrary` gives the dialect
  where it is not to be detected, and `SpiceElement::with_model_device` the device of a
  `.model` (`ModelDevice`): one of the other polarity (`PNP` for `NPN`) is an error too.
- `library: deferred("${VAR}/...")` in `spice_part!` and in the `sim` block of `kicad_part!` is a
  library that may be missing when the part is compiled: the macro generates the same part either
  way, with `SpiceElement::from_library`, and checks the model if it is there. With the environment
  variable `CUPRITE_WIRE_REQUIRE_MODELS` set, a missing one is a compile error.
- `library: external { url, page, files: { "name" => "SHA-256" }, entry }` in the same places, and
  `ExternalLibrary` for `SpiceElement::from_library`, declare where to get such a library and what its
  files are, instead of a path. The files are looked up in `$CUPRITE_WIRE_MODELS_DIR`, or the cache
  directory of the user, and only used if their hashes match; the error of a missing one says where to
  get it. `external("name")` takes a declaration from `[package.metadata.cuprite_wire.models.name]` in
  `Cargo.toml`, for several parts with the same library. Builds and simulations download nothing.
- The new crate `cargo-cuprite` is a cargo subcommand that gets these libraries.
  `cargo cuprite models` lists those the project and its dependencies declare, `fetch` downloads the
  missing ones after asking, `add` takes them from files and archives downloaded by hand, and `hash`
  prints the hashes for a declaration. An archive that unpacks to more than 1 GiB is read up to there,
  with a warning. Declarations in macros and `ExternalLibrary::new(...)` are read from the sources; one
  with values that are not string literals is a warning, unless the `Cargo.toml` of its crate declares
  the same files. Declarations in the `Cargo.toml` of a crate that does not
  depend on `cuprite_wire` are skipped with a warning. `doc/vendor_models.md` section 6.
- `deferred` and `external` for the IBIS file of `ibis_part!` and of the `ibis` block of `kicad_part!`.
  Without the file, the part of `kicad_part!` still works for everything but the SPICE netlist: its
  `new` does not read the file and returns the part, not a `Result`. The buffers of `ibis_part!`
  return the new error `IbisBufferError::Missing`. A function `library` takes the place of the
  constant `LIBRARY`, and `component` is required. `spice::ibis::read_library` reads such a file
  without a macro.
- `device` in `spice_part!` and in the `sim` block, the device a `.model` must be, and `ports` in
  `spice_part!`, the ports as the pins in the order given. A deferred or external library needs them.
- The guide `doc/vendor_models.md`. Sections 2 and 3: how to share parts with vendor models between
  projects, and how to check that no model gets into a published crate. Section 7: the steps of
  publishing a crate of such parts and of using one.
- `Sensitivity::is_negligible`: whether a value has hardly any effect on the metric, as
  `SampleResults::worst_corners` decides it.

### Changed

- The `Display` of a `Sensitivity` says `(negligible)` instead of `(not monotonic)` for a value whose
  effect is too small to be combined in the worst corners, where numerical errors alone look like this.
- The compile error of a SPICE library or an IBIS file that is missing suggests `deferred` and `external`.

### Fixed

- `to_spice` does not report `GroundMissing` for a circuit with a ground when the elements of a part
  are left out because of another error.

## [0.7.0] - 2026-12-16

### Added

- `CircuitBuilder::instantiate_board` instantiates a subcircuit as a board of its own. A global
  label on it connects only the nodes of the board and names the net `board:NAME`, so that the
  grounds of two boards are connected only by a wire: ERC reports a missing one, and a simulation
  has its resistance. `naming::NodeLabel::board` is the board of a label. A board inside a board is
  reported as `NestedBoard`, and a unit of a shared part placed on a board without the part as
  `SharedPartAcrossBoards`. Circuits without boards are unchanged. `doc/boards.md`.
- `BuiltCircuit::boards` gives the circuit of each board alone (`circuit::Board`), for its KiCad
  netlist, BOM, snapshot and schematic, the same as if the board were described without the others.
  In the whole circuit, references are numbered on each board and written after its name
  (`supply/R1`, the SPICE element `Rsupply:R1`), and `netlist::Component::board` is the board of a
  component. `to_kicad` on a circuit with boards is the error `KicadNetlistOfBoards`.
- ERC rules for circuits of several boards, both warnings: `ErcRule::BoardPortNotConnected` (an
  interface node of a board is connected to no pin outside it; silenced by `no_connect`; the message
  names the pins on the board by part, such as `supply/J1: 8`) and `ErcRule::BoardNetNamesDiffer`
  (the boards connected by a net have no name for it in common).
  `erc::NodeMark::board` is the board a mark was attached on. `doc/erc.md` section 3.2.
- `CircuitBuilder::connect_pins` connects two rows of nodes by their numbers, such as the pins of
  two connectors, and `CircuitBuilder::connect_pin_map` by a table of numbers. Different numbers of
  nodes are reported as `PinCountMismatch`, and a wrong or repeated number in the table as
  `UnknownPinNumber` or `DuplicatePinNumber`. `doc/boards.md` section 2.
- `doc/boards.md`: a guide to circuits of several boards, with the example `supply_and_lamps`
  (feature `kicad-libraries`), a supply board and two lamp boards of the same design.
- `KicadBom::display_row` writes a row with the labels of its columns (`Refs=R1,R2 Value=10k ...`),
  for the message of an assertion.
- `FrequencyResponse::modulus_margin` gives the smallest distance `|1 + T|` of a loop gain from -1
  (`ModulusMargin`), which also finds a resonance that the phase and gain margins miss.
- `Signal::phasor` gives the complex amplitude of the sine of a frequency in a transient analysis,
  for the frequency response of a circuit without an AC analysis (a switching converter).
  `analysis::Complex` implements `+`, `-`, `*`, `/` and the negation.
  `doc/verification.md` sections 1.2, 2.2 and 2.4.
- `Signal::thd` gives the total harmonic distortion of a sine in a transient analysis, over whole
  periods of the fundamental. Points too far apart for the highest harmonic are an error.
  `doc/verification.md` section 1.2.
- The guides link to the examples on GitHub, as the packages on crates.io do not contain them, and
  `doc/verification.md` section 1.5 shows how to check the warnings of ngspice in a test.
- `Tolerance::absolute` is a tolerance added to the value, in its unit, for a quantity that is 0
  nominally: an offset voltage or a temperature coefficient (`tc1`). It must not make the value of
  an `R`, `C` or `L` element 0 or change its sign (`InvalidTolerance`). `doc/verification.md`
  section 5.
- The op-amps of `basic` have their input offset voltage as a SPICE parameter: `vos` of
  `OpAmpSot23`, `vos1` and `vos2` of `DualOpAmpSoic8`, 0 by default.
- `SampleResults::worst_corners` makes the corners expected to give the lowest and the highest value
  of a metric from the results of `Samples::nominal` and `Samples::one_at_a_time`: the worst case of
  a circuit with more tolerances than `Samples::corners` takes. Values both ends of which move the
  metric the same way are taken in every combination, with the others at either end.
  `SampleResults::sensitivities` lists how much each value changes the metric (`Sensitivity`), the
  largest first.
  `doc/verification.md` section 6.1.
- `SampleResults::limits` compares several metrics with their limits over the samples, with a
  `LimitReport` of every one of them: the nominal, lowest and highest values, the margin left and how
  many of the Monte Carlo draws are within the limits. Printed, it is a table, with the samples of the
  values outside. `doc/verification.md` section 6.2.
- `Samples::from_variations` makes samples from `Variation`s of your own, to run in parallel like the
  others.
- `SpiceNetlist::retain_tolerances` leaves out tolerances, e.g. those of the test bench, from the
  samples. `naming::is_within` tells whether an instance path is in a subcircuit.
- `Ratings::rms_current` (`rms_current` in the `ratings` option of the macros) is a maximum RMS
  current, such as the ripple current of a capacitor; the stress check compares it with the RMS over
  the window of a transient analysis (`Quantity::RmsCurrent`). `doc/verification.md` section 7.
- `StressCheck::for_parts` checks only the parts selected by their instance path. The report says
  how many were left out (`StressReport::left_out`), and selecting no part panics.
- `StressCheck::for_quantities` checks only the selected quantities, e.g. without the RMS current
  over the short window of an inrush. The check and its report say how many ratings were left out
  (`left_out_quantities`), and selecting none panics. `doc/verification.md`
  sections 7.2 and 7.3.
- Power, current and RMS current ratings work for transistors (`Q`, `M`, `J`, `Z`), switches (`S`)
  and subcircuit models (`X`), which were the error `InvalidRating`. The netlist of a part with
  such a rating has a 0 V source in series with each of its pins, which measures the current; other
  netlists are unchanged. `doc/verification.md` section 7.
- `SpiceDeck::run_retrying` and `Simulator::run_retrying` run a deck again with other `SimOptions`
  when it does not converge. `Simulation::retry_options` gives the options that were needed, and
  `SimulationError::is_convergence` tells a failure to converge from a mistake in the deck.
  `doc/spice_netlist_usage.md` section 3.2.
- `SpiceDeck::run_retrying_by` retries with a closure that runs the deck, for a co-simulation, whose
  models are made anew at each attempt. `doc/cosimulation.md` section 5.
- Co-simulation runs a `tran` with `uic` (`Tran::with_uic`), which was the error
  `SimulationError::Cosimulation`: the models start at the first point ngspice gives, one small time
  step after time 0. `doc/cosimulation.md` section 2.
- `cosim::peripherals::Dac` drives an output pin to the voltage of a code, and `Board::dac` of
  `cuprite_wire_embedded_hal` gives the firmware a DAC channel (`DacPin`, `DacChannel`). A code that
  does not fit and a reference the pin cannot reach panic.
- `cosim::DeviceBench` runs the models of a co-simulation without a circuit and without ngspice: the
  devices are wired to each other, a closure gives the other voltages, and the result has the
  voltage of each pin as a `Signal`. It is fast enough to test a driver in hundreds of cases.
  `doc/cosimulation.md` section 2.3, and section 4.4 for the firmware and the chips of
  `cuprite_wire_embedded_hal`; the example `i2c_eeprom_firmware` loses the power at many moments of
  a save.
- `DeviceBench::run_until` runs until a condition is true, and is an error if it is not by a time
  limit, so that a test does not pass because its run stopped before its checks. `Board::block_on` of
  `cuprite_wire_embedded_hal` (feature `async`) runs a test written as a future this way and returns
  what it gives. `doc/cosimulation.md` sections 2.3 and 4.4.
- `DeviceModels::with` and `with_peers` take a model borrowed for a shorter time than those bound
  before.
- `Board::time` of `cuprite_wire_embedded_hal` is the simulated time, for a test that checks how long
  something took (a timeout, a write cycle).
- A model shared as an `Rc<RefCell<_>>` is a `DeviceModel`, and a chip shared so is an `SpiChip` or
  an `I2cChip`, so that a test keeps a clone to look at it or change it during the run. A borrow held
  when the run calls it is a panic that says to end it before the next `.await`.
  `doc/cosimulation.md` section 4.4.
- `cosim::peripherals::Pwm::pin`, as `Adc` and `Dac` have.
- `cosim::DeviceIo::warn` lets the model of a device or a chip give a warning, such as a use against
  its datasheet, that a test reads: in `Simulation::warnings`, after those of ngspice, and in the new
  `BenchResult::warnings`, with the device and the time. The message of a
  `SimulationError::Cosimulation` has the warnings before it. `doc/cosimulation.md` section 2.
- `Board::allow_busy_loops` of `cuprite_wire_embedded_hal` (feature `async`) says that the tasks wait in
  loops that yield, which silences the warning about a task woken without end.
  `doc/cosimulation.md` section 4.2.
- `IbisDiffBuffer::notes` lists the defaults taken for the `NA`s of `[Diff Pin]`, and
  `ModelType::is_receiver` of `cuprite_wire_ibis` tells whether a model receives.
- `cosim::DeviceIo::levels_settle_at` tells when the edges of the levels set in a step end, for a model
  that carries out something for another one. `doc/cosimulation.md` section 2.
- `cosim::peripherals::wait_over` tells whether a wait from one time to another is over, for models of
  your own: it allows for the rounding of a time point as `reached`, but never for more than a
  thousandth of the wait. `doc/cosimulation.md` section 3.
- `Simulation::warnings` has a warning if the circuit has a switch (`S` or `W`, also in the model of a
  part) and the deck an `ac`, `noise`, `pz` or `sp` analysis: ngspice takes the switch as open there, also
  if it is closed at the operating point, and gave a wrong gain without a message. A deck with such an
  analysis writes the expanded circuit into a file of the run directory for it (`listing e`).
  `doc/verification.md` section 1.5.

### Changed

- **Breaking**: a `Variation` has an `Adjustment` for each value, a `Factor` or an `Offset`.
  `Variation::with` and `set` still take a number as a factor; `Variation::factor` is replaced by
  `get`, which returns `Option<Adjustment>`, and `iter` gives `Adjustment`s. `Tolerance::low` and
  `high` return the `Adjustment` to the end of the range instead of the percentage, and replace
  `low_factor` and `high_factor`.
- **Breaking**: `stress::Quantity::ALL` is a slice instead of an array, and has
  `Quantity::RmsCurrent`.
- **Breaking**: `SimulationError::Ngspice` has the field `retries`, the options `run_retrying` tried
  without success, and is `#[non_exhaustive]`: match it with `..`.
- **Breaking**: a run of `cuprite_wire_embedded_hal` panics if an output, a DAC or a PWM duty of its
  `Board` was set before the first run. `Firmware` drove it from time 0 and `AsyncFirmware` ignored
  it; set it in the closure making the task.
- **Breaking**: a `rise`, `fall`, `width` or `period` of `Waveform::Pulse`, or a `frequency` of
  `Waveform::Sin`, that is not above 0 panics: ngspice replaced 0 with a time of the analysis. An
  infinite `period` is a single pulse, and an infinite `width` and `period` a step.
  `doc/spice_netlist_usage.md` section 3.
- **Breaking**: `Noise::decade`, `octave` and `linear` panic if `stop` is not above `start`: ngspice
  had no band to integrate the noise over.
- **Breaking**: the `tdelay` of an `IbisDiffBuffer` (and of `DiffPin` in `cuprite_wire_ibis`) is the
  delay of the non-inverting pin after the inverting one, as the IBIS specification says. It was
  taken the other way around, so `IbisDiffDriver` delayed the wrong pin: negate the one given to
  `IbisDiffBuffer::new`. `doc/ibis.md` section 5.
- **Breaking**: `NA` in `[Diff Pin]` takes the defaults of the specification: `IbisDiffBuffer::vdiff`
  is 0.2 V for a pair that receives, which was `None`, and the `tdelay` at the minimum corner is 0,
  which was the typical one. `DiffPin::threshold` and `DiffPin::delay` of `cuprite_wire_ibis` give
  them.
- **Breaking**: a field named `Reference`, `Value` or `Footprint` (`with_field`,
  `KicadPartInfo::fields`) is the error `ReservedFieldName` of `to_kicad`, and a compile error in the
  `fields` of `kicad_part!`: pcbnew ignored it. Use `with_value` and `with_footprint`.
- The automatic name of a net comes from a placed pin: the units of a shared part that are not placed
  no longer name a net that has another pin, as in KiCad. Such a net may have another name in the KiCad
  and SPICE netlists and in a snapshot (`Net-(U1B-V+)` for `Net-(U1A-V+)`).
  `unconnected-(...)` counts the placed pins only.
- The results of typed analyses and `wrdata` have 16 digits instead of 9 (`set numdgt=15` in the
  control block), which `print` writes to the log as well. The last point may be at the stop time but
  for a rounding error, so values and windows at the ends of a result allow one.
- An async SPI or I2C transaction of `cuprite_wire_embedded_hal` in which the chip changes the level
  of an output ends with the edge, 2 ns later with `OutputCharacteristics::cmos`. Others take the same
  time as before. `doc/cosimulation.md` section 4.3.
- The sources of a `CosimDevice` have what the pins start with as their DC value in the netlist (`DC 1
  EXTERNAL`, which was `DC 0 EXTERNAL`). After a panic of a model the outputs go back to it for the rest
  of the run, instead of to high impedance.
- `CosimClient.start` throws a `RangeError` for a value that is not a finite number, as `set` does; it
  was ignored.

### Fixed

- `FrequencyResponse::phase_margin` was wrong by 360° for a loop coupled by capacitors, for one whose
  phase starts near ±180° (two integrators) and for one whose phase turns by 360° below 0 dB, and
  `gain_margin` did not see a crossing of +180°. A loop whose `T` goes around -1 has a negative phase
  margin. `doc/verification.md` section 2.2.
- The edges of a waveform shorter than the 9 digits of a time, such as 100 ps at 100 ms, were read as
  having no length.
- `Stats::quantile` was NaN next to an infinite value.
- A SPICE model that uses a definition whose name has an operator in it, such as `CORE/NS`, was
  bound without it: an inline model (`sim_model: inline`) lacked the definition, and its dialect and
  an encrypted block in it were not seen.
- An inline SPICE model took the value of a `.param` up to the first space only (`r = 1k + 2k` was
  `1k`). A value that ends with an operator is a compile error.
- ngspice's `.if (...)` in a library was taken for PSpice's `IF(...)`, which chose the PSpice mode.
- A KiCad symbol derived with `extends` whose `Datasheet` or `Description` is empty takes that of its
  base symbol, as in KiCad.
- A second `[Package]` of an IBIS component replaced the first one. It is an error, as for the other
  keywords.
- A `Firmware` made again on the same `Board` started with the outputs, DACs and PWM duties the one
  before it had left. It starts from power-on, as `AsyncFirmware` does in each analysis.
- `AsyncFirmware` drops the future of the analysis before ahead of the next power-on, so that its
  destructors do not undo what the new future sets.
- In an `AsyncFirmware`, what a task signaled to another one polled before it arrived at the next time
  point only, which in a `DeviceBench` may be the end of the run. It arrives at the same time. A task
  in a busy loop is polled up to 1000 times a point, with a warning in the result.
- The waits of an `AsyncFirmware` (`Delay`, `Wait`, transactions) did not wake their task, so they
  never ended in a combinator that polls only the futures woken, such as `FuturesUnordered`.
- A pin that a chip changes in an async transaction read as before it just after the transaction: a
  driver waiting for a data-ready line, reading and waiting again read the same data twice. The
  results of such a driver may change, by one conversion in time or in the number of samples it
  discards: the new ones are right.
- The operating point of a second transient analysis of a co-simulation was computed with the outputs as
  the first one left them. It has them as the device starts them.
- `op`, `dc` and `ac` in a deck with a `CosimDevice` took all its outputs as in high impedance and its
  controls as 0 V. They see them as the device starts them, though ngspice takes an output as open in
  the small-signal part of `ac`. `doc/cosimulation.md` section 2.
- From about 2 s of simulated time on, an async transaction did not wait for the edges of the chip's
  outputs, so that a driver could read the same data twice. A short delay, the high time of a `Pwm` and
  the period of a `Periodic` were cut short in the same way, later in a run.
- Running a deck with `SharedNgspice` in the `step` of a model waited forever. It is
  `SimulationError::SharedLibrary`.
- In WebAssembly, ngspice took time points up to `5e-5` of the time step apart as one, and lost edges
  of the outputs. Build `libngspice.a` again with `tools/build_ngspice_wasm.sh`; a program is linked
  again when the library changes.
- `CosimClient`: the names of the values set before the run did not match in another case, and an
  unknown one was not reported. A `start()` in `onSample` or `onFrame` mixed the readings of the two
  runs or was stopped at once, and after a `stop()` there the rest of the readings were still passed.
- A pad that a pin of a unit that is not placed shares with one of a placed unit (the common pad of two
  diodes, such as `Diode:BAT54SDW`) was missing in the KiCad netlist.
- The supply symbols of a schematic had the name of the first global label attached to the net, not the
  name of the net, if it has several.
- A `datasheet` or `description` of `Some("")` is left out of a snapshot, as `~` is, and a KiCad pin name
  of `Some("")` out of the boxes of a schematic.

## [0.6.0] - 2026-12-14

### Added

- `doc/spice_netlist_usage.md` section 3 lists what a simulation leaves out because it depends on
  the layout (trace parasitics, coupling between inductors, crosstalk, radiation) and how to add it
  to a test bench.
- `doc/getting_started.md`: a guide from an empty Cargo project to a netlist imported into pcbnew
  (parts, a subcircuit and its ERC and SPICE tests, the board, its snapshot), with the example
  `getting_started` (feature `kicad-libraries`, for the connector from the KiCad libraries).
- `netlist::snapshot`: `Netlist::snapshot()` writes a normalized text of the netlist to commit
  (components by instance path with their value, footprint, symbol, flags and fields; nets with
  one pin per line), so that `git diff` shows the circuit change. `NetlistSnapshot::diff` gives
  the `NetlistDiff` of two snapshots (components added, removed or changed, nets renamed, added or
  removed, pins moved), and `NetlistSnapshot::assert_matches(path)` fails a test with it when the
  netlist differs from a committed snapshot, or rewrites the file with
  `CUPRITE_WIRE_UPDATE_SNAPSHOTS=1`. The example `sensor_frontend` commits its snapshot.
  `doc/verification.md` section 8.
- `spice::stress`: maximum `Ratings` of parts (power, voltage, current) and the check of a
  simulation against them. `PartExt::with_ratings`, `SpicePartInfo::with_ratings` and the
  `ratings` option of `kicad_part!` and `spice_part!` give them; the parts of `basic` have
  typical ratings (0.1 W and 75 V for `Resistor0603`, ...). `StressCheck::new(netlist)` gives the
  probes to record in a `Tran` or an `Op`, with a `derating` factor and a `window`, and
  `report` / `report_op` return a `StressReport` of each rated quantity (average power, or its peak
  over a `Dc` sweep, peak voltage across the part, peak current) with where the parts were instantiated, and the parts
  without ratings. `to_spice` reports ratings its elements cannot give as `InvalidRating`.
  `SpiceDeck::device_parameter` probes a device parameter (`@r1[p]`), saved before the analysis.
  `doc/verification.md` section 7.
- `schematic`: `Netlist::to_schematic` draws the circuit as a Yosys JSON netlist for
  netlist2svg (or netlistsvg) and its analog skin, which lay it out as an SVG. Two-terminal parts
  get their symbol from their SPICE element (resistor, capacitor, inductor, diode, sources), other
  parts are boxes with their pins, supply nets get a supply or ground symbol at each pin, and the
  other labeled nets are named by a flag. Op-amps (one cell per unit), LEDs, Schottky diodes and
  NPN / PNP transistors are recognized from their KiCad pins and symbol names; a part gives its
  own symbols with `Part::schematic_symbols` (`SchematicSymbol`), and an instance with
  `PartExt::with_schematic_symbols`.
  `Netlist::to_schematic_with` with `SchematicOptions::subcircuit` draws a subcircuit instance
  alone, the nets connected to its interface named by flags after the interface values, or returns
  an `UnknownSubcircuitError` with the known paths. `to_netlist` reports the pins of the symbols
  that the part does not have (`UnknownPinId`).
  `doc/schematic.md` is the guide (writing the drawing, the renderers, the symbols); the example
  `sensor_frontend` writes its drawings with `--schematic`. The devcontainer has netlist2svg and
  netlistsvg, and `cargo xtask schematic` draws the goldens and the example with both.
- `spice::measure`: measurements of a waveform, as ngspice's `meas` in Rust.
  `SweepResult::signal(&probe)` returns a `Signal` (linear between its points), cut with
  `window(range)`, with `min` / `max`, `peak_to_peak`, `integral`, `average`, `rms`,
  `crossings` / `first_crossing` / `last_crossing` of a `Threshold` (`rising`, `falling`, `either`),
  `rise_time` / `fall_time` between `Levels`, `delay` to another signal, `overshoot`,
  `settling_time`, `final_value`, `period`, `frequency` and `duty_cycle`. The new guide
  `doc/verification.md` covers verifying a circuit in tests, and `examples/sensor_frontend`
  uses each of its sections.
- `spice::measure::FrequencyResponse`: measurements of an AC analysis, from
  `AcResult::response(&probe)`, `transfer(&output, &input)` or `loop_gain(&returned, &driven)`
  (Middlebrook's injection). The gain in dB and the continuous phase are interpolated over the
  logarithmic frequency: `gain_at` (`Gain`), `peak`, `db_crossings`, `band` around a `Reference`
  (`Band` with `width` and `q`), `phase_margin` (`PhaseMargin`) and `gain_margin` (`GainMargin`).
  `doc/verification.md` section 2.
- `spice::analysis::Noise`: the typed noise analysis (`decade`, `octave` and `linear` of an output
  voltage and an input source). Its `NoiseResult` has the output and input noise densities
  (`output_density`, `input_density`, `*_density_at`) and their RMS integrals over a band
  (`integrated_output`, `integrated_input`). A run fails with the reason when the input source
  has no AC value. `doc/verification.md` section 3.
- `values`: component values. `ESeries` (E3 to E192, IEC 60063) rounds a value to a series
  (`nearest` in ratio, `round_up`, `round_down`), tests membership (`contains`), lists the values
  in a range (`values_in`) and chooses pairs of values for a target (`pairs` with a function,
  `divider` for a ratio; `Pair`). `parse_value` reads a value in KiCad's notation (`4k7`,
  `100nF`, `1M` for mega) and `format_value` writes one (`Style::Si` `4.7k`, `Style::Rkm` `4k7`).
  `doc/verification.md` section 4.
- `spice::variation`: tolerances of parts, for corner and Monte Carlo analyses.
  `PartExt::with_tolerance` (the value of an `R`, `C`, `L`, or the DC value of a `V`, `I`) and
  `PartExt::with_param_tolerance` (a named parameter) give a part a `Tolerance` (`percent`,
  asymmetric `range`, with a `Distribution`, uniform or `gaussian`); a part type gives its own with
  `SpicePartInfo::with_tolerance` / `with_param_tolerance`. `SpiceNetlist::tolerances` lists them
  (`Toleranced`), and `SpiceNetlist::vary` makes the netlist with the values multiplied by the
  factors of a `Variation`. `to_spice` reports a tolerance on a value that is not a number, is 0, or
  is replaced by a parameter such as `r=2k` (`CircuitErrorKind::InvalidTolerance`), and warns about
  one on a source with a waveform, which a transient analysis takes as it is
  (`CircuitWarningKind::ToleranceNotInTransient`). `doc/verification.md` section 5.
- `spice::variation::Samples`: corner and Monte Carlo analyses. `Samples::corners` (every
  combination of the ends of the tolerances, up to `MAX_CORNERS`), `one_at_a_time`,
  `monte_carlo(count, seed)` (drawn from the distributions; the same seed gives the same samples
  within a version) and `nominal`, combined with `chain` and `with_temperatures`. `Samples::run`
  runs a closure on the deck of each `Sample` on several threads, and returns `SampleResults`
  in the order of the samples (`lowest_by`, `highest_by`, `stats` with `Stats`) or the first
  failing sample (`SampleError`). `doc/verification.md` section 6; the example `sensor_frontend`
  checks the gain of its preamplifier over the corners and temperatures.
- `Net::interface_ports` (`subcircuit::InterfacePort`): the interface values of the subcircuit
  instances a net is connected to.
- `Part::unit_pins` (`parts::UnitPins`, empty by default): the pins of each unit of a part with
  several units, keyed by their role in the unit (`UnitPins::new` panics if a role is given
  twice). `PartNodes::unit(n)` (`get_unit`, `units`)
  gives the nodes of a unit as a `circuit::UnitNodes`, indexed by role (`u.unit(2)["out"]`), with
  the pins common to every unit under their pin IDs. `to_netlist` reports unknown pins
  (`UnknownPinId`), pins with several roles (`DuplicateUnitPin`), roles named like a common pin
  (`UnitRoleCollision`) and units that differ from the KiCad pin information (`UnitPinMismatch`).
- `kicad_part!` implements `Part::unit_pins` for a multi-unit symbol: a unit whose pins are all at
  positions of an earlier unit takes the roles of that unit's pins (the gates of `74xx:74LS00`,
  whose pins have no names), and the other units have roles of their own: the pin IDs, or the
  names given by the new option `unit_pins: { "2" => "out", ... }` (keyed by pin number). The
  generated documentation has a column of roles. `basic::DualOpAmpSoic8` names its roles `out`,
  `in_n` and `in_p`.
- `CircuitBuilder::shared_part` and `CircuitBuilder::place_unit`: a part whose units are placed one
  by one, in the circuit that has it or in the subcircuits inside it (a `circuit::SharedPart` in
  the generator), like the units of a KiCad symbol on several sheets. The part keeps the reference,
  UUID and path of the circuit that has it, and the common pins of all the placements are one net.
  A unit placed twice is reported as `DuplicateUnitPlacement`, and a placement outside that
  circuit as `ForeignSharedPart`. `doc/circuits.md` section 3; the new example
  `examples/comparator_bank.rs` places the four comparators of an LM339 in four channels.
- ERC checks the units of shared parts that are not placed, as KiCad 10 does: the new rules
  `ErcRule::MissingUnit` (`missing_unit`, a warning), `MissingPowerPin` (`missing_power_pin`, an
  error), `MissingInputPin` and `MissingBidiPin` (warnings), reported once per part with the units.
  Like KiCad, the pins of a unit that is not placed are left out of the other rules, the
  KiCad netlist (no nets, no UUID in `tstamps`), the schematic and the snapshot; `Component::unplaced_units` and
  `Component::is_pin_placed` tell them.
- `check_subcircuit` checks a subcircuit that places units of a shared part of the circuit around
  it, given a `SharedPart` made by another builder: the part stands in the subcircuit, with the
  units placed elsewhere and the unconnected common pins left out (`doc/erc.md` section 5).
  `examples/comparator_bank.rs` checks a channel alone.
- `Netlist::to_spice` warns about a part with units that are not placed whose pins are alone on
  their nets, which float in the SPICE netlist (`CircuitWarningKind::UnplacedUnitPinsFloating`,
  logged and in the new `SpiceNetlist::warnings`).
- `Netlist::to_spice` also warns about a value given by `PartExt::with_value` that the `R`, `C` or
  `L` element of the part does not have (`CircuitWarningKind::SimulatedValueDiffers`), a DNP part
  that is simulated (`DnpSimulated`), and a `SpiceOptions::ground_net` no net has
  (`UnknownGroundNet`). A `PartExt::with_spice` on the instance silences the first two.
- `Netlist::to_spice` warns about PSpice's `LIMIT(x, lo, hi)` in an inline model, a `Behavioral` or
  the arguments of an element, if ngspice does not read them in its PSpice mode: it is then 0 or a
  random value without an error (`CircuitWarningKind::MisreadLimitFunction`).
- `SpiceElement::with_declared_params`: the parameters of a subcircuit of an included library, for
  the check of the parameters below. The part macros declare them, so a test comparing the whole
  `SpicePartInfo` of such a part needs them too.
- `Simulation::warnings`: the warnings ngspice printed in a run that succeeded (a node without a DC
  path to ground, a `.ic` on an unknown node, ...), each once. They are also logged with
  `log::warn!`, once per run.
- Warnings (`log::warn!`) for an `Ac` analysis whose probes are all 0 at every frequency, as without
  a source with an AC value (the errors of `AcResult::response`, `transfer` and `loop_gain` name
  this cause too), and for a `.spiceinit` of the user that `SharedNgspice` may read.
- `IbisBuffer::notes` also lists the keywords of the model that are not supported and change its
  behavior (`[Add Submodel]`, `[Driver Schedule]`, `[Receiver Thresholds]`, `[External Model]`,
  `[Composite Current]`, `[ISSO PU]`, `[ISSO PD]`), which are logged with `log::warn!` too, and
  `Polarity Inverting`. In `cuprite_wire_ibis`, `Model::skipped` has the skipped keywords of a
  model and `Model::unsupported_keywords` picks these.
- `KicadBom::warnings`: the part fields (e.g. `MPN`) that differ between the components of a row and
  are neither a column nor grouped by (`BomWarning::HiddenField`), which are logged with
  `log::warn!` too. The CSV is unchanged.

### Changed

- **Breaking:** `CircuitBuilder::instantiate_part` returns `circuit::PartNodes` instead of
  `HashMap<String, Node>`. Indexing with a pin ID (`u["1"]`) is unchanged, and `u[&name]` now
  takes a `&String` too; an unknown pin ID panics with the known ones. `get`, `iter`, `ids` and
  `len` replace the `HashMap` methods, and iterate in the order of `Part::pin_ids`.
- **Breaking:** `PartOverrides` has new fields, `schematic_symbols`, `tolerances` and `ratings`,
  and is `#[non_exhaustive]`: make one with `PartOverrides::new()` and set its fields.
- **Breaking:** `SpicePartInfo::Elements` has new fields, `tolerances` and `ratings`, and is
  `#[non_exhaustive]`: make it with `SpicePartInfo::element` / `elements`, and match it with `..`.
- **Breaking:** `SimOptions::other` and `SimOptions::flag` panic for `ngbehavior` and `ramptime`,
  which ngspice accepts in `.options` without the expected effect. The message names what to
  use instead.
- **Breaking:** `Netlist::to_spice` reports a parameter of an `X` element that its subcircuit does
  not have, e.g. a misspelled one in `PartExt::with_spice_params`, as the error
  `CircuitErrorKind::UnknownSpiceParam`. ngspice ignored it and simulated the default.
- **Breaking:** `dialect: ngspice` or `ltspice` of the part macros is a compile error for a model
  using PSpice's `LIMIT(x, lo, hi)` without defining it, which ngspice misread without an error.

## [0.5.0] - 2026-12-08

### Added

- New crate `cuprite_wire_web`: runs a co-simulation in a browser. The program (the circuit, its
  models and ngspice) is built for `wasm32-unknown-emscripten` and runs in a Web Worker;
  `WebPanel` is the model of a `CosimDevice` standing for the page, whose controls the page sets
  while the circuit runs and whose pins (`probe` inputs) it reads at a fixed interval. The run is
  held to a speed relative to real time (0 pauses); points later than a limit move the pace on
  instead of catching up. The JavaScript of the crate (`js/`) has the worker (`serve`), the page's
  side (`CosimClient`: `start`, `set`, `setSpeed`, `stop`, the readings and the end of the run)
  and a Service Worker making the page cross-origin isolated on hosts like GitHub Pages; the
  module checks that the JavaScript is of its version. `doc/web.md` is the guide (the program, building, the page, licenses); the example
  `examples/web_backup_supply/` is a page simulating a supply backed up by a battery.
- `spice::cosim`: controls, values a model changes while the circuit runs (the voltage of a supply,
  a value in a behavioral source, a switch). `CosimDevice::control(pin, ControlCharacteristics)`
  adds an ideal `EXTERNAL` voltage source, set with `DeviceIo::set_voltage` to any value; every
  change ramps in the transition time, whatever its size. `doc/cosimulation.md` section 2.2.
- `SharedNgspice` builds for `wasm32-unknown-emscripten`, with ngspice linked statically (a
  `libngspice.a` built with Emscripten and `-fwasm-exceptions`) instead of loaded at run time.
  `tools/build_ngspice_wasm.sh` in the repository builds the library (`doc/dev/wasm.md`).
  `doc/spice_netlist_usage.md` section 5 also documents `.save none` for long runs in bounded memory.
- `spice::cosim`: one model for several devices. `DeviceModels::with_peers` gives a model the pins
  of other devices (its peers, which have no model of their own); in `step` it takes them out with
  `DeviceIo::take_peer`, drives them through `Peer::io` and gives them back with
  `DeviceIo::return_peer`. A model that reads one device and drives another (a microcontroller
  with an ADC and a DAC chip on a bus) sees and changes both at the same accepted point, whatever
  their order in the netlist. `doc/cosimulation.md` section 2.1.
- `cuprite_wire_embedded_hal`: chips on SPI buses. A chip is a model of the test implementing
  `SpiChip` (`step` at every accepted point, `transaction` at the firmware's transactions) with the
  pins of a `CosimDevice` of its own; `Board::spi_device(device, clock, chip)` gives the firmware an
  `embedded_hal::spi::SpiDevice` reaching it (`SpiDeviceHandle`, transactions in zero time), and
  `Board::peer_devices` the devices to bind as peers of the firmware's device. Several chips may
  share a device. Example `spi_adc_dac_firmware` (a delta-sigma ADC and a DAC);
  `doc/cosimulation.md` section 4.
- `cuprite_wire_embedded_hal`: async firmware (feature `async`, with `embedded-hal-async` 1.0).
  `AsyncFirmware::new(&board, make_task)` makes the firmware's future at time 0 of each transient
  analysis and polls it at every accepted point. The waits are in the simulated time: `Wait` on
  input and open-drain pins, `DelayNs` (`Board::delay`), and the async `SpiDevice` of
  `SpiDeviceHandle`, whose transactions take the time of the transfer at the device's clock and
  reach the chip at their end. The pin handles are `Clone` (a clone is the same pin), for the
  closure to hand them to each future. Example `async_adc_dac_firmware`; `doc/cosimulation.md`
  section 4.
- `cuprite_wire_embedded_hal`: chips on I2C buses. A chip is a model of the test implementing
  `I2cChip` (`step` at every accepted point, `transaction` at the transactions addressed to it,
  which it may not acknowledge) with the pins of a `CosimDevice` of its own;
  `Board::i2c_bus(clock)` gives the firmware an `embedded_hal::i2c::I2c` (`I2cBusHandle`, 7-bit
  addresses, errors `i2c::ErrorKind`), and `I2cBusHandle::with_chip(device, address, chip)` puts a
  chip on it. An address without a chip is not acknowledged. With the feature `async`, the bus is
  also an `embedded_hal_async::i2c::I2c` whose transactions take 9 bits per byte at the clock, with
  an address byte at each start, and reach the chip at their end. Example `i2c_eeprom_firmware`
  (a setting kept in an EEPROM across power-ons, saved with acknowledge polling);
  `doc/cosimulation.md` section 4.
- `spice::cosim::peripherals::reached`: whether a time has reached a deadline, allowing for the
  rounding of breakpoints by ngspice (as `Periodic` checks its runs).
- `SpiceDeck::current` and `SpiceDeck::source` take the instance path of the part (`/vin` for
  `Named("vin", source)`, `/cc/vd` in the subcircuit instance `cc`) besides the element name
  (`V1`), which shifts when a part is added. `netlist::Component` has the instance name (`name`)
  and `instance_path()`.
- `SpiceDeck::initial_condition(net, volts)` and `SpiceDeck::nodeset(net, volts)` add `.ic` and
  `.nodeset` for a net checked like a probe (ngspice ignores an unknown node in a `.ic` directive).
- `CircuitBuilder::sim_alias(node, name)`: a name of a net for the simulation only, hierarchical
  like a local label (`/cc/INN_A`), which the probes, `initial_condition` and `SpiceNetlist::node`
  accept, to refer to a net inside a subcircuit without a label on the board. It does not name the
  net or appear in the KiCad netlist or ERC (`netlist::Net::sim_aliases`); `to_spice` reports an
  alias naming another net (`CircuitErrorKind::SimAliasCollision`).
- `spice::options`: `SpiceDeck::temperature(celsius)` (`.temp`), `SpiceDeck::options(SimOptions)`
  (one `.options` line: `method`, `reltol`, `abstol`, `vntol`, `gmin`, `itl1`, `itl4`, `rshunt`,
  and `other`/`flag` for the rest) and `SpiceDeck::optran(Optran::new(step, stop).ramp(time))`,
  the operating point by a transient analysis with the sources ramped up from 0.
  `doc/spice_netlist_usage.md` section 3 has the steps for an operating point that does not
  converge.
- The environment variable `CUPRITE_WIRE_KEEP_RUNS` keeps the run directories of successful runs
  too (`Ngspice` and `SharedNgspice`), and logs their paths at the `info` level.
- `SweepResult::pwl(&probe, tolerance)` and `Waveform::pwl_simplified(points, tolerance)`: a PWL
  waveform from the result of a simulation, with the points at the same time merged and the
  points dropped while the waveform stays within `tolerance` of the result, to drive a source of
  another deck (a one-way coupled circuit solved in parts, `doc/spice_netlist_usage.md` section 3).
- `spice::devices`: simulation-only devices for test benches. `ControlledSource` (SPICE `E` `G`
  `F` `H`; the current-controlled ones measure the current through their control pins),
  `VoltageSwitch` / `VoltageSwitchSpdt` with a `SwitchModel` (`S` with an inline `SW` model),
  `Diode` with a `DiodeModel` given by its parameters (`D` with an inline `.model`), and
  `Behavioral`, a part simulated by SPICE lines (e.g. `B` sources) written as the body of an
  inline subcircuit whose ports are the pins. `SwitchModel::element` and `DiodeModel::element`
  also simulate a part with KiCad information through `PartExt::with_spice`.
- `PartExt::with_spice_params`: instance parameters on the SPICE elements of a part, e.g. the
  `params:` of a `spice_part!` subcircuit set per instance.
- `cuprite_wire_kicad_lib::binding::check_param_value` is public.
- `Interface::value(name)`: the value of an interface by its field name (or array index), to wire a
  block from a table of names (`doc/circuits.md` section 3).
- `netlist::Net::labels` (every label of the net, with the path of the instance it is in) and
  `Net::label_names()`, the names a `MultipleNetNames` warning reports, to compare without reading
  the warnings.
- `KicadBom::row(reference)` and `KicadBom::cell(row, label)`: the row of a component and its cell
  in a column, to check a BOM by its structure.
- Documentation: the `.model` ports (`D G S`) in the `sim` block of `kicad_part!`, the default
  capacitances of ngspice's `VDMOS` (an IRF540's), the sign of `SpiceDeck::current` for sources
  and `Ammeter`s, net ties (`Device:NetTie_2`), and checking `Op` against the end of a `Tran`.

### Changed

- The message of `SimulationError::Ngspice` starts with the lines of the log that tell why the run
  failed (errors, `Timestep too small`, `trouble with node`, `singular matrix`, ...), before the
  whole log.
- The message of `CircuitErrorKind::SpicePinUnmapped` names the ways to declare a pin unused
  (`SpicePartInfo::with_unused_pins`, `unused` in `spice_part!` and `kicad_part!`).
- ERC takes a net with a virtual pin named like a ground (the port `gnd` of `check_subcircuit`)
  for a ground net in `GroundPinNotGround`, so a subcircuit with an isolated ground on a port
  needs no `GND` label.
- A `Waveform::Pwl` leaves out of the netlist the points in the middle of a flat stretch (with the
  same value as both neighbors), which ngspice made breakpoints without changing the waveform.
  ngspice then takes other time steps, so a circuit on the edge of convergence may now stop with
  `Timestep too small`, or pass where it stopped; limit the step with `Tran::with_max_step`.
- **Breaking** (`cuprite_wire_embedded_hal`): `Firmware::new(&board, period, make_task, step)`
  takes a closure making the task instead of the task. The run calls it once, at time 0 of the
  first transient analysis, so the firmware's initialization sees and drives the circuit; move the
  pins into it (`move || task` for the former form). `Firmware` has a type parameter for the
  closure, and `task()` and `into_task()` return `Option` (`None` before the run). A pin created on
  a `Board` once its firmware runs panics.
- **Breaking**: `PartOverrides` has the field `spice_params` (for
  `PartExt::with_spice_params`); a struct literal needs it, or `..Default::default()`.
- **Breaking**: `ProbeError::UnknownVoltageSource` and `ProbeError::UnknownSource` are struct
  variants with the name asked for and the candidates (each source's element name and instance
  path), which the message lists.

### Fixed

- `spice::cosim`: a time point asked for just before the stop time of a transient analysis (a
  model adding its sampling period at each sample: `1 - 9.4e-14` s after 10000 additions of
  0.1 ms) no longer stops the analysis with "Timestep too small". `DeviceIo::wake_at` and the ends
  of output edges leave out times at, after or less than a billionth of the stop time before it,
  read from the `tran` commands of the deck. `Periodic` computes its runs as `start + n * period`
  instead of adding the period, so they no longer drift.
- SPICE node names replace KiCad's text markup by its text as KiCad 10 does (`~{CS}` -> `~CS`,
  hence `_CS`; `V_{OUT}` -> `VOUT`), so a net named after a pin with an overbar
  (`Net-(U1-~{CS})`) no longer stops `to_spice` with `InvalidSpiceNodeName`.

## [0.4.0] - 2026-11-25

### Added

- `spice::analysis`: typed `Op`, `Tran`, `Dc` and `Ac` analyses with probes made by the deck
  (`SpiceDeck::voltage`, `voltage_between`, `current`, and `source` for a DC sweep), added with
  `SpiceDeck::analysis` among the string commands of the control block and read with
  `Simulation::result` without file or column names (AC values as `Complex`). `Tran` takes the
  start of the recording (`with_start`), the maximum time step (`with_max_step`) and `uic`
  (`with_uic`). `Complex::phase_degrees`, and `AcResult::continuous_phase` and `group_delay`
  (as `cph()` and `group_delay()` of ngspice). The analyses check their values when made and
  panic with a message on what ngspice would reject or run without points. `doc/spice_netlist_usage.md` section 3 describes
  them; the examples (`spice_rc_filter`, `sensor_frontend`, `pwm_dac_feedback`,
  `ibis_signal_integrity`, and `pwm_dac_firmware` of `cuprite_wire_embedded_hal`) use them.

- `Part::global_labels` (empty by default): pins that each instance connects to a global net.
  `kicad_part!` accepts symbols with hidden `power_in` pins (older and third-party libraries)
  and connects them to the global net named after the pin, as KiCad does; they were a compile
  error.
- `cuprite_wire_embedded_hal`: `Board::open_drain_pin` for a bidirectional pin driven open-drain
  (I2C, wired-OR lines): `set_low` drives it low, `set_high` releases it, and it is an `InputPin`
  reading the line whatever drives it.
- `kicad_part!` converts the sources `Sim.Device` `V` / `I` with `Sim.Type` `SIN`, `PULSE`, `EXP`,
  `AM`, `SFFM` and `PWL` (the symbols `Simulation_SPICE:VSIN`, `VPULSE`, ...), and `ac` / `ph` of
  any source, as KiCad 10 writes them. A `PULSE` without `per` and `np` is a single pulse.
- `KicadPartInfo::datasheet` and `description`, which `kicad_part!` takes from the symbol's
  `Datasheet` and `Description` fields. The KiCad netlist writes them as the `datasheet` and
  `description` of a component when set (a `~` datasheet is left out, as Eeschema does).
- The KiCad netlist writes the pin type of the only pin of a net marked with
  `CircuitBuilder::no_connect` with the suffix `+no_connect` (e.g. `input+no_connect`), as
  Eeschema writes a pin with a no-connect flag.
- `Netlist::to_spice_with` takes `SpiceOptions`, whose `ground_net(..)` connects more nets (e.g.
  `AGND`) to the SPICE ground besides `GND` and `0`. `to_spice()` is unchanged.
- `cuprite_wire::parts::PartExt` overrides the value, footprint, fields, flags and SPICE
  description of a part instance without writing a new part: `part.dnp()`, `exclude_from_bom()`,
  `exclude_from_board()`, `with_value(..)`, `with_footprint(..)`, `with_field(..)` and
  `with_spice(..)` return an `Overridden` part (chainable), so parts from `kicad_part!` can be
  marked DNP for the BOM, or simulated with a hand-written description when the macro cannot
  convert their model.
- `KicadNetlist::bom` makes a bill of materials (`cuprite_wire::kicad::KicadBom`) and writes it
  as CSV in the format of `kicad-cli sch export bom`: components excluded from the BOM are left
  out, equal components are grouped into one row with reference ranges (`R1-R5`), and DNP
  components get a row of their own. `BomOptions` chooses the columns (`BomField`, including the
  datasheet, the description and part fields such as `MPN`), the grouping (`BomGrouping`;
  `BomGrouping::Fields` is kicad-cli's `--group-by`, grouping by fields that need not be written,
  a cell listing the differing values of a row), whether DNP components are listed, and the
  delimiters of kicad-cli (`field_delimiter`, `string_delimiter`, `ref_delimiter`,
  `ref_range_delimiter`; an empty one writes no reference ranges).
- `cuprite_wire_ibis`: a new crate reading IBIS model files (`.ibs`): the header, components with
  their package and pins, and models with their I-V tables, ramp rates, voltage ranges and input
  thresholds. Other keywords are skipped and listed. It does not depend on `cuprite_wire`, which
  will use it to simulate I/O buffers. `cuprite_wire_ibis::spice::subcircuit` writes a model as
  an ngspice subcircuit with the structure of KiCad's IBIS conversion (package, `C_comp`, the I-V
  tables as XSPICE `pwl` models), but with ports `ku` and `kd` that switch the driver from
  outside; `Edges::weights` makes their waveforms from a sequence of high, low and
  high-impedance states and the edges of the model. The edges reproduce its `[Rising Waveform]`s
  and `[Falling Waveform]`s (the weights solved from two waveforms into different fixtures, or
  from one with `ku + kd = 1`, as KiCad does), or else are linear from its `[Ramp]`.
  `[Model Selector]`s are read (`IbisFile::pin_model` takes the default or a chosen model),
  `[Model Spec]` gives `Vinl`/`Vinh` by corner (`Input`, `I/O` and `I/O_open_*` models without
  them take the defaults of the specification, 0.8 V and 2.0 V), and `Terminator` models
  (`[Rgnd]`, `[Rpower]`, `[Rac]`, `[Cac]`) are written as receivers. ECL models are written as their single-ended
  counterparts, `[Diff Pin]` and `[Series Pin Mapping]` are read, and
  `cuprite_wire_ibis::spice::series_subcircuit` writes the passive elements of a `Series` model.
  Checked against 20 IBIS files of real devices.
- `cuprite_wire::spice::ibis` (feature `ibis`): `IbisDiffBuffer`, `IbisDiffDriver` and
  `IbisDiffReceiver` (pins `p`, `n`, `gnd`) simulate the differential pairs of `[Diff Pin]`, the
  inverting pin driven with the complement of the sequence after `tdelay`, with the series
  termination that `[Series Pin Mapping]` puts between the pins; `IbisSeries` is a `Series`
  model as a part.
- `ibis_part!` (feature `ibis`): names the pins of an IBIS file a test bench uses and generates a
  type with a function per pin returning its `IbisBuffer` (`IbisDiffBuffer` for a pair,
  `IbisSeries` for a series model) at a corner. The file is read at compile time to check the
  component, the pins, the models chosen from `[Model Selector]`s, the pairs and that every model
  can be simulated at every corner, with errors listing what the file has; only its path is
  written into the code, and it is read again at run time (`spice::ibis::read_file`).
- `kicad_part!` (feature `ibis`): symbols with KiCad 10's `Sim.Device IBIS` become parts holding
  the `IbisDriver`, `IbisReceiver`, `IbisDiffDriver` or `IbisDiffReceiver` of their pin, on the
  symbol's pins, checked at compile time as by `ibis_part!`. `new(corner)` / `new(corner,
  sequence)` read the file at run time; the driver plays the given sequence, and
  `kicad_sequence()` returns the symbol's DC or rectangular stimulus as one. KiCad's corners per
  parameter are not supported yet (a warning). The `ibis` block gives the model for KiCad's
  library symbols (`Simulation_SPICE:IBIS_DRIVER`, ...), which have none.
- `kicad_part!`: `Sim.Pins` may name the model pins by number (`1=1 2=2`), as KiCad reads it.
- `cuprite_wire_ibis`: `LookupError`, `IbisFile::find_component`, `IbisFile::buffer_model`,
  `IbisFile::series_model` and `Component::find_diff_pin` find what a simulation asks for, with
  the reason when it is missing.
- `spice::TransmissionLine`: a lossless transmission line (SPICE `T`, as KiCad's
  `Simulation_SPICE:TLINE`) for test benches, such as the traces between IBIS buffers. The guide
  `doc/ibis.md` and the example `examples/ibis_signal_integrity/` show the simulation of links
  between chips with IBIS models.
- XSPICE code models inside a `.subckt` are supported by `spice_part!` and `kicad_part!`: files
  named by code model parameters (`d_state`'s `state_file`, `filesource`'s `file`, ...) are
  resolved relative to the library, checked and tracked for rebuilds. `sim_model: inline` writes
  them as absolute paths; with `sim_model: include`, a relative path is a compile error, since
  ngspice would look for it in the directory it runs in.

- `cuprite_wire_ibis::parse_bytes` reads the bytes of a file, replacing those that are not
  UTF-8, as cuprite_wire and the macros read IBIS files. The READMEs of `cuprite_wire_ibis` and
  `cuprite_wire_embedded_hal` are their crate documentation, and their examples are tested.

### Changed

- **Breaking:** `CircuitErrors` has the fields `errors` and `warnings` (it was a tuple struct;
  `.0` becomes `.errors`) and is `#[non_exhaustive]`. A failed `to_netlist`, `to_kicad` or
  `to_spice` keeps the warnings found so far, which were lost without a logger, and its
  `Display` prints them after the errors.
- **Breaking:** `KicadPartInfo` has the fields `datasheet` and `description`; struct literals
  without `..Default::default()` must set them.
- The KiCad netlist of parts from `kicad_part!` (and `cuprite_wire::basic`) has the `description`
  (and `datasheet`) of their symbols.
- **Breaking:** `KicadPinInfo` has the field `unit` (set with `KicadPinInfo::with_unit`; `new`
  makes a pin of every unit) and `KicadPartInfo` the field `units`, what KiCad appends to the
  reference of each unit (`unit_letters`, or the symbol's `unit_name`). `kicad_part!` fills them
  for symbols with several units. A pin in a unit the part does not have is an error
  (`CircuitErrorKind::UnknownPinUnit`).
- Multi-unit parts are written as KiCad writes them: automatic net names use the reference of
  the pin's unit, and a pin name is shared only within its unit (`Net-(U1B--)` instead of
  `Net-(U1---Pad6)` for a dual op-amp, `Net-(D1A-K)` instead of `Net-(D1-A-Pad6)` for
  `Diode:BAT54SDW`), which also changes the SPICE node names; `tstamps` lists a UUID per unit,
  the first being the component's UUID as before, so pcbnew keeps the footprints' paths.
- Automatic net names no longer count duplicate pins (on the same pad) or `no_connect` pins as
  sharing a pin's name, as KiCad does.
- **Breaking:** `SimulationError::Cosimulation` has the fields `reason` and `dir` (it was a tuple
  variant). The error of a co-simulation is reported even if ngspice also failed (it was hidden
  behind `SimulationError::Ngspice`), and the run directory is kept and named in the error
  (it was removed when ngspice succeeded).
- `Pwm::set_duty` rejects NaN (which drove the pin high), and `InputCharacteristics::decode`
  panics with a message when the times decrease.
- Instance names, subcircuit base names, net labels and reference prefixes with control
  characters are rejected (`CircuitErrorKind::InvalidName`). A NUL character in a text of a part
  written to the KiCad netlist (value, field, datasheet, description, unit or pin name, pad) is an
  error (`CircuitErrorKind::KicadNulCharacter`), since KiCad ends the text there;
  `KicadNetlist::with_source` panics on one.
- `cuprite_wire_kicad_lib` (used by the macros): added `ElementDef::port_of` and
  `sim::assignments`. A missing SPICE library is reported as `SPICE library not found (path)`, as the other files.
- The errors of `kicad_part!` and `spice_part!` about an entry of a map or a list (`pins`,
  `params`, `unused`, `internal_connections`) point at that entry instead of the whole value.
  When the part cannot be made, the macros (and `ibis_part!`) still define an empty struct of
  the name, so that the code using the type gets no "cannot find type" errors besides the error.
  **Breaking** (`cuprite_wire_kicad_lib`): `PartError` and `BindingError` have the field `entry`.
- **Breaking:** the names of a `HierPath` are private (read with `HierPath::names`), and
  `HierPath::part_uuid` is internal: the UUID of a component is `Component::uuid`.
- **Breaking:** `Part` has `Any` as a supertrait, so a part type is `'static`. `PartExt` on a
  `Box<dyn Part>` holding an `Overridden` adds to its overrides, as on an `Overridden`, instead
  of wrapping it in another one.

### Fixed

- A clone of a `CircuitBuilder` shared the identity of the original, so a node made by one after
  cloning was taken by the other as its own: connected to a wrong pin, or a panic. Such a node is
  now a `ForeignNode` error; the nodes made before cloning still belong to both.
- `kicad_part!` and `spice_part!`: a pin renamed to an ID whose constant is another constant of the
  type (`pins`) is a compile error
  pointing at `pins` instead of a duplicate definition in the generated code.
- The built-in models of `kicad_part!` (`Sim.Device D` etc. with `Sim.Params`) were named after the
  type only (`__Diode`), so two types of the same name in different modules with different
  parameters made ngspice fail with conflicting models. The name has the hash of the model
  appended (`__Diode_af63f94c86021dd3`).
- `cuprite_wire_embedded_hal`: the first `toggle` of an output pin not yet set left it low (the
  default `toggle` of embedded-hal sets a pin that is not set low to low); it drives it high.
- `kicad_part!`: a relative directory in `KICAD10_SYMBOL_DIR` etc. was read relative to the
  directory rustc runs in, while the rebuild tracking took it relative to the source file; it is
  relative to the crate, like the other paths.
- `dialect: auto` of `spice_part!` and the `sim` block chose the dialect from the constructs of the
  whole library, so an unrelated subcircuit with `IF(` put a model in PSpice mode (or made it an
  error next to one with `uplim(`). Only the model, the definitions it uses and the lines outside
  any definition count.
- `kicad_part!` limits what a broken library can make it do: a stacked pin number of more than
  10000 pads (`[1-99999999]`) and lists nested more than 512 deep are errors instead of running
  out of memory or stack.

## [0.3.0] - 2026-11-22

### Added

- `CircuitBuilder::erc_allow` (`ErcMark::Allow`): leaves the violations of one ERC rule on one
  net out of the report, like excluding a KiCad ERC marker. It also works on a net without part
  pins (`NoConnectDangling`, `VirtualPinDangling`, `LabelOnlyNet`).
- `ErcRule::PinToPin`: its severity caps those of the pin map (`Warning` reports pin conflicts as
  warnings at most, `Ignore` turns them off).
- The ERC rules of KiCad 10 `ErcRule::LabelSinglePin` (a labeled net with only one pin) and
  `ErcRule::GroundPinNotGround` (a power pin named like a ground, such as `GND`, not on a ground
  net while another power pin of the part is), both warnings by default.
- `Net::labeled`: whether the net name is given by a label.
- Parts from the KiCad 10 libraries: `kicad_part!` reads KiCad 10's stacked pin notation
  (`[2,13]`, `[1-4]`) as a pin per pad, connected inside the part, and looks up the library
  directories in `KICAD10_SYMBOL_DIR` / `KICAD10_FOOTPRINT_DIR` before the `KICAD9_` ones. The
  netlist stays in KiCad 9's format, which KiCad 10 reads.
- Duplicate pins of KiCad 10 (several pins with the same number but different names or types,
  e.g. `Diode:BAT54SDW`): `kicad_part!` makes each a pin (IDs `6`, `6#2`, ...) connected inside
  the part, and the KiCad netlist writes the pad once, with the first pin as KiCad does.
  A part may have several pins on one pad if they are connected inside the part.
- `Ngspice::new` and `SharedNgspice::new`, to give the program or the library.
- `PartPins` (`PartPins::of(&part)`): the pin IDs of a part and its internal connection groups,
  with overlapping groups merged. `Component::pins` holds those of each component.
- `Component::pin_types`: the ERC pin types of the pins of each component.

### Changed

- **Breaking:** `Netlist::pinless_marks` is replaced by `Netlist::pinless_nets`: each net without
  part pins (`PinlessNet`) with its label names and ERC marks, so that `erc_allow` applies per net.
- **Breaking:** `#[non_exhaustive]`, so that later versions can add fields and variants without
  breaking the API: `ErcMark`, the types the library builds for the user to read (`Netlist`,
  `Component`, `Net`, `NetNode`, `ErcReport`, `ErcViolation`, `NodeMark`, `ErcPin`, `Diagnostic`,
  `Note`, `NodeLabel`, `CosimPin`, `Port`), the enums `Waveform`, `ModelSource` and `SpicePartInfo`,
  and the types with constructors (`SpiceElement`, `IndependentSource`, `InputCharacteristics`,
  `OutputCharacteristics`, `Ngspice`, `SharedNgspice`), which can no longer be built with a struct
  literal. Their fields stay public.
- ERC follows KiCad 10: the only pin of a labeled net is reported as `LabelSinglePin` (a warning)
  instead of `PinNotConnected` (an error).
- **Breaking:** `KicadPartInfo::check_pins` and `SpicePartInfo::check` take the pins as `&PartPins`
  (instead of the pin IDs, and the internal connections for `check`).
- `Ngspice::default()` runs `ngspice_con` on Windows (the console program of ngspice's Windows
  builds; `ngspice` there is the GUI).
- On Windows, paths in netlists and ngspice commands (`.include`, the `d_cosim` library, the
  output files of `SharedNgspice`) and in the `Sim.Library` field of generated parts are written
  with `/`.
- The supported platforms are documented (README): everything but building digital models for
  XSPICE `d_cosim` (gcc, Verilator) runs on Windows and macOS; those builds are Linux-only.
- `Verilator::build` reports a missing shim with `shim_dir` to set, and outside Linux a missing
  program or shim with the note that the build is supported on Linux only.
- **Breaking:** the elements of the output stages in generated subcircuits are named after the pin,
  as those of `CosimDevice` were: `DigitalDriver` writes `VD_out`, `RO_out`, `VE_out`, `SO_out`
  (instead of `VD`, `RO`, `VE`, `SO`) with the nodes `out#d`, `out#e`, and the drive source of a
  `DCosim` output is `ED_<pin>` (instead of `EO_<pin>`). The names of the subcircuits change with
  them.
- **Breaking:** instantiating: `CircuitBuilder::instantiate_part` and `instantiate_subcircuit`
  replace the six `instantiate_*` methods. An explicit name is given by wrapping the part or the
  generator in `circuit::Named` (`Named("R_LOAD", part)`, instead of `instantiate_part_named` and
  `instantiate_subcircuit_named`), and a generator with its own options by
  `SubcircuitGenerator::with_options` (instead of `instantiate_subcircuit_with` and
  `instantiate_subcircuit_named_with`). `instantiate_part` takes an `impl Part` or a
  `Box<dyn Part>`, so `IndependentSource::voltage` / `current`, `DigitalDriver::new`,
  `DigitalLoad::new`, `DCosim::new`, `CosimDevice::new` and `VerilatedModel::part` return the part
  instead of a `Box`, and their builder methods take `self`.
- **Breaking:** nodes are `circuit::Node` instead of petgraph's `NodeIndex`, and the type
  parameter of `Interface` defaults to it. A node used in a builder that did not create it, such
  as a node of the circuit around a subcircuit used inside it, is reported as
  `CircuitErrorKind::ForeignNode` instead of silently connecting to another node (or panicking).
- **Breaking:** `Part::pin_types` is replaced by `Part::extra_pin_types`: ERC takes the pin types
  from the KiCad pin information and gives these only to pins without it, so the two can no longer
  disagree. A pin in both is a `CircuitErrorKind::DuplicatePinType`, and a key that is not a pin
  ID an `UnknownPinId`.
- **Breaking:** `Part::get_ref_base_name` is renamed `Part::ref_prefix`, and the `ref_base` key of
  `kicad_part!` and `spice_part!` `ref_prefix`.
- **Breaking:** `spice_number` (from `spice::sources`) and `spice_value` (from `spice::part`) are in
  the new module `spice::value`, and re-exported from `spice`.
- **Breaking:** `SimulationError::SharedLibrary` and `SimulationError::Cosimulation` exist only with
  the `shared-ngspice` feature. `VerilatorError::Command::dir` is an `Option`: `None` for
  `verilator --version`, which does not run in a build directory.
- `Verilator` caches the builds in `cuprite_wire/verilator` in the user's cache directory
  (`$XDG_CACHE_HOME`, else `~/.cache`; `%LOCALAPPDATA%` on Windows; the system temporary
  directory only if none of them is set) instead of `cuprite_wire-verilator` in the system
  temporary directory, where another user could place libraries that would be loaded. On Unix, the cache directory is created with mode `0700`, and
  `build` fails with `VerilatorError::Io` if it is writable by the group or others, or (on Linux)
  belongs to another user.
- Warnings of `to_netlist` are no longer printed to stderr. They are emitted with the `log` crate
  (`log::warn!`) and are still available from `Netlist::warnings` and the ERC report.
- The API documentation has `# Errors` and `# Panics` sections for the functions that return a
  `Result` or may panic.

### Removed

- **Breaking:** the public net graph (`NetGraph`, `NodeInfo`, `BuiltCircuit::nets`,
  `BuiltCircuit::connected_nodes`) and the `circuit::NodeIndex` re-export.
- **Breaking:** `SubcircuitInstance` is no longer public, and `kicad::PinType` is removed (use
  `parts::PinType`).

### Fixed

- `Ngspice::run` always writes a `.spiceinit` into the run directory (`unset ngbehavior` without a
  compatibility mode), so the user's `~/.spiceinit`, which ngspice read otherwise, no longer
  affects the run. `SharedNgspice` still reads it; ngspice cannot prevent that on Linux and macOS.
- `kicad_part!` expands the text variables of the value from the part's fields as KiCad does, e.g.
  `${SIM.PARAMS}`, the value of `Simulation_SPICE:OPAMP`, which was written as is.
- ERC treated internal connection groups sharing a pin (e.g. `["4", "5"]` and `["4", "ep"]`) as
  separate stacks, so pins of the same type in them could be reported as conflicting.
- A transient analysis that ngspice stops in the middle (`Timestep too small`, then
  `tran simulation(s) aborted`) is a `SimulationError::Ngspice`; ngspice prints no `Error` line
  for it and exits with 0, so the run succeeded with truncated results.
- `DigitalSequence::voltage_waveform` and `enable_waveform` repeated a time point for two events
  at one time that cancel each other (`.at(1.0, High).at(1.0, Low)`), which made the source panic.
- Reading SPICE libraries for generated parts: `;`, `//` and `$` inside quotes or `{...}` (e.g.
  `.include "a;b.lib"`) were taken as the start of a comment, and a value whose exponent
  overflows with its prefix (`1e2147483647P`) panicked.
- `KicadPartInfo::check_pins` reported a pad shared by three pins twice, and put pins that are not
  in the part on their pads, which could add a `DuplicatePad`. Problems are now in the order
  missing pins, unknown pins, pads.
- Reference prefixes (`Part::ref_prefix`) are checked when the part is instantiated: one
  that is empty, ends with a digit (`U1` + `1` and `U` + `11` were both `U11`), or contains
  whitespace, `?`, `#`, `/` or `{` is an `InvalidName`, and so is a `SubcircuitGenerator::base_name`
  that is empty or contains `#` or `{` when it makes an automatic name. The `ref_prefix` of
  `kicad_part!` and `spice_part!` must not end with a digit either.
- `kicad_part!` and `spice_part!`: pin IDs given in `pins` that differ only in case (`out` and
  `OUT`), which made two constants `OUT`, and a key given twice in a `{ ... }` map (`fields`,
  `params`, `pins`) are errors. `fields` cannot give `Sim.*` fields, which were written next to
  those of the `sim` block (or were not used for the simulation); give the model with `sim`.
- A `.model` with `pchan` only in an inline comment (`$ pchan`) was taken as a P-channel VDMOS,
  and words in inline comments were looked up as definitions the model needs.
- `${KIPRJMOD}` in `Sim.Library` is KiCad's project directory, the directory relative paths are
  resolved against (`sim_library_dir`), instead of an environment variable.
- `Simulation::table` reports a file that cannot be read (e.g. no command wrote it) as
  `SimulationError::Table` with the file name, instead of `Io` ("cannot run ngspice").
- `Verilator::build` read the sources as UTF-8 for the cache key, so a source with a Latin-1
  comment could not be built; it reports a build that cannot be moved into the cache instead of
  failing later; and the logs of ngspice and Verilator start the standard error on a new line.
- `spice_part!` reports a `sim` key (`suffix`, `unused`) as unknown before reading its value, and
  names the model when a port in `pins` is not found.
- Reading KiCad files: escapes in strings follow KiCad's lexer (`\a` `\b` `\f` `\v`, bytes in hex
  `\x41` and octal `\101`; a backslash before another character is kept), and a pin in several
  units with the same name and type belongs to the lowest of them rather than the first in the
  file.
- Co-simulation: a transient analysis with a `tstart` called the models first at that time, as the
  first point (`is_first_point()`), and `option interp` called them many times at the same time;
  both are now `SimulationError::Cosimulation`.
- `SharedNgspice`: `set` and `option` commands of a run carried over to the next runs in the
  process; the library is now loaded for each run and unloaded after it. The commands of the
  background thread (`bg_run`, ...), which made the run end while the analysis went on, are a
  `SimulationError::SharedLibrary`.
- `cuprite_wire_embedded_hal`: a PWM duty set by the firmware at the time a period starts took
  effect in that period instead of the next (`Firmware` now updates the PWM channels before the
  step; `Pwm::update` documents the order). An output pin that has not been set is neither
  `is_set_high` nor `is_set_low`, since a bidirectional pin starts in `HiZ`.

## [0.2.0] - 2026-11-21

### Added

- `cuprite_wire_embedded_hal`: a new crate implementing the `embedded-hal` 1.0 digital and PWM
  traits, and a minimal `AdcChannel` trait, on the pins of a `CosimDevice`, so that firmware
  written against `embedded-hal` runs against the simulated circuit (`Board`, `Firmware`).
- Co-simulation with Rust device models (`spice::cosim`, feature `shared-ngspice`): `CosimDevice`,
  the `DeviceModel` trait with `DeviceIo` (voltages, input levels and edges, buses, breakpoints,
  `PinIndex`), `SpiceDeck::run_with`, and the `Periodic`, `Adc` and `Pwm` peripherals.
- `SharedNgspice`: runs a deck in the ngspice shared library (feature `shared-ngspice`), loaded at
  run time. The CLI and the library backends implement the new `Simulator` trait.
- XSPICE `d_cosim` part (`spice::xspice::DCosim`) for digital models compiled into a shared library,
  and `xspice::Verilator` to build Verilog designs into such models (`VerilatedModel::part`).
- Digital stimuli for test benches (`spice::digital`): `DigitalSequence` with UART and PWM helpers,
  `OutputCharacteristics` / `InputCharacteristics`, the `DigitalDriver` and `DigitalLoad` parts,
  and `InputCharacteristics::decode` to read simulated voltages back as logic levels.
- Typed subcircuit interfaces: the `subcircuit::Interface` trait and `#[derive(Interface)]`.
- `Simulation::expect_value`, which panics with the output of ngspice when a value is missing.
- All public items are documented, and the documentation on docs.rs shows which items need a
  feature (such as `shared-ngspice`).
- Pin name constants `IndependentSource::P` / `N` and `Ammeter::P` / `N`.
- `circuit::NodeIndex` is re-exported, so naming it no longer needs a dependency on `petgraph`.
- KiCad value notation is converted to SPICE's as KiCad does (SI prefixes with `M` for mega, the
  RKM code such as `4k7`, and units such as `100nF`), in values, `Sim.Params` and the values given
  at run time to `value: param` parts.

### Changed

- The minimum supported Rust version (MSRV) is 1.89, declared as `rust-version` and checked in CI.
- **Breaking:** `SubcircuitGenerator` has an `Interface` type. The generator gets its interface
  nodes in `construct_subcircuit` and returns them; `instantiate_subcircuit*` returns the outer
  nodes in the same type instead of a map. `check_subcircuit` takes the pin types in the interface
  type holding `Option<PinType>`. `SubcircuitInstance::node_mapping` is renamed to `interface`.
- **Breaking:** `instantiate_subcircuit` and `instantiate_subcircuit_named` take only the generator,
  whose options are those of the circuit. A generator with its own options is instantiated with
  `instantiate_subcircuit_with` / `instantiate_subcircuit_named_with`.
- **Breaking:** `ErcRule`, `PinInfoProblem`, `SpiceProblem`, `SimulationError` and `VerilatorError`
  are `#[non_exhaustive]`; add a wildcard arm when matching them.
- **Breaking:** explicit instance names and net labels may not contain `{` (it starts the escape
  sequences of KiCad names, so `I/O` and `I{slash}O` became the same net).
- **Breaking:** NaN and infinite numbers in SPICE values, sources and input thresholds, and PWL
  waveforms without points or with times not increasing, panic instead of writing an invalid deck.
- `LibId` and the SPICE dialect enum moved to `cuprite_wire_kicad_lib` and are re-exported from
  `cuprite_wire`. `cuprite_wire_kicad_lib` now uses the stricter `LibId` validation of
  `cuprite_wire`.
- The code generated by `kicad_part!` and `spice_part!` names standard items by their full paths.
- Tests and examples are no longer included in the published packages.

### Removed

- **Breaking:** the `sexpr` module and `KicadNetlist::to_sexpr` (write the netlist with `Display`
  instead), `naming::escape_name`, `naming::unescape_name`, the `natural_cmp` re-export,
  `pin_refs_by_node`, `collect_connected_part_pins`, `parts::PinRef` and `ExpandedCircuit`.

### Fixed

- Subcircuits of `DigitalDriver` and `CosimDevice` named a port `gnd`, which ngspice reads as the
  ground, so a `gnd` pin not connected to the ground was ignored.
- Internal nodes of `DCosim` and `CosimDevice` pins could collide with pins named like them, and
  pins named `ref` or `0` were shorted to the reference or the ground; such names are now rejected.
- `SharedNgspice` runs the dot analyses of a deck without a control block, as `ngspice -b` does.
- Only lines starting with the word `error` are reported as ngspice errors (a `meas` result named
  `error_max` no longer fails the run).
- `write` without a file name writes into the run directory instead of the working directory.
- A second transient analysis in one co-simulation run starts the peripherals and the firmware over.
- A save leaving out the node of a device pin returns `SimulationError::Cosimulation` instead of
  reading 0 V.
- The Verilator build works with relative paths and rebuilds when an included file changes; ports
  whose pins are not valid pin names return `VerilatorError::Ports` instead of panicking.
- A library including more than 256 files returns an error instead of skipping the rest.
- The channel of VDMOS models is checked against `Sim.Device` `NMOS` / `PMOS`.

## [0.1.0] - 2026-11-19

Initial release: describing circuits in Rust, ERC, export to KiCad 9 (pcbnew) and SPICE netlists,
simulation with ngspice, and parts generated from KiCad libraries and SPICE models
(`kicad_part!`, `spice_part!`).

[Unreleased]: https://github.com/hyranno/cuprite_wire/compare/v0.13.1...HEAD
[0.13.1]: https://github.com/hyranno/cuprite_wire/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/hyranno/cuprite_wire/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/hyranno/cuprite_wire/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/hyranno/cuprite_wire/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/hyranno/cuprite_wire/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/hyranno/cuprite_wire/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/hyranno/cuprite_wire/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/hyranno/cuprite_wire/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/hyranno/cuprite_wire/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/hyranno/cuprite_wire/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/hyranno/cuprite_wire/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/hyranno/cuprite_wire/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/hyranno/cuprite_wire/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hyranno/cuprite_wire/releases/tag/v0.1.0
