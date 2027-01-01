# cuprite_wire_embedded_hal

[`embedded-hal`](https://crates.io/crates/embedded-hal) 1.0 implementations backed by a
co-simulated device of [cuprite_wire](https://crates.io/crates/cuprite_wire), so that the control
logic of a firmware, written against the `embedded-hal` traits, runs unchanged against a circuit
simulated with ngspice.

```rust,no_run
use cuprite_wire_embedded_hal::{Board, Firmware};
use cuprite_wire::spice::{
    cosim::{DeviceModels, DevicePins},
    digital::{InputCharacteristics, OutputCharacteristics},
};
use embedded_hal::digital::{InputPin, OutputPin};

// The firmware's code: generic over the embedded-hal traits.
struct Mirror<I, O> { button: I, led: O }

impl<I: InputPin, O: OutputPin> Mirror<I, O> {
    fn step(&mut self) {
        let pressed = self.button.is_low().unwrap();
        self.led.set_state(pressed.into()).unwrap();
    }
}

// The test: the pins of the device named "mcu" in the deck of the test bench.
#[derive(DevicePins)]
struct Mcu { button: InputCharacteristics, led: OutputCharacteristics }

fn test(deck: &cuprite_wire::spice::SpiceDeck) {
    let board = Board::new();
    let (button, led) = (board.input_pin(Mcu::BUTTON), board.output_pin(Mcu::LED));
    let mut firmware = Firmware::new(&board, 10e-6, move || Mirror { button, led }, Mirror::step);
    deck.run_with(DeviceModels::new().with("mcu", &mut firmware)).unwrap();
}
```

The firmware runs as a periodic task: `Firmware` makes the task with its closure at time 0 of the
simulation (as the firmware initializes before its loop), then calls its step function every
period (as a timer interrupt or the body of a super loop would), and the pins handed to it read the
circuit at that time and drive it from then on. Digital input, output and open-drain pins, PWM and minimal
ADC and DAC channel traits are provided, and `SpiDevice`s and `I2c` buses reaching models of the chips on
them (`SpiChip`, `I2cChip`), each with the pins of a co-simulated device of its own. `full_duplex` gives
the model of an SPI chip the bytes on the bus, however the driver splits them into operations.

Blocking waits (`DelayNs`) cannot advance the simulated time from inside a step: write the waits as
states of the periodic task, write the firmware as async tasks, or run it on a stack of its own (below).
With the feature `async`, `AsyncFirmware` runs a firmware written as a future (the body of an
embassy task, or several joined) against the `embedded-hal-async` 1.0 traits: `Wait` on the
input pins, `DelayNs` and the async `SpiDevice` and `I2c` wait in the simulated time, and a
transaction takes the time of its transfer at the bus clock.

With the feature `blocking`, `Board::blocking` runs a firmware that blocks: a driver on the
`embedded-hal` traits that calls `delay_ms`, or a `main` that never returns, also one in C. It is a
future for `AsyncFirmware`, on a stack of its own (the crate `corosensei`), so interrupts are async
tasks joined with it. WebAssembly does not have it.

`Board::power_modes` gives the current of the device in each of its modes (`Run`, `DeepSleep`), on a supply pin, for
the average current of a board whose microcontroller sleeps.

The same firmware and chips also run without a circuit and without ngspice, on a `DeviceBench` of
cuprite_wire: fast enough to test the errors and timeouts of a driver, or a power loss at every
moment, in hundreds of cases. With the feature `async`, `Board::block_on` runs a test written as a
future there, until it completes.

## Requirements

The ngspice shared library (`libngspice0` on Debian and Ubuntu), loaded at run time, except to run
without a circuit. See the
[requirements of cuprite_wire](https://github.com/hyranno/cuprite_wire#requirements).

## Documentation

- [API documentation](https://docs.rs/cuprite_wire_embedded_hal)
- [Running firmware with a circuit](https://github.com/hyranno/cuprite_wire/blob/main/doc/firmware.md), and
  [co-simulation with Rust models](https://github.com/hyranno/cuprite_wire/blob/main/doc/cosimulation.md),
  which it builds on
- [The examples](https://github.com/hyranno/cuprite_wire/tree/main/crates/embedded_hal/examples):
  firmware with a PWM DAC, an SPI ADC and DAC, and an I2C EEPROM, and the power budget of a node that
  sleeps

## License

MIT
