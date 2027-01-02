//! Errors and warnings reported with the location in the circuit description that caused them.

use std::fmt;

use crate::{
    erc::ErcRule,
    kicad::LibIdError,
    spice::stress::Quantity,
    trace::{Loc, Trace},
};

/// An additional location related to a diagnostic (e.g. the other one of two duplicates).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Note {
    /// What the location is (e.g. "previously used here").
    pub message: String,
    /// The location the note points to.
    pub trace: Trace,
}

/// An error or a warning with the trace of its cause.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diagnostic<K> {
    /// What went wrong.
    pub kind: K,
    /// Where in the circuit description the problem was caused.
    pub trace: Trace,
    /// Other related locations.
    pub notes: Vec<Note>,
}

impl<K> Diagnostic<K> {
    /// Creates a diagnostic without notes.
    pub fn new(kind: K, trace: Trace) -> Self {
        Diagnostic {
            kind,
            trace,
            notes: Vec::new(),
        }
    }

    /// Adds a note pointing to another related location.
    pub fn with_note(mut self, message: impl Into<String>, trace: Trace) -> Self {
        self.notes.push(Note {
            message: message.into(),
            trace,
        });
        self
    }

    /// Returns this diagnostic as seen from the circuit that instantiated the subcircuit at `loc`.
    pub(crate) fn prepended(mut self, loc: Loc) -> Self {
        self.trace = self.trace.prepended(loc);
        for note in &mut self.notes {
            note.trace = note.trace.prepended(loc);
        }
        self
    }

    pub(crate) fn fmt_with_severity(
        &self,
        f: &mut fmt::Formatter<'_>,
        severity: &str,
    ) -> fmt::Result
    where
        K: fmt::Display,
    {
        write!(f, "{severity}: {}", self.kind)?;
        if !self.trace.0.is_empty() {
            write!(f, "\n{}", self.trace)?;
        }
        for note in &self.notes {
            write!(f, "\nnote: {}", note.message)?;
            if !note.trace.0.is_empty() {
                write!(f, "\n{}", note.trace)?;
            }
        }
        Ok(())
    }
}

