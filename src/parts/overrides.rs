//! Overriding the reference, value, footprint, fields, flags, SPICE description and schematic symbols of a
//! part instance, e.g. marking it DNP.

use std::{collections::BTreeMap, fmt, marker::PhantomData};

use crate::{
    circuit::{IntoPart, PartNodes, PinNodes},
    kicad::{KicadPartInfo, LibId, LibIdError},
    parts::{Part, PinType},
    schematic::SchematicSymbol,
    spice::{
        SpicePartInfo,
        devices::BehavioralModel,
        part::{set_named, set_param, set_params},
        stress::{Quantity, Ratings, split_measured},
        variation::{Parameter, Tolerance, set_tolerance},
    },
};

/// What [`Overridden`] replaces in the information of a part. `None` (or no entry) keeps the
/// part's own.
///
/// The pins are not overridden. The value, footprint, fields and flags are the information written
/// to the netlist and the bill of materials: [`PartOverrides::value`] does not change what is
/// simulated, which [`PartOverrides::spice`] replaces.
///
/// Make one with [`PartOverrides::new`] and set its fields; new fields may be added.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PartOverrides {
    /// The reference ([`PartExt::with_ref`]).
    pub ref_name: Option<String>,
    /// The reference prefix ([`Part::ref_prefix`]). See [`PartExt::with_ref_prefix`].
    pub ref_prefix: Option<String>,
    /// The value ([`Part::value`]).
    pub value: Option<String>,
    /// The footprint ([`KicadPartInfo::footprint`]).
    pub footprint: Option<LibId>,
    /// The error of a text given to [`PartExt::with_footprint`] that is not a footprint, reported when
    /// the part is instantiated.
    pub(crate) footprint_error: Option<LibIdError>,
    /// Fields ([`KicadPartInfo::fields`]): one with the name of a field of the part replaces its
    /// value, the others are appended in order.
    pub fields: Vec<(String, String)>,
    /// Do not populate ([`PartFlags::dnp`](crate::kicad::PartFlags::dnp)).
    pub dnp: Option<bool>,
    /// Excluded from the bill of materials
    /// ([`PartFlags::exclude_from_bom`](crate::kicad::PartFlags::exclude_from_bom)).
    pub exclude_from_bom: Option<bool>,
    /// Not placed on the board
    /// ([`PartFlags::exclude_from_board`](crate::kicad::PartFlags::exclude_from_board)).
    pub exclude_from_board: Option<bool>,
    /// The SPICE description ([`Part::spice`]). The ratings of the part's own description stay for the
    /// quantities that this one has no rating of ([`PartExt::with_spice`]).
    pub spice: Option<SpicePartInfo>,
    /// Instance parameters set on every element of the SPICE description, after
    /// [`PartOverrides::spice`]: each replaces a parameter of that name in the arguments, or is
    /// appended.
    pub spice_params: Vec<(String, String)>,
    /// Parameters set in the `.model` of every element of the SPICE description, after
    /// [`PartOverrides::spice`]. See [`PartExt::with_model_params`].
    pub model_params: Vec<(String, String)>,
    /// Tolerances of the values of the SPICE description, after [`PartOverrides::spice`]: each
    /// replaces the tolerance of the same [`Parameter`] of the description, or is added. See
    /// [`PartExt::with_tolerance`].
    pub tolerances: Vec<(Parameter, Tolerance)>,
    /// Ratings of the part, after [`PartOverrides::spice`]: each replaces the rating of the same
    /// quantity of the description. See [`PartExt::with_ratings`].
    pub ratings: Ratings,
    /// The symbols of the schematic ([`Part::schematic_symbols`]).
    pub schematic_symbols: Option<Vec<SchematicSymbol>>,
}

impl PartOverrides {
    /// No overrides.
    pub fn new() -> Self {
        Self::default()
    }

    /// `info` with the overrides applied.
    pub fn apply(&self, mut info: KicadPartInfo) -> KicadPartInfo {
        if let Some(footprint) = &self.footprint {
            info.footprint = Some(footprint.clone());
        } else if self.footprint_error.is_some() {
            // Not the part's own: a part that hides these overrides would silently get it.
            info.footprint = None;
        }
        for (name, value) in &self.fields {
            set_field(&mut info.fields, name.clone(), value.clone());
        }
        let flags = &mut info.flags;
        flags.dnp = self.dnp.unwrap_or(flags.dnp);
        flags.exclude_from_bom = self.exclude_from_bom.unwrap_or(flags.exclude_from_bom);
        flags.exclude_from_board = self.exclude_from_board.unwrap_or(flags.exclude_from_board);
        info
    }
}

/// The ratings that `part` keeps from its own SPICE description when `overrides` replace it: those of the
/// quantities without a rating in the overrides that the new elements have. The second value is the
/// quantities that they do not have, which cannot be checked.
pub(crate) fn kept_ratings(part: &dyn Part, overrides: &PartOverrides) -> (Ratings, Vec<Quantity>) {
    let Some(SpicePartInfo::Elements {
        elements,
        ratings: given,
        ..
    }) = &overrides.spice
    else {
        return Default::default();
    };
    let Some(SpicePartInfo::Elements { ratings: own, .. }) = part.spice() else {
        return Default::default();
    };
    let given = given.merged(overrides.ratings);
    let own = own.without(&given);
    split_measured(&own, elements.iter().map(|element| element.device))
}

