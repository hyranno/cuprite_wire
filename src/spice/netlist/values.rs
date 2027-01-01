//! The places of the values in the elements of a [`SpiceNetlist`], and the netlist with another value.

use super::{
    SpiceLine, SpiceNetlist,
    models::{ModelKey, text_of_model},
    warnings::transient_waveform,
};
use crate::{
    error::{CircuitWarning, CircuitWarningKind, warn},
    spice::{
        ModelSource,
        analysis::PartRef,
        model::{copy_name, find_model, sets_param, with_word, written_model},
        spice_number,
        value::parse_spice_number,
        variation::{Adjustment, ChangeError, Parameter, Tolerance, Toleranced},
    },
};
use cuprite_wire_kicad_lib::{
    binding::library_subckt,
    resolve::Resolver,
    spice_lib::{ModelStatement, SpiceLib, instance_args},
};
use std::{collections::BTreeMap, fmt, ops::Range, path::PathBuf};

/// The message of the errors for `name`, which is no instance path of a simulated part, with the `candidates` of
/// [`SpiceNetlist::similar_parts`].
pub(crate) fn fmt_unknown_part(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    candidates: &[String],
) -> fmt::Result {
    write!(f, "no simulated part has the instance path {name:?}")?;
    if candidates.is_empty() {
        return write!(f, "; the netlist has no simulated part");
    }
    write!(f, "; it may be one of: {}", candidates.join(", "))
}

/// A value with a tolerance and where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TolerancedValue {
    pub(super) item: Toleranced,
    pub(super) places: Vec<ValuePlace>,
}

impl TolerancedValue {
    /// Checks that a tolerance with these `ends` can vary the value in every element.
    pub(super) fn check_ends(&self, ends: [Adjustment; 2]) -> Result<(), String> {
        self.places.iter().try_for_each(|p| p.check_ends(ends))
    }
}

/// Where a value is written: in the arguments of an element, or in its `.model`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ValuePlace {
    /// The index of the element in [`SpiceNetlist::elements`].
    element: usize,
    target: Target,
    /// The nominal value.
    nominal: f64,
    /// Whether it is the value of an `R`, `C` or `L` element, whose sign must stay.
    keeps_sign: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// A token of the arguments.
    Argument {
        /// The index of the token in the arguments split at whitespace; their number for a parameter
        /// to be added.
        token: usize,
        /// Written before the number in the token: `name=` for a parameter, empty for the value.
        prefix: String,
    },
    /// The parameter of this name of the `.model` that the arguments name.
    Model(String),
}

impl ValuePlace {
    /// The value changed by `adjustment`, or why it must not be: a factor has no effect on 0, and
    /// the value of a passive element must not become 0 or change its sign.
    pub(super) fn adjusted(&self, adjustment: Adjustment) -> Result<f64, String> {
        let nominal = self.nominal;
        if nominal == 0.0 && matches!(adjustment, Adjustment::Factor(_)) {
            return Err(
                "0, which stays 0 when multiplied by a factor, so the tolerance has no effect \
                 (give the range of the value with `Tolerance::absolute`)"
                    .to_string(),
            );
        }
        let value = adjustment.apply(nominal);
        let sign_changes = if nominal == 0.0 {
            value < 0.0
        } else {
            value == 0.0 || value.is_sign_negative() != nominal.is_sign_negative()
        };
        if self.keeps_sign && sign_changes {
            return Err(format!(
                "{} and would become {} with {adjustment}: the value of an R, C or L element \
                 must not reach 0 or change its sign",
                spice_number(nominal),
                spice_number(value),
            ));
        }
        Ok(value)
    }

    /// Checks that a tolerance with these `ends` can vary the value.
    fn check_ends(&self, ends: [Adjustment; 2]) -> Result<(), String> {
        for end in ends {
            self.adjusted(end)?;
        }
        Ok(())
    }

    /// Writes `value` at this place of `netlist`. Only this element gets it: in a `.model`, which other
    /// elements may name too, it is written into a copy.
    pub(super) fn write(&self, value: f64, netlist: &mut SpiceNetlist) {
        let line = &mut netlist.elements[self.element];
        match &self.target {
            Target::Argument { token, prefix } => {
                let text = format!("{prefix}{}", spice_number(value));
                let mut tokens: Vec<&str> = line.args.split_whitespace().collect();
                match tokens.get_mut(*token) {
                    Some(token) => *token = &text,
                    None => tokens.push(&text),
                }
                line.args = tokens.join(" ");
            }
            Target::Model(parameter) => {
                let (word, model) = (line.model(&netlist.models))
                    .expect("the place was found in the model, and its copies stay in the deck");
                let model = model.with_param(parameter, &spice_number(value));
                netlist.name_model(self.element, word, &model);
            }
        }
    }
}

