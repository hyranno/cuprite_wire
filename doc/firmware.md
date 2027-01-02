# Running Firmware with a Circuit

This document explains how to run the firmware of a microcontroller in a co-simulation with the circuit
around it, or in a test without a circuit: firmware written with the `embedded-hal` traits, in C, or on an
RTOS. It builds on [`cosimulation.md`](cosimulation.md), which explains the devices, their pins and the
models that stand for them (sections 1 and 2).

The crate `cuprite_wire_embedded_hal` (`crates/embedded_hal`) runs the control logic of a firmware
written against the `embedded-hal` 1.0 traits (and, with the feature `async`, the
`embedded-hal-async` 1.0 traits), unchanged, as the model of a device. The examples, run with
`cargo run -p cuprite_wire_embedded_hal --example <name>` (`--features async` for the async
ones):

| Example | Firmware |
|---|---|
| [`pwm_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/pwm_dac_firmware.rs) | the regulator of [`cosimulation.md`](cosimulation.md#3-peripherals) section 3 as a firmware module depending only on `core` and `embedded-hal` |
| [`spi_adc_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/spi_adc_dac_firmware.rs) | a periodic task reading a delta-sigma ADC and writing a DAC on an SPI bus |
| [`async_adc_dac_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/async_adc_dac_firmware.rs) | the same as async tasks: waits for the ADC's data-ready line, joined with a heartbeat LED |
| [`i2c_eeprom_firmware`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/i2c_eeprom_firmware.rs) | async: keeps a setting in an I2C EEPROM across two power-ons (transient analyses), and a power loss at many moments without a circuit (section 4) |
| [`sleep_power_budget`](https://github.com/hyranno/cuprite_wire/blob/main/crates/embedded_hal/examples/sleep_power_budget.rs) | async: a node that sleeps, with the average current of its cell by part and by mode, and the life of the cell (section 6) |

```rust
use cuprite_wire_embedded_hal::{Board, Firmware};

let board = Board::new();
let (pwm, adc) = (board.pwm(Mcu::PWM, 10e-6, 1000), board.adc(Mcu::ADC, 12, 3.3));
let mut mcu = Firmware::new(&board, 20e-6, move || Regulator::new(pwm, adc), Regulator::step);
deck.run_with(DeviceModels::new().with("mcu", &mut mcu))?;
let regulator = mcu.into_task().unwrap();   // check its state after the run
```

A firmware is set up in three steps: a `Board` hands out the pins and buses of the device (section 1), a
runner makes the firmware's task with a closure and runs it (section 2), and the chips on the buses are models
of the test (section 3). Section 4 runs all this without a circuit, section 5 a firmware written in C, section
6 gives the current of a device that sleeps, and section 7 runs a firmware as a program of its own.

## 1. The board and its pins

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
| `spi_device(device, clock, chip)` | `SpiDevice` (blocking and async), section 3 |
| `i2c_bus(clock)` | `I2c` (blocking and async), section 3 |
| `delay()` | async `DelayNs` (feature `async`) |
| `power_modes(pin, initial, current)` | none: the current of the device in each of its modes, section 6 |

- The errors are `Infallible`, except on the I2C bus (`embedded_hal::i2c::ErrorKind`).
- **Create the pins and buses before the run** and move them into the closure making the task
  (section 2). The pins read the circuit and drive it only while the firmware runs; creating a pin once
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

## 2. Running the firmware: `Firmware` and `AsyncFirmware`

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
| At an accepted point | the chips' `step` (section 3), then the task, if due | the chips' `step`, then the future |

In both, the outputs set at a point change from that point on, and the firmware's device is one of the devices
of the netlist ([`cosimulation.md`](cosimulation.md#21-one-model-for-several-devices-peers) section 2.1): the
chips on its buses are its peers, so they and the firmware see each other at the same point, but another
device with a model of its own sees the firmware's outputs at the next point.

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
- The async transactions on SPI and I2C take the time of the transfer (section 3).

Several tasks are joined into one future by the firmware (e.g. `embassy_futures::join`). Tasks
sharing a bus serialize their transactions as on the target (e.g. with a mutex around the bus);
the runner does not. What a task signals to another one (a signal, a channel, a mutex released)
arrives at the same time, whatever their order in the `join`, as the future is polled again at the
same point while it is woken. A signal given by the model of another device, called after the
firmware, arrives at the next point.

A loop that waits for a flag and yields (`while !done() { yield_now().await }`) looks again at every point. It
would be polled without end, so after 1000 polls at one point the future goes on at the next, with a warning
in the result (`warnings()`, [`cosimulation.md`](cosimulation.md#2-writing-a-model) section 2), once per run.
For such a loop nothing is late; tasks that hand over more than that at one time are, which the warning is
for. If the firmware waits in such loops, say so with `board.allow_busy_loops()`, which silences the warning
and changes nothing else.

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
as a future for `AsyncFirmware` or `block_on` (section 4):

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

## 3. Chips on SPI and I2C buses

A chip on a bus (an ADC, a DAC, an EEPROM, a sensor) is a model of the test, implementing `SpiChip` or
`I2cChip`, with the pins of a `CosimDevice` of its own (its analog pins, a data-ready output). The bus lines
are not in the circuit: transactions are modeled whole, not bit by bit. The firmware's model takes the chips'
devices as peers ([`cosimulation.md`](cosimulation.md#21-one-model-for-several-devices-peers) section 2.1):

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

## 4. Testing a firmware without a circuit

The steps of a driver, its errors and timeouts, or a power loss while it stores data do not need the circuit,
but many cases. `DeviceBench` ([`cosimulation.md`](cosimulation.md#23-running-the-models-without-a-circuit)
section 2.3) runs the same firmware with the same `Board` and models of the chips, without ngspice: the
transfers still take their time at the bus clock, and a write cycle or a conversion its own.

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
let result = result.deny_warnings()?;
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

## 5. Firmware written in C

This section calls the C code from the test. A firmware on an RTOS that can be built for the computer is easier to
run as a program of its own (section 7).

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

**A `main` that never returns** runs unchanged with `board.blocking` (section 2, feature `blocking`), if the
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
- Join the interrupts with it (section 2): an async task that calls their handlers, which run while `main` waits.
- A loop that waits for a flag of an interrupt without a call of the HAL hangs the test. If it reads the
  time (`HAL_GetTick`), let its stand-in call `blocking.next_point()` when the time has not changed since the last call.

## 6. The current in each power mode

For a device that sleeps, `Board::power_modes` gives the current of its supply pin
([`cosimulation.md`](cosimulation.md#24-the-current-from-the-supply) section 2.4) in each mode. The modes are
an enum of the test, and the currents are from the datasheet or a measurement:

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
- The modes set the whole current of the device itself on the pin. That of an LED or a line comes on top
  ([`cosimulation.md`](cosimulation.md#24-the-current-from-the-supply) section 2.4). For a chip on a bus, give
  its device a supply pin, and set the current in its model with `io.set_supply_current`.
- **The charge in each mode**: `power.log().charge_by_mode(&current)?` divides a current of the same analysis among the
  modes (`get(&Mode::Run)`, `total()`, `Display`). Give it the current into the **supply pin**, from an `Ammeter`
  between the pin and its decoupling capacitors, not that of the battery: the capacitors deliver much of the current of
  a short `Run`, and are charged again in the sleep. `warnings()` of the result tells if a mode has much less charge
  than its own current gives.
- The parts that take the current of the battery, and its life, are in a power budget
  ([`verification.md`](verification.md#9-power-budget) section 9).
- `power.log()` has the times at which the modes were entered in the last transient analysis, and the time spent
  in each. Each power-on starts in the initial mode. Entering a mode before the run is a panic.
- A `match` without a wildcard makes a mode added later without a current a compile error.

A firmware built for the target cannot depend on this crate. As for `AdcChannel` (section 1), it defines a trait of its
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

## 7. Firmware in a process of its own

Some RTOSes can be built as a program for the computer, with a simulated clock and emulated drivers (for example the
board `native_sim` of Zephyr). Such a firmware needs no stand-ins: run the program, and exchange its inputs
and outputs with the circuit. Which way to take for a firmware that is not written with `embedded-hal`:

| | Take it for |
|---|---|
| a shared library (section 5) | functions that are called and return: a control loop, interrupt handlers |
| `board.blocking` (sections 2 and 5) | a `main` that never returns, without an RTOS |
| a process (this section) | an RTOS with its own scheduler and a build for the computer |

Each run is then a new process: its variables are as at power-on, and a crash is an error of the test and does not
end it.

`FirmwareProcess` starts the program, and is the Rust side of the exchange. There are two ways to exchange:

| | Take it for |
|---|---|
| `exchange` at a fixed period (section 7.1) | a control loop, or a firmware that reacts to the circuit at any time |
| `receive`, then `send` at the time of the request (section 7.2) | a firmware that sleeps, and wakes up by its own clock |

### 7.1 An exchange at a fixed period

Here it is for the circuit of `pwm_dac_firmware`, with the time and a duty of 0 to 1000 as the outputs and a
code of the ADC as the input:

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
- **The console** of the firmware mixes with the output of the tests unless `Command::stdout` gives it a file. With
  tests in parallel, give each a file of its own.
- Dropping the `FirmwareProcess` kills the program, but not other processes it has started: let a script that
  starts the firmware `exec` it.
- How to get a timer and the emulated drivers in the firmware is in the documentation of the RTOS.

### 7.2 A firmware that sleeps

A firmware that sleeps most of the time needs no exchange at a fixed period, which would cost time points of ngspice
while nothing happens. It can send a request with its time each time it uses the hardware, so that a sleep of an hour is
one request. The answer, such as a code of the ADC, is known only when the circuit has come to that time:
`receive` takes the request, and `send` answers it later (`exchange` is the two at once). With `AsyncFirmware` (section
2), its future waits in between, and the pins, the chips on the buses and the power modes (section 6) work as they are:

```rust
/* struct request { uint64_t time_us; uint8_t asleep, led, unused[6]; }; the answer is the uint16_t of the ADC */
let mut mcu = AsyncFirmware::new(&board, || {      // a power-on: a new process
    let (board, power, mut delay) = (board.clone(), power.clone(), board.delay());
    let (mut led, mut adc) = (led.clone(), adc.clone());
    let mut program = Command::new("./firmware");
    let mut process = FirmwareProcess::start(&mut program, Duration::from_secs(10)).unwrap();
    async move {
        loop {
            let mut request = [0; 16];
            process.receive(&mut request).unwrap();
            let time_us = u64::from_ne_bytes(request[..8].try_into().unwrap());
            let now_us = (board.time() * 1e6).round() as u64;
            let left_us = time_us.checked_sub(now_us).expect("a request in the past");
            let wait = delay.delay_us(left_us.try_into().unwrap());
            match request[8] {
                0 => wait.await,
                _ => power.during(Mode::DeepSleep, wait).await,
            }
            led.set_state((request[9] != 0).into()).unwrap();
            process.send(&adc.read().to_ne_bytes()).unwrap();
        }
    }
});
```

The firmware calls the same `link_exchange`, with the time of its clock at the call, whether it has slept since the last
request (not at the start, where no time has passed), and its outputs from then on.

- **The firmware does not see the circuit between two requests.** An interrupt from a pin that wakes it needs an
  exchange at a fixed period: how late it is seen is then one period.
- **Round the time of the simulation to the unit of the firmware**, as above: it may be off by a rounding error, also to
  just after the request. A request that is still in the past is a mistake in the clock of the firmware.
- **The time that work takes belongs in the firmware** (a `k_sleep` or `k_busy_wait` for a conversion), with a request
  at its end. If the test waits longer than until the time of the request, the next one may be in the past.
- The simulation stands still while `receive` waits, which has the timeout of the start. From then until `send` there
  is no timeout, as the firmware waits for the simulation.
- **The order is checked**: a `receive` before the last request is answered, and a `send` without a request, are
  errors. A firmware that has ended or sent more in the meantime is an error of `send`.

### 7.3 With Zephyr

For `native_sim`, the firmware is compiled without the headers of the computer, and has no sockets of
the computer. Add `link_host.c` to the part that is compiled for the computer, and `link.c` to the firmware as usual:

```cmake
target_sources(native_simulator INTERFACE ${CMAKE_CURRENT_SOURCE_DIR}/link_host.c)
target_sources(app PRIVATE link.c)
```

Set `CONFIG_NATIVE_SIM_SLOWDOWN_TO_REAL_TIME=n`, or the run takes at least the simulated time, and
`CONFIG_SYS_CLOCK_TICKS_PER_SEC` so that the period of the exchange is a whole number of ticks. A `k_timer` calls
`link_step`.