/// Sets the field `name` to `value`: replaces the value of the field with that name, or appends
/// the field if there is none.
fn set_field(fields: &mut Vec<(String, String)>, name: String, value: String) {
    match fields.iter_mut().find(|(field, _)| *field == name) {
        Some((_, old)) => *old = value,
        None => fields.push((name, value)),
    }
}

/// A part with some of its information overridden, made by the methods of [`PartExt`] (e.g.
/// `part.dnp()`). Everything not in [`Overridden::overrides`] is the part's own.
///
/// The KiCad overrides are ignored for a part that cannot be exported to KiCad
/// ([`Part::kicad`] is `None`).
///
/// `N` is the type of the nodes of its pins, that of the part ([`Part::Pins`]): the pins of an
/// instance are the same with and without overrides. A function that takes any part with its overrides
/// has a parameter of `impl IntoPart` ([`IntoPart`]).
///
/// A function that takes any part and returns it with overrides names the type of its pins, `P::Pins`:
///
/// ```
/// use cuprite_wire::{
///     basic::Resistor0603,
///     circuit::CircuitBuilder,
///     parts::{Overridden, Part, PartExt},
///     spice::variation::Tolerance,
/// };
///
/// fn general<P: Part>(part: P) -> Overridden<P::Pins> {
///     part.with_tolerance(Tolerance::percent(1.0))
/// }
///
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// let r = c.instantiate_part(general(Resistor0603::new("10k")));
/// let node = r.p1; // the fields of the part
/// ```
///
/// The bound is `Part` alone, as every part has the methods of [`PartExt`]. With `P: Part + PartExt`, the
/// compiler does not see that the `Pins` of the two are the same type. `P: PartExt` alone also takes a
/// `Box<dyn Part>`.
pub struct Overridden<N = PartNodes> {
    /// The part.
    pub part: Box<dyn Part>,
    /// What is overridden.
    pub overrides: PartOverrides,
    pins: PhantomData<fn() -> N>,
}

// Not derived, which would need `N: Debug` and `N: Clone`.
impl<N> fmt::Debug for Overridden<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Overridden")
            .field("part", &self.part)
            .field("overrides", &self.overrides)
            .finish()
    }
}

impl<N> Clone for Overridden<N> {
    fn clone(&self) -> Self {
        Overridden {
            part: self.part.clone(),
            overrides: self.overrides.clone(),
            pins: PhantomData,
        }
    }
}

impl<N: PinNodes + 'static> Part for Overridden<N> {
    type Pins = N;

    fn ref_prefix(&self) -> String {
        self.overrides
            .ref_prefix
            .clone()
            .unwrap_or_else(|| self.part.ref_prefix())
    }
    fn pin_ids(&self) -> Vec<String> {
        self.part.pin_ids()
    }
    fn value(&self) -> String {
        self.overrides
            .value
            .clone()
            .unwrap_or_else(|| self.part.value())
    }
    fn internal_connections(&self) -> Vec<Vec<String>> {
        self.part.internal_connections()
    }
    fn global_labels(&self) -> Vec<(String, String)> {
        self.part.global_labels()
    }
    fn kicad(&self) -> Option<KicadPartInfo> {
        self.part.kicad().map(|info| self.overrides.apply(info))
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let mut info = match &self.overrides.spice {
            Some(spice) => {
                let (kept, _) = kept_ratings(self.part.as_ref(), &self.overrides);
                Some(spice.clone().with_ratings(kept))
            }
            None => self.part.spice(),
        };
        if let Some(SpicePartInfo::Elements { elements, .. }) = &mut info {
            for element in elements {
                for (name, value) in &self.overrides.spice_params {
                    element.args = set_param(&element.args, name, value);
                }
                for (name, value) in &self.overrides.model_params {
                    set_named(&mut element.model_params, name, value.clone());
                }
            }
        }
        for (parameter, tolerance) in &self.overrides.tolerances {
            info = info.map(|info| info.with_tolerance_of(parameter.clone(), *tolerance));
        }
        if !self.overrides.ratings.is_empty() {
            info = info.map(|info| info.with_ratings(self.overrides.ratings));
        }
        info
    }
    #[cfg(feature = "shared-ngspice")]
    fn cosim_device(&self) -> Option<&crate::spice::cosim::CosimDevice> {
        self.part.cosim_device()
    }
    fn extra_pin_types(&self) -> BTreeMap<String, PinType> {
        self.part.extra_pin_types()
    }
    fn schematic_symbols(&self) -> Option<Vec<SchematicSymbol>> {
        match &self.overrides.schematic_symbols {
            Some(symbols) => Some(symbols.clone()),
            None => self.part.schematic_symbols(),
        }
    }
    fn unit_pins(&self) -> Vec<super::UnitPins> {
        self.part.unit_pins()
    }
    fn overridden(&self) -> Option<(&dyn Part, &PartOverrides)> {
        Some((self.part.as_ref(), &self.overrides))
    }
}