// The nominal value is a finite number read from the arguments.
impl Eq for ValuePlace {}

/// Why an element has no value to vary or to change.
enum NoPlace {
    /// The parameter gives the value that ngspice uses, not the first argument.
    ValueParameter(String),
    /// An element of this device has no value.
    Device(char),
    /// The element of this device lacks its value.
    Missing(char),
    /// Neither the arguments nor the `.model` set the parameter.
    NoParameter(char, String),
    /// The text is not a number.
    NotANumber(Parameter, String),
    /// The parameter keeps the default of the subcircuit, which is not known.
    UnknownDefault,
}

/// What [`SpiceNetlist::change`] sets a value to.
enum NewValue<'a> {
    Number(f64),
    /// A function of the value that it has.
    Of(&'a dyn Fn(f64) -> f64),
}

impl NoPlace {
    /// The message for a tolerance on the value.
    fn for_tolerance(self) -> String {
        match self {
            NoPlace::ValueParameter(name) => format!(
                "the parameter {name:?} gives the value that ngspice uses, so a tolerance on \
                 the first value has no effect (use `with_param_tolerance({name:?}, ...)`)"
            ),
            NoPlace::Device(device) => format!(
                "a tolerance on the value needs an R, C, L, V or I element, not {device} \
                 (give the tolerance of a named parameter)"
            ),
            NoPlace::Missing(device) => format!("the {device} element has no value"),
            NoPlace::NoParameter(device, name) => format!(
                "the element has no parameter {name:?} to vary (set it with \
                 `PartExt::with_spice_params`{})",
                or_in_model(device)
            ),
            NoPlace::NotANumber(parameter, text) => {
                format!("the {parameter} {text:?} is not a number, so it cannot be varied")
            }
            NoPlace::UnknownDefault => "its default is not known".to_string(),
        }
    }

    /// The message for a change of the value.
    fn for_change(self) -> String {
        match self {
            NoPlace::ValueParameter(name) => format!(
                "the parameter {name:?} gives the value that ngspice uses, so changing the first \
                 value has no effect (change `Parameter::Named({name:?}.into())`)"
            ),
            NoPlace::Device(device) => format!(
                "only an R, C, L, V or I element has a value, not {device} (change a named parameter)"
            ),
            NoPlace::Missing(device) => format!("the {device} element has no value"),
            NoPlace::NoParameter(device, name) => format!(
                "its element sets no `{name}=...`, and no such parameter of its model is \
                 known (set it with `PartExt::with_spice_params` if there is one{})",
                or_in_model(device)
            ),
            NoPlace::NotANumber(_, text) => {
                format!("{text:?} is not a number, so it cannot be changed")
            }
            NoPlace::UnknownDefault => {
                "it keeps the default of its subcircuit, which is not known (set it with \
                 `PartExt::with_spice_params`, or to a number with `SpiceNetlist::with_changed`)"
                    .to_string()
            }
        }
    }
}

/// The other way to set a parameter, for a message about an element of `device`, whose parameters are
/// mostly those of a `.model`.
fn or_in_model(device: char) -> &'static str {
    match device {
        'D' | 'Q' | 'M' | 'J' | 'Z' | 'S' | 'W' => {
            ", or in its `.model`, also of a library, with `with_model_params`"
        }
        _ => "",
    }
}

/// Finds `parameter` in the arguments `args` of the element `element` of `device`, or in its `model`, and
/// checks that `tolerance` can vary it.
pub(super) fn find_value(
    element: usize,
    device: char,
    args: &str,
    model: Option<&ModelStatement>,
    parameter: &Parameter,
    tolerance: &Tolerance,
) -> Result<ValuePlace, String> {
    let place = locate(element, device, args, model, parameter).map_err(NoPlace::for_tolerance)?;
    place
        .check_ends([tolerance.low(), tolerance.high()])
        .map_err(|reason| format!("the {parameter} is {reason}"))?;
    Ok(place)
}

