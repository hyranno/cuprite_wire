//! Turning a symbol (and a footprint), or a SPICE model, into the description of a part, as the
//! macros generate it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    Error,
    binding::{self, BindOptions, BindingField, ModelBinding, PartPin, PartPins},
    footprint::Footprint,
    naming::{LibId, check_markup, natural_cmp},
    resolve::Resolver,
    sim::{
        self, ElementDef, Elements, ModelMode, SimInput, SpiceDef, Value,
        ibis::{IbisDef, IbisField, IbisSource, ibis_def},
    },
    symbol::{ElectricalType, Symbol},
    text_var,
};

mod params;
mod pins;
mod schematic;
mod spice;
mod units;

pub use params::ParamConstant;
use params::param_constants;
use pins::{
    PinIds, PinKeys, check_internal_connections, correct_pin_types, global_labels, move_pads,
    pin_constants, pin_fields, rename_pins, symbol_internal_connections, symbol_part_pins,
};
pub use schematic::SchematicSymbolDef;
use schematic::schematic_symbol;
use spice::{sim_block, sim_fields};
use units::unit_defs;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FootprintOption {
    /// The symbol's `Footprint` property.
    #[default]
    FromSymbol,
    Given(String),
    /// No footprint (simulation-only parts); exporting the part to KiCad is an error.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpiceOption {
    /// From the `Sim.*` fields (or the `sim` block); an error if they cannot be converted.
    #[default]
    Auto,
    /// Not simulated: `spice()` returns `None`.
    None,
    /// Excluded from the simulation.
    Excluded,
}

/// The options shared by `kicad_part!` and `spice_part!`.
#[derive(Debug, Clone, Default)]
pub struct CommonOptions {
    /// `None`: the symbol's `Value`, or the model name.
    pub value: Option<Value>,
    pub ref_prefix: Option<String>,
    /// Pin ID by pin (or extra pad) number, or by port name.
    pub pins: Vec<(String, String)>,
    /// Groups of pin IDs connected inside the part, in addition to stacked pins.
    pub internal_connections: Vec<Vec<String>>,
    pub sim_model: ModelMode,
    /// Name of the generated type, used to name built-in SPICE models.
    pub type_name: String,
}

/// The options of `kicad_part!`.
#[derive(Debug, Clone, Default)]
pub struct PartOptions {
    pub common: CommonOptions,
    /// `Library:Name`.
    pub symbol: String,
    pub footprint: FootprintOption,
    /// Footprint pads without a symbol pin that become pins of the part.
    pub extra_pads: Vec<String>,
    /// The pads of the pins whose number is not that of their pad, by pin number.
    pub pads: Vec<(String, String)>,
    /// The pad numbers of a footprint whose file is not there, which the symbol is checked against.
    pub footprint_pads: Option<Vec<String>>,
    pub spice: SpiceOption,
    pub fields: Vec<(String, String)>,
    /// Library models replacing the symbol's `Sim.*` fields (the `sim` block), with pin numbers.
    pub sim: Vec<ModelBinding>,
    /// An IBIS model replacing the symbol's `Sim.*` fields (the `ibis` block).
    pub ibis: Option<IbisSource>,
    /// Role names of pins in their unit, by pin number (keyed as in `pins`).
    pub unit_pins: Vec<(String, String)>,
    /// Electrical types replacing those of the symbol, by pin number (keyed as in `pins`).
    pub pin_types: Vec<(String, ElectricalType)>,
}

/// The options of `spice_part!`: the model (its `pins` are not used) and the common options,
/// whose `pins` rename ports.
#[derive(Debug, Clone, Default)]
pub struct SpicePartOptions {
    pub common: CommonOptions,
    pub model: ModelBinding,
    /// The ports of the model, which are the pins in this order; `None` to take them from the
    /// library, or from the device of a deferred one.
    pub ports: Option<Vec<String>>,
}

/// The option an error is about, so that the macro can point at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKey {
    Symbol,
    Footprint,
    Value,
    RefPrefix,
    Pins,
    /// `ports` of `spice_part!`.
    Ports,
    InternalConnections,
    ExtraPads,
    Pads,
    FootprintPads,
    UnitPins,
    PinTypes,
    Spice,
    /// An option of a model: of `spice_part!`, or of the `element`-th model of the `sim` block.
    Model {
        element: usize,
        field: BindingField,
    },
    /// The `ibis` block.
    IbisBlock,
    /// An option of the `ibis` block (not [`IbisField::Symbol`]).
    Ibis(IbisField),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartError {
    pub key: OptionKey,
    /// The index of the entry of the option (of a map or a list) the error is about.
    pub entry: Option<usize>,
    pub error: Error,
}

fn err<T>(key: OptionKey, message: impl Into<String>) -> Result<T, PartError> {
    Err(at(key)(Error::new(message)))
}

/// An error about the `entry`-th entry of the option `key`.
fn err_at<T>(key: OptionKey, entry: usize, message: impl Into<String>) -> Result<T, PartError> {
    Err(PartError {
        key,
        entry: Some(entry),
        error: Error::new(message),
    })
}

fn at(key: OptionKey) -> impl Fn(Error) -> PartError {
    move |error| PartError {
        key,
        entry: None,
        error,
    }
}

fn model_error(error: binding::BindingError) -> PartError {
    PartError {
        key: OptionKey::Model {
            element: error.element,
            field: error.field,
        },
        entry: error.entry,
        error: error.error,
    }
}

/// A pin of the generated part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinDef {
    pub id: String,
    /// Footprint pad number (the port name for parts made from a SPICE model).
    pub pad: String,
    /// The number of the pin in the symbol, if `pads` gave it another pad.
    pub symbol_pin: Option<String>,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    /// The type in the symbol, if `pin_types` replaced it.
    pub symbol_type: Option<ElectricalType>,
    /// The symbol unit (0: shared, or an extra pad).
    pub unit: u32,
}

/// Everything the macros need to generate a part.
#[derive(Debug, Clone, PartialEq)]
pub struct PartDef {
    /// `None` for parts made from a SPICE model, which cannot be exported to KiCad.
    pub kicad: Option<KicadDef>,
    pub ref_prefix: String,
    pub value: Value,
    pub pins: Vec<PinDef>,
    /// Groups of pin IDs.
    pub internal_connections: Vec<Vec<String>>,
    /// Pins connected to global nets, as `(pin ID, net name)`: hidden `power_in` pins, which KiCad
    /// connects to the global net named after the pin.
    pub global_labels: Vec<(String, String)>,
    /// The SPICE description, with pin IDs.
    pub spice: SpiceDef,
    /// The associated constants of the pins given an ID that can be one, as
    /// `(constant name, pin ID)` (`out_a` -> `OUT_A`).
    pub pin_constants: Vec<(String, String)>,
    /// The associated constants of the parameters of the models.
    pub param_constants: Vec<ParamConstant>,
    /// The fields of the pins in the generated struct, as `(field name, pin ID)`: the ID if it can be
    /// one, `p1` for `1`. Pins with other IDs (`IN+`) have none.
    pub pin_fields: Vec<(String, String)>,
    /// The units of a part made from a multi-unit symbol, from unit 1; empty otherwise.
    pub units: Vec<UnitDef>,
    /// The fields of the pins of each unit, as `(field name, role)`, then those of the common pins.
    pub unit_fields: Vec<Vec<(String, String)>>,
    /// The symbol the part is drawn with, if the netlist does not tell it.
    pub schematic_symbol: Option<SchematicSymbolDef>,
}

/// A unit of a part made from a multi-unit symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitDef {
    /// The pins of the unit, as `(role name, pin ID)`, in the order of the part's pins.
    pub pins: Vec<(String, String)>,
    /// The unit whose roles the unit has: an earlier unit with pins at the same positions, else
    /// the unit itself.
    pub roles_from: u32,
}

/// What a part made from a KiCad symbol has for KiCad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KicadDef {
    pub symbol: LibId,
    pub footprint: Option<LibId>,
    pub fields: Vec<(String, String)>,
    pub exclude_from_bom: bool,
    pub exclude_from_board: bool,
    pub description: Option<String>,
    pub datasheet: Option<String>,
    /// [`Symbol::units`](crate::symbol::Symbol::units).
    pub units: Vec<String>,
}

/// Makes a part from a KiCad symbol: its pins, footprint and fields, and its SPICE model from the
/// `Sim.*` fields or the options.
///
/// # Errors
///
/// A [`PartError`] naming the option if a file cannot be found or read, or the options do not fit
/// the symbol, its footprint or its model.
pub fn load_part(options: &PartOptions, resolver: &mut Resolver) -> Result<PartDef, PartError> {
    use OptionKey::*;
    let common = &options.common;
    let symbol_id = options
        .symbol
        .parse::<LibId>()
        .map_err(|e| at(Symbol)(e.into()))?;
    let lib = resolver
        .symbol_lib(symbol_id.library())
        .map_err(at(Symbol))?;
    let symbol = lib.symbol(symbol_id.name()).map_err(at(Symbol))?;
    check_symbol(&symbol).map_err(at(Symbol))?;

    let ref_prefix = match &common.ref_prefix {
        Some(ref_prefix) => checked_ref_prefix(ref_prefix)?,
        None => symbol_ref_prefix(&symbol)?,
    };
    let footprint = footprint(options, &symbol, &symbol_id, resolver)?;
    let mut pins = symbol_part_pins(&symbol, &options.extra_pads, &common.pins)?;
    correct_pin_types(&mut pins, &options.pin_types)?;
    let global_labels = global_labels(&symbol, &pins);
    let units = unit_defs(&symbol, &pins, &options.unit_pins)?;
    let fields_of_pins = pin_fields(&pins, &units, &common.pins, &options.unit_pins)?;
    let ids = PinIds::new(&pins, &symbol);
    let internal_connections =
        symbol_internal_connections(&symbol, &pins, &ids, &common.internal_connections)?;

    let part = SymbolPart {
        options,
        symbol: &symbol,
        symbol_id: &symbol_id,
        footprint: footprint.as_ref(),
        ids: &ids,
    };
    let mut fields = options.fields.clone();
    let spice = part.spice(
        &mut fields,
        &pins,
        &internal_connections,
        &ref_prefix,
        resolver,
    )?;
    if matches!(spice, SpiceDef::Ibis(_)) && common.value == Some(sim::Value::Param) {
        return err(
            Value,
            "an IBIS part has no value to give: `value: param` is not supported",
        );
    }
    let value = part.value(&fields)?;
    let pin_constants = pin_constants(&common.pins, &spice)?;
    let param_constants = param_constants(&spice, &common.pins, &pin_constants)?;
    let schematic_symbol = schematic_symbol(&symbol_id, &symbol, &pins, &spice);
    // Last: all of the above finds the pins by their numbers in the symbol.
    move_pads(&mut pins, &options.pads);
    Ok(PartDef {
        kicad: Some(kicad_def(symbol_id, &symbol, footprint, fields)),
        ref_prefix,
        value,
        pins,
        internal_connections,
        global_labels,
        spice,
        pin_constants,
        param_constants,
        pin_fields: fields_of_pins.part,
        units,
        unit_fields: fields_of_pins.units,
        schematic_symbol,
    })
}

