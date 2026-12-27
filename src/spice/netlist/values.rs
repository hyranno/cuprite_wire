//! The places of the values in the elements of a [`SpiceNetlist`], and the netlist with another value.

use super::{SpiceLine, SpiceNetlist, warnings::transient_waveform};
use crate::{
    error::{CircuitWarning, CircuitWarningKind, warn},
    spice::{
        analysis::PartRef,
        spice_number,
        value::parse_spice_number,
        variation::{Adjustment, ChangeError, Parameter, Tolerance, Toleranced},
    },
};
use cuprite_wire_kicad_lib::spice_lib::instance_args;

/// A value with a tolerance and where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TolerancedValue {
    pub(super) item: Toleranced,
    pub(super) places: Vec<ValuePlace>,
}

/// Where a value is written in the arguments of an element.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ValuePlace {
    /// The index of the element in [`SpiceNetlist::elements`].
    element: usize,
    /// The index of the token in the arguments split at whitespace; their number for a parameter
    /// to be added.
    token: usize,
    /// Written before the number in the token: `name=` for a parameter, empty for the value.
    prefix: String,
    /// The nominal value.
    nominal: f64,
    /// Whether it is the value of an `R`, `C` or `L` element, whose sign must stay.
    keeps_sign: bool,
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

    /// Checks that `tolerance` can vary the value.
    fn check_tolerance(&self, tolerance: &Tolerance) -> Result<(), String> {
        for end in [tolerance.low(), tolerance.high()] {
            self.adjusted(end)?;
        }
        Ok(())
    }

    /// Writes `value` at this place of `elements`.
    pub(super) fn write(&self, value: f64, elements: &mut [SpiceLine]) {
        let args = &mut elements[self.element].args;
        let text = format!("{}{}", self.prefix, spice_number(value));
        let mut tokens: Vec<&str> = args.split_whitespace().collect();
        match tokens.get_mut(self.token) {
            Some(token) => *token = &text,
            None => tokens.push(&text),
        }
        *args = tokens.join(" ");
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
    /// The arguments do not set the parameter.
    NoParameter(String),
    /// The text is not a number.
    NotANumber(Parameter, String),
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
            NoPlace::NoParameter(name) => format!(
                "the element has no parameter {name:?} to vary (set it with \
                 `PartExt::with_spice_params`)"
            ),
            NoPlace::NotANumber(parameter, text) => {
                format!("the {parameter} {text:?} is not a number, so it cannot be varied")
            }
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
            NoPlace::NoParameter(name) => format!(
                "its element sets no `{name}=...`, and no such parameter of its model is \
                 known (set it with `PartExt::with_spice_params` if there is one)"
            ),
            NoPlace::NotANumber(_, text) => {
                format!("{text:?} is not a number, so it cannot be changed")
            }
        }
    }
}

/// Finds `parameter` in the arguments `args` of the element `element` of `device`, and checks that
/// `tolerance` can vary it.
pub(super) fn find_value(
    element: usize,
    device: char,
    args: &str,
    parameter: &Parameter,
    tolerance: &Tolerance,
) -> Result<ValuePlace, String> {
    let place = locate(element, device, args, parameter).map_err(NoPlace::for_tolerance)?;
    place
        .check_tolerance(tolerance)
        .map_err(|reason| format!("the {parameter} is {reason}"))?;
    Ok(place)
}

