# Circuits of Several Boards

A product of several boards can be described as one circuit. ERC and the simulations then see the
whole product with its wiring, and each board still has a KiCad netlist, a BOM, a snapshot and a
drawing of its own. This document explains how to describe, check, simulate and export such a
circuit. The parts, nodes and subcircuits that the boards are made of are in
[`circuits.md`](circuits.md).

[`examples/supply_and_lamps/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/supply_and_lamps)
uses each section below: a supply board and two lamp boards of the same design, connected by cables.

```sh
cargo run --example supply_and_lamps --features kicad-libraries -- <directory>   # ERC, then supply.net and lamp.net
cargo test --example supply_and_lamps --features kicad-libraries                 # needs ngspice
```

## 1. Boards

A board is a subcircuit instantiated with `instantiate_board`. Any generator can be one; with
`instantiate_subcircuit`, the same generator is a part of a larger board instead.

```rust
let supply = circuit.instantiate_board(Named("supply", Supply));
let load = circuit.instantiate_board(Named("load", Load));
circuit.connect(supply.vout, load.vin);
circuit.connect(supply.gnd, load.gnd);   // without it, the GND of the boards are two nets
```

- Boards are connected only where the circuit around them connects them. A global label connects
  the nodes on its board (`supply:GND`), and those outside the boards connect each other
  ([`circuits.md`](circuits.md#5-net-names) section 5). ERC therefore finds a missing ground wire,
  and a simulation has the voltage drop of a ground wire.
- A board can be instantiated several times, like any subcircuit. Each instance has nets of its own.
- Parts of the circuit around the boards (a motor, a battery, a panel switch) are on no board. They
  are in ERC and the simulations, and in the netlist of no board.
- A part on a board has the reference it has on the board alone, after the name of the board in the
  whole circuit: `R1` of `supply` is `supply/R1` in the messages of ERC and in the whole circuit's
  snapshot and schematic. Parts outside the boards are numbered separately (`R1`). To keep the
  references of an earlier version, see [`circuits.md`](circuits.md#41-references) section 4.1.
- A board inside a board is reported as `NestedBoard`, and a unit of a shared part placed on a board
  that does not have the part as `SharedPartAcrossBoards`. A board can be inside a subcircuit that
  is not a board.

## 2. Wiring by pin number

When the interface of a board is the pins of its connectors, the wires are pairs of pin numbers.
`connect_pins` connects the same numbers, and `connect_pin_map` those in a table, from 1. They take
arrays, slices and iterators of nodes, on boards or not:

```rust
// The pins of each connector in order. A board with one connector needs no struct.
#[derive(Interface)]
struct ControlPins<T = Node> {
    header: [T; 20],
    front: [T; 6],
}

let control = circuit.instantiate_board(Named("control", Control));   // with the interface `ControlPins`
let power = circuit.instantiate_board(Named("power", Power));         // `[Node; 20]`
let panel = circuit.instantiate_board(Named("panel", Panel));         // `[Node; 4]`

circuit.connect_pins(control.header, power);                          // a flat cable, or mating connectors
circuit.connect_pin_map(control.front, panel, [(1, 4), (2, 3), (6, 1)]);   // a harness
circuit.connect_pin_map(a, b, (1..=20).map(|pin| (pin, 21 - pin)));   // a cable that reverses the order
```

- For connectors of the same type, `connect_interface(&control.header, &power)` does the same as
  `connect_pins`, and a different number of pins does not compile
  ([`circuits.md`](circuits.md#31-subcircuits) section 3.1). `connect_pins` also takes slices and
  interfaces of different types (with `values()`).
- `connect_pins` with different numbers of pins is reported as `PinCountMismatch`, where a loop over
  `zip` would leave the rest unconnected.
- A number in the table that the connector does not have is reported as `UnknownPinNumber`, and one
  that is twice on the same side as `DuplicatePinNumber`. Where a wire splits to two pins, add the
  second one with `connect`.
- One node may be at several positions of a row, e.g. a ground on two pins of a connector.
- A table may leave pins out. ERC reports those of a board that are connected to nothing, and a
  table that connects different signals (section 3).

## 3. Checking the wiring

Run ERC on the whole circuit. Besides the usual rules, it warns of an interface node of a board that
is connected to nothing outside it, and of a wire between nets that the boards name differently
([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2). In the example, with the ground wires
left out, and with the connector at one end of the cables turned round:

```text
warning: net "lamp1:GND": the interface of the board "lamp1" is not connected to anything outside the board: index [1], [2]; its pins on the board: lamp1/J1: 2, 3; lamp1/C1: 2; lamp1/D1: k; lamp1/D2: k; lamp1/D3: k; lamp1/D4: k; and 2 other pins
  at examples/supply_and_lamps/main.rs:44:22
```

```text
warning: net "supply:+5V" connects boards that name it differently: "/lamp1/MONITOR", "supply:+5V"
  at examples/supply_and_lamps/lamp.rs:33:11
  in subcircuit instantiated at examples/supply_and_lamps/main.rs:44:22
```

`index [1], [2]` are the indices of the nodes in the interface, an array, counted from 0; one in a field
of an interface is written with it (`header[1]`). The pins of the connectors (2 and 3 of `J1`) come
first among the pins of the net, and show where the wires are missing.

Both are warnings, so check in a test that there are none: `report.assert_clean()`.

The names are compared only where the boards have labels, so give a label to each net on a connector.
When a board has several connectors for copies of the same board, a signal that each copy has of its
own needs a name per connector, as the same label twice would connect the signals. Make each
connector a subcircuit with local labels: `/output1/MONITOR` and
`/output2/MONITOR` are different nets on the supply board, and both match the `MONITOR` of a lamp
board, since the names are compared without the paths.

What comes from outside the product is described in the circuit around the boards, as at the
connector of a single board:

```rust
circuit.power_flag(supply.vin);      // the adapter
circuit.no_connect(supply.aux);      // not used in this product
```

A single board is checked alone with `check_subcircuit`, its interface given the pin types of what
the cables bring ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).

## 4. Simulation

`to_spice` converts the whole circuit. The `GND` of a board is not the ground of the simulation:
give the global label `GND` outside the boards to the net that the voltages are relative to
([`spice_netlist_usage.md`](spice_netlist_usage.md#4-node-names-and-ground) section 4).

```rust
circuit.label(supply.gnd, NetLabel::global("GND"));
let drop = deck.voltage("load:GND")?;                             // the drop on the ground wire
let across = deck.voltage_between("load:+5V", "load:GND")?;       // what the load board gets
let output = deck.voltage(supply.vout)?;                          // a node of the interface of a board
let feedback = deck.voltage(points.fb)?;                          // a net inside, from `instantiate_probed_board`
let current = deck.current("/supply/source")?;                    // a part of a board by its instance path
```

To simulate the wires, connect the boards through resistors (and inductors) in place of `connect`.
ERC sees two nets in such a wire, and reports the `power_in` pins behind it as not driven
([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2). So let a function that describes the
boards take the wiring as an argument, with the direct connection for ERC and the netlists, and the
resistors for the simulation:

```rust
fn boards(cable: impl Fn(&mut CircuitBuilder, &[Node], &[Node])) -> CircuitBuilder { /* ... */ }

let product = boards(|c, a, b| c.connect_pins(a, b));
let bench = boards(|c, a, b| {
    for (&from, &to) in a.iter().zip(b) {
        let wire = c.instantiate_part(Resistor0603::new("0.5"));   // outside the boards: in no netlist
        c.connect(from, wire.p1);
        c.connect(wire.p2, to);
    }
});
```

The same argument lets a test give a wrong cable and check that ERC reports it.

## 5. The outputs of each board

`BuiltCircuit::boards` gives the circuit of each board, for what is made per board: the KiCad
netlist, the BOM, the snapshot and the schematic.

```rust
let built = circuit.build(&options);
built.to_netlist()?.erc(&settings);                    // the whole circuit
for board in built.boards() {
    let netlist = board.circuit().to_netlist()?;       // this board alone
    netlist.to_kicad()?.write(&mut File::create(format!("{}.net", board.name()))?)?;
}
```

- The circuit of a board is the same as if the board were described alone: references, net names,
  instance paths and UUIDs do not change when it is put in a circuit of several boards, nor with
  the other boards. pcbnew keeps the footprints of a board that had a netlist before.
- Instances of the same generator with the same options and values have the same netlist: write one
  of them, and make the board twice. A test can compare the two.
- The interface of a board is connected to nothing in its own circuit, so run ERC on the whole
  circuit, or on a board with `check_subcircuit` (section 3).
- `to_kicad` on the whole circuit is an error (`KicadNetlistOfBoards`): a KiCad netlist is that of
  one board.
- Check the KiCad board of each design against its own netlist, with `cargo cuprite check-board`
  ([`pcbnew.md`](pcbnew.md#4-checking-the-board-against-the-netlist) section 4).
- Commit a snapshot per design ([`verification.md`](verification.md#8-netlist-snapshots) section 8).