/// The kinds of errors found in a circuit or while exporting it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CircuitErrorKind {
    /// An instance name, a net label, a reference prefix or a subcircuit base name is not allowed.
    InvalidName {
        /// The rejected name.
        name: String,
        /// Why the name is not allowed.
        reason: &'static str,
    },
    /// The footprint given to [`PartExt::with_footprint`](crate::parts::PartExt::with_footprint) is
    /// not of the form `Library:Name`.
    InvalidFootprint {
        /// The instance name of the part.
        name: String,
        /// Why the footprint is invalid.
        error: LibIdError,
    },
    /// The reference given to [`PartExt::with_ref`](crate::parts::PartExt::with_ref) is not the
    /// reference prefix of the part followed by a number.
    InvalidReference {
        /// The instance name of the part.
        name: String,
        /// The rejected reference.
        ref_name: String,
        /// The reference prefix of the part.
        prefix: String,
    },
    /// The same explicit instance name is used twice in one (sub)circuit.
    DuplicateInstanceName {
        /// The duplicated instance name.
        name: String,
    },
    /// A node created by another [`CircuitBuilder`](crate::circuit::CircuitBuilder) is used, e.g.
    /// a node of the circuit around a subcircuit inside the subcircuit. The use is ignored.
    ForeignNode,
    /// [`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin) is given a
    /// node that is not a pin of a part instantiated, or of a unit placed, in the same (sub)circuit.
    AllowanceNotOnPin {
        /// The rule to allow.
        rule: ErcRule,
    },
    /// [`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin) is given a
    /// rule whose violations are about a net or a part, not about a pin.
    RuleNotAboutPins {
        /// The rule to allow.
        rule: ErcRule,
    },
    /// [`CircuitBuilder::allow_board_names`](crate::circuit::CircuitBuilder::allow_board_names) is
    /// given fewer than two different names: boards that name a net differently have at least two.
    TooFewBoardNames {
        /// The names given.
        names: Vec<String>,
    },
    /// A unit of a shared part ([`CircuitBuilder::shared_part`]) is placed more than once
    /// ([`CircuitBuilder::place_unit`]). The second placement is ignored.
    ///
    /// [`CircuitBuilder::shared_part`]: crate::circuit::CircuitBuilder::shared_part
    /// [`CircuitBuilder::place_unit`]: crate::circuit::CircuitBuilder::place_unit
    DuplicateUnitPlacement {
        /// The instance name of the shared part.
        part: String,
        /// The unit, from 1.
        unit: u32,
    },
    /// A unit of a shared part is placed outside the circuit that has the part and the
    /// subcircuits inside it, e.g. with a [`SharedPart`](crate::circuit::SharedPart) of another
    /// circuit. The placement is ignored.
    ForeignSharedPart {
        /// The instance name of the shared part.
        part: String,
        /// The unit, from 1.
        unit: u32,
    },
    /// A unit of a shared part is placed on a board
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board))
    /// that does not have the part. The placement is ignored.
    SharedPartAcrossBoards {
        /// The instance name of the shared part.
        part: String,
        /// The unit, from 1.
        unit: u32,
        /// The instance name of the board the unit is placed on.
        board: String,
    },
    /// A board is instantiated inside another board
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board)).
    NestedBoard {
        /// The instance name of the board inside.
        board: String,
        /// The instance name of the board around it.
        outer: String,
    },
    /// A circuit with boards
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board))
    /// is converted to a single KiCad netlist, which would put their parts on one board. Convert
    /// the circuit of each board
    /// ([`BuiltCircuit::boards`](crate::circuit::BuiltCircuit::boards)).
    KicadNetlistOfBoards {
        /// The names of the boards.
        boards: Vec<String>,
    },
    /// Two rows of nodes with different numbers of nodes are connected by
    /// [`CircuitBuilder::connect_pins`](crate::circuit::CircuitBuilder::connect_pins). None of
    /// them is connected.
    PinCountMismatch {
        /// The number of nodes in the first row.
        first: usize,
        /// The number of nodes in the second row.
        second: usize,
    },
    /// The table given to
    /// [`CircuitBuilder::connect_pin_map`](crate::circuit::CircuitBuilder::connect_pin_map) has a
    /// pin number that the nodes do not have. The pair is not connected.
    UnknownPinNumber {
        /// The number, which is not one from 1 to `count`.
        pin: usize,
        /// The pair in the table.
        pair: (usize, usize),
        /// The side of the pair with the number: `"first"` or `"second"`.
        side: &'static str,
        /// The number of nodes on that side.
        count: usize,
    },
    /// The table given to
    /// [`CircuitBuilder::connect_pin_map`](crate::circuit::CircuitBuilder::connect_pin_map) has the
    /// same pin number twice on one side. The second pair is not connected.
    DuplicatePinNumber {
        /// The number.
        pin: usize,
        /// The second pair in the table with the number.
        pair: (usize, usize),
        /// The side of the pair with the number: `"first"` or `"second"`.
        side: &'static str,
    },
    /// The pins given to
    /// [`CircuitBuilder::instantiate_connected`](crate::circuit::CircuitBuilder::instantiate_connected)
    /// have the same one twice. The second node is not connected.
    PinGivenTwice {
        /// The instance name of the part.
        name: String,
        /// The pin ID.
        pin_id: String,
    },
    /// A part lists the same pin ID more than once.
    DuplicatePinId {
        /// Reference designator of the part.
        ref_name: String,
        /// The duplicated pin ID.
        pin_id: String,
    },
    /// A part refers to a pin ID that it does not have (e.g. in its internal connections or its
    /// schematic symbols).
    UnknownPinId {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID that the part does not have.
        pin_id: String,
    },
    /// A pin of a part has a type both in its KiCad pin information and in
    /// [`Part::extra_pin_types`](crate::parts::Part::extra_pin_types).
    DuplicatePinType {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID with two types.
        pin_id: String,
    },
    /// A pin of a part is in more than one unit, or has more than one role, in
    /// [`Part::unit_pins`](crate::parts::Part::unit_pins).
    DuplicateUnitPin {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID.
        pin_id: String,
    },
    /// A role name of a unit in [`Part::unit_pins`](crate::parts::Part::unit_pins) is the pin ID
    /// of a pin common to every unit, so both would have the same key in the unit's nodes.
    UnitRoleCollision {
        /// Reference designator of the part.
        ref_name: String,
        /// The unit, from 1.
        unit: u32,
        /// The role name.
        role: String,
    },
    /// The unit of a pin in [`Part::unit_pins`](crate::parts::Part::unit_pins) is not its unit in
    /// the KiCad pin information ([`crate::kicad::KicadPinInfo::unit`]).
    UnitPinMismatch {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID.
        pin_id: String,
        /// The unit of the pin in `Part::unit_pins`, from 1; 0 if it is in none (common).
        unit: u32,
        /// The unit of the pin in the KiCad pin information; 0 for every unit.
        kicad_unit: u32,
    },
    /// Two parts get the same reference designator
    /// ([`PartExt::with_ref`](crate::parts::PartExt::with_ref)), e.g. in two instances of a
    /// subcircuit. Give the references of such parts with
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references).
    DuplicateRef {
        /// The duplicated reference designator.
        ref_name: String,
    },
    /// Two different nets get the same name.
    DuplicateNetName {
        /// The duplicated net name.
        name: String,
    },
    /// The part has no KiCad information.
    KicadUnsupported {
        /// Reference designator of the part.
        ref_name: String,
    },
    /// The part has no footprint assigned.
    FootprintMissing {
        /// Reference designator of the part.
        ref_name: String,
    },
    /// The KiCad information has no entry for a pin ID of the part.
    PinInfoMissing {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID without KiCad pin information.
        pin_id: String,
    },
    /// Two pins of a part are assigned to the same pad.
    DuplicatePad {
        /// Reference designator of the part.
        ref_name: String,
        /// The footprint pad assigned to more than one pin.
        pad: String,
    },
    /// A pin of a part is in a unit the part does not have ([`crate::kicad::KicadPartInfo::units`]).
    UnknownPinUnit {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID.
        pin_id: String,
        /// The unit of the pin.
        unit: u32,
    },
    /// A text of the part for KiCad (its value, a field, a pin name, ...) contains a NUL
    /// character, where KiCad would end the text.
    KicadNulCharacter {
        /// Reference designator of the part.
        ref_name: String,
        /// The text.
        text: String,
    },
    /// A field of the part is named `Reference`, `Value` or `Footprint`, which pcbnew ignores: it
    /// takes them from the component itself. Set them with
    /// [`PartExt::with_value`](crate::parts::PartExt::with_value),
    /// [`PartExt::with_footprint`](crate::parts::PartExt::with_footprint) and
    /// [`PartExt::with_ref`](crate::parts::PartExt::with_ref).
    ReservedFieldName {
        /// Reference designator of the part.
        ref_name: String,
        /// The name of the field.
        name: String,
    },
    /// The part has no SPICE information.
    SpiceUnsupported {
        /// Reference designator of the part.
        ref_name: String,
    },
    /// An element of the part cannot be written to a SPICE netlist.
    InvalidSpiceElement {
        /// Reference designator of the part.
        ref_name: String,
        /// What is wrong with the element.
        reason: String,
    },
    /// An `X` element of the part sets a parameter its subcircuit does not have, e.g. a misspelled
    /// one in [`PartExt::with_spice_params`](crate::parts::PartExt::with_spice_params). ngspice
    /// would simulate the default values without an error.
    UnknownSpiceParam {
        /// Reference designator of the part.
        ref_name: String,
        /// The name of the subcircuit.
        subcircuit: String,
        /// The unknown parameter.
        param: String,
        /// The parameters of the subcircuit.
        known: Vec<String>,
    },
    /// The library of a SPICE model of the part, or its IBIS file, is missing, e.g. a vendor's model
    /// that has not been downloaded. Only the SPICE netlist needs it
    /// ([`SpiceElement::from_library`](crate::spice::SpiceElement::from_library)).
    SpiceLibraryMissing {
        /// Reference designator of the part.
        ref_name: String,
        /// The name of the model; for an IBIS file, the component and the pin.
        model: String,
        /// The library as given for the part, with its variables.
        library: String,
        /// Where it was looked for, or the variable that is not set.
        reason: String,
    },
    /// The model of a library read when the SPICE netlist is made cannot be used for the part: the
    /// library does not define it, its ports are not those the pins are mapped to, ngspice cannot
    /// read it, or a pin of an IBIS file cannot be simulated as asked for
    /// ([`SpiceElement::from_library`](crate::spice::SpiceElement::from_library)).
    InvalidSpiceModel {
        /// Reference designator of the part.
        ref_name: String,
        /// The name of the model; for an IBIS file, the component and the pin.
        model: String,
        /// The library as given for the part, with its variables.
        library: String,
        /// What is wrong with the model.
        reason: String,
    },
    /// A tolerance of the part is on a value its SPICE elements do not have as a number, or one
    /// where it has no effect: 0 with a tolerance in percent, or a first value that a parameter
    /// (`r=2k`) replaces; or it would make the value of an `R`, `C` or `L` element 0 or change its
    /// sign
    /// ([`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance)).
    InvalidTolerance {
        /// Reference designator of the part.
        ref_name: String,
        /// Why the value cannot be varied.
        reason: String,
    },
    /// The parameters set in the `.model` of the part cannot be: it has none, it is a subcircuit, or its
    /// library cannot be read
    /// ([`PartExt::with_model_params`](crate::parts::PartExt::with_model_params)).
    InvalidModelParams {
        /// Reference designator of the part.
        ref_name: String,
        /// Why they cannot be set.
        reason: String,
    },
    /// A rating of the part is of a quantity its SPICE elements do not give
    /// ([`PartExt::with_ratings`](crate::parts::PartExt::with_ratings)).
    InvalidRating {
        /// Reference designator of the part.
        ref_name: String,
        /// Why the quantity cannot be checked.
        reason: String,
    },
    /// A pin of the part is not used by its SPICE model and not declared unused.
    SpicePinUnmapped {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID not used by the SPICE model.
        pin_id: String,
    },
    /// A pin is on a port named `GND` (in any case) of its SPICE subcircuit, but its net is not the
    /// ground of the SPICE netlist. ngspice reads `GND` as the ground even as a port, so the model
    /// would be simulated as if the pin were grounded, without an error. Rename the port in the
    /// model, or add the net with
    /// [`SpiceOptions::ground_net`](crate::spice::SpiceOptions::ground_net) if it is a ground.
    GndPortNotGrounded {
        /// Reference designator of the part.
        ref_name: String,
        /// The pin ID.
        pin_id: String,
        /// The name of the net of the pin.
        net: String,
        /// The name of the subcircuit.
        subcircuit: String,
        /// The port, as written in the subcircuit.
        port: String,
    },
    /// The name of a net cannot be used as a SPICE node name.
    InvalidSpiceNodeName {
        /// The net name.
        name: String,
        /// Why it cannot be a SPICE node name.
        reason: String,
    },
    /// The name of an element, made from the reference of its part, cannot be used in SPICE.
    InvalidSpiceElementName {
        /// The element name.
        name: String,
        /// Why ngspice cannot read it.
        reason: String,
    },
    /// Two nets get the same SPICE node name (SPICE names are case-insensitive).
    SpiceNodeCollision {
        /// Name of one of the nets.
        name: String,
        /// Name of the other net.
        other: String,
        /// The SPICE node name both nets would get.
        node: String,
    },
    /// A simulation alias ([`CircuitBuilder::sim_alias`]) is also the name or an alias of
    /// another net.
    ///
    /// [`CircuitBuilder::sim_alias`]: crate::circuit::CircuitBuilder::sim_alias
    SimAliasCollision {
        /// The alias.
        alias: String,
        /// Name of the net it is given to.
        net: String,
        /// Name of the other net.
        other: String,
    },
    /// Two elements get the same name, ignoring case.
    SpiceElementCollision {
        /// Name of one of the elements.
        name: String,
        /// Name of the other element.
        other: String,
    },
    /// Parts define a SPICE model with the same name differently.
    SpiceModelConflict {
        /// Name of the SPICE model.
        name: String,
    },
    /// No net is the ground of the SPICE netlist.
    GroundMissing,
}

