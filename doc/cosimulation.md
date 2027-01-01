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
- With `uic` (`Tran::with_uic`, for a circuit whose operating point does not converge), ngspice
  gives no point at time 0: the first point is one small time step after it (0.1 ns for
  `tran 10n 1.1u uic`), where the voltages have moved from the initial ones by this step. The models
  start there, with `is_first_point()` true, and the outputs are as they start until then. Test for
  the start with `is_first_point()`, not with `time() == 0.0`. `Periodic`, `Pwm` and the firmware
  runners of section 4 do what is due at time 0 at this point, and keep the times counted from 0.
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
  the error of a run that fails has them in its message.

It needs the `shared-ngspice` feature, as the rest of `spice::cosim`, but not the shared library.
Section 4.4 is about testing a firmware this way.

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

- **The current of the device itself is given by the model**, from the datasheet or a measurement.
  It is not computed from what the firmware does (section 4.6 gives it by the mode of a firmware).
  It ramps to a new value in the transition time. A negative current is a panic.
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
  never gets there gives it at the end of the analysis. `allow_level_mismatch()` of the supply is for outputs that do not
  follow it by design, such as those behind a regulator inside the device.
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

## 4. Firmware written with embedded-hal

The crate `cuprite_wire_embedded_hal` (`crates/embedded_hal`) runs the control logic of a firmware
written against the `embedded-hal` 1.0 traits (and, with the feature `async`, the
`embedded-hal-async` 1.0 traits), unchanged, as the model of a device. The examples, run with
`cargo run -p cuprite_wire_embedded_hal --example <name>` (`--features async` for the async
ones):

| Example | Firmware |
|---|---|
| [`pwm_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/pwm_dac_firmware.rs) | the regulator of section 3 as a firmware module depending only on `core` and `embedded-hal` |
| [`spi_adc_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/spi_adc_dac_firmware.rs) | a periodic task reading a delta-sigma ADC and writing a DAC on an SPI bus |
| [`async_adc_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/async_adc_dac_firmware.rs) | the same as async tasks: waits for the ADC's data-ready line, joined with a heartbeat LED |
| [`i2c_eeprom_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/i2c_eeprom_firmware.rs) | async: keeps a setting in an I2C EEPROM across two power-ons (transient analyses), and a power loss at many moments without a circuit (4.4) |
| [`sleep_power_budget`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/sleep_power_budget.rs) | async: a node that sleeps, with the average current of its cell by part and by mode, and the life of the cell (4.6) |

```rust
use cuprite_wire_embedded_hal::{Board, Firmware};

let board = Board::new();
let (pwm, adc) = (board.pwm(Mcu::PWM, 10e-6, 1000), board.adc(Mcu::ADC, 12, 3.3));
let mut mcu = Firmware::new(&board, 20e-6, move || Regulator::new(pwm, adc), Regulator::step);
deck.run_with(DeviceModels::new().with("mcu", &mut mcu))?;
let regulator = mcu.into_task().unwrap();   // check its state after the run
```

A firmware is set up in three steps: a `Board` hands out the pins and buses of the device
(4.1), a runner makes the firmware's task with a closure and runs it (4.2), and the chips on the
buses are models of the test (4.3). Section 4.4 runs all this without a circuit, section 4.5 a
firmware written in C, and section 4.6 gives the current of a device that sleeps.

### 4.1 The board and its pins

`Board` hands out the pins of the device as `embedded-hal` objects. A pin is given as in a model: by its
constant (`Mcu::LED`), whose direction is checked at compile time, or by its name.

| Method | Traits |
|---|---|
| `input_pin(pin)` | `InputPin` (and async `Wait`) |
| `output_pin(pin)` | `OutputPin`, `StatefulOutputPin` |
| `open_drain_pin(pin)` | `InputPin`, `OutputPin`, `StatefulOutputPin` (and async `Wait`) on a bidirectional pin |
| `pwm(pin, period, max_duty)` | `SetDutyCycle` |
| `adc(pin, bits, reference)` | `AdcChannel` of the crate (below) |
| `dac(pin, bits, reference)` | `DacChannel` of the crate (below) |
| `spi_device(device, clock, chip)` | `SpiDevice` (blocking and async), 4.3 |
| `i2c_bus(clock)` | `I2c` (blocking and async), 4.3 |
| `delay()` | async `DelayNs` (feature `async`) |
| `power_modes(pin, initial, current)` | none: the current of the device in each of its modes, 4.6 |

- The errors are `Infallible`, except on the I2C bus (`embedded_hal::i2c::ErrorKind`).
- **Create the pins and buses before the run** and move them into the closure making the task
  (4.2). The pins read the circuit and drive it only while the firmware runs; creating a pin once
  the firmware runs panics, since the pins of a step are read before it, and so does the run if a
  pin was set before it. A handle can be cloned: the clone is the same pin.
- An output pin stays as the device starts it (`Low`, or `HiZ` for a bidirectional pin) until it
  is set; until then neither `is_set_high()` nor `is_set_low()` is true.