/// Overriding the information of a part instance, implemented for every part and
/// `Box<dyn Part>`:
///
/// ```
/// use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt};
///
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// c.instantiate_part(Resistor0603::new("10k").dnp().with_field("MPN", "RC0603FR-0710KL"));
/// ```
///
/// The methods return an [`Overridden`]; called on one, they add to its overrides (a later
/// override of the same item wins).
pub trait PartExt: IntoPart + Sized {
    /// The part as an [`Overridden`], with no overrides unless it is one.
    fn into_overridden(self) -> Overridden<Self::Pins> {
        let (_, part) = self.into_named_part();
        let (part, overrides) = match part.overridden() {
            // Its overrides are added to, instead of nesting it.
            Some((part, overrides)) => (dyn_clone::clone_box(part), overrides.clone()),
            None => (part, PartOverrides::new()),
        };
        Overridden {
            part,
            overrides,
            pins: PhantomData,
        }
    }

    /// The part with the reference `ref_name` (`R4`), e.g. the one printed on a board that is already
    /// made. The automatic references skip it.
    ///
    /// ```
    /// use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt};
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(Resistor0603::new("10k").with_ref("R4"));
    /// c.instantiate_part(Resistor0603::new("1k")); // R1
    /// ```
    ///
    /// It is the reference prefix of the part ([`Part::ref_prefix`], or that of
    /// [`PartExt::with_ref_prefix`]) followed by a number; anything else is the error
    /// [`InvalidReference`](crate::error::CircuitErrorKind::InvalidReference) of
    /// [`BuiltCircuit::to_netlist`](crate::circuit::BuiltCircuit::to_netlist). On a board
    /// ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board)), it
    /// is the reference on that board, without the name of the board.
    ///
    /// Two parts with the same reference are the error
    /// [`DuplicateRef`](crate::error::CircuitErrorKind::DuplicateRef), so the parts of a subcircuit that is
    /// instantiated more than once on a board cannot have one. Give their references, or those
    /// of a whole circuit, by instance path:
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references).
    fn with_ref(self, ref_name: impl Into<String>) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.ref_name = Some(ref_name.into());
        part
    }
    /// The part with the reference prefix `prefix` instead of that of its type ([`Part::ref_prefix`]), e.g. the
    /// reset button among equal buttons. It is numbered with the parts of that prefix, and
    /// [`PartExt::with_ref`] and
    /// [`BuiltCircuit::with_references`](crate::circuit::BuiltCircuit::with_references) give it references
    /// with it.
    ///
    /// ```
    /// use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt};
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(Resistor0603::new("10k")); // R1
    /// c.instantiate_part(Resistor0603::new("10m").with_ref_prefix("RS")); // RS1
    /// ```
    ///
    /// The automatic instance name has the prefix too (`RS#1`), and so the UUID of the part changes with it:
    /// name the part ([`Named`](crate::circuit::Named)) to keep it linked to its footprint in pcbnew.
    ///
    /// A prefix that is empty, ends with a digit or has a character that a reference cannot have is the error
    /// [`InvalidName`](crate::error::CircuitErrorKind::InvalidName) of
    /// [`BuiltCircuit::to_netlist`](crate::circuit::BuiltCircuit::to_netlist).
    fn with_ref_prefix(self, prefix: impl Into<String>) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.ref_prefix = Some(prefix.into());
        part
    }
    /// The part with the value `value`. It does not change what is simulated (see
    /// [`PartExt::with_spice`]): [`Netlist::to_spice`](crate::netlist::Netlist::to_spice) warns if
    /// the `R`, `C` or `L` element of the part has another value
    /// ([`CircuitWarningKind::SimulatedValueDiffers`](crate::error::CircuitWarningKind::SimulatedValueDiffers)).
    fn with_value(self, value: impl Into<String>) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.value = Some(value.into());
        part
    }
    /// The part with the footprint `footprint`, as `"Library:Name"` or a [`LibId`]. A text that is
    /// not of this form is the error
    /// [`InvalidFootprint`](crate::error::CircuitErrorKind::InvalidFootprint) of
    /// [`BuiltCircuit::to_netlist`](crate::circuit::BuiltCircuit::to_netlist).
    ///
    /// ```
    /// use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt};
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(Resistor0603::new("10k").with_footprint("Resistor_SMD:R_0805_2012Metric"));
    /// ```
    ///
    /// The footprint is not read: `cargo cuprite check-footprints` checks that it exists and has the
    /// pads of the part.
    fn with_footprint(
        self,
        footprint: impl TryInto<LibId, Error: Into<LibIdError>>,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        let overrides = &mut part.overrides;
        (overrides.footprint, overrides.footprint_error) = match footprint.try_into() {
            Ok(footprint) => (Some(footprint), None),
            Err(error) => (None, Some(error.into())),
        };
        part
    }
    /// The part with the field `name` set to `value` (replaced, or appended if the part has no
    /// such field). The value and the footprint are not fields here: a field named `Value`,
    /// `Footprint` or `Reference` is the error
    /// [`ReservedFieldName`](crate::error::CircuitErrorKind::ReservedFieldName) of
    /// [`Netlist::to_kicad`](crate::netlist::Netlist::to_kicad), as pcbnew ignores it. Use
    /// [`PartExt::with_value`], [`PartExt::with_footprint`] and [`PartExt::with_ref`].
    fn with_field(
        self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        set_field(&mut part.overrides.fields, name.into(), value.into());
        part
    }
    /// The part simulated as `spice` instead of its own SPICE description, e.g. a part without
    /// a model, or with one `kicad_part!` cannot convert (`spice: none`). The elements name the
    /// pins by their pin IDs, and are checked against the pins when the SPICE netlist is made.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::CircuitBuilder,
    ///     parts::PartExt,
    ///     spice::{SpiceElement, SpicePartInfo},
    /// };
    ///
    /// // A resistor whose resistance rises with temperature.
    /// let ptc = Resistor0603::new("1k")
    ///     .with_spice(SpicePartInfo::element(SpiceElement::new('R', ["1", "2"], "1k tc1=0.004")));
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(ptc);
    /// ```
    ///
    /// The maximum ratings of the part are not those of its model: a rating of its own description
    /// ([`Ratings`], e.g. the `ratings` of `kicad_part!`) stays, unless `spice` has one of the same
    /// quantity. One that the new elements cannot be checked for (the power of a `B` element) is
    /// left out with a warning
    /// ([`CircuitWarningKind::RatingsNotMeasured`](crate::error::CircuitWarningKind::RatingsNotMeasured)).
    ///
    /// For SPICE lines written in place, use [`PartExt::with_behavioral`].
    fn with_spice(self, spice: SpicePartInfo) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.spice = Some(spice);
        part
    }
    /// The part simulated by SPICE lines written in place, which name its pins by their pin IDs, instead
    /// of its own SPICE description: the lines (an array, a `Vec` or a slice), or a
    /// [`BehavioralModel`] with parameters. It is a [`PartExt::with_spice`] with a subcircuit of the
    /// lines, so what is said there about the ratings applies, all of which can be checked: the voltage also
    /// counts the pins that no line names.
    ///
    /// ```
    /// use cuprite_wire::{basic::Inductor0603, circuit::CircuitBuilder, parts::PartExt};
    ///
    /// // An inductor with its series resistance.
    /// let inductor = Inductor0603::new("10u").with_behavioral(["L1 1 a 10u", "R1 a 2 6.8m"]);
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(inductor);
    /// ```
    ///
    /// A pin that no line names, e.g. because a line misspells it, is a warning if the circuit connects it
    /// to a simulated part
    /// ([`CircuitWarningKind::UnusedPinsConnected`](crate::error::CircuitWarningKind::UnusedPinsConnected));
    /// see [`BehavioralModel::with_ignored_pins`].
    ///
    /// # Panics
    /// If there is no line, no line names a pin, a pin ID is not made of ASCII letters, digits and `_`
    /// (`IN+`; give it another with `pins` in `kicad_part!`), is `0` or differs from another only in case,
    /// unless the pin is ignored, or a line contains a line break or ends the subcircuit (`.ends`,
    /// `.end`).
    #[track_caller]
    fn with_behavioral(self, model: impl Into<BehavioralModel>) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        let model = model.into();
        let pins = part.part.pin_ids();
        model.assert_valid(&pins);
        part.overrides.spice = Some(model.spice(&pins));
        part
    }
    /// The part with the instance parameters `params` (`name`, `value`) set on its SPICE elements:
    /// a parameter of the same name in the arguments is replaced (case-insensitively), the others
    /// are appended in order. For a subcircuit (an `X` element, e.g. of
    /// [`spice_part!`](crate::spice_part)), they override the defaults of its `params:` for this
    /// instance, also in ngspice's PSpice and LTspice compatibility modes, and the parts of the macros have
    /// constants for their names (`OpAmpSot23::PARAM_VOS`); for other elements they
    /// are instance parameters (e.g. `m=2` of a MOSFET). A parameter the subcircuit does not have is
    /// an error when the SPICE netlist is made
    /// ([`UnknownSpiceParam`](crate::error::CircuitErrorKind::UnknownSpiceParam)).
    ///
    /// ```
    /// use cuprite_wire::{
    ///     circuit::CircuitBuilder,
    ///     parts::PartExt,
    ///     spice::devices::Behavioral,
    /// };
    ///
    /// // A fuse of 10 mΩ opening at the time `topen`, here at 150 µs.
    /// let fuse = Behavioral::new(["a", "b"], ["B1 a b I = time > {topen} ? 0 : V(a, b) / 0.01"])
    ///     .with_param("topen", "1");
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(fuse.with_spice_params([("topen", "150u")]));
    /// ```
    ///
    /// # Panics
    /// If a name is not made of ASCII letters, digits and `_`, or a value is not one token that
    /// can be written in a deck (expressions in braces without spaces, such as `{2*k}`, can).
    #[track_caller]
    fn with_spice_params<N: Into<String>, V: Into<String>>(
        self,
        params: impl IntoIterator<Item = (N, V)>,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        set_params(&mut part.overrides.spice_params, params);
        part
    }
    /// The part with the parameters `params` (`name`, `value`) set in the `.model` of its SPICE elements,
    /// e.g. a transistor at the end of its spread. [`PartExt::with_spice_params`] sets those on the
    /// line of the element instead.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     circuit::CircuitBuilder,
    ///     parts::PartExt,
    ///     spice::{ModelSource, SpiceElement, SpicePartInfo},
    /// };
    /// # use cuprite_wire::basic::DiodeSod123;
    ///
    /// let model = ModelSource::inline("1N4148", ".model 1N4148 D(Is=2.5n Rs=0.57 N=1.75)");
    /// let diode = DiodeSod123::new("1N4148").with_spice(SpicePartInfo::element(
    ///     SpiceElement::new('D', [DiodeSod123::A, DiodeSod123::K], "1N4148").with_model(model),
    /// ));
    /// // One with more leakage. The others keep the model as it is.
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(diode.with_model_params([("Is", "10n")]));
    /// ```
    ///
    /// When the SPICE netlist is made, the model is copied into the deck under another name
    /// (`1N4148_` and a hash), which parts with the same parameters share. A parameter of the same name is
    /// replaced (case-insensitively), the others are added. The model may be written in place
    /// ([`ModelSource::inline`](crate::spice::ModelSource::inline)) or in a library, which is read
    /// then. An element without a model (`R1 a b 1k`) stays as it is.
    ///
    /// It is the error [`InvalidModelParams`](crate::error::CircuitErrorKind::InvalidModelParams) if the
    /// part has no `.model`, it cannot be read, or an element is a subcircuit, whose
    /// parameters [`PartExt::with_spice_params`] sets. A name that the type of the model does not have is
    /// only a warning of ngspice
    /// ([`Simulation::warnings`](crate::spice::Simulation::warnings)).
    ///
    /// # Panics
    /// As [`PartExt::with_spice_params`].
    #[track_caller]
    fn with_model_params<N: Into<String>, V: Into<String>>(
        self,
        params: impl IntoIterator<Item = (N, V)>,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        set_params(&mut part.overrides.model_params, params);
        part
    }
    /// The part with the tolerance `tolerance` on its value (the first argument of an `R`, `C` or
    /// `L` element, the DC value of a `V` or `I` element), for corner and Monte Carlo analyses
    /// ([`SpiceNetlist::vary`](crate::spice::SpiceNetlist::vary)). Every element of the SPICE
    /// description must be of one of these devices, with a number as the value, not given by a
    /// parameter instead (`r=2k`: use [`PartExt::with_param_tolerance`]), which is checked when the
    /// SPICE netlist is made. A value of 0 needs a [`Tolerance::absolute`], e.g. a source of 0 V in
    /// series with an input for an offset voltage. It does not change the value of the part or what is
    /// simulated by default.
    ///
    /// The waveform of a source is not varied, so the tolerance has no effect on it in a transient
    /// analysis, which is a warning
    /// ([`CircuitWarningKind::ToleranceNotInTransient`](crate::error::CircuitWarningKind::ToleranceNotInTransient)).
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::{Capacitor0603, Resistor0603},
    ///     circuit::CircuitBuilder,
    ///     parts::PartExt,
    ///     spice::variation::Tolerance,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0)));
    /// c.instantiate_part(Capacitor0603::new("10u").with_tolerance(Tolerance::range(-20.0, 80.0)));
    /// ```
    fn with_tolerance(self, tolerance: Tolerance) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        set_tolerance(&mut part.overrides.tolerances, Parameter::Value, tolerance);
        part
    }
    /// The part with the tolerance `tolerance` on the parameter `name` (`name=value` in the
    /// arguments of its SPICE elements, case-insensitively), e.g. a parameter set with
    /// [`PartExt::with_spice_params`] or a parameter of a subcircuit. One that is not there is looked for in
    /// the `.model` of the element, also in a library (`Vto=2.0`), and varied in a copy of it, as
    /// [`PartExt::with_model_params`] makes one. Every element must have the parameter, with a number as the value, which is checked when the SPICE netlist is made.
    /// A parameter of 0, such as an offset voltage or a temperature coefficient, needs a
    /// [`Tolerance::absolute`].
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt,
    ///     spice::devices::Behavioral, spice::variation::Tolerance,
    /// };
    ///
    /// let fuse = Behavioral::new(["a", "b"], ["B1 a b I = time > {topen} ? 0 : V(a, b) / 0.01"])
    ///     .with_param("topen", "1");
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(
    ///     fuse.with_spice_params([("topen", "150u")])
    ///         .with_param_tolerance("topen", Tolerance::percent(10.0)),
    /// );
    /// // A temperature coefficient of ±100 ppm/K.
    /// c.instantiate_part(
    ///     Resistor0603::new("10k")
    ///         .with_spice_params([("tc1", "0")])
    ///         .with_param_tolerance("tc1", Tolerance::absolute(-100e-6, 100e-6)),
    /// );
    /// ```
    fn with_param_tolerance(
        self,
        name: impl Into<String>,
        tolerance: Tolerance,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        set_tolerance(
            &mut part.overrides.tolerances,
            Parameter::Named(name.into()),
            tolerance,
        );
        part
    }
    /// The part with the maximum ratings of `ratings`, each replacing the rating of the same
    /// quantity of its type (e.g. the typical ratings of the [`basic`](crate::basic) parts), for
    /// the [stress check](crate::spice::stress). A power rating needs a part simulated by `R` or
    /// `D` elements or by transistors, switches or subcircuits (`Q`, `M`, `J`, `Z`, `S`, `X`), and
    /// a current or RMS current rating by these or `C` or `L`, which is checked when the SPICE
    /// netlist is made. The netlist then has a 0 V source in series with each terminal of the
    /// latter, which measures its current and does not change the simulation.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603, circuit::CircuitBuilder, parts::PartExt, spice::stress::Ratings,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// // A pulse-proof resistor: 0.25 W instead of the typical 0.1 W of an 0603 resistor.
    /// c.instantiate_part(Resistor0603::new("10").with_ratings(Ratings::new().power(0.25)));
    /// ```
    fn with_ratings(self, ratings: Ratings) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.ratings = part.overrides.ratings.merged(ratings);
        part
    }
    /// The part drawn in a [schematic](crate::schematic) with `symbols`, one cell for each, and
    /// a box with the pins on none of them; no symbols draw it as a box. See
    /// [`Part::schematic_symbols`].
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::DiodeSod123, circuit::CircuitBuilder, parts::PartExt, schematic::SchematicSymbol,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let schottky = SchematicSymbol::schottky(DiodeSod123::A, DiodeSod123::K);
    /// c.instantiate_part(DiodeSod123::new("BAT54").with_schematic_symbols([schottky]));
    /// ```
    fn with_schematic_symbols(
        self,
        symbols: impl IntoIterator<Item = SchematicSymbol>,
    ) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.schematic_symbols = Some(symbols.into_iter().collect());
        part
    }
    /// The part marked as not populated (DNP). It is still simulated, with a warning
    /// ([`CircuitWarningKind::DnpSimulated`](crate::error::CircuitWarningKind::DnpSimulated)):
    /// leave it out of the simulation too with [`PartExt::with_spice`].
    ///
    /// ```
    /// use cuprite_wire::{basic::Resistor0603, parts::PartExt, spice::SpicePartInfo};
    ///
    /// let not_populated = Resistor0603::new("10k").dnp().with_spice(SpicePartInfo::Excluded);
    /// ```
    fn dnp(self) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.dnp = Some(true);
        part
    }
    /// The part excluded from the bill of materials: `with_in_bom(false)`.
    fn exclude_from_bom(self) -> Overridden<Self::Pins> {
        self.with_in_bom(false)
    }
    /// The part marked as not placed on the board: `with_on_board(false)`.
    fn exclude_from_board(self) -> Overridden<Self::Pins> {
        self.with_on_board(false)
    }
    /// The part in the bill of materials, or not. `true` is for a part whose KiCad symbol is excluded from it
    /// (`in_bom no`), such as a fiducial or a mounting hole that is bought.
    fn with_in_bom(self, in_bom: bool) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.exclude_from_bom = Some(!in_bom);
        part
    }
    /// The part placed on the board, or not. `true` is for a part whose KiCad symbol is excluded from it
    /// (`on_board no`), such as a logo with a footprint.
    fn with_on_board(self, on_board: bool) -> Overridden<Self::Pins> {
        let mut part = self.into_overridden();
        part.overrides.exclude_from_board = Some(!on_board);
        part
    }
}