impl fmt::Display for CircuitErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CircuitErrorKind::InvalidName { name, reason } => {
                write!(f, "invalid name {name:?}: {reason}")
            }
            CircuitErrorKind::InvalidFootprint { name, error } => {
                write!(f, "part {name:?}: {error}")
            }
            CircuitErrorKind::InvalidReference {
                name,
                ref_name,
                prefix,
            } => {
                let example = format!("{prefix}4");
                write!(
                    f,
                    "part {name:?}: the reference {ref_name:?} is not {prefix:?} followed by a number, such as {example:?}"
                )
            }
            CircuitErrorKind::DuplicateInstanceName { name } => {
                write!(
                    f,
                    "instance name {name:?} is used more than once in the same circuit"
                )
            }
            CircuitErrorKind::ForeignNode => {
                write!(f, "a node of another circuit is used in this circuit")
            }
            CircuitErrorKind::DuplicateUnitPlacement { part, unit } => {
                write!(
                    f,
                    "unit {unit} of the shared part {part:?} is placed more than once"
                )
            }
            CircuitErrorKind::ForeignSharedPart { part, unit } => {
                write!(
                    f,
                    "unit {unit} of the shared part {part:?} is placed outside the circuit that has the part"
                )
            }
            CircuitErrorKind::SharedPartAcrossBoards { part, unit, board } => {
                write!(
                    f,
                    "unit {unit} of the shared part {part:?} is placed on the board {board:?}, which does not have the part"
                )
            }
            CircuitErrorKind::NestedBoard { board, outer } => {
                write!(f, "the board {board:?} is inside the board {outer:?}")
            }
            CircuitErrorKind::KicadNetlistOfBoards { boards } => {
                write!(
                    f,
                    "a KiCad netlist is that of one board, but the circuit has the boards {}; convert the circuit of each (`BuiltCircuit::boards`)",
                    boards.join(", ")
                )
            }
            CircuitErrorKind::AllowanceNotOnPin { rule } => {
                write!(
                    f,
                    "the ERC rule {rule:?} is allowed for a pin, but the node is not a pin of a part in this circuit (use `erc_allow` for a net)"
                )
            }
            CircuitErrorKind::RuleNotAboutPins { rule } => {
                write!(
                    f,
                    "the ERC rule {rule:?} is not about pins, so it cannot be allowed for one (use `erc_allow` for a rule about nets, or `ErcSettings`)"
                )
            }
            CircuitErrorKind::TooFewBoardNames { names } => {
                write!(
                    f,
                    "`allow_board_names` needs the different names that the boards give the net, at least two, but is given [{}]",
                    quoted_list(names)
                )
            }
            CircuitErrorKind::PinCountMismatch { first, second } => {
                write!(
                    f,
                    "{first} pins are connected to {second} pins by their numbers; connect some of them with a table (`connect_pin_map`)"
                )
            }
            CircuitErrorKind::UnknownPinNumber {
                pin,
                pair,
                side,
                count,
            } => {
                write!(
                    f,
                    "the pair {pair:?} of the pin map: the {side} side has no pin {pin} (it has {count} pins, numbered from 1)"
                )
            }
            CircuitErrorKind::DuplicatePinNumber { pin, pair, side } => {
                write!(
                    f,
                    "the pair {pair:?} of the pin map: pin {pin} of the {side} side is already in another pair"
                )
            }
            CircuitErrorKind::PinGivenTwice { name, pin_id } => {
                write!(
                    f,
                    "part {name:?}: pin {pin_id:?} is given twice; to connect it to a second node on purpose, use `connect`"
                )
            }
            CircuitErrorKind::DuplicatePinId { ref_name, pin_id } => {
                write!(f, "{ref_name}: pin ID {pin_id:?} is listed more than once")
            }
            CircuitErrorKind::UnknownPinId { ref_name, pin_id } => {
                write!(f, "{ref_name}: unknown pin ID {pin_id:?}")
            }
            CircuitErrorKind::DuplicatePinType { ref_name, pin_id } => {
                write!(
                    f,
                    "{ref_name}: pin ID {pin_id:?} has a type in the KiCad information and an extra type"
                )
            }
            CircuitErrorKind::DuplicateUnitPin { ref_name, pin_id } => {
                write!(
                    f,
                    "{ref_name}: pin ID {pin_id:?} has more than one role in the units of the part"
                )
            }
            CircuitErrorKind::UnitRoleCollision {
                ref_name,
                unit,
                role,
            } => {
                write!(
                    f,
                    "{ref_name}: role {role:?} of unit {unit} is also the pin ID of a pin common to every unit"
                )
            }
            CircuitErrorKind::UnitPinMismatch {
                ref_name,
                pin_id,
                unit,
                kicad_unit,
            } => {
                let unit_text = |unit: &u32| match unit {
                    0 => "no unit".to_string(),
                    unit => format!("unit {unit}"),
                };
                write!(
                    f,
                    "{ref_name}: pin ID {pin_id:?} is in {} of the part's units but in {} of its KiCad pin information",
                    unit_text(unit),
                    unit_text(kicad_unit)
                )
            }
            CircuitErrorKind::DuplicateRef { ref_name } => {
                write!(
                    f,
                    "reference {ref_name:?} is used by more than one part; for the parts of a subcircuit with several instances, use `BuiltCircuit::with_references` instead of `with_ref`"
                )
            }
            CircuitErrorKind::DuplicateNetName { name } => {
                write!(f, "net name {name:?} is used by more than one net")
            }
            CircuitErrorKind::KicadUnsupported { ref_name } => {
                write!(f, "{ref_name}: the part cannot be exported to KiCad")
            }
            CircuitErrorKind::FootprintMissing { ref_name } => {
                write!(f, "{ref_name}: no footprint is assigned")
            }
            CircuitErrorKind::PinInfoMissing { ref_name, pin_id } => {
                write!(
                    f,
                    "{ref_name}: no KiCad pin information for pin ID {pin_id:?}"
                )
            }
            CircuitErrorKind::DuplicatePad { ref_name, pad } => {
                write!(
                    f,
                    "{ref_name}: pad {pad:?} is assigned to more than one pin"
                )
            }
            CircuitErrorKind::UnknownPinUnit {
                ref_name,
                pin_id,
                unit,
            } => {
                write!(
                    f,
                    "{ref_name}: pin {pin_id:?} is in unit {unit}, which the part does not have"
                )
            }
            CircuitErrorKind::KicadNulCharacter { ref_name, text } => {
                write!(
                    f,
                    "{ref_name}: KiCad would cut the text {text:?} at its NUL character"
                )
            }
            CircuitErrorKind::ReservedFieldName { ref_name, name } => {
                let instead = match name.as_str() {
                    "Value" => "set the value with `with_value`",
                    "Footprint" => "set the footprint with `with_footprint`",
                    _ => "set the reference with `with_ref`",
                };
                write!(
                    f,
                    "{ref_name}: pcbnew ignores a field named {name:?}: {instead}"
                )
            }
            CircuitErrorKind::SpiceUnsupported { ref_name } => {
                write!(f, "{ref_name}: the part cannot be exported to SPICE")
            }
            CircuitErrorKind::InvalidSpiceElement { ref_name, reason } => {
                write!(f, "{ref_name}: {reason}")
            }
            CircuitErrorKind::UnknownSpiceParam {
                ref_name,
                subcircuit,
                param,
                known,
            } => {
                write!(
                    f,
                    "{ref_name}: the subcircuit {subcircuit} has no parameter {param:?}"
                )?;
                if known.is_empty() {
                    write!(f, " (it has none)")
                } else {
                    write!(f, " (its parameters are {})", known.join(", "))
                }
            }
            CircuitErrorKind::SpiceLibraryMissing {
                ref_name,
                model,
                library,
                reason,
            } => write!(
                f,
                "{ref_name}: the library {library:?} of the SPICE model {model} is missing: {reason}"
            ),
            CircuitErrorKind::InvalidSpiceModel {
                ref_name,
                model,
                library,
                reason,
            } => write!(
                f,
                "{ref_name}: the SPICE model {model} of {library:?} cannot be used: {reason}"
            ),
            CircuitErrorKind::InvalidTolerance { ref_name, reason }
            | CircuitErrorKind::InvalidModelParams { ref_name, reason }
            | CircuitErrorKind::InvalidRating { ref_name, reason } => {
                write!(f, "{ref_name}: {reason}")
            }
            CircuitErrorKind::SpicePinUnmapped { ref_name, pin_id } => write!(
                f,
                "{ref_name}: pin ID {pin_id:?} is not used by the SPICE model (if intended, declare it unused: \
                 `SpicePartInfo::with_unused_pins`, or `unused` in `spice_part!` and in the `sim` of \
                 `kicad_part!`)"
            ),
            CircuitErrorKind::InvalidSpiceNodeName { name, reason } => {
                write!(f, "net {name:?} cannot be a SPICE node: {reason}")
            }
            CircuitErrorKind::InvalidSpiceElementName { name, reason } => write!(
                f,
                "{name:?} cannot be the name of a SPICE element: {reason}; give the part another reference prefix"
            ),
            CircuitErrorKind::SpiceNodeCollision { name, other, node } => write!(
                f,
                "nets {name:?} and {other:?} would be merged into SPICE node {node:?} (SPICE names are case-insensitive)"
            ),
            CircuitErrorKind::SimAliasCollision { alias, net, other } => write!(
                f,
                "the simulation alias {alias:?} of net {net:?} also names net {other:?}"
            ),
            // Equal if the device letter is added to one reference (`SW1` and `RSW1`), or if the names of
            // boards differ only in characters that are changed to ones that ngspice reads.
            CircuitErrorKind::SpiceElementCollision { name, other } if name == other => {
                write!(
                    f,
                    "two SPICE elements are named {name:?}; give the parts other reference prefixes, or the boards names that differ in their ASCII letters and digits"
                )
            }
            CircuitErrorKind::SpiceElementCollision { name, other } => {
                write!(
                    f,
                    "SPICE element names {name:?} and {other:?} differ only in case"
                )
            }
            CircuitErrorKind::GndPortNotGrounded {
                ref_name,
                pin_id,
                net,
                subcircuit,
                port,
            } => {
                write!(
                    f,
                    "{ref_name}: pin {pin_id:?} on the net {net:?} is the port {port:?} of the SPICE subcircuit {subcircuit}, which ngspice connects to the ground instead (rename the port in the model, e.g. to `REF`, or use `SpiceOptions::ground_net({net:?})` if the net is a ground)"
                )
            }
            CircuitErrorKind::SpiceModelConflict { name } => {
                write!(
                    f,
                    "SPICE model {name:?} is defined differently by more than one part"
                )
            }
            CircuitErrorKind::GroundMissing => {
                write!(
                    f,
                    "no ground net for SPICE: name a net \"GND\" or \"0\", or add one with `SpiceOptions::ground_net`"
                )
            }
        }
    }
}

