# Design Decisions

Decisions about the API that a maintainer needs when adding to it, with their reasons.

| Topic | Sections |
|---|---|
| Parts | [1. Part types and instance overrides](#1-part-types-and-instance-overrides)<br>[11. Parts with several units](#11-parts-with-several-units)<br>[14. Pins and names of parts, and the macros](#14-pins-and-names-of-parts-and-the-macros)<br>[17. Model libraries that may be missing, and `cargo-cuprite`](#17-model-libraries-that-may-be-missing-and-cargo-cuprite)<br>[18. Footprint libraries and the checks of `cargo-cuprite`](#18-footprint-libraries-and-the-checks-of-cargo-cuprite) |
| Circuits, netlists and ERC | [13. Circuits of several boards](#13-circuits-of-several-boards)<br>[15. ERC](#15-erc)<br>[9. Netlist snapshots (`netlist::snapshot`)](#9-netlist-snapshots-netlistsnapshot)<br>[19. Labels, references and S-expressions](#19-labels-references-and-s-expressions) |
| Simulation and measurements | [2. Typed analyses and probes](#2-typed-analyses-and-probes)<br>[16. Generated subcircuits and Verilator builds](#16-generated-subcircuits-and-verilator-builds) |
| Co-simulation | [3. Firmware co-simulation](#3-firmware-co-simulation)<br>[4. Co-simulation in WebAssembly](#4-co-simulation-in-webassembly) |
| Values, tolerances and ratings | [5. Component values (`values`)](#5-component-values-values)<br>[6. Tolerances and varied netlists (`spice::variation`)](#6-tolerances-and-varied-netlists-spicevariation)<br>[7. Corners and Monte Carlo (`Samples`)](#7-corners-and-monte-carlo-samples)<br>[8. Ratings and the stress check (`spice::stress`)](#8-ratings-and-the-stress-check-spicestress) |
| The API as a whole | [10. Result types with public fields](#10-result-types-with-public-fields)<br>[12. Errors, warnings and what is not checked](#12-errors-warnings-and-what-is-not-checked) |

## 1. Part types and instance overrides

What a part *is* belongs to its type: the pins and their IDs, the internal connections, the pads
of the footprint, and the model derived from the symbol. `kicad_part!` and `spice_part!` check
them against the libraries at compile time, and the generated pin ID constants depend on them.
Options of the macros are only for these.

What is *added to or replaced in* the information of a part without changing the circuit
belongs to `PartExt` (`src/parts/overrides.rs`), for every kind of part (hand-written, `kicad_part!`,
`spice_part!`): the value, the footprint, fields, the DNP / BOM / board flags, the SPICE
description (`with_spice`) and the tolerances (`with_tolerance`, section 6). New overrides of this
kind go there, not into macro options, so that there is one place to look for them.

- The pins are not overridable: a different pin set is a different part, and the pin ID
  constants and the checks against the symbol and footprint would no longer hold.
- The flags of a symbol (`in_bom no`) are cleared with `with_in_bom(true)`, not with keys of `kicad_part!`, for
  the same reason. KiCad has them in each instance of a symbol, too.
- `with_ref_prefix` replaces what `Part::ref_prefix` returns, so the numbering, `with_ref` and `with_references`
  agree without knowing of it. `with_references` does not take a reference with another prefix instead: the
  warning `ReferenceNotKept` tells that another kind of part is now at the path.
- `with_spice` is preferred to a `spice: custom` option of `kicad_part!` calling a trait the user
  implements for the generated type: the override works for every kind of part and also replaces
  a model the macro did derive, at the cost of being given per instance (a function returning the
  overridden part makes it reusable) and of a missing description being found when the SPICE
  netlist is made rather than at compile time.
- `with_behavioral` is a `with_spice` with the subcircuit of a `Behavioral`, not another override: the
  later of the two wins, and the rest of the netlist knows one kind of description. It takes
  `impl Into<BehavioralModel>`, so that lines need no constructor and parameters need no second method. The
  lines are checked where the model is given to a part, as the pins are known there.
- The KiCad overrides (`with_value`, ...) do not change the SPICE description, which is replaced
  only by `with_spice`, so that what is simulated never changes implicitly. `to_spice` warns
  instead where the two disagree (`SimulatedValueDiffers`, `DnpSimulated`). `with_value` is not
  linked to the element, because the value is free text (`10k 1%`, a part number) and the element
  may differ on purpose (a capacitance reduced by the DC bias). Likewise a DNP part is not left
  out implicitly, because the rest of the circuit may then have no DC path. The warning about the
  value is given only when the mistake is certain: both values are numbers, no parameter (`r=`)
  overrides the one of the element, and the part has one element or one with its original value.
  A `with_spice` states what is simulated, so it silences both; there is no separate way to
  silence them.
- **`with_footprint` keeps the error of a wrong text** until `to_netlist`, as `label` does, instead
  of a panic or a `Result` in the middle of a chain of calls. The part has no footprint meanwhile,
  so that a hand-written part around it does not export the original one.
- A `SpiceOptions::ground_net` no net has is a warning (`UnknownGroundNet`), not an error: the same
  `SpiceOptions` may serve several test benches, of which some lack the net.
- A SPICE parameter the subcircuit does not have (`UnknownSpiceParam`) is an error, as it already is
  in the `params` option of the macros: it never has an effect. `to_spice` reads the inline
  definitions, but no library of `ModelSource::include`, so that it does not depend on files; the
  macros, which read the library anyway, write its parameters into the element
  (`SpiceElement::with_declared_params`). Where the parameters are not known, nothing is reported.
- The ports of the subcircuit (`SpiceElement::with_declared_ports`) are known in the same way, for the
  error about a port `GND` that is not on the ground (`GndPortNotGrounded`): ngspice never does what the
  circuit says. An element whose node `GND` floats (`FloatingGnd`), or a port `GND` that a model connects to
  another node (`InnerGndPort`), is only a warning, as the
  file of an `ExternalLibrary` cannot be changed, and the element may not matter. A
  hand-written `ModelSource::include` without declared ports gets no warning that it is not checked: it
  would be given for every correct part too.
- A pin that is `unused` but connected (`UnusedPinsConnected`) is a warning, silenced by naming the pin
  (`ignored`): `unused` alone cannot tell a pin that is not connected from one known to be missing in the
  model. The pins missing from `Sim.Pins` are treated alike; only 4 of the 364 symbols of
  KiCad 10.0.8 with `Sim.Pins` (derived ones included) have one that is not `power_in` or
  `no_connect` (substrates and mounting pins). `power_in` is left out because many models have no
  supply pins, and a warning for each of them would hide the others. An element of the part itself
  on the net does not count: a pin tied to its neighbour in the layout is common.
- The pins that the lines of a `BehavioralModel` do not name are made `unused`, and are not ports of the
  subcircuit. As ports of a subcircuit without an element on them, they counted as used, so a misspelled
  pin was silent. The lines are searched for words, not parsed: the nodes of an element depend on its letter
  and, for `X` and `A`, on its model, and expressions have nodes too. A value that is the same word as a pin
  number hides a missing pin, but a pin that is used is never reported. A model that names no pin at all
  panics, as it has no effect on the circuit.
- A pin `GND` of a `BehavioralModel` is allowed although ngspice takes it as the ground: `GndPortNotGrounded`
  reports it where it matters.
- A model library that may be missing (`deferred`, `external`) is in section 17.
- `LIMIT` is the only PSpice function ngspice misreads without an error, so it is the only one
  checked; the others stop the run. It is a compile error with an explicit wrong `dialect`, but a
  warning (`MisreadLimitFunction`) in a hand-written model, because the function may be defined by
  an included file that `to_spice` does not read.

## 2. Typed analyses and probes

`spice::analysis` writes `op`, `tran`, `dc`, `ac` and `noise` with the vectors to record (`Probe`), and
reads their results without file or column names. The string commands of `SpiceDeck::control`
stay, and both go into the `.control` block in the order they are added, so `meas`, `let`,
`setplot` and analyses not covered by types can be mixed in.

- Probes are made by the deck (`deck.voltage(amp.out)`, `voltage_between`, `current(&vin)`), as is
  the source a `Dc` sweeps (`deck.source(&vin)`, a `V` or `I` element), not by
  the netlist or the analysis: the deck is the test bench, `deck.netlist()` knows the nets and
  elements to check the name against, and `SpiceDeck::run_with` of the co-simulation takes the same
  deck. An unknown net or source is an error (`ProbeError`) naming it, before the run, not an
  ngspice error after it.
- **A net is given by a node or by name** (`NetRef`, sealed like `cosim::PinRef`; the policy is in
  [`CONTRIBUTING.md`](../../CONTRIBUTING.md#names-are-types-before-they-are-strings)). Labels made only for a
  test had to be repeated as strings, and a typo appeared at run time. The names stay, for the nets inside a
  subcircuit that it does not return. How a `Node` finds its net:
  - The nodes of the outermost circuit are the first ones of the built circuit, since a subcircuit's are
    added after them. So the index of a `Node` stays valid, if its builder is the one built or an
    ancestor it was cloned from, and it was there then (`NodeOwners`). `build` expands a clone, so
    the builder it is called on is such an ancestor, with its number of nodes at that time.
  - Each `Net` holds its nodes of the outermost circuit. An index into `Netlist::nets` would point
    to another net after a caller reorders that public field.
  - `SpiceNetlist` keeps the SPICE node of each of them, not the net name to look up: a caller can
    also rename nets.
  - The ids of the builders differ between two builds of the same circuit, so `==` ignores them
    (`Uncompared`).
  - Another index is never tried instead: the errors tell a node of another circuit, one inside a
    subcircuit, one added later and one without parts apart, as each is fixed differently. A
    node inside a subcircuit cannot be supported: every `build` runs its generator again, with a new builder.
- **A net inside a subcircuit is given by a `ProbePoint`** that the generator returns
  (`SubcircuitGenerator::ProbePoints`).
  - The generator runs only in `build`, so `instantiate_probed` makes a node of the outer circuit to stand for each
    point, and `build` records which inner node it is (`ExpandedCircuit::probe_points`). No edge connects them:
    nets are ordered by their first node, and one without a label takes its trace from it, so an edge would change
    the outputs. The node is added to `Net::circuit_nodes` instead, and is then found as any other.
  - It is a type of its own, not a `Node`, so that a test point cannot become part of the wiring.
  - `ProbePoints` is a type of `SubcircuitGenerator` itself, though each generator without points has to write
    `type ProbePoints = ();` (stable Rust has no defaults of associated types). A second trait for generators
    with points would be nearly the same, and the errors for a missing implementation would name the wrong one.
- **A part inside a subcircuit is given by a `ProbePart<P>`**, another field of the same struct.
  - The points are a trait of their own (`ProbePoints`), not an `Interface<ProbePoint>`: all values of an
    `Interface` have one type, so a part and a net would have to share it, and mixing them up would be an
    error only at run time. An associated type for the parts alone would split the struct of a subcircuit in two.
  - It stands for the part by the node of its first pin, in the same way as a `ProbePoint`, as `PartRef` finds
    a part by this node. A part without pins has no such node: its point is made, and is the error
    `PartWithoutPins` when used.
  - `P` is the part, not the type of its nodes, as the nodes are rarely named by users. Parts with overrides or
    a name have the nodes of the part itself, so `P` is the plain part. The default, `dyn Part`, is a part of any
    type; it needs no name of its own, and as it is unsized, its conversions do not overlap with those of `P: Part`.
- **A part is given by the nodes `instantiate_part` returned, or by name** (`PartRef`; `VoltageSourceRef` for
  `current` and `SourceRef` for `source`). It is found by the node of its first pin, as `erc_allow_pin` finds a pin,
  so the types of the nodes need no identity of the part.
  - `current` and `source` take the node types of the parts that have such an element, so that a resistor is a
    compile error. `IndependentSource` is one type for voltage and current sources: the current of a current source
    stays a run-time error. Two types would break every bench for a mistake that the error explains.
  - The part is then looked up by its instance path like a name, so that a part without an element of the
    kind gives the same error, with the candidates.
  - The types of names are listed (`names!`) rather than every `AsRef<str>` as in `NetRef`: `PinNodes` is a public
    trait, and a type could implement both.
  - The errors are others than those of nodes, since the fix is another: the instance path, not a label.
  - `StressReport::get` finds a part in the same way, as the check keeps the nodes of its netlist.
    `Variation::with` does not take a part: a variation is made without a netlist, so it could not turn the
    part into the instance path that it is keyed, compared and printed by.
- `SpiceDeck::analysis(&a)` appends the analysis command and a `wrdata analysis<n>.txt <probes>`
  right after it (`wrdata` writes the current plot). The deck records the analysis by an identity
  (`id`) with its file, and `Simulation` copies the record, so `sim.result(&a)` finds the file. The
  identity is a process-wide counter renewed by every builder method (`probe`, `probes`, the options
  of `Tran`), so an analysis that the deck did not run, including one of another deck or one changed
  after it was added, is an error (`SimulationError::Analysis`), not the result of another analysis.
  The file names count per deck, so the deck text is deterministic. Adding the same analysis twice
  panics.
- Results are read by position, not by the column names: the generator knows the columns (the
  scale, then each probe, two columns for complex values), and the names ngspice writes are not
  stable (`v("/OUT")` becomes `v(/OUT)`, the scale of `op` is a node of the plot; see
  [`spice_netlist_format.md`](spice_netlist_format.md#64-vectors-wrdata-and-meas) section 6.4).
  The count of columns is checked.
- AC values are written as `real(<probe>) imag(<probe>)` and returned as a small `Complex` with
  `norm`, `db`, `phase` (radians, as `vp()`) and `phase_degrees`, without a dependency on a complex
  number crate. `AcResult` computes `continuous_phase` (`cph()`) and `group_delay` from the values
  instead of recording `cph()` and `group_delay()` of ngspice: the probes stay the vectors, any
  probe (including a voltage between nodes) gets them, and the ends of the scale use a plain
  one-sided difference (see
  [`spice_netlist_format.md`](spice_netlist_format.md#64-vectors-wrdata-and-meas) section 6.4).
- `AcResult` has no `interpolate` of the complex values: linear interpolation of the real and
  imaginary parts on a linear frequency is not what a Bode plot shows. `FrequencyResponse`
  (`spice::measure`, from `AcResult::response`, `transfer` and `loop_gain`) interpolates the gain
  in dB and the continuous phase each linearly over `log10` of the frequency, as a Bode plot draws
  them: it holds the two as `Signal`s over that scale, so crossings, windows and values reuse the
  waveform measurements. A frequency of 0 has no logarithm and is refused (`Ac::linear` from 0).
- `transfer` and `loop_gain` divide in Rust rather than recording an expression `v(a)/v(b)`: the
  probes stay the vectors, the same probes give several ratios, and the sign of the loop gain is
  fixed in one place.
- `peak` refines the highest point with a parabola in dB over the log
  frequency; a parabola of `1 / |H|²` (exact at a resonance) was tried and extrapolates badly when
  the points are coarse, while the parabola in dB never overshot in the cases tried (second-order
  low-pass and band-pass, Q 2 to 30, 10 to 100 points per decade).
- The margins take the smallest over all crossings, so a conditionally stable loop reports its worst
  crossing.
- The phase margin follows the Nyquist criterion: a turn of the phase through ±180° counts
  if the gain is above 0 dB there, and not below. `180° + phase`, with the phase as
  `continuous_phase` gives it, would be wrong by 360° for a loop coupled by capacitors (it starts at
  +90° for each) or one that starts near ±180°. Folding the phase at each crossover into ±180° instead
  would pass an unstable loop at -200° with a margin of 20°. The turn at the lowest frequency comes
  from the slope of the gain there (90° for 20 dB per decade), or is 0 if the gain is below 0 dB. The
  phase at the highest gain was considered for it, but a loop may have its highest gain at a
  resonance, where the phase is in the middle of a turn. If the slope does not decide (the sign of `T`
  is wrong), the smaller margin of the two turns is taken, so that the mistake does not pass.
- `modulus_margin` looks for the minimum of `|1 + T|` on the same lines in dB and phase, not only at
  the points. It is not an `Option`, since there always is a minimum; `at_end` tells that it may lie beyond.
- `op` is read from `wrdata` as the other analyses, not by parsing `print` in the log.
- Both backends read the results from the files of `wrdata` and the log. The shared library could
  give the vectors directly (`ngGet_Vec_Info`), but with a second way to make a table, the same deck
  could give results of a different shape in each backend. So only the output paths differ
  (`SharedNgspice` makes the relative ones absolute).
- Waveforms are measured in Rust (`spice::measure`, `SweepResult::signal`) from the values read,
  not by writing `meas` into the deck: the results stay on the one path of `wrdata`, any probe
  can be measured (`meas ... WHEN` takes no expression such as a voltage between nodes), a result
  is measured again with other windows without another run, and both backends and co-simulation
  give the same measurement. A measurement takes no range of its own; `Signal::window` cuts the
  signal first, so every measurement has one way to say where to look. The signal is linear
  between its points and the measurements are exact on those lines, so they do not depend on the
  steps ngspice took. A decreasing scale (a `Dc` sweep with a negative step) is refused rather
  than reversed, since a reversed sweep would swap rising and falling edges.
- `Signal::phasor` integrates the lines in closed form (`fourier_of_line`, around the middle of each
  line: the textbook form by parts loses its precision on the edges of 1 ns of a switching
  waveform). It takes out the line between the values at the ends of the whole periods, which is exact
  for a drift plus anything periodic in them. The averages of the first and the last period were
  tried instead, since they do not depend on an edge at an end, but a component slower than the
  frequency measured changes them: it gave an error of 0.6 % on a 3rd harmonic. The phase refers to
  the cosine at 0 on the scale, not at the start of the window, so the ratio of two signals needs no
  correction.
- `Signal::thd` is a measurement of its own, not left to `phasor` at each harmonic: that cuts the
  signal to whole periods of the harmonic, so the fundamental does not cancel out, and the result
  (1 to 5 % for an undistorted sine) looks like a plausible distortion. `thd` cuts once, to whole
  periods of the fundamental, and integrates every harmonic over them (`Signal::fourier`, shared with
  `phasor`).
- **The points `thd` needs are checked by the longest step**, not by their average number: many
  points on the edges of a clipped sine would hide too few between them. The limit, 10 per period
  of the highest harmonic, costs 3 % of that harmonic (`sinc²(1/10)`), and is at least 20 per period
  of the fundamental, where uneven steps make up to 0.1 % of distortion from an undistorted sine. It is
  an error and not a warning because the result would be too low, which passes a test. A signal
  with a few points on straight lines (a square wave written by hand) is refused too, although it
  would be exact: nothing tells it from a sine with too few points.
- The result types are `OpResult` (`get -> f64`), `SweepResult` for `tran` and `dc` (`scale`,
  `get -> &[f64]`, `interpolate`), `AcResult` (`frequency`, `get -> &[Complex]`) and `NoiseResult`
  (the noise densities and their integrals). Asking for a probe the analysis does not record is a
  `SimulationError::Analysis`, so tests can use `?`.
- `Tran` writes `tran <step> <stop> [<start> [<max step>]] [uic]`: a maximum step without a start
  writes a start of 0, since the arguments are positional. A `Dc` sweeps one source; a nested
  sweep (`dc V1 ... V2 ...`) would need a two-dimensional result and is left out until needed.
- `Noise` takes no probes: ngspice gives the density of the one output and of the input only.
  `NoiseResult` integrates the densities in Rust instead of reading `onoise_total`, so any band can
  be integrated without another run and the result stays on the path of `wrdata`.
- `Noise::by_part` returns another analysis with another result, rather than a flag of `Noise`: asking a
  result for the parts that the analysis did not record is a compile error. It is not the default,
  since the output grows with the number of elements, also of those in the models. The vectors are
  told apart by the names of the elements in the listing of the expanded circuit
  ([`spice_netlist_format.md`](spice_netlist_format.md#66-noise) section 6.6), not by the suffixes of
  the sources of noise, which differ between the models and the versions of ngspice. The sum over the
  elements is compared with the noise of the output, so that a vector that was not recognized is an
  error and not a part that is missing.
- The `Analysis` trait is sealed: the identity, the command and the reading of the columns are
  internal, and new analyses are added in the crate.
- `Probe::expression()` gives the ngspice expression (`v("/OUT")`, `v("/IN")-v("/OUT")`, `i(V1)`)
  for string commands. `meas ... WHEN` does not take expressions, only vectors and `vdb(<node>)`.
- The examples and the tests recording a line over time (`LineDeck` in `tests/common/mod.rs`,
  shared by the unit tests through `src/test_parts.rs`) use the typed analyses. Some tests keep
  `wrdata` and `Simulation::table` on purpose: those of `Table` itself (column names, quoting,
  the same table from both backends, the paths the shared library rewrites, decks that ngspice
  rejects), those comparing with vectors of ngspice (`vp()`, `cph()`, `group_delay()`), and
  those measuring with `meas` (`WHEN`, `FIND ... AT`), which needs the node name in `vdb(...)`
  (a voltage at a time is read with `SweepResult::interpolate` instead). The tests of
  `cuprite_wire_ibis` write `wrdata` in their own decks, since that crate does not depend on
  `cuprite_wire`.

## 3. Firmware co-simulation

How `spice::cosim` and `cuprite_wire_embedded_hal` run a firmware and the chips it talks to over
a bus ([`doc/cosimulation.md`](../cosimulation.md#21-one-model-for-several-devices-peers) section 2.1 and
[`doc/firmware.md`](../firmware.md)).

### 3.1 Devices that talk without the circuit: peers

At an accepted point `CosimSession::accepted` (`src/spice/cosim/session.rs`) calls the models in
the order of the devices in the netlist, each with only its own pins, and `wake_at` takes only
times after the current one. A microcontroller writing to a DAC chip over SPI (modeled as a
transaction, not as bus lines in the circuit) then changes the DAC's output one point late if the
DAC's model was called first, and reads an ADC chip's input one point stale if the ADC's model is
called after it. The alternatives were measured with a prototype (an ADC on a ramp, a
microcontroller reading it and writing a DAC every 10 µs, the devices in the unfavorable order,
`tran` step 1 µs): without a fix the DAC lagged by 100 ns and the ADC read 765 ns stale.

- **One model owns the pins of several devices (chosen).** Both directions have no lag, and
  the number of points does not change.

Rejected:

- **Step the models again at the same point.** No more points, and the DAC follows, but the ADC
  is still stale (the microcontroller reads before the chip's model updates), and `rose` / `fell`
  need a rule for the second step.
- **Ask for a point just after a write (`wake_at(t + ε)`).** ngspice accepts breakpoints down to
  1 fs, but the points grew by 15-80 %, the waveforms changed slightly even in the favorable
  order, and the ADC was still stale.
- **Let the user order the devices.** Forces the order of building the circuit, and cannot fix
  a write followed by a read-back at the same time.

The peers are **moved** out of `DeviceIo` (`take_peer` / `return_peer`, `Peer` owns the
`PinState` of the device) rather than borrowed: the model hands them to the parts of itself
driving them (one model per chip), which keep the ordinary `DeviceIo` API, with no copy type and no
`unsafe`. A `Board` cannot hold a borrowed `DeviceIo` across steps without erasing its lifetime, so
the moved value is what an adapter crate can keep. `Peer` is public because the adapter is
another crate; it is documented for users writing models of several devices.

### 3.2 Two runners

`Firmware` (a periodic task) and `AsyncFirmware` (a future) share `Board`, the pins, the buses and
the chip models, but are separate types rather than one with options: their promises differ (a
step takes zero time / a wait ends when its time comes), so do the times they read the inputs (at
the steps / at every point) and what a second transient analysis does (keep the task / make the
future again, since a future cannot go back to time 0). A `Firmware` made again on the same board is
a power-on for both. Keeping `Firmware` as it was also kept its
users working. A form with interrupt handlers added to the periodic task is not provided: the async runner covers it.

A firmware that blocks (`Board::blocking`, feature `blocking`) is not a third runner but a future for
the async one: polling it switches to its stack, and a wait in it that is pending switches back. So the
waits, the time points, the power-on and `Board::block_on` are those of the async runner, and an interrupt
is a task joined with it.

- **The stacks are those of `corosensei`**, an optional dependency. Another thread would need no
  dependency, but the pins of a `Board` are `Rc`s, which cannot be moved to it, and a thread that never
  ends cannot be cleaned up. `ucontext` is only on Unix, and would be unsafe code of our own.
  WebAssembly cannot switch stacks: a `compile_error!` says so.
- **The closure gets what it waits with** (`Blocking`), whose lifetime keeps the delay in the task: a
  blocking delay used elsewhere, where it could not wait, is a compile error. The SPI and I2C handles
  exist before the task and are the same as elsewhere, so they find the task that runs through the state of the
  board (`blocking::Running`, a pointer that is there only while the task runs).
- **A suspended task is unwound when it is dropped**, or its destructors would not run. This uses a panic, so
  a second one in a destructor aborts the process, and a wait there would be one. The delays and
  transactions of a destructor do nothing then: the power is lost.
- **C code cannot be unwound in general**: an `extern "C" fn` called from it aborts, and so does C code built
  without unwind tables (both tried on Linux with GCC). It cannot be detected before, so
  `BlockingTask::leaked` leaks the stack instead, which is safe. It is not the default, as it also leaks
  what Rust code owns.

There is no interface for C (a header, a table of functions on the pins of a `Board`): what a firmware in C
calls is the HAL of its vendor, so its stand-ins remain to be written in any case. The guide shows how to
connect them ([`firmware.md`](../firmware.md#5-firmware-written-in-c) section 5).

`AsyncFirmware` polls its future at every point, and again at the same point while it is woken:

- **The waits register their wakers**, and all of them are woken at each point. Polling at every
  point is enough for a plain `join`, but a combinator that polls only the children woken
  (`FuturesUnordered`) would never poll a wait that did not register.
- **Polling again is needed for a signal to a task polled earlier.** Without it the signal arrives at
  the next point, which in a `DeviceBench` may be its stop time: the run succeeds with wrong times.
- **The polls at one point are limited (1000), with a warning and not an error.** A loop of
  `yield_now` wakes itself without end, but is right on the target and here too: the circuit and the
  chips change only between points, so looking again at the next one loses nothing. More than 1000
  real handovers at one time are late, which must not be silent. The two cannot be told apart, so
  `Board::allow_busy_loops` is the way to write the intention. It is on the board and not on
  `AsyncFirmware`, which `Board::block_on` makes inside.

`embedded-hal-async` is an optional dependency (feature
`async`), not a separate crate.

### 3.3 The task is made by a closure, in the simulation

Both runners take a closure making the task, and call it at time 0 of the run, not a task made
before. Code touching the hardware at start-up (configuring an ADC over SPI) then runs in the
simulation, as the initialization before a firmware's loop does on the target. The signature
requires it, so a user cannot miss it, as one could with a note in the documentation or an
optional `with_init`. An async fn does not run until its first poll anyway, so "everything touching
the hardware runs from time 0" holds for both runners. A pin set before the first run is therefore
a panic at power-on, which starts the outputs over (`Board::power_on`). Between runs it is not: the
destructor of a firmware may set a pin to a safe level, and the next power-on undoes it. The pins are
created before the run and moved into the closure, because the inputs and PWM channels are processed
at time 0 before the task exists; creating a pin, an SPI device or an I2C bus once the firmware runs
panics.

### 3.4 Buses as transactions

A bus is modeled by transactions, not by driving SCLK, SDA, ... bit by bit, which would make SPICE
step at the bus clock (MHz). Chips are models of the test (`SpiChip`, `I2cChip`); the library has
no models of particular chips, as it has none of particular microcontrollers.

- **A chip sees an async transaction at its end** (chip select rising, the stop condition), after
  the transfer time: a DAC's output changes when it would on the target, and the firmware gets the
  data read when the transfer completes. The blocking transactions of `Firmware` take no time, so
  their end is their start.
- **An async transaction ends with the edges of the levels the chip changed in it**
  (`DeviceIo::levels_settle_at`). The inputs are read at the start of a point, so a data-ready line
  released by the read would still read low just after it, and a driver waiting for the line again
  would read the same data twice; on the target the line is released during the transfer. The end of
  an edge is a time point anyway, so no point is added, and the chip sees the transaction at the same
  time as before. Rejected: waiting in `wait_for_*` (`is_low` would stay stale), a fixed time after
  every transaction (it would move the times of chips that change nothing), and including voltages (a
  firmware does not wait for the output of a DAC). `levels_settle_at` is public because the adapter
  is another crate, as `Peer` is. A blocking transaction cannot wait, so there it stays a note in the
  guide.
- **`full_duplex` is a function for `SpiChip::transaction`**, not a trait of its own with the bytes
  as arguments. A second trait would need `step`, the implementation for `Rc<RefCell<_>>` and a method
  of `Board` again, and a chip could not look at the operations (a `DelayNs`) in some transactions and
  at the bytes in others. The byte sent where embedded-hal leaves it open is an argument, so that a
  test can run a driver with two of them.
- **The chips step before the firmware**, at every point, so a conversion finished at a point is
  readable by the firmware at that point. The chips of both buses are kept in one `Vec`
  (`crates/embedded_hal/src/chip.rs`, `Model` per bus) and step in the order they were created:
  one rule, whatever the bus, and the user decides it by the order of the calls. The chips of one
  device share its `Peer`, held once per device by the `Board`.
- **I2C timing is simplified.** An async transaction takes 9 bits per byte plus the address bytes
  at the bus clock, also when the address is not acknowledged (a real bus stops after the
  address's acknowledge bit). Polling an EEPROM's write cycle is then slower by the length of the
  data, which matters little next to the write cycle and keeps the transfer time independent of
  the chip's answer. Start and stop conditions take no time: they are a fraction of a bit, and the
  bus clock alone does not give them.
- **Tasks sharing a bus** are serialized by the firmware (a mutex around the bus, as on the
  target), not by the runner: the transactions of different devices may overlap in simulated time.

### 3.5 The start of an analysis with `uic`

ngspice gives no point at time 0 with `uic`
([`spice_netlist_format.md`](spice_netlist_format.md#64-vectors-wrdata-and-meas) section 6.4), so the
models start at the first point it gives. Calling them at a made-up point at time 0 before it was rejected: the
voltages there are not known to the library, and a model would read 0 V, or the initial conditions
of some of the nodes, as if it were the circuit.

A first point after time 0 also comes from a `tstart`, which stays an error since the models would
miss the time before it. `SpiceDeck::transients` tells them apart from the `tran` commands of the
deck; an unknown `tstart` (a variable) is taken as one. A `tran` in a loop of the control block runs
more analyses than the deck has commands: those past the last command are accepted only if all the
commands start with `uic`.

### 3.6 The range of a DAC

`set_voltage` panics for a voltage the pin cannot reach, so a `Dac` whose reference is above the
high level of its pin would fail only once the firmware writes a large code, perhaps in no test.
`Dac::write` therefore checks the whole range whatever the code, and `Board` checks it at the
first point of each analysis (`Dac::check`).

### 3.7 Models without a circuit: `DeviceBench`

Testing a driver in hundreds of cases needs the time, the edges and the bus, not the circuit.
`DeviceBench` (`src/spice/cosim/bench.rs`) is for any `DeviceModel`, not only for the `Board` of
`cuprite_wire_embedded_hal`.

- **It drives `CosimSession` in the place of ngspice**: it gives the session the voltages of a time
  point and goes on to the next breakpoint the session asked for. The first point, the thresholds,
  the edges and the peers are the code of a co-simulation, so the two cannot drift apart. The tests
  in `src/spice/cosim/tests/bench.rs` run the same models both ways.
- **The nets are resistive dividers** of the outputs, the pulls and the leakage, whose values the
  `CosimDevice` has already. With capacitances it would be a circuit simulator, with a time step to
  choose.
- **Wires are given to the bench, voltages by a closure.** With a closure alone, every test would
  decide again what a pull-up and a `HiZ` output make of a line. A `CircuitBuilder` circuit would
  have the same wiring as the real test bench, but its other parts (a resistor) could only be
  errors.
- **An undriven pin is an error**, not 0 V: in a circuit the node would float, and a forgotten wire would
  otherwise look like a low level. The closure has to set a voltage at every point for the same
  reason: a voltage kept from an earlier point would hide a case it forgot.
- **Runs that do not end are stopped** in two ways. 1000 points in a row that `reached` takes as one
  time are a model asking for the next instant. A loop of outputs and inputs does go on, by an edge at
  each point, so it is only stopped by the number of points. An endless loop inside one
  `step` is not detected, as in a co-simulation.
- **`run_until` fails at its limit.** With `run` alone, a stop time too short for the steps of a test
  leaves out the checks after it, and the test passes. `run` itself cannot report this: stopping in
  the middle is how a power loss is tested.
- **A test of several steps is one future (`Board::block_on`), not several calls.** A session that keeps
  the time and the models between calls (`session.block_on(a)`, look at the models, then
  `session.block_on(b)`) would hold the `&mut` of the models all along, so looking at them between
  the calls needs an `Rc` or a `Cell` anyway, and with those one async block does the same. It would
  also have to define what the devices do between two calls.
- **`DeviceModels::with` may shorten the borrow** of the models bound before. `block_on` adds its own
  firmware, which lives only in the call, to the models given to it.
- It stays in the feature `shared-ngspice`, which only loads the library when a deck is run;
  `tests/device_bench.rs` checks that a bench does not load it.

### 3.8 The model and its part

- **`DeviceModel` has one method, `step`.** A method giving the outputs at a time
  (`output(&self, time, pin)`) would also be called at the trial points ngspice may reject, so it
  would be up to the user to keep it free of side effects. Here the library keeps the outputs as
  piecewise linear waveforms and answers ngspice from them, so a rejected point cannot reach the
  model.
- **The start of an analysis is `DeviceIo::is_first_point()`**, not a second method (`begin`): a
  model without state to reset does not have to know about it.
- **`Part::cosim_device` is hidden** (`#[doc(hidden)]`, with the feature `shared-ngspice`). `to_spice`
  needs the pins of the device from a `Box<dyn Part>`; it is not for users to implement.
- **The `embedded-hal` adapter is a crate of its own**, so that the versions of `embedded-hal` do not
  decide those of `cuprite_wire`.
- **The pins of a `Board` hold no `DeviceIo`.** Values are copied between it and a shared
  `Rc<RefCell<State>>` at each step, for the same reason as the peers are moved (section 3.1): keeping
  the borrowed `DeviceIo` would need `unsafe` to erase its lifetime.
- **The pins of a device are declared by a derive on a struct of characteristics** (`DevicePins`), as the types of
  the fields: the wiring (`mcu.pwm`) and the model (`Mcu::PWM`) then have one declaration. Two other forms were
  prototyped with the PWM DAC and an SRAM with buses:
  - `#[derive(Interface)]` with `McuPins<Node>` and `McuPins<PinName>`: no new macro and nested buses, but the
    direction stays a run-time error, the model has to carry the pins, and the nodes are a level deeper
    (`mcu.pins.pwm`), as `PinNodes` needs the `PartNodes`.
  - A macro `cosim_device! { struct Mcu { pwm: output = ... } }`: the same checks, but rust-analyzer completes
    nothing inside the macro, and characteristics known at run time would need a syntax for parameters.
- **A `DevicePin` has the direction in its type, but not the device.** `DeviceIo` is the same type for every device
  (`take_peer` gives one by name), so there is nothing to compare a device with. Instead the constant has the name
  besides the position, and the position is used only if the name there is the same, so that a constant of
  another device cannot silently mean another pin.
- **The direction is checked by a trait for each use** (`ReadPinRef`, `LevelPinRef`, `DrivenPinRef`,
  `BidirectionalPinRef`), which names and `PinIndex`es implement too and are checked in the run. The messages of
  the compile errors are on these traits: on those of the directions (`Readable`, ...) rustc does not show them, as
  the implementation for every `AsRef<str>` is a second candidate.
- **The characteristics are not called `OutputPin` and `InputPin`** but `OutputCharacteristics` and
  `InputCharacteristics`, since the first two are traits of `embedded-hal` used next to them.

### 3.9 Supply pins

`SupplyCharacteristics` (`src/spice/cosim/supply.rs`) makes a pin that draws the current of the device
([`cosimulation.md`](../cosimulation.md#24-the-current-from-the-supply) section 2.4). Without one the netlist of a
device is what it was before.

- **The currents of the outputs are copied to the supply, not taken from it.** An output stays an ideal source
  to `ref`, and `BS_<pin>` draws `max(-i(VD_<pin>), 0)` from the supply into `ref`, so that the currents
  add up in every node. An output stage switching between the supply and `ref` would be closer to the device, but
  changes the levels: `OutputCharacteristics::high` is a voltage, and following the supply would make it
  mean something else. The mismatch is a warning instead.
- **Only the current out of a pin is copied, and only while it is driven.** The current into a pin that is low
  flows to `gnd` in a real output too. In `HiZ` the drive source still has the 3.3 nA of the open switch
  (`HIZ_RESISTANCE`), which would be in the sleep current for each pin; hence the condition on `<pin>#e`.
  The leakage in the circuit itself is left as it was.
- **All the currents are scaled down below 0.5 V.** With a constant current a supply that is off, or rises
  slowly, would be pulled far below `gnd` through its series resistance.
- **The own current is a voltage source and a `B` source**, not an `EXTERNAL` current source, because of this
  factor. ngspice solves the node of the voltage source exactly, so 10 uA as 10 uV is not lost in `vntol`:
  `test_own_current` (`tests/supply_pins.rs`) finds 1 uA next to 20 mA within 0.1 %.
- **Cost**: the time points stay the same, and each takes longer. A 100 kHz PWM into an RC filter for 30 ms
  (377982 points, `tran` step 100 ns) took 2.3 s instead of 1.4 s with ngspice 44.2, where the device is most of the
  circuit.
- **The warning about the levels waits for the supply to arrive.** A firmware model runs from time 0, also while
  the supply still rises, and usually sets its outputs at once. That is not a mistake of the test, so a
  mismatch before the supply was once at the level is kept back, and given at the end of the analysis
  if it never was. It is given once per supply, not per output, as a wide bus would fill the list.
- **Which outputs a supply feeds is written at the supply** (`feeds`), not at the outputs, so that a device with
  one supply says nothing about it. The outputs left over belong to the one supply that names none; two of
  those are an error rather than a guess.
- **`feeds` takes a trait of its own (`FedPins`)**, implemented for each type of pin and for arrays of them, where
  `set` and `set_bus` are two methods: the names are only collected, so one method does for both.

### 3.10 Power modes

`Board::power_modes` (`crates/embedded_hal/src/power.rs`,
[`firmware.md`](../firmware.md#6-the-current-in-each-power-mode) section 6) sets the current of a supply pin
by the mode of the firmware.

- **The modes are an enum of the user and the currents a closure**, not a derive or a table: a `match` already makes a
  mode without a current a compile error. The board keeps the modes by index (`Load`), so that it can reset
  and log them without knowing the type; `PowerModes<T>` has the values.
- **The initial mode is an argument**: a default of 0 A would be a load that is left out unnoticed.
- **`during` is a level on a stack**, removed when its guard is dropped, rather than a mode to go back to. With the
  latter, two tasks that overlap leave the mode of the first behind for good: the second goes back to it
  after it has ended.
- **A mode left at the time it was entered is a warning**, as the charge of its code is missing without a trace. One
  case is left out: a `during` that goes on after a nested one and ends at the same time, if time has passed
  in it before. The mode *outside* a `during` gets no such exception, even if it lasted before: a loop
  of sleeps after a long start is the mistake the warning is for.
- **Outside a step nothing changes** (`State::running`). The future of a firmware is dropped after the run or at the
  next power-on, and the guard of a `during` in progress would end the mode in the log.

### 3.11 A firmware in a process

`FirmwareProcess` (`src/spice/cosim/process.rs`, [`firmware.md`](../firmware.md#7-firmware-in-a-process-of-its-own)
section 7) starts a program and exchanges bytes with it.

- **It is in the library, not only in the guide**, since the start, the timeouts, the reason of an end and the kill are
  the same for every firmware, and a mistake in them makes a test hang. What the bytes mean differs for each firmware,
  and stays in the model of the user.
- **The link is TCP on 127.0.0.1.** It needs only the standard library, without `unsafe`, has timeouts and works on
  Windows too. Pipes on other file descriptors than 0 to 2 need `pre_exec`, which is unsafe, and have no timeout for
  reading. The standard input and output are used by the console of the firmware. Unix sockets are not in the
  standard library on Windows.
- **The firmware sends first.** It then waits for its inputs, so that bytes left after its outputs can only be a mistake
  of the sizes, which `exchange` reports before it sends the inputs.
- **`receive` and `send` are checked at run time**, not by a value returned by `receive` that `send` consumes: a
  `DeviceModel` has to keep it until a later `step`, beside the process it would borrow. A `send` without outputs to
  answer is an error since the firmware would take it, silently, for the answer to its next outputs.
  `send` looks for more bytes again, as the firmware may have gone on or ended since `receive`.
- **The time is not part of the protocol**: its unit and its type are those of the firmware. The guide compares it in
  the model.

### 3.12 A wake is a breakpoint of ngspice

`DeviceIo::wake_at` asks for a breakpoint (`ngSpice_SetBkpt`), at which ngspice goes back to order 1 and cuts the step,
so a model that wakes often costs points also while no output changes. In a power circuit in a steady state such
breakpoints can also stop the run ([`spice_netlist_format.md`](spice_netlist_format.md#610-time-steps-trtol-and-abstol)
section 6.10).

Rejected: **landing on the time by shortening the step** in the callback `GetSyncData` of `ngSpice_Init_Sync`, without a
breakpoint. A prototype passed all tests but four, and was compared with a run of 100000 points, with 6 periods of the
wake for each circuit (ngspice 44.2, default options unless noted):

| circuit | points, breakpoint | points, callback | rms error, breakpoint | rms error, callback |
|---|---|---|---|---|
| buck converter, 100 kHz, 24 V to 12 V | 21477 | 11361 | 15 mV | 35 mV |
| RC filter at 200 Hz | 2513 | 577 | 0.16 mV | 0.36 mV |
| the same, `Gear` | 2513 | 577 | 0.18 mV | 1.0 mV |
| steps of a load behind 1 Ω and 1 µF | 1467 | 491 | 15 µV | 18 µV |
| steps of a load behind 1 µH and 10 µF | 3010 | 2251 | 74 mV | 74 mV |

- It saves points by giving up accuracy that the results of users have now. In the test `test_average_in_a_circuit` the
  average of a current of 10 µA was wrong by 0.4 % instead of less than 0.2 %.
- It needs the stop time: once the callback is set, ngspice shortens a step that ends after the stop time by rounding to
  `1.1 * delmin` before it, and then stops with `Timestep too small`. The stop time is not known for a `tran` in a loop
  of the control block.
- It avoided the stops of one converter, but so do the options of ngspice and a damped inductance.

## 4. Co-simulation in WebAssembly

How `spice::shared` and `spice::cosim` run in a browser: the program (the circuit built with
`cuprite_wire`, its models and ngspice) is built for `wasm32-unknown-emscripten` as one module and
runs in a Web Worker. A module of ngspice alone, fed a deck exported from the desktop, was the
alternative: it needs a format for the deck and its models, and cannot run Rust models (firmware).

### 4.1 ngspice is linked statically, chosen by the target

`Loaded::load` (`src/spice/shared.rs`) takes the functions of `sharedspice.h` from declarations
linked into the program for `target_os = "emscripten"`, and from `libloading` otherwise. A feature
would allow a static link on native targets too, which nobody needs and which would lose the
unloading after each run (the reset of ngspice's global state). Everything above `Loaded` (the
callbacks, the sessions, the run directory in Emscripten's in-memory file system) is the same code.

How to build `libngspice.a` (with WebAssembly exceptions, so that a panic of a model unwinds through
ngspice) and to link it is in [`wasm.md`](wasm.md).

### 4.2 `.save none` for bounded memory

ngspice stores every point of every vector (about 750 bytes per accepted point at 50 nodes; even
`.save` of 4 vectors grows by about 60 bytes per point), which used up the 2 GB of a WebAssembly
module after about 2.7 million points in a run of hours. The shared library already has
`.save none` (`src/frontend/outitf.c`, only with `SHARED_MODULE`): it saves all vectors with a
length of 1, and `SendData` still receives every point, which is all the models read. 2.44 million
points kept the heap at 18 MB. It is left to the deck (`directive(".save none")`) rather than made
an option of `SharedNgspice`: the results after the run then hold one point, which only a run that
does not read them wants.

ngspice sets `savenone` in a static variable and never clears it. Natively the library is
unloaded after the run, and `test_shared_library_save_none` (`src/spice/tests/shared.rs`) checks that the
next run saves all its points again; in WebAssembly a module runs one deck.

### 4.3 Controls: a constant transition time

A value changed while the circuit runs (a slider in the page) is a control
(`CosimDevice::control`): one ideal `EXTERNAL` voltage source, without the output resistance and
the enable switch of an output, and any value rather than one between an output's levels.

Its changes ramp in a fixed time whatever their size. An output's edge is its rise time scaled to
the swing, so a small change is steeper; a step of a supply makes the LC of a cable ring, and the
measured cost of one change was about 200 extra points, the largest cost in a run driven by a user.
The overrides of `PartExt` (instance values written into the netlist) are not used: they are fixed
before the run.

### 4.4 The panel: the pace in Rust, the page in JavaScript

`cuprite_wire_web::WebPanel` is the `DeviceModel` of a `CosimDevice` standing for the page. The
run is not driven by the page: `run_with` runs in a Web Worker without pthreads (ngspice's `bg_run`
is not used), and each read point (a breakpoint at `k * interval`, computed from `k` so that the
times do not drift) blocks the run with `Atomics.wait` until its time is due.

- **The pace is Rust** (`crates/web/src/pace.rs`), behind a trait of the page (`host.rs`): the
  clock, the wait, the speed and the exchange of values. The tests run the panel natively in
  ngspice with a page of fake time. In WebAssembly the trait is implemented by functions of
  `js/library.js` (`--js-library`) calling an object the worker gives the module; a plain
  JavaScript file is easier to keep than `EM_JS` strings, which would need C or a hand-made
  `em_js` section in Rust.
- **Late points move the pace on** rather than catch up: a burst of work
  (a value changed on an LC) would otherwise be followed by a run faster than real time. The
  moves are added up and shown to the page. A change of the speed, and a pause (speed 0), set a
  new base for the pace, so a pause is not lag.
- **Shared memory** (`js/layout.js`): the controls are numbers the page writes and the panel copies
  at each read point (the latest value only; the page also keeps only the latest within a frame),
  and the readings go to a ring the page polls once a frame. A reading per millisecond would be
  too many messages; the ring tells the page what it lost if it polls late.
- **One run per worker.** ngspice keeps state from run to run in the module (`.save none`, 4.2),
  so the page makes a new worker to run again, also after an error or a panic.
- **The exit status** reaches the page through `onExit`, which Emscripten calls only with
  `-sEXIT_RUNTIME=1`; a panic of a model ends `main` with 101 after `run_with` resumes it, and the
  page gets the last lines of stderr.
- **Errors of the page's side are panics.** A JavaScript exception thrown out of a function of
  `library.js` into the module aborts it (`RuntimeError: unreachable`) and its message is lost, so
  `cuprite_web_begin` catches it and returns the message, which `Host::begin` panics with
  (status 101, the message in stderr).
- **The JavaScript checks its version.** The page serves a copy of `js/` while `library.js` is
  linked from the crate the module is built with: the module sends the version of the crate at the
  start of the run and `library.js` compares it with `VERSION` of `js/layout.js`, which a test of
  the crate (`tests/js_version.rs`) keeps equal to the version of the crate.
- **Link arguments from the crate.** Cargo passes `rustc-link-lib` of a library on to the program
  but not `rustc-link-arg`. The crate's build script links `libngspice.a` itself (from
  `CUPRITE_NGSPICE_WASM_DIR`) and gives the other arguments to the build script of the program as
  `DEP_CUPRITE_WIRE_WEB_LINK_ARGS` (the `links` key), which passes them on.
- **The controls start at their initial value** for the operating point, and the values the page
  set before the run ramp in at time 0.

## 5. Component values (`values`)

`cuprite_wire::values` depends on neither SPICE nor KiCad's libraries: it works on `f64` and on
the text of a `Value` field.

- **The tables are IEC 60063's values**, not the progression 10^(n/N): E24 and below are
  historical (2.7, 3.0, 3.3 ... 8.2 are off it), and E192 has 9.20 for 9.19. Only E24 and E192 are
  written out; the others are every 2nd, 4th or 8th value of them, as the standard defines them.
  `test_tables` checks E48 to E192 against the progression and its one exception.
- **A value of a series is the `f64` of its decimal notation** (`4.7e3`, made by one division or
  multiplication of exact integers), so `nearest(..) == 4.7e3` holds in a test. Values within a
  relative 1e-9 count as equal, for the rounding error of a computed value.
- **Nearest in ratio**: tolerances, and the series themselves, are relative, so the boundary
  between two values is their geometric mean.
- **`pairs` tries every pair** rather than solving for the second value: it takes any function
  (a divider, a gain), and E192 over two decades is 385² pairs, quick enough for a test. All pairs
  are returned, sorted by the error, for the caller to filter by another condition (the current,
  the total) rather than an option for each condition.
- **The functions `pairs` and `divider` take a plain list of values**, and the methods of `ESeries`
  call them with the values of the series. The list may come from a stock, a kit or a BOM, which the
  module does not know of. They only rank the pairs: whether a circuit still works with one is for
  its tests to tell.
- **Suggestions for the values of a board are a method of the BOM** (`KicadBom::close_values`), not of
  this module, as the rows tell which parts are of the same kind. It names candidates and their errors
  and does not judge them: what a value sets is known only to the tests of the circuit. A value is
  replaced only by values that stay, also in the combinations of two, so that following one suggestion
  never undoes another. Combinations are listed only for a value with a close one: without this limit
  nearly every board would have rows like 20k = 10k + 10k, which save nothing worth the parts. They need
  at most half the error of the close value, as one that is hardly better (4.7n in series with 220n for
  3.9n) is not worth a part more either. A value to keep (`keeping`) still replaces others, as that
  does save a kind of part; a value of the list that the BOM does not have is no error, so that one
  list serves several boards and outlives a change of the circuit.
  Finding the dividers of a circuit is left out, as the netlist does not tell them from other pairs of
  resistors; `divider` takes the values and the ratio instead.
- **The series is not the tolerance of a part.** `ESeries::tolerance` is the usual pairing only;
  the tolerance of a part (for corners and Monte Carlo) is given on the part, as parts of E24
  values are also made in 1 %.
- **Reading reuses `cuprite_wire_kicad_lib::value`**, the conversion KiCad's simulator does, so
  `parse_value` reads what the SPICE netlist of a part would. Writing uses only the prefixes KiCad
  reads in both its fields and its simulator (`M` for mega, `u` for micro), not `Meg` or `µ`, and
  never `R47`, which `cuprite_wire_kicad_lib::value` does not read (`470m` is written instead).

## 6. Tolerances and varied netlists (`spice::variation`)

- **A tolerance is given on the part** (`PartExt::with_tolerance`, section 1), and a part type can
  give its own on its `SpicePartInfo`, which the overrides replace per parameter. It is stored in
  `SpicePartInfo::Elements`, not in a new method of `Part`: it is information for simulation
  only, and `Overridden::spice` applies it the way it applies `with_spice_params`, so a
  description replaced by `with_spice` gets the tolerances of the instance too.
- **A tolerance is one random variable per part instance**: every element of the part gets the
  same adjustment. A `Variation` is keyed by the instance path and the `Parameter`, not by the
  reference designator, which shifts when a part is added.
- **The values are found and read when the SPICE netlist is made** (`to_spice`), so a value that
  is not a number is reported with the trace of the part, like the other errors of the
  description, rather than when a sample is made. The places of the values (element, token,
  nominal value) are kept in `SpiceNetlist`, and `vary` only rewrites those tokens.
- **A tolerance is in percent or absolute, and an `Adjustment` a factor or an offset.** A
  percentage cannot vary a quantity that is 0 nominally (an offset voltage, a temperature
  coefficient). `Tolerance::low` and `high` return the `Adjustment` rather than a number whose
  meaning depends on the kind. There is no API of its own for temperature coefficients: ngspice
  applies `tc1` itself, and the tolerance is on that parameter.
- **An offset must keep the sign of the value of an `R`, `C` or `L` element**, and not make it 0: a
  factor cannot do either, and ngspice would simulate a negative resistance without a word. A
  nominal 0 may only grow (a stray capacitance from 0 up). Other parameters and sources take any
  value.
- **The op-amps of `basic` have the offset as a parameter** (`vos`; `vos1` and `vos2` of the dual
  one), made by a current source next to the input stage, which adds no node and leaves the results
  at `vos=0` as they were.
- **A tolerance that could never have an effect is an error** (section 12): in percent on a
  value of 0, or on the first argument when a parameter gives the value (observed in ngspice 44.2:
  `1k r=2k`, `1k r 2k` and `DC 5 dc=6` simulate the parameter, but `5 dc=6` the 5).
- **The waveform of a source is not varied.** A tolerance on the value of a source is on its DC
  value; a factor on the waveform too would need to know whether the offset, the amplitude or both
  have the tolerance. It is a warning (`ToleranceNotInTransient`), not an error, as the tolerance
  works in `op`, `dc` and `ac`.
- **Each sample is a plain netlist with numbers**, rather than ngspice's own Monte Carlo
  (`agauss` / `unif` in `.param`, a control loop with `reset` / `alter`): every run then reads
  its results through the one `wrdata` path (section 2), the samples are made and chosen in Rust
  (corners, seeds), and the deck of a failing sample runs again as is with `ngspice -b`.
  A factor of 1 or an offset of 0 leaves the text of the value as it was, so `vary` with
  no adjustments gives an equal netlist.
- **An adjustment for a value without a tolerance panics** instead of returning an error: it is a
  mistake in the test (most often the instance path), and the message lists the values that
  have one. One outside the tolerance is allowed, to try a margin.
- **Another value is set by `SpiceNetlist::with_changed`, not by an `Adjustment`.** A third kind of
  `Adjustment`, an absolute value, was considered: the enum is public and exhaustive (section 10), a
  `Variation` is a sample of tolerances, and an absolute value would replace the nominal value that the
  samples start from. `with_changed` changes the nominal value itself, so tolerances apply to the new one.
  It returns an error instead of panicking, as the lookups by a part do (`ProbeError`). It takes a
  number and no text, so that a value that is not a number is a compile error, and `1M` (1 MΩ on a part,
  1 mΩ in SPICE) cannot be misread.
- **A relative change takes a closure (`with_changed_by`)**, not a type for a difference and a ratio: it needs no
  new type and can do both. `with_model_params` has no such form, as the model is only read when the SPICE netlist is
  made. The default of a parameter of a subcircuit is read from its `.subckt`; one that is not a number, or is
  not known, is an error rather than 0.
- **`SpiceNetlist` keeps the known parameters of the subcircuit of each element**, only for `with_changed`: one that
  keeps its default is not in the element line, and adding a name that the subcircuit does not have would
  simulate the default without a message. Parameters of other devices are only changed, not added, as no list of
  them is kept.
- **A parameter of a `.model` is set in a copy of the model** (`src/spice/model.rs`), made when the SPICE netlist is
  made: other parts name the same model, and that of a library is in a file that is only included. ngspice has no
  shorter way (`.model new ako:2N7002 ...` is an unknown model type in 44.2).
  - The library is read only for a part that needs a copy, so that all others convert without it as before.
    `with_changed` reads it when it does not find the parameter in the deck, for which each element keeps the
    paths of its libraries, and puts an unchanged copy of the model into the deck first. The change then takes the
    same way as for the other models, and leaves that copy unused.
  - The name of the copy is the original name and a hash of its text: parts with the same values share one, and
    snapshots of netlists do not change with the order of the parts. The hash is written out (FNV-1a), as
    that of the standard library may change between versions of Rust. Each change starts from the original name, so
    names do not grow.
  - Tolerances and `with_changed` go through the same step (`ValuePlace::write`): only the element that is
    changed names the new copy. No model per part is needed in advance.
  - An argument of the element comes before a parameter of the model with the same name, as the one
    that acts on the element alone and the only one that was found before.
  - The copy is written in ngspice's dialect unless its text needs another (`ModelStatement::needs_dialect`), as an
    inline model of another dialect sets the mode for the whole deck.
  - The names are not checked against a list: ngspice knows them, and warns
    ([`spice_netlist_format.md`](spice_netlist_format.md#5-models-and-subcircuits) section 5).
- **KiCad's `Tolerance` field is not read**: the official libraries' resistors and capacitors
  have none, and in other libraries its format varies (`1%`, `±1 %`, `-20%/+80%`).
- `PartOverrides` and `SpicePartInfo::Elements` are `#[non_exhaustive]`, since features add fields
  to them (the schematic symbols, the tolerances, the ratings), and are made
  with `PartOverrides::new()` and `SpicePartInfo::element(s)`.

### 6.1 In series with a pin (`with_series`)

`SpiceNetlist::with_series` (`src/spice/netlist/series.rs`) puts a resistance or an inductance of the layout between a
pin and its net.

- **It is a method of `SpiceNetlist`, as `with_changed`.** The netlists with and without it, or with other values, come
  from one conversion, and it chains with `with_changed`. Two others were considered:
  - An option of the conversion (`SpiceOptions`) would need a conversion for each value, and nodes that are no net
    through all of `to_spice_with`, which refers to the nets by their index. It would be better at reporting several
    mistakes at once, with their places in the code; it can be added on top of the method.
  - A method of `CircuitBuilder`, as `sim_alias`, does not reach the parts inside the circuit under test without a
    change of its code.
- **The net keeps its name and node; the pin gets a new one.** Probes, initial conditions and the other parts stay as
  they were. The stress check and the power budget read the nodes of the element, so they take the voltages at the
  part without knowing of it.
- **A pin is given by `PartPinRef`, not by a net**: a net does not tell which of its pins is meant. The node of a pin
  tells it, also through a `ProbePoint`: `Component::circuit_nodes` has the points that stand for its pins.
- **The new nodes have no `.` in their names** (`C1_1_pin`): `X1.1` is the name ngspice gives to the node `1` inside
  the subcircuit of `X1`.
- **What would have no effect is an error**, as the result would be that of the ideal circuit without a word: above all
  a pin on a port named `GND`, also of a subcircuit inside the model. `to_spice` accepts such a port if the pin is on
  the ground, which it no longer is with something in series.
- **The power of the added resistances is a line of its own** in the `PowerReport`. In no line, it would be "not
  accounted for" and a warning; in the part, it would not be the dissipation of the part.
- The first version is only a resistance and an inductance at one pin, without tolerances. Capacitances, several pins
  behind one element and lists of values wait for a use.

### 6.2 Values that move together (`with_matching`)

`SpiceNetlist::with_matching` (`src/spice/netlist/matching.rs`) makes the values of a resistor network or of two devices
in one package move together, except for a small deviation of each.

- **`Variation` stays the final adjustment of each value.** `Samples` varies a list of variables
  (`SpiceNetlist::variables`): what the values of each matching have in common, and each value alone. A variable changes
  the adjustments made so far, so corners, worst corners and draws need no other rule, and a sample runs, prints and is
  given by hand as before. Without a matching, the variables are the tolerances, and the draws are the same.
- **The parts keep the tolerance of the datasheet, and the matching is given on top.** The other form, parts with the
  small tolerance and a set with the large one in common, makes the same samples. But if the set is
  forgotten, the large one is gone without a word, and results that depend on the absolute values look too good.
  Forgetting the matching leaves independent values, which is the strict side.
- **The matching is the deviation of one value**, not of a ratio: it is what one variable is, for any number of values.
  The guide says to halve the number of a datasheet.
- **It is a method of `SpiceNetlist`**, as `with_series` and for the same reasons: it reaches the parts inside the
  circuit under test, which are given as types where possible. A method of `CircuitBuilder` would let the author of a
  subcircuit say it once for every instance; it can be added on top of this one.
- **A matching has no name.** Its draws come from its first value in the order of the instance paths, which no
  other matching has, so the order of the values given and other matchings do not change them. In a
  `Sensitivity`, `instance` and `parameter` are those of the first value, and `in_common` has all.
- **`retain_tolerances` leaves the matchings as they are**: values that are left keep what they had in common, also if
  only one is left, with the same draws.
- **An array of several elements with one tolerance is not reported**, although its ratios are then exact: nothing
  tells it from a potentiometer or a part modeled by several elements, whose values do move together.

## 7. Corners and Monte Carlo (`Samples`)

- **The runner takes a closure from a deck to a result**, rather than a list of analyses and
  measurements: what a test checks (a gain, a cutoff, a delay, a value from several analyses)
  is open, and the closure is the code the test would write for one deck. The closure gets the
  varied deck, so a sample runs the same alone (`Sample::deck`) and in the runner.
- **The samples run on scoped threads** taking the next index from a counter, and the results
  are sorted by index: the order does not depend on the threads. The CLI runs a process per deck,
  so threads are enough for parallel runs; the shared library is one instance per process and
  serializes its runs.
- **The first failing sample by index is reported**, and no new sample starts after a failure:
  a test that fails wants the reason soon, and the lowest index gives the same report however the
  threads ran (among the samples run). A panic is caught on its thread and raised again in the
  caller with the sample, since the message of a panic on a scoped thread would not say which
  sample it was.
- **`run_cases` is the same runner without samples** (`run_indexed` in `src/spice/cases.rs`): threads, order,
  failures and panics are the same. A case needs `Debug`, since a failure must tell which case it
  was, and a tuple with a `&str` gives a name without another function. `run_cases_named` is for those that cannot
  have it (closures, parts); a tuple with a name does not help them, as all its fields need `Debug`. It returns a plain
  `Vec`: the cases have no common structure to compare by.
- **The number of ngspice processes is limited in `Ngspice::run`** (`src/spice/run_limit.rs`), not in the
  runners: `cargo test` runs tests in parallel, each of which may run samples, so a limit for each
  runner would multiply, and threads made by a test would have none. A slot is held only while
  the process runs, never while a closure runs, so nested runners cannot wait for themselves.
  A `CUPRITE_WIRE_MAX_RUNS` that is not a number from 1 is an error, as a default used silently
  would hide the mistake. The shared library runs one deck at a time anyway.
- **A mistake in making the samples panics** (no tolerances, too many corners, no temperatures),
  as `vary` does for an unknown value (section 6): they are mistakes in the test. The factors are
  checked against the netlist before any thread starts.
- **Monte Carlo draws come from a generator of our own** (SplitMix64, Box–Muller, rejection to
  cut the normal distribution at the ends), not from `rand`: the samples are not guaranteed
  between versions, so the generator only needs to be good enough and stable within a version,
  and it adds no dependency. Each value of each draw has its own generator, seeded by FNV-1a over
  the seed, the draw number, the instance path and the parameter (lower case): adding a part
  does not change the other draws, and no platform-dependent hash is involved.
- **Corners are 2ⁿ, capped at 1024** (10 tolerances, a few minutes with the CLI); past that,
  the worst corners and Monte Carlo scale linearly.
- **The worst corners are made from results** (`SampleResults::worst_corners`): the result type stays
  open, one run of the samples with one value changed serves every metric and the list of
  sensitivities, and the corners are `Samples` like the others (chained, run in parallel, described in
  a failure).
  `Samples::run_with_worst_corners` only puts the steps together (run, the worst corners of each metric,
  run, chain the results) and keeps these properties. It takes the metrics without names and units and
  gives plain `SampleResults`, because `limits` has the names, the units and the table already. The
  samples are checked before the first run, which may take minutes. Each temperature has its own
  corners, as the direction of a value may depend on it.
- **Values that are not monotonic are combined in the worst corners.** When both ends of a value move
  the metric the same way, which end is the worst depends on the others: with the metric
  `|V - target|` of a divider, the end of each resistor that moves the metric more is the lower one,
  and both at the lower end leave V as it is. Every combination of the ends of such values is taken;
  the value is nominal in the opposite corner, the best of the three points known. Values below
  1/1000 of the largest span, or a millionth of the nominal metric, are not combined, because
  numerical errors alone make them look like this, and each would double the samples.
  `Sensitivity` keeps this decision (`is_negligible`), so that its `Display` does not call a value
  `(not monotonic)` that the corners treat as without effect. `reltol` is no threshold for this: it
  is the tolerance of the iterations, not the error of a measured value, and its default of 1e-3
  would drop small effects that are real. More than
  `MAX_CORNERS` corners in one direction panic, as in `Samples::corners`: leaving some
  out would pass a circuit that fails.
- **The other values are taken at both ends with the combined ones**, all of them together. Their
  worst ends are known on the nominal side only: for `|R1 + R2 + R3 - 3.03k|` with 1k each, R1 and R2
  -20/+80 % and R3 ±5 %, R3 is the worst at its low end on its own, but at its high end once R1 and
  R2 are at +80 %. One doubling is enough for a distance from a target, as all the effects reverse
  at the same point. Without combined values it is not needed: the corner of the opposite direction
  has every value at its other end.
- **Whether a sample is nominal or has one value changed is recorded when it is made**, not
  inferred from its variation: the end of a one-sided tolerance is nominal, and a variation given
  by the caller may have one value for another reason. A temperature with only one of the two kinds
  is a panic, as its corners would be missing without a word.
- **Tolerances are selected on the netlist** (`SpiceNetlist::retain_tolerances`), so that every way
  of making samples takes the selection without another constructor. `naming::is_within` compares
  paths by whole names, because `starts_with("/amp")` also takes `/amplifier`, and panics for a
  path without its first `/`, which would match nothing.
- **Statistics are small and plain**: min, max, mean, the standard deviation with n - 1 and
  quantiles linear between the sorted values. Histograms are left to the test.
- **The limits of several metrics are checked together** (`SampleResults::limits`). If yield
  were left to the test as well, a test of several metrics would be a row of `assert!`, which hides
  the metrics after the first failure, and the margins when it passes: a circuit whose random
  samples are often close to a limit would look like any other. The report has the form of
  `StressReport`, but lists every metric, as its purpose is to see the margins.
- **The number of draws within the limits does not decide whether the check passes.** A limit is
  for every sample; accepting a part of them would need the number of draws to support it, and
  nothing has asked for it yet. Only Monte Carlo samples are counted, as corners have no
  probability, and the samples of a draw at several temperatures are one circuit, recognized by the
  seed, the number of the draw and its variation: chained samples may have the same seed for other
  tolerances.
- **The limits are methods of a builder that has the results**, not values in a list
  (`check(&[Limit::at_least(...)])`): the compiler does not infer the type of the closures in such a
  list, so each would need its argument type written out. The metrics of
  `run_with_worst_corners` can be a list, as they are all `&dyn Fn(&T) -> f64` in the signature.
- **Results of two runs are joined with `SampleResults::chain`**, for samples that are chosen from the
  results of others. Samples known beforehand are chained before the run instead, and the closure may run
  several analyses.

## 8. Ratings and the stress check (`spice::stress`)

- **Ratings are given like tolerances** (section 6): stored in `SpicePartInfo::Elements`, given
  by a type (`SpicePartInfo::with_ratings`, the `ratings` option of the macros) and replaced per
  quantity by an instance (`PartExt::with_ratings`). The stress check is the only user, and it
  needs the elements of the part to know what to measure, so they travel with the SPICE
  description. The macro option takes numbers only (no expression), like the other options.
- **`with_spice` keeps the ratings of the part**, although they are stored in the description it replaces: they
  are limits of the real part, and losing them took the part out of the check without a message. Those that
  the new elements do not have are left out with a warning (`RatingsNotMeasured`) rather than being the
  error `InvalidRating`, since the user gave the elements and not the ratings; a rating given to the instance
  (`with_ratings`) is still an error. The warning has no switch of its own: the elements as lines
  (`with_behavioral`) are an `X` element, which can be measured.
- **The voltage of a part counts the pins that its model leaves out** (`SimulatedPart::unmodeled_nodes`): a model
  without the supply pins passed a part of 5.5 V on 12 V, without the warning `UnusedPinsConnected`, which leaves out
  `power_in` pins. `with_ignored_pins` says that the simulation does not need a pin, not that it stands any voltage.
- **The parts of `basic` have typical ratings**: a check that knows
  nothing passes everything, and most designs start with such generic parts. The values are those
  of common parts in the package, from their datasheets: thick-film 0603 resistors (Yageo RC0603,
  Panasonic ERJ-3G: 0.1 W, 75 V), 0603 MLCCs (6.3 V to 50 V; 25 V in between), 0603 chip
  inductors of some µH (Murata LQM18, TDK MLZ1608: 0.1 A to 0.5 A; 0.2 A), the 1N4148W in
  SOD-123 (75 V reverse, 150 mA average, 400 mW), 0603 chip LEDs (5 V reverse, 20 mA), the LMV321
  (5.5 V supply) and the LM358 (32 V supply). The docs say they are typical, to be replaced by
  the ratings of the real part.
- **The quantities are compared in Rust**, from vectors recorded by `wrdata`, not by ngspice's
  safe operating area check (`.options warn=1` with model parameters such as `bv_max`, `id_max`,
  `pd_max`): that check exists for some device models only, reports by warnings on the output
  to be parsed, and has no window, derating or average. The report then has the trace of each
  part, like the errors of the netlist.
- **The voltage of a part is the highest node voltage of its elements minus the lowest**, at
  each point, rather than a voltage between named pins: it is the voltage between the pins of a
  two-pin part, and bounds every pin-to-pin voltage of a part with more, which needs no
  knowledge of which pins are supplies. It is computed from the node voltages, so it works for
  subcircuit models too. A polarity (the reverse voltage of an electrolytic capacitor) is not
  checked.
- **Power and current come from device parameters** (`@r1[p]`, `@r1[i]`, `@d1[id]`), which
  ngspice records only when they are saved before the analysis, and otherwise writes as a
  constant without a warning
  ([`spice_netlist_format.md`](spice_netlist_format.md#67-elements-and-device-parameters)
  section 6.7). A probe therefore carries whether it must be saved, and an analysis with such probes
  writes `save all ...` before its command; `all` keeps the node voltages and currents the other
  probes read. The power of a diode is its current times its voltage, as `@d1[p]` is `inf` in
  ngspice 44.2. A rating of an element that has neither these nor terminals to measure is reported
  by `to_spice` rather than skipped by the check.
- **Transistors, switches and subcircuits are measured at their terminals**, by a 0 V source in
  series with each pin. A subcircuit has no parameters, and `@m1[p]` of a `VDMOS` is several times
  too high while it switches (the same section 6.7), which is when its losses matter. Diodes keep
  their parameter, which agrees with the terminals, so that the netlists of the parts of `basic`
  have no sources.
  - The sources are written only for a part with a power or a current rating: other netlists do not
    change, and the rating is given where the netlist is made, before any check.
  - They are no elements of the netlist (`SpiceLine::terminals`), so they are not found by
    `SpiceDeck::current("/q1")`, not listed in its errors, and have no part.
  - There is one for each pin, not for each node: the source and the bulk of a MOSFET on the same
    pin share it, as the current of the pin is their sum.
  - A `.ic` is repeated for the nodes behind the sources, including one given as a directive: with
    `uic` the simulation would differ otherwise, without a message.
- **Power is compared on average over the window, voltage and current at their peaks**: a
  resistor's power rating is for a continuous load, while a voltage over the rating breaks a part
  at once. The peak power is in the report for parts rated for pulses. Over a DC sweep the power
  is compared at its peak: its scale is not time, and the circuit can stay at any point of it.
  `SweepResult` therefore knows which analysis it is from.
- **The RMS current is a quantity of its own** (`Quantity::RmsCurrent`), not an option of the
  current: an inductor has both a saturation current (peak) and a heating current (RMS). It is the
  largest RMS of the elements, not the RMS of the largest magnitude at each point, which would be
  higher for a resistor array than for any of its resistors; and it is computed from the signed
  current, as the magnitude is not linear between two points of different signs. The parts of
  `basic` have no RMS rating: a resistor is limited by its power, the ripple current of an MLCC
  depends on its value and frequency, and the one rated current of a chip inductor is compared at
  the peak, on the safe side. `Quantity::ALL` is a slice, so that a new quantity does not change
  its type.
- **`StressCheck::for_parts` selects when the check is made**, not in the report, so that the
  vectors of the other parts are not recorded. What is left out is counted in the report, for the
  same reason as the parts without ratings are listed, but not by name: the test chose them.
- **`StressCheck::for_quantities` leaves out quantities for the same reasons**, with the number of
  ratings left out in the report. The check does not decide by itself that a window is a single event
  (an inrush, a turn-off), whose RMS current and average power say nothing about a continuous rating:
  only the test knows what its window covers. An accepted excess is the two selections with a
  `derating` above 1, not a list of exceptions, so that it still has a limit.
- **A jump at the start of a `uic` analysis is noted, not passed**: initial values that do not fit together (an
  inductor without a current behind a current source) give points far over the ratings, while a real inrush at time 0
  looks the same, so only the test can leave them out (`window`). The note is given if the points over
  the limit are the first ones, at most 10, and at most 1 % of the recorded time: ngspice starts with a small fraction
  of the time step and at most doubles it, so a jump that decays in nanoseconds has several points (5 above 75 V for
  10 µH and 1 A into 400 Ω with a step of 1 µs). Averages and RMS values have none, as they hardly show such a jump.
- **The check gives probes and reads a result** instead of running the deck itself: it is used
  with any runner (`Ngspice`, `SharedNgspice`, in the closure of `Samples::run`), with the
  analyses and probes of the test in the same run, and the report of a window or an operating
  point comes from the same code.
- **Parts without ratings are listed**, not silently passed, and do not fail the check: a test
  bench's sources and ideal parts have none, and a check that failed on them would be switched
  off.
- **The stress report is separate from ERC**: ERC is decided by the netlist alone, while stress
  depends on a simulation and its stimuli.

### 8.1 Power budget

`PowerBudget` (`src/spice/power.rs`, [`verification.md`](../verification.md#9-power-budget) section 9) shares the
measurement of the power with the stress check (`src/spice/element_power.rs`).

- **A type of its own, not a part of `StressCheck`**: that compares rated parts with limits, this divides the power
  among all the parts.
- **`measure_power` is an option of the conversion**, as the sources at the terminals have to be in the netlist. They
  are not there by default: they would change every netlist and slow the simulation. Forgetting it is an error
  only if a part needs it.
- **Every part is measured, the capacitors and sources too.** The powers of all the elements of a circuit add up to 0 at
  every point, so the rest is the power of the elements that cannot be measured, not a guess. The energy stored in
  `C` and `L` elements is kept apart from the dissipation, as the two mean different mistakes of the test.
- **What supplies is found by the sign of the average**, not by the kind of part: a source can be a load, and a model
  without a supply current delivers power. The latter is the warning `Delivers`, as it makes the current
  of the battery too low without a trace in the balance.
- **`charge_by_mode` cannot tell a wrong current for certain.** It compares the charge of each mode with that of the
  mode's own current, a lower bound at the supply pin. It is a warning and not an error, since a supply that is off or a
  mode of a few transitions is below it too.

## 9. Netlist snapshots (`netlist::snapshot`)

- **A text of our own, not the KiCad `.net`**: the `.net` has UUIDs, codes and references that
  change with unrelated edits (adding a part shifts the references and the codes of the nets
  after it), and one S-expression per net puts all its pins on one line. The snapshot keys
  components by instance path, which only the instance itself changes, writes one pin per
  line, and sorts everything in natural order, so `git diff` shows the change of the circuit
  and nothing else. Reading it back needs no `.net` parser.
- **Pins are listed under nets, properties under components**: a renamed net is one line of the
  diff instead of a line for each of its pins, and a moved pin is a line out of one block and
  into another. The reference is on the component line only.
- **The comparison is semantic**: `assert_matches` parses the file and compares the content, so
  a checkout with `\r\n` line ends (Git on Windows) or a hand-formatted file still matches, and
  the failure message is the `NetlistDiff`, not a text diff. It fails only if that difference is
  not empty, so the order of the properties, which `NetlistDiff` does not compare, never fails a
  test without a reason in the message. A duplicate field would be missed the same way, and the
  file could not be read back, so it panics before the comparison.
- **Nets are matched by pins, then by name, then by shared pins**: an unnamed net's name follows
  a reference (`Net-(R1-Pad2)`), so the name is not an identity; the same pins under another name
  is a rename whatever caused it. A net whose pins changed keeps its match by name, and the
  mutual best overlap of the rest catches an unnamed net that gained a pin and so changed its
  name. The moved pins are computed against the matches, so a rename does not list its pins.
- **Changes of references alone are listed last** (`Display` of `NetlistDiff`): one added part
  shifts the references of all those after it, and these lines hid the changed values. The fields of
  `NetlistDiff` still have them among the others, and `renumbered` picks them. A net goes with
  them if both its names are automatic: such a name is made from the pins of the net, and a
  change of the pins is listed as such.
- **Only what the KiCad netlist describes**: the snapshot is for reviewing the board. The `Sim.*`
  fields are left out because `kicad_part!` writes an absolute `Sim.Library` path, which would
  differ on every machine; simulation models, tolerances and ratings are checked by the
  simulation tests instead.
- **The update is opt-in by an environment variable**, like `UPDATE_GOLDEN` of the repository's
  own goldens, and a missing file fails rather than being written: CI would otherwise pass a test
  whose snapshot was never committed. No dependency (insta) is added for it.

## 10. Result types with public fields

The results of the verification modules are read through public fields, and those that may gain
a field are `#[non_exhaustive]` (`Band`, `PhaseMargin`, `GainMargin`, `ModulusMargin`, `Pair`,
`StressItem`, `LimitItem`, `NetlistDiff` and its items, ...): a new measurement detail is then not a
breaking change. The variant `SimulationError::Ngspice` is `#[non_exhaustive]` too, as only the
library makes one. The value pairs that are complete by definition stay exhaustive, so that they can
be destructured and compared with a literal: `Extremum { at, value }`, `Gain { db, phase }`,
`Threshold { level, edge }` and `Draws { passed, total }`. Users do not construct results; inputs are
made by constructors and builders (`Ratings::new()`, `Tolerance::percent`, `PartOverrides::new()`).

The same question for the other public types:

- `#[non_exhaustive]`: types the library makes and users read, enums likely to gain a variant
  (`Waveform`, `ModelSource`, `SpicePartInfo`, `ErcPin`), and types that have a constructor
  (`SpiceElement`, `IndependentSource`, `InputCharacteristics`, `OutputCharacteristics`, `Ngspice`,
  `SharedNgspice`).
- Exhaustive: types that users or the macros write as literals (`KicadPartInfo`, `PartFlags`,
  `KicadPinInfo`, `Pull`), and enums that are complete (`Severity`, `Level`, `SourceKind`, `NetLabel`,
  `Adjustment`). `PinType` is KiCad's fixed set, and a `match` on it should name every type. Types with
  private fields do not need the attribute.

**A report does not end with a newline, a file does**: the `Display` of what is read in a terminal or
in the message of a panic (`NetlistDiff`, `ErcReport`, `CloseValue`, ...) is for `println!`, that of a
file format (`NetlistSnapshot`, `KicadBom`, `SpiceNetlist`, ...) has the newline of its last line.

## 11. Parts with several units

A multi-unit symbol (a quad comparator, a quad gate) is one part with all its units: one
component, one reference, one model. The units are a view of its pins, not parts of their own.

- **`PartNodes`, not `HashMap<String, Node>`**: `instantiate_part` could return a map, but it has no
  place for the units. `PartNodes` keeps the pins in the order of `Part::pin_ids`, indexes them by
  `&str` and `&String` (so that a `String` key works without `.as_str()`), names the part's pin IDs when
  an unknown one panics, and gives `unit(n)`.
- **The units are fields too** (`u.unit2.out`, section 14), with one struct for the units that have the same
  roles, so that they can be in an array. `place_unit` returns a `UnitNodes`: the number of the unit is
  a value, usually a field of the generator, and cannot choose a type.
- **Roles by position, not by pin name**: in the KiCad 10 libraries the pins of a gate often have
  no name (the outputs of `Comparator:LM339`, every pin of `74xx:74LS00`), so names cannot tell
  which pin of unit 2 is the output. The units of one kind are drawn alike, so a pin at the same
  position plays the same role. A unit takes the roles of an earlier unit only when *all* its pins
  are at positions of that unit's pins (a subset): among the 1342 multi-unit symbols of KiCad 10,
  many units overlap another in part only (the power unit of `74xx:74LS123`, whose GND is where
  unit 1 has Clr; the two kinds of units of `SSM2120`), and `ADA4084-4xCP` has no-connect pins in
  unit 1 only. Any other unit has roles of its own, its pin IDs unless `unit_pins` names them.
- **The power unit has roles too**: with KiCad information, the unit of each pin in
  `Part::unit_pins` must be its `KicadPinInfo::unit` (`UnitPinMismatch`), so the pins of a
  separate power unit are in that unit, not common to all. Only unit 0 pins are common.
- **Roles belong to the part type** (`Part::unit_pins`, generated by `kicad_part!`), not to
  `PartExt` (section 1): they describe the pins, like the pin IDs. `UnitPins` holds only role ->
  pin ID; the unit names are in `KicadPartInfo::units` already.
- **Placing units in subcircuits** (`shared_part` / `place_unit`): KiCad users place each unit on
  the sheet of the channel that uses it, and the circuit should read the same way. The part stays
  in the circuit that made it (its reference and UUID do not depend on where the units go). A
  placement makes new nodes in the placing builder and records which pins of the part they stand
  for; the end of `expand` of the owning builder joins them to the part's nodes. A `SharedPart`
  cannot leave the `construct_subcircuit` that made it except into subcircuits inside it, so the
  placements to join are all in that subtree, siblings included; one left at the top of `build`
  is `ForeignSharedPart`. `SharedPartId` is unique in the program, not per builder, because a
  builder's id does not tell the instances of one subcircuit apart.
- **A subcircuit with units of an outer part, checked alone**: users run `check_subcircuit` on
  each channel, and a quad comparator shared by the channels must not stop that. The part, not
  virtual pins, stands in the subcircuit (`ExpandedCircuit::stand_in_foreign_parts`, only in
  `check_subcircuit`; `build` still reports `ForeignSharedPart`): virtual pins on the unit's pins
  would check less than the board does, since a dangling one is `VirtualPinDangling` (a warning)
  where an unconnected part pin is `PinNotConnected`, and a no-connect mark on it would be
  dangling. The `SharedPart` carries the part and its pin nodes for this. The units placed
  elsewhere are left out like unplaced units but not reported. A pin common to every unit that no
  placement connects is left out too: the board connects it, often through another placement,
  and reporting it on every channel would only push users to add ports for it. One the
  subcircuit connects is checked.
- **Units that are not placed** follow KiCad 10 (checked with kicad-cli on schematics with some
  units of `LM339` and `4011` not placed): their pins exist nowhere, so they are not reported as
  not connected and are not in the KiCad netlist's nets, and ERC reports the part once per rule
  instead (`missing_unit`, `missing_power_pin`, `missing_input_pin`, `missing_bidi_pin`; the pins
  of a unit include the common pins, as `GetGraphicalPins(unit)` does). The SPICE netlist keeps
  them, since the model has every pin, and `to_spice` warns when one is alone on its net
  (`UnplacedUnitPinsFloating`): floating inputs make ngspice fail ("singular matrix"), and a
  SPICE test bench is often not checked by ERC. The check is connectivity, not pin types: a part
  from `spice_part!` has no types, and a floating input of any type stops ngspice. These violations
  are per part, so `erc_allow` (per net) and `erc_allow_pin` do not apply; `ErcSettings` sets their
  severity. KiCad's rules about units of one symbol that differ (`different_unit_net`,
  `different_unit_footprint`, ...) cannot occur with one part and are not implemented.
- **Units and SPICE models are independent**: a part simulated with one model per unit uses
  `sim: [...]` with suffixes as before; the units do not choose the model.

## 12. Errors, warnings and what is not checked

The policy is in `CONTRIBUTING.md` ("Report mistakes, do not just document them"). This section
records how it was applied where a mistake would otherwise change the result without a message, and which
checks were considered and left out.

- **An error only for what never has the intended effect**: an unknown subcircuit parameter
  (`UnknownSpiceParam`), a tolerance on a value that a factor does not change
  (`InvalidTolerance`, section 6), `ngbehavior` and `ramptime` in `SimOptions`, `LIMIT` with an explicit wrong
  `dialect`. What may be intentional is a warning (section 1).
- **Warnings are values of the result they are about**, and are logged as well:
  `Netlist::warnings`, `SpiceNetlist::warnings`, `Simulation::warnings`, `KicadBom::warnings`,
  `IbisBuffer::notes`. A test can assert that there are none, and a program without a logger can
  still read them. Three are only logged: an `Ac` analysis that is 0 everywhere; a `.spiceinit`
  that `SharedNgspice` may read, which is about the process and not about a result; and
  `Sim.Params` of an IBIS symbol that choose the corner of each parameter, as the constructor of
  the part returns no result to carry a warning.
- **The warnings of the models of a co-simulation are in the same list as those of ngspice**
  (`DeviceIo::warn`), so that a test that asserts that there are none finds both. The session adds the
  device and the time, after it has compared the message with those before: a model called at every
  point gives one warning, not thousands. A message with a changing value in it defeats this, so the
  number kept for a device is limited (20), which also bounds the memory of an endless run in a
  browser. They are strings and not a type with a severity, as the text is the model's. They are
  logged at once and not at the end, as a panic leaves no result. An error of the session
  (`SimulationError::Cosimulation`) has them in its reason, as a run that stops at its limit often does
  so because of what they say; an error of ngspice does not.
- **Switches in a small-signal analysis are a warning of the run** (`Simulation::warnings`), not of
  `to_spice`, which does not know the analyses. Whether there is a switch is read from ngspice's own
  listing of the expanded circuit rather than from the models: a library has definitions the circuit
  does not use, and a PSpice `VSWITCH` is right. Whether the switch is closed is not checked, so the
  warning also comes where open is right, and says only what ngspice does.
- **The warnings of ngspice are passed on as they are** and never fail a run: their texts differ
  between versions, and gmin stepping that succeeds is normal for some circuits.
- **Failing on a warning is a choice of the test** (`deny_warnings` of `Simulation`, `BenchResult`, `Netlist`,
  `SpiceNetlist` and `KicadBom`), for the reason above. It is a method of the result and not an option of the
  run, so that it also fits a co-simulation and a retry, and takes the value, so that the result cannot be used
  without the check. It has no list of allowed warnings: a part of a text that changes between versions is
  better compared in the test, with the reason next to it. For a run it is a kind of `SimulationError`
  (not of convergence, so it is not retried); for the conversions it is a type of its own,
  `DeniedWarnings`, as `CircuitErrors` has at least one error.
- **Only `Netlist::deny_warnings` takes options** (`DenyOptions`): two of its warnings are ERC rules too, and it would
  otherwise fail for what the circuit declares as intended with `erc_allow`. `to_netlist` still gives the allowed
  ones, so that they can be reviewed, and so that ERC knows which allowances are used. The other warnings are
  accepted by a function of their kind and not by more marks: those about references have no net to
  mark, and as ERC rules they would fail boards that pass now. Unlike the texts of ngspice, the kinds are typed.
  An `accept` that accepts nothing is an error by default, unlike an unused `erc_allow`: it belongs to the test
  of one circuit, not to a subcircuit used in several places.
- **Leaving out the parts without a model is an option of the test bench**
  (`SpiceOptions::exclude_unsupported`), as the parts cannot know which of them a test needs. It is
  not a warning, since the test asked for it, but `SpiceNetlist::excluded` lists the parts for the test
  to compare. Only `Part::spice() == None` is covered: a wrong model or a missing library
  is a mistake, or a part that the user meant to simulate.
- **The locations of the nodes in ngspice's messages are values beside them** (`Simulation::warning_nodes`,
  `nodes` of `SimulationError::Ngspice`), not added to the texts, which tests compare. They include the parts
  that are not simulated: a net often floats because one of these would have driven it.
- **A BOM warns about part fields only** (`BomWarning::HiddenField`). The fields are where a
  manufacturer's part number is, and a user who adds one to some instances easily forgets the
  column. The value and the footprint are columns by default, so leaving them out is a choice;
  symbols, datasheets and descriptions often differ between interchangeable parts. `Sim.*` fields
  are about the simulation. There is no way to only silence the warning: showing the field or
  grouping by it is what makes the BOM complete.

Not checked:

- **The defaults of a `VDMOS` model**
  ([`doc/spice_part_macro.md`](../spice_part_macro.md#2-mapping-pins-to-ports) section 2): omitted
  capacitances can be detected in the macros, but a procedural macro has no stable way to give a
  warning, and an error would reject models that are fine for a DC analysis.
- **Automatic instance names**, whose UUIDs change when the circuit is edited
  ([`doc/circuits.md`](../circuits.md#4-instance-names) section 4): nearly every circuit has them,
  so a warning would always be there.
- **The footprints of hand-written parts and of `with_footprint`**: checking them needs the footprint
  libraries, which the library does not read at run time. `cargo cuprite check-footprints` checks them
  in the netlist ([section 18](#18-footprint-libraries-and-the-checks-of-cargo-cuprite)).
- **A missing DC path to ground in general**, before the simulation: the paths inside a model are not known from
  the netlist. ERC finds only a net that connects nothing but capacitors (`NoDcPath`,
  [section 15](#15-erc)); ngspice's own warning reports the others (`Simulation::warnings`).
- **Convergence to a wrong operating point, corners that miss the worst case, and where a loop is
  broken for its gain**: nothing in the result tells them from a correct one.
- **The distortion of a circuit of linear models** (`Signal::thd`,
  [`doc/verification.md`](../verification.md#12-the-measurements) section 1.2): the signal alone does
  not tell a model without distortion from a circuit with little of it, and a limit below which it
  would be suspicious would reject correct circuits.
- **An `erc_allow` or `erc_allow_pin` that excluded nothing**: a subcircuit may need it only when checked
  alone, or only on the board ([`doc/erc.md`](../erc.md#4-marks) section 4).
  `ErcReport::unused_allowances` lists them without making them violations. `assert_allowances_used` is
  apart from `assert_clean`, so that only the test of a whole board asks for it.

### 12.1 Retries for convergence

- **Retries for convergence never hide what they did** (`Simulator::run_retrying`): the options that
  made the run converge are a value of the result (`Simulation::retry_options`) and are logged. There
  are no default options, which would lower the accuracy without the user choosing it. A failure other
  than convergence is returned at once, even from a retry: more options do not correct a mistake
  in the deck. Without a success, the error is that of the deck as the user wrote it.
- **What else to retry is the user's choice** (`SpiceDeck::run_retrying_if`). Retrying on any warning is not
  offered as a setting: options can remove a warning and leave the mistake it is about, as `rshunt`
  does for a net without a DC path, and the texts of the warnings differ between versions of ngspice. If no
  result is accepted, it is that of the deck as it is, also a success: the user's own check of the
  warnings then fails as it would without retries.
- **The retries of a co-simulation take a closure that runs the deck** (`SpiceDeck::run_retrying_by`),
  because the state of the models cannot be taken back and each attempt needs new ones. A closure
  that only returns the `DeviceModels` would not do: they borrow the models, which the closure would
  own. Running in the closure also gives one place to take the results out of the models, and works
  for any other way of running a deck. That the models are made inside is not checked: the library
  sees only the deck and the result.

## 13. Circuits of several boards

- **A board is a subcircuit with a mark on the instance** (`instantiate_board`), not a trait or a
  property of the generator: the same generator can then be a board in one product and a part of a
  larger board in another. There is no `System` type around the boards, which would need the ERC,
  simulation and probe APIs of a circuit a second time.
- **`circuit::Board` has the name of `cuprite_wire_embedded_hal::Board`.** Both are what their users call
  a board, and the type names are seldom written together.
- **Global labels stop at the board.** If they connected across the whole circuit, two boards
  with a `GND` label each would stay connected without a ground wire: ERC would not report the
  missing wire, and a resistor for the wire would be shorted. `NodeLabel::board` records the board, and
  `BuiltCircuit::connected_nodes` joins global labels of the same board only.
- **The name is `supply:GND`**, not `/supply/GND`, which is the name of a local label `GND` at the
  top of the board. ngspice 44.2 reads `:` in node names like a letter, unquoted (element lines, B
  sources including `a ? b : c`, `noise`) and quoted (`v("supply:GND")`); the test
  `ground_wire_between_boards` covers the typed analyses.
- **The `GND` of a board is not the SPICE ground.** Making every one `0` would short the boards
  again; which net is the reference is a choice of the test bench.
- **`MultipleNetNames` compares the names within a board**: a wire between boards always joins a
  name of each, and they are different names even for the same signal. The names of different boards
  are compared by the ERC rule `BoardNetNamesDiffer` instead, without their paths. It looks at the
  net, not at connectors or cables, so it works for any way of connecting boards. It is a warning,
  since some wires join different names on purpose (`TX` to `RX`), and silent about a board without
  a name for the net, since most of those would be correct.
- **`allow_board_names` needs one listed name of each board, not all of them.** The message has one name for the
  boards that share one, and a board may have more, from its subcircuits: a list copied from the message has
  to be enough. The rule itself also takes any name in common.
- **`BoardPortNotConnected` needs the nets of the board alone**: a wire between two interface nodes
  of one board is a connection, but two nodes connected on the board are not, and the whole
  circuit has one net in both cases. `InterfacePort::board_net` records the difference when the
  board is merged. It is `None` for a net without pins on the board: a wire to it ends at the
  interface, which is the mistake the rule looks for.
- **`BoardPortNotConnected` names pins of parts, not pin numbers of the interface.** The names of an
  array are indices from 0, next to the numbers from 1 of `connect_pins`. Writing them from 1 would not
  help: a board with two connectors has one array for both, and `connect_pins` is given slices of it.
  `J1.8` is right in each case. The connectors come first, as a ground has many other pins and the
  message shows only a few. It lists them by part, with a limit on the parts and on the pins of each,
  so that one connector with many ground pins does not hide the others. It does not guess which
  connector the missing wire belongs to: the net does not tell.
- **Virtual pins on one net conflict with each other** like any pins. Leaving them out would allow
  `PowerOut` on every ground pin of a header in `check_subcircuit`, but the same conflict of two ports
  is how a supply shorted to the ground on the board is found, and the types do not tell the two
  apart (`test_check_subcircuit_with_ports_on_one_net`). One port is given the source instead
  ([`doc/erc.md`](../erc.md#5-checking-a-subcircuit) section 5).
- **A `no_connect` outside a board is not taken for one on its net.** It says that nothing is
  connected to the interface, and the net on the board often has several pins (a connector and what
  drives it), which would be `NoConnectConnected`. With several pins, the rest of the net is checked
  as if there were no mark; otherwise the mark would hide an unpowered net on the board.
  `NodeMark::board` tells where a mark was attached.
- **The circuit of a board is the one its generator described**, kept before it is merged into the
  circuit around it (`Board`, in `ExpandedCircuit::merge`): the generators run once, with the
  options of the whole circuit, and the references, net names and UUIDs are those of a circuit that
  is only the board, as pcbnew needs to keep the footprints when boards are added around it.
- **A reference in the whole circuit is `supply/R1`**, with the number on the board: it is the one
  printed on the board, so that a message about the whole circuit points at the part. Reference
  prefixes cannot contain `/`, so it is also unique and is not escaped in `Net-(supply/R1-Pad2)`.
- **The SPICE element of `supply/R1` is `Rsupply:R1`.** ngspice 44.2 simulates `Rsupply/R1`, but reads
  the `/` in `@Rsupply/R1[p]` as a division (`no such device or model name rsupply`) and rejects
  `noise v(out) Vsupply/V1 ...`; `:` works in both. The `#` of automatic names and other
  characters become `_`; if two names become equal, `SpiceElementCollision` reports them. The device
  letter is always prepended, or `R1` on the boards `x` and `Rx` would both be `Rx:R1`.
  The test `elements_on_boards` covers the typed analyses.
- **`to_kicad` on the whole circuit is an error even for a single board**: the result would be a
  valid file with the wrong references and UUIDs. `Netlist::boards` keeps the names for it.
- **Wiring by pin number is two methods, not a cable type** (`connect_pins`, `connect_pin_map`): a
  cable, mating connectors and a backplane are the same connections, and what can go wrong (a
  missing or a wrong wire) is checked on the nets. The numbers are from 1 and positions in a row of
  nodes, since the interface of a board is an array or a struct without pin IDs. A number used twice
  in a table is an error, as it is nearly always a typing mistake and `connect` can write a splice;
  a node at two positions is not, as the ground of a board is often on several pins. A
  different number of nodes is a run-time error even for arrays, so that slices of a larger
  interface can be given to the same method.
- **Interfaces are nested, and connected only as a whole with the same type** (`connect_interface`), so
  that a forgotten or a wrong signal is a compile error. Rejected: connecting two different types by the
  names of their values, with a function that renames them. It cannot tell a signal that is left out on
  purpose from a forgotten one, and `BoardPortNotConnected` reports those of boards only: between
  subcircuits, ERC finds them only by the pins behind them. The signals that two blocks share can be
  a field of the same type instead.
- **The derive of `Interface` takes arrays apart itself**: a trait implementation for `[I; N]` with
  `I: Interface<T>` would overlap the one for `[T; N]`. So `[SpiPorts<T>; 2]` is a field of an interface, but
  no interface by itself; the error of the compiler has a note about it.
- **The names in a nested interface are joined with `.`, also before an index** (`leds.0`), so that
  splitting at `.` gives each step of the path. Messages write `leds[0]`, as in the source.

## 14. Pins and names of parts, and the macros

- **The default pin ID is the pad number**, not the pin name. Names such as `~`, `+` and `-` make no
  usable ID, and several pins often share a name. `pins` renames the ones worth a name.
- **Duplicate pins are separate pins connected inside the part** (several pins of a KiCad 10 symbol
  with one number, [`doc/kicad_part_macro.md`](../kicad_part_macro.md#3-pins-and-pads) section 3). A pin then
  still has one name and one type (`KicadPinInfo`, `Part::extra_pin_types`), and ERC sees the type of
  each. Rejected: taking only the first pin (ERC would not see the types of the others), and a list of
  pins in `KicadPinInfo` (every user of it would have to handle the list for a rare case). The ID of
  the second is `6#2`, because `6_2` may be a real pad number, and the names may be empty or equal.
- **`pads` of `kicad_part!` is applied last** (`move_pads`). The models, units, stacked pins and hidden pins are
  all found by the numbers of the symbol, so that swapped pads cannot mix them up. The pin ID stays the number
  of the symbol too: it is what the other options and the drawing of the symbol show.
- **The macros are function-like** (`kicad_part! { ... }`), not attributes on a struct: the fields of
  the struct depend on the options (`value: param` adds one), which an attribute would need more rules
  for.
- **`kicad_part!` has a `sim` block, rather than `spice_part!` a `kicad` block**, which would have to
  repeat every option of `kicad_part!`.
- **Only a mapping written in the macro has to be complete.** Pins missing from the `Sim.Pins` of a
  symbol are unused, as in KiCad, so that existing symbols work. In a mapping written by hand, a
  forgotten pin is the likeliest mistake, so it is an error unless the pin is in `unused`.
- **`instantiate_part` takes an `impl Part` or a `Box<dyn Part>`**, through `IntoPart`. A `Box` of a
  concrete part type is not accepted: an implementation for `Box<P>` overlaps with the one for every
  `Part`, since another crate may implement `Part` for a `Box` of its own type. So constructors of
  parts return `Self`, not `Box<Self>`.
- **The pins are in the type of the instantiated part** (`Part::Pins`, `src/circuit/nodes.rs`; the policy is in
  [`CONTRIBUTING.md`](../../CONTRIBUTING.md#names-are-types-before-they-are-strings)), mainly so
  that the editor completes them while a circuit is written: string keys give no list, and the constants of
  the part type are on another type than the instance. rust-analyzer completes the fields of a struct made by
  a function-like macro with their documentation, also through `Named(..)` and `.with_value(..).dnp()`
  (checked with rustc 1.100 by asking the language server for the completions after `amp.`).
  - `Pins` has `where Self: Sized`, so that `dyn Part` needs no type for it. A `Box<dyn Part>` gives
    `PartNodes`. The associated type of `IntoPart` carries it through `Named`.
  - The structs `Deref` to `PartNodes`, so that they have its methods and pass for a `&PartNodes`. The
    error for a misspelled field (E0609) suggests the similar one, and does not list the private fields of
    `PartNodes` in another crate. `Index` is implemented directly as well, because `PinNodes` requires it: a
    function generic over a part can index the pins without another bound.
  - `Overridden<N>` has the type of the pins as its parameter, not the part: the part is boxed, as it may
    be a `Box<dyn Part>` already. Its type is thus unknown to a reader of `Component::part`, and it cannot be
    found by a downcast; `Part::overridden` (hidden) gives the part and the overrides instead.
  - A field is the pin ID as it is, so that there is one name to know. Only numbers get a `p`. Other characters
    are not replaced (`IN+` as `in_p`): any rule would be a guess, and `pins` names such a pin.
  - The structs are named `<part>Nodes`, like `PartNodes`. `<part>Pins` was tried and collided with a type
    in the tests of this repository.
- **The parameters of a model are constants with a prefix** (`PARAM_VOS`, `kicad_lib/src/part/params.rs`), of the
  type `&'static str` like those of the pins.
  - Without the prefix, a parameter and a pin of the same name (`vth`) would be one constant. An error would break
    parts for a name their author did not choose, and leaving one out would give the pin where the
    parameter is meant. The prefix also keeps clear of constants users add to the type, and groups the parameters in
    the completion. A pin ID `param_vos` is still an error.
  - Only the parameters of the `.subckt` line, which are what the option `params` takes and what the author of the
    model means to be set. An instance can set those of `.param` lines in the body too, but vendor models have many,
    for their internal values.
  - A library that may be missing is not read even if it is there, so that the code compiles in the same way on both
    machines. The names in `params` are the ones known without it.
  - A parameter that one of several models does not have gets no constant: `with_spice_params` sets it on
    every element, so using it would always be `UnknownSpiceParam`.
  - A type of its own was not made for them: an array given to `with_spice_params` could then not mix constants
    with names.
- **`footprint_pads` lists the pads of a footprint that cannot be in the repository.** Without it, the macro
  would have to read another footprint with the same pads, and `with_footprint` replace its name, which puts
  an unrelated name into the code. A file that is there is compared with the list instead of being an error: the
  author of the part has the file and the CI does not, and the code has to compile on both. A name that is
  misspelled cannot be told from a file that is missing, so the file is not optional without the list.

## 15. ERC

- **The rules are implemented here, not run by KiCad.** `kicad-cli sch erc` reads only a `.kicad_sch`,
  not a netlist, and the Python API of pcbnew has no ERC. Using it would take a writer of schematics
  (embedded symbols, placement, the coordinates of the pin ends, labels) and of `.kicad_pro`, a way
  back from a violation to the line of Rust, and a filter for the violations caused by the generated
  drawing. The rules that depend only on the netlist are small in comparison. They follow the
  behavior of KiCad's source, without code from it (`CONTRIBUTING.md`, "Licenses").
- **A pin without a type is `passive`.** Typing the pins of an `IndependentSource` as `power_out` was
  the alternative, but the `n` pins of several sources are on one ground, where they would conflict
  with each other. A test bench states a supply with `power_flag` or a virtual pin instead.
- **An allowed pin conflict needs both pins, or a supply on the other side** (`erc_allow_pin`). Dropping
  every conflict of an allowed pin would hide the output of another part shorted to the same net where
  the net has no `power_out` pin, as in a subcircuit whose `gnd` port has another type. `power_in` counts as a
  supply, since a grounded `tri_state` output conflicts with the ground pins of every other part. The
  pins with an allowance are reported last, so that the other output is reported once and not once per
  allowed pin.
- **`erc_allow_pin` keeps the allowance on the node, apart from the marks**, which are about the net.
  That of a placed unit moves to the node of the part's pin when the unit is connected to its part.
- **The places where a pin is connected are kept on its node** (`NodeInfo::connections`), and not read from
  the edges of the graph when they are needed. An edge has only its own line, without the subcircuits
  around it, and the edges of internal connections and placed units are not connections the user made. On
  the node, the places get the chain of subcircuits and move from a placed unit to its part as the
  allowances do.
- **The ports of a net are in a note, not in the message**, and `net` of the violation keeps the automatic
  name: tests compare it, and it is the name in the netlist.
- **`NoDcPath` looks at one net at a time.** Finding a group of nets that only capacitors connect to the
  rest needs to know which pins of every part conduct, which the pin types do not tell.
- **Corrected pin types are an option of `kicad_part!`** (`pin_types`), not of `Part::extra_pin_types`: a pin
  has one source of its type, and the macro can compare with the symbol.

## 16. Generated subcircuits and Verilator builds

- **A part that needs nodes of its own is written as a subcircuit** (`DigitalDriver`, `CosimDevice`,
  `DCosim`), because a part has only pins. The definition is in the deck, with a hash of its text in
  its name (`hashed_subcircuit` in `src/spice/subcircuit.rs`): equal definitions are written once, and
  different ones do not collide. A `CosimDevice` has the name of its model instead, by which the model
  is bound and its sources are found.
- **`DigitalLoad` needs no subcircuit.** A pull-up to a voltage is written as its Norton equivalent, a
  resistor and a current source at the pin. This has no inner node, and the deck stays easy to read.
- **`Verilator` repeats the steps of ngspice's `vlnggen` in Rust** instead of calling it. `vlnggen` is
  a script for ngspice that does not tell the ports of the design. Running the steps here lets the pins
  be made from the ports, and the build be cached.
- **The cache checks the files listed in `Vlng__verFiles.dat`**, not in the make dependencies
  `Vlng__ver.d`, which do not escape spaces in paths (Verilator 5.032).
- **The cache is in the user's cache directory**, because the libraries in it are loaded into the
  process: at a predictable place in `/tmp`, another user could put one there first. A place in `target`
  is not known at run time. The owner of the directory is compared with that of `/proc/self`, which
  needs no dependency on `libc` but works on Linux only. The directories above it are not checked.

## 17. Model libraries that may be missing, and `cargo-cuprite`

- **A library that may be missing is read by `to_spice`** (`SpiceElement::from_library`,
  `src/spice/library.rs`), as the rest of a circuit needs nothing from it.
  - The element keeps the port of each node by name, as their order is known only from the file.
    `to_spice` turns it into an ordinary element with a `ModelSource::Include` before everything
    else, so that the tolerances, ratings, parameters and warnings have one kind of element.
  - It is a field of the element and not a kind of `ModelSource`, which is what is written into
    the deck and always has a dialect; here the dialect may be unknown until the file is read.
  - The checks are those of the macros (`binding::bind_deferred` of `cuprite_wire_kicad_lib`), with the
    options of the API in the messages.
  - A missing file is an error, never a simulation with something else in its place.
  - The device of a `.model` is given and compared, not taken from the file: what the part is must
    not depend on whether the file is there (the symbol of a diode in a schematic).
- **A macro generates the same with and without a deferred library** (`library: deferred("...")`,
  `binding::bind_one`): the element is made from what the macro is given alone, and a library that is
  there is only read to check it. Otherwise the netlists and snapshots would differ between machines,
  and a part compiled without the library would have to be rebuilt once it is there, which cargo does
  not do for a file that did not exist.
  - Deferring is asked for, not what happens when a library is missing: a macro cannot give a warning on
    stable Rust, so a misspelled path would go unnoticed until a SPICE netlist is made.
  - A relative path is refused rather than resolved against the crate, which would put an absolute
    path of the machine into the netlist.
  - Whether the checks were made is not visible in the result, hence `CUPRITE_WIRE_REQUIRE_MODELS`.
  - The element has the device (`ModelDevice`) and not only its letter (`Q`), which NPN and PNP, or the
    channels of a FET, share: ngspice would use a model of the other polarity as it is. `to_spice`
    thus finds one that was not there when the part was compiled.
- **An external library is a deferred one that is declared** (`external { ... }`, `ExternalLibrary`,
  `crates/kicad_lib/src/deferred.rs`): where to get it and the hashes of its files, instead of a path.
  - The hashes are those of the files and not of the archive they come in: vendors pack the same file
    anew, and a file extracted by hand is as good.
  - The directory of the files is named after `files` alone (`ExternalLibrary::key`), so that crates
    share them wherever they say to get them from. **Changing how the key is made loses the files
    everyone has.**
  - A file with another hash is never used, and an include that is not declared is an error: what
    was checked by the author of the part then holds for everyone. In a macro, another hash is as good as
    no file, since it says nothing about the part; `to_spice` reports it.
  - A declaration belongs in the macro, where the rest of the part is. `Cargo.toml`
    (`external("name")`) is for declarations several parts share. `cargo package` keeps
    `[package.metadata]`, and the macro tracks the file, as cargo does not rebuild for this table.
  - Nothing is downloaded by a build or a simulation: it would fail on docs.rs and offline, and give
    nobody a chance to read the terms of the vendor.
  - There is no way to replace the models of a whole circuit at once (an option of `to_spice`, a cargo
    feature). `with_spice` and a subcircuit that takes the part say at the place of the part what is
    simulated; a feature would be on for everyone as soon as one dependency asks for it.
- **`cargo-cuprite` gets the external libraries** (`crates/cargo_cuprite`), in a crate of its own so
  that its HTTP, TLS and zip dependencies are not those of every project.
  - It finds the declarations without a build: those in `Cargo.toml` with the reader of the macros
    (`cuprite_wire_kicad_lib::manifest`), and those in macros and `ExternalLibrary::new(...)` in the
    tokens of the sources. Asking the compiled program would need each crate to register its parts, and
    a program that builds.
  - What the tokens do not tell is a warning, unless the `Cargo.toml` of the crate declares the same
    files: a warning that stays after doing what it says would be ignored. The files alone are compared,
    as they alone make the directory (`ExternalLibrary::key`). Where a hash is not a literal the names
    have to do; a hash that differs is missed here, but is the error `SpiceLibraryMissing` of `to_spice`.
    What can be read and is wrong (an unknown key, a bad hash) is always a warning.
  - It looks at all the crates that depend on `cuprite_wire`, also through another crate, with all
    features; for a dependency, only at its library.
  - Cargo does not set `[env]` of `.cargo/config.toml` for its subcommands (checked with cargo 1.100),
    so the command reads it: otherwise it would put the files where no build looks. It takes the
    nearest entry; `include` and `--config` of cargo are not supported.
  - The certificates are those of the system, for networks with a proxy that has its own. The crypto
    provider is `aws-lc-rs`, as rustls deprecates `ring`.

## 18. Footprint libraries and the checks of `cargo-cuprite`

- **`cargo cuprite footprints` copies the footprint libraries of the crates into the project**, as the
  place where cargo keeps a crate depends on the machine and the version and cannot be in a
  `fp-lib-table` that is committed.
  - The crates declare them (`[package.metadata.cuprite_wire] footprints`), `cuprite_wire` too: the
    command knows no crate by name, and a crate of parts has the same problem. `cargo metadata` gives
    the declaration with the directory of the version that is used.
  - The crates of the workspace are left out: their files are in the project already, at a relative path.
  - `fp-lib-table` is not written, only the lines for it are printed: the project may be elsewhere, and
    the table has the lines of the user.
  - Two different libraries with the same name are an error (also from two versions of `cuprite_wire`),
    as the netlist does not tell which is meant. Everything is checked before anything is written.
  - A footprint only the copy has is a warning: it may be one of the user, or one the crate has removed,
    which the board may still use. Line ends are not compared, as git may change them.
- **`cargo cuprite check-footprints` reads the netlist that was written**, not the circuit, so it needs
  neither the project nor the crate `cuprite_wire`, and not KiCad's Python module as
  `tools/check_netlist_footprints.py` does.
  - It reads only netlists as `cuprite_wire` writes them. The reader is not public: it is no reader for
    the netlists of any program.
  - The directories with libraries are given, instead of reading `fp-lib-table`. Those come before the
    libraries of KiCad, as the table of a project does; two given ones with the same name are an error.
    Libraries with the same name are not merged, as KiCad does not either: with a line `Std` in the global
    table and one in that of the project, `kicad-cli pcb drc` of 10.0.8 reports a footprint that only the global
    one has as "not found in library 'Std'" (`lib_footprint_issues`). The error tells of the hidden library.
  - A pad without a node is only a warning, as a footprint may have pads that the part does not, e.g. for
    mounting. It is reported at all because a footprint from `with_footprint` may have an exposed pad
    that the part lacks, and nothing else tells. Pads without a number cannot be on a net and are left out.
    A pad `~` is not one of these: KiCad 10.0.8 keeps `~` as its number, quoted or not, also after
    `kicad-cli fp upgrade`.
  - Warnings do not fail the check unless `--deny-warnings` is given, as some are for things that are meant.
    The same holds for `check-board`.
  - If the directory of KiCad's libraries does not exist, that is one error naming the libraries needed,
    not one for each component.
- **The reader of KiCad's files accepts `)filter_ratio 0.9)`**, without the `(`. The release
  candidates 2 and 3 of KiCad 9.0.0 (January and February 2025) wrote the teardrops of pads so;
  9.0.0-rc1, 9.0.0 and newer do not (`formatTeardropParameters` in
  `pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.cpp` at these tags, read for reference only). KiCad
  reads such files, and a footprint of its demo `royalblue54L_feather` is one. Other unbalanced
  parentheses stay errors.
- **`cargo cuprite check-board` compares a board with the netlist**, as an import forgotten after a change
  of the circuit shows nowhere else. `kicad-cli pcb drc --schematic-parity` compares with a KiCad
  schematic, which there is none of.
  - What an import would change is an error, also a reference or an automatic net name alone: the silk screen
    and the BOM would not agree. A footprint is found by the path of any unit, as pcbnew does.
  - A footprint without a path is only a warning. pcbnew empties the path if the component is gone, but one
    added by hand has none either, and not all of those have `board_only` (seen in the demos of KiCad).
  - A component with `exclude_from_board` may be missing: pcbnew does not place it (KiCad 10). A footprint still
    linked to one is an error, as the import would unlink it; afterwards it is one without a path.
  - The datasheet and the description of a component are not compared, as the import leaves them empty.
  - Components of which only the reference differs, and nets of which only the automatic name does, come last,
    as in the summary of a `NetlistDiff`: a part added in the middle renumbers all after it, and hides what
    else is different. A net counts as renamed only if exactly the pads of the one are on the other;
    two automatic names on one pad may also be a pad that is connected to another net.
  - Of `Sim.Library` only the name of the file is compared. The directory is that of a crate on this machine,
    with the version in it. The netlist keeps the full path, as KiCad opens the model with it.
  - The nets of copper zones are not compared: pcbnew takes them along when an import renames a net.
  - The patterns of the net classes in the `.kicad_pro` beside the board are compared with the nets, as after
    a change of an instance name one may be for none, and its clearances and widths are no longer checked. It is
    a warning, as a pattern may be there for later. The board itself does not have the patterns.
  - The net classes of the netlist (`CircuitBuilder::net_class`) are compared with those the project gives, as
    pcbnew skips the ones in the netlist. A net without a class in the netlist is not compared: many set the
    classes only in the project. The project is not rewritten, as KiCad overwrites it while it is open; the
    warning has the pattern to copy. A pattern that this program cannot read may match, and gives no warning.
  - There is no command that rewrites the paths and net names of a board after such a change: an import by
    reference does it, and the zones follow.
  - Written differently by KiCad without a difference: `~` for an empty field, and the net of an unconnected
    pin, which gets `_1`, `_2`, ... where several pads have its number.
  - A footprint with the reference and value of a missing component is reported as linked to another, with the
    way to import by reference, as a normal import would lose its place.
  - Only the footprints of a board are parsed (`sexpr::parse_only`). With KiCad 10's demo of 85 MB that takes
    0.6 s and 1 GB of memory, instead of 1.2 GB; with the one of 70 MB, 0.4 GB instead of 0.8 GB.

## 19. Labels, references and S-expressions

- **`{` in a label is allowed only in closed text markup** (`check_markup`), so that the escaped names stay
  distinct: `~{slash}` is refused, as the label `~/` is escaped to it. Instance names have no markup: they
  become the names of sheets, and nobody has asked for it.
- **References are kept by instance path** (`BuiltCircuit::with_references`,
  `src/circuit/references.rs`), as the snapshot already has both, and after `build`, as the paths are
  known only then. The numbering of a circuit and of each board alone is the same function
  (`number_parts`), so that they agree.
  - What cannot be kept is a warning, not an error, even a reference that is malformed: the references
    are usually a snapshot, which is updated from the netlist, and an error would prevent the update. A
    wrong `with_ref` is in the code and is an error.
  - The number of a part that is gone is not used again while the references have it. There is no option
    for it: a new part with the number of an old one is confusing with the old board at hand, and
    updating the snapshot is the decision that the old one no longer matters.
  - Parts with automatic names are matched like the others, since most changes do not touch them, but a
    change of how many there are is reported: which of them is the new one cannot be known.
  - `with_ref` in a subcircuit with several instances is found as `DuplicateRef`. The unnamed nets of
    the two parts then have equal names as well, which are not reported besides.
- **`instantiate_connected` takes pairs of a pin and a node**, not two nodes for a part with two pins: the pins
  of a diode or an electrolytic capacitor would be guessed from their order, and the types do not tell such a
  part from a resistor. A pin the part does not have panics, as it does when its nodes are indexed.
- **S-expressions are read and written by the project's own code.** Of the crates looked at,
  `kiutils-rs` 0.2.0 does not cover netlists, and `kiutils_sexpr` 0.1.1 is a parser with little help for
  building a tree.