/// Finds `parameter` in the arguments `args` of the element `element` of `device`, or else in its
/// `model`.
fn locate(
    element: usize,
    device: char,
    args: &str,
    model: Option<&ModelStatement>,
    parameter: &Parameter,
) -> Result<ValuePlace, NoPlace> {
    let number = |text: &str| {
        parse_spice_number(text)
            .filter(|nominal| nominal.is_finite())
            .ok_or_else(|| NoPlace::NotANumber(parameter.clone(), text.to_string()))
    };
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let (token, prefix, text) = match parameter {
        Parameter::Value => {
            if let Some(name) = value_parameter(device, &tokens) {
                return Err(NoPlace::ValueParameter(name.to_string()));
            }
            let token = match device {
                'R' | 'C' | 'L' => 0,
                'V' | 'I' if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("dc")) => 1,
                'V' | 'I' => 0,
                _ => return Err(NoPlace::Device(device)),
            };
            let text = tokens.get(token).ok_or(NoPlace::Missing(device))?;
            (token, String::new(), *text)
        }
        Parameter::Named(name) => {
            // ngspice uses the last of several.
            let argument = tokens.iter().enumerate().rev().find_map(|(i, t)| {
                let (key, value) = t.split_once('=')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| (i, format!("{key}="), value))
            });
            match argument {
                Some(argument) => argument,
                None => {
                    let text = model
                        .filter(|_| !sets_param(args, name))
                        .and_then(|model| model.param(name))
                        .ok_or_else(|| NoPlace::NoParameter(device, name.clone()))?;
                    return Ok(ValuePlace {
                        element,
                        target: Target::Model(name.clone()),
                        nominal: number(text)?,
                        keeps_sign: false,
                    });
                }
            }
        }
    };
    let nominal = number(text)?;
    let gives_value = match parameter {
        Parameter::Value => true,
        Parameter::Named(name) => {
            value_parameter(device, &tokens).is_some_and(|n| n.eq_ignore_ascii_case(name))
        }
    };
    Ok(ValuePlace {
        element,
        target: Target::Argument { token, prefix },
        nominal,
        keeps_sign: gives_value && matches!(device, 'R' | 'C' | 'L'),
    })
}

/// The name of the parameter in the arguments `tokens` of an element of `device` (`r=2k` or
/// `r 2k` in `R1 a b 1k r=2k`) that gives its value in place of the first one, if any: ngspice
/// prefers it.
pub(super) fn value_parameter<'a>(device: char, tokens: &[&'a str]) -> Option<&'a str> {
    let (names, start): (&[&str], usize) = match device {
        'R' => (&["r", "resistance"], 0),
        'C' => (&["c", "capacitance"], 0),
        'L' => (&["l", "inductance"], 0),
        // `DC 5 dc=6` is 6, but `5 dc=6` is 5.
        'V' | 'I' if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("dc")) => (&["dc"], 2),
        _ => return None,
    };
    tokens
        .iter()
        .enumerate()
        .skip(start)
        .find_map(|(i, token)| {
            let (name, assigned) = match token.split_once('=') {
                Some((name, _)) => (name, true),
                // `r 2k` and `r = 2k` too, but not a model of this name: `1k r` or `1k r tc1=0.1`.
                None => {
                    let next = tokens.get(i + 1);
                    let value = next.is_some_and(|t| t.starts_with('=') || !t.contains('='));
                    (*token, value)
                }
            };
            (assigned && names.iter().any(|n| name.eq_ignore_ascii_case(n))).then_some(name)
        })
}

impl SpiceLine {
    /// The device letter.
    fn device(&self) -> char {
        self.name.chars().next().unwrap_or_default()
    }

    /// The `.model` that it names, if it is one of `models`, and the index of its name in the arguments.
    fn model(&self, models: &BTreeMap<ModelKey, String>) -> Option<(usize, ModelStatement)> {
        written_model(self.device(), &self.args, |name| {
            text_of_model(models, name)
        })
    }

    /// Where to write `parameter` of this element, which has the index `index`: its place in the
    /// arguments, in its `model`, or after the arguments for a parameter of the subcircuit that keeps its
    /// default, whose nominal value is then `None`.
    fn place_to_change(
        &self,
        index: usize,
        model: Option<&ModelStatement>,
        parameter: &Parameter,
    ) -> Result<(ValuePlace, Option<f64>), NoPlace> {
        let missing = match locate(index, self.device(), &self.args, model, parameter) {
            Err(NoPlace::NoParameter(_, name)) => name,
            found => {
                return found.map(|place| {
                    let nominal = place.nominal;
                    (place, Some(nominal))
                });
            }
        };
        let known =
            (self.known_params.iter().flatten()).find(|known| known.eq_ignore_ascii_case(&missing));
        // Set in a form that `locate` does not read (`a = 1`, `PARAMS:a=1`).
        let is_set = sets_param(&self.args, &missing);
        match known {
            Some(name) if !is_set => {
                let place = ValuePlace {
                    element: index,
                    target: Target::Argument {
                        token: self.args.split_whitespace().count(),
                        prefix: format!("{name}="),
                    },
                    // Only the new value is used.
                    nominal: 0.0,
                    keeps_sign: false,
                };
                Ok((place, None))
            }
            _ => Err(NoPlace::NoParameter(self.device(), missing)),
        }
    }