/// An error in a circuit, with the trace of its cause.
pub type CircuitError = Diagnostic<CircuitErrorKind>;

impl fmt::Display for CircuitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with_severity(f, "error")
    }
}

impl std::error::Error for CircuitError {}

/// All errors found in a circuit, with the warnings found until the conversion stopped.
///
/// There is always at least one error. The warnings may explain an error (e.g. a net with several
/// names, [`CircuitWarningKind::MultipleNetNames`], next to [`CircuitErrorKind::DuplicateNetName`]);
/// they are also reported through the `log` crate as they are found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CircuitErrors {
    /// The errors, at least one.
    pub errors: Vec<CircuitError>,
    /// The warnings of the conversion.
    pub warnings: Vec<CircuitWarning>,
}

impl CircuitErrors {
    /// `Ok(value)` if there is no error, else the errors with `warnings`.
    pub(crate) fn into_result<T>(
        errors: Vec<CircuitError>,
        warnings: &[CircuitWarning],
        value: T,
    ) -> Result<T, CircuitErrors> {
        if errors.is_empty() {
            Ok(value)
        } else {
            Err(CircuitErrors {
                errors,
                warnings: warnings.to_vec(),
            })
        }
    }
}

impl fmt::Display for CircuitErrors {
    /// The errors, then the warnings, one per line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_lines(f, &self.errors)?;
        if !self.warnings.is_empty() {
            writeln!(f)?;
            write_lines(f, &self.warnings)?;
        }
        Ok(())
    }
}