impl<P: Part> PartExt for P {}

impl PartExt for Box<dyn Part> {}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use super::*;
    use crate::{
        circuit::CircuitBuilder,
        circuit::Named,
        kicad::PartFlags,
        naming::NetLabel,
        spice::SpiceElement,
        test_parts::{CustomPart, Resistor},
    };

    fn custom() -> CustomPart {
        let mut part = CustomPart::valid();
        part.kicad.as_mut().unwrap().fields = vec![("MPN".into(), "A".into())];
        part
    }

    #[test]
    fn test_overrides() {
        let part = custom()
            .with_value("v")
            .with_field("MPN", "B")
            .with_field("Note", "x")
            .with_footprint(LibId::new("Lib", "Fp").unwrap())
            .dnp()
            .with_field("Note", "y");
        // Chained calls make one `Overridden`.
        assert!(format!("{:?}", part.part).starts_with("CustomPart"));
        assert_eq!(part.value(), "v");
        let info = part.kicad().unwrap();
        assert_eq!(info.footprint, Some(LibId::new("Lib", "Fp").unwrap()));
        assert_eq!(
            info.fields,
            [("MPN".into(), "B".into()), ("Note".into(), "y".into())]
        );
        assert_eq!(
            info.flags,
            PartFlags {
                dnp: true,
                ..Default::default()
            }
        );
        // The rest is the part's own.
        let original = custom();
        assert_eq!(info.pins, original.kicad().unwrap().pins);
        assert_eq!(part.pin_ids(), original.pin_ids());
        assert_eq!(part.spice(), original.spice());
    }

    #[test]
    fn test_footprint_text() {
        let footprint = |part: Overridden| part.kicad().unwrap().footprint;
        let expected = Some(LibId::new("Lib", "Fp").unwrap());
        assert_eq!(footprint(custom().with_footprint("Lib:Fp")), expected);
        assert_eq!(
            footprint(custom().with_footprint(String::from("Lib:Fp"))),
            expected
        );
        // The last one counts, and a wrong one does not leave the footprint of the part.
        let part = custom().with_footprint("Fp").with_footprint("Lib:Fp");
        assert_eq!(footprint(part), expected);
        let part = custom().with_footprint("Lib:Fp").with_footprint("Fp");
        assert_eq!(footprint(part), None);
    }

    #[test]
    fn test_invalid_footprint_is_reported() {
        let mut c: CircuitBuilder = CircuitBuilder::new();
        let line = line!() + 1;
        c.instantiate_part(Named("r", custom().with_footprint("R_0603").dnp()));
        let errors = c.build(&()).to_netlist().unwrap_err().errors;
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert_eq!(error.trace.0[0].line(), line);
        assert_eq!(
            error.kind.to_string(),
            "part \"r\": invalid library identifier \"R_0603\": expected the form 'Library:Name'"
        );
    }

    #[test]
    fn test_spice() {
        let spice = SpicePartInfo::element(SpiceElement::new('R', ["1", "2"], "1k tc1=0.004"));
        let part = Resistor("1k").with_value("PTC").with_spice(spice.clone());
        assert_eq!(part.spice(), Some(spice.clone()));
        assert_eq!(part.value(), "PTC");
        // The SPICE netlist has the elements given, checked against the pins.
        let deck = |part: Overridden| {
            let mut circuit = CircuitBuilder::new();
            let r = circuit.instantiate_part(part);
            circuit.label(r["2"], NetLabel::global("GND"));
            circuit.build(&()).to_netlist().unwrap().to_spice()
        };
        let text = deck(part).unwrap().to_string();
        assert!(
            text.contains("R1 unconnected-_R1-Pad1_ 0 1k tc1=0.004\n"),
            "{text}"
        );
        let wrong = SpicePartInfo::element(SpiceElement::new('R', ["1", "3"], "1k"));
        let errors = deck(Resistor("1k").with_spice(wrong)).unwrap_err();
        assert!(
            format!("{errors:?}").contains("SpicePinUnmapped"),
            "{errors:?}"
        );
    }

    #[test]
    fn test_spice_params() {
        let spice = SpicePartInfo::elements([
            SpiceElement::new('X', ["1", "2"], "SUB TD=1m R=1k").with_suffix("A"),
            SpiceElement::new('X', ["1", "2"], "SUB").with_suffix("B"),
        ]);
        let part = Resistor("1k")
            .with_spice(spice)
            .with_spice_params([("td", "2m"), ("NEW", "{2*k}")])
            .with_spice_params([("new", "3")]);
        let Some(SpicePartInfo::Elements { elements, .. }) = part.spice() else {
            unreachable!()
        };
        assert_eq!(elements[0].args, "SUB td=2m R=1k NEW=3");
        assert_eq!(elements[1].args, "SUB td=2m NEW=3");
        // The part's own description gets them too.
        let own = Resistor("1k").with_spice_params([("tc1", "0.004")]).spice();
        let Some(SpicePartInfo::Elements { elements, .. }) = own else {
            unreachable!()
        };
        assert!(elements[0].args.ends_with(" tc1=0.004"), "{elements:?}");
    }

    #[test]
    fn test_tolerances() {
        use crate::spice::variation::{Parameter, Tolerance};
        let tolerances = |part: Overridden| match part.spice() {
            Some(SpicePartInfo::Elements { tolerances, .. }) => tolerances,
            other => panic!("{other:?}"),
        };
        // The description's own tolerances, replaced per parameter by the overrides.
        let own = SpicePartInfo::element(SpiceElement::new('R', ["1", "2"], "1k tc1=0.004"))
            .with_tolerance(Tolerance::percent(5.0))
            .with_param_tolerance("TC1", Tolerance::percent(10.0));
        let part = Resistor("1k")
            .with_spice(own)
            .with_tolerance(Tolerance::percent(1.0))
            .with_param_tolerance("tc2", Tolerance::percent(20.0))
            .with_tolerance(Tolerance::percent(0.1));
        assert_eq!(
            tolerances(part),
            [
                (Parameter::Value, Tolerance::percent(0.1)),
                (Parameter::Named("TC1".into()), Tolerance::percent(10.0)),
                (Parameter::Named("tc2".into()), Tolerance::percent(20.0)),
            ]
        );
        // Excluded parts have none.
        let excluded = Resistor("1k")
            .with_spice(SpicePartInfo::Excluded)
            .with_tolerance(Tolerance::percent(1.0));
        assert_eq!(excluded.spice(), Some(SpicePartInfo::Excluded));
    }

    #[test]
    #[should_panic(expected = "\"IN+\" (give the pin another ID")]
    fn test_behavioral_pin_that_a_line_cannot_name() {
        let part = CustomPart {
            pin_ids: vec!["1", "IN+"],
            ..CustomPart::valid()
        };
        let _ = part.with_behavioral(["R1 1 0 1k"]);
    }

    #[test]
    #[should_panic(expected = "cannot be written in a deck")]
    fn test_spice_params_with_space() {
        let _ = Resistor("1k").with_spice_params([("td", "1 m")]);
    }

    #[test]
    fn test_boxed_and_flags() {
        let boxed: Box<dyn Part> = Box::new(Resistor("1k"));
        let part = boxed.exclude_from_bom().exclude_from_board();
        assert_eq!(part.value(), "1k");
        let flags = part.kicad().unwrap().flags;
        assert!(!flags.dnp && flags.exclude_from_bom && flags.exclude_from_board);

        // A boxed `Overridden` gets the new overrides instead of being wrapped in another one.
        let boxed: Box<dyn Part> = Box::new(part);
        let part = boxed.dnp();
        assert!((&*part.part as &dyn Any).is::<Resistor>(), "{part:?}");
        let flags = part.kicad().unwrap().flags;
        assert!(flags.dnp && flags.exclude_from_bom && flags.exclude_from_board);

        // So does one with the pins of its part, whose type is another one.
        let boxed: Box<dyn Part> = Box::new(crate::basic::OpAmpSot23::new("X").with_value("Y"));
        let overridden = boxed.dnp();
        assert!((&*overridden.part as &dyn Any).is::<crate::basic::OpAmpSot23>());
        assert_eq!(overridden.value(), "Y");
    }

    /// The flags of a symbol are cleared, in the netlist and the bill of materials. The last call wins.
    #[test]
    fn test_flags_cleared() {
        let excluded = || {
            let mut part = custom();
            let flags = &mut part.kicad.as_mut().unwrap().flags;
            (flags.exclude_from_bom, flags.exclude_from_board) = (true, true);
            part
        };
        let output = |part: Overridden| {
            let mut circuit: CircuitBuilder = CircuitBuilder::new();
            circuit.instantiate_part(part);
            let netlist = circuit.build(&()).to_netlist().unwrap().to_kicad().unwrap();
            let text = netlist.to_string();
            (
                text.contains("\"exclude_from_bom\""),
                text.contains("\"exclude_from_board\""),
                netlist
                    .bom(&crate::kicad::BomOptions::default())
                    .to_string()
                    .contains("X1"),
            )
        };
        assert_eq!(output(excluded().into_overridden()), (true, true, false));
        assert_eq!(output(excluded().with_in_bom(true)), (false, true, true));
        assert_eq!(output(excluded().with_on_board(true)), (true, false, false));
        let part = custom().exclude_from_bom().with_in_bom(true);
        assert_eq!(output(part), (false, false, true));
        let part = custom().with_in_bom(true).exclude_from_bom();
        assert_eq!(output(part), (true, false, false));
    }

    #[test]
    fn test_ref_prefix() {
        let mut c: CircuitBuilder = CircuitBuilder::new();
        let r = c.instantiate_part(Resistor("1k"));
        c.label(r["2"], NetLabel::global("GND"));
        c.instantiate_part(Resistor("1k").with_ref_prefix("RST"));
        c.instantiate_part(Resistor("1k"));
        // In either order.
        c.instantiate_part(Resistor("1k").with_ref("RST1").with_ref_prefix("RST"));
        c.instantiate_part(Named("kept", Resistor("1k").with_ref_prefix("SW")));
        // A shared part too.
        c.shared_part(Resistor("1k").with_ref_prefix("RN"));
        let netlist = (c.build(&()).with_references([("/kept", "SW7")]))
            .to_netlist()
            .unwrap();
        assert!(netlist.warnings.is_empty(), "{:?}", netlist.warnings);
        let names: Vec<_> = (netlist.components.iter())
            .map(|part| (part.ref_name.as_str(), part.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("R1", "R#1"),
                ("R2", "R#2"),
                ("RN1", "RN#1"),
                ("RST1", "RST#2"),
                ("RST2", "RST#1"),
                ("SW7", "kept"),
            ]
        );
        // The letter of the device is added where the reference does not start with it.
        let deck = netlist.to_spice().unwrap().to_string();
        for element in ["R1 ", "RST2 ", "RSW7 "] {
            assert!(deck.contains(&format!("\n{element}")), "{element}: {deck}");
        }
    }

    #[test]
    fn test_invalid_ref_prefix_is_reported() {
        let errors = |part: Overridden| {
            let mut c: CircuitBuilder = CircuitBuilder::new();
            c.instantiate_part(part);
            let errors = c.build(&()).to_netlist().unwrap_err().errors;
            let errors: Vec<_> = errors.iter().map(|error| error.kind.clone()).collect();
            errors
        };
        use crate::error::CircuitErrorKind::{InvalidName, InvalidReference};
        let found = errors(Resistor("1k").with_ref_prefix("#SYM"));
        assert!(
            matches!(&found[..], [InvalidName { name, .. }] if name == "#SYM"),
            "{found:?}"
        );
        // The reference of the type is not one of the instance any more.
        let found = errors(Resistor("1k").with_ref_prefix("RST").with_ref("R1"));
        assert!(
            matches!(&found[..], [InvalidReference { prefix, .. }] if prefix == "RST"),
            "{found:?}"
        );
    }

    #[test]
    fn test_in_bom() {
        let mut circuit = CircuitBuilder::new();
        circuit.instantiate_part(Resistor("10k"));
        circuit.instantiate_part(Resistor("10k").dnp());
        circuit.instantiate_part(Resistor("10k").with_field("MPN", "X"));
        let netlist = circuit.build(&()).to_netlist().unwrap().to_kicad().unwrap();
        let bom = netlist.bom(&crate::kicad::BomOptions::default().with_field("MPN"));
        assert_eq!(
            bom.to_string(),
            r#""Refs","Value","Footprint","Qty","DNP","MPN"
"R1","10k","Resistor_SMD:R_0603_1608Metric","1","",""
"R2","10k","Resistor_SMD:R_0603_1608Metric","1","DNP",""
"R3","10k","Resistor_SMD:R_0603_1608Metric","1","","X"
"#
        );
    }
}
