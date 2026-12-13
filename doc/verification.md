# Verifying a Circuit by Simulation

This document explains how to check a circuit's behavior in tests: measuring waveforms and
asserting on the measurements. It builds on test benches and the typed analyses of
[Exporting a SPICE netlist and simulating](spice_netlist_usage.md) (section 3); read that first.
A complete example is `examples/sensor_frontend/` (`cargo test --example sensor_frontend`).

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
let result = deck.analysis(&tran).run()?.result(&tran)?;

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
- **Periodic signals**: `period` averages the time between the first and the last rising
  crossing; the crossings themselves show the jitter.

### 1.3 Errors and `None`

`SweepResult::signal` fails (`SimulationError::Analysis`) for a probe the analysis does not
record, for a value that is not finite, and for a scale that decreases: a `Dc` sweep with a
negative step. Sweep up to measure it. `Signal::new(scale, values)` makes a signal from other
values, with the same checks.

A measurement whose event does not happen (no crossing of the level, a single rising crossing for
a period, a signal ending out of the band) returns `None`, so a test states what it expects with
`unwrap` or `expect` and fails with the measurement that was missing.

### 1.4 Why not `meas`

`meas` commands in the deck (`SpiceDeck::control`) still work, but the results of the typed
analyses are read one way, from `wrdata` files, and measured in Rust: a measurement can then use
any probe (also a voltage between two nodes, which `meas ... WHEN` does not take), runs on both
backends and with co-simulation models alike, and can be repeated on the same result with other
windows without running ngspice again.