/// Writes `items` one per line, without a newline after the last one.
pub(crate) fn write_lines(f: &mut fmt::Formatter<'_>, items: &[impl fmt::Display]) -> fmt::Result {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            writeln!(f)?;
        }
        write!(f, "{item}")?;
    }
    Ok(())
}

impl std::error::Error for CircuitErrors {}

/// The kinds of warnings found while converting a circuit to a netlist.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CircuitWarningKind {
    /// A net has several names; `used` is used and the others only connect nets.
    MultipleNetNames {
        /// The name used for the net.
        used: String,
        /// The other names of the net.
        others: Vec<String>,
    },
    /// A local label has the name of a global label, but they are on different nets
    /// (`NetLabel::local("GND")` names the net `/GND`, `NetLabel::global("GND")` the net `GND`): one of them may
    /// have been meant to be the other kind. Only a global label of the same board that is attached in
    /// the subcircuit instance of the local label, or inside it, is reported. If the nets are
    /// different on purpose, rename one of the labels.
    SameLocalGlobalName {
        /// The net name given by the local label (`/GND`, `/amp/GND`).
        local: String,
        /// The net name given by the global label (`GND`, `board:GND`).
        global: String,
    },
    /// A labeled net has no part pin, so it does not appear in the netlist.
    LabelOnlyNet {
        /// Names of the net.
        names: Vec<String>,
    },
    /// A net without a label has a net class ([`CircuitBuilder::net_class`]) but no part pin, so it does not
    /// appear in the netlist and the class has no effect. (With a label, it is a
    /// [`CircuitWarningKind::LabelOnlyNet`].)
    ///
    /// [`CircuitBuilder::net_class`]: crate::circuit::CircuitBuilder::net_class
    NetClassWithoutPins {
        /// The net classes of the net.
        classes: Vec<String>,
    },
    /// The references given to
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references) have instance
    /// paths without a part: it was removed, or it or a subcircuit around it was renamed. New parts do not
    /// get these references.
    ReferencesWithoutPart {
        /// The instance paths, each with its reference.
        references: Vec<(String, String)>,
    },
    /// The references given to
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references) are for parts
    /// or subcircuits with automatic names (`R#1`, `R#2`), of which the circuit has more or fewer. The
    /// names shift when one is added or removed before the others, so the parts may have got the
    /// references of each other. Name them ([`Named`](crate::circuit::Named)).
    AutomaticNamesChanged {
        /// The path of the names without their numbers (`/amp/R#`).
        names: String,
        /// How many of them the references have.
        before: usize,
        /// How many of them the circuit has.
        now: usize,
    },
    /// A part cannot have the reference given to
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references) and gets
    /// another one, e.g. as it has another reference prefix than before.
    ReferenceNotKept {
        /// The instance path of the part.
        path: String,
        /// The reference it cannot have, without the name of the board.
        ref_name: String,
        /// The reference it gets.
        new_ref: String,
        /// Why it cannot have the reference.
        reason: String,
    },
    /// Units of a shared part are not placed, and some of their pins are connected to nothing in
    /// the SPICE netlist, which keeps every pin of the model
    /// ([`Netlist::to_spice`](crate::netlist::Netlist::to_spice)). ngspice may fail to find the
    /// operating point of a model with floating inputs.
    UnplacedUnitPinsFloating {
        /// The reference of the part.
        ref_name: String,
        /// The names of the units (`B`, ...).
        units: Vec<String>,
    },
    /// The value of a part was replaced by [`PartExt::with_value`], which does not change what is
    /// simulated: its `R`, `C` or `L` element in the SPICE netlist has another value. Give the
    /// value to the part itself, or replace the SPICE description too with
    /// [`PartExt::with_spice`], which silences the warning.
    ///
    /// [`PartExt::with_value`]: crate::parts::PartExt::with_value
    /// [`PartExt::with_spice`]: crate::parts::PartExt::with_spice
    SimulatedValueDiffers {
        /// The reference of the part.
        ref_name: String,
        /// The value given by `with_value`.
        value: String,
        /// The value in the SPICE netlist.
        simulated: String,
    },
    /// A part marked as not populated (DNP) is in the SPICE netlist. Leave it out with
    /// [`PartExt::with_spice`] and [`SpicePartInfo::Excluded`]; any SPICE description given by
    /// `with_spice` silences the warning.
    ///
    /// [`PartExt::with_spice`]: crate::parts::PartExt::with_spice
    /// [`SpicePartInfo::Excluded`]: crate::spice::SpicePartInfo::Excluded
    DnpSimulated {
        /// The reference of the part.
        ref_name: String,
    },
    /// A source with a waveform has a tolerance on its value ([`PartExt::with_tolerance`]). The
    /// tolerance varies the DC value, which `op`, `dc` and `ac` analyses use, while a transient
    /// analysis takes the waveform, always nominal. To vary the waveform, make the circuit of each
    /// sample with another [`Waveform`](crate::spice::Waveform).
    ///
    /// [`PartExt::with_tolerance`]: crate::parts::PartExt::with_tolerance
    ToleranceNotInTransient {
        /// The reference of the part.
        ref_name: String,
        /// The keyword of the waveform, e.g. `SIN`.
        waveform: String,
    },
    /// The value of a source with a waveform was changed
    /// ([`SpiceNetlist::with_changed`](crate::spice::SpiceNetlist::with_changed)). This is the DC
    /// value, which `op`, `dc` and `ac` analyses use, while a transient analysis takes the
    /// waveform, unchanged. To change the waveform, make the circuit with another
    /// [`Waveform`](crate::spice::Waveform).
    ChangeNotInTransient {
        /// The reference of the part.
        ref_name: String,
        /// The keyword of the waveform, e.g. `SIN`.
        waveform: String,
    },
    /// No net has the name given to
    /// [`SpiceOptions::ground_net`](crate::spice::SpiceOptions::ground_net), so it connects nothing
    /// to the ground.
    UnknownGroundNet {
        /// The name.
        name: String,
        /// The names of the nets it may be meant for: those that differ in case or in the path, or
        /// have the name as another label.
        similar: Vec<String>,
    },
    /// An inline model or the arguments of an element use PSpice's `LIMIT(x, lo, hi)`, but ngspice
    /// reads the deck in a mode that does not have it. It is then 0 in the expression of a source,
    /// and a random value in a parameter, without an error. Mark the model with
    /// [`ModelSource::pspice`](crate::spice::ModelSource::pspice), or write
    /// `min(max(x, lo), hi)`, which every mode reads.
    MisreadLimitFunction {
        /// The name of the model, or of the element.
        name: String,
    },
    /// Elements of a model have a node `GND` that is not the ground: ngspice keeps the case of
    /// lines that start like one of its commands (`CD `, `CODEMODEL`, `ECHO`, `LOAD`), and only reads
    /// `gnd` in lowercase as the ground. The node floats, without an error. Rename the
    /// elements in the model, or write `0` or `gnd`.
    FloatingGnd {
        /// The name of the model.
        model: String,
        /// The names of the elements.
        elements: Vec<String>,
    },
    /// A model connects a port named `GND` (in any case) of a subcircuit it uses to a node that is
    /// not the ground. ngspice reads `GND` as the ground even as a port, so the subcircuit
    /// ignores the node, without an error. Rename the port in the model.
    InnerGndPort {
        /// The name of the subcircuit with the element.
        model: String,
        /// The name of the `X` element.
        element: String,
        /// The name of the subcircuit with the port.
        subcircuit: String,
        /// The node, as written in the model.
        node: String,
    },
    /// Pins that the model of a part does not have are connected to simulated parts, so what the part
    /// does on their nets is missing. They are declared with
    /// [`SpicePartInfo::with_unused_pins`] (`unused` in the macros), are missing from the `Sim.Pins` of the
    /// symbol, or are named by no line of a [`BehavioralModel`](crate::spice::devices::BehavioralModel). Map them to the model, or, if the simulation does not need
    /// them, declare them with [`SpicePartInfo::with_ignored_pins`] (`ignored` in the macros).
    /// Pins on the ground, those of the types `power_in` and `no_connect`, and those connected inside
    /// the part to a pin of the model are not reported.
    ///
    /// [`SpicePartInfo::with_unused_pins`]: crate::spice::SpicePartInfo::with_unused_pins
    /// [`SpicePartInfo::with_ignored_pins`]: crate::spice::SpicePartInfo::with_ignored_pins
    UnusedPinsConnected {
        /// The reference of the part.
        ref_name: String,
        /// The IDs of the pins, each with the name of its net.
        pins: Vec<(String, String)>,
    },
    /// The SPICE description given by [`PartExt::with_spice`] has elements that ratings of the part
    /// cannot be checked for, such as the power of a `B` element, so the
    /// [stress check](crate::spice::stress) leaves them out. Give the elements as lines with
    /// [`PartExt::with_behavioral`], whose power and currents are measured at the pins.
    ///
    /// [`PartExt::with_spice`]: crate::parts::PartExt::with_spice
    /// [`PartExt::with_behavioral`]: crate::parts::PartExt::with_behavioral
    RatingsNotMeasured {
        /// The reference of the part.
        ref_name: String,
        /// The quantities whose ratings are left out.
        quantities: Vec<Quantity>,
    },
}