- **Open-drain pins** (wired-OR lines, interrupt lines shared by chips): `set_low()` drives the
  pin `Low` and `set_high()` releases it (`HiZ`), so a pull-up (e.g.
  `InputCharacteristics::with_pull(Pull::up(..))` of the pin, or a part in the circuit) or another
  device sets the level. `is_high()` reads the line whatever drives it, so the firmware sees
  another device pulling it low. The pin must be bidirectional in the device, and starts
  released (`is_set_high()` is true).
- **PWM**: a new duty takes effect at the next period, also when the task sets it at the time a
  period starts.
- **ADC.** `embedded-hal` 1.0 has no ADC trait. The crate has a minimal one, `AdcChannel`
  (`read() -> u16`), but a firmware built for the target cannot depend on the crate: it defines
  its own trait, implemented by its HAL on the target and, in the test, for `AdcPin` in one line
  (`impl AnalogInput for AdcPin { fn read(&mut self) -> u16 { AdcChannel::read(self) } }`).
- **DAC.** There is no DAC trait either: `DacChannel` (`write(code: u16)`) is for `DacPin` what
  `AdcChannel` is for `AdcPin`. The pin is an output of the `CosimDevice` and stays as the device
  starts it until a code is written. A code that does not fit in `bits` panics, and a `reference`
  above the high level of the pin panics at the first point of the run, also if the firmware never
  writes.

### 4.2 Running the firmware: `Firmware` and `AsyncFirmware`

Both runners take a closure making the firmware's task, and call it **in the simulation**, at
time 0, as the firmware initializes before its loop: code that touches the hardware at start-up
(setting outputs, configuring a chip over SPI) goes there, and sees and drives the circuit at
time 0. They differ in what the task is and when it runs:

| | `Firmware::new(&board, period, make_task, step)` | `AsyncFirmware::new(&board, make_task)` (feature `async`) |
|---|---|---|
| The task | a value; `step(&mut task)` is one period's work | a future (an embassy task's body, or several joined) |
| When it runs | `make_task` at time 0, then `step` every `period` from time 0 | polled at every accepted point, and again while a task of it wakes another, until it completes; it goes on when a wait ends |
| Inputs read | at the times of the steps | at every accepted point |
| Time taken by the code | none: a step, its transactions and their `DelayNs` operations take zero time | waits, `DelayNs` and transactions take simulated time (the transfer at the bus clock) |
| Traits | `embedded-hal` | `embedded-hal` and `embedded-hal-async` (`Wait`, `DelayNs`, `SpiDevice`, `I2c`) |
| Several transient analyses | `make_task` once (`FnOnce`); the same task runs from time 0 in each, and the outputs it set are driven again | `make_task` at time 0 of each (`FnMut`), from power-on: outputs as before they are set, PWM duties 0 |
| Made again on the same board | from power-on: outputs as before they are set, PWM duties 0 | the same |
| After the run | `task()` / `into_task()` give the task (`None` before the run) | the future is dropped |
| At an accepted point | the chips' `step` (4.3), then the task, if due | the chips' `step`, then the future |

In both, the outputs set at a point change from that point on, and the firmware's device is one of
the devices of the netlist (section 2.1): the chips on its buses are its peers, so they and the
firmware see each other at the same point, but another device with a model of its own sees the
firmware's outputs at the next point.

**`Firmware`** calls `step` as a timer interrupt or the body of a super loop would. Blocking waits
(`DelayNs`) cannot advance the simulated time from inside a call: write waits as states of the task,
write the firmware as async tasks, or run it as a firmware that blocks (below). Choose it for a
control loop whose state is to be checked after the run, or kept across the transient analyses.

Make its `period` no shorter than the firmware needs. Each step is a time point of ngspice, which takes
small time steps again after it, even if the firmware does nothing then. With PWM outputs, take a
multiple of their period, whose edges are time points anyway. For example, 5 s of an RC filter
behind a PWM of 100 Hz have 29450 points with a period of 10 ms or any multiple of it, but 46457 with
1 ms (the tick of many HALs), which takes 1.7 times as long.

**`AsyncFirmware`** runs a firmware written as a future, whose waits are in the simulated time:

- `Wait` on an input or open-drain pin: a level ends the wait at once if the pin reads so already,
  an edge at the first point after the call where the pin reads changed. The inputs are read at
  every point, so an edge is seen at the point after the circuit crosses the threshold, as the
  time steps resolve it.
- `DelayNs` (`board.delay()`) ends at the first point at or after its end, asked for as a time
  point.
- The async transactions on SPI and I2C take the time of the transfer (4.3).

Several tasks are joined into one future by the firmware (e.g. `embassy_futures::join`). Tasks
sharing a bus serialize their transactions as on the target (e.g. with a mutex around the bus);
the runner does not. What a task signals to another one (a signal, a channel, a mutex released)
arrives at the same time, whatever their order in the `join`, as the future is polled again at the
same point while it is woken. A signal given by the model of another device, called after the
firmware, arrives at the next point.