    /// The default of the parameter `name` of the subcircuit that it names, defined in `models` or in one of its
    /// libraries.
    fn default_of_param(
        &self,
        models: &BTreeMap<ModelKey, String>,
        name: &str,
    ) -> Result<f64, NoPlace> {
        let read = || {
            let (subcircuit, _) = instance_args(&self.args)?;
            if let Some(text) = models.get(&(subcircuit.to_ascii_lowercase(), false)) {
                let lib = SpiceLib::parse(text).ok()?;
                return lib.find_subckt(&subcircuit, None)?.default_of_param(name);
            }
            let mut resolver = Resolver::new(PathBuf::new(), |name| std::env::var(name).ok());
            let definition = self.libraries.iter().find_map(|library| match library {
                ModelSource::Include { path, .. } => {
                    library_subckt(path, &subcircuit, &mut resolver).ok()
                }
                ModelSource::Inline { .. } => None,
            })?;
            definition.default_of_param(name)
        };
        let text = read().ok_or(NoPlace::UnknownDefault)?;
        parse_spice_number(&text)
            .filter(|default| default.is_finite())
            .ok_or_else(|| NoPlace::NotANumber(Parameter::Named(name.to_string()), text))
    }

    /// The parameters that may be in the arguments of this element or in its `model`, whether they can be
    /// changed or not.
    fn parameters(&self, model: Option<&ModelStatement>) -> Vec<Parameter> {
        let set = (self.args.split_whitespace())
            .filter_map(|token| token.split_once('='))
            .map(|(name, _)| name);
        let known = self.known_params.iter().flatten().map(String::as_str);
        let in_model = (model.into_iter()).flat_map(|model| model.params().map(|(name, _)| name));
        let named = set.chain(known).chain(in_model);
        std::iter::once(Parameter::Value)
            .chain(named.map(|name| Parameter::Named(name.to_string())))
            .collect()
    }
}

impl SpiceNetlist {
    /// The netlist with `parameter` of `part` set to `value`, in its unit, for a "what if": the same
    /// circuit with 56 kΩ in place of 2.2 kΩ. The value needs no tolerance; one it has stays, and
    /// applies to the new value.
    ///
    /// `part` is an instantiated part (`&r`) or, for one inside a subcircuit, its instance path
    /// ([`PartRef`]). The value is found as for a tolerance
    /// ([`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance)): every element of the
    /// part gets it. A parameter of a subcircuit that keeps its default is added to the element. One of a
    /// `.model` is changed in a copy of it, also if the model is in a library, which is then read.
    /// [`SpiceNetlist::with_changed_by`] sets a value relative to the one it has.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::CircuitBuilder,
    ///     naming::NetLabel,
    ///     spice::variation::Parameter,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let r = c.instantiate_part(Resistor0603::new("2.2k"));
    /// c.label(r.p1, NetLabel::global("IN"));
    /// c.label(r.p2, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist()?.to_spice()?;
    ///
    /// let changed = netlist.with_changed(&r, Parameter::Value, 56e3)?;
    /// assert!(changed.to_string().contains("R1 IN 0 56000\n"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// Only the simulation changes: the ratings of the part stay, and so does its value in the circuit.
    /// A source with a waveform gets another DC value, which a transient analysis does not use: a
    /// warning in [`SpiceNetlist::warnings`]
    /// ([`CircuitWarningKind::ChangeNotInTransient`]).
    ///
    /// # Errors
    /// - If there is no such part, or it is not simulated.
    /// - If an element of the part has no such value or parameter, it is not a number, or the library of
    ///   its `.model` cannot be read.
    /// - If `value` is not finite, or not positive for an `R`, `C` or `L` element.
    /// - If the tolerance of the value does not fit the new one (an absolute one that would reach 0
    ///   at an `R`, `C` or `L` element, one in percent of 0).
    pub fn with_changed(
        &self,
        part: impl PartRef,
        parameter: Parameter,
        value: f64,
    ) -> Result<SpiceNetlist, ChangeError> {
        self.change(part, parameter, NewValue::Number(value))
    }