impl fmt::Display for CircuitWarningKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CircuitWarningKind::MultipleNetNames { used, others } => {
                write!(f, "net {used:?} is also named {}", quoted_list(others))
            }
            CircuitWarningKind::SameLocalGlobalName { local, global } => write!(
                f,
                "the local label of {local:?} has the same name as the global label of {global:?}, but they are different nets: use the same kind of label to connect them, or rename one"
            ),
            CircuitWarningKind::LabelOnlyNet { names } => {
                write!(f, "net {} has no part pins", quoted_list(names))
            }
            CircuitWarningKind::NetClassWithoutPins { classes } => {
                write!(
                    f,
                    "the net with the net class {} has no part pins",
                    quoted_list(classes)
                )
            }
            CircuitWarningKind::ReferencesWithoutPart { references } => {
                let references: Vec<_> = (references.iter())
                    .map(|(path, ref_name)| format!("{path} ({ref_name})"))
                    .collect();
                write!(
                    f,
                    "references are given for instance paths without a part, which was removed or renamed: {}",
                    references.join(", ")
                )
            }
            CircuitWarningKind::AutomaticNamesChanged { names, before, now } => write!(
                f,
                "references are given for {before} instances with the automatic names {names}1, ..., but the circuit has {now}: they may have got the references of each other (name them with `Named`)"
            ),
            CircuitWarningKind::ReferenceNotKept {
                path,
                ref_name,
                new_ref,
                reason,
            } => write!(
                f,
                "part {path} gets the reference {new_ref} instead of {ref_name}: {reason}"
            ),
            CircuitWarningKind::UnplacedUnitPinsFloating { ref_name, units } => write!(
                f,
                "part {ref_name} has units that are not placed, whose pins float in the SPICE netlist: {}",
                units.join(", ")
            ),
            CircuitWarningKind::SimulatedValueDiffers {
                ref_name,
                value,
                simulated,
            } => write!(
                f,
                "{ref_name}: the value {value:?} given by `with_value` is not simulated, the SPICE netlist has {simulated:?} (give the value to the part itself, or use `with_spice`)"
            ),
            CircuitWarningKind::DnpSimulated { ref_name } => write!(
                f,
                "{ref_name}: the part is marked DNP but is simulated (leave it out with `with_spice(SpicePartInfo::Excluded)`, or keep it with its description in `with_spice`)"
            ),
            CircuitWarningKind::ToleranceNotInTransient { ref_name, waveform } => write!(
                f,
                "{ref_name}: the tolerance varies the DC value only, a transient analysis uses the nominal {waveform} waveform"
            ),
            CircuitWarningKind::ChangeNotInTransient { ref_name, waveform } => write!(
                f,
                "{ref_name}: only the DC value was changed, a transient analysis uses the unchanged {waveform} waveform"
            ),
            CircuitWarningKind::UnknownGroundNet { name, similar } => {
                write!(
                    f,
                    "no net is named {name:?}, given to `SpiceOptions::ground_net`"
                )?;
                if !similar.is_empty() {
                    write!(f, " (similar: {})", quoted_list(similar))?;
                }
                Ok(())
            }
            CircuitWarningKind::MisreadLimitFunction { name } => write!(
                f,
                "{name} uses `LIMIT(x, lo, hi)`, which is 0 or a random value outside ngspice's PSpice mode (mark a PSpice model with `ModelSource::pspice`, or write `min(max(x, lo), hi)`)"
            ),
            CircuitWarningKind::FloatingGnd { model, elements } => write!(
                f,
                "the node `GND` of {} in the SPICE model {model:?} floats: ngspice reads the line as a command and does not find the ground in it (rename the element, or write `0`)",
                elements.join(", ")
            ),
            CircuitWarningKind::InnerGndPort {
                model,
                element,
                subcircuit,
                node,
            } => write!(
                f,
                "{element} in the SPICE model {model:?} connects the port `GND` of {subcircuit:?} to {node:?}, but ngspice connects it to the ground (rename the port in the model, e.g. to `REF`)"
            ),
            CircuitWarningKind::UnusedPinsConnected { ref_name, pins } => {
                let pins: Vec<String> = (pins.iter())
                    .map(|(pin_id, net)| format!("{pin_id:?} (net {net:?})"))
                    .collect();
                write!(
                    f,
                    "{ref_name}: pins that the SPICE model does not have are connected to simulated parts: {} (map them to the model, or declare them with `with_ignored_pins` of `SpicePartInfo` or `BehavioralModel`, or `ignored` in the `sim` of `kicad_part!`)",
                    pins.join(", ")
                )
            }
            CircuitWarningKind::RatingsNotMeasured {
                ref_name,
                quantities,
            } => {
                let quantities: Vec<String> = quantities.iter().map(Quantity::to_string).collect();
                write!(
                    f,
                    "{ref_name}: the stress check leaves out the ratings of the part that the elements given by `with_spice` cannot be checked for: {} (give the elements as lines with `with_behavioral`, which is measured at the pins)",
                    quantities.join(", ")
                )
            }
        }
    }
}