/// A part being made from a symbol, with its pins.
struct SymbolPart<'a> {
    options: &'a PartOptions,
    symbol: &'a Symbol,
    symbol_id: &'a LibId,
    footprint: Option<&'a LibId>,
    ids: &'a PinIds<'a>,
}

impl SymbolPart<'_> {
    /// The value with its text variables expanded from the fields (`fields` of the part).
    fn value(&self, fields: &[(String, String)]) -> Result<sim::Value, PartError> {
        // The `sim` or `ibis` block replaces the symbol's `Sim.*` fields.
        let replaces_sim = !self.options.sim.is_empty() || self.options.ibis.is_some();
        let expand = |value| expand_value(value, fields, self.symbol, self.footprint, replaces_sim);
        match &self.options.common.value {
            Some(sim::Value::Param) => Ok(sim::Value::Param),
            Some(sim::Value::Fixed(value)) => expand(value).map_err(at(OptionKey::Value)),
            None => expand(self.symbol.property("Value").unwrap_or_default())
                .map_err(at(OptionKey::Symbol)),
        }
    }

    /// The SPICE description, from the `ibis` or `sim` block, or else from the `Sim.*` fields of
    /// the symbol. Adds the `Sim.*` fields of a block to `fields`.
    fn spice(
        &self,
        fields: &mut Vec<(String, String)>,
        pins: &[PinDef],
        internal_connections: &[Vec<String>],
        ref_prefix: &str,
        resolver: &mut Resolver,
    ) -> Result<SpiceDef, PartError> {
        use OptionKey::Spice;
        let options = self.options;
        if let Some(source) = &options.ibis {
            return self.ibis_block(source, fields, resolver);
        }
        Ok(match (options.spice, options.sim.is_empty()) {
            (SpiceOption::None | SpiceOption::Excluded, false) => {
                return err(
                    Spice,
                    "`sim` gives a model, so the part cannot be `spice: none` or `spice: excluded`",
                );
            }
            (SpiceOption::None, true) => SpiceDef::Unsupported,
            (SpiceOption::Excluded, true) => SpiceDef::Excluded,
            (SpiceOption::Auto, false) => {
                check_deferred(&options.sim, &options.common)?;
                let elements = sim_block(
                    &options.sim,
                    options.common.sim_model,
                    pins,
                    internal_connections,
                    resolver,
                )?;
                fields.extend(sim_fields(&options.sim, &elements.elements));
                self.ids.elements(elements)
            }
            (SpiceOption::Auto, true) => self.symbol_sim(fields, ref_prefix, resolver)?,
        })
    }

    fn ibis_block(
        &self,
        source: &IbisSource,
        fields: &mut Vec<(String, String)>,
        resolver: &mut Resolver,
    ) -> Result<SpiceDef, PartError> {
        if !self.options.sim.is_empty() {
            return err(
                OptionKey::IbisBlock,
                "give either `sim` or `ibis`, not both",
            );
        }
        if self.options.spice != SpiceOption::Auto {
            return err(
                OptionKey::Spice,
                "`ibis` gives a model, so the part cannot be `spice: none` or `spice: excluded`",
            );
        }
        let def = ibis_def(self.symbol, source.clone(), resolver).map_err(|(field, error)| {
            at(match field {
                IbisField::Symbol => OptionKey::Symbol,
                field => OptionKey::Ibis(field),
            })(error)
        })?;
        fields.extend(ibis_fields(&def));
        Ok(self.ibis_part(def))
    }

    /// The SPICE description from the `Sim.*` fields of the symbol.
    fn symbol_sim(
        &self,
        fields: &[(String, String)],
        ref_prefix: &str,
        resolver: &mut Resolver,
    ) -> Result<SpiceDef, PartError> {
        let common = &self.options.common;
        let input = SimInput {
            symbol: self.symbol,
            ref_prefix,
            value: &self.value(fields)?,
            builtin_model_name: &format!("__{}", common.type_name),
            model_mode: common.sim_model,
        };
        let def = sim::spice_def(&input, resolver).map_err(|e| {
            at(OptionKey::Spice)(e.context(format!(
                "cannot simulate {} (use `spice: none` or `spice: excluded` to skip)",
                self.symbol_id
            )))
        })?;
        let ids = self.ids;
        Ok(match def {
            SpiceDef::Elements(Elements {
                elements,
                unused_pins,
                ignored_pins,
            }) => ids.elements(Elements {
                elements: ids.with_first_pads(elements),
                unused_pins: self.unused_pads(&unused_pins),
                ignored_pins,
            }),
            SpiceDef::Ibis(def) => self.ibis_part(*def),
            other => other,
        })
    }

    /// An IBIS model with symbol pin numbers, with pin IDs.
    fn ibis_part(&self, mut def: IbisDef) -> SpiceDef {
        def.unused_pins = self.ids.of(&self.unused_pads(&def.unused_pins));
        def.nodes = self.ids.of_pins(&def.nodes);
        SpiceDef::Ibis(Box::new(def))
    }

    /// The unused pads of a model connecting symbol pins (with `unused_pins` not connected): the
    /// other pads of a stacked pin notation and extra pads are not part of it. (Duplicate pins
    /// are connected to the first, which the model connects.)
    fn unused_pads(&self, unused_pins: &[String]) -> Vec<String> {
        let other_pads = self
            .symbol
            .distinct_pins()
            .filter(|pin| !unused_pins.contains(&pin.number))
            .flat_map(|pin| pin.pads[1..].iter().cloned());
        let mut pads: Vec<String> = self
            .ids
            .symbol_pin_pads(unused_pins)
            .into_iter()
            .chain(other_pads)
            .collect();
        pads.extend(self.options.extra_pads.iter().cloned());
        pads
    }
}

/// What the part has for KiCad.
fn kicad_def(
    symbol_id: LibId,
    symbol: &Symbol,
    footprint: Option<LibId>,
    fields: Vec<(String, String)>,
) -> KicadDef {
    let non_empty = |name: &str| {
        symbol
            .property(name)
            .filter(|v| !v.is_empty() && *v != "~")
            .map(str::to_string)
    };
    KicadDef {
        symbol: symbol_id,
        footprint,
        fields,
        exclude_from_bom: !symbol.in_bom,
        exclude_from_board: !symbol.on_board,
        description: non_empty("Description"),
        datasheet: non_empty("Datasheet"),
        units: symbol.units.clone(),
    }
}

