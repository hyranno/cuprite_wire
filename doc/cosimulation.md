# Co-simulation with Rust Models

This document explains how to simulate a circuit together with a model of a device that reads and
drives it: a Rust model, such as the control logic of a microcontroller's firmware (sections 1-5),
or a digital model compiled into a shared library, such as an HDL design (section 6).
Rust models need the `shared-ngspice` feature and the ngspice shared library (`libngspice0`), which is
not used to run them without a circuit (section 2.3); see
[`spice_netlist_usage.md`](spice_netlist_usage.md) for test benches and running ngspice. A complete
example is
[`examples/pwm_dac_feedback.rs`](https://github.com/hyranno/cuprite_wire/blob/main/examples/pwm_dac_feedback.rs)
(`cargo run --example pwm_dac_feedback --features shared-ngspice`).

## 1. Overview

```rust
use cuprite_wire::spice::{
    cosim::{DeviceIo, DeviceModel, DeviceModels, DevicePins},
    digital::{InputCharacteristics, Level, OutputCharacteristics},
};

#[derive(DevicePins)]
struct Mcu {
    button: InputCharacteristics,
    led: OutputCharacteristics,
}

struct Firmware;

impl DeviceModel for Firmware {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        // Mirror a button to an LED.
        let pressed = !io.read(Mcu::BUTTON);
        io.set(Mcu::LED, Level::from(pressed));
    }
}

let mcu = Mcu {
    button: InputCharacteristics::cmos(3.3),
    led: OutputCharacteristics::cmos(3.3),
};
let mcu = bench.instantiate_part(Named("mcu", mcu.device("mcu")));
// ... connect mcu.button, mcu.led and mcu.gnd, add a transient analysis ...
let mut firmware = Firmware;
let simulation = deck.run_with(DeviceModels::new().with("mcu", &mut firmware))?;
```

- `#[derive(DevicePins)]` declares the pins of the device, a simulation-only part, and
  `.device(name)` makes it. The type of a field says what the pin is (section 1.1). The pins are then
  fields in the circuit (`mcu.led`) and constants in the model (`Mcu::LED`), which the editor
  completes; a misspelled pin, or driving an input, is a compile error. `gnd` is the reference of the pin
  voltages.
- A `DeviceModel` is the behavior: `step(&mut self, io)` is called at every accepted time point of
  the transient analysis, from its first point on: time 0, or one small time step after it with
  `uic` (section 2). The models need all the points ngspice computes: `tran` with a `tstart` and
  `option interp` are `SimulationError::Cosimulation`. The commands of the background thread
  (`bg_run`, ...) are not supported (`SimulationError::SharedLibrary`).
- `deck.run_with(DeviceModels::new().with(name, &mut model))` runs the deck in the shared library
  (`SharedNgspice::new(path).run_with(...)` for another library file) and returns the same
  `Simulation` as `run()`. Models are bound to devices by name. Every device needs a model and every
  model a device; a mismatch is `SimulationError::Cosimulation`.
- `SimulationError::Cosimulation { reason, dir }` says what is wrong. Once the run has started,
  the run directory is kept (with `deck.cir` to reproduce the run) and `dir` names it. This error
  is reported even if ngspice failed too, since it usually explains the failure.

### 1.1 The pins of a device

| Type of the field | Pin |
|---|---|
| `InputCharacteristics` | an input, digital or analog |
| `OutputCharacteristics` | an output |
| `(OutputCharacteristics, InputCharacteristics)` | bidirectional: a GPIO, an open-drain line |
| `ControlCharacteristics` | a control (section 2.2) |
| `SupplyCharacteristics` | a supply (section 2.4) |
| an array, `[InputCharacteristics; 4]` | a bus: the field `address` has the pins `address0` to `address3` |

- The characteristics are values, so they can depend on what is known at run time, such as the supply.
- An array is an array in the circuit (`sram.address[2]`) and in the model (`Sram::ADDRESS`, for
  `read_bus` and `set_bus`). Its length is a literal.
- The names of the pins are those of the fields, without `r#`, and are used in the netlist and the messages.
  They are ASCII letters, digits and `_`, unique case-insensitively, and not `gnd` or `ref` (nodes of the
  generated subcircuit).
- A constant is looked up by its name. That of another device panics in the run, unless the device has a pin
  with this name too; the pin at the same position is never taken instead.

**Pins known only at run time** are added to a `CosimDevice` by name, and given by name everywhere: as strings,
or by `PinIndex` (section 2). A wrong name or direction is then a panic in the run.

```rust
let mut mcu = CosimDevice::new("mcu").output("led", OutputCharacteristics::cmos(3.3));
for channel in 0..channels {
    mcu = mcu.input(&format!("adc{channel}"), InputCharacteristics::cmos(3.3));
}
let mcu = bench.instantiate_part(Named("mcu", mcu)); // mcu["led"], mcu["adc0"], mcu[CosimDevice::GND]
```

`.input`, `.output`, `.bidirectional(pin, output, input)`, `.control` and `.supply` add the pins of the table. The names
are taken for a declared device too (`io.set("led", ...)`, `mcu["led"]`).

## 2. Writing a model

`DeviceIo` gives the model the state of the pins at the accepted point:

| Method | |
|---|---|
| `time()` | the time of the point, in seconds |
| `is_first_point()` | whether this is the first point of the transient analysis (time 0, or just after it with `uic`) |
| `voltage(pin)` | the voltage of the pin relative to `gnd` (an analog input) |
| `read(pin)` | the level an input reads, with its thresholds and hysteresis |
| `rose(pin)` / `fell(pin)` | whether the input changed to high / low since the accepted point before |
| `read_bus(pins)` | the levels of the inputs as a `u32`, the first pin as bit 0 |
| `set(pin, Level)` | drives an output `Low`, `High` or `HiZ` |
| `set_voltage(pin, volts)` | drives an output to a voltage between its `low` and `high` levels (a DAC), or sets a control (section 2.2) |
| `set_bus(pins, value)` | drives the outputs to the bits of `value`, the first pin as bit 0 |
| `set_supply_current(pin, amps)` | sets the current the device draws from a supply (section 2.4) |
| `wake_at(time)` | asks for an accepted point at `time` |
| `levels_settle_at()` | when the edges of the levels set in this step end, from which the other models read them (`None` if no level changes) |
| `warn(message)` | gives a warning, which a test reads in the result of the run |

A pin is given by its constant (section 1.1), by its name (case-insensitive) or by a `PinIndex`:

```rust
#[derive(DevicePins)]
struct Sram {
    cs: InputCharacteristics,
    address: [InputCharacteristics; 4],
    data: [OutputCharacteristics; 8],
}

impl DeviceModel for SramModel {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.fell(Sram::CS) {
            let address = io.read_bus(Sram::ADDRESS) as usize;
            io.set_bus(Sram::DATA, u32::from(self.memory[address]));
        }
    }
}
```

A name is looked up among the pins at every call; a model with many pins given by name can look them up
once, with `CosimDevice::pin_index(name)` before the device is put in the circuit or
`DeviceIo::pin_index(name)` in `step`.

- **Change state only in `step`.** ngspice also evaluates the outputs at trial time points it may
  reject; the outputs follow what `step` set, so a rejected point cannot change the model.
- **Outputs change at accepted points.** A change set in `step` starts at the time of that point,
  with the edges of the pin's `OutputCharacteristics` (the rise and fall times scaled to the swing;
  changes to and from `HiZ` switch the output resistance). The library asks ngspice for a time point
  at the end of each edge.