/// The names in quotes, separated by commas.
pub(crate) fn quoted_list(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A warning about a circuit, with the trace of its cause.
pub type CircuitWarning = Diagnostic<CircuitWarningKind>;

impl fmt::Display for CircuitWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with_severity(f, "warning")
    }
}

/// The warnings of a result that was to have none: the error of
/// [`Netlist::deny_warnings`](crate::netlist::Netlist::deny_warnings) (without those that it lets pass),
/// [`SpiceNetlist::deny_warnings`](crate::spice::SpiceNetlist::deny_warnings) and
/// [`KicadBom::deny_warnings`](crate::kicad::KicadBom::deny_warnings).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeniedWarnings<W> {
    /// The warnings. Empty only if there are `unused_accepts`.
    pub warnings: Vec<W>,
    /// Where [`DenyOptions::accept`](crate::netlist::DenyOptions::accept) was called with a function that
    /// accepted no warning, for [`Netlist::deny_warnings`](crate::netlist::Netlist::deny_warnings); empty
    /// for the others.
    pub unused_accepts: Vec<Loc>,
}

impl<W: Clone> DeniedWarnings<W> {
    /// `Ok(value)` if there are no `warnings`.
    pub(crate) fn check<T>(value: T, warnings: impl Fn(&T) -> &[W]) -> Result<T, Self> {
        match warnings(&value) {
            [] => Ok(value),
            warnings => Err(DeniedWarnings {
                warnings: warnings.to_vec(),
                unused_accepts: Vec::new(),
            }),
        }
    }
}