A loop that waits for a flag and yields (`while !done() { yield_now().await }`) looks again at every
point. It would be polled without end, so after 1000 polls at one point the future goes on at the
next, with a warning in the result (`warnings()`, section 2), once per run. For such a loop nothing is
late; tasks that hand over more than that at one time are, which the warning is for. If the firmware
waits in such loops, say so with `board.allow_busy_loops()`, which silences the warning and changes
nothing else.

A future cannot go back to time 0, so the closure is called once per transient analysis and hands
the future clones of the pins:

```rust
let (drdy, adc, dac) = (board.input_pin(Mcu::DRDY), board.spi_device("adc", 8e6, AdcModel::new()),
    board.spi_device("dac", 8e6, DacModel));
let mut mcu = AsyncFirmware::new(&board, || follow(adc.clone(), dac.clone(), drdy.clone()));
deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))?;
```

`#[embassy_executor::task]`, `Spawner` and an `embassy-time` driver are not supported: pass the
body of the task, an async fn written against the traits.

**A firmware that blocks** (feature `blocking`) is a driver on the blocking traits that calls `delay_ms`, as
many published ones do, or a `main` that never returns. `board.blocking(...)` runs it on a stack of its own,
as a future for `AsyncFirmware` or `block_on` (4.4):

```rust
let (adc, led, timer) = (board.spi_device("adc", 8e6, AdcModel::new()), board.output_pin(Mcu::LED), board.delay());
let mut mcu = AsyncFirmware::new(&board, || {
    let (adc, mut led, mut timer) = (adc.clone(), led.clone(), timer.clone());
    let main = board.blocking(move |blocking| {
        let mut driver = Driver::new(adc, blocking.delay()).unwrap();   // calls `delay_ms`
        loop {
            led.set_state((driver.measure().unwrap() > LIMIT).into()).unwrap();
            blocking.delay().delay_ms(10);
        }
    });
    let interrupts = async move { loop { timer.delay_ms(1).await; tick(); } };
    async { let _: ((), ()) = join(main, interrupts).await; }
});
```

- The closure gets a `Blocking` to wait with: `delay()` is a blocking `DelayNs`, `next_point()` waits for the
  next accepted point, and `wait(future)` for a future, such as an edge (`blocking.wait(button.wait_for_low())`).
- The blocking transactions on SPI and I2C take the time of the transfer in it, as the async ones do.
- Interrupts are async tasks joined with it, which run while it waits. They do not interrupt its code
  between two waits, which takes no time.
- **A loop that never waits hangs the test**, as the time stands still: put `blocking.next_point()` in a loop
  that looks at a pin or a flag.
- The closure owns what it uses, and is made again at each power-on, as the future of an async
  firmware. The stack of an unfinished task is unwound then, so its destructors run; their delays and
  transactions do nothing, as the power is lost.
- The stack has 1 MiB. The feature is for Linux, macOS and Windows on x86-64 and for Linux and macOS on AArch64,
  among others, not for WebAssembly.

### 4.3 Chips on SPI and I2C buses

A chip on a bus (an ADC, a DAC, an EEPROM, a sensor) is a model of the test, implementing
`SpiChip` or `I2cChip`, with the pins of a `CosimDevice` of its own (its analog pins, a
data-ready output). The bus lines are not in the circuit: transactions are modeled whole, not bit
by bit. The firmware's model takes the chips' devices as peers (section 2.1):

```rust
deck.run_with(DeviceModels::new().with_peers("mcu", &board.peer_devices(), &mut mcu))?;
```

- `step(io)` runs at every accepted point, before the firmware, for what the chip does on its
  own (conversions, timers, a data-ready output). The chips step in the order they were created.
- `transaction(io, operations)` runs at the firmware's transaction, with the chip's pins at that
  time: a value written to a DAC is in the circuit from that point on, and a conversion read from
  an ADC is of the voltages at that point, whatever the order of the devices. With `Firmware` the
  transaction takes no time; with `AsyncFirmware` the chip sees it whole at its end (chip select
  rising, the stop condition), after the time of the transfer.
- If the chip sets an output to another level in an async transaction (a data-ready line released by
  the read), the transaction ends with the edge (2 ns with `OutputCharacteristics::cmos`), so that
  the firmware reads the pin as the chip left it: a driver that waits for the line, reads, and waits
  again does not read the same data twice. A voltage (`set_voltage`, a DAC) is not waited for, nor
  is a line that the circuit slows down (an RC), which is late on the target too.
- A blocking transaction takes no time, so the pins read after it in the same step are still those of
  the start of the step, with either runner: look at such a line in a later step.
- Several chips may share one device (e.g. a device for a whole analog front end).
- An output of a chip's device starts as the device starts it (`Low`, or `HiZ` for a
  bidirectional pin), and what the chip sets at time 0 reaches the firmware's inputs only at the
  next point: give an active-low line such as DRDY a pull-up, or the firmware reads it low at
  time 0.