- **Ask for the times you need.** Between accepted points the model is not called. A clock, a
  timer or a sampling instant needs `wake_at(time)` (a breakpoint of ngspice), or the change lands
  on whatever point comes next. Times at or just before the stop time of the analysis (less than a
  billionth of it) are not asked for: ngspice would lose its point at the stop time and fail
  (`peripherals::reached` and `wait_over` take them as reached at the stop time). The stop time is read from the
  `tran` commands of the deck. Reacting to an input happens at the first accepted point after it
  crosses the threshold, so the reaction time depends on the time step (`tran <step>`, `.options`).
  `rose` and `fell` compare the reads of two accepted points, so they report an edge at that
  point too; a pulse shorter than the time between two points can be missed.
- Outputs start `Low` and bidirectional pins `HiZ` until the model sets them. The operating point
  before each transient analysis is computed with these levels. The other analyses (`op`, `ac`, `dc`)
  do not call the models and see these levels too, not those a transient analysis before them ended
  with. In an `ac` analysis only a control is as in its operating point: ngspice takes the switch of
  an output as open there (and in `noise`), so the output does not load its node. The run gives a
  warning for it ([`verification.md`](verification.md#15-warnings-of-a-run) section 1.5).
- With `uic` (`Tran::with_uic`, for a circuit whose operating point does not converge), ngspice gives no point
  at time 0: the first point is one small time step after it (0.1 ns for `tran 10n 1.1u uic`), where the
  voltages have moved from the initial ones by this step. The models start there, with `is_first_point()`
  true, and the outputs are as they start until then. Test for the start with `is_first_point()`, not with
  `time() == 0.0`. `Periodic`, `Pwm` and the firmware runners of
  [`firmware.md`](firmware.md#2-running-the-firmware-firmware-and-asyncfirmware) do what is due at time 0 at
  this point, and keep the times counted from 0.
- A run with several transient analyses starts each from time 0 with the pins as above. The model
  is not reset: reset its state when `io.is_first_point()` is true. `Periodic` and `Pwm` start
  over by themselves, and `Firmware` of `cuprite_wire_embedded_hal` drives the outputs the firmware
  has set to their levels again (the firmware's own state is kept).
- The models read the voltages of the pins from the results of the analysis. A `save` command that
  leaves out the node of a pin (or of `gnd`) makes `run_with` return
  `SimulationError::Cosimulation`, and the models are not called.
- A panic in a model (e.g. an `assert!` or an unknown pin name) is resumed by `run_with` after the
  run, so it fails the test as usual. The analysis still runs to its end, without calling the
  models: the outputs of all devices go back to the levels they start with.
- A model cannot run another deck with `SharedNgspice` in its `step`: the library runs one deck at a
  time, and the model is in it. That is `SimulationError::SharedLibrary`; use `Ngspice` there. A model
  waiting for another thread that runs a deck with the library never goes on.
- **Warn of what is wrong but does not stop the model**, such as a chip used against its datasheet
  (an access during its write cycle), with `io.warn("...")`. The warnings are in
  `Simulation::warnings()` after those of ngspice, as `the device "eeprom" at 1.2e-3 s: ...`, so a
  test that checks that there are none finds them
  ([`verification.md`](verification.md#15-warnings-of-a-run) section 1.5). If the run ends with
  `SimulationError::Cosimulation`, they are in its message. The same message of a device is given
  once per run, at its first time, so `warn` can be called at every point; leave values that change out
  of the message, as only the first 20 different ones of a device are kept, with the number of the
  others. After a panic there is no result to read: each warning is also logged at once
  (`log::warn!`), which a logger shows.

### 2.1 One model for several devices (peers)

At an accepted point the voltages of all pins are read first, then the models are called in the
order of the devices in the netlist. A model sees what the other models set at the next accepted
point, since the change is in the circuit from this point on. Two devices that talk to each other
without the circuit in between, such as a microcontroller and an ADC or DAC chip on an SPI bus
modeled at the level of transactions, then lag one point behind each other, one way or the other
depending on the order.

`DeviceModels::with_peers(name, peers, model)` gives one model the pins of other devices, its
*peers*, which have no model of their own. In `step` the model takes the pins of a peer out with
`DeviceIo::take_peer(name)`, reads and drives them through `Peer::io()` (a `DeviceIo` as the
peer's own model would have, `wake_at` included), and gives them back with
`DeviceIo::return_peer(peer)` before `step` returns:

```rust
impl DeviceModel for Board {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if self.timer.due(io) {
            let mut adc = io.take_peer("adc");
            let mut dac = io.take_peer("dac");
            let volts = adc.io().voltage(Adc::AIN); // the input at this point
            dac.io().set_voltage(Dac::OUT, self.control(volts)); // from this point on
            io.return_peer(adc);
            io.return_peer(dac);
        }
    }
}

let models = DeviceModels::new().with_peers("mcu", &["adc", "dac"], &mut board);
```

The peer is moved out, not borrowed, so the model can hand it to the parts of itself that drive it
(the model of each chip) while it uses its own pins. Changes of all the devices of a model take
effect at the same point, whatever their order in the netlist.

`run_with` returns `SimulationError::Cosimulation` for a peer that is not in the circuit, has a
model of its own, or is a peer of two models. A peer not given back by the end of `step` is a panic
of the model.

### 2.2 Values changed during the run (controls)

A control is a pin that is an ideal voltage source, set by the model to any value: a parameter of
the circuit that changes while it runs, such as the voltage of a supply, a value in the expression
of a behavioral source (`B` element) or the control of a switch (`S` element, e.g. a jumper).

```rust
#[derive(DevicePins)]
struct Panel {
    vbat: ControlCharacteristics,
    jumper: ControlCharacteristics,
}

let panel = Panel {
    vbat: ControlCharacteristics::new(100e-6).with_initial(3.7),
    jumper: ControlCharacteristics::new(10e-6),
};
// ... connect the pin `vbat` to the supply, `jumper` to the control of a switch ...

impl DeviceModel for PanelModel {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if let Some(volts) = self.new_battery_voltage() {
            io.set_voltage(Panel::VBAT, volts);
        }
    }
}
```

- The control starts at its initial voltage (0 V unless `with_initial`), also for the operating
  point before the transient analysis.
- Every change ramps linearly to the new value in the transition time, whatever its size, and the
  library asks for a time point at its end. An output's edges are the rise and fall times scaled to
  the swing instead, so a small change of an output is steeper; a control's small change is as
  gentle as a large one, and does not make an LC circuit ring more. The transition time must be
  positive: an ideal step makes the simulation fail to converge.
- A control has no output resistance and no high impedance, and is not an input: `set`, `read`,
  `rose` and `fell` do not compile for its constant, and panic for its name. `voltage(pin)` gives its voltage.
- A long run whose values are changed while it runs (a simulation driven by a user) needs bounded
  memory: `.save none` ([`spice_netlist_usage.md`](spice_netlist_usage.md#54-shared-library)
  section 5.4) keeps the last point only, and the models still read every accepted point.

### 2.3 Running the models without a circuit

The logic of a model (the steps of a driver, its errors and timeouts, a power loss at every
moment) often needs no circuit, but many cases. `DeviceBench` runs the same models, unchanged,
without ngspice, with the devices wired to each other and a closure giving the other voltages:

```rust
// The devices, called in this order; `.into()` makes them `CosimDevice`s, which have one type.
let bench = DeviceBench::new([mcu.into(), adc.into(), dac.into()])
    .connect(("adc", Adc::DRDY), ("mcu", Mcu::DRDY));   // (device, pin)
let result = bench.run(60e-6, models, |io| {            // the `DeviceModels` of `run_with`
    io.set_voltage("adc", Adc::AIN, 2.0 * io.time() / 100e-6);
})?;
let out = result.signal("dac", Dac::OUT);               // a `measure::Signal`
```

- There are time points only where something happens: the ends of the edges of the outputs, the
  times asked for with `wake_at` (by a model or by the closure) and the stop time. The first point
  is at time 0, and a change of an output reaches the other devices at the next point, the end of
  its edge, as with ngspice.
- The voltage of a net is the divider of what is on it: the outputs behind their resistance (1 Gohm
  in `HiZ`), the pull resistors and the leakage of the inputs. Open-drain lines with a pull-up work
  without the closure. **Capacitances are ignored**, so there are no time constants; the `gnd` pins
  are one ground. Simulate the circuit for what depends on more than this.
- The closure is called at every time point, before the models. `set_voltage(device, pin, volts)`
  holds the net for this point only, so set it at every point. `voltage(device, pin)` is what the
  devices make of the net (`None` if nothing gives it), to compute another voltage from, and
  `wake_at(time)` asks for a point where a voltage changes. A signal is linear between the points,
  so a voltage changed at a point is a ramp from the point before in the result.
- A pin whose voltage nothing gives is `SimulationError::Cosimulation`, and so is a run that does not
  go on: a model asking for the next instant at every point, or more points than
  `with_max_points` (10 million by default), e.g. an output inverted back to its own input.
- `run` borrows the models, so running them again is a power loss at the stop time and the next
  power-on, with what they keep (a memory). `is_first_point()` is true at the first point of each run.
- **A check that the run does not reach passes unnoticed**: with a stop time too short, an `assert!` in a
  model after some steps is never made. For a test with an end of its own use
  `bench.run_until(limit, models, drive, || done.get())`: it ends at the first point where the
  condition is true, asked after the models, and is an error if that is not so by `limit`. The
  models are borrowed, so the condition reads what they share with it: a `Cell`, or the model itself
  as an `Rc<RefCell<_>>`, which is a model too (give a clone to `with`). An output changed at the
  last point is not seen in the result, which ends there.
- `result.warnings()` has the warnings of the models (`io.warn`, section 2), as `Simulation` does, and
  `result.deny_warnings()?` makes them an error;
  the error of a run that fails has them in its message.

It needs the `shared-ngspice` feature, as the rest of `spice::cosim`, but not the shared library.
[`firmware.md`](firmware.md#4-testing-a-firmware-without-a-circuit) section 4 is about testing a firmware this
way.

### 2.4 The current from the supply

The outputs of a device are driven by ideal sources, so by default the device takes no current from the
supply in the circuit. A pin with `SupplyCharacteristics` draws it, for the average current of a board, the
life of a battery or the droop of a supply:

```rust
#[derive(DevicePins)]
struct Mcu {
    vdd: SupplyCharacteristics,
    led: OutputCharacteristics,
}

let mcu = Mcu {
    vdd: SupplyCharacteristics::new(1e-6).with_initial(20e-3), // a change takes 1 us
    led: OutputCharacteristics::cmos(3.3),
};
// ... connect mcu.vdd to the supply, with an `Ammeter` between them to measure the current ...

impl DeviceModel for Firmware {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        let asleep = self.sleeps_at(io.time());
        io.set_supply_current(Mcu::VDD, if asleep { 10e-6 } else { 20e-3 });
        // ...
    }
}
```

- **The current of the device itself is given by the model**, from the datasheet or a measurement. It is not
  computed from what the firmware does ([`firmware.md`](firmware.md#6-the-current-in-each-power-mode) section
  6 gives it by the mode of a firmware). It ramps to a new value in the transition time. A negative current is
  a panic.
- **The currents out of the outputs come on top of it**: that of an LED on a pin, and the charge of the
  capacitance on a line at each edge. Leave them out of the current you set: datasheets usually give it
  without the loads of the pins. A current *into* a pin (an output pulling a line low) goes to `gnd` and is
  that of the other supply. A current into a pin that is `High` is taken to go to `gnd` too, not
  back into the supply.
- Below 0.5 V the currents go to 0 with the voltage, so they do not pull the supply below `gnd`.
- **The levels of the outputs do not follow the supply**: they stay those of their
  `OutputCharacteristics`. If an output is driven to its upper level while its supply is more than 10 % off
  that level, the run gives a warning (once per supply), as the currents are wrong then. The time until the
  supply first gets to the level is left out, so a supply that rises at the start gives none; one that
  never gets there gives it at the end of the analysis. `allow_level_mismatch()` of the supply is for outputs that do
  not follow it by design, such as those behind a regulator inside the device.
- A pin in `HiZ` still leaks 3.3 nA at 3.3 V through its open switch (1 Gohm) in the circuit. This is not drawn
  from the supply pin, but other parts may deliver it: with many such pins it shows in a budget of
  less than a microampere.

**Several supplies.** Without more, a single supply feeds all the outputs. With several, say which outputs are on
which:

```rust
vdd: SupplyCharacteristics::new(1e-6),                     // the outputs no other supply names
vddio: SupplyCharacteristics::new(1e-6).feeds(Mcu::LEDS),  // these only: a pin, a bus, or names
vdda: SupplyCharacteristics::new(1e-6).feeds_nothing(),    // no outputs
```

An output that belongs to no supply or could belong to several is a panic of `.device(name)`, and an input in
`feeds` is a compile error. A `CosimDevice` with pins added by name is checked where it is used (`to_spice`,
`DeviceBench::new`).

**Without a circuit** (section 2.3) `result.supply_current("mcu", Mcu::VDD)` is the current the model set, without
those of the outputs. The pin needs a voltage as every other one: set it in the closure, or connect it to a
control. The current does not change that voltage.

## 3. Peripherals

`cuprite_wire::spice::cosim::peripherals` has models of common peripherals, called from `step`:

- `Periodic::new(period, start)`: `due(io)` is true once per period and asks for the next time point.
  Use it for timer interrupts and control loops.
- `wait_over(time, start, end)`: whether a wait of a model of your own is over. A point asked for may
  come a rounding error early, so `time >= end` can miss it. `reached(time, target)` is for a time
  without a start; it allows for a billionth of the time, which is longer than an edge of 2 ns from 2 s
  on.
- `Adc::new(pin, bits, reference)`: `read(io)` converts the pin voltage
  (`floor(v / reference * 2^bits)`, clamped); `voltage_of(code)` converts back.
- `Dac::new(pin, bits, reference)`: `write(io, code)` drives the output pin to
  `code * reference / 2^bits`, at the rate of its edges and behind its output resistance. A code
  that does not fit in `bits` panics, and so does a `reference` the pin cannot reach; `check(io)` at
  the first point finds the latter before a code is written.
- `Pwm::new(pin, period, start)`: `set_duty(duty)` takes effect at the next period;
  call `update(io)` at every step. `update` takes the duty when it starts a period, so call it
  before the code setting the duty: otherwise a duty set at the time a period starts (a control
  loop with the same or a multiple of the PWM period) takes effect in that period.

```rust
impl DeviceModel for Controller {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        self.pwm.update(io);
        if self.control.due(io) {
            let measured = self.adc.voltage_of(self.adc.read(io));
            self.pwm.set_duty(self.pwm.duty() + 0.05 * (TARGET - measured));
        }
    }
}
```

Models of a particular microcontroller (its registers, its ADC timing) belong to the user's code;
build them on these.

## 4. Firmware

The models above describe what a microcontroller does. To run its firmware itself, see
[`firmware.md`](firmware.md): firmware written with the `embedded-hal` traits (the crate
`cuprite_wire_embedded_hal`), with models of the chips on its SPI and I2C buses, in C, or on an RTOS, and the
current it draws in each power mode.

## 5. The netlist and the run

The device is written as a subcircuit `cuprite_cosim_<name>`, so `deck.cir` in the run directory
shows what ngspice simulates:

```text
.subckt cuprite_cosim_mcu button led ref
CC_button button ref 5e-12
VD_led led#d ref DC 0 EXTERNAL
VE_led led#e ref DC 1 EXTERNAL
SO_led led#d led led#e ref hiz_led
.model hiz_led SW( vt=0.5 vh=0 ron=50 roff=1e9 )
.ends cuprite_cosim_mcu
```

The `gnd` pin is the port `ref` (ngspice reads a node named `gnd` as the ground, even inside a
subcircuit). The internal nodes of a pin are named `<pin>#<role>`, which no pin name can be. An
output pin is the `EXTERNAL` source `VD_<pin>` (its voltage) behind a switch with the output
resistance, closed by the `EXTERNAL` source `VE_<pin>` (1 while driving, 0 in `HiZ`). An input pin
has the elements of `DigitalLoad` (capacitance, pull resistor, leakage). A control is the `EXTERNAL`
source `VD_<pin>` alone, at the pin. A supply is the current source `BI_<pin>`, whose value comes
from the `EXTERNAL` source `VD_<pin>` (1 V for 1 A), and a current source `BS_<output>` for each
output it feeds. The DC values are what the pins start with. In a transient analysis the values of
the `EXTERNAL` sources come from the models through the callbacks of the shared library, so the deck
cannot be rerun with the CLI as it is (the sources stay at their DC values).

The run has the limits of the shared library
([`spice_netlist_usage.md`](spice_netlist_usage.md#54-shared-library) section 5.4): one run at a time
in the process, and a crash of ngspice ends the test process.

**When the run does not converge.** The state of the models cannot be taken back, so a retry needs
new ones. `run_retrying_by` calls a closure with the deck of each attempt; make the models in it:

```rust
let mut last = None;
let simulation = deck.run_retrying_by(
    &[
        SimOptions::new().method(Method::Gear),
        SimOptions::new().method(Method::Gear).abstol(1e-10).vntol(1e-5),
    ],
    |deck| {
        let mut mcu = Mcu::new();
        let result = deck.run_with(DeviceModels::new().with("mcu", &mut mcu));
        last = Some(mcu);   // the model of the last attempt, to check after the run
        result
    },
)?;
```

A model made outside the closure would start the retry in the state the failed attempt left it in.
Run the deck given to the closure, which has the options of the attempt. The rest is as for
`run_retrying` ([`spice_netlist_usage.md`](spice_netlist_usage.md#32-simulator-settings-and-convergence)
section 3.2): `retry_options()` tells what was needed, and which options help depends on the circuit. For a power
circuit, see "In a circuit of amperes" there.
`run_retrying_if` takes the same closure, and also what to retry.

**Speed.** Every edge of an output adds time points. Simulating milliseconds of a fast PWM is
quick (the example runs 3 ms with a 100 kHz PWM in a fraction of a second), but long stretches of
firmware time are not: test the interval that matters, with the state the model starts from. The clock of an HDL
design costs more than its outputs: see "The clock decides how long the simulation takes" in
[section 6.1](#61-verilog-designs-verilator).

## 6. Digital models in shared libraries (XSPICE `d_cosim`)

`cuprite_wire::spice::xspice::DCosim` puts a digital model compiled into a shared library in the
circuit, through ngspice's `d_cosim` code model. It needs no feature and runs with the CLI
(`deck.run()`), so it fits HDL designs and digital models written in C. The library implements
`Cosim_setup` of `cosim.h` (shipped with ngspice in `/usr/share/ngspice/scripts/src/ngspice/`).

This section is supported on Linux only (the Rust models of sections 1 to 5 run on Windows and
macOS too). The libraries are built with the compilers and ngspice's sources of a Linux
installation; on Windows, use WSL 2 or the devcontainer.

```rust
use cuprite_wire::spice::{digital::*, xspice::DCosim};

let counter = DCosim::new("/abs/path/libcounter.so")   // the `simulation` parameter
    .with_sim_args(["8"])                               // `sim_args`, passed to the model
    .input("clk", InputCharacteristics::cmos(3.3))      // input port 0
    .output("q0", OutputCharacteristics::cmos(3.3))     // output port 0
    .output("q1", OutputCharacteristics::cmos(3.3));    // output port 1
let counter = bench.instantiate_part(Named("counter", counter));
```

- The ports of the model are the inputs and the outputs in the order they are added; a model
  without inputs gets `NULL`. Pin names follow the rules of `CosimDevice` (section 1.1). Bidirectional
  ports and high impedance are not supported.
- Each input has the load of its `InputCharacteristics` and an `adc_bridge` at its thresholds
  (`in_low` = `threshold_low`, `in_high` = `threshold_high`; between them the model sees the unknown
  state, without hysteresis). Each output has a `dac_bridge` from `low` to `high` with the rise and
  fall times (unknown is the middle), behind the output resistance. If `low` is above `high`, as at an
  RS-232 pin, the bridge makes the negated voltage and `ED_<pin>` turns it back.
- Voltages are relative to the `gnd` pin: the bridges work against the ground, so they are connected
  through unity-gain sources (`EI_<pin>`, `ED_<pin>`).
- `with_delay(seconds)` sets the delay of the model's outputs (`delay`, 1 ns by default),
  `with_lib_args` the arguments of the library's shim (`lib_args`). Paths must be absolute.
- ngspice changes the arguments and the path of the library, also within quotes: uppercase ASCII letters become
  lowercase, an empty argument is left out, and a space or one of ``"%'(),<=>[]{~`` splits it. `DCosim` panics
  for these. Write `width:8` instead of `width=8`, pass the name of a file with the values, or give the path of a
  link to the library.
- The model runs at the time points of the analysis and at its input events: a model that changes
  its outputs by itself (an internal clock) does so at the next time point, so give the analysis a
  time step fine enough for it.

### 6.1 Verilog designs (Verilator)

`Verilator` builds Verilog sources into a library for `d_cosim`, as ngspice's `vlnggen` script
does, and reads the ports of the top module to make the part:

```rust
use cuprite_wire::spice::xspice::Verilator;

let model = Verilator::new([concat!(env!("CARGO_MANIFEST_DIR"), "/hdl/counter.v")])
    .arg("--top-module").arg("counter")          // any Verilator argument
    .build()?;                                   // Result<VerilatedModel, VerilatorError>
let counter = model.part(&InputCharacteristics::cmos(3.3), &OutputCharacteristics::cmos(3.3));
// pins: the input bits, the output bits, gnd: e.g. clk, rst, q_1, q_0, carry, gnd
```

- The build runs `verilator --cc` (C++ with the class prefix `Vlng`), reads the ports from the
  generated class, and compiles the design with ngspice's `verilator_shim.cpp` and
  `verilator_main.cpp` (`DEFAULT_SHIM_DIR`, `/usr/share/ngspice/scripts/src`) into a shared library
  with `g++`. It needs `verilator`, `g++` and `make` (the devcontainer has them). A missing
  program or shim is reported as `VerilatorError::Io` that names it (and `shim_dir`, for the shim).
- Builds take a few seconds and are cached by the contents of the sources, the arguments, the
  current directory and the version of Verilator, in `cuprite_wire/verilator` in the user's cache
  directory (`$XDG_CACHE_HOME`, else `~/.cache`, else the system temporary directory; `cache_dir` to
  change it). The libraries built there are loaded into the process, so on Unix the cache directory
  is created with mode `0700`, and one that is writable by the group or others, or (on Linux)
  belongs to another user, is rejected (`VerilatorError::Io`). So is one whose path ngspice would
  change (section 6), such as `/home/Me/.cache`: set `cache_dir` to a path in lowercase, which may
  be a link. The files Verilator read in besides the sources (`` `include ``, `-y`, `-v`, `-f`) are
  recorded with their size and modification time, and a change to them rebuilds the design.
- Relative paths (the sources, `shim_dir`, `cache_dir` and paths in the arguments) are resolved
  against the current directory.
- A lint warning of Verilator stops the build, which a design written for other tools may run into (e.g.
  `%Warning-WIDTHEXPAND`). Add the argument `-Wno-fatal`, or only the one of the warning (`-Wno-WIDTHEXPAND`).
- A failed step returns `VerilatorError::Command` with the log, and keeps its build directory;
  other errors remove it.
- Ports are taken in the order of their declaration; a port of several bits gives a pin per bit,
  `<name>_<bit>` from the most significant bit. A character that a pin name cannot have is written as
  `__0` and its code (`a__024b` for the port `a$b`). `model.inputs()` / `model.outputs()` list them, to
  build a `DCosim` with other characteristics per pin. Inout ports, ports wider than 32 bits and
  ports whose pins are not valid pin names of the part (`gnd`, `ref`, or a scalar `q_0` next to a
  bus `q`) are not supported (`VerilatorError::Ports`).
- Verilator is cycle-based: the design advances on input changes (the shim uses `After_input`),
  so it needs a clock or other inputs to do anything (see below for what a fast clock costs). Delays (`#10`)
  need `--timing`, which this build does not support.
- Icarus Verilog is not supported
  ([`doc/dev/spice_netlist_format.md`](dev/spice_netlist_format.md#69-verilog-in-d_cosim) section 6.9).

**The clock decides how long the simulation takes.** Each of its edges makes time points for the whole circuit, also
while nothing else happens. For example, 420 us of a shift register with 20 RC stages at each of its 8 outputs:

| Clock | Time points | Time |
|---|---|---|
| 4 MHz, `Waveform::Pulse` | 66000 | 1.4 s |
| 8 MHz, `Waveform::Pulse` | 129000 | 2.7 s |
| 16 MHz, `Waveform::Pulse` | 243000 | 5.3 s |
| 16 MHz, `DigitalSequence::pwm` | 430000 | 14 s |
| 16 MHz, only near the changes of the inputs (1 below) | 27000 | 0.5 s |
| none: the outputs of the design played into the circuit (2 below) | 500 | 0.01 s, after a run of 1.9 s for the design |

Give a clock that runs all the time as an `IndependentSource` with a `Waveform::Pulse`. A `DigitalSequence` of many
cycles is a list of points that ngspice searches from its start at each time point, so its time grows with the square of
the length. A slower clock is the simplest way to save time, if the design allows it. Otherwise:

1. **Run the clock only near the changes of the inputs**, if the design does nothing but react to them within a known
   number of cycles:

   ```rust
   /// A clock that runs from each change of the inputs until `after` seconds later.
   fn clock_near(inputs: &[&DigitalSequence], period: f64, after: f64) -> DigitalSequence {
       let mut changes: Vec<f64> = inputs.iter().flat_map(|input| input.events()).map(|event| event.0).collect();
       changes.sort_by(f64::total_cmp);
       let mut clock = DigitalSequence::new(Level::Low);
       let mut next = 0;
       for change in changes {
           let (first, end) = ((change / period) as usize, ((change + after) / period).ceil() as usize);
           for cycle in first.max(next)..end {      // at the times of a clock that runs all the time
               let rise = cycle as f64 * period;
               clock.push(rise, Level::High);
               clock.push(rise + period / 2.0, Level::Low);
           }
           next = next.max(end);
       }
       clock
   }
   ```

   **Not for a design that counts time by itself** (a timer, a debouncer, a PWM, a timeout): its time stands still with
   the clock, and the result is wrong without an error or a warning. Nor if an input comes from the circuit, as the
   times of its changes are not known before the run. A synchronous reset needs edges while it is active: pass its
   sequence too, with the change that activates it.
2. **Run the design first, then the circuit without it**: `decode` the outputs of a run with the design and its
   inputs only, and play them into the circuit with a `DigitalDriver` for each output.

   ```rust
   let gate = input.decode(result.scale(), result.get(&q0)?);          // the first run: q0 is the probe of an output
   let driver = board.instantiate_part(DigitalDriver::new(cmos.clone(), gate));   // the second run
   ```

   One run of the design serves several runs of the circuit, such as corners. **Not if anything goes back from the
   circuit to the design**, such as a comparator or a feedback signal: the design would not see it. The outputs
   come later by about the time of an edge, and have their load only in the second run.

Both can be combined. Compare the changes of the outputs with those of the plain way once, over a short interval: they
have to be the same, within a period of the clock.