    /// The netlist with `parameter` of `part` set to what `change` gives for the value it has: a difference
    /// (`|vto| vto + 1.0`) or a ratio (`|r| 1.1 * r`). As [`SpiceNetlist::with_changed`] otherwise. The test
    /// needs no copy of the value of a library, which would stay as it is when the library changes.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::CircuitBuilder,
    ///     naming::NetLabel,
    ///     spice::variation::Parameter,
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let r = c.instantiate_part(Resistor0603::new("2k"));
    /// c.label(r.p1, NetLabel::global("IN"));
    /// c.label(r.p2, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist()?.to_spice()?;
    ///
    /// let changed = netlist.with_changed_by(&r, Parameter::Value, |r| 1.5 * r)?;
    /// assert!(changed.to_string().contains("R1 IN 0 3000\n"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// Each element of the part gets the new value of its own one. A parameter of a subcircuit that is not set
    /// starts from its default in the `.subckt`.
    ///
    /// # Errors
    /// Those of [`SpiceNetlist::with_changed`], for the value `change` gives, and if the default of a
    /// parameter of a subcircuit is not known or not a number.
    pub fn with_changed_by(
        &self,
        part: impl PartRef,
        parameter: Parameter,
        change: impl Fn(f64) -> f64,
    ) -> Result<SpiceNetlist, ChangeError> {
        self.change(part, parameter, NewValue::Of(&change))
    }

    /// [`SpiceNetlist::with_changed`] and [`SpiceNetlist::with_changed_by`].
    fn change(
        &self,
        part: impl PartRef,
        parameter: Parameter,
        new: NewValue<'_>,
    ) -> Result<SpiceNetlist, ChangeError> {
        let name = self.part_name(&part).map_err(ChangeError::Part)?;
        let Some(part) = self.parts.iter().find(|part| part.instance == name) else {
            return Err(self.unknown_part(name));
        };
        let elements = part.elements.clone();
        let invalid = |value, reason| ChangeError::InvalidValue {
            instance: part.instance.clone(),
            parameter: parameter.clone(),
            value,
            reason,
        };
        let mut netlist = self.clone();
        let places = (netlist.copy_library_models(elements.clone(), &parameter))
            .and_then(|()| {
                (elements.clone())
                    .map(|index| netlist.changed_place(index, &parameter, &new))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(NoPlace::for_change)
            })
            .map_err(|reason| ChangeError::NoValue {
                instance: part.instance.clone(),
                parameter: parameter.clone(),
                reason,
                candidates: netlist.changeable(elements.clone()),
            })?;
        for place in &places {
            let value = place.nominal;
            if !value.is_finite() {
                return Err(invalid(value, "it must be finite".to_string()));
            }
            if value <= 0.0 && place.keeps_sign {
                let reason = "the value of an R, C or L element must be positive";
                return Err(invalid(value, reason.to_string()));
            }
        }
        for place in &places {
            place.write(place.nominal, &mut netlist);
        }
        let toleranced = netlist.tolerances.iter_mut().find(|toleranced| {
            let item = &toleranced.item;
            item.instance == part.instance && item.parameter.matches(&parameter)
        });
        if let Some(toleranced) = toleranced {
            let tolerance = toleranced.item.tolerance;
            let ends = self.ends_of(&toleranced.item);
            for place in &places {
                place.check_ends(ends).map_err(|reason| {
                    let reason = format!("with its tolerance of {tolerance}, it is {reason}");
                    invalid(place.nominal, reason)
                })?;
            }
            toleranced.places = places;
        }
        if parameter == Parameter::Value {
            let waveform = (self.elements[elements].iter())
                .find_map(|line| transient_waveform(line.name.chars().next()?, &line.args));
            if let Some(waveform) = waveform {
                let warning = CircuitWarning::new(
                    CircuitWarningKind::ChangeNotInTransient {
                        ref_name: part.ref_name.clone(),
                        waveform,
                    },
                    part.trace.clone(),
                );
                if !netlist.warnings.contains(&warning) {
                    warn(&warning);
                    netlist.warnings.push(warning);
                }
            }
        }
        Ok(netlist)
    }