- A transaction outside the run (before the closure making the task is called) panics.

**SPI.** `board.spi_device(device, clock, chip)` gives the firmware an `SpiDevice`
(`SpiDeviceHandle`) reaching the chip. An async transaction takes 8 bits per word at `clock` plus
its `DelayNs` operations; the transactions of different devices may overlap in time.

```rust
#[derive(DevicePins)]
struct Dac {
    out: OutputCharacteristics,
}

struct DacModel;

impl SpiChip for DacModel {
    fn transaction(&mut self, io: &mut DeviceIo<'_>, operations: &mut [Operation<'_, u8>]) {
        full_duplex(operations, 0x00, |mosi, _miso| match *mosi {
            [high, low] => {
                let code = u16::from_be_bytes([high, low]);
                io.set_voltage(Dac::OUT, f64::from(code) / 65536.0 * 2.5);
            }
            _ => io.warn("a transaction that is not of 2 bytes"),
        });
    }
}

let dac = board.spi_device("dac", 8e6, DacModel);
```

`full_duplex(operations, fill, closure)` gives the closure the bytes the chip receives while its chip
select is low, and as many to answer (0x00 until it writes them), which then go to the operations that
read. A driver may send the same bytes as one `Write`, as several, or as a `Transfer`: a model that
matches `operations` takes only one of these.

- `fill` is the byte sent where embedded-hal does not define it: during a `Read`, and after the end of a
  write buffer shorter than the read buffer of its `Transfer`. Test with 0x00 and with 0xFF to see that
  the driver does not depend on it: the documentation of `full_duplex` has a wrapper that changes
  `fill` without a change of the model. A driver that uses only `Write` and `TransferInPlace` never
  sends it, and needs no such test.
- `DelayNs` operations are skipped. A chip that checks the time within a transaction looks at
  `operations` itself.
- Report a transaction the chip does not know, with `io.warn` or a panic: ignored, it looks like a
  chip that does not react.

**I2C.** `board.i2c_bus(clock)` gives the firmware an `I2c` (`I2cBusHandle`, 7-bit addresses),
and `with_chip(device, address, chip)` puts the chips on it (a second chip at an address panics).
`I2cChip::transaction` sees the transactions addressed to it, and answers
`Err(ErrorKind::NoAcknowledge(..))` to not acknowledge, e.g. its address during an EEPROM's write
cycle, which the firmware polls for; a transaction to an address without a chip is not
acknowledged. An async transaction takes 9 bits per byte (the acknowledge included) at `clock`,
with an address byte at the start and at each repeated start (where the direction changes), also
when the address is not acknowledged; start and stop conditions take no time.

```rust
let i2c = board.i2c_bus(400e3).with_chip("eeprom", 0x50, Eeprom::new());
```

### 4.4 Testing a firmware without a circuit

The steps of a driver, its errors and timeouts, or a power loss while it stores data do not need the
circuit, but many cases. `DeviceBench` (section 2.3) runs the same firmware with the same `Board` and
models of the chips, without ngspice: the transfers still take their time at the bus clock, and a
write cycle or a conversion its own.

```rust
let bench = DeviceBench::new([mcu.into(), eeprom.into()]);  // the `CosimDevice`s of the test bench
for lost_at in moments {
    // ... a new board, a new chip on `memory`, and `firmware`, an `AsyncFirmware` ...
    let peers = board.peer_devices();
    for stop in [lost_at, 0.5e-3] {                     // the power loss, then the next power-on
        let models = DeviceModels::new().with_peers("mcu", &peers, &mut firmware);
        result = bench.run(stop, models, |io| { /* the voltages of the inputs */ })?;
    }
    // ... the level on the PWM pin of `result` is the old setting, the new one or the default ...
}
```

- **A power loss is a run that stops early**, and the next run is the next power-on. The models of
  the chips are kept, so a chip resets in `step` what it loses (`io.is_first_point()`), and spoils
  there what it was writing, as the EEPROM of `i2c_eeprom_firmware` does with a write cycle cut short.
- `AsyncFirmware` makes its future again in each run. `Firmware` goes on with the same task, as in
  several transient analyses: for a power-on, make a new one on the same board, with clones of the
  pins.
- **A firmware that waits forever does not hang the test**: the run ends at its stop time, or fails at
  its limit with `block_on` (below).
- What depends on the circuit (a filter settling, a loop closed through an amplifier) still needs the
  simulation. Sharing the `CosimDevice`s and the models between both kinds of test, as the SPI
  examples do, keeps them the same.

**A test written as a future** (feature `async`) calls the driver, checks what it did, makes a chip
fail and goes on, with the waits in the simulated time. `Board::block_on` runs it as the firmware of a
device, until it completes, and returns what it gives and the voltages:

```rust
let sensor = Rc::new(RefCell::new(Sensor::new()));     // an `I2cChip`, shared with the test
let mut i2c = board.i2c_bus(400e3).with_chip("sensor", 0x48, sensor.clone());
let mut delay = board.delay();
let test = async {
    let mut driver = Driver::new(&mut i2c, &mut delay).await.unwrap();
    assert_eq!(driver.read().await, Ok(42));
    sensor.borrow_mut().absent = true;                  // the chip does not answer from here on
    let start = board.time();
    assert_eq!(driver.read().await, Err(Error::Timeout));
    assert!(board.time() - start >= 10e-3);             // the driver's timeout
    driver.retries()
};
let (retries, result) = board.block_on(&bench, "mcu", 1.0, DeviceModels::new(), |_| {}, test)?;
assert!(result.warnings().is_empty(), "{:?}", result.warnings());
```

- A future that does not complete by the limit (1 s here) is an error, so the checks at its end cannot
  be missed. Make the limit generous: only a failing test takes it all. The message of the error has
  the warnings of the run, which may tell why. An `assert!` that fails in the future is a panic, without
  a result: the warnings before it are only in the log.
- The future is made once, so it can borrow the variables of the test. The board owns the chips, so
  the test keeps a clone of a chip made an `Rc<RefCell<_>>`, which is a chip too (`SpiChip`,
  `I2cChip`), to look at it or change it. End each borrow before the next `.await`: the run goes on
  there and calls the chip, which panics if it is still borrowed (Clippy's
  `await_holding_refcell_ref` warns of such a borrow).
- `board.time()` is the simulated time, to tell how long something took. To wait until a time, use a
  delay: a loop that yields until then asks for no time point there, so it ends later.
- Create the pins before the future and use them only in it. The models are those of the other
  devices: the devices of the board's chips are given to the firmware by `block_on`.
- Another `block_on` with the same board is the next power-on.

**A power loss in the middle of a call** is a `select` of the call and a delay (here of
`embassy-futures`; any will do): the one that ends first drops the other, and the next `block_on`
is the next power-on:

```rust
for lost_after_us in 0..500 {
    // ... a new board and chip, `i2c` and `delay` ...
    let save = async { select(save(&mut i2c, 42), delay.delay_us(lost_after_us)).await };
    let (ended, _) = board.block_on(&bench, "mcu", 1.0, DeviceModels::new(), |_| {}, save)?;
    let saved = matches!(ended, Either::First(_));      // whether the save ended before
    let (value, _) = board.block_on(
        &bench, "mcu", 1.0, DeviceModels::new(), |_| {}, load(&mut i2c),
    )?;
    assert!(value == 42 || (!saved && value == OLD));
}
```

This fits a call of a driver: the test tells the save that ended from the one cut short, and ends each
run itself. Stopping a `run`, as at the start of this section, fits a whole firmware that never
ends, which is started again as it is. In both, a transfer cut short does not reach the chip, unless
the chip answers by changing the level of an output: the transfer then lasts until the end of that
edge (2 ns with `cmos`), and the chip has already taken it if the power is lost during the edge.

A mock of the bus (e.g. `embedded-hal-mock`) is simpler where only the bytes of the transactions
matter.

### 4.5 Firmware written in C

This section calls the C code from the test. A firmware on an RTOS that can be built for the computer is easier to
run as a program of its own (4.7).

A firmware in C runs with the circuit without a change of its control code: build it for the computer
running the test, with stand-ins for the functions of the vendor's HAL that it calls, and call it from
the `step` of a `Firmware`. Take this control loop, for the circuit of `pwm_dac_firmware`:

```c
/* firmware.c */
#include "hal.h"

static int32_t integral;                       /* 0 at power-on */

void control_init(void) { hal_pwm_set_duty(0); }

void control_step(void) {                      /* called by a timer every 20 us */
    integral += (1241 - (int32_t)hal_adc_read()) * 20;
    if (integral < 0) integral = 0;
    if (integral > 65535) integral = 65535;
    hal_pwm_set_duty((uint16_t)(integral * 1000LL / 65535));
}
```

**The pins** are Rust objects owned by the task, while C calls plain functions. Put a struct between
them: the stand-ins read and write only the struct, and the step copies it from and to the pins.

```c
/* hal_host.c, instead of the vendor's HAL */
#include "hal.h"

struct pins { uint16_t adc, duty; } pins;      /* the same fields as `Pins` in Rust */

uint16_t hal_adc_read(void) { return pins.adc; }
void hal_pwm_set_duty(uint16_t duty) { pins.duty = duty; }
```

**The state** of a C firmware is in global variables, so each run needs a copy of its own, or it goes on
with the values of the run before, and tests in parallel disturb each other. Build a shared library
(`cc -shared -fPIC -o libfirmware.so firmware.c hal_host.c`), and load a new copy of the file for each
power-on, here with the crates `libloading` and `tempfile`. Loading the same file twice gives the same
variables.