impl<W: fmt::Display> fmt::Display for DeniedWarnings<W> {
    /// A line telling that the warnings are denied, then the warnings, one per line, then the unused
    /// `accept`s.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.warnings.is_empty() {
            writeln!(f, "there are warnings, which are denied here:")?;
            write_lines(f, &self.warnings)?;
        }
        for (i, loc) in self.unused_accepts.iter().enumerate() {
            if i > 0 || !self.warnings.is_empty() {
                writeln!(f)?;
            }
            write!(
                f,
                "this `accept` accepted no warning, remove or correct it:\n  at {loc}"
            )?;
        }
        Ok(())
    }
}

impl<W: fmt::Debug + fmt::Display> std::error::Error for DeniedWarnings<W> {}

/// Reports a warning through the `log` crate. All warnings go through this function.
pub(crate) fn warn(warning: &CircuitWarning) {
    log::warn!("{warning}");
}

#[cfg(test)]
mod tests {
    use std::panic::Location;

    use super::*;

    #[test]
    fn test_display_error_with_note() {
        let inner = Location::caller();
        let other = Location::caller();
        let outer = Location::caller();
        let error = CircuitError::new(
            CircuitErrorKind::DuplicateInstanceName { name: "a".into() },
            Trace::new(inner),
        )
        .with_note("previously used here", Trace::new(other))
        .prepended(outer);
        assert_eq!(
            error.to_string(),
            format!(
                "error: instance name \"a\" is used more than once in the same circuit\n  at {inner}\n  in subcircuit instantiated at {outer}\nnote: previously used here\n  at {other}\n  in subcircuit instantiated at {outer}"
            )
        );
    }
}
