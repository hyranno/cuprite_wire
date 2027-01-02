# Verifying a Circuit in Tests

This document explains how to check a circuit in tests: how to measure the waveforms, frequency
responses and noise that simulations give and assert on the measurements (sections 1-3), how to
choose the standard values of parts (section 4), how to give parts tolerances and simulate the
circuit with its values varied (section 5), how to run corner and Monte Carlo analyses over them,
compare the results with the limits of a specification and run other lists of cases (section 6), how
to check that no part is stressed beyond its ratings (section 7), how to review the changes of a
netlist with snapshots (section 8), and how to find what takes the power of a board (section 9). The
simulations build on test benches and the typed analyses of [Exporting a SPICE netlist and
simulating](spice_netlist_usage.md) (section 3); read that first.

These tests check the circuit, not its layout: the parasitics of traces, coupling between parts and
radiation are not simulated unless the test bench adds them ("What is not simulated" in section 3.6
of the same document).

ngspice goes on after a warning, with results that may look plausible but be wrong. `cargo test` shows
no warnings unless the test installs a logger, so assert that there are none
([section 1.5](#15-warnings-of-a-run)).

[`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend)
uses each section (`cargo test --example sensor_frontend`):

| Section | Test |
|---|---|
| 1. Waveforms | `filter::tests::step_response`: the final value and the overshoot of a step; `preamp::tests::distortion`: the THD of a sine |
| 2. Frequency responses | `preamp::tests::gain_and_high_pass`, `filter::tests::frequency_response`: gains and -3 dB corners |
| 3. Noise | `preamp::tests::input_noise`: the input-referred density, the output noise in the pass band and the part that makes most of it |
| 4. Standard values | `tests::board_values`: every resistor and capacitor of the board is in E12 |
| 5.1 Absolute tolerances | `bias::tests::reference_over_tolerances`: the reference over its divider and the offset voltage of its op-amp |
| 6.1 Worst corners | `filter::tests::cutoff_over_tolerances`: the cutoff over 1 % resistors and 5 % capacitors, against random samples |
| 5, 6, 6.2 Tolerances, samples, limits | `preamp::tests::limits_over_tolerances`: the limits of the gain and the input noise over 1 % resistors and -40 °C to 85 °C |
| 7. Ratings and stress | `preamp::tests::stress_when_clipping`: the parts within 90 % of their ratings with the output clipping |
| 8. Snapshots | `tests::board_snapshot`: the board against `board.snapshot` |

## 1. Measuring waveforms

A transient (`Tran`) or DC (`Dc`) analysis gives a `SweepResult`: the values of each probe over
the time or the swept value. `SweepResult::signal(&probe)` returns the values of one probe as a
`Signal` (`cuprite_wire::spice::measure`), which measures what ngspice's `meas` command does, in
Rust:

```rust
use cuprite_wire::spice::{
    analysis::Tran,
    measure::{Levels, Threshold},
};

let deck = bench.deck();
let (input, out) = (deck.voltage("/IN")?, deck.voltage("/OUT")?);
let tran = Tran::new(1e-6, 5e-3).probes([input.clone(), out.clone()]);
let sim = deck.analysis(&tran).run()?.deny_warnings()?;
let result = sim.result(&tran)?;

let out = result.signal(&out)?;
let step = out.window(1e-3..)?;                        // from the step at 1 ms to the end
assert!(step.rise_time(Levels::TEN_NINETY).unwrap() < 50e-6);
assert!(step.overshoot(2.6).unwrap() < 0.1);           // a fraction of the step
assert!(step.settling_time(2.6, 0.01).unwrap() < 1e-3); // within 10 mV of 2.6 V
let delay = result
    .signal(&input)?
    .delay(Threshold::rising(1.65), &out, Threshold::falling(1.65));
```

### 1.1 Windows

`Signal::window(range)` cuts out the part to measure: `1e-3..2e-3`, `1e-3..` (to the end) or
`..=2e-3` (from the start); whether an end is included makes no difference. The ends are
interpolated between the points of the signal. Measurements apply to the whole signal they are
called on, so a window is how to measure "the second edge" or "after the start-up": the
measurements take no range of their own. A window that reaches out of the signal or is empty is
an error (`SimulationError::Analysis`).

### 1.2 The measurements

`Signal::map(f)` is the signal with a function of each value, to measure a part or a combination of it, e.g. the
average of the current that a supply delivers, without what flows back:

```rust
let delivered = current.map(|i| (-i).max(0.0)).average();
```

The result is a straight line between the points too, so a function with a bend (`max`) or a curve (a square) is
exact only at the points: make the steps of the analysis small enough. A value that is not finite panics.

| Measurement | Returns |
|---|---|
| `min()`, `max()` | `Extremum { at, value }`: the lowest or highest value and where it is |
| `peak_to_peak()` | the highest value minus the lowest |
| `integral()` | the integral over the scale (e.g. a current over time: the charge) |
| `average()`, `rms()` | the average and root mean square values over the scale |
| `value_at(x)`, `final_value()` | the value at a point (`None` outside) and the last value |
| `crossings(threshold)` | every crossing of a level in a direction: `Threshold::rising(v)`, `falling(v)`, `either(v)` |
| `first_crossing`, `last_crossing` | the first or the last of them, or `None` |
| `rise_time(levels)`, `fall_time(levels)` | the first edge between two levels, or `None` |
| `delay(threshold, &target, target_threshold)` | from a crossing of this signal to the next crossing of another |
| `overshoot(final)` | how far a step goes beyond its final value, as a fraction of the step |
| `settling_time(final, band)` | the time from the start until it stays within `band` of `final`, or `None` |
| `period(level)`, `frequency(level)` | from the rising crossings of `level`; `None` with fewer than 2 |
| `duty_cycle(level)` | the fraction of the time above `level`, over whole periods |
| `phasor(frequency)` | the `Complex` amplitude of the sine of a frequency in the signal (its Fourier coefficient) |
| `thd(fundamental, harmonics)` | the total harmonic distortion of a sine, from the 2nd harmonic to the one of the order `harmonics`, as a fraction of the fundamental |

- **Between the points** the signal is a straight line, so every measurement interpolates or
  integrates exactly on those lines (`integral` and `average` by the trapezoidal rule, `rms` of
  the lines): the result does not depend on the steps the simulator took, only on how closely the
  lines follow the waveform. Make the analysis step small enough for the edges you measure.
- **Crossings** go from one side of the level to the other: a signal touching the level and
  turning back does not cross it, nor does one starting at it. A signal staying at the level for
  some points before going on crosses at the first of them.
- **Rise and fall times** take `Levels::TEN_NINETY` (10 % and 90 % of the range of the signal,
  from its minimum to its maximum), `Levels::fractions(low, high)`, or `Levels::absolute(low,
  high)` in volts (or amperes). The range includes an overshoot, so for a step that overshoots,
  give absolute levels of its ends. The edge is the first crossing of the far level, measured from
  the last crossing of the near level before it, so a glitch before the edge does not count.
- **Step responses** are measured from the start of the signal: window it at the step.
  `overshoot` compares with the first value of the window and is 0 for a step that does not go
  beyond; `settling_time` returns `None` if the signal is out of the band at its end. To average
  out ringing or noise in the final value, use `window(t..).average()` instead of `final_value()`.
  A final value that is not finite panics.
- **Periodic signals**: `period` averages the time between the first and the last rising
  crossing; the crossings themselves show the jitter.
- **Sines**: `phasor(f).norm()` is the amplitude (the peak value, not RMS) of `A cos(2πft + φ)` and
  `phasor(f).phase()` its `φ`. It is measured over the last whole periods in the signal, without
  the average and the straight line between the values at their ends (a slow drift). The
  signal must have at least one period, or it is an error. Other frequencies cancel out if the
  periods measured are also whole periods of theirs: choose `f` so that a switching frequency is a
  multiple of it, and end the signal between two edges of a switching waveform. Take 50 points per
  period or more (`Tran::with_max_step`): the lines between 10 points per period cut the amplitude by
  3 %, between 50 by 0.1 %.
- **Harmonics**: `phasor` at a multiple of a frequency gives a harmonic only if the signal is
  whole periods of the *fundamental* (cut it with `window`). Whole periods of the harmonic alone are
  not: the 2nd to the 10th harmonic of an undistorted sine then add up to 1 % of it in a signal of
  3.3 periods, and to 5 % in one of 3.6. `thd` cuts the signal itself.
- **Distortion**: `thd(1e3, 10)` is 0.01 for 1 %, over the last whole periods of the fundamental.
  Start the signal after the start-up, as what still settles counts as distortion.
  - **A distortion that the models do not have is not simulated.** The op-amps of `basic` are linear,
    without supply rails or a slew rate: they add no distortion to any signal, and a test that they
    do not passes without checking anything. A model that only clips at the rails (`rrio_opamp` of
    `sensor_frontend`) shows whether the output clips, and nothing else. Read what the model of
    the vendor covers, and take the THD as a lower limit.
  - The points must be at most 1/10 of a period of the highest harmonic apart, or it is an error:
    `Tran::new(10e-6, ...)` is just enough for 10 harmonics of 1 kHz. The highest harmonic is then
    measured 3 % low.
  - The steps of ngspice give a linear circuit a small distortion too: 2e-5 (0.002 %) for an RC filter
    with 100 steps per period, 5e-6 with 200 and 2e-7 with 1000. To measure a distortion near that,
    make the step smaller; `reltol` hardly changes it.

### 1.3 Errors and `None`

`SweepResult::signal` fails (`SimulationError::Analysis`) for a probe the analysis does not
record, for a value that is not finite, and for a scale that decreases: a `Dc` sweep with a
negative step. Sweep up to measure it. `Signal::new(scale, values)` makes a signal from other
values, with the same checks.

A measurement whose event does not happen (no crossing of the level, a single rising crossing for
a period, a signal ending out of the band) returns `None`, so a test states what it expects with
`unwrap` or `expect` and fails with the measurement that was missing.

### 1.4 `meas`

`meas` commands in the deck (`SpiceDeck::control`) work too, and `Simulation::value` reads them. The
measurements above also take a voltage between two nodes, which `meas ... WHEN` does not, and can be
repeated on the same result with other windows without running ngspice again
([`doc/dev/design.md`](dev/design.md#2-typed-analyses-and-probes) section 2 has the reasons).

### 1.5 Warnings of a run

`Simulation::warnings()` returns the warnings of ngspice in a run, such as `singular matrix` for a node without
a DC path to ground, whose operating point is then arbitrary. `deny_warnings` makes them an error
(`SimulationError::Warnings`), with all of them and where their nodes are in the circuit. Use it in every
test, best in the function of the test bench that runs the decks (`bench::run` of `sensor_frontend`). The
examples below leave it out.

```rust
let sim = deck.run()?.deny_warnings()?;
```

If a warning comes from a model you cannot change, allow that one, and say why. The texts differ
between the versions of ngspice, so compare a part of them:

```rust
/// The vendor's diode model has VJ = 2 V, which changes its capacitance: no matter at DC.
const ALLOWED: [&str; 1] = ["VJ too large"];

let mut warnings = sim.warnings().iter();
let unexpected = warnings.find(|warning| !ALLOWED.iter().any(|text| warning.contains(text)));
assert_eq!(unexpected, None);
```

In a co-simulation, the warnings of the models follow those of ngspice, each with the device and the
time: `the device "eeprom" at 1.2e-3 s: ...`. `deny_warnings` finds them too, and the
result of a `DeviceBench` has it as well
([`cosimulation.md`](cosimulation.md#2-writing-a-model) section 2). A device with a supply pin also
gives one if the voltage of the supply does not fit the levels of its outputs ([section
2.4](cosimulation.md#24-the-current-from-the-supply)).

**Switches in `ac` and `noise`.** ngspice takes every switch (`S` and `W` elements) as open in the
small-signal analyses `ac`, `noise`, `pz` and `sp`, also one that is closed at the operating point, so
that the gain is wrong without a message. `Simulation::warnings()` has a warning for it, with the names
of the switches: ``ngspice takes a switch as open in `ac`, ...: s1, s.xu2.s1`` (the second is `S1` in the
model of `XU2`). They are those of `VoltageSwitch`, of the outputs of a `CosimDevice`, of a
`DigitalDriver` that uses `HiZ`, and those in the models of the parts. If the switch should be closed,
put a resistor of its on-resistance in its place in the test bench, or measure the response in a
transient analysis ([section 2.4](#24-frequency-responses-without-an-ac-analysis)), where switches are
right. If it is open anyway, allow the warning as above. A PSpice model with a `VSWITCH` or an
`ISWITCH` is right in these analyses, and gives none.

The warnings of the conversion to SPICE are in `SpiceNetlist::warnings()`, which has a `deny_warnings` too:
`netlist.to_spice()?.deny_warnings()?`
([`spice_netlist_usage.md`](spice_netlist_usage.md#42-errors-and-warnings-of-the-conversion) section 4.2).

## 2. Measuring frequency responses

An AC analysis (`Ac`) gives an `AcResult`: the complex value of each probe at each frequency.
Three methods return a `FrequencyResponse` (`cuprite_wire::spice::measure`) to measure:

| Method | The response |
|---|---|
| `response(&probe)` | the probe itself: the gain from the AC source of the deck when its AC magnitude is 1 |
| `transfer(&output, &input)` | `output / input`: the gain of a stage, whatever drives it |
| `loop_gain(&returned, &driven)` | `-returned / driven`: the loop gain by an injected source (2.3) |

```rust
use cuprite_wire::spice::{analysis::Ac, measure::Reference};

let deck = bench.deck();
let (input, out) = (deck.voltage("/IN")?, deck.voltage("/OUT")?);
let ac = Ac::decade(50, 10.0, 1e6).probes([input.clone(), out.clone()]);
let result = deck.analysis(&ac).run()?.result(&ac)?;

let h = result.transfer(&out, &input)?;
let gain = h.gain_at(1e3).unwrap();                    // Gain { db, phase } at 1 kHz
assert!((gain.db - 20.0).abs() < 0.1);
let band = h.band(Reference::Lowest, 3.0).unwrap();    // the -3 dB band of a low-pass
assert!(band.high.unwrap() > 20e3);
```

### 2.1 The measurements

| Measurement | Returns |
|---|---|
| `gain_at(f)` | `Gain { db, phase }` at a frequency (phase in radians, `phase_degrees()`); `None` outside |
| `peak()` | `Extremum { at, value }`: the frequency and the gain in dB of the highest gain |
| `db_crossings(threshold)` | the frequencies where the gain crosses a level in dB, as `Signal::crossings` |
| `band(reference, drop_db)` | `Band { center, level, low, high }` around a reference; `width()`, `q()` |
| `phase_margin()` | `PhaseMargin { frequency, degrees }` of a loop gain, or `None` |
| `gain_margin()` | `GainMargin { frequency, db }` of a loop gain, or `None` |
| `modulus_margin()` | `ModulusMargin { frequency, distance, at_end }` of a loop gain |
| `frequency()`, `db()`, `phase()` | the values at the frequencies of the analysis |

- **Between the frequencies** the response is what a Bode plot shows: the gain in dB and the
  phase, each a straight line over the logarithm of the frequency. `gain_at` and the crossings
  interpolate on those lines, which follow a first-order roll-off closely at 20 or more points per
  decade.
- **The phase** is continuous, as `AcResult::continuous_phase`: from -180° to 180° at the
  lowest frequency, then without jumps of 360°, so three poles go down to -270°.
- **`peak`** refines the highest point a little with a parabola through it and its neighbors,
  since a resonance peaks between the frequencies of the analysis. A sharp resonance still needs
  the points: about 10 Q points per decade to measure its peak within 0.1 dB.
- **`band`** finds the nearest crossings of a level on either side of a frequency. The
  `Reference` sets both the gain the drop is measured from and the frequency:
  `Reference::Lowest` (the gain at the lowest frequency, for a low-pass: `high` is the cutoff),
  `Reference::Highest` (for a high-pass: `low` is the cutoff), `Reference::Peak` (a band-pass or a
  resonance: `q()` is `center / width`), or `Reference::Db(gain)` (a nominal passband gain, around
  the peak). An edge the gain does not cross within the analysis is `None`, so start and stop
  the analysis beyond the edges you measure.

`AcResult::response` and the others fail (`SimulationError::Analysis`) for a probe the analysis
does not record, for a frequency of 0 (an `Ac::linear` analysis from 0, which has no logarithm:
start it above 0) and for a value of 0, which has no gain in dB. For the upper limit of a leakage or
a crosstalk, which ideal models may make exactly 0, `max_transfer(&output, &input)` gives the
highest `output / input` as a ratio and its frequency, 0 included; an input of 0 is an error there
too. If every value is 0, the deck has probably no source with an AC value
(`IndependentSource::with_ac`): ngspice runs the analysis without a warning, and
`Simulation::result` logs one. `FrequencyResponse::new` makes a response from other values, with the
same checks.

### 2.2 Stability margins

`phase_margin`, `gain_margin` and `modulus_margin` read the response as the loop gain `T` of a
negative feedback loop, the `T` of `1 + T`:

- the **phase margin** is how far the phase is from ±180° where `|T|` crosses 0 dB, negative if `T` has
  gone around -1 before;
- the **gain margin** is how far `|T|` is below 0 dB where the phase crosses ±180°;
- the **modulus margin** (or vector margin) is the smallest distance `|1 + T|` of `T` from -1, where
  the loop would oscillate. Its inverse is how much the loop amplifies a disturbance at worst:
  0.5 is a common minimum, for a factor of 2.

If the gain or the phase crosses more than once, the smallest margin is returned with its
frequency. A margin is `None` when its crossing is not within the analysis: a loop with one or two
poles never reaches -180°, so it has no gain margin. Run the analysis well past the crossover.

A negative phase margin is an unstable loop, if `T` is stable on its own:

- `T` goes around -1 where its phase crosses ±180° with `|T|` above 0 dB and does not come back. Below
  0 dB, such as with the delay of a loop far beyond the crossover, it does no harm.
- The phase alone does not tell how often it has turned: -180° of two integrators and +180° look the
  same. If `|T|` starts above 0 dB, the slope of the gain at the lowest frequencies decides, so start
  the analysis where the loop is still simple: below its poles and zeros, but for integrators and
  coupling capacitors. A crossover below the first frequency is not seen.
- A loop coupled by capacitors has a crossover at low frequencies as well, if the analysis starts below
  it. The smallest margin may be that one.
- With the wrong sign of `T` (`transfer` instead of `loop_gain`), the feedback is positive at DC and the
  margin is negative. With the arguments of `loop_gain` swapped (1 / `T`), the gain margin has the
  wrong sign, while the phase margin is the distance from ±180° and does not show it.
- A conditionally stable loop, whose phase goes past -180° and back above 0 dB, has a positive phase
  margin and a negative gain margin: a lower gain makes it oscillate.

The phase and gain margins each look at one frequency. A loop can pass close to -1 between the two,
such as with the resonance of a wire or of an output filter beyond the crossover, so assert the
modulus margin as well:

```rust
let margin = t.modulus_margin();
assert!(margin.distance > 0.5, "{margin:?}");
```

It does not replace the phase margin: an unstable loop has a distance from -1 too, on the other side.
`at_end` is `true` if the closest point is the lowest or the highest frequency, so that `T` may come
closer beyond it. This is no problem where the gain has faded away, with a distance of about 1. A
sharp resonance needs as many points as for `peak` (2.1).

### 2.3 Measuring the loop gain

Break the loop with a voltage source carrying the AC signal (Middlebrook's method): place it
in series where a low impedance drives a high one, such as between an op-amp output and its
feedback network. Its positive pin drives the loop (`driven`); its negative pin is the node the
loop returns to (`returned`). `loop_gain(&returned, &driven)` is `-returned / driven`:

```rust
use cuprite_wire::{basic::OpAmpSot23, spice::{IndependentSource, analysis::Ac}};

// A follower whose feedback goes through an RC low-pass.
let inject = c.instantiate_part(IndependentSource::voltage(0.0).with_ac(1.0));
c.connect(inject.n, amp.out);
c.label(amp.out, NetLabel::local("OUT"));
c.connect(inject.p, r.p1);
c.label(inject.p, NetLabel::local("X"));
c.connect(r.p2, amp.in_n);
// ...

let (out, x) = (deck.voltage("/OUT")?, deck.voltage("/X")?);
let ac = Ac::decade(50, 1.0, 100e6).probes([out.clone(), x.clone()]);
let t = deck.analysis(&ac).run()?.result(&ac)?.loop_gain(&out, &x)?;
let pm = t.phase_margin().unwrap();
assert!(pm.degrees > 45.0, "{pm:?}");
```

The source's DC value of 0 leaves the operating point as it is. The method is accurate when the
impedance looking back from the source (the op-amp output) is much lower than the one it drives;
the test in `src/basic.rs` measures 52.4° for the single-pole `OpAmpSot23` with a second pole
of 1 MHz in its feedback: 51.8° from the two poles, and the rest from its 50 Ω output
resistance driving the 1 kΩ of the RC. The source belongs to the test bench,
not to the circuit: add it in the bench, or pass a flag to the subcircuit generator.

### 2.4 Frequency responses without an AC analysis

An AC analysis linearizes the circuit at its operating point. A switching converter has none, and
the operating point of some macromodels does not converge. There, drive the circuit with a small
sine in a transient analysis and take the ratio of the `phasor`s (1.2) of two signals, once per
frequency:

```rust
let (mut frequencies, mut values) = (Vec::new(), Vec::new());
for f in [1e3, 2e3, 5e3, 10e3, 20e3, 50e3] {
    let deck = bench(Waveform::sin(0.0, 1e-3, f)).deck();      // the source of 2.3 with a sine
    let (out, x) = (deck.voltage("/OUT")?, deck.voltage("/X")?);
    let step = 0.01 / f;
    let settled = START_UP + 2.0 / f;                          // 2 periods for the sine to settle
    let tran = Tran::new(step, settled + 3.0 / f)              // 3 periods to measure
        .with_max_step(step)
        .probes([out.clone(), x.clone()]);
    let result = deck.analysis(&tran).run()?.result(&tran)?;
    let phasor = |probe| result.signal(probe)?.window(settled..)?.phasor(f);
    frequencies.push(f);
    values.push(-(phasor(&out)? / phasor(&x)?));               // the loop gain
}
let t = FrequencyResponse::new(frequencies, values)?;
```

Keep the sine small enough for the circuit to stay linear, but well above the tolerances of the
simulator (`vntol`, 1 µV). The phase is made continuous from one frequency to the next, so it must
turn by less than 180° between them.

- **Time**: wait for the start-up of the circuit, which does not depend on the frequency, then leave out
  a few periods of the sine, and measure whole periods. At high frequencies these are short: measure
  more of them if something slower is in the signal, such as a ripple, or the circuit takes longer to
  settle than the periods left out. If the result changes with twice the time, it was too short.
- **Do not skip a frequency that does not converge.** The margins are read between the points that are
  left, and the worst one may be where a point is missing. The `?` above ends the sweep with the error;
  try other simulator options with `run_retrying`
  ([`spice_netlist_usage.md`](spice_netlist_usage.md#32-simulator-settings-and-convergence) section 3.2),
  or a frequency close to it.

## 3. Noise

A noise analysis (`Noise`) gives the noise density of an output voltage from the noise of every
element: the thermal noise of resistors, and the shot and flicker noise of the semiconductor
models. ngspice also refers it to an input source: the output density divided by the gain from
that source, the noise a noiseless circuit would need at its input to give the same output.

```rust
use cuprite_wire::spice::analysis::Noise;

let deck = bench.deck().temperature(85.0);
let out = deck.voltage("/OUT")?;
let noise = Noise::decade(&out, &deck.source(&vin)?, 20, 1.0, 1e6);
let result = deck.analysis(&noise).run()?.result(&noise)?;

let audio = result.integrated_output(20.0..20e3)?;       // V rms in the band
assert!(audio < 10e-6);
let floor = result.input_density_at(1e3).unwrap();       // V/√Hz at the input
assert!(floor < 20e-9);
```

- **The output** is a voltage: `deck.voltage(net)` (a node or a name) or `deck.voltage_between(p, n)`. ngspice
  cannot take a current; a current probe panics when the analysis is made.
- **The input source** is an independent source of the bench (`deck.source(&vin)`), with an AC
  value (`with_ac(1.0)`), whatever its magnitude: without one, ngspice stops the analysis and the
  run fails with `Noise input source ... has no AC value`. Referred to a current source, the input
  is in A/√Hz.
- **The temperature** of the thermal noise is the deck's: `deck.temperature(celsius)` (27 °C by
  default).
- The analysis records no probes: `NoiseResult` has the `frequency()`, `output_density()` and
  `input_density()` that ngspice writes.

| Measurement | Returns |
|---|---|
| `output_density()`, `input_density()` | the densities at the frequencies of the analysis, in V/√Hz (A/√Hz at a current source's input) |
| `output_density_at(f)`, `input_density_at(f)` | the density at a frequency; `None` outside the analysis |
| `integrated_output(band)`, `integrated_input(band)` | the RMS noise within a band of frequencies, e.g. `20.0..20e3` or `..` for the whole analysis |

Between two frequencies the power density (the density squared) is a power of the frequency, a
straight line on a log-log plot: white noise, flicker noise (∝ 1/f) and the roll-off of a filter
are exact between the points, so a few points per decade integrate them well. A band that
reaches out of the analysis, or is empty, is `SimulationError::Analysis`.

ngspice prints its own integral, `onoise_total` and `inoise_total`, by integrating the noise of each
element that way and adding them up, while `integrated_output` integrates their sum, so the two
differ a little where the noise of elements with different slopes meets (less with more points per
decade): the RC low-pass of the tests matches to 1e-6. Integrating in Rust gives any band from one
analysis. The whole-band kT/C noise of an RC low-pass needs the analysis to run from well below to
well above its corner.

### 3.1 The noise of each part

`Noise::by_part` makes an analysis that also records which part the noise comes from:

```rust
let noise = Noise::decade(&out, &deck.source(&vin)?, 20, 1.0, 1e6).by_part();
let result = deck.analysis(&noise).run()?.result(&noise)?;

let audio = result.total().integrated_output(20.0..20e3)?;   // as above
for contribution in result.contributions(20.0..20e3)? {
    println!("{contribution}");                              // /amp: 1.200e-6 V (64.0 %)
}
assert!(result.contribution(&r_load, 20.0..20e3)?.share < 0.1);
assert!(result.contribution_at(&r_load, 1e3)?.input < 2e-9); // V/√Hz, at 1 kHz
```

- `contributions(band)` lists the parts by their instance path, the largest first, each with its RMS
  noise at the output (`rms`) and its share of the noise power (`share`). The shares add up to 1; the
  RMS values add up as the root of the sum of their squares, so halving the noise of a part with a
  share of 20 % lowers the total by 8 % only.
- `contribution(part, band)` is the one of a part, given as what `instantiate_part` returned (`&r`) or by
  its instance path. A part without a source of noise in its model is an error: the noise of an op-amp
  whose model has none is unknown, not 0. **Look for such parts in the list**: the noise of the
  circuit is too low by what they would add.
- `contributions_at(frequency)` and `contribution_at(part, frequency)` are the same for the density at one
  frequency, for a limit in nV/√Hz: at the output (`output`), referred to the input source (`input`), and the
  share. A `contribution` within a band has no value referred to the input: the gain changes within the band, so
  the shares at the input and at the output differ.
- A part has the noise of its whole model and of all its units. An element added with
  `SpiceDeck::directive` is listed by its name in ngspice (`rextra`).
- Which mechanism makes the noise of a part (thermal, 1/f) is not told; compare a band at low
  frequencies with one at high frequencies.
- ngspice writes some vectors for each element, also for those in the models, so use it to look for
  the source of the noise rather than for every sample of a tolerance analysis.

## 4. Standard values

Resistors and capacitors come in the preferred values of the E series (IEC 60063): E12 has 12
values a decade (1.0, 1.2, 1.5 ... 8.2), E96 has 96. `cuprite_wire::values` rounds a computed
value to a series, chooses pairs of values for a ratio, and reads and writes values in KiCad's
notation, so a value computed in Rust can be written into a part, and the value of a part
checked in a test. It depends on neither SPICE nor KiCad.

```rust
use cuprite_wire::values::{ESeries, Style, format_value, parse_value};

// A corner of 1 kHz with 10 nF: 15.9 kΩ, 16k in E24.
let r = ESeries::E24.nearest(1.0 / (2.0 * std::f64::consts::PI * 1e3 * 10e-9));
let r1 = c.instantiate_part(Named("r1", Resistor0603::new(format_value(r, Style::Rkm))));

// A divider from 5 V to 3.3 V, of E24 resistors between 1 kΩ and 100 kΩ.
let best = &ESeries::E24.divider(1e3..=100e3, 3.3 / 5.0)[0];
assert_eq!((best.top, best.bottom), (4.7e3, 9.1e3));        // 0.09 % low

// Every resistor of the board is in E12.
for component in &netlist.components {
    if component.ref_name.starts_with('R') {
        assert!(ESeries::E12.contains(parse_value(&component.part.value()).unwrap()));
    }
}
```

| Function | Returns |
|---|---|
| `ESeries::nearest(v)` | the value of the series nearest to `v` in ratio (on the side of the geometric mean of the two around it) |
| `round_up(v)`, `round_down(v)` | the value at or above, at or below `v` |
| `contains(v)` | whether `v` is a value of the series |
| `values_in(range)` | the values within a range, e.g. `1e3..=100e3` |
| `pairs(range, target, function)` | the pairs of values within a range sorted by how near `function` of them comes to `target` (`Pair` with `top`, `bottom`, `value` and the relative `error`) |
| `divider(range, ratio)` | `pairs` for a divider, `bottom / (top + bottom)` |
| `values::pairs(&values, target, function)`, `values::divider(&values, ratio)` | the same pairs, of a list of values instead of a series |
| `tolerance()` | the tolerance in percent the series is made for (5 for E24), `None` for E3 |
| `parse_value(text)` | the number of a value in KiCad's notation (`4k7`, `100nF`, `1M` for mega), `None` for anything else |
| `format_value(v, Style::Si)`, `Style::Rkm` | the value written as `4.7k` or as `4k7`, which KiCad and `parse_value` read |

`pairs` tries every pair and lists those of equal ratio too (1k / 2k, 10k / 20k): choose among
them by another condition, as the current through a divider:
`divider(..).into_iter().find(|p| 12.0 / (p.top + p.bottom) <= 100e-6)`. The gain of a
non-inverting amplifier is `pairs(1e3..=100e3, gain, |rf, rg| 1.0 + rf / rg)`.

The functions `pairs` and `divider` of the module choose from a list of values: those in stock, of
a kit, or already on the board, to do without a part of another value. The order of the list does not
matter, and equal values count once.

```rust
use cuprite_wire::values::{divider, pairs};

let stock = [1e3, 5.1e3, 10e3, 15e3, 20e3, 33e3];
// A divider with the ratio of 22k and 10k, without 22k: 33k and 15k.
let best = &divider(&stock, 10.0 / 32.0)[0];
// 6.2k of two resistors in series: 1k + 5.1k, 1.6 % low.
let best = &pairs(&stock, 6.2e3, |a, b| a + b)[0];
```

Values within a relative 1e-9 count as equal, so a computed value that is a value of the series
but for its rounding error (`1.0 / (1.0 / 4.7e3)`) is one. The series of a value and the
tolerance of a part are separate: a part of E24 may be 1 %.

## 5. Tolerances

A part's value is only nominal: a 1 % resistor is anywhere from 0.99 to 1.01 times it. Give a
part a `Tolerance`, and simulate the netlist with the values varied, to check that the circuit
meets its specification over the whole range, not only at the nominal values.

```rust
use cuprite_wire::spice::variation::{Distribution, Parameter, Tolerance, Variation};

let r1 = c.instantiate_part(Named("r1", Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0))));
// An electrolytic capacitor, -20 % / +80 %.
let c1 = c.instantiate_part(Named("c1", cap.with_tolerance(Tolerance::range(-20.0, 80.0))));
// A parameter of the SPICE elements, normally distributed (the ±10 % is 3 σ).
let fuse = fuse
    .with_spice_params([("topen", "150u")])
    .with_param_tolerance("topen", Tolerance::percent(10.0).with_distribution(Distribution::gaussian(3.0)));

let netlist = bench.build(&()).to_netlist()?.to_spice()?;
for t in netlist.tolerances() {
    println!("{} {} {}", t.instance, t.parameter, t.tolerance); // /r1 value ±1 %
}
// The corner with r1 high and c1 low.
let corner = Variation::new()
    .with("/r1", Parameter::Value, 1.01)
    .with("/c1", Parameter::Value, 0.8);
let deck = netlist.vary(&corner).deck();
```

| Item | Meaning |
|---|---|
| `Tolerance::percent(p)` | ±`p` % |
| `Tolerance::range(low, high)` | from `low` % to `high` % (the range contains 0) |
| `Tolerance::absolute(low, high)` | from `low` to `high` added to the value, in its unit (the range contains 0), for a value that is 0 nominally |
| `with_distribution(Distribution::gaussian(s))` | normally distributed, centred on the middle of the range, each half `s` standard deviations wide, cut at the ends; the default is uniform. Only Monte Carlo samples use the distribution: corners are the ends of the range |
| `low()`, `high()` | the `Adjustment` to the ends: `Factor(1 + low / 100)`, or `Offset(low)` of an absolute tolerance |
| `PartExt::with_tolerance(t)` | a tolerance on the value: the first argument of an `R`, `C` or `L` element, the DC value of a `V` or `I` element |
| `PartExt::with_param_tolerance(name, t)` | a tolerance on the parameter `name=value` of the elements (case-insensitively), e.g. one set by `with_spice_params`, or else of their `.model` |
| `SpicePartInfo::with_tolerance(t)`, `with_param_tolerance` | a tolerance given by a part type to all its instances; `PartExt` replaces it per instance |
| `SpiceNetlist::tolerances()` | the values with a tolerance (`Toleranced`: `instance`, `parameter`, `tolerance`), sorted by the instance path |
| `SpiceNetlist::with_matching(matching, values)` | the netlist with values that move together over their tolerance and differ only by `matching` (section 5.4) |
| `SpiceNetlist::vary(&variation)` | the netlist with each value changed by its `Adjustment` in the `Variation` (keyed by instance path and `Parameter`), the others nominal. A number is a factor, `Adjustment::Offset(x)` adds `x` |

The values are found when the SPICE netlist is made: `to_spice` reports `InvalidTolerance` with the
trace of the part if a value is not a number in the elements (an expression such as `{2*k}`, a
parameter that neither the elements nor their `.model` set, or the value of an element other than
`R`, `C`, `L`, `V` and `I`), or if the tolerance could not change what is simulated: the value is 0
and the tolerance in percent, or a parameter gives it in place of the first argument (`1k r=2k`,
where ngspice uses 2k; give `r` the tolerance). An absolute tolerance must not make the value of an
`R`, `C` or `L` element 0 or change its sign, also in `vary`, which panics. Every element of a part
gets the same adjustment: a part is one sample. An adjustment outside the tolerance is allowed (to
try a margin), but one for a value without a tolerance panics, listing the values with one, as it is
most likely a wrong instance path (section 5.3 is for values without one). The instance path, not
the reference, keys a value, so adding a part does not move the adjustments to another one.

A varied netlist is a plain netlist: the varied values are written as numbers (`10.1k` becomes
`10100`), and `vary` with no adjustments gives the same netlist. Each sample can be run, kept
(`CUPRITE_WIRE_KEEP_RUNS`, [`spice_netlist_usage.md`](spice_netlist_usage.md#51-results-and-failures)
section 5.1) and run again with `ngspice -b`, without the parameters and functions of a Monte Carlo
deck.

### 5.1 Values that are 0 nominally

A percentage of 0 is 0, so a quantity that is 0 nominally, such as an offset voltage or a
temperature coefficient, takes an absolute tolerance on a parameter set to 0:

```rust
use cuprite_wire::spice::{IndependentSource, variation::{Adjustment, Parameter, Tolerance, Variation}};

// The input offset voltage of an op-amp of `basic`, ±5 mV (`PARAM_VOS1` and `PARAM_VOS2` of `DualOpAmpSoic8`).
let offset = Tolerance::absolute(-5e-3, 5e-3);
let amp = OpAmpSot23::new("LMV321")
    .with_spice_params([(OpAmpSot23::PARAM_VOS, "0")])
    .with_param_tolerance(OpAmpSot23::PARAM_VOS, offset);
// A resistor of 1 % and ±100 ppm/K.
let r1 = Resistor0603::new("10k")
    .with_tolerance(Tolerance::percent(1.0))
    .with_spice_params([("tc1", "0")])
    .with_param_tolerance("tc1", Tolerance::absolute(-100e-6, 100e-6));
// In the test bench, the offset of an input whose model has no parameter for it.
let vos = IndependentSource::voltage(0.0).with_tolerance(offset);

let high = Variation::new().with("/amp", Parameter::Named(OpAmpSot23::PARAM_VOS.into()), Adjustment::Offset(5e-3));
```

The model of a vendor seldom has a parameter for its offset: put a source of 0 V with the tolerance
in series with an input instead, as `vos` above. A temperature coefficient changes nothing at the
nominal temperature of ngspice (27 °C), so run the samples `with_temperatures` (section 6).

A parameter of the `.model` of a part takes a tolerance too, also if the model is in a library, whether it
is 0 or not:

```rust
// The threshold of a 2N7002: 2.0 V in the model, 1.0 V to 2.5 V in the datasheet.
let q1 = Mosfet2N7002::new().with_param_tolerance("Vto", Tolerance::absolute(-1.0, 0.5));
```

The model must set the parameter, as its default is not known; `with_model_params` adds it. Each part
varies on its own, though they name the same model.

### 5.2 What a tolerance does not vary

The tolerance of a source varies its DC value, which `Op`, `Dc` and `Ac` use. A transient analysis
takes the waveform of a source that has one (`with_waveform`), which is not varied: whether the
tolerance is on its offset or its amplitude is not known. `to_spice` warns about such a source
(`ToleranceNotInTransient`). To vary a waveform, build the test bench with another one.

The tolerance of a part is separate from its E series (section 4) and from its `Value` field:
KiCad's `Tolerance` field is not read, as the official libraries have none and its format differs
between libraries.

### 5.3 Another value: "what if"

"Does it still work with 56 kΩ in place of 2.2 kΩ?" is not a question of tolerances: the other value is
not one the part may have. `SpiceNetlist::with_changed` sets a value or a parameter of a part for the
simulation, in its unit, whether it has a tolerance or not:

```rust
// A part of the outermost circuit, and one inside a subcircuit by its instance path (or as one of its
// `ProbePoints`).
let netlist = netlist
    .with_changed(&r_load, Parameter::Value, 56e3)?
    .with_changed("/voltage_loop/c_out", Parameter::Named("esr".into()), 0.5)?;
let corners = Samples::corners(&netlist);
```

| To simulate | Use |
|---|---|
| any value a part may have, for the worst case or a yield | a `Tolerance`, with `vary` or `Samples` (section 6) |
| a certain other value: an alternative part, a mistake in a document, a sweep of a parameter | `with_changed` |
| a value relative to the one the part has: a threshold 1 V higher, twice the leakage | `with_changed_by` |

The value is found as for a tolerance, and every element of the part gets it. A parameter of a
subcircuit that keeps its default is added to the element. One of a `.model` is changed for this part alone, in a
copy of the model, also if it is in a library. A tolerance stays and applies to the
new value: `Samples::corners` above takes ±1 % of 56 kΩ if the part has 1 %. The value is a number,
not a text: `56e3`, not `"56k"`.

`with_changed_by` takes a closure from the present value to the new one. The test then follows the library, where
a number copied from it would stay as it is when the library changes:

```rust
// The threshold of the model + 1 V.
let high = netlist.with_changed_by(&q1, Parameter::Named("Vto".into()), |vto| vto + 1.0)?;
```

Each element of the part gets the new value of its own one, and a parameter of a subcircuit that is not set starts
from its default in the `.subckt`. A parameter that the `.model` does not set has no known value, which is an error.

A part that is not there, a value or parameter that the part does not have (the error lists those that
can be changed), and 0 or a negative number for an `R`, `C` or `L` element are errors (`ChangeError`). For a
source with a waveform, only the DC value changes (section 5.2), which is a warning
(`ChangeNotInTransient`). The circuit, its netlist for KiCad and the ratings of the part stay as they were.

### 5.4 Values that move together

The resistors of a network, or two devices in one package, are each within 1 % but much closer to each other.
Varied independently, they make a result that depends on their ratio look far worse than it is. Give the parts the
tolerance of the datasheet as before, and say how well they match with `with_matching`:

```rust
// Four resistors of a network: 1 %, with ratios within 0.05 %.
let netlist = netlist.with_matching(Tolerance::percent(0.025), [&r1, &r2, &r3, &r4])?;
// In each instance of a subcircuit, by the instance paths.
let netlist = netlist
    .with_matching(Tolerance::percent(0.025), ["/left/r1", "/left/r2"])?
    .with_matching(Tolerance::percent(0.025), ["/right/r1", "/right/r2"])?;
```

Each value is then the nominal one × (1 + a deviation within the tolerance, the same for all) × (1 + a deviation within
the matching, of its own). For absolute tolerances (section 5.1) the deviations are added.

- **The matching is the deviation of one value, half of the one between two.** A ratio within ±0.05 % is a
  matching of ±0.025 %. Giving the number of the datasheet as it is errs on the strict side, and so does leaving out
  `with_matching`.
- The common-mode rejection of a difference amplifier of gain 1 with four resistors of 1 % is 34 dB at the worst
  corner if they are independent, and 66 dB with a matching of 0.025 %.
- What the values have in common is one more tolerance for `Samples` (section 6): four resistors make 2⁵ corners. In
  `sensitivities` it is a line of its own, `/r1 value, /r2 value in common ×0.99 / ×1.01: ...`
  (`Sensitivity::in_common`).
- For parameters, give the part with the parameter: the offsets of a dual op-amp, or the resistors of an array whose
  `.subckt` has a parameter for each:
  `[(&array, Parameter::Named("r1".into())), (&array, Parameter::Named("r2".into()))]`.
- The values must have the same tolerance. That, a value without one, a value matched twice, a single value and a
  matching wider than the tolerance are errors (`MatchingError`).

**Do not give an array one tolerance if it is one part with an `R` element for each resistor.** Every element of a part
gets the same adjustment, so the ratios stay exact and the result looks better than it is. Give the array a `.subckt`
with a parameter for each resistor instead, each with its tolerance, and match them. This is not reported, as the
elements of other parts do move together, such as the two sides of a potentiometer.

## 6. Corners and Monte Carlo

`Samples` makes the samples of an analysis over the tolerances of a netlist, and runs a closure on
the deck of each, in parallel. The closure adds the analyses, runs the deck and returns what to
check; the results come back in the order of the samples, each with its sample.

```rust
use cuprite_wire::spice::{analysis::Ac, variation::Samples};

let netlist = bench.build(&()).to_netlist()?.to_spice()?;
let samples = Samples::corners(&netlist).with_temperatures([-40.0, 25.0, 85.0]);
let results = samples.run(&netlist, |deck| {
    let out = deck.voltage("/OUT")?;
    let ac = Ac::decade(10, 100.0, 10e3).probe(&out);
    let response = deck.analysis(&ac).run()?.result(&ac)?.response(&out)?;
    let gain = response.gain_at(1e3).ok_or("1 kHz is outside the analysis")?;
    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(gain.db)
})?;
let (sample, low) = results.lowest_by(|db| *db);
assert!(*low > 20.6, "{low} dB at {sample}");
// #5 (corner) at 25 °C: /preamp/r_feedback value ×0.99, /preamp/r_ground value ×1.01
```

| Item | Meaning |
|---|---|
| `Samples::corners(&netlist)` | every combination of the low and high ends of the tolerances: 2ⁿ samples, at most `MAX_CORNERS` (1024, 10 tolerances) |
| `Samples::one_at_a_time(&netlist)` | each tolerance at its low end, then its high end, the others nominal: 2n samples, to see what the result is sensitive to |
| `Samples::monte_carlo(&netlist, count, seed)` | `count` samples, each value drawn from its tolerance and `Distribution` |
| `Samples::nominal()` | one sample with the nominal values |
| `Samples::from_variations(list)` | one sample for each `Variation` of your own |
| `chain(other)` | the samples followed by those of `other` (`Samples::nominal().chain(...)` to have the nominal one too) |
| `with_temperatures(list)` | every sample at each temperature (°C, `.temp`) |
| `threads(n)` | the number of threads, `available_parallelism` by default |
| `run(&netlist, closure)` | the closure on each `SpiceDeck`, returning `SampleResults` or the first `SampleError` |
| `run_with_worst_corners(&netlist, closure, metrics)` | the same, then the worst corners of each metric (section 6.1) |
| `Sample` | `index()`, `variation()`, `temperature()`, `deck(&netlist)`; its `Display` says how it was made and lists its adjustments |
| `SampleResults` | `iter()` (sample and result), `values()`, `lowest_by(metric)`, `highest_by(metric)`, `stats(metric)`, `chain(other)` (the results of two runs), and `sensitivities(metric)`, `worst_corners(metric)` (section 6.1), `limits()` (section 6.2) |
| `Stats` | `min`, `max`, `mean`, `std_dev` (n - 1), `quantile(q)` (linear between the sorted values), `count` |

The corners are the extremes when the result moves one way with each value, as it does for most
passive networks; a result with a maximum inside the ranges, such as a resonance tuned by two
values, needs Monte Carlo samples as well. Corners use the ends of the ranges whatever the
distributions; Monte Carlo samples use the distributions. A tolerance of ±0 is left out of both.

The parts of the test bench may have tolerances too, such as a load made by the same function as the
parts of the product. `retain_tolerances` gives the netlist with only some of them, to make the
samples from:

```rust
use cuprite_wire::naming::is_within;

let preamp = netlist.retain_tolerances(|t| is_within(&t.instance, "/preamp"));
let samples = Samples::corners(&preamp);
```

`is_within` compares whole names: `/preamp2/r1` is not in `/preamp`, as it would be with
`starts_with`.

The same seed gives the same Monte Carlo samples with the same version of the crate, so that a
failing sample can be run again; the samples may change between versions. A check that passes
with one seed and fails with another needs more samples or a wider margin, not a fixed seed. The
draw of a value depends only on the seed, the draw number and the value (instance path and
parameter): adding a part does not change the draws of the others.

The samples run on several threads, which suits `Ngspice`: each run is a process of its own.
`SharedNgspice` works too, but runs one deck at a time (the library is loaded once per process).
However many threads there are, only as many ngspice processes run at once as there are CPUs
([`spice_netlist_usage.md`](spice_netlist_usage.md#5-running-ngspice) section 5).

When the closure fails on a sample, `run` returns the first failing sample (by index) with the
error (`SampleError`, whose `Display` shows the sample), and does not start the samples left. A
panic in the closure is raised again with the sample in its message. To look at one sample alone,
take its deck with `sample.deck(&netlist)`: the varied netlist with its `.temp`, which can be
written and run with `ngspice -b` (or kept with `CUPRITE_WIRE_KEEP_RUNS`). A NaN metric in
`lowest_by`, `highest_by`, `stats` or `limits` panics, naming the sample.

If a few samples fail because ngspice does not converge, run the deck with `run_retrying` in the
closure ([`spice_netlist_usage.md`](spice_netlist_usage.md#32-simulator-settings-and-convergence)
section 3.2).

### 6.1 The worst corners with many tolerances

With more than 10 tolerances, `corners` would take too many samples. `run_with_worst_corners` changes
one value at a time first, then runs only the corners where every value is at its bad end for one of
the metrics in its list:

```rust
struct Response { gain: f64, cutoff: f64 }
let simulate = |deck: SpiceDeck| -> Result<Response, Box<dyn std::error::Error + Send + Sync>> { ... };

let results = Samples::nominal()
    .chain(Samples::one_at_a_time(&netlist))
    .with_temperatures([-40.0, 25.0, 85.0])
    .run_with_worst_corners(&netlist, simulate, &[&|r| r.gain, &|r| r.cutoff])?;
for sensitivity in results.sensitivities(|r| r.gain) {
    println!("{sensitivity}"); // /r1 value ×0.99 / ×1.01 at -40 °C: 10.9 / 11.1, nominal 11
}
let (sample, lowest) = results.lowest_by(|r| r.gain);
assert!(lowest.gain > 10.5, "{} at {sample}", lowest.gain);
```

The results are those of both runs, numbered through. The corners are only those of the metrics in the
list: give every metric that is checked afterwards.

- The two runs can be made apart, e.g. to look at the sensitivities before the second one, or to choose
  other samples from them: `run` the samples, `run` the `worst_corners(metric)` of the results, and join
  the results with `chain`.
- `worst_corners(metric)` makes two samples for each temperature, towards the lowest and the highest
  metric (more for a metric that is not monotonic, see below), which have their temperature already.
  At each temperature this is 2n + 1 samples for n tolerances, and 2 for each metric: 63 for 30
  tolerances and one metric.
- `sensitivities(metric)` lists the effect of each value (`Sensitivity`: `nominal`, `at_low`,
  `at_high`, `span()`), the largest first at each temperature: which parts are worth a tighter
  tolerance. `is_negligible()` is true for a value with hardly any effect: a span of 0, less than
  1/1000 of the largest one at the temperature, or less than a millionth of the nominal metric.
- Both need the nominal sample and those of `one_at_a_time` at the same temperatures, and panic
  without them. `nominal()` is chained before `with_temperatures`.

The result is the same as that of all the corners when each value moves the metric one way, whatever
the others are. Two cases are different:

- Both ends of a tolerance move the metric the same way (`is_monotonic()` is false, and the
  `Display` says so), e.g. the mistuning of a filter or the distance from a target. Which end is
  worse depends on the other values, so `worst_corners` makes every combination of the ends of such
  values, and the opposite corner has their nominal value. Such values may also reverse the effect
  of the others (the sum of two resistors passes the target, and a third one at its low end is no
  longer the worst), so each combination is made with the others at their bad ends and with all of
  them at the opposite ones. It panics if there would be more than `MAX_CORNERS` in one direction at
  a temperature. A negligible value may look like this from numerical errors alone: it is not
  combined, and the `Display` says `(negligible)` instead of `(not monotonic)`.
- The direction of a value depends on another one. This cannot be seen from one value at a time.

Take the value itself as the metric, not its distance from a target: `|r| r.gain` with a check of
the lowest and the highest, rather than `|r| (r.gain - 11.0).abs()`. It takes two corners instead
of up to 2ⁿ, and tells on which side the circuit fails.

Run Monte Carlo samples as well, and check that none is outside the worst corners:

```rust
let random = Samples::monte_carlo(&netlist, 200, 1).run(&netlist, simulate)?;
assert!(random.stats(|r| r.gain).min() >= lowest.gain);
```

Take the mean, the standard deviation and the quantiles of `stats` from such a run of Monte Carlo samples
alone: with corners among the results they are not those of the circuits made.

### 6.2 Limits of several metrics

A row of `assert!` stops at the first one that fails, and says nothing when all pass, not even that
one is close to its limit. `limits()` compares each metric with its limits and reports all of them:

```rust
let results = Samples::nominal()
    .chain(Samples::corners(&netlist))
    .chain(Samples::monte_carlo(&netlist, 100, 1))
    .with_temperatures([-40.0, 25.0, 85.0])
    .run(&netlist, simulate)?;
let report = results
    .limits()
    .at_least("gain", "dB", 20.6, |r| r.gain)
    .within("cutoff", "Hz", 1000.0..=1250.0, |r| r.cutoff)
    .report();
assert!(report.passed(), "{report}");
println!("{report}"); // the margins, with `cargo test -- --nocapture`
```

```text
limits: 1 of 2 metrics outside (315 samples; 97/100 Monte Carlo draws within all limits)
  metric  limits           nominal       lowest  highest  margin  draws
  gain    >= 20.6 dB       20.82         20.66   20.98    0.06    100/100
  cutoff  1000 .. 1250 Hz  1118 .. 1121  1012    1262     -12     97/100
error: cutoff is 1262 Hz at #1 (corner) at -40 °C: /c1 value ×0.95, /r1 value ×0.99
```

| Item | Meaning |
|---|---|
| `at_least(name, unit, low, metric)`, `at_most(name, unit, high, metric)`, `within(name, unit, low..=high, metric)` | a metric with its limits, which are allowed values themselves; the unit is `""` for a ratio |
| `report()` | the `LimitReport` |
| `LimitReport` | `passed()`, `items()`, `violations()`, `get(name)`, `samples()`, `draws()`; its `Display` is the table, then the sample of each value outside |
| `LimitItem` | `name`, `unit`, `low`, `high`, `nominal`, `lowest` and `lowest_at` (the sample), `highest` and `highest_at`, `draws`, `margin()`, `passed()` |

- `passed()` is true only if every sample is within every limit, random ones too. The draws are there
  to see how often a circuit would fail, not to accept some failures.
- `draws` counts the Monte Carlo samples only, because a corner has no probability. A draw is
  one circuit: it passes if it does at every temperature. The `draws()` of the report are those within
  all the limits at once, which may be fewer than for any metric alone.
- `nominal` needs `Samples::nominal()` among the samples, and is a range over the temperatures.
- With too many tolerances for `corners`, take `one_at_a_time` instead and run the samples, also the
  Monte Carlo ones, with `run_with_worst_corners` (section 6.1): the limits are then checked on the
  results of both runs.
- The names must differ, and a limit must be a finite number. A metric may be infinite, such as a gain
  margin without a crossing that the closure replaced with `f64::INFINITY`.

### 6.3 Other lists of cases

`Samples` varies the values of one netlist. For cases that change more than that, such as the load, the
supply voltage or the time of a fault, for which the test builds the circuit anew, `run_cases` runs a
closure on each of a list in parallel:

```rust
use cuprite_wire::spice::run_cases;

let cases = [("no load", 12.0, 0.0), ("full load", 12.0, 3.0), ("low supply", 9.0, 3.0)];
let outputs = run_cases(&cases, |(_, supply, load)| simulate(*supply, *load))?;
for ((name, ..), output) in cases.iter().zip(&outputs) {
    assert!(*output > 4.9, "{output} V at {name}");
}
```

The results are in the order of the cases. A case is any type with `Debug`, whose text tells which
one failed; a tuple with a `&str` gives it a name. For cases without `Debug`, such as those with
closures or parts, `run_cases_named(&cases, |case| case.name, |case| ...)` takes a closure that
names them. As with `Samples::run`, the first failing case (by index) is returned with its error
(`CaseError`), the cases left are not started, and a panic is raised again with the case in its
message:

```text
case #1 `("full load", 12.0, 3.0)` failed: ...
```

## 7. Ratings and stress

A part that works in the simulation may still dissipate more than it can, or see a voltage over
its rating. Give parts their maximum `Ratings`, and check what a transient analysis or an operating
point recorded against them, with a derating factor.

```rust
use cuprite_wire::spice::{
    analysis::Tran,
    stress::{Quantity, Ratings, StressCheck},
};

// A pulse-proof resistor: 0.25 W instead of the typical 0.1 W of `Resistor0603`.
let r_sense = c.instantiate_part(Named("r_sense", Resistor0603::new("1").with_ratings(Ratings::new().power(0.25))));

let netlist = bench.build(&()).to_netlist()?.to_spice()?;
let deck = netlist.deck();
let check = StressCheck::new(deck.netlist())?.derating(0.5).window(1e-3..);
let tran = Tran::new(1e-6, 10e-3).probes(check.probes());
let sim = deck.analysis(&tran).run()?;
let report = check.report(&sim.result(&tran)?)?;
assert!(report.passed(), "{report}");
let power = report.get(&r_sense, Quantity::Power).unwrap();
println!("{power}"); // R3 (/r_sense): power 0.0412 W on average is 16 % of the rating 0.25 W (peak ...)
```

| Quantity | What is compared | Elements |
|---|---|---|
| `Power` (W) | the average over the window (the peak for a `Dc` sweep) of the power of the elements: `@r[p]` of a resistor, the current times the voltage of a diode, the sum over the terminals of their current times their voltage for the others | `R`, `D`; `Q`, `M`, `J`, `Z`, `S`, `X` |
| `Voltage` (V) | the peak of the highest voltage of the pins minus the lowest: the voltage between the pins of a two-pin part (the reverse voltage of a diode), the supply span of an IC | any |
| `Current` (A) | the peak of the largest magnitude of the current of the elements, or of their terminals | `R`, `C`, `L`, `D`; `Q`, `M`, `J`, `Z`, `S`, `X` |
| `RmsCurrent` (A) | the RMS over the window (the peak for a `Dc` sweep) of the current of the element, or the terminal, where it is the largest | `R`, `C`, `L`, `D`; `Q`, `M`, `J`, `Z`, `S`, `X` |

| Item | Meaning |
|---|---|
| `Ratings::new().power(w).voltage(v).current(a).rms_current(a)` | the maximum ratings, each optional |
| `PartExt::with_ratings(r)` | ratings of an instance, each replacing the rating of the same quantity of its type |
| `SpicePartInfo::with_ratings(r)`, the `ratings` option of `kicad_part!` / `spice_part!` | ratings given by a part type to all its instances |
| `StressCheck::new(netlist)` | the check of the parts with ratings; `unrated()` lists the others |
| `StressCheck::for_parts(netlist, select)` | the check of only the parts whose instance path `select` accepts; `left_out()` is the number of the others |
| `for_quantities(select)` | check only the quantities `select` accepts (7.2, 7.3); `left_out_quantities()` is the number of ratings left out of each of the others |
| `derating(f)` | compare with `f` times the ratings (1 by default) |
| `window(range)` | the part of a `Tran` (or a `Dc`) to check, e.g. `1e-3..` to leave out the start-up |
| `probes()` | the probes to record in the `Tran`, `Dc` or `Op` |
| `report(&sweep)`, `report_op(&op)` | the `StressReport` of the result |
| `StressReport` | `items()`, `violations()`, `passed()`, `get(instance, quantity)`, `unrated()`, `left_out()`, `left_out_quantities()`; its `Display` lists the quantities over their limits with where the parts were instantiated |
| `StressItem` | `instance`, `ref_name`, `quantity`, `value` (compared), `peak`, `peak_at`, `rating`, `limit` (rating × derating), `trace`, `passed()`, `ratio()` |

The parts of `cuprite_wire::basic` have **typical** ratings, which a real part may not have:
0.1 W and 75 V for `Resistor0603`, 25 V for `Capacitor0603`, 0.2 A for `Inductor0603`,
0.4 W, 75 V and 0.15 A for `DiodeSod123`, 5 V and 20 mA for `Led0603`, 5.5 V for `OpAmpSot23` and
32 V for `DualOpAmpSoic8`. Override them with the ratings of the part you use
(`with_ratings`). The other parts have none until they are given some.

A rating of a quantity that an element of the part does not have, such as the power of a capacitor
or the current of a source, is reported by `to_spice` as `InvalidRating` with the trace of the part. The
voltage works for any part. It counts the pins that the model leaves out too (`with_unused_pins`,
`with_ignored_pins`, those that no line of a `with_behavioral` names), such as a supply that a simple model of an
op-amp does not need, if an element of another part is on their net. Pins of the type `no_connect` do not count.

The ratings are those of the part, not of its model: they stay when `with_spice` or `with_behavioral`
([`circuits.md`](circuits.md#21-overriding-an-instance) section 2.1) replaces the SPICE description of an
instance, except for the quantities that the new description has a rating of. A rating of the part that
the new elements cannot be checked for, such as the power of a `B` element, is left out, with the warning
`RatingsNotMeasured` of `to_spice`. Give such elements as lines with `with_behavioral`: the power and the
currents are then measured at the pins (section 7.1).

A part without ratings is not checked, and the report lists it (`not checked (no ratings): ...`),
so a part is not passed by mistake; the sources and ideal parts of a test bench appear there too.

### 7.1 Transistors, switches and subcircuit models

The power and the current of transistors (`Q`, `M`, `J`, `Z`), switches (`S`) and subcircuit models
(`X`: ICs, power MOSFETs of a manufacturer) are measured at their terminals. If such a part has a
power, current or RMS current rating, its netlist has a 0 V source in series with each pin:

```rust
let q1 = c.instantiate_part(Named("q1", Mosfet::new().with_ratings(Ratings::new().power(2.0).current(12.0).voltage(60.0))));
```

```text
VMQ1_sense1 /SW MQ1_sense1 0
...
MQ1 MQ1_sense1 MQ1_sense2 MQ1_sense3 irf540
```

The sources do not change the simulation, and `SpiceDeck::current` does not find them; an `.ic` or
`.nodeset` of a net is also written for the nodes behind them. What they measure:

- The power is what goes into the part and does not come out: of a linear regulator, the input power
  less the output power. The average over whole periods is the dissipation. The **peak** also has
  the power that charges the capacitances of the part and comes back later, so it is higher than the
  dissipation at that moment, and can be negative at others.
- The current is the one of the pin where it is the largest, e.g. the drain or the source of a
  MOSFET including its body diode, or the supply or the output of an IC.
- A pin that is not electrical, such as the junction temperature (`Tj`) of some power MOSFET models,
  counts like the others: do not rate the power of a part with such a pin.

### 7.2 Checking some of the parts

`StressCheck::for_parts` checks some of the parts: without those of the test bench, with fewer
vectors recorded, or with a derating or a window for each group of parts. Select a subcircuit with
`naming::is_within`, as `starts_with("/amp")` would also accept `/amplifier/r1`. The report says
how many parts were left out (`not checked (left out): 12 parts`), and a selection without any part
panics, as the check of a misspelled path would always pass:

```rust
let in_output = |part: &str| is_within(part, "/buck/output");
let output = StressCheck::for_parts(deck.netlist(), in_output)?.derating(0.8);
let others = StressCheck::for_parts(deck.netlist(), |part| !in_output(part))?.derating(0.5);
let tran = Tran::new(1e-7, 2e-3).probes(output.probes()).probes(others.probes());
```

`for_quantities` selects the quantities in the same way. Together they accept a known excess of one
quantity of one part, here an RMS current up to 1.8 times the rating that the prototype has to
confirm, while everything else keeps its limit. `derating(1.8)` on the whole part would also relax
its voltage:

```rust
let is_c_in = |part: &str| part == "/buck/c_in";
let is_rms = |quantity| quantity == Quantity::RmsCurrent;
let accepted = StressCheck::for_parts(deck.netlist(), is_c_in)?.for_quantities(is_rms).derating(1.8);
let c_in = StressCheck::for_parts(deck.netlist(), is_c_in)?.for_quantities(|q| !is_rms(q)).derating(0.8);
let others = StressCheck::for_parts(deck.netlist(), |part| !is_c_in(part))?.derating(0.8);
```

The report says what was left out (`not checked (left out): 12 parts, RMS current of 1 part`), and a
selection without any rating panics.

### 7.3 Averages and peaks

Power is compared on average, as the power rating of a resistor is for a continuous load; the
peak is in the report (`peak`, `peak_at`), and a part rated for pulses can be checked against it
in the test. Voltage and current are compared at their peaks. A current rating that is a matter of
heat is an RMS value: give the ripple current of an electrolytic capacitor, or the continuous
current of an inductor or a shunt, as `rms_current`, and the current that breaks or saturates the
part at once as `current`; a part can have both. The average and the RMS are those of the window,
so let it start after the start-up and cover whole periods. The report of an operating point
compares the values at that point. Each point of a `Dc` sweep is an operating point the circuit can
stay at, so its power and its RMS current are compared at the peak too, and `peak_at` is the swept value.

**The first points of an analysis with `uic`** can jump far above anything the circuit does, if the
initial values do not fit together: an inductor that starts without a current in series with a current
source gives hundreds of volts for some nanoseconds. The report still fails, as a real inrush looks the
same, but has a note where a voltage or a current is over its limit only there. Correct the initial
conditions, or leave these points out with `window(1e-6..)`.

**A single event**, such as an inrush or a turn-off, has no whole periods. The RMS current and the
average power over a short window around it are far above those of the continuous load, and cannot be
compared with a continuous rating. Leave them out of the check of that run, and check them in a run
of the steady state; compare the event with the pulse ratings of the datasheet (`peak`, an I²t or a
single pulse energy) in the test:

```rust
let continuous = [Quantity::RmsCurrent, Quantity::Power];
let check = StressCheck::new(deck.netlist())?.for_quantities(|q| !continuous.contains(&q));
```

### 7.4 Device parameters

The power and the current of `R`, `C`, `L` and `D` are device parameters (`@r1[p]`, `@d1[id]`),
which ngspice records only when they are saved before the analysis: a deck writes
`save all <vectors>` before an analysis with such a probe. Probe one yourself with
`SpiceDeck::device_parameter(part, parameter)`, e.g. `deck.device_parameter(&q1, "ic")` for the
collector current of a transistor. Do not use the power of a MOSFET (`@m1[p]`) while it switches:
for a `VDMOS` model, ngspice 44.2 gives several times the real one.

### 7.5 Over the tolerances

The check runs in the closure of `Samples::run` (section 6) like any other analysis, to check the
stress over the tolerances:

```rust
let results = Samples::corners(&netlist).run(&netlist, |deck| {
    let check = StressCheck::new(deck.netlist())?;
    let tran = Tran::new(1e-6, 10e-3).probes(check.probes());
    let report = check.report(&deck.analysis(&tran).run()?.result(&tran)?)?;
    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(report)
})?;
for (sample, report) in results.iter() {
    assert!(report.passed(), "{sample}\n{report}");
}
```

## 8. Netlist snapshots

The tests above check what a circuit does; a snapshot shows what it is. `Netlist::snapshot()` writes
the netlist as a normalized text: one block for each component, by instance path, with its
reference, value, footprint, symbol, flags and fields, and one block for each net with its net
classes (`class H_PWR`, if it has any) and the pins on it, one per line. Nothing in it depends on
UUIDs or on the order the circuit was described in, and a pin is named by the instance path of its
component, not by its reference, which shifts when a part is added. Committed next to the code, the
snapshot turns the `git diff` of a pull request into a review of the circuit change: a changed value
is one line, a moved pin a line out of one net and into another, a renamed net one line.

```text
# cuprite_wire netlist snapshot 1

component /preamp/r_feedback R4
  value 100k
  footprint cuprite_basic:R_0603
  symbol cuprite_basic:R
  description "Resistor (cuprite_wire basic library)"

net /AMP
  /filter/r1 1
  /preamp/amp out
  /preamp/r_feedback 1
```

`assert_matches` compares the netlist with a committed snapshot in a test, and fails with the
difference until the snapshot is updated:

```rust
#[test]
fn board_snapshot() {
    let netlist = board().build(&()).to_netlist().unwrap();
    netlist.snapshot().assert_matches(concat!(env!("CARGO_MANIFEST_DIR"), "/board.snapshot"));
}
```

```sh
CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 cargo test board_snapshot   # write or update the file
```

The message lists the changes, here of an RC filter whose capacitor was changed, marked DNP and
moved from `OUT` to `IN`, with `OUT` renamed to `FILTERED`, and of one with a load resistor
added before the filter (which shifted the reference of the filter's resistor):

```text
the netlist differs from the snapshot .../board.snapshot; run with CUPRITE_WIRE_UPDATE_SNAPSHOTS=1 to update it if the change is intended
~ component /c (C1)
    value: 100n -> 1u
    dnp: (none) -> (set)
    field:MPN: (none) -> X
~ net /OUT -> /FILTERED
~ pin /c 1: /OUT -> /IN
```

```text
+ component /r2 (R1) value 100k, footprint Resistor_SMD:R_0603_1608Metric, symbol Device:R
    1: /OUT
    2: GND
only the reference, or an automatic net name, changed:
~ component /r (R1 -> R2)
```

Adding a part shifts the references of those after it, and the names of unnamed nets that are made of
them (`Net-(R1-Pad2)`). These changes are listed last, so that they do not hide the others. To avoid
them, build the circuit with the references of its snapshot ([`circuits.md`](circuits.md#41-references)
section 4.1).

| Item | Meaning |
|---|---|
| `Netlist::snapshot()` | the `NetlistSnapshot` of the netlist; `Display` writes the text |
| `NetlistSnapshot::parse(text)` (`FromStr`) | reads the text (`SnapshotParseError` with the line); blank lines and `#` comments are ignored, `\r\n` is accepted |
| `components`, `nets`, `component(path)`, `net(name)`, `net_of(&pin)` | the content: `SnapshotComponent { path, ref_name, properties }`, `SnapshotNet { name, classes, pins }`, `PinRef { component, pin }` |
| `assert_matches(path)` | panics with the difference if the file differs (compared by content, not by text: the order of the properties does not matter), is missing or cannot be read; with `CUPRITE_WIRE_UPDATE_SNAPSHOTS` set (not `0`) writes the file instead |
| `old.diff(&new)` | the `NetlistDiff`: `added`, `removed`, `changed` (`ComponentChange` with the old and new reference and the `PropertyChange`s), `renamed_nets`, `added_nets`, `removed_nets`, `changed_classes` (`NetClassChange` with the old and new net classes), `moved_pins` (`PinMove` with the old and new net); `renumbered()`, the changes with another reference; `is_empty()`; `Display` writes the summary above |

Components are matched by instance path. Nets are matched first by their pins (a net with the same
pins under another name is renamed: an unnamed net `Net-(R1-Pad2)` whose reference shifted, or a
net whose label was changed), then by name, and the rest by the pins they share, each with the
net it shares the most pins with when that net does too. A pin whose net is not the match of its
old net is moved; the pins of added and removed components are listed with them.

The snapshot has what the KiCad netlist describes: the value of every part, and the footprint,
symbol, datasheet, description, flags (`dnp`, `exclude_from_bom`, `exclude_from_board`) and fields
of the parts with KiCad information. The `Sim.*` fields are left out, as `Sim.Library` is an
absolute path that differs between machines; the simulation models, tolerances and ratings are
not in it either. The pins of a unit that is not placed
([`circuits.md`](circuits.md#32-parts-with-several-units) section 3.2) are on no net.

Documents outside the code (layout instructions, a test plan) name parts by their references. After a
change that shifted them, `renumbered()` gives the old and the new ones, from the snapshot of the
revision the document was written for, as `git show v1:board.snapshot > old.snapshot` writes it:

```rust
use cuprite_wire::netlist::NetlistSnapshot;

let old = NetlistSnapshot::parse(&std::fs::read_to_string("old.snapshot")?)?;
let diff = old.diff(&board().build(&()).to_netlist()?.snapshot());
for change in diff.renumbered() {
    println!("{} -> {}  {}", change.old_ref, change.new_ref, change.path);
}
```

Replace the references in one pass: after `R1 -> R2`, a second replacement `R2 -> R3` would change the
same one again. A part without a name of its own has a path that counts (`R#1`), which shifts as the
reference does, so parts added before it are not told from it: name the parts
([`circuits.md`](circuits.md#4-instance-names) section 4).

The test makes a pull request that changes the circuit without its snapshot fail. To show the
difference in the pull request itself, a workflow can run the test and post the message, e.g. in
GitHub Actions (a job of a workflow run `on: pull_request`; an example, this repository does not
run it):

```yaml
snapshot:
  runs-on: ubuntu-latest
  permissions:
    contents: read
    pull-requests: write # for `gh pr comment`
  steps:
    - uses: actions/checkout@v7
    - name: Check the netlist snapshot
      shell: bash # sets `pipefail`: without it the step has the status of `tee` and never fails
      run: cargo test --example sensor_frontend board_snapshot 2>&1 | tee snapshot.log
    - name: Comment the difference
      if: failure()
      run: gh pr comment ${{ github.event.pull_request.number }} --body-file snapshot.log
      env:
        GH_TOKEN: ${{ github.token }}
```

The token of a pull request from a fork is read-only whatever `permissions` says, so the comment
fails there; the check itself still works, and the message is in its log.

The example `sensor_frontend` commits its snapshot as
[`examples/sensor_frontend/board.snapshot`](https://github.com/hyranno/cuprite_wire/blob/main/examples/sensor_frontend/board.snapshot)
(the test `board_snapshot`).

## 9. Power budget

For a board on a battery, `PowerBudget` tells the average current of the supplies, and the parts that take it:

```rust
use cuprite_wire::spice::{SpiceOptions, analysis::Tran, power::{PowerBudget, battery_life_hours}};

let deck = netlist.to_spice_with(&SpiceOptions::new().measure_power())?.deck();
let budget = PowerBudget::new(deck.netlist())?.window(1.0..2.0); // the second period of 1 s
let tran = Tran::new(1e-3, 2.0).probes(budget.probes());
let report = budget.report(&deck.analysis(&tran).run()?.result(&tran)?)?;
assert!(report.warnings().is_empty(), "{report}");

let average = report.supply(&battery)?.average_current;
assert!(battery_life_hours(0.8 * 0.22, average) > 24.0 * 30.0, "{report}");
assert!(report.part(&divider)?.share < 0.05, "{report}");
assert!(report.subcircuit("/sensor")?.average < 50e-6, "{report}");
println!("{report}");
```

```text
power: 0.00157 W supplied on average from 0.1 s to 0.2 s
supplies:
    0.00157 W  100.0 %  V1 (/cell), 4.242e-4 A
parts:
   0.001213 W   77.3 %  U1 (/mcu)
   2.886e-4 W   18.4 %  B1 (/ldo)
   3.423e-5 W    2.2 %  R1 (/sense/top)
   3.423e-5 W    2.2 %  R2 (/sense/bottom)
          0 W    0.0 %  2 parts below 0.1 % each
balance:
 -8.275e-11 W   -0.0 %  stored in capacitors and inductors
  2.506e-15 W    0.0 %  not accounted for
```

The currents of the ICs have to be in the simulation: the models of the manufacturers often have the quiescent
current, simple ones do not. For a co-simulated microcontroller give its device a supply pin, and its current in
each mode ([`firmware.md`](firmware.md#6-the-current-in-each-power-mode) section 6). The example
[`sleep_power_budget`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/sleep_power_budget.rs)
is the board of the table above.

| Item | Meaning |
|---|---|
| `SpiceOptions::measure_power()` | measures the transistors, switches and subcircuits at their pins, with 0 V sources as for the ratings (section 7.1). `PowerBudget::new` fails if a circuit with such parts is made without it |
| `window(range)` | the time to average over: whole periods after the start-up |
| `tolerance(fraction)` | the fraction of the supplied power from which there are warnings (0.05 by default) |
| `allow_delivery(part)` | a part that is a supply although it is no source of SPICE, such as a model of a battery |
| `supply(&source)`, `supplies()` | `SupplyPower` of a voltage source: `average_current`, `average_power`, `charge` and `duration` of the window |
| `part(&part)`, `parts()` | `PartPower`: `average` (negative if the part delivers power), `share` of the supplied power, `stored`, `measured` |
| `subcircuit(path)` | the sum over the parts in a subcircuit instance |
| `supplied()`, `stored()`, `unaccounted()` | the balance |
| `in_series()` | the power of the resistances added with `SpiceNetlist::with_series` ([`spice_netlist_usage.md`](spice_netlist_usage.md#36-what-is-not-simulated-the-layout) section 3.6), also part of the balance |
| `warnings()` | what may be wrong with the numbers; also at the end of the `Display` |

The warnings are found by comparing what the supplies deliver with what the parts take:

- `Stored`: the capacitors and inductors store or release more than 5 %. The window has the start-up in it, or is
  not a whole number of periods.
- `Delivers`: a part that is no source delivers power, such as an op-amp whose simple model drives its output from
  nowhere, or a co-simulated device without a supply pin. The real part takes this from the supply, so the
  current of the battery is too low.
- `Unaccounted`: the rest. ngspice does not tell the power of transmission lines (`T`) and XSPICE code models (`A`);
  the report lists such parts.

Sources of the test bench that deliver power, such as a signal generator, count as supplies in `supplied()` and in
the shares. A battery that is charged is among the parts.

**A long period** needs no long simulation. Simulate one wake-up until the capacitors are charged again, and take the
current of the sleep from a window in which nothing else happens:

```rust
let awake = budget.clone().window(1.0..1.5).report(&result)?;
let asleep = budget.window(1.9..2.0).report(&result)?;
let sleep_amps = asleep.supply(&battery)?.average_current;
let average = awake.supply(&battery)?.average_current_every(3600.0, sleep_amps); // once an hour
```

`battery_life_hours(capacity_ah, amps)` is the capacity divided by the current. The self-discharge, and the capacity
lost to the cold, to pulses of current and to the voltage at which the board stops, are not in it: give it the
capacity that is left.