```rust
/// What the C functions and the pins exchange, as `struct pins` in C.
#[repr(C)]
struct Pins {
    adc: u16,
    duty: u16,
}

struct CFirmware {
    pins: *mut Pins,
    step: unsafe extern "C" fn(),
    pwm: PwmChannel,
    adc: AdcPin,
    // Dropped in this order: the library is closed before its file is removed.
    _library: Library,
    _copy: tempfile::TempDir,
}

impl CFirmware {
    /// Loads a new copy of the firmware, with its variables as at power-on.
    fn power_on(library: &Path, pwm: PwmChannel, adc: AdcPin) -> Self {
        let copy = tempfile::tempdir().unwrap();
        let path = copy.path().join(library.file_name().unwrap());
        std::fs::copy(library, &path).unwrap();
        // SAFETY: the types are those of the C code, and the library stays loaded while they are used.
        let (library, pins, init, step) = unsafe {
            let library = Library::new(&path).unwrap();
            let pins = *library.get::<*mut Pins>("pins").unwrap();
            let init = *library.get::<unsafe extern "C" fn()>("control_init").unwrap();
            let step = *library.get::<unsafe extern "C" fn()>("control_step").unwrap();
            (library, pins, init, step)
        };
        let mut firmware = CFirmware { pins, step, pwm, adc, _library: library, _copy: copy };
        firmware.call(init);
        firmware
    }

    /// Gives the inputs to the C code, calls `function`, and sets the outputs.
    fn call(&mut self, function: unsafe extern "C" fn()) {
        // SAFETY: only this thread uses this copy of the library, and only here.
        unsafe {
            (*self.pins).adc = self.adc.read();
            function();
            self.pwm.set_duty_cycle((*self.pins).duty).unwrap();
        }
    }

    fn step(&mut self) {
        self.call(self.step);
    }
}

let mut mcu = Firmware::new(&board, 20e-6, move || CFirmware::power_on(library, pwm, adc), CFirmware::step);
```

- **Interrupts and timers**: `step` stands for the hardware that calls the firmware. Call the handlers
  from it, in the order of their priorities, and count up there what the HAL counts (its tick).
- **A function that does not return**, such as a `main` with an endless loop, or that waits in the HAL
  (`delay_ms`) for a time to pass, hangs the test, since the time goes on only between the steps.
  Call the function of the loop's body instead, moved out of `main` if it is not one yet, or run it as a
  firmware that blocks (below).
- **A bus**: the stand-in has to answer within the call. Give the struct a function pointer and a
  context for it, through which it reaches the `SpiDevice` or `I2c` in Rust.
- **Registers** that the firmware writes itself are addresses the computer does not have: define their
  names as variables of the stand-ins.
- `int` has 32 bits on the computer too, but pointers have 64 and `long` may: a firmware that keeps an
  address in a `uint32_t` does not run there.

**A `main` that never returns** runs unchanged with `board.blocking` (4.2, feature `blocking`), if the
stand-ins for the waits of the HAL call back into Rust:

```c
/* hal_host.c: set before `main` is called */
struct host { void *context; void (*delay_ms)(void *context, uint32_t ms); } host;

void HAL_Delay(uint32_t ms) { host.delay_ms(host.context, ms); }
```

```rust
#[repr(C)]
struct Host {
    context: *mut c_void,
    delay_ms: extern "C" fn(*mut c_void, u32),
}

/// `context` is the `BlockingDelay` on the stack of the task.
extern "C" fn delay_ms(context: *mut c_void, ms: u32) {
    // ... copy the outputs from the struct to the pins ...
    // SAFETY: only the C code of the task calls this, while the delay is there.
    unsafe { &mut *context.cast::<BlockingDelay>() }.delay_ms(ms);
    // ... copy the inputs from the pins to the struct ...
}

// In the closure of `AsyncFirmware::new`; `host` and `main` are looked up in a library loaded there.
let task = board.blocking(move |blocking| {
    let mut delay = blocking.delay();
    // SAFETY: as above.
    unsafe {
        *host = Host { context: (&raw mut delay).cast(), delay_ms };
        main();
    }
}).leaked();
```

- **`leaked()` is needed for C**: at the end of the run the stack of `main` is suspended in the C code, and to
  unwind it through an `extern "C" fn`, or through C code built without unwind tables, aborts the process.
  Leaked, its memory is lost until the test process ends, at every power-on.
- **Nothing the closure owns is dropped then.** Keep the library and the temporary directory of its copy outside
  the closure, or the directory stays on the disk: for example in a `Vec` in the test, declared before the firmware.
- Join the interrupts with it (4.2): an async task that calls their handlers, which run while `main` waits.
- A loop that waits for a flag of an interrupt without a call of the HAL hangs the test. If it reads the
  time (`HAL_GetTick`), let its stand-in call `blocking.next_point()` when the time has not changed since the last call.

### 4.6 The current in each power mode

For a device that sleeps, `Board::power_modes` gives the current of its supply pin (section 2.4) in each mode. The
modes are an enum of the test, and the currents are from the datasheet or a measurement:

```rust
#[derive(DevicePins)]
struct Mcu { vdd: SupplyCharacteristics, led: OutputCharacteristics }

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode { Run, DeepSleep }

let board = Board::new();
let power = board.power_modes(Mcu::VDD, Mode::Run, |mode| match mode {   // starts in `Run`
    Mode::Run => 20e-3,
    Mode::DeepSleep => 10e-6,
});
let delay = board.delay();
let mut mcu = AsyncFirmware::new(&board, || {
    let (power, mut delay) = (power.clone(), delay.clone());
    async move {
        loop {
            delay.delay_ms(10).await;   // the time the work takes on the target
            power.during(Mode::DeepSleep, delay.delay_ms(990)).await;
        }
    }
});
deck.run_with(DeviceModels::new().with("mcu", &mut mcu))?;
let asleep = power.log().time_in(&Mode::DeepSleep);
```

- **`during(mode, future)`** goes back to the mode before when the future ends or is cancelled (a sleep in a
  `select` with an interrupt). `enter(mode)` changes the mode until the next change; it is for a firmware
  with `Firmware`, or one in C. If it forgets to change back after a sleep, the estimate is too low, so prefer
  `during`. A firmware that blocks waits for it: `blocking.wait(power.during(Mode::DeepSleep, delay.delay_ms(990)))`,
  with `delay` from `board.delay()`.
- **Code takes no time in the simulation**, so `Run` without a delay in it adds nothing to the charge. A mode
  that is left at the time it was entered gives a warning in the result: add a delay with the time the code
  takes on the target. If it is short enough to leave out, `power.allow_instant_modes()` silences the warning.
- **A mode has to last longer than the transition of the pin** (`SupplyCharacteristics::new(1e-6)`) for its
  charge to be right, as the current ramps in that time.
- **Several loads**: call `power_modes` once for each part that changes its mode on its own (the CPU, a radio, the
  ADC). Their currents add up. Tasks that run at the same time need one each, too: of the `during`s of one
  `PowerModes`, the one started last counts, and if they overlap without being nested, the run gives a warning.
- The modes set the whole current of the device itself on the pin. That of an LED or a line comes on top (section
  2.4). For a chip on a bus, give its device a supply pin, and set the current in its model with
  `io.set_supply_current`.
- **The charge in each mode**: `power.log().charge_by_mode(&current)?` divides a current of the same analysis among the
  modes (`get(&Mode::Run)`, `total()`, `Display`). Give it the current into the **supply pin**, from an `Ammeter` between
  the pin and its decoupling capacitors, not that of the battery: the capacitors deliver much of the current of a short
  `Run`, and are charged again in the sleep. `warnings()` of the result tells if a mode has much less charge than
  its own current gives.