/// The `Sim.*` fields KiCad 10 has for the model of the `ibis` block, so that the netlist carries
/// it as KiCad writes it.
fn ibis_fields(def: &IbisDef) -> Vec<(String, String)> {
    let source = &def.source;
    let mut fields = vec![
        ("Sim.Device", "IBIS".to_string()),
        (
            "Sim.Type",
            if source.driver { "DCDRIVER" } else { "DEVICE" }.to_string(),
        ),
        ("Sim.Library", def.part.library.path()),
        ("Sim.Name", def.part.component.clone()),
        ("Sim.Ibis.Pin", source.pin.clone()),
    ];
    if let Some(model) = &source.model {
        fields.push(("Sim.Ibis.Model", model.clone()));
    }
    if source.diff {
        fields.push(("Sim.Ibis.Diff", "1".to_string()));
    }
    fields.push((
        "Sim.Pins",
        sim::assignments(def.nodes.iter().zip(source.kicad_pins())),
    ));
    fields
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

/// Expands the text variables of a value (e.g. `${SIM.PARAMS}`) as KiCad does from the fields of
/// the symbol in the schematic: `fields` of the part, the footprint, and the symbol's properties,
/// whose `Sim.*` fields are replaced by the `sim` or `ibis` block. (`Reference` is assigned when
/// the circuit is built, so `${REFERENCE}` is left as it is.)
fn expand_value(
    value: &str,
    fields: &[(String, String)],
    symbol: &Symbol,
    footprint: Option<&LibId>,
    replaces_sim: bool,
) -> Result<sim::Value, Error> {
    let footprint = footprint.map(LibId::to_string).unwrap_or_default();
    let properties = symbol.properties.iter().filter(|(name, _)| {
        !(name == "Reference"
            || name == "Value"
            || name == "Footprint"
            || name.starts_with("ki_")
            || (replaces_sim && name.starts_with("Sim.")))
    });
    let all = fields
        .iter()
        .chain(properties)
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .chain([("Footprint", footprint.as_str())]);
    text_var::expand_field(value, all).map(sim::Value::Fixed)
}

/// The footprint of the part, checked against the symbol pins and the extra pads.
fn footprint(
    options: &PartOptions,
    symbol: &Symbol,
    symbol_id: &LibId,
    resolver: &mut Resolver,
) -> Result<Option<LibId>, PartError> {
    use OptionKey::{ExtraPads, Footprint};
    let text = match &options.footprint {
        FootprintOption::Given(text) => text.clone(),
        FootprintOption::FromSymbol => match symbol.property("Footprint").filter(|f| !f.is_empty())
        {
            Some(text) => text.to_string(),
            None => {
                return err(
                    Footprint,
                    format!(
                        "symbol {symbol_id} has no footprint; give one with `footprint: \"Library:Name\"`"
                    ),
                );
            }
        },
        FootprintOption::None => {
            if !options.extra_pads.is_empty() {
                return err(ExtraPads, "extra pads need a footprint");
            }
            if !options.pads.is_empty() {
                return err(
                    OptionKey::Pads,
                    "the pads are those of a footprint, but the part has none (`footprint: none`)",
                );
            }
            if options.footprint_pads.is_some() {
                return err(
                    OptionKey::FootprintPads,
                    "the pads are those of a footprint, but the part has none (`footprint: none`)",
                );
            }
            return Ok(None);
        }
    };
    let id = text.parse::<LibId>().map_err(|e| at(Footprint)(e.into()))?;
    let pads = match &options.footprint_pads {
        Some(numbers) => given_pads(&id, numbers, resolver)?,
        None => resolver
            .footprint(id.library(), id.name())
            .map_err(at(Footprint))?,
    };
    check_pads(&id, &pads, symbol, options)?;
    Ok(Some(id))
}

/// An error unless the pads of the footprint `id` are those of the pins of the symbol, some of them
/// given by `pads`, and `extra_pads`.
fn check_pads(
    id: &LibId,
    pads: &Footprint,
    symbol: &Symbol,
    options: &PartOptions,
) -> Result<(), PartError> {
    use OptionKey::{ExtraPads, Footprint};
    let extra_pads = &options.extra_pads;
    let pin_numbers = || (symbol.pins.iter().flat_map(|pin| &pin.pads)).map(String::as_str);
    check_moved_pads(id, pads, &pin_numbers().collect(), &options.pads)?;
    let pad_of = |number| moved_pad(&options.pads, number).unwrap_or(number);
    let symbol_pads: BTreeSet<&str> = pin_numbers().map(pad_of).collect();
    let missing: Vec<&str> = pin_numbers()
        .filter(|number| !pads.has_pad(pad_of(number)))
        .collect();
    if !missing.is_empty() {
        let is_free = |pad: &String| {
            !symbol_pads.contains(pad.as_str()) && !extra_pads.iter().any(|extra| extra == pad)
        };
        let free: Vec<&str> = (pads.pad_numbers.iter())
            .filter(|pad| is_free(pad))
            .map(String::as_str)
            .collect();
        let hint = if free.is_empty() {
            String::new()
        } else {
            format!(
                "; it has pads without a symbol pin: {} (`pads` gives a pin a pad with another number)",
                free.join(", ")
            )
        };
        return err(
            Footprint,
            format!(
                "footprint {id} has no pads for the symbol pins {}{hint}",
                missing.join(", ")
            ),
        );
    }
    for (i, pad) in extra_pads.iter().enumerate() {
        let error = |message| err_at(ExtraPads, i, message);
        if symbol_pads.contains(pad.as_str()) {
            return error(format!("pad {pad:?} is a pin of the symbol"));
        }
        if let Some(moved) = moved_pad(&options.pads, pad) {
            // Both would have the pin ID `pad`.
            return error(format!(
                "pad {pad:?} has the number of a symbol pin, which `pads` gives the pad {moved:?}: \
                 this needs a symbol with other pin numbers"
            ));
        }
        if !pads.has_pad(pad) {
            return error(format!("footprint {id} has no pad {pad:?}"));
        }
        if extra_pads[..i].contains(pad) {
            return error(format!("pad {pad:?} is listed twice"));
        }
    }
    let unlisted: Vec<&str> = pads
        .pad_numbers
        .iter()
        .map(String::as_str)
        .filter(|pad| !symbol_pads.contains(pad) && !extra_pads.iter().any(|p| p == pad))
        .collect();
    if !unlisted.is_empty() {
        return err(
            Footprint,
            format!(
                "footprint {id} has pads without a symbol pin: {}; list them in `extra_pads` \
                 (and connect them, e.g. with `internal_connections`)",
                unlisted.join(", ")
            ),
        );
    }
    Ok(())
}

/// The pad that `moved` (the option `pads`) gives the pin `number`.
fn moved_pad<'a>(moved: &'a [(String, String)], number: &str) -> Option<&'a str> {
    (moved.iter())
        .find(|(pin, _)| pin == number)
        .map(|(_, pad)| pad.as_str())
}

/// Checks the option `pads` (`moved`) of a symbol with the pins `numbers`: each entry gives a pin another
/// pad of the footprint `id`, which no other pin has.
fn check_moved_pads(
    id: &LibId,
    pads: &Footprint,
    numbers: &BTreeSet<&str>,
    moved: &[(String, String)],
) -> Result<(), PartError> {
    for (i, (number, pad)) in moved.iter().enumerate() {
        let error = |message| err_at(OptionKey::Pads, i, message);
        if !numbers.contains(number.as_str()) {
            return error(format!("the symbol has no pin {number:?}"));
        }
        if number == pad {
            return error(format!(
                "pin {number:?} has the pad with its number anyway: remove the entry"
            ));
        }
        if !pads.has_pad(pad) {
            return error(format!("footprint {id} has no pad {pad:?}"));
        }
        let other = (numbers.iter())
            .find(|&&other| other != number && moved_pad(moved, other).unwrap_or(other) == pad);
        if let Some(other) = other {
            return error(format!(
                "the pins {number:?} and {other:?} would both have the pad {pad:?}"
            ));
        }
    }
    Ok(())
}

/// The pads `numbers` given for the footprint `id`, whose file may be missing. Where it is there, it
/// must have the same pads.
fn given_pads(
    id: &LibId,
    numbers: &[String],
    resolver: &mut Resolver,
) -> Result<Arc<Footprint>, PartError> {
    use OptionKey::FootprintPads;
    let mut given = BTreeSet::new();
    for (i, number) in numbers.iter().enumerate() {
        if number.is_empty() {
            return err_at(FootprintPads, i, "a pad without a number is not listed");
        }
        if !given.insert(number.as_str()) {
            return err_at(FootprintPads, i, format!("pad {number:?} is listed twice"));
        }
    }
    if let Some(footprint) = resolver
        .footprint_if_present(id.library(), id.name())
        .map_err(at(OptionKey::Footprint))?
    {
        let actual: BTreeSet<&str> = footprint.pad_numbers.iter().map(String::as_str).collect();
        if actual != given {
            return err(
                FootprintPads,
                format!(
                    "the footprint {id} is in {}, and its pads are not those listed: {}",
                    resolver.footprint_dir().display(),
                    if actual.is_empty() {
                        "it has none".to_string()
                    } else {
                        footprint.pad_numbers.join(", ")
                    }
                ),
            );
        }
        return Ok(footprint);
    }
    let mut pad_numbers = numbers.to_vec();
    pad_numbers.sort_by(|a, b| natural_cmp(a, b));
    Ok(Arc::new(Footprint {
        name: id.name().to_string(),
        pad_numbers,
    }))
}

/// Makes a part from a SPICE model: its pins are the ports of the `.subckt` (or the terminals of the
/// `.model`). It has no KiCad information.
///
/// # Errors
///
/// A [`PartError`] naming the option if the model cannot be found or read, or the options do not
/// fit its ports.
pub fn load_spice_part(
    options: &SpicePartOptions,
    resolver: &mut Resolver,
) -> Result<PartDef, PartError> {
    let common = &options.common;
    check_deferred(std::slice::from_ref(&options.model), common)?;
    let given = given_ports(options, resolver)?;
    let given_pins: Option<Vec<PartPin>> = given.as_ref().map(|ports| {
        ports
            .iter()
            .map(|port| PartPin {
                id: port.clone(),
                name: None,
            })
            .collect()
    });
    let bind_options = BindOptions {
        pins: given_pins
            .as_deref()
            .map_or(PartPins::Ports, PartPins::Given),
        strict: true,
        internal_connections: &[],
        mode: common.sim_model,
    };
    let model = ModelBinding {
        // Each pin is the port of its name.
        pins: given
            .iter()
            .flatten()
            .map(|port| (port.clone(), port.clone()))
            .collect(),
        unused: Vec::new(),
        ignored: Vec::new(),
        suffix: String::new(),
        ..options.model.clone()
    };
    let Elements { mut elements, .. } =
        binding::bind(&[model], &bind_options, resolver).map_err(|e| match e.field {
            BindingField::Pins => PartError {
                key: OptionKey::Ports,
                entry: e.entry,
                error: e.error,
            },
            _ => model_error(e),
        })?;
    let info = match elements.as_slice() {
        [
            ElementDef {
                info: Some(info), ..
            },
        ] => info.clone(),
        _ => unreachable!("`bind` makes one element per binding, with the info of its model"),
    };
    let mut pins: Vec<PinDef> = given
        .as_ref()
        .unwrap_or(&info.ports)
        .iter()
        .map(|port| PinDef {
            id: port.clone(),
            pad: port.clone(),
            symbol_pin: None,
            name: None,
            electrical_type: ElectricalType::Passive,
            symbol_type: None,
            unit: 0,
        })
        .collect();
    rename_pins(
        &mut pins,
        &common.pins,
        PinKeys::PortNames { model: &info.name },
    )?;
    let ids: BTreeMap<&str, &str> = pins
        .iter()
        .map(|pin| (pin.pad.as_str(), pin.id.as_str()))
        .collect();
    for node in &mut elements[0].nodes {
        *node = ids[node.as_str()].to_string();
    }
    let internal_connections = check_internal_connections(&common.internal_connections, &pins)?;
    let ref_prefix = match (&common.ref_prefix, elements[0].device) {
        (Some(ref_prefix), _) => checked_ref_prefix(ref_prefix)?,
        (None, 'X') => "U".to_string(),
        (None, 'D') => "D".to_string(),
        (None, _) => "Q".to_string(),
    };
    let spice = SpiceDef::Elements(Elements {
        elements,
        unused_pins: Vec::new(),
        ignored_pins: Vec::new(),
    });
    let pin_constants = pin_constants(&common.pins, &spice)?;
    let param_constants = param_constants(&spice, &common.pins, &pin_constants)?;
    let fields = pin_fields(&pins, &[], &common.pins, &[])?;
    Ok(PartDef {
        kicad: None,
        ref_prefix,
        value: common.value.clone().unwrap_or(Value::Fixed(info.name)),
        pins,
        internal_connections,
        global_labels: Vec::new(),
        spice,
        pin_constants,
        param_constants,
        pin_fields: fields.part,
        units: Vec::new(),
        unit_fields: Vec::new(),
        schematic_symbol: None,
    })
}