/// Finds `parameter` in the arguments `args` of the element `element` of `device`.
fn locate(
    element: usize,
    device: char,
    args: &str,
    parameter: &Parameter,
) -> Result<ValuePlace, NoPlace> {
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
        Parameter::Named(name) => tokens
            .iter()
            .enumerate()
            .find_map(|(i, t)| {
                let (key, value) = t.split_once('=')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| (i, format!("{key}="), value))
            })
            .ok_or_else(|| NoPlace::NoParameter(name.clone()))?,
    };
    let nominal = parse_spice_number(text)
        .filter(|nominal| nominal.is_finite())
        .ok_or_else(|| NoPlace::NotANumber(parameter.clone(), text.to_string()))?;
    let gives_value = match parameter {
        Parameter::Value => true,
        Parameter::Named(name) => {
            value_parameter(device, &tokens).is_some_and(|n| n.eq_ignore_ascii_case(name))
        }
    };
    Ok(ValuePlace {
        element,
        token,
        prefix,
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
    /// Where to write `parameter` of this element, which has the index `index`: its place in the
    /// arguments, or after them for a parameter of the subcircuit that keeps its default.
    fn place_to_change(&self, index: usize, parameter: &Parameter) -> Result<ValuePlace, NoPlace> {
        let device = self.name.chars().next().unwrap_or_default();
        let missing = match locate(index, device, &self.args, parameter) {
            Err(NoPlace::NoParameter(name)) => name,
            found => return found,
        };
        let known =
            (self.known_params.iter().flatten()).find(|known| known.eq_ignore_ascii_case(&missing));
        // Set in a form that `locate` does not read (`a = 1`, `PARAMS:a=1`).
        let is_set = instance_args(&self.args)
            .is_some_and(|(_, set)| set.iter().any(|name| name.eq_ignore_ascii_case(&missing)));
        match known {
            Some(name) if !is_set => Ok(ValuePlace {
                element: index,
                token: self.args.split_whitespace().count(),
                prefix: format!("{name}="),
                // Only the new value is used.
                nominal: 0.0,
                keeps_sign: false,
            }),
            _ => Err(NoPlace::NoParameter(missing)),
        }
    }

    /// The parameters that may be in the arguments of this element, whether they can be changed or not.
    fn parameters(&self) -> impl Iterator<Item = Parameter> {
        let set = (self.args.split_whitespace())
            .filter_map(|token| token.split_once('='))
            .map(|(name, _)| name);
        let known = self.known_params.iter().flatten().map(String::as_str);
        std::iter::once(Parameter::Value).chain(
            set.chain(known)
                .map(|name| Parameter::Named(name.to_string())),
        )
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
    /// part gets it. A parameter of a subcircuit that keeps its default is added to the element.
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
    /// - If an element of the part has no such value or parameter, or it is not a number.
    /// - If `value` is not finite, or not positive for an `R`, `C` or `L` element.
    /// - If the tolerance of the value does not fit the new one (an absolute one that would reach 0
    ///   at an `R`, `C` or `L` element, one in percent of 0).
    pub fn with_changed(
        &self,
        part: impl PartRef,
        parameter: Parameter,
        value: f64,
    ) -> Result<SpiceNetlist, ChangeError> {
        let name = self.part_name(&part).map_err(ChangeError::Part)?;
        let Some(part) = self.parts.iter().find(|part| part.instance == name) else {
            return Err(self.unknown_part(name));
        };
        let elements = part.elements.clone();
        let invalid = |reason| ChangeError::InvalidValue {
            instance: part.instance.clone(),
            parameter: parameter.clone(),
            value,
            reason,
        };
        let mut places = Vec::new();
        for index in elements.clone() {
            match self.elements[index].place_to_change(index, &parameter) {
                Ok(place) => places.push(ValuePlace {
                    nominal: value,
                    ..place
                }),
                Err(reason) => {
                    return Err(ChangeError::NoValue {
                        instance: part.instance.clone(),
                        parameter,
                        reason: reason.for_change(),
                        candidates: self.changeable(elements),
                    });
                }
            }
        }
        if !value.is_finite() {
            return Err(invalid("it must be finite".to_string()));
        }
        if value <= 0.0 && places.iter().any(|place| place.keeps_sign) {
            return Err(invalid(
                "the value of an R, C or L element must be positive".to_string(),
            ));
        }

        let mut netlist = self.clone();
        for place in &places {
            place.write(value, &mut netlist.elements);
        }
        let toleranced = netlist.tolerances.iter_mut().find(|toleranced| {
            let item = &toleranced.item;
            item.instance == part.instance && item.parameter.matches(&parameter)
        });
        if let Some(toleranced) = toleranced {
            let tolerance = toleranced.item.tolerance;
            for place in &places {
                place.check_tolerance(&tolerance).map_err(|reason| {
                    invalid(format!("with its tolerance of {tolerance}, it is {reason}"))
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

    /// The error for `name`, which is no instance path of a simulated part, with those it may be meant
    /// for: with the same last name or this reference, or else all.
    fn unknown_part(&self, name: &str) -> ChangeError {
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
        ChangeError::UnknownPart {
            name: name.to_string(),
            candidates: if similar.is_empty() {
                paths(false)
            } else {
                similar
            },
        }
    }

    /// The values that can be changed in all the elements at `elements`, those of one part.
    fn changeable(&self, elements: std::ops::Range<usize>) -> Vec<Parameter> {
        let mut changeable: Vec<Parameter> = Vec::new();
        let first = self.elements[elements.clone()].first();
        for parameter in first.into_iter().flat_map(SpiceLine::parameters) {
            let in_all = (elements.clone()).all(|index| {
                self.elements[index]
                    .place_to_change(index, &parameter)
                    .is_ok()
            });
            if in_all && !changeable.iter().any(|known| known.matches(&parameter)) {
                changeable.push(parameter);
            }
        }
        changeable
    }
}
