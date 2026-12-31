# Bringing a Circuit into pcbnew

This document explains how a netlist written by cuprite_wire
([`kicad_netlist_usage.md`](kicad_netlist_usage.md)) becomes a board in pcbnew, and how the board
follows later changes of the circuit. [`getting_started.md`](getting_started.md#8-into-pcbnew)
section 8 has the steps in short.

The commands are those of `cargo-cuprite`:

```sh
cargo install cargo-cuprite
```

| Command | Use |
|---|---|
| `cargo cuprite footprints <directory>` | copy the footprint libraries of the crates into the project (section 1) |
| `cargo cuprite check-footprints <netlist>...` | check that the footprints and their pads exist (section 2) |
| `cargo cuprite check-board <netlist> <board>` | find a board that was not imported again after a change (section 4) |

## 1. Footprint libraries

pcbnew has to know the footprint libraries the netlist names. Those of KiCad need nothing more. The parts
of `cuprite_wire::basic` use the library `cuprite_basic`, which is in the crate, and other crates of parts
may have their own. Copy them into the project, e.g. into `libs` beside the `.kicad_pro` file:

```sh
cargo cuprite footprints libs
```

This takes the library from the version of `cuprite_wire` that the project uses, and those that other
crates of parts declare ([`vendor_models.md`](vendor_models.md#7-publishing-and-using-a-crate-of-parts) section 7).
Add the lines it prints to the `fp-lib-table` file beside the `.kicad_pro` file, or the directories in
Preferences → Manage Footprint Libraries (Project Specific Libraries). The paths are relative to the KiCad
project, so the copies and the table can be committed.

Run the command again after an update of the crates: it replaces what changed, also changes of your own,
and warns of footprints the crates do not have. In CI, `cargo cuprite footprints --check libs` copies
nothing and fails if the copies differ.

## 2. Checking the footprints

```sh
cargo cuprite check-footprints --footprints libs my_board.net
```

A footprint or a pad that is missing is an error, and the command fails, for CI. A pad that no pin of the
part is on, such as a forgotten exposed pad, is a warning; with `--deny-warnings` the command fails for it too.

`--footprints` names the directory of the copies; libraries in it come before those of KiCad, which are
looked up as by `kicad_part!` (`KICAD10_FOOTPRINT_DIR`, `KICAD9_FOOTPRINT_DIR`, then
`/usr/share/kicad/footprints`; the variables may be in `[env]` of `.cargo/config.toml`). The command reads
only the files, so KiCad need not be installed if all the libraries are in `libs`.

A library in `libs` with the name of one of KiCad hides all of that library, also in KiCad, which uses only one
library for a nickname. Copy the other footprints you need into it, or give it a name of its own.

## 3. Importing the netlist

In pcbnew, open the board and import the netlist (File → Import → Netlist...). After a change of the
circuit, export the netlist again and import it into the same board.

pcbnew links each footprint to its component by UUID, so the footprints already placed keep their places,
new ones are added and the nets are updated. Removing footprints is an option of the import dialog
(section 6). The UUIDs come from the instance names
([`circuits.md`](circuits.md#4-instance-names) section 4), not from the reference designators, which may be
numbered differently after parts are added. To keep those too, e.g. for a board that is already made, see
[`circuits.md`](circuits.md#41-references) section 4.1.

## 4. Checking the board against the netlist

To find a board that was not imported again, e.g. in CI, compare it with the netlist:

```sh
cargo run > my_board.net
cargo cuprite check-footprints --deny-warnings --footprints libs my_board.net
cargo cuprite check-board --deny-warnings my_board.net my_board.kicad_pcb
```

Without `--deny-warnings`, the commands print the warnings but succeed, which is easy to miss in CI.

`check-board` fails if

- a component is missing on the board,
- a component on the board is not in the netlist any more, or is excluded from the board in it, or
- a reference, value, field, footprint, flag (DNP, exclude from BOM) or the net of a pad differs. An
  automatic net name that changed counts too: the import updates it. Of the path of a SPICE model
  (`Sim.Library`) only the name of the file is compared.

Where only references or automatic net names differ, as after a part was added before the others, they are
listed at the end.

A footprint linked to no component is a warning. For one you added by hand, set "Not in schematic" in its
properties, or make it a part of the circuit, as a mounting hole can be
([`kicad_part_macro.md`](kicad_part_macro.md#3-pins-and-pads) section 3).

The placement and the tracks are not checked; `kicad-cli pcb drc` does that. The board must be saved by
KiCad 8 or newer.

### 4.1 Net classes

The width of the tracks and the clearance of a net are those of its net class. Give the class in the code:

```rust
circuit.net_class(vbus, "H_PWR");
```

This writes it into the netlist, but pcbnew does not take it from there: the nets get their classes from the
project (`.kicad_pro`). There, in File > Board Setup > Design Rules > Net Classes, add the class `H_PWR` with its
rules, and a pattern that gives it to the net. `check-board` compares the two for the nets that have a class in
the code, and warns if

- the project does not give a net the class of the netlist. The warning has the pattern to add, as it is written in
  `netclass_patterns` of the `.kicad_pro` (edit the file only while the project is closed in KiCad):

  ```text
  warning: my_board.kicad_pro: the net "VBUS" has the net class "H_PWR" in the netlist, but not in the project: its rules have no effect on the net. Add the pattern {"netclass":"H_PWR","pattern":"VBUS"}
  ```

- the project gives such a net another class too,
- the project has no class with the name, as after a typing mistake, or
- a pattern of the project is for no net of the netlist (section 5).

A net can have several classes. For each rule, KiCad takes the class with the highest priority that has it. One
pattern may be for many nets (`/heater/*`): `check-board` only looks at which classes the nets get. Label the
nets you give a class: the automatic name of a net (`Net-(R1-Pad2)`) changes with the references, and the pattern
is then for another net or none.

## 5. After renaming an instance

If the name of an instance or of a subcircuit changed, the footprints of its parts are no longer found by
their UUIDs, and an import would add new ones to be placed again. `check-board` says which those are.

Import once with "Link footprints using symbol references" selected in the dialog: the footprints with the
same reference keep their places and get the new UUIDs. Make no other change that renumbers the parts
before it.

Copper zones follow the nets that are renamed with a subcircuit (`/a/X` to `/b/X`), but the net classes do
not. `check-board` reads the project (`.kicad_pro`) beside the board, and warns of patterns of net classes
that are for no net any more, whose clearances and widths DRC would no longer check.

## 6. Removed and unpopulated parts

The footprint of a part removed from the circuit, or excluded from the board, stays on the board unless
the import dialog is set to remove it, but it is no longer linked to a component. If the part comes back in
a later netlist, pcbnew adds a new footprint beside the old one, to be placed again.

To leave a part unpopulated, keep it in the circuit and mark it with `.dnp()`
([`circuits.md`](circuits.md#21-overriding-an-instance) section 2.1): its footprint stays linked.
