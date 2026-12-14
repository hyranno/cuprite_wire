# Describing Circuits

This document explains how to describe a circuit with cuprite_wire: parts, nodes, labels and
subcircuits, and how errors are reported. The same circuit is exported to KiCad
([`kicad_netlist_usage.md`](kicad_netlist_usage.md)), simulated
([`spice_netlist_usage.md`](spice_netlist_usage.md)), checked ([`erc.md`](erc.md)) and drawn
([`schematic.md`](schematic.md)). The API reference is on [docs.rs](https://docs.rs/cuprite_wire).
`examples/sensor_frontend/` shows a whole board with subcircuits, parts from its own libraries, and tests.

## 1. Pipeline

```rust
let netlist = circuit             // CircuitBuilder
    .build(&options)              // BuiltCircuit: subcircuits expanded (never fails)
    .to_netlist()?;               // Netlist: format-independent, nets resolved and named
netlist.to_kicad()?;              // KicadNetlist (doc/kicad_netlist_usage.md)
netlist.to_spice()?;              // SpiceNetlist (doc/spice_netlist_usage.md)
netlist.erc(&ErcSettings::default());   // ErcReport (doc/erc.md)
netlist.to_schematic();                 // Schematic: a drawing for netlist2svg (doc/schematic.md)
```

- `build()` always succeeds. Problems found while describing the circuit (invalid names, ...) are
  kept and reported by `to_netlist()`.
- `to_netlist()`, `to_kicad()` and `to_spice()` return `Err(CircuitErrors)` with **all** errors
  found, not just the first, and the warnings found so far (section 6).
- The output is deterministic: the same circuit always gives the same bytes.

## 2. Parts

Parts are usually generated from KiCad libraries with `kicad_part!`
([`kicad_part_macro.md`](kicad_part_macro.md)) or from SPICE models with `spice_part!`
([`spice_part_macro.md`](spice_part_macro.md)). `cuprite_wire::basic` has ready-made basic parts.
Parts can also be written by hand.

`Part` is format-independent. Format-specific information is returned as an `Option`:

```rust
impl Part for Passive {
    fn ref_prefix(&self) -> String { "R".into() }      // reference prefix
    fn pin_ids(&self) -> Vec<String> { vec!["1".into(), "2".into()] }
    fn value(&self) -> String { "10k".into() }
    fn kicad(&self) -> Option<KicadPartInfo> { ... }         // doc/kicad_netlist_usage.md section 2
    fn spice(&self) -> Option<SpicePartInfo> { ... }         // doc/spice_netlist_usage.md section 2
    // fn internal_connections(&self) -> Vec<Vec<String>>   (empty by default)
    // fn global_labels(&self) -> Vec<(String, String)>     (empty by default)
    // fn extra_pin_types(&self) -> BTreeMap<String, PinType> (doc/erc.md section 2)
    // fn unit_pins(&self) -> Vec<UnitPins>                  (empty by default; see below)
}
```

A part type must also implement `Debug` and `Clone`, and be `'static` (`Part` has `Any` as a
supertrait), so it cannot borrow data: own it, or share it with `Arc`.

- **One pin ID corresponds to one footprint pad**, as in KiCad symbols. A part with several pads
  of the same function (e.g. six GND pins) has one pin ID per pad. The exception is KiCad 10's duplicate pins
  (several pins with different names or types on one pad), which must be connected inside the part.
- Pins connected inside the part are declared with `internal_connections()`; they are connected
  when the part is instantiated (like stacked pins in a KiCad symbol). Groups sharing a pin are
  merged into one. `PartPins::of(&part)` gives the pin IDs and the merged groups, as the netlist
  sees them (`Component::pins`); the checks of the format-specific information take it.
- Pins connected to global nets by the part itself are declared with `global_labels()` as
  `(pin ID, net name)`: each instance puts `NetLabel::global(<net name>)` on them, as KiCad
  connects hidden `power_in` pins (`kicad_part!` generates it for them).
- Parts supporting different formats may be mixed in one circuit (e.g. a simulation-only voltage
  source next to a connector that has no SPICE model). Only exporting such a circuit to the
  unsupported format is an error (`KicadUnsupported`, `SpiceUnsupported`). There is no option to
  skip unsupported parts; for SPICE, parts that should not be simulated are excluded explicitly
  (`SpicePartInfo::Excluded`).
- A part with several units (e.g. a quad comparator) lists the pins of each unit with
  `unit_pins()`, from unit 1, as a `UnitPins` keyed by the pin's role in the unit
  (`UnitPins::new([("out", "1"), ("in_n", "2"), ("in_p", "3")])`); the instance's nodes are then
  indexed by unit and role (section 3). The pins in no unit are common to every unit. A pin is in
  one unit only and has one role, and `UnitPins::new` panics if a role is given twice; with KiCad information, the units of `unit_pins()` must be those
  of the pins' `KicadPinInfo::unit` (0 for a common pin).
- An instance can override the value, footprint, fields, flags (DNP, ...) and SPICE description
  (`with_spice`, `with_spice_params`) of its part, e.g. `Resistor0603::new("10k").dnp()`, with `PartExt`
  ([`kicad_netlist_usage.md`](kicad_netlist_usage.md#2-kicad-information-of-parts) section 2).

## 3. Nodes, parts and subcircuits

```rust
let mut circuit = CircuitBuilder::new();
let node = circuit.add_node();
let r = circuit.instantiate_part(resistor);          // automatic name
let c = circuit.instantiate_part(Named("c_bypass", capacitor));
circuit.connect(node, r["1"]);
circuit.label(c["2"], NetLabel::global("GND"));
let amp = circuit.instantiate_subcircuit(Named("amp_left", Follower));
circuit.connect(amp.output, node);
```

`instantiate_part` returns the nodes of the part's pins as a `circuit::PartNodes`, indexed by pin
ID as `&str` or `&String` (`r["1"]`, `u[&format!("in_{ch}")]`). An unknown pin ID panics with the
part's pin IDs; `get` returns an `Option` instead, and `iter` / `ids` list the pins in the order of
`Part::pin_ids`.

For a part with units (`Part::unit_pins`), `unit(n)` gives the nodes of unit `n` (from 1) as a
`circuit::UnitNodes`, indexed by role, with the pins common to every unit under their pin IDs:

```rust
let u = circuit.instantiate_part(DualComparator);
for (unit, channel) in (1..).zip(&channels) {
    circuit.connect(u.unit(unit)["in_p"], channel.sense);
    circuit.connect(u.unit(unit)["out"], channel.fault);
}
circuit.connect(u.unit(1)["vcc"], vcc); // a common pin, by its pin ID
```

A unit the part does not have panics (`get_unit` returns an `Option`), and so does a role the unit
does not have (`get`).

The units of a part can also be placed in different subcircuits, like the units of a KiCad symbol
placed on the sheet of each channel. `shared_part` instantiates the part in a circuit and returns
a `circuit::SharedPart`, which is passed to the generators of the subcircuits (a field of the
generator); `place_unit` places one of its units there and returns the unit's nodes, as
`unit(n)` does:

```rust
#[derive(Debug, Clone)]
struct Channel {
    comparator: SharedPart,
    unit: u32,
}

impl SubcircuitGenerator for Channel {
    // ...
    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: ChannelPorts) {
        let u = c.place_unit(&self.comparator, self.unit);
        c.connect(u["in_p"], ports.threshold);
        c.connect(u["out"], ports.fault);
    }
}

let comparator = board.shared_part(Named("comparator", Lm339::new()));
let power = board.place_unit(&comparator, 5); // the supply unit, on the board itself
for unit in 1..=4 {
    let channel = board.instantiate_subcircuit(Named(
        &format!("channel{unit}"),
        Channel { comparator: comparator.clone(), unit },
    ));
    // ...
}
```

- The part belongs to the circuit that called `shared_part`: its name, reference, UUID and path
  are those it would have with `instantiate_part` there, and the netlist has one component. The
  nodes of a placement are connected to the part when that circuit is built. The pins common to
  every unit are in every placement, and are one net.
- A unit can be placed in that circuit and in any subcircuit inside it, at any depth. A
  `SharedPart` placed in another circuit (one built separately) is reported as
  `ForeignSharedPart`. A subcircuit is generated for each of its instances, so a shared part made
  inside a subcircuit is a different part in each instance.
- A unit placed twice is reported as `DuplicateUnitPlacement`, and a unit the part does not have
  panics.
- A unit that is not placed has no pins, as in KiCad: its pins are left out of ERC, the
  KiCad netlist, the schematic and the snapshot, and ERC reports the unit instead (`MissingUnit`,
  [`erc.md`](erc.md#31-units-that-are-not-placed) section 3.1). The SPICE netlist keeps them, since
  the model has every pin, and their inputs float: ngspice cannot find the operating point of a
  model whose inputs have no DC path ("singular matrix"). `to_spice` warns about such a part
  (`UnplacedUnitPinsFloating`, logged and in `SpiceNetlist::warnings`) when a pin of a unit that is
  not placed is alone on its net. A test bench that simulates one channel with a part of its own
  places the other units too and ties their inputs, which also silences the warning, or sets
  `rshunt` ([`spice_netlist_usage.md`](spice_netlist_usage.md#32-simulator-settings-and-convergence)
  section 3.2). A shared part none of whose units are placed is still a component, with no UUID in
  its `tstamps`; KiCad has no such state.
- A subcircuit that places a unit of a part outside it is checked alone with `check_subcircuit`
  ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5) by giving it a `SharedPart` of its own,
  made by another builder: `CircuitBuilder::<()>::new().shared_part(Lm339::new())`.

`examples/comparator_bank.rs` places the four comparators of an LM339 in four channels.

Nodes are `circuit::Node`s. A node belongs to the builder that created it: using it in another
builder (e.g. a node of the outer circuit inside a subcircuit's generator) is reported as
`CircuitErrorKind::ForeignNode` when the circuit is converted to a netlist. Pass nodes into a
subcircuit through its interface. A clone of a builder shares the nodes made before cloning, but
a node made by one of them afterwards is foreign to the other.

A subcircuit is a `SubcircuitGenerator`. Its `Interface` type lists the nodes the circuit around
it connects to, usually as a struct deriving `subcircuit::Interface`, generic over the type of its
fields. The generator gets the interface nodes inside the subcircuit, and `instantiate_subcircuit`
returns the corresponding new nodes in the outer circuit, in the same struct:

```rust
#[derive(Interface)]
pub struct FollowerPorts<T = Node> {
    pub input: T,
    pub output: T,
    pub vcc: T,
    pub gnd: T,
}

impl SubcircuitGenerator for Follower {
    type Options = ();
    type Interface = FollowerPorts;
    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: FollowerPorts) {
        // `c` has only the interface nodes; add the parts and connect them to `ports.input`, ...
    }
}
```

`Interface` is also implemented for arrays (`type Interface = [Node; 2]`) and for `()`.
The same struct holding other values gives them per interface node, e.g. the pin types of
`check_subcircuit` ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).

`names()` lists the field names (or the indices of an array) in order, and `value(name)` looks a
value up by its name. They let a table of names wire a block with many ports, such as the pin
assignment of a microcontroller:

```rust
const PIN_ASSIGNMENT: [(&str, &str); 3] = [("sda", "PB7"), ("scl", "PB6"), ("led", "PA5")];

let mcu = circuit.instantiate_part(Named("mcu", Stm32g031()));
let ports = circuit.instantiate_subcircuit(Named("io", IoBlock));
for (signal, pin) in PIN_ASSIGNMENT {
    let port = ports.value(signal).expect("a port of IoBlock");
    circuit.connect(*port, mcu[pin]);
}
```

`from_fn` builds the struct from a function of the index, which with `names()` gives a value per
name ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).

The generator is run when the circuit is built. `instantiate_subcircuit(generator)` gives it the
options the circuit is built with (its `Options` must be the same type, e.g. `()`);
`generator.with_options(f)` instead derives its own options from them with the function `f`:

```rust
let amp = circuit.instantiate_subcircuit(Amplifier.with_options(|board: &BoardOptions| board.amp.clone()));
```

### Boards

In a circuit of several boards, `instantiate_board` instantiates a subcircuit as a board of its own.
Any generator can be one; the same generator can also be a part of a single board with
`instantiate_subcircuit`.

```rust
let supply = circuit.instantiate_board(Named("supply", Supply));
let load = circuit.instantiate_board(Named("load", Load));
circuit.connect(supply.vout, load.vin);
circuit.connect(supply.gnd, load.gnd);   // without it, the GND of the boards are two nets
```

- Boards are connected only where the circuit around them connects them. A global label connects
  the nodes on its board, and those outside the boards connect each other (section 5), so ERC
  finds a missing ground wire, and a simulation has the voltage drop of a wire described with a
  resistor.
- ERC also warns of an interface node of a board that is connected to nothing outside it, and of a
  wire between nets that the boards name differently
  ([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2).
- Connectors are wired by their pin numbers with `connect_pins` and `connect_pin_map`
  ([below](#wiring-by-pin-number)).
- Parts of the circuit around the boards (a motor, a panel switch) are on no board.
- A board inside a board is reported as `NestedBoard`, and a unit of a shared part placed on a board
  that does not have the part as `SharedPartAcrossBoards`. A board can be inside a subcircuit that
  is not a board.

The built circuit is the whole one, for ERC and simulation. `BuiltCircuit::boards` gives the circuit
of each board, for what is made per board: the KiCad netlist, the BOM, the snapshot and the
schematic.

```rust
let built = circuit.build(&options);
built.to_netlist()?.erc(&settings);                    // the whole circuit
for board in built.boards() {
    let netlist = board.circuit().to_netlist()?;       // this board alone
    netlist.to_kicad()?.write(&mut File::create(format!("{}.net", board.name()))?)?;
}
```

- A part on a board has the reference it has on the board alone, after the name of the board in the
  whole circuit: `R1` of `supply` is `supply/R1` in the messages of ERC and in the whole circuit's
  snapshot and schematic. Parts outside the boards are numbered separately (`R1`).
- The circuit of a board is the same as if the board were described alone: references, net names,
  instance paths and UUIDs do not change when it is put in a circuit of several boards, nor with
  the other boards. Its interface is connected to nothing, so run ERC on the whole circuit, or on a
  board with `check_subcircuit` ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).
- `to_kicad` on the whole circuit is an error (`KicadNetlistOfBoards`): a KiCad netlist is that of
  one board.

### Wiring by pin number

When the interface of a board is the pins of its connector, the wires are pairs of pin numbers.
`connect_pins` connects the same numbers, and `connect_pin_map` those in a table, from 1. They take
arrays, slices and iterators of nodes, on boards or not:

```rust
// The interface of each board is `[Node; N]`: the pins of its connectors in order.
let control = circuit.instantiate_board(Named("control", Control));   // a header of 20 pins, then one of 6
let power = circuit.instantiate_board(Named("power", Power));         // a header of 20 pins
let panel = circuit.instantiate_board(Named("panel", Panel));         // a header of 4 pins

circuit.connect_pins(&control[..20], power);                          // a flat cable, or mating connectors
circuit.connect_pin_map(&control[20..], panel, [(1, 4), (2, 3), (6, 1)]);   // a harness
circuit.connect_pin_map(a, b, (1..=20).map(|pin| (pin, 21 - pin)));   // a cable that reverses the order
```

- `connect_pins` with different numbers of pins is reported as `PinCountMismatch`, where a loop over
  `zip` would leave the rest unconnected.
- A number in the table that the connector does not have is reported as `UnknownPinNumber`, and one
  that is twice on the same side as `DuplicatePinNumber`. Where a wire splits to two pins, add the
  second one with `connect`.
- One node may be at several positions of a row, e.g. a ground on two pins of a connector.
- A table may leave pins out. ERC reports those of a board that are connected to nothing, and a
  table that connects different signals, if the boards label them
  ([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2).

`instantiate_part`, `instantiate_subcircuit` and `instantiate_board` record the calling source location with `#[track_caller]`, which is used in error
messages (section 6).

## 4. Instance names

Every part and subcircuit instance has a name, unique per kind in its (sub)circuit. Names make the
sheet paths of nets (section 5) and the UUIDs of the KiCad netlist, which pcbnew uses to keep
footprints linked to components ([`kicad_netlist_usage.md`](kicad_netlist_usage.md#3-uuids)
section 3).

- Wrapping the part or the generator in `circuit::Named` gives an explicit name
  (`Named("amp_left", Follower)`, also around `with_options`). Names must be non-empty, must not
  contain `#`, `{` or control characters, and must be unique per kind in one (sub)circuit.
- Otherwise the instance gets an automatic name `<base>#<n>`, numbered per
  kind in each (sub)circuit: the reference prefix for parts (`R#1`, `R#2`) and
  `SubcircuitGenerator::base_name()` for subcircuits (by default the type name without module path
  and generic arguments, e.g. `RcStage#1`).

> **Note:** an automatic name changes when a part of the same kind is added or removed before it
> in the same (sub)circuit, and changing an automatic name to an explicit one changes it once.
> Either changes the UUID, so pcbnew no longer links the footprint to the component.
> Give explicit names to parts whose placement you want to keep.

Reference designators (`R1`, `R2`, ...) are numbered in instantiation order over the whole circuit,
or on each [board](#boards) (`supply/R1`).

## 5. Net names

`circuit.label(node, label)` names the net containing `node`:

| Label | Connects | Net name |
|---|---|---|
| `NetLabel::global("GND")` | every node with the same global name | `GND` |
| `NetLabel::global("GND")` on a [board](#boards) | nodes with the same global name on the same board | `supply:GND` |
| `NetLabel::local("OUT")` | nodes with the same local name in the same subcircuit instance | `/OUT`, `/amp_left/OUT` |
| (none) | - | `Net-(R1-Pad2)`, `Net-(U1-OUT)`, `unconnected-(U1-NC-Pad7)` |

- Sheet paths are made from the instance names of the subcircuits (`/amp_left/stage#1/`).
  `/` in names is written as `{slash}`, so `{` is not allowed in explicit names and labels.
- A net with several names is not an error (as in KiCad). The name is chosen by:
  global over local (those outside the boards first), then the label in the shallower subcircuit instance, then the smallest name.
  A `MultipleNetNames` warning is reported, and the other names still connect nets
  (a net labeled `ALPHA` and `ZED` is connected to another net labeled `ZED`). Each board has its
  own names for a net, so a net named `supply:GND` and `load:GND` gives no warning; one named
  `load:GND` and `load:PGND` does.
  `netlist::Net::labels` keeps every label of the net with the path of the instance it is in,
  and `Net::label_names()` lists the names. ERC compares the names that different boards give a net
  ([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2).
- An unnamed net is named after one of its pins, as Eeschema does: `Net-(<ref>-<pin name>)`, or
  `Net-(<ref>-Pad<number>)` for a pin without a name or named as its pad number. A pin name shared
  by several pins of the part is followed by the pad (`Net-(U1-GND-Pad5)`); duplicate pins (on the
  same pad) and `no_connect` pins do not count as sharing the name, as in KiCad. For a part with
  several units (`KicadPartInfo::units`), a pin written by its name gets the reference of its
  unit (`Net-(U1B-OUT)`), only the pins of that unit (and those of every unit) count for a shared
  name, and a pin of every unit is a candidate in each unit. Pins written by their
  name alone are preferred, and among them the smallest name in string order (not natural order:
  `Net-(R10-Pad1)` before `Net-(R9-Pad1)`); the pin type does not matter. A net of a single pin is
  `unconnected-(...)`. Pins of parts without KiCad information are used only if no pin has it,
  by their pin IDs.
- A labeled net without any part pin is not written and gives a `LabelOnlyNet` warning.
- Two different nets with the same name are an error (`DuplicateNetName`).

SPICE node names are derived from these names
([`spice_netlist_usage.md`](spice_netlist_usage.md#4-node-names-and-ground) section 4).

## 6. Errors and warnings

Each error and warning carries a trace: the source location that caused it, followed by the
locations where the enclosing subcircuits were instantiated. `Display` prints them innermost first:

```
error: R3: no footprint is assigned
  at src/filters.rs:42:13
  in subcircuit instantiated at src/main.rs:18:5
```

Errors raised by `to_netlist` (`CircuitErrorKind`):

| Error | Cause |
|---|---|
| `InvalidName` | empty name or label, `#` in an explicit name, or `{` or a control character in an explicit name or label; a reference prefix (`Part::ref_prefix`) that is empty, ends with a digit, or contains whitespace, a control character, `?`, `#`, `/` or `{`; a `SubcircuitGenerator::base_name` used for an automatic name that is empty or contains `#`, `{` or a control character |
| `DuplicateInstanceName` | the same explicit name twice in one (sub)circuit (the note points at the first) |
| `ForeignNode` | a node created by another builder (section 3) |
| `DuplicatePinId` / `UnknownPinId` | duplicate pin IDs; unknown pin IDs in internal connections, in `Part::global_labels`, in the keys of `Part::extra_pin_types` or in `Part::unit_pins` |
| `DuplicatePinType` | a pin with a type both in its KiCad pin information and in `Part::extra_pin_types` |
| `DuplicateUnitPin` | a pin in more than one unit of `Part::unit_pins`, or with more than one role |
| `UnitRoleCollision` | a role name in `Part::unit_pins` that is the pin ID of a pin common to every unit |
| `UnitPinMismatch` | a pin whose unit in `Part::unit_pins` is not its unit in the KiCad pin information (`KicadPinInfo::unit`; a pin in no unit must have 0) |
| `DuplicateUnitPlacement` | a unit of a shared part placed more than once (section 3; the note points at the first placement) |
| `ForeignSharedPart` | a unit of a shared part placed outside the circuit that has the part and the subcircuits inside it (section 3) |
| `SharedPartAcrossBoards` | a unit of a shared part placed on a board that does not have the part (section 3) |
| `NestedBoard` | a board inside another board (section 3) |
| `PinCountMismatch` | `connect_pins` with different numbers of nodes (section 3) |
| `UnknownPinNumber` / `DuplicatePinNumber` | a pin number in the table of `connect_pin_map` that the nodes do not have, or that is twice on one side (section 3) |
| `DuplicateRef` | two parts with the same reference designator |
| `DuplicateNetName` | two nets with the same name |

Errors specific to a format are listed in
[`kicad_netlist_usage.md`](kicad_netlist_usage.md#5-errors) section 5 and
[`spice_netlist_usage.md`](spice_netlist_usage.md#4-node-names-and-ground) section 4.

Warnings (`MultipleNetNames`, `LabelOnlyNet`) are kept in `Netlist::warnings` and in the ERC report,
and are also emitted with `log::warn!` (target `cuprite_wire::error`); nothing is printed unless
the program installs a logger such as `env_logger`. When a conversion fails, `CircuitErrors` keeps
them next to the errors (`errors` and `warnings` fields), and its `Display` prints the errors, then
the warnings, since a warning may explain an error (a net with several names next to a duplicate
net name).
The warnings of the conversion to SPICE (`UnplacedUnitPinsFloating`, `SimulatedValueDiffers`,
`DnpSimulated`, `ToleranceNotInTransient`, `UnknownGroundNet`, `MisreadLimitFunction`;
[`spice_netlist_usage.md`](spice_netlist_usage.md#4-node-names-and-ground) section 4) are in
`SpiceNetlist::warnings()` instead, logged in the same way, and are not in the ERC report. Later
steps have warnings of their own, logged too: `Simulation::warnings()` (what ngspice printed,
[`spice_netlist_usage.md`](spice_netlist_usage.md#5-running-ngspice) section 5),
`KicadBom::warnings()` ([`kicad_netlist_usage.md`](kicad_netlist_usage.md#6-bill-of-materials)
section 6) and `IbisBuffer::notes()` ([`ibis.md`](ibis.md)). Checks based on the electrical types of
pins (ERC) are a separate step, `Netlist::erc`; see [`erc.md`](erc.md).