    /// Where to write `parameter` of the element at `index`, with the `new` value as the nominal one.
    fn changed_place(
        &self,
        index: usize,
        parameter: &Parameter,
        new: &NewValue<'_>,
    ) -> Result<ValuePlace, NoPlace> {
        let line = &self.elements[index];
        let model = line.model(&self.models).map(|(_, model)| model);
        let (place, nominal) = line.place_to_change(index, model.as_ref(), parameter)?;
        let nominal = match (new, nominal, parameter) {
            (NewValue::Number(value), ..) => *value,
            (NewValue::Of(change), Some(nominal), _) => change(nominal),
            (NewValue::Of(change), None, Parameter::Named(name)) => {
                change(line.default_of_param(&self.models, name)?)
            }
            (NewValue::Of(_), None, Parameter::Value) => return Err(NoPlace::UnknownDefault),
        };
        Ok(ValuePlace { nominal, ..place })
    }

    /// Writes copies of the `.model`s of the `elements` that are in libraries into the deck, for those whose
    /// arguments do not have `parameter`. The error is why one cannot be read.
    fn copy_library_models(
        &mut self,
        elements: Range<usize>,
        parameter: &Parameter,
    ) -> Result<(), String> {
        for index in elements {
            let line = &self.elements[index];
            if line.libraries.is_empty()
                || line.model(&self.models).is_some()
                || line.place_to_change(index, None, parameter).is_ok()
            {
                continue;
            }
            let found = match find_model(line.device(), &line.args, &line.libraries) {
                Ok(Some(found)) => found,
                Ok(None) => continue,
                Err(reason) => return Err(format!("its `.model` cannot be read: {reason}")),
            };
            self.dialects
                .insert((found.dialect_of_copy(&found.statement), true));
            self.name_model(index, found.word, &found.statement);
        }
        Ok(())
    }

    /// Writes `model` into the deck, a changed copy of the one named by the word `word` of the arguments of the
    /// element at `index`, which then names the copy.
    fn name_model(&mut self, index: usize, word: usize, model: &ModelStatement) {
        let line = &mut self.elements[index];
        let original = (line.original_model.take()).unwrap_or_else(|| {
            let name = line.args.split_whitespace().nth(word);
            name.expect("the word names the model").to_string()
        });
        // Another name if a different model has it, as it is only a hash.
        let (name, text) = (0..=u8::MAX)
            .map(|attempt| {
                let name = copy_name(&original, model, attempt);
                let text = model.with_name(&name).text().to_string();
                (name, text)
            })
            .find(|(name, text)| {
                let used = text_of_model(&self.models, name);
                used.is_none_or(|used| used == text)
            })
            .expect("one of the names is free");
        self.models.insert((name.to_ascii_lowercase(), true), text);
        line.args = with_word(&line.args, word, &name);
        line.original_model = Some(original);
    }

    /// The error for `name`, which is no instance path of a simulated part, with those it may be meant
    /// for: with the same last name or this reference, or else all.
    fn unknown_part(&self, name: &str) -> ChangeError {
        ChangeError::UnknownPart {
            name: name.to_string(),
            candidates: self.similar_parts(name),
        }
    }

    /// The instance paths `name` may be meant for: those of the simulated parts with the same last name or with
    /// this reference, or of all if there are none.
    pub(super) fn similar_parts(&self, name: &str) -> Vec<String> {
        let last = |path: &str| path.rsplit('/').next().map(str::to_ascii_lowercase);
        let paths = |similar: bool| -> Vec<String> {
            (self.parts.iter())
                .filter(|part| {
                    !similar
                        || last(&part.instance) == last(name)
                        || part.ref_name.eq_ignore_ascii_case(name)
                })
                .map(|part| part.instance.clone())
                .collect()
        };
        let similar = paths(true);
        if similar.is_empty() {
            paths(false)
        } else {
            similar
        }
    }

    /// The values that can be changed in all the elements at `elements`, those of one part.
    fn changeable(&self, elements: Range<usize>) -> Vec<Parameter> {
        let mut changeable: Vec<Parameter> = Vec::new();
        let lines: Vec<(usize, &SpiceLine, Option<ModelStatement>)> = elements
            .map(|index| {
                let line = &self.elements[index];
                (
                    index,
                    line,
                    line.model(&self.models).map(|(_, model)| model),
                )
            })
            .collect();
        let first = lines.first().into_iter();
        for parameter in first.flat_map(|(_, line, model)| line.parameters(model.as_ref())) {
            let in_all = lines.iter().all(|(index, line, model)| {
                (line.place_to_change(*index, model.as_ref(), &parameter)).is_ok()
            });
            if in_all && !changeable.iter().any(|known| known.matches(&parameter)) {
                changeable.push(parameter);
            }
        }
        changeable
    }
}