/// The ports of the model given in the macro: by `ports`, or the terminals of the device of a deferred
/// `.model`.
fn given_ports(
    options: &SpicePartOptions,
    resolver: &mut Resolver,
) -> Result<Option<Vec<String>>, PartError> {
    if let Some(ports) = &options.ports {
        let mut seen = BTreeSet::new();
        for (entry, port) in ports.iter().enumerate() {
            if port.is_empty() {
                return err_at(OptionKey::Ports, entry, "empty port name");
            }
            if !seen.insert(port.to_ascii_lowercase()) {
                return err_at(
                    OptionKey::Ports,
                    entry,
                    format!("port {port:?} is given twice"),
                );
            }
        }
        if ports.is_empty() {
            return err(OptionKey::Ports, "the model has no ports");
        }
        return Ok(Some(ports.clone()));
    }
    let Some(deferred) = options.model.library.deferred() else {
        return Ok(None);
    };
    let library = OptionKey::Model {
        element: 0,
        field: BindingField::Library,
    };
    match options.model.device {
        Some("NMOS" | "PMOS") => err(
            library,
            "a deferred MOSFET needs its terminals, as not every type has a bulk terminal: add \
             `ports: [\"D\", \"G\", \"S\"]` for a VDMOS, or `ports: [\"D\", \"G\", \"S\", \"B\"]`",
        ),
        Some(device) if device != binding::SUBCKT_DEVICE => {
            let device = binding::given_device(device, []);
            Ok(Some(
                device.terminals.iter().map(|t| t.to_string()).collect(),
            ))
        }
        _ => {
            // To copy, if the library is there.
            let info =
                binding::deferred_model(&options.model, deferred, resolver).map_err(model_error)?;
            let add = match info {
                Some(info) if info.model_type.is_some() => format!("`device: {}`", info.sim_device),
                Some(info) => format!("`ports: {:?}`", info.ports),
                None => "`ports: [\"IN\", \"OUT\", ...]`, the ports of the .subckt, or the `device` of a \
                         .model"
                    .to_string(),
            };
            err(
                library,
                format!("the pins of the part must not depend on a deferred library: add {add}"),
            )
        }
    }
}

/// An error if a deferred library would have to be copied into the code.
fn check_deferred(models: &[ModelBinding], common: &CommonOptions) -> Result<(), PartError> {
    match models
        .iter()
        .position(|model| model.library.deferred().is_some())
    {
        Some(element) if common.sim_model == ModelMode::Inline => err(
            OptionKey::Model {
                element,
                field: BindingField::Library,
            },
            "`sim_model: inline` copies the model into the code, but a deferred library is read only when \
             the SPICE netlist is made; leave out `sim_model`",
        ),
        _ => Ok(()),
    }
}

/// A reference prefix starts with a letter, has only letters, digits and `_`, and does not end
/// with a digit (the reference appends a number: `U1` + `1` would be `U11`).
fn is_ref_prefix(ref_prefix: &str) -> bool {
    ref_prefix.starts_with(|c: char| c.is_ascii_alphabetic())
        && ref_prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !ref_prefix.ends_with(|c: char| c.is_ascii_digit())
}

/// The option `ref_prefix`.
fn checked_ref_prefix(ref_prefix: &str) -> Result<String, PartError> {
    if !is_ref_prefix(ref_prefix) {
        return err(
            OptionKey::RefPrefix,
            format!(
                "invalid reference prefix {ref_prefix:?}: it is a letter, then letters, digits and `_`, \
                 not ending with a digit"
            ),
        );
    }
    Ok(ref_prefix.to_string())
}

/// The reference prefix of a part without the option: the `Reference` of the symbol without its number. That of
/// a graphic symbol (`#SYM`) is none.
fn symbol_ref_prefix(symbol: &Symbol) -> Result<String, PartError> {
    let reference = symbol.property("Reference").unwrap_or_default();
    let ref_prefix = reference.trim_end_matches(|c: char| c == '?' || c.is_ascii_digit());
    if !is_ref_prefix(ref_prefix) {
        return err(
            OptionKey::RefPrefix,
            format!(
                "the reference {reference:?} of the symbol gives no reference prefix; give one with \
                 `ref_prefix`, e.g. `ref_prefix: \"X\"`"
            ),
        );
    }
    Ok(ref_prefix.to_string())
}

