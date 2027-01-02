# Describing Circuits

This document explains how to describe a circuit with cuprite_wire: parts, nodes, labels and
subcircuits, and how errors are reported. The same circuit is exported to KiCad
([`kicad_netlist_usage.md`](kicad_netlist_usage.md)), simulated
([`spice_netlist_usage.md`](spice_netlist_usage.md)), checked ([`erc.md`](erc.md)) and drawn
([`schematic.md`](schematic.md)). The API reference is on [docs.rs](https://docs.rs/cuprite_wire).
[`examples/sensor_frontend/`](https://github.com/hyranno/cuprite_wire/tree/main/examples/sensor_frontend)
shows a whole board with subcircuits, parts from its own libraries, and tests.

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
    type Pins = PartNodes;                             // the pins are indexed by ID (section 3)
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
  unsupported format is an error (`KicadUnsupported`, `SpiceUnsupported`). For SPICE, parts that should
  not be simulated are excluded explicitly (`SpicePartInfo::Excluded`), or by the test bench
  (`SpiceOptions::exclude_unsupported`,
  [`spice_netlist_usage.md`](spice_netlist_usage.md#parts-without-a-model), "Parts without a model").
- A part with several units (e.g. a quad comparator) lists the pins of each unit with
  `unit_pins()`, from unit 1, as a `UnitPins` keyed by the pin's role in the unit
  (`UnitPins::new([("out", "1"), ("in_n", "2"), ("in_p", "3")])`); the instance's nodes are then
  indexed by unit and role (section 3). The pins in no unit are common to every unit. A pin is in
  one unit only and has one role, and `UnitPins::new` panics if a role is given twice; with KiCad
  information, the units of `unit_pins()` must be those of the pins' `KicadPinInfo::unit` (0 for a
  common pin).
- An instance can override the value, footprint, fields, flags (DNP, ...), SPICE description and more
  of its part, e.g. `Resistor0603::new("10k").dnp()` (section 2.1).

### 2.1 Overriding an instance

An instance can override the reference, value, footprint, fields, flags and SPICE description of its
part with the methods of `PartExt` (implemented for every part and `Box<dyn Part>`), without writing
a new part:

```rust
use cuprite_wire::parts::PartExt;

c.instantiate_part(Resistor0603::new("10k").dnp());
c.instantiate_part(Resistor0603::new("10k").with_field("MPN", "RC0603FR-0710KL"));
c.instantiate_part(Resistor0603::new("10k").with_footprint("Resistor_SMD:R_0805_2012Metric"));
```

The methods return an `Overridden`, on which they can be chained. Its instance has the same pins as that of
the part. Its type depends on the part (`Overridden<Resistor0603Nodes>`), so write the parameter of a
function that takes any part, with overrides or not, as `part: impl IntoPart` (`circuit::IntoPart`). One that
takes any part and returns it with overrides names the type of its pins:

```rust
fn general<P: Part>(part: P) -> Overridden<P::Pins> {
    part.with_tolerance(Tolerance::percent(1.0))
}
```

`Part` alone is enough, since every part has the methods of `PartExt`; the bound `P: Part + PartExt` does not
compile here, as the compiler does not see that the `Pins` of the two are the same type.

The methods are:

| Method | Overrides |
|---|---|
| `with_ref` | the reference (`R4`), otherwise automatic (section 4.1) |
| `with_ref_prefix` | the reference prefix (`RST` for one of several equal buttons), otherwise that of the type (section 4.1) |
| `with_value` | the value |
| `with_footprint` | the footprint, as `"Library:Name"` or a `LibId`; another form is the error `InvalidFootprint` of `to_netlist`. Whether it exists is not checked here ([`kicad_part_macro.md`](kicad_part_macro.md#21-variants-of-a-part) section 2.1) |
| `with_field` | a field: replaces that of the part or appends one; not `Reference`, `Value` or `Footprint`, which is the error `ReservedFieldName` of `to_kicad` |
| `dnp`, `exclude_from_bom`, `exclude_from_board` | sets the flag |
| `with_in_bom(true)`, `with_on_board(true)` | clears the flag that the KiCad symbol has, e.g. `in_bom no` of a fiducial; `false` sets it |
| `with_spice` | the SPICE description (below) |
| `with_behavioral` | the SPICE description, as lines that name the pins (below) |
| `with_spice_params` | instance parameters of the SPICE elements (below) |
| `with_model_params` | parameters of the `.model` of the SPICE elements (below) |
| `with_tolerance`, `with_param_tolerance` | the tolerance of the value or of a parameter, for corners and Monte Carlo ([`verification.md`](verification.md#5-tolerances) section 5) |
| `with_ratings` | the maximum ratings, for the stress check ([`verification.md`](verification.md#7-ratings-and-stress) section 7) |
| `with_schematic_symbols` | the symbols in a schematic drawing ([`schematic.md`](schematic.md#3-symbols) section 3) |

The KiCad overrides do not change what is simulated, and `to_spice`
warns where that may be a mistake: about a DNP part, which is still simulated (`DnpSimulated`),
and about a value given by `with_value` that the `R`, `C` or `L` element of the part does not have
(`SimulatedValueDiffers`). Both are silent if the instance has a `with_spice` or a `with_behavioral`, such as
`.dnp().with_spice(SpicePartInfo::Excluded)` to leave the part out of the simulation too.

`with_spice` replaces the SPICE description (`SpicePartInfo`, with pin IDs as in a hand-written part,
[`spice_netlist_usage.md`](spice_netlist_usage.md#2-defining-parts) section 2), e.g. of a part
whose model `kicad_part!` cannot convert:

```rust
// An ideal amplifier for the first unit of a dual op-amp without a model (`spice: none`).
let amp = Lm358Soic::new().with_spice(
    SpicePartInfo::element(SpiceElement::new('E', ["1", "4", "3", "2"], "100k"))
        .with_unused_pins(["5", "6", "7", "8"]),
);
```

`with_behavioral` takes SPICE lines instead, which may have several elements and nodes of their own
([`spice_netlist_usage.md`](spice_netlist_usage.md#another-model-for-a-part), "Another model for a part"):

```rust
let inductor = Inductor0603::new("10u").with_behavioral(["L1 1 a 10u", "R1 a 2 6.8m"]);
```

Both keep the maximum ratings of the part, which are not those of its model
([`verification.md`](verification.md#7-ratings-and-stress) section 7).

`with_spice_params([("TD", "2m")])` sets instance parameters on the SPICE elements (its own or
those of `with_spice`), e.g. the `params:` of a subcircuit model for this instance. The parts of the
macros have constants for the names (`OpAmpSot23::PARAM_VOS`,
[`spice_part_macro.md`](spice_part_macro.md#1-options) section 1). A name the
subcircuit does not have is an error of `to_spice`
([`spice_netlist_usage.md`](spice_netlist_usage.md#parameters-of-one-instance),
"Parameters of one instance").

`with_model_params([("Vto", "2.5")])` sets parameters in the `.model` that the SPICE elements name instead, e.g.
the threshold of a MOSFET at the end of its spread, also if the model is in a library
([`spice_netlist_usage.md`](spice_netlist_usage.md#parameters-of-one-instance), same section).

The pins cannot be overridden: they are what the part is (its pin ID constants, the checks
against the symbol and footprint), and a different pin set is a different part.

## 3. Nodes, parts and subcircuits

```rust
let mut circuit = CircuitBuilder::new();
let node = circuit.add_node();
let r = circuit.instantiate_part(resistor);          // automatic name
let c = circuit.instantiate_part(Named("c_bypass", capacitor));
circuit.connect(node, r.p1);
circuit.label(c.p2, NetLabel::global("GND"));
let amp = circuit.instantiate_subcircuit(Named("amp_left", Follower));
circuit.connect(amp.output, node);
```

`instantiate_part` returns the nodes of the part's pins, in a type chosen by the part (`Part::Pins`).
For the parts of `kicad_part!` and `spice_part!`, those of `cuprite_wire::basic` and the simulation parts
with fixed pins (`IndependentSource`, `Diode`, ...), it is a struct with a field for each pin, named
after the part (`OpAmpSot23Nodes`). The editor lists the pins, each with its pad, its name in the symbol
and its type, and a misspelled pin is a compile error:

```rust
let amp = circuit.instantiate_part(Named("amp", OpAmpSot23::new("LMV321")));
circuit.connect(amp.out, amp.in_n);
```

| Pin ID | Field |
|---|---|
| `out`, `RESET_B`: an identifier | the same: `u.out`, `u.RESET_B` |
| `in`, `type`: a keyword of Rust | `u.r#in` |
| `1`: a number | `u.p1` |
| `IN+`, `6#2`: anything else | none; `u["IN+"]`, or give the pin an ID with `pins` |

Every type can also be indexed with the pin IDs, as `&str` or `&String` (`amp["out"]`,
`u[&format!("in_{ch}")]`), and has the methods of `circuit::PartNodes`: `get` returns an `Option`, and
`iter` / `ids` list the pins in the order of `Part::pin_ids`. An unknown pin ID panics with the part's
pin IDs. Parts whose pins are known only at run time (`Behavioral`, a `CosimDevice` without
[`DevicePins`](cosimulation.md#11-the-pins-of-a-device), a `Box<dyn Part>`) and
hand-written parts (`type Pins = PartNodes;`) have a `PartNodes` itself, without fields.

`instantiate_connected` also connects the pins, given as pairs of a pin ID and a node, which suits the many
small parts between two nets:

```rust
circuit.instantiate_connected(Named("r1", Resistor0603::new("10k")), [("1", vcc), ("2", out)]);
circuit.instantiate_connected(
    Named("d1", DiodeSod123::new("1N4148W")),
    [(DiodeSod123::A, out), (DiodeSod123::K, vcc)],
);
```

It returns the nodes like `instantiate_part`, also those of the pins not given, which stay unconnected. A pin
ID the part does not have panics, and the same pin twice is an error (`PinGivenTwice`).

Different parts have different types: for an array of them, take the `PartNodes` in each
(`[&*sine, &*pulse]`). A function that takes any part (`part: impl IntoPart`) indexes the result with
the pin IDs.

The arms of a `match` or an `if` that choose a part need one type too. If only the simulation differs, such as a
MOSFET at the end of its spread or a failed one, use the same part with other overrides (section 2.1);
`into_overridden` gives the arm without any the same type:

```rust
let q = circuit.instantiate_part(match case {
    Case::Nominal => Mosfet2N7002::new().into_overridden(),
    Case::HighThreshold => Mosfet2N7002::new().with_model_params([("Vto", "2.5")]),
    Case::Shorted => Mosfet2N7002::new().with_behavioral(["R1 d s 10m", "R2 g s 1G"]),
});
```

For different parts whose pins have the same IDs, `PinNodes::from_nodes` converts the nodes to the type of one of
them. The nodes stay the same, and it panics if a pin of that type is missing:

```rust
use cuprite_wire::circuit::PinNodes;

let q = match vendor {
    Vendor::A => circuit.instantiate_part(MosfetA::new()),
    Vendor::B => {
        let q = circuit.instantiate_part(MosfetB::new());
        MosfetANodes::from_nodes(q.nodes().clone())
    }
};
```

Nodes are `circuit::Node`s. A node belongs to the builder that created it: using it in another
builder (e.g. a node of the outer circuit inside a subcircuit's generator) is reported as
`CircuitErrorKind::ForeignNode` when the circuit is converted to a netlist. Pass nodes into a
subcircuit through its interface. A clone of a builder shares the nodes made before cloning, but
a node made by one of them afterwards is foreign to the other.

The methods that instantiate, connect and label record the calling source location with `#[track_caller]`,
which is used in error messages (section 6) and the notes of ERC. Give a function of your own that adds parts
the attribute too. Without it, a mistake with any of its parts is reported at the same line inside the function:

```rust
/// A part with the pins `1` and `2` between two nodes.
#[track_caller]
fn between<P: IntoPart>(c: &mut CircuitBuilder, name: &str, part: P, a: Node, b: Node) -> P::Pins {
    c.instantiate_connected(Named(name, part), [("1", a), ("2", b)])
}
```

### 3.1 Subcircuits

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
    type ProbePoints = ();
    fn construct_subcircuit(&self, _options: &(), c: &mut CircuitBuilder, ports: FollowerPorts) {
        // `c` has only the interface nodes; add the parts and connect them to `ports.input`, ...
    }
}
```

`ProbePoints` are the nets and parts inside the subcircuit that tests probe
([`spice_netlist_usage.md`](spice_netlist_usage.md#41-nets-and-parts-inside-a-subcircuit) section 4.1); `()` if there
are none.

`Interface` is also implemented for arrays of nodes (`type Interface = [Node; 2]`) and for `()`.
The same struct holding other values gives them per interface node, e.g. the pin types of
`check_subcircuit` ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).

Signals that belong together, such as a bus, can be an interface of their own. A field of an interface
is a node (`T`), another interface, or an array of either:

```rust
#[derive(Interface)]
pub struct SpiPorts<T = Node> {
    pub sck: T,
    pub mosi: T,
    pub miso: T,
}

#[derive(Interface)]
pub struct McuPorts<T = Node> {
    pub spi: SpiPorts<T>,
    pub leds: [T; 8],
    pub gnd: T,
}
```

`connect_interface` connects two interfaces of the same type, each node with the one of the same name.
It takes the whole group, so no signal can be forgotten, and interfaces of different types do not
compile. Give the blocks that share signals a field of the same type:

```rust
circuit.connect_interface(&mcu.spi, &display.spi);
circuit.connect(mcu.gnd, display.gnd);
```

Use `connect` where the names are seen from each side (`tx` of one block to `rx` of the other).

`names()` lists the names of the nodes in order: the field names, the indices of an array, and the path
to each node in a field that is an interface or an array (`spi.miso`, `leds.0`; messages of ERC write
`leds[0]`, as in Rust). `value(name)` looks a value up by its name. They let a table of names wire a
block with many ports, such as the pin assignment of a microcontroller:

```rust
const PIN_ASSIGNMENT: [(&str, &str); 3] = [("sda", "PB7"), ("scl", "PB6"), ("led", "PA5")];

let mcu = circuit.instantiate_part(Named("mcu", Stm32g031()));
let ports = circuit.instantiate_subcircuit(Named("io", IoBlock));
for (signal, pin) in PIN_ASSIGNMENT {
    let port = ports.value(signal).expect("a port of IoBlock");
    circuit.connect(*port, mcu[pin]);
}
```

A generator can also be generic over a part, so that the circuit around it chooses the part or its SPICE
model ([`vendor_models.md`](vendor_models.md#7-publishing-and-using-a-crate-of-parts)
section 7).

`from_fn` builds the struct from a function of the index, which with `names()` gives a value per
name ([`erc.md`](erc.md#5-checking-a-subcircuit) section 5).

The generator is run when the circuit is built. `instantiate_subcircuit(generator)` gives it the
options the circuit is built with (its `Options` must be the same type, e.g. `()`);
`generator.with_options(f)` instead derives its own options from them with the function `f`:

```rust
let amp = circuit.instantiate_subcircuit(Amplifier.with_options(|board: &BoardOptions| board.amp.clone()));
```

**Finding repeated circuits.** Functions that build the same circuit with other values are
candidates for one subcircuit with the values as fields of its generator.
[similarity-rs](https://crates.io/crates/similarity-rs), a tool that compares the functions of Rust
sources, finds them:

```sh
cargo install similarity-rs
similarity-rs --skip-test -m 5 -t 0.8 src   # functions of 5 lines or more, 80 % similar
```

Two functions with the same RC filter that differ in the values and the instance names are reported
as 94 % similar (version 0.5.0). Review the hits by hand: it compares the code, not the circuit, so it
also lists functions that are no circuits. It does not report a circuit copied within one function,
not with `--experimental-overlap` either, nor similar `kicad_part!` declarations
([`kicad_part_macro.md`](kicad_part_macro.md#21-variants-of-a-part) section 2.1). Moving parts into a
subcircuit changes their paths, and with them the names of their nets and their UUIDs.

### 3.2 Parts with several units

A part with units (`Part::unit_pins`) made by `kicad_part!` has a field for each unit (`unit1`,
`unit2`, ...), whose fields are the roles of its pins and the pins common to every unit. Units with the same
roles have the same type:

```rust
let u = circuit.instantiate_part(DualComparator);
for (unit, channel) in [&u.unit1, &u.unit2].into_iter().zip(&channels) {
    circuit.connect(unit.in_p, channel.sense);
    circuit.connect(unit.out, channel.fault);
}
circuit.connect(u.unit1.vcc, vcc); // a common pin, the same as `u.vcc`
```

For a unit number known only at run time, and for hand-written parts, `unit(n)` gives the nodes of
unit `n` (from 1) as a `circuit::UnitNodes`, indexed by role (`u.unit(n)["out"]`), with the common pins
under their pin IDs. A unit the part does not have panics (`get_unit` returns an `Option`), and so does a
role the unit does not have (`get`).

The units of a part can also be placed in different subcircuits, like the units of a KiCad symbol
placed on the sheet of each channel. `shared_part` instantiates the part in a circuit and returns
a `circuit::SharedPart`, which is passed to the generators of the subcircuits (a field of the
generator); `place_unit` places one of its units there and returns the unit's nodes, as
`unit(n)` does (indexed by role, as the number of the unit is a value):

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

[`examples/comparator_bank.rs`](https://github.com/hyranno/cuprite_wire/blob/main/examples/comparator_bank.rs)
places the four comparators of an LM339 in four channels.

### 3.3 Boards

In a circuit of several boards, `instantiate_board` instantiates a subcircuit as a board of its own:
its global labels connect only the nodes on the board, and `BuiltCircuit::boards` gives its circuit
alone, for its KiCad netlist. `connect_pins` and `connect_pin_map` connect rows of nodes, such as the
pins of two connectors, by their numbers. See [`boards.md`](boards.md).

### 3.4 Names as types and as strings

What you name in a circuit and its tests can mostly be given as a value with a type. The editor completes it,
and a misspelled name is a compile error. The same places take strings, for the names in the last column:

| Name | As a type | Strings are needed for |
|---|---|---|
| a pin of a part | a field: `amp.out`, `u.unit2.out` (section 3) | IDs that cannot be a field (`u["IN+"]`), parts chosen at run time, hand-written parts |
| a port of a subcircuit | a field of its `Interface`: `amp.output` (section 3.1) | tables of names (`value(name)`) |
| a net to probe, or to write in a directive | a node: `deck.voltage(amp.out)`, `netlist.node(amp.out)` ([`spice_netlist_usage.md`](spice_netlist_usage.md#31-typed-analyses-and-probes) section 3.1) | nets inside a subcircuit that are not among its `ProbePoints` (`"/amp_left/FB"`) |
| a net inside a subcircuit to probe | a field of its `ProbePoints`: `deck.voltage(points.fb)` ([`spice_netlist_usage.md`](spice_netlist_usage.md#41-nets-and-parts-inside-a-subcircuit) section 4.1) | the same |
| a part to probe, a source to sweep, a part in a stress report or a power budget | the instantiated part: `deck.current(&vin)`, `deck.source(&vin)`, `report.get(&r, ..)`, `report.part(&r)` | parts inside a subcircuit that are not among its `ProbePoints` (`"/amp_left/r1"`) |
| a part inside a subcircuit to probe, change or report | a field of its `ProbePoints`: `deck.device_parameter(points.r_sense, "i")` ([`spice_netlist_usage.md`](spice_netlist_usage.md#41-nets-and-parts-inside-a-subcircuit) section 4.1) | the same |
| a pin of a co-simulated device | a constant in the model, a field in the circuit: `Mcu::PWM`, `mcu.pwm` ([`cosimulation.md`](cosimulation.md#11-the-pins-of-a-device) section 1.1) | devices whose pins are known only at run time |
| a parameter of a SPICE model | a constant: `OpAmpSot23::PARAM_VOS` ([`spice_part_macro.md`](spice_part_macro.md#1-options) section 1) | parameters of other elements (`"tc1"` of a resistor), of a `Behavioral`, and those a deferred library does not list in `params` |

Labels, net classes, instance names and the metrics of `limits` are strings: they are the names you give. A `Variation`
is keyed by the instance path.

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

### 4.1 References

Reference designators (`R1`, `R2`, ...) are numbered in instantiation order over the whole circuit,
or on each [board](boards.md#1-boards) (`supply/R1`). A part added in the middle therefore shifts the
references of those after it. There are two ways to keep the references of a board that is already made,
which are printed on it and in its documents.

`with_ref` gives one part its reference, and the automatic ones skip it:

```rust
c.instantiate_part(Named("r_load", Resistor0603::new("10k").with_ref("R4")));
```

It must be the reference prefix of the part followed by a number (`InvalidReference`). The prefix is that of
the type, or the one given with `with_ref_prefix`, such as for a button called `RST1` among others called `SW1`:
`Button::new().with_ref_prefix("RST")`. The automatic instance name then has this prefix too (`RST#1`), so name
the part to keep its UUID. On a board it is
written without the name of the board. In a subcircuit with several instances on one board, two parts
would get the same reference (`DuplicateRef`): use the second way there.

`BuiltCircuit::with_references` gives the references of the whole circuit by instance path, from the
[snapshot](verification.md#8-netlist-snapshots) of the earlier version or from a table:

```rust
let made = NetlistSnapshot::parse(include_str!("../board.snapshot"))?;
let built = board().build(&()).with_references(&made);

let built = board().build(&()).with_references([("/r_load", "R4"), ("/amp/r_feedback", "R12")]);
```

- A part at a path in the references keeps its reference. The others get numbers that are not in the
  references, so the number of a removed part is not used again as long as the references have it.
  After the snapshot is updated, it is free.
- If the snapshot is also the one that a test compares (`assert_matches`), build the circuit the same
  way in the test and in the program that writes the netlist: a new part keeps the number it first got.
  Start with a file that has only the first line of a snapshot, `# cuprite_wire netlist snapshot 1`.
- `with_ref` comes before the references given here.
- The circuits of the [boards](boards.md) get the same references. `References::with_board` adds the
  snapshot of one board, for each board of its design:
  `References::new().with_board("lamp1", &lamp).with_board("lamp2", &lamp)`.
- Parts are found by their names, so name the parts and the subcircuits. An automatic name (`R#2`) is
  that of another part after one is added before it.

`Netlist::warnings` tells what was not kept: paths without a part, after a part was removed or renamed
(`ReferencesWithoutPart`); parts or subcircuits with automatic names of which there are more or fewer
than before (`AutomaticNamesChanged`; one added and another removed is not noticed); and references a
part cannot have, such as that of a part with another prefix (`ReferenceNotKept`). They are gone when
the snapshot is updated.

## 5. Net names

`circuit.label(node, label)` names the net containing `node`:

| Label | Connects | Net name |
|---|---|---|
| `NetLabel::global("GND")` | every node with the same global name | `GND` |
| `NetLabel::global("GND")` on a [board](boards.md#1-boards) | nodes with the same global name on the same board | `supply:GND` |
| `NetLabel::local("OUT")` | nodes with the same local name in the same subcircuit instance | `/OUT`, `/amp_left/OUT` |
| (none) | - | `Net-(R1-Pad2)`, `Net-(U1-OUT)`, `unconnected-(U1-NC-Pad7)` |

- Sheet paths are made from the instance names of the subcircuits (`/amp_left/stage#1/`).
  `/` in names is written as `{slash}`, so `{` is not allowed in explicit names, nor in labels except
  for text markup.
- Labels can have KiCad's text markup: an overbar for a signal that is active low (`~{RESET}`), a subscript
  (`V_{OUT}`) or a superscript (`x^{2}`). It is part of the name: `~{RESET}` and `RESET` are different nets.
  In the simulation they are `_RESET` and `RESET`; two nets that would have the same node name there (`V_{OUT}`
  and `VOUT`) are an error of `to_spice`.
- A net with several names is not an error (as in KiCad). The name is chosen by:
  global over local (those outside the boards first), then the label in the shallower subcircuit
  instance, then the smallest name. A `MultipleNetNames` warning is reported, and the other names
  still connect nets (a net labeled `ALPHA` and `ZED` is connected to another net labeled `ZED`). Each
  board has its own names for a net, so a net named `supply:GND` and `load:GND` gives no warning; one
  named `load:GND` and `load:PGND` does. `netlist::Net::labels` keeps every label of the net with the
  path of the instance it is in, and `Net::label_names()` lists the names. ERC compares the names that
  different boards give a net ([`erc.md`](erc.md#32-circuits-of-several-boards) section 3.2).
- An unnamed net is named after one of its pins, as Eeschema does: `Net-(<ref>-<pin name>)`, or
  `Net-(<ref>-Pad<number>)` for a pin without a name or named as its pad number. A pin name shared
  by several pins of the part is followed by the pad (`Net-(U1-GND-Pad5)`); duplicate pins (on the
  same pad) and `no_connect` pins do not count as sharing the name, as in KiCad. For a part with
  several units (`KicadPartInfo::units`), a pin written by its name gets the reference of its
  unit (`Net-(U1B-OUT)`), only the pins of that unit (and those of every unit) count for a shared
  name, and a pin of every unit is a candidate in each placed unit. Pins written by their
  name alone are preferred, and among them the smallest name in string order (not natural order:
  `Net-(R10-Pad1)` before `Net-(R9-Pad1)`); the pin type does not matter. A net of a single pin is
  `unconnected-(...)`. Pins of parts without KiCad information are used only if no pin has it,
  by their pin IDs.
- A labeled net without any part pin is not written and gives a `LabelOnlyNet` warning.
- Two different nets with the same name are an error (`DuplicateNetName`).
- `NetLabel::local("GND")` and `NetLabel::global("GND")` are different nets, `/GND` and `GND`. As this is easily a
  mix-up, a `SameLocalGlobalName` warning is reported if the global label is in the subcircuit instance of the local
  one or inside it, on the same board. Use one kind of label to connect them; if they are different on purpose,
  rename one. A global label only outside the instance gives no warning, since a subcircuit cannot know the names
  around it; nor do labels that are on one net anyway.

`circuit.net_class(node, "H_PWR")` gives the net a net class of the KiCad project, for the width of its tracks
and its clearance, also from inside a subcircuit. The class must be in the project of the board too
([`pcbnew.md`](pcbnew.md#41-net-classes) section 4.1). It has no effect on the simulation, ERC and schematics.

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
| `InvalidName` | empty name or label, `#` in an explicit name, a control character in an explicit name or label, `{` in an explicit name, or in a label where it is not text markup (`~{RESET}`, section 5); a net class (`net_class`) that is empty, `Default`, or contains `,` or a control character; a reference prefix (`Part::ref_prefix`, `with_ref_prefix`) that is empty, ends with a digit, or contains whitespace, a control character, `?`, `#`, `/` or `{`; a `SubcircuitGenerator::base_name` used for an automatic name that is empty or contains `#`, `{` or a control character |
| `InvalidFootprint` | a text given to `with_footprint` that is not `Library:Name` |
| `InvalidReference` | a reference given to `with_ref` that is not the reference prefix of the part followed by a number, without leading zeros (section 4.1) |
| `DuplicateInstanceName` | the same explicit name twice in one (sub)circuit (the note points at the first) |
| `ForeignNode` | a node created by another builder (section 3) |
| `AllowanceNotOnPin` / `RuleNotAboutPins` | `erc_allow_pin` with a node that is not a pin of a part in the (sub)circuit, or with a rule about nets or parts ([`erc.md`](erc.md#4-marks) section 4) |
| `TooFewBoardNames` | `allow_board_names` with fewer than two different names ([`erc.md`](erc.md#4-marks) section 4) |
| `DuplicatePinId` / `UnknownPinId` | duplicate pin IDs; unknown pin IDs in internal connections, in `Part::global_labels`, in the keys of `Part::extra_pin_types`, in `Part::unit_pins` or in `Part::schematic_symbols` |
| `DuplicatePinType` | a pin with a type both in its KiCad pin information and in `Part::extra_pin_types` |
| `DuplicateUnitPin` | a pin in more than one unit of `Part::unit_pins`, or with more than one role |
| `UnitRoleCollision` | a role name in `Part::unit_pins` that is the pin ID of a pin common to every unit |
| `UnitPinMismatch` | a pin whose unit in `Part::unit_pins` is not its unit in the KiCad pin information (`KicadPinInfo::unit`; a pin in no unit must have 0) |
| `DuplicateUnitPlacement` | a unit of a shared part placed more than once (section 3.2; the note points at the first placement) |
| `ForeignSharedPart` | a unit of a shared part placed outside the circuit that has the part and the subcircuits inside it (section 3.2) |
| `SharedPartAcrossBoards` | a unit of a shared part placed on a board that does not have the part ([`boards.md`](boards.md#1-boards) section 1) |
| `NestedBoard` | a board inside another board ([`boards.md`](boards.md#1-boards) section 1) |
| `PinGivenTwice` | `instantiate_connected` with the same pin twice (section 3) |
| `PinCountMismatch` | `connect_pins` with different numbers of nodes ([`boards.md`](boards.md#2-wiring-by-pin-number) section 2) |
| `UnknownPinNumber` / `DuplicatePinNumber` | a pin number in the table of `connect_pin_map` that the nodes do not have, or that is twice on one side ([`boards.md`](boards.md#2-wiring-by-pin-number) section 2) |
| `DuplicateRef` | two parts with the same reference designator, given with `with_ref` (section 4.1) |
| `DuplicateNetName` | two nets with the same name |

Errors specific to a format are listed in
[`kicad_netlist_usage.md`](kicad_netlist_usage.md#5-errors) section 5 and
[`spice_netlist_usage.md`](spice_netlist_usage.md#42-errors-and-warnings-of-the-conversion) section 4.2.

Warnings (`MultipleNetNames`, `LabelOnlyNet`, `SameLocalGlobalName` for a local and a global label with one name on
different nets, `NetClassWithoutPins` for a net class on a net without part pins and labels, and those of section 4.1)
are kept in `Netlist::warnings`, the first two also in the ERC report, and are also emitted with `log::warn!`
(target `cuprite_wire::error`); nothing is printed unless the program installs a logger such as
`env_logger`. When a conversion fails, `CircuitErrors` keeps
them next to the errors (`errors` and `warnings` fields), and its `Display` prints the errors, then
the warnings, since a warning may explain an error (a net with several names next to a duplicate
net name).
The warnings of the conversion to SPICE
([`spice_netlist_usage.md`](spice_netlist_usage.md#42-errors-and-warnings-of-the-conversion) section 4.2) are in
`SpiceNetlist::warnings()` instead, logged in the same way, and are not in the ERC report. Later
steps have warnings of their own, logged too: `Simulation::warnings()` (what ngspice printed,
[`spice_netlist_usage.md`](spice_netlist_usage.md#52-warnings) section 5.2),
`KicadBom::warnings()` ([`kicad_netlist_usage.md`](kicad_netlist_usage.md#6-bill-of-materials)
section 6) and `IbisBuffer::notes()` ([`ibis.md`](ibis.md)). `deny_warnings()` of `SpiceNetlist`,
`Simulation`, `BenchResult` (of a `DeviceBench`) and `KicadBom` returns the value itself if it has no
warnings, and an error with them otherwise, e.g. `netlist.to_spice()?.deny_warnings()?`. Checks based on the electrical types of
pins (ERC) are a separate step, `Netlist::erc`; see [`erc.md`](erc.md).

`Netlist::deny_warnings` takes options, as a circuit may have some of these warnings on purpose:

```rust
let netlist = circuit.to_netlist()?.deny_warnings(&DenyOptions::default())?;
```

- A `MultipleNetNames` or `LabelOnlyNet` that the circuit allows with `erc_allow` ([`erc.md`](erc.md#4-marks)
  section 4) passes. `with_erc_allowances(false)` denies it too.
- `with_erc_settings(settings)` also lets these two pass where `settings` has their rule as `Severity::Ignore`.
- The other warnings are gone when the label, the net class or the references are corrected. To keep one,
  accept it by its kind, with its fields, so that another one of the kind is still found:

```rust
let options = DenyOptions::default().accept(|kind| {
    matches!(kind, CircuitWarningKind::NetClassWithoutPins { classes } if classes == &["HV"])
});
```

An `accept` that accepts no warning is an error too, with its location: the warning is gone, or the condition
is wrong. For options shared by several circuits, of which only some have the warning, `with_unused_accepts(true)`
allows it. The warnings that pass stay in `Netlist::warnings`.