- The parts that take the current of the battery, and its life, are in a power budget
  ([`verification.md`](verification.md#9-power-budget) section 9).
- `power.log()` has the times at which the modes were entered in the last transient analysis, and the time spent
  in each. Each power-on starts in the initial mode. Entering a mode before the run is a panic.
- A `match` without a wildcard makes a mode added later without a current a compile error.

A firmware built for the target cannot depend on this crate. As for `AdcChannel` (4.1), it defines a trait of its
own, implemented by its HAL on the target and by the test here:

```rust
// The firmware.
trait Sleep { async fn deep_sleep_ms(&mut self, ms: u32); }

// The test.
struct SimulatedSleep { power: PowerModes<Mode>, delay: Delay }
impl Sleep for SimulatedSleep {
    async fn deep_sleep_ms(&mut self, ms: u32) {
        self.power.during(Mode::DeepSleep, self.delay.delay_ms(ms)).await;
    }
}
```

### 4.7 Firmware in a process of its own

Some RTOSes can be built as a program for the computer, with a simulated clock and emulated drivers (for example the
board `native_sim` of Zephyr). Such a firmware needs no stand-ins: run the program, and exchange its inputs
and outputs with the circuit at a fixed period. Which way to take for a firmware that is not written with
`embedded-hal`:

| | Take it for |
|---|---|
| a shared library (4.5) | functions that are called and return: a control loop, interrupt handlers |
| `board.blocking` (4.2, 4.5) | a `main` that never returns, without an RTOS |
| a process (this section) | an RTOS with its own scheduler and a build for the computer |

Each run is then a new process: its variables are as at power-on, and a crash is an error of the test and does not
end it.

`FirmwareProcess` starts the program, and is the Rust side of the exchange. Here it is for the circuit of
`pwm_dac_firmware`, with the time and a duty of 0 to 1000 as the outputs and a code of the ADC as the input:

```rust
use cuprite_wire::spice::cosim::{DeviceIo, DeviceModel, FirmwareProcess, peripherals::{Adc, Periodic, Pwm}};

struct Regulator {
    process: Option<FirmwareProcess>,
    exchange: Periodic,                        // Periodic::new(5e-6, 0.0)
    pwm: Pwm,
    adc: Adc,
}

impl DeviceModel for Regulator {
    fn step(&mut self, io: &mut DeviceIo<'_>) {
        if io.is_first_point() {               // a power-on: the process before is killed
            let console = File::create("console.log").unwrap();
            let mut program = Command::new("./firmware");
            let timeout = Duration::from_secs(10);
            self.process = Some(FirmwareProcess::start(program.stdout(console), timeout).unwrap());
        }
        self.pwm.update(io);
        if self.exchange.due(io) {
            let mut outputs = [0; 16];         // `struct outputs` in C
            let adc = self.adc.read(io) as u16;
            self.process.as_mut().unwrap().exchange(&mut outputs, &adc.to_ne_bytes()).unwrap();
            let time_us = u64::from_ne_bytes(outputs[..8].try_into().unwrap());
            assert_eq!(time_us, (io.time() * 1e6).round() as u64, "the clocks differ");
            let duty = u16::from_ne_bytes(outputs[8..10].try_into().unwrap());
            self.pwm.set_duty(f64::from(duty) / 1000.0);
        }
    }
}
```

The program connects to the TCP port of 127.0.0.1 in the environment variable `CUPRITE_FIRMWARE_PORT`
(`FirmwareProcess::PORT`). At each period it **sends its outputs first, then waits until it has read its inputs**.
Copy the files for it, `link_host.c` and `link_host.h`, from
[`examples/firmware_process/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/firmware_process):
they know only two buffers and their sizes, so they fit any board (POSIX sockets: Linux and macOS). What is left is the
meaning of the values, in the build for the computer only:

```c
/* link.c */
#include "link_host.h"

struct outputs { uint64_t time_us; uint16_t duty; uint8_t unused[6]; } outputs;
struct inputs { uint16_t adc; } inputs;

void link_step(uint64_t time_us) {             /* called by a timer every 5 us, from time 0 */
    outputs.time_us = time_us;                 /* after `link_open()`, once */
    link_exchange(&outputs, sizeof outputs, &inputs, sizeof inputs);
}
```

`firmware.c` beside them is a whole program for the circuit above, without an RTOS.

- **The clock of the firmware has to be simulated**, so that it stands still while `link_exchange` waits. Then the
  two stay in step without anything else. Send the time and compare it as above: a clock that runs on, or
  a timer with another period, is then an error at once. Send it in microseconds or ticks of the RTOS: rounded to
  milliseconds, it hides a timer that fires a tick late.
- **Exchange more often than the control loop runs.** The outputs sent are those computed from the inputs of an
  exchange before, so the loop has a delay of one period more than on the target. This firmware, with a control
  loop every 20 us, settles at 1.00 V with an exchange every 5 us, but oscillates between 0.6 V and 1.5 V
  with one every 10 us. Each exchange is also a time point of ngspice, so do not make it shorter than needed.
- **Mistakes are errors, and the test does not hang**: a program that ends (with its exit status), does not connect or
  answer within the timeout, or sends more or fewer bytes than `outputs` has. The timeout is in real time. Mind
  the padding of the C structs, and that both sides have the same number of bytes of the inputs.
- **The console** of the firmware mixes with the output of the tests unless `Command::stdout` gives it a file. With tests
  in parallel, give each a file of its own.
- Dropping the `FirmwareProcess` kills the program, but not other processes it has started: let a script that
  starts the firmware `exec` it.
- How to get a timer and the emulated drivers in the firmware is in the documentation of the RTOS.

**With Zephyr** (`native_sim`), the firmware is compiled without the headers of the computer, and has no sockets of
the computer. Add `link_host.c` to the part that is compiled for the computer, and `link.c` to the firmware as usual:

```cmake
target_sources(native_simulator INTERFACE ${CMAKE_CURRENT_SOURCE_DIR}/link_host.c)
target_sources(app PRIVATE link.c)
```

Set `CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME=n`, or the run takes at least the simulated time, and
`CONFIG_SYS_CLOCK_TICKS_PER_SEC` so that the period of the exchange is a whole number of ticks. A `k_timer` calls
`link_step`.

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
firmware time are not: test the interval that matters, with the state the model starts from.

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
- A failed step returns `VerilatorError::Command` with the log, and keeps its build directory;
  other errors remove it.
- Ports are taken in the order of their declaration; a port of several bits gives a pin per bit,
  `<name>_<bit>` from the most significant bit. A character that a pin name cannot have is written as
  `__0` and its code (`a__024b` for the port `a$b`). `model.inputs()` / `model.outputs()` list them, to
  build a `DCosim` with other characteristics per pin. Inout ports, ports wider than 32 bits and
  ports whose pins are not valid pin names of the part (`gnd`, `ref`, or a scalar `q_0` next to a
  bus `q`) are not supported (`VerilatorError::Ports`).
- Verilator is cycle-based: the design advances on input changes (the shim uses `After_input`),
  so it needs a clock or other inputs to do anything. Delays (`#10`) need `--timing`, which this
  build does not support.
- Icarus Verilog is not supported
  ([`doc/dev/spice_netlist_format.md`](dev/spice_netlist_format.md#69-verilog-in-d_cosim) section 6.9).