fn check_symbol(symbol: &Symbol) -> Result<(), Error> {
    if symbol.power {
        return Err(Error::new(
            "power symbols are not parts; use a global net label (NetLabel::global) instead",
        ));
    }
    // KiCad connects a hidden power input pin to the global net named after the pin.
    for pin in &symbol.pins {
        if !pin.hidden || pin.electrical_type != ElectricalType::PowerIn {
            continue;
        }
        let number = &pin.number;
        match &pin.name {
            None => {
                return Err(Error::new(format!(
                    "hidden power input pin {number} has no name to connect it to a global net"
                )));
            }
            Some(name) => check_markup(name).map_err(|reason| {
                Error::new(format!(
                    "hidden power input pin {number} is named {name:?}, which cannot be a net \
                     label: {reason}"
                ))
            })?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        binding::LibraryRef,
        deferred::{DeferredLibrary, ExternalLibrary, MODELS_DIR_ENV},
        sim::{Args, ElementDef},
        spice_lib::Dialect,
        test_util::{fixture_resolver, strings},
    };

    fn resolver() -> Resolver {
        let mut resolver = fixture_resolver();
        resolver.symbol_dir = Some("symbols".into());
        resolver.footprint_dir = Some("footprints".into());
        resolver
    }

    fn options(symbol: &str, footprint: &str) -> PartOptions {
        PartOptions {
            common: CommonOptions {
                type_name: "Test".into(),
                ..Default::default()
            },
            symbol: symbol.into(),
            footprint: FootprintOption::Given(footprint.into()),
            ..Default::default()
        }
    }

    #[test]
    fn test_resistor() {
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Param);
        let mut r = resolver();
        let part = load_part(&opts, &mut r).unwrap();
        assert_eq!(part.ref_prefix, "R");
        assert_eq!(
            part.kicad.unwrap().footprint.unwrap().to_string(),
            "test:R_0603"
        );
        assert_eq!(
            part.pins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert_eq!(
            part.spice,
            SpiceDef::Elements(Elements {
                elements: vec![ElementDef {
                    device: 'R',
                    suffix: String::new(),
                    nodes: strings(&["1", "2"]),
                    args: Args::Value {
                        prefix: "".into(),
                        suffix: "".into(),
                    },
                    models: vec![],
                    dialect: Dialect::Ngspice,
                    info: None,
                }],
                unused_pins: vec![],
                ignored_pins: vec![],
            })
        );
        assert_eq!(r.files.len(), 2);
    }

    #[test]
    fn test_dual_opamp() {
        let mut opts = options("test:DUAL_AMP", "test:SOIC-8-EP");
        opts.extra_pads = strings(&["9"]);
        opts.common.pins = vec![("1".into(), "out_a".into()), ("9".into(), "ep".into())];
        opts.common.internal_connections = vec![strings(&["4", "ep"])];
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(part.ref_prefix, "U");
        assert_eq!(part.value, Value::Fixed("DUAL_AMP".into()));
        let ids: Vec<_> = part.pins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["out_a", "2", "3", "4", "5", "6", "7", "8", "ep"]);
        assert_eq!(part.internal_connections, vec![strings(&["4", "ep"])]);
        assert_eq!(part.spice, SpiceDef::Unsupported);
    }

    fn dual_amp_options() -> PartOptions {
        let mut opts = options("test:DUAL_AMP", "test:SOIC-8-EP");
        opts.extra_pads = strings(&["9"]);
        opts.common.pins = vec![("1".into(), "out_a".into()), ("9".into(), "ep".into())];
        opts
    }

    fn unit(pins: &[(&str, &str)], roles_from: u32) -> UnitDef {
        UnitDef {
            pins: pins
                .iter()
                .map(|&(role, id)| (role.to_string(), id.to_string()))
                .collect(),
            roles_from,
        }
    }

    /// Unit 2 has the pins of unit 1 at the same positions (out 1/7, - 2/6, + 3/5), so it takes
    /// their roles: the pin IDs of unit 1, renamed by `pins`. The power unit 3 has its own pin
    /// IDs, and the extra pad is in no unit.
    #[test]
    fn test_units_by_position() {
        let part = load_part(&dual_amp_options(), &mut resolver()).unwrap();
        assert_eq!(
            part.units,
            vec![
                unit(&[("out_a", "out_a"), ("2", "2"), ("3", "3")], 1),
                unit(&[("3", "5"), ("2", "6"), ("out_a", "7")], 1),
                unit(&[("4", "4"), ("8", "8")], 3),
            ]
        );
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Param);
        assert!(load_part(&opts, &mut resolver()).unwrap().units.is_empty());
    }

    /// `unit_pins` names the roles of unit 1 (and of the power unit, whose pins have no
    /// counterpart); a pin left out keeps its pin ID as its role.
    #[test]
    fn test_unit_pins_option() {
        let mut opts = dual_amp_options();
        opts.unit_pins = vec![
            ("1".into(), "out".into()),
            ("2".into(), "in_n".into()),
            ("8".into(), "vcc".into()),
        ];
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(
            part.units,
            vec![
                unit(&[("out", "out_a"), ("in_n", "2"), ("3", "3")], 1),
                unit(&[("3", "5"), ("in_n", "6"), ("out", "7")], 1),
                unit(&[("4", "4"), ("vcc", "8")], 3),
            ]
        );
    }

    /// The fields of the generated struct: a pin ID that can be one, `p2` for `2`, none for others;
    /// those of the units have the roles and the common pins.
    #[test]
    fn test_pin_fields() {
        let pairs = |fields: &[(&str, &str)]| -> Vec<(String, String)> {
            (fields.iter())
                .map(|&(field, name)| (field.to_string(), name.to_string()))
                .collect()
        };
        let mut opts = dual_amp_options();
        for (pin, id) in [("2", "in"), ("3", "IN+"), ("4", "self"), ("5", "__x")] {
            opts.common.pins.push((pin.into(), id.into()));
        }
        opts.unit_pins = vec![("1".into(), "out".into())];
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(
            part.pin_fields,
            pairs(&[
                ("out_a", "out_a"),
                ("in", "in"),
                ("p6", "6"),
                ("p7", "7"),
                ("p8", "8"),
                ("ep", "ep"),
            ])
        );
        let unit = pairs(&[("out", "out"), ("in", "in"), ("ep", "ep")]);
        let sorted = |fields: &[(String, String)]| {
            let mut fields = fields.to_vec();
            fields.sort();
            fields
        };
        assert_eq!(part.unit_fields.len(), 3);
        assert_eq!(sorted(&part.unit_fields[0]), sorted(&unit));
        assert_eq!(sorted(&part.unit_fields[1]), sorted(&unit));
        assert_eq!(part.unit_fields[2], pairs(&[("p8", "8"), ("ep", "ep")]));
    }

    /// Two pins that would be the same field are an error at the entry that names one of them.
    #[test]
    fn test_pin_field_clashes() {
        let error = |pins: &[(&str, &str)], unit_pins: &[(&str, &str)]| {
            let owned = |entries: &[(&str, &str)]| -> Vec<(String, String)> {
                (entries.iter())
                    .map(|&(pin, name)| (pin.to_string(), name.to_string()))
                    .collect()
            };
            let mut opts = dual_amp_options();
            opts.common.pins = owned(pins);
            opts.unit_pins = owned(unit_pins);
            let e = load_part(&opts, &mut resolver()).unwrap_err();
            (e.key, e.entry, e.error.message)
        };
        assert_eq!(
            error(&[("8", "vcc"), ("1", "p2")], &[]),
            (
                OptionKey::Pins,
                Some(1),
                "the pins \"p2\" and \"2\" would both be the field `p2` of the instantiated part: \
                 give one of them another pin ID with `pins`"
                    .into()
            )
        );
        assert_eq!(
            error(&[("1", "unit3")], &[]),
            (
                OptionKey::Pins,
                Some(0),
                "the pin \"unit3\" would be the field `unit3` of the instantiated part, which has \
                 the pins of a unit: give it another pin ID with `pins`"
                    .into()
            )
        );
        assert_eq!(
            error(&[], &[("1", "p9")]),
            (
                OptionKey::UnitPins,
                Some(0),
                "the pins \"p9\" and \"9\" of unit 1 would both be the field `p9` of the unit: \
                 give one of them another name with `unit_pins`, or `pins` for a pin common to \
                 every unit"
                    .into()
            )
        );
    }

    /// `pin_types` replaces the types of the symbol, by pin number, and of extra pads.
    #[test]
    fn test_pin_types_option() {
        use ElectricalType::{Output, Passive, PowerIn, PowerOut};
        let mut opts = dual_amp_options();
        // Pin 1 is renamed to `out_a`, and 9 to `ep`.
        opts.pin_types = vec![("1".into(), PowerOut), ("9".into(), PowerIn)];
        let part = load_part(&opts, &mut resolver()).unwrap();
        let types = |id: &str| {
            let pin = part.pins.iter().find(|pin| pin.id == id).unwrap();
            (pin.electrical_type, pin.symbol_type)
        };
        assert_eq!(types("out_a"), (PowerOut, Some(Output)));
        assert_eq!(types("ep"), (PowerIn, Some(Passive)));
        assert_eq!(types("7"), (Output, None));

        let error = |pin_types: &[(&str, ElectricalType)]| {
            let mut opts = dual_amp_options();
            opts.pin_types = (pin_types.iter())
                .map(|&(pin, pin_type)| (pin.to_string(), pin_type))
                .collect();
            let e = load_part(&opts, &mut resolver()).unwrap_err();
            assert_eq!(e.key, OptionKey::PinTypes);
            (e.entry, e.error.message)
        };
        assert_eq!(
            error(&[("1", PowerOut), ("10", PowerIn)]),
            (Some(1), "the part has no pin \"10\"".into())
        );
        assert_eq!(
            error(&[("out_a", PowerOut)]),
            (Some(0), "the part has no pin \"out_a\"".into())
        );
        assert_eq!(
            error(&[("1", Output)]),
            (
                Some(0),
                "pin \"1\" already has the type `output`: remove the entry".into()
            )
        );
        assert_eq!(
            error(&[("1", PowerOut), ("1", PowerIn)]),
            (Some(1), "pin \"1\" is given a type twice".into())
        );
    }

    /// `pads` gives pins other pads. The pins keep their IDs, and all else is found by the numbers of the
    /// symbol, as the model here.
    #[test]
    fn test_pads_option() {
        let pairs = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            let owned = |&(a, b): &(&str, &str)| (a.to_string(), b.to_string());
            pairs.iter().map(owned).collect()
        };
        let load = |symbol: &str, footprint: &str, moved: &[(&str, &str)]| {
            let mut opts = options(symbol, footprint);
            opts.pads = pairs(moved);
            load_part(&opts, &mut resolver()).unwrap()
        };
        for symbol in ["test:SIM_AMP", "test:STACKED_AMP", "test:HIDDEN_PWR_GATE"] {
            let plain = load(symbol, "test:SOT-23-6", &[]);
            // A cycle of three.
            let mut moved = load(
                symbol,
                "test:SOT-23-6",
                &[("1", "2"), ("2", "5"), ("5", "1")],
            );
            for (pin, before) in moved.pins.iter_mut().zip(&plain.pins) {
                let pad = match before.pad.as_str() {
                    "1" => Some("2"),
                    "2" => Some("5"),
                    "5" => Some("1"),
                    _ => None,
                };
                assert_eq!(pin.pad, pad.unwrap_or(&before.pad), "{symbol}");
                assert_eq!(pin.symbol_pin, pad.map(|_| before.pad.clone()));
                (pin.pad, pin.symbol_pin) = (before.pad.clone(), None);
            }
            assert_eq!(moved, plain, "{symbol}");
        }
        // The pads of a stacked pin notation (`[4,6]`) are given one by one.
        let part = load(
            "test:STACKED_AMP",
            "test:SOT-23-6",
            &[("4", "6"), ("6", "4")],
        );
        let pad = |id: &str| {
            part.pins
                .iter()
                .find(|pin| pin.id == id)
                .unwrap()
                .pad
                .as_str()
        };
        assert_eq!([pad("4"), pad("6")], ["6", "4"]);

        // The footprint file is not needed, and the pads without a pin are told.
        let mut opts = options("test:R", "vendor:SECRET");
        opts.common.value = Some(Value::Param);
        opts.footprint_pads = Some(strings(&["1", "K"]));
        let e = load_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(e.key, OptionKey::Footprint);
        assert_eq!(
            e.error.message,
            "footprint vendor:SECRET has no pads for the symbol pins 2; it has pads without a symbol \
             pin: K (`pads` gives a pin a pad with another number)"
        );
        opts.pads = pairs(&[("2", "K")]);
        assert_eq!(load_part(&opts, &mut resolver()).unwrap().pins[1].pad, "K");
    }

    /// All the pins with the same number are on the pad given for it.
    #[test]
    fn test_pads_of_duplicate_pins() {
        let mut opts = options("test:DUP_AMP", "vendor:DUP");
        let numbers: BTreeSet<String> = {
            let mut resolver = resolver();
            let lib = resolver.symbol_lib("test").unwrap();
            let symbol = lib.symbol("DUP_AMP").unwrap();
            symbol
                .pins
                .iter()
                .flat_map(|pin| pin.pads.clone())
                .collect()
        };
        let part = {
            opts.footprint_pads = Some(numbers.iter().cloned().collect());
            load_part(&opts, &mut resolver()).unwrap()
        };
        let duplicate = part.pins.iter().find(|pin| pin.id.ends_with("#2")).unwrap();
        let number = duplicate.pad.clone();
        let count = part.pins.iter().filter(|pin| pin.pad == number).count();
        opts.footprint_pads = Some(
            (numbers.iter())
                .map(|n| if *n == number { "EP".into() } else { n.clone() })
                .collect(),
        );
        opts.pads = vec![(number, "EP".into())];
        let moved = load_part(&opts, &mut resolver()).unwrap();
        assert!(count > 1);
        assert_eq!(
            moved.pins.iter().filter(|pin| pin.pad == "EP").count(),
            count
        );
        assert_eq!(moved.internal_connections, part.internal_connections);
        assert_eq!(moved.spice, part.spice);
    }

    #[test]
    fn test_pads_errors() {
        let error = |moved: &[(&str, &str)], extra: &[&str]| {
            let mut opts = options("test:DUAL_AMP", "test:SOIC-8-EP");
            opts.pads = (moved.iter())
                .map(|&(pin, pad)| (pin.to_string(), pad.to_string()))
                .collect();
            opts.extra_pads = strings(extra);
            let e = load_part(&opts, &mut resolver()).unwrap_err();
            (e.key, e.entry, e.error.message)
        };
        use OptionKey::{ExtraPads, Footprint, Pads};
        let swap = ("1", "2");
        for (moved, entry, message) in [
            (
                &[swap, ("2", "1"), ("10", "9")][..],
                2,
                "the symbol has no pin \"10\"",
            ),
            // An extra pad is no pin of the symbol.
            (&[("9", "1")], 0, "the symbol has no pin \"9\""),
            (
                &[("1", "1")],
                0,
                "pin \"1\" has the pad with its number anyway: remove the entry",
            ),
            (
                &[("1", "S1")],
                0,
                "footprint test:SOIC-8-EP has no pad \"S1\"",
            ),
            (
                &[swap],
                0,
                "the pins \"1\" and \"2\" would both have the pad \"2\"",
            ),
        ] {
            assert_eq!(
                error(moved, &["9"]),
                (Pads, Some(entry), message.to_string())
            );
        }
        // The pad of pin 1 is free, and that of the extra pad is not.
        let (key, _, message) = error(&[("1", "9")], &[]);
        assert_eq!(key, Footprint);
        assert!(message.contains("without a symbol pin: 1"), "{message}");
        assert_eq!(
            error(&[("1", "9")], &["9"]),
            (
                ExtraPads,
                Some(0),
                "pad \"9\" is a pin of the symbol".into()
            )
        );
        let (key, entry, message) = error(&[("1", "9")], &["1"]);
        assert_eq!((key, entry), (ExtraPads, Some(0)));
        assert!(message.contains("gives the pad \"9\""), "{message}");

        let mut opts = options("test:R", "");
        opts.footprint = FootprintOption::None;
        opts.pads = vec![("1".into(), "2".into())];
        assert_eq!(load_part(&opts, &mut resolver()).unwrap_err().key, Pads);
    }

    #[test]
    fn test_unit_pins_errors() {
        let error = |unit_pins: &[(&str, &str)]| {
            let mut opts = dual_amp_options();
            opts.unit_pins = unit_pins
                .iter()
                .map(|&(pin, role)| (pin.to_string(), role.to_string()))
                .collect();
            let e = load_part(&opts, &mut resolver()).unwrap_err();
            assert_eq!(e.key, OptionKey::UnitPins);
            (e.entry, e.error.message)
        };
        assert_eq!(
            error(&[("1", "out"), ("10", "x")]),
            (Some(1), "the symbol has no pin \"10\"".into())
        );
        // A renamed pin is keyed by its number, as in `pins`.
        assert_eq!(
            error(&[("out_a", "out")]),
            (Some(0), "the symbol has no pin \"out_a\"".into())
        );
        assert_eq!(
            error(&[("7", "out")]),
            (
                Some(0),
                "pin \"7\" of unit 2 takes its role from the pin at the same position in unit 1: \
                 name that pin instead"
                    .into()
            )
        );
        assert_eq!(
            error(&[("9", "pad")]),
            (
                Some(0),
                "pin \"9\" is common to all units, so it has no role: it keeps its pin ID".into()
            )
        );
        assert_eq!(
            error(&[("2", "")]),
            (Some(0), "empty role name for pin \"2\"".into())
        );
        assert_eq!(
            error(&[("2", "ep")]),
            (
                Some(0),
                "the role name \"ep\" is the pin ID of the common pin \"9\"".into()
            )
        );
        assert_eq!(
            error(&[("1", "x"), ("2", "x")]),
            (
                Some(1),
                "pin \"1\" and pin \"2\" of unit 1 have the same role \"x\"".into()
            )
        );
        // A role left to its pin ID counts too.
        assert_eq!(
            error(&[("2", "3")]),
            (
                Some(0),
                "pin \"3\" and pin \"2\" of unit 1 have the same role \"3\"".into()
            )
        );
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Param);
        opts.unit_pins = vec![("1".into(), "a".into())];
        let e = load_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(
            (e.key, e.error.message.as_str()),
            (
                OptionKey::UnitPins,
                "the symbol has a single unit, so its pins have no roles in units"
            )
        );
    }

    #[test]
    fn test_errors() {
        let error = |opts: PartOptions| {
            let e = load_part(&opts, &mut resolver()).unwrap_err();
            (e.key, e.error.message)
        };
        let (key, message) = error(options("test:DUAL_AMP", "test:SOIC-8-EP"));
        assert_eq!(key, OptionKey::Footprint);
        assert!(
            message.contains("pads without a symbol pin: 9"),
            "{message}"
        );
        let (key, message) = error(options("test:DUAL_AMP", "test:R_0603"));
        assert_eq!(key, OptionKey::Footprint);
        assert!(
            message.contains("no pads for the symbol pins 3, 4"),
            "{message}"
        );
        let (key, message) = error(options("test:GND", "test:R_0603"));
        assert_eq!(key, OptionKey::Symbol);
        assert!(message.contains("power symbols"), "{message}");
        let (key, message) = error(options("test:HIDDEN_PWR_NO_NAME", "test:R_0603"));
        assert_eq!(key, OptionKey::Symbol);
        assert_eq!(
            message,
            "hidden power input pin 2 has no name to connect it to a global net"
        );
        let (key, message) = error(options("test:HIDDEN_PWR_MARKUP", "test:R_0603"));
        assert_eq!(key, OptionKey::Symbol);
        assert!(message.contains("is not closed"), "{message}");
        let (key, message) = error(options("test:NOPE", "test:R_0603"));
        assert_eq!(key, OptionKey::Symbol);
        assert!(message.contains("\"NOPE\" not found"), "{message}");
        let (key, _) = error(options("test:R", "test:NOPE"));
        assert_eq!(key, OptionKey::Footprint);
        let mut opts = options("test:R", "test:R_0603");
        opts.common.pins = vec![("1".into(), "a".into()), ("2".into(), "a".into())];
        assert_eq!(error(opts).1, "pin ID \"a\" is used twice");
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Param);
        opts.common.pins = vec![("1".into(), "out".into()), ("2".into(), "OUT".into())];
        assert_eq!(
            error(opts).1,
            "pin IDs \"out\" and \"OUT\" differ only in case"
        );
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Param);
        opts.common.pins = vec![("1".into(), "Pins".into())];
        assert_eq!(
            error(opts),
            (
                OptionKey::Pins,
                "pin ID \"Pins\" would make the constant PINS, which the part already has".into()
            )
        );
        let mut opts = options("test:R", "test:R_0603");
        opts.common.value = Some(Value::Fixed("R".into()));
        let (key, message) = error(opts);
        assert_eq!(key, OptionKey::Spice);
        assert!(message.starts_with("cannot simulate test:R"), "{message}");
        let mut opts = options("test:R", "test:R_0603");
        opts.common.ref_prefix = Some("U1".into());
        assert_eq!(
            error(opts),
            (
                OptionKey::RefPrefix,
                "invalid reference prefix \"U1\": it is a letter, then letters, digits and `_`, \
                 not ending with a digit"
                    .into()
            )
        );
        let mut opts = options("test:LOGO", "test:HOLE");
        assert_eq!(
            error(opts.clone()),
            (
                OptionKey::RefPrefix,
                "the reference \"#SYM\" of the symbol gives no reference prefix; give one with \
                 `ref_prefix`, e.g. `ref_prefix: \"X\"`"
                    .into()
            )
        );
        opts.common.ref_prefix = Some("LOGO".into());
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(part.ref_prefix, "LOGO");
    }

    #[test]
    fn test_symbol_without_pins() {
        let part = load_part(&options("test:HOLE", "test:HOLE"), &mut resolver()).unwrap();
        assert_eq!(part.pins, []);
        assert_eq!(part.ref_prefix, "H");
        assert_eq!(part.spice, SpiceDef::Excluded);
        assert!(part.kicad.unwrap().exclude_from_bom);
        // The pads are checked as those of other symbols.
        let mut opts = options("test:HOLE", "test:HOLE_PAD");
        let error = load_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(error.key, OptionKey::Footprint);
        assert!(
            error.error.message.contains("without a symbol pin: 1"),
            "{}",
            error.error.message
        );
        opts.extra_pads = strings(&["1"]);
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(part.pins.len(), 1);
        assert_eq!(part.spice, SpiceDef::Excluded);
    }

    #[test]
    fn test_footprint_pads() {
        let load = |footprint: &str, pads: &[&str], extra: &[&str]| {
            let mut opts = options("test:R", footprint);
            opts.common.value = Some(Value::Param);
            opts.footprint_pads = Some(strings(pads));
            opts.extra_pads = strings(extra);
            load_part(&opts, &mut resolver())
        };
        let error = |footprint: &str, pads: &[&str], extra: &[&str]| {
            let e = load(footprint, pads, extra).unwrap_err();
            (e.key, e.entry, e.error.message)
        };
        use OptionKey::{ExtraPads, Footprint, FootprintPads};
        // Neither the footprint nor its library is there.
        let part = load("vendor:SECRET", &["2", "1", "3"], &["3"]).unwrap();
        assert_eq!(
            part.kicad.unwrap().footprint.unwrap().to_string(),
            "vendor:SECRET"
        );
        let (key, _, message) = error("vendor:SECRET", &["1"], &[]);
        assert_eq!(key, Footprint);
        assert!(
            message.contains("no pads for the symbol pins 2"),
            "{message}"
        );
        let (key, _, message) = error("vendor:SECRET", &["1", "2", "3"], &[]);
        assert_eq!(key, Footprint);
        assert!(message.contains("without a symbol pin: 3"), "{message}");
        let (key, _, message) = error("vendor:SECRET", &["1", "2"], &["3"]);
        assert_eq!(key, ExtraPads);
        assert!(message.contains("has no pad \"3\""), "{message}");
        let (key, entry, message) = error("vendor:SECRET", &["1", "2", "1"], &[]);
        assert_eq!((key, entry), (FootprintPads, Some(2)));
        assert_eq!(message, "pad \"1\" is listed twice");
        assert_eq!(error("vendor:SECRET", &["1", ""], &[]).1, Some(1));
        // A footprint that is there has to have these pads.
        assert!(load("test:R_0603", &["1", "2"], &[]).is_ok());
        let (key, _, message) = error("test:R_0603", &["1", "2", "3"], &["3"]);
        assert_eq!(key, FootprintPads);
        assert!(message.ends_with("not those listed: 1, 2"), "{message}");

        let mut opts = options("test:R", "");
        opts.footprint = FootprintOption::None;
        opts.footprint_pads = Some(strings(&["1"]));
        assert_eq!(
            load_part(&opts, &mut resolver()).unwrap_err().key,
            FootprintPads
        );
    }

    /// Hidden power input pins are connected to the global nets named after them, by the pad
    /// (each pad of a stacked pin notation) and with the renamed pin IDs.
    #[test]
    fn test_hidden_power_pins() {
        let mut opts = options("test:HIDDEN_PWR_GATE", "test:SOT-23-6");
        opts.common.pins = vec![("2".into(), "gnd".into())];
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(
            part.global_labels,
            [("gnd", "GND"), ("5", "VCC"), ("6", "VCC")]
                .map(|(id, net)| (id.to_string(), net.to_string()))
        );
        assert_eq!(part.internal_connections, vec![strings(&["5", "6"])]);
    }

    #[test]
    fn test_symbol_footprint_property_and_stacked_pins() {
        let mut opts = options("test:REG", "");
        opts.footprint = FootprintOption::FromSymbol;
        let part = load_part(&opts, &mut resolver()).unwrap();
        assert_eq!(
            part.kicad
                .as_ref()
                .unwrap()
                .footprint
                .as_ref()
                .unwrap()
                .to_string(),
            "test:SOT-223"
        );
        assert_eq!(part.internal_connections, vec![strings(&["2", "4"])]);
        assert_eq!(part.spice, SpiceDef::Excluded);
        assert!(part.kicad.unwrap().exclude_from_bom);
    }

    #[test]
    fn test_duplicate_pins() {
        let mut opts = options("test:DUP_AMP", "");
        opts.footprint = FootprintOption::None;
        let part = load_part(&opts, &mut resolver()).unwrap();
        // The first pin of pad 4 is SUB (left of V-), which keeps the pad number as its ID.
        let pins: Vec<_> = part
            .pins
            .iter()
            .map(|p| (p.id.as_str(), p.pad.as_str(), p.name.as_deref()))
            .collect();
        assert_eq!(
            pins,
            [
                ("1", "1", None),
                ("2", "2", Some("-")),
                ("3", "3", Some("+")),
                ("4", "4", Some("SUB")),
                ("4#2", "4", Some("V-")),
                ("5", "5", Some("V+")),
            ]
        );
        assert_eq!(part.internal_connections, vec![strings(&["4", "4#2"])]);
        // The model connects the first pin; the other is connected to it inside the part.
        let SpiceDef::Elements(Elements {
            elements,
            unused_pins,
            ..
        }) = &part.spice
        else {
            panic!("{:?}", part.spice)
        };
        assert_eq!(elements[0].nodes, strings(&["3", "2", "5", "4", "1"]));
        assert!(unused_pins.is_empty());

        // The pad number renames the first pin, and `4#2` the other.
        opts.common.pins = vec![("4#2".into(), "vee".into()), ("4".into(), "sub".into())];
        let part = load_part(&opts, &mut resolver()).unwrap();
        let ids: Vec<_> = part.pins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3", "sub", "vee", "5"]);
        assert_eq!(part.internal_connections, vec![strings(&["sub", "vee"])]);
        let SpiceDef::Elements(Elements { elements, .. }) = &part.spice else {
            panic!("{:?}", part.spice)
        };
        assert_eq!(elements[0].nodes, strings(&["3", "2", "5", "sub", "1"]));
    }

    #[test]
    fn test_stacked_pin_notation() {
        let mut opts = options("test:STACKED_AMP", "");
        opts.footprint = FootprintOption::FromSymbol;
        let part = load_part(&opts, &mut resolver()).unwrap();
        let ids: Vec<_> = part.pins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3", "5", "4", "6"]);
        assert_eq!(part.pins[5].name.as_deref(), Some("V-"));
        assert_eq!(part.internal_connections, vec![strings(&["4", "6"])]);
        // The model sees the stacked pin as one pin (Sim.Pins `[4,6]`), connected to pad 4.
        let SpiceDef::Elements(Elements {
            elements,
            unused_pins,
            ..
        }) = &part.spice
        else {
            panic!("{:?}", part.spice)
        };
        assert_eq!(elements[0].nodes, strings(&["3", "2", "5", "4", "1"]));
        assert_eq!(unused_pins, &strings(&["6"]));

        // Pads of the stacked pin are checked against the footprint.
        let error = load_part(
            &options("test:STACKED_AMP", "test:SOT-223"),
            &mut resolver(),
        )
        .unwrap_err();
        assert!(
            error
                .error
                .message
                .contains("no pads for the symbol pins 5, 6"),
            "{}",
            error.error
        );
    }

    fn vsup_binding() -> ModelBinding {
        let pins = [
            ("1", "CTR"),
            ("2", "CTS"),
            ("3", "GND"),
            ("4", "VDD"),
            ("5", "SENSE"),
            ("6", "RESET_B"),
        ];
        ModelBinding {
            library: "models/vsup01.lib".into(),
            name: "VSUP01".into(),
            pins: pins
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn test_value_text_variables() {
        let value = |opts: &PartOptions| load_part(opts, &mut resolver()).unwrap().value;
        let mut opts = options("test:SIM_AMP", "test:SOT-23-6");
        opts.fields = vec![("MPN".into(), "X1".into())];
        opts.common.value = Some(Value::Fixed(
            "${SIM.PARAMS} ${footprint} ${MPN} ${SIM.TYPE}${REFERENCE}".into(),
        ));
        assert_eq!(
            value(&opts),
            Value::Fixed("GAIN=100 test:SOT-23-6 X1 ${REFERENCE}".into())
        );
        // The `sim` block replaces the symbol's `Sim.*` fields.
        let mut opts = options("test:VSUP", "test:SOT-23-6");
        opts.sim = vec![vsup_binding()];
        opts.common.value = Some(Value::Fixed("${SIM.NAME}${SIM.PARAMS}".into()));
        assert_eq!(value(&opts), Value::Fixed("VSUP01".into()));
        let mut opts = options("test:SIM_AMP", "test:SOT-23-6");
        opts.common.value = Some(Value::Fixed("${SIM.PARAMS".into()));
        let error = load_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(error.key, OptionKey::Value);
    }

    #[test]
    fn test_sim_block() {
        let mut opts = options("test:VSUP", "test:SOT-23-6");
        opts.common.pins = vec![("6".into(), "reset_n".into())];
        opts.sim = vec![vsup_binding()];
        let mut r = resolver();
        let part = load_part(&opts, &mut r).unwrap();
        let SpiceDef::Elements(Elements {
            elements,
            unused_pins,
            ..
        }) = &part.spice
        else {
            panic!()
        };
        // In the order of the .subckt ports, with pin IDs.
        assert_eq!(
            elements[0].nodes,
            strings(&["1", "2", "3", "reset_n", "5", "4"])
        );
        assert_eq!(elements[0].dialect, crate::spice_lib::Dialect::Pspice);
        assert!(unused_pins.is_empty());
        let fields = &part.kicad.unwrap().fields;
        let lib = r.manifest_dir.join("models/vsup01.lib");
        assert_eq!(
            fields,
            &vec![
                ("Sim.Device".to_string(), "SUBCKT".to_string()),
                (
                    "Sim.Library".to_string(),
                    crate::spice_lib::spice_path(&lib)
                ),
                ("Sim.Name".to_string(), "VSUP01".to_string()),
                (
                    "Sim.Pins".to_string(),
                    "1=CTR 2=CTS 3=GND 6=RESET_B 5=SENSE 4=VDD".to_string()
                ),
            ]
        );

        // Errors point at the model's option; a pin left out is an error.
        let mut opts = options("test:VSUP", "test:SOT-23-6");
        let mut binding = vsup_binding();
        binding.pins.pop();
        binding.unused = strings(&["6"]);
        opts.sim = vec![binding];
        let e = load_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(
            e.key,
            OptionKey::Model {
                element: 0,
                field: BindingField::Pins
            }
        );
        assert!(
            e.error
                .message
                .starts_with("no pin is mapped to the ports RESET_B"),
            "{}",
            e.error
        );
        let mut opts = options("test:VSUP", "test:SOT-23-6");
        opts.sim = vec![vsup_binding()];
        opts.spice = SpiceOption::None;
        assert_eq!(
            load_part(&opts, &mut resolver()).unwrap_err().key,
            OptionKey::Spice
        );
    }

    #[test]
    fn test_spice_part() {
        let opts = SpicePartOptions {
            common: CommonOptions {
                pins: vec![("reset_b".into(), "reset_n".into())],
                ..Default::default()
            },
            model: ModelBinding {
                library: "models/vsup01.lib".into(),
                name: "vsup01".into(),
                params: vec![("VTH".into(), "0.6".into())],
                ..Default::default()
            },
            ports: None,
        };
        let part = load_spice_part(&opts, &mut resolver()).unwrap();
        assert!(part.kicad.is_none());
        assert_eq!(part.ref_prefix, "U");
        assert_eq!(part.value, Value::Fixed("VSUP01".into()));
        let ids: Vec<_> = part.pins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["CTR", "CTS", "GND", "reset_n", "SENSE", "VDD"]);
        let SpiceDef::Elements(Elements { elements, .. }) = &part.spice else {
            panic!()
        };
        assert_eq!(elements[0].nodes, ids);
        assert_eq!(elements[0].args, Args::Fixed("VSUP01 VTH=0.6".into()));

        let mut opts = opts;
        opts.common.pins = vec![("RESET".into(), "r".into())];
        let e = load_spice_part(&opts, &mut resolver()).unwrap_err();
        assert_eq!(
            (e.key, e.error.message.as_str()),
            (
                OptionKey::Pins,
                "the model VSUP01 has no port \"RESET\"; its ports are CTR CTS GND RESET_B SENSE VDD"
            )
        );
        opts.common.pins.clear();
        opts.model.name = "clamp".into();
        opts.model.library = "models/clamp.lib".into();
        opts.model.params.clear();
        let part = load_spice_part(&opts, &mut resolver()).unwrap();
        assert_eq!((part.ref_prefix.as_str(), part.pins.len()), ("D", 2));
    }

    /// `${MODELS}` is the directory of the models (`present`), or not set.
    fn env_resolver(present: bool, require: &'static str) -> Resolver {
        let models = resolver().manifest_dir.join("models");
        let models = models.to_string_lossy().into_owned();
        var_resolver(move |name| match name {
            "MODELS" if present => Some(models.clone()),
            binding::REQUIRE_MODELS_ENV => Some(require.to_string()),
            _ => None,
        })
    }

    /// [`resolver`] with the environment variables `env`.
    fn var_resolver(env: impl Fn(&str) -> Option<String> + 'static) -> Resolver {
        let mut resolver = Resolver::new(resolver().manifest_dir, env);
        resolver.symbol_dir = Some("symbols".into());
        resolver.footprint_dir = Some("footprints".into());
        resolver
    }

    fn deferred(path: &str) -> LibraryRef {
        LibraryRef::Deferred(DeferredLibrary::Path(path.into()))
    }

    fn deferred_vsup() -> PartOptions {
        let mut opts = options("test:VSUP", "test:SOT-23-6");
        opts.common.pins = vec![("6".into(), "reset_n".into())];
        let mut model = vsup_binding();
        // Neither in the order nor the case of the library.
        model.pins.reverse();
        model.pins[0].1 = "reset_b".into();
        model.name = "vsup01".into();
        model.library = deferred("${MODELS}/vsup01.lib");
        opts.sim = vec![model];
        opts
    }

    /// What is generated does not depend on whether a deferred library is there.
    #[test]
    fn test_deferred_sim_block() {
        let opts = deferred_vsup();
        let part = load_part(&opts, &mut env_resolver(false, "")).unwrap();
        let mut present = env_resolver(true, "");
        assert_eq!(load_part(&opts, &mut present).unwrap(), part);
        // Its changes are tracked.
        assert!(
            present
                .files
                .iter()
                .any(|file| file.ends_with("vsup01.lib"))
        );
        assert!(present.env_vars.contains(&"MODELS".to_string()));

        let SpiceDef::Elements(Elements { elements, .. }) = &part.spice else {
            panic!()
        };
        assert_eq!(
            elements[0].nodes,
            strings(&["reset_n", "5", "4", "3", "2", "1"])
        );
        let fields = part.kicad.unwrap().fields;
        let field = |name: &str| {
            let field = fields.iter().find(|(key, _)| key == name);
            field.unwrap().1.clone()
        };
        assert_eq!(field("Sim.Device"), "SUBCKT");
        assert_eq!(field("Sim.Library"), "${MODELS}/vsup01.lib");
        assert_eq!(field("Sim.Name"), "vsup01");
        assert_eq!(
            field("Sim.Pins"),
            "6=reset_b 5=SENSE 4=VDD 3=GND 2=CTS 1=CTR"
        );
    }

    #[test]
    fn test_deferred_errors() {
        let error = |opts: &PartOptions, present, require| {
            let e = load_part(opts, &mut env_resolver(present, require)).unwrap_err();
            let OptionKey::Model { field, .. } = e.key else {
                panic!("{e:?}");
            };
            (field, e.error.message)
        };
        let opts = deferred_vsup();
        // A missing library is an error only if it is asked for.
        let (field, message) = error(&opts, false, "1");
        assert_eq!(field, BindingField::Library);
        assert!(
            message.ends_with("environment variable MODELS in \"${MODELS}/vsup01.lib\" is not set"),
            "{message}"
        );
        assert!(load_part(&opts, &mut env_resolver(false, "0")).is_ok());
        assert!(load_part(&opts, &mut env_resolver(true, "1")).is_ok());

        let with = |change: &dyn Fn(&mut ModelBinding)| {
            let mut opts = deferred_vsup();
            change(&mut opts.sim[0]);
            opts
        };
        // What is known without the library is checked without it.
        let without = |change: &dyn Fn(&mut ModelBinding)| error(&with(change), false, "");
        let (field, message) = without(&|m| m.library = deferred("models/vsup01.lib"));
        assert_eq!(field, BindingField::Library);
        assert!(message.contains("is relative"), "{message}");
        let (field, _) = without(&|m| m.library = deferred("${MODELS/vsup01.lib"));
        assert_eq!(field, BindingField::Library);
        let (field, _) = without(&|m| m.name = "VSUP01 VTH=1".into());
        assert_eq!(field, BindingField::Name);
        let (_, message) = without(&|m| m.pins[0].1 = "ctr".into());
        assert!(message.contains("is mapped twice"), "{message}");
        let (_, message) = without(&|m| {
            m.pins.pop();
        });
        assert!(message.starts_with("pins not mapped to the model: 1"));
        let (field, _) = without(&|m| m.params = vec![("VTH".into(), "0 1".into())]);
        assert_eq!(field, BindingField::Params);
        let mut inline = deferred_vsup();
        inline.common.sim_model = ModelMode::Inline;
        let (field, message) = error(&inline, true, "");
        assert_eq!(field, BindingField::Library);
        assert!(message.starts_with("`sim_model: inline`"), "{message}");

        // The rest is checked when the library is there.
        let present = |change: &dyn Fn(&mut ModelBinding)| {
            let opts = with(change);
            assert!(load_part(&opts, &mut env_resolver(false, "")).is_ok());
            error(&opts, true, "")
        };
        let (_, message) = present(&|m| m.pins[0].1 = "RESET".into());
        assert!(message.contains("has no port \"RESET\""), "{message}");
        let (field, _) = present(&|m| m.name = "VSUP1".into());
        assert_eq!(field, BindingField::Name);
        let (field, _) = present(&|m| m.params = vec![("TD".into(), "1m".into())]);
        assert_eq!(field, BindingField::Params);
        let (field, message) = present(&|m| {
            m.dialect = crate::binding::DialectOption::Given(Dialect::Ngspice);
        });
        assert_eq!(field, BindingField::Dialect);
        assert!(message.contains("`dialect: pspice`"), "{message}");
    }

    const VSUP: (&str, &str) = (
        "vsup01.lib",
        "6e46b00ab136e57218b5d162bbc45afe81a8aad5e5d94fda3b545ab3fad3572e",
    );
    const VSUP_AUX: (&str, &str) = (
        "vsup01_aux.lib",
        "40b9f01918d34a5273aff056e754fc22edd0e13a20b317930aba9459d4dad201",
    );

    /// An external library is generated from its declaration, and checked if its files are there.
    #[test]
    fn test_external_library() {
        let dir = std::env::temp_dir().join(format!("cuprite_external_{}", std::process::id()));
        let load = |library: &ExternalLibrary, require: &'static str| {
            let mut opts = deferred_vsup();
            opts.sim[0].library = LibraryRef::Deferred(DeferredLibrary::External(library.clone()));
            let models = dir.to_string_lossy().into_owned();
            let mut resolver = var_resolver(move |name| match name {
                MODELS_DIR_ENV => Some(models.clone()),
                binding::REQUIRE_MODELS_ENV => Some(require.to_string()),
                _ => None,
            });
            load_part(&opts, &mut resolver).map_err(|e| {
                assert!(matches!(
                    e.key,
                    OptionKey::Model {
                        field: BindingField::Library,
                        ..
                    }
                ));
                e.error.message
            })
        };
        let library = ExternalLibrary::new([VSUP, VSUP_AUX])
            .with_entry("vsup01.lib")
            .with_url("https://example.com/vsup.zip")
            .with_page("https://example.com/vsup");
        let part = load(&library, "").unwrap();
        let fields = &part.kicad.as_ref().unwrap().fields;
        let path = format!("${{CUPRITE_WIRE_MODELS_DIR}}/{}/vsup01.lib", library.key());
        assert!(fields.contains(&("Sim.Library".to_string(), path)));
        let files = dir.join(library.key());
        assert!(load(&library, "1").unwrap_err().ends_with(&format!(
            "there is no vsup01.lib, vsup01_aux.lib in {}; get it from https://example.com/vsup.zip \
             (see https://example.com/vsup), and put it there (`cargo cuprite fetch` does both)",
            files.display()
        )));
        // A wrong declaration is an error without the files.
        assert!(load(&ExternalLibrary::new([VSUP]), "").is_err());

        let fixtures = resolver().manifest_dir.join("models");
        let put = |library: &ExternalLibrary, name: &str| {
            let dir = dir.join(library.key());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::copy(fixtures.join(name), dir.join(name)).unwrap();
        };
        put(&library, "vsup01.lib");
        put(&library, "vsup01_aux.lib");
        assert_eq!(load(&library, "1").unwrap(), part);

        // A file that is not the one declared is as good as none.
        std::fs::write(files.join("vsup01_aux.lib"), "* another version\n").unwrap();
        assert_eq!(load(&library, "").unwrap(), part);
        let message = load(&library, "1").unwrap_err();
        assert!(
            message.contains("vsup01_aux.lib has the SHA-256"),
            "{message}"
        );

        // An include that is not declared, with what to add.
        let alone = ExternalLibrary::new([VSUP]).with_page("https://example.com/vsup");
        assert!(load(&alone, "").is_ok());
        put(&alone, "vsup01.lib");
        put(&alone, "vsup01_aux.lib");
        let message = load(&alone, "").unwrap_err();
        assert!(
            message.ends_with(&format!(
                "add it to `files`: {:?} => {:?}",
                VSUP_AUX.0, VSUP_AUX.1
            )),
            "{message}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_deferred_spice_part() {
        let load = |opts: &SpicePartOptions, present| {
            load_spice_part(opts, &mut env_resolver(present, ""))
        };
        let mut opts = SpicePartOptions {
            common: CommonOptions {
                pins: vec![("reset_b".into(), "reset_n".into())],
                ..Default::default()
            },
            model: ModelBinding {
                library: deferred("${MODELS}/vsup01.lib"),
                name: "VSUP01".into(),
                ..Default::default()
            },
            ports: None,
        };
        // The ports are needed, and shown if the library is there.
        let message = |opts: &SpicePartOptions, present| {
            let e = load(opts, present).unwrap_err();
            (e.key, e.error.message)
        };
        assert!(message(&opts, false).1.contains("add `ports: [\"IN\""));
        let ports = "add `ports: [\"CTR\", \"CTS\", \"GND\", \"RESET_B\", \"SENSE\", \"VDD\"]`";
        assert!(message(&opts, true).1.ends_with(ports));

        // They are the pins, in the order given.
        opts.ports = Some(strings(&["VDD", "GND", "SENSE", "RESET_B", "CTR", "CTS"]));
        let part = load(&opts, false).unwrap();
        assert_eq!(load(&opts, true).unwrap(), part);
        let ids: Vec<_> = part.pins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["VDD", "GND", "SENSE", "reset_n", "CTR", "CTS"]);
        // Also for a library that is read, whose nodes are in its order.
        opts.model.library = "${MODELS}/vsup01.lib".into();
        let read = load(&opts, true).unwrap();
        assert_eq!(read.pins, part.pins);
        let SpiceDef::Elements(Elements { elements, .. }) = &read.spice else {
            panic!()
        };
        assert_eq!(
            elements[0].nodes,
            strings(&["CTR", "CTS", "GND", "reset_n", "SENSE", "VDD"])
        );
        opts.model.library = deferred("${MODELS}/vsup01.lib");

        opts.ports = Some(strings(&["VDD", "GND", "SENSE", "RESET_B", "CTR"]));
        let (key, text) = message(&opts, true);
        assert_eq!(key, OptionKey::Ports);
        assert!(text.contains("ports CTS of subcircuit VSUP01"), "{text}");
        opts.ports = Some(strings(&["VDD", "vdd"]));
        assert!(message(&opts, false).1.contains("given twice"));

        // A `.model` needs its device, which has the ports.
        opts.common.pins.clear();
        opts.model.library = deferred("${MODELS}/clamp.lib");
        opts.model.name = "clamp".into();
        opts.ports = None;
        assert!(message(&opts, true).1.ends_with("add `device: D`"));
        opts.ports = Some(strings(&["A", "K"]));
        assert!(message(&opts, true).1.ends_with("add `device: D`"));
        opts.ports = None;
        opts.model.device = Some("D");
        let part = load(&opts, false).unwrap();
        assert_eq!(load(&opts, true).unwrap(), part);
        assert_eq!((part.ref_prefix.as_str(), part.pins.len()), ("D", 2));
        opts.model.device = Some("NPN");
        let (key, text) = message(&opts, true);
        assert_eq!(
            key,
            OptionKey::Model {
                element: 0,
                field: BindingField::Device
            }
        );
        assert!(text.ends_with("use `device: D`, not NPN (`SpiceElement::with_model_device` in a hand-written part)"), "{text}");
        opts.model.device = Some("NMOS");
        assert!(message(&opts, false).1.contains("bulk terminal"));
    }
}
