//! The warnings of [`Netlist::to_spice_with`]: what ngspice reads differently than the circuit
//! says, found while converting it.

use std::collections::{BTreeMap, HashMap, HashSet};

use cuprite_wire_kicad_lib::spice_lib::{floating_gnd_elements, instance_args, misreads_limit};

use super::{
    GROUND, Models, PendingLine, SpiceOptions, UnusedPins, spice_node_name, values::value_parameter,
};
use crate::{
    error::{CircuitWarning, CircuitWarningKind},
    netlist::{Component, Netlist},
    parts::{PartOverrides, PinType, kept_ratings},
    spice::{
        SpiceDialect, SpiceElement,
        value::parse_spice_number,
        variation::{Parameter, Tolerance},
    },
    trace::Trace,
    values::{parse_value, same},
};

impl Netlist {
    /// The warnings about the names of [`SpiceOptions::ground_nets`] no net has. Nets without part
    /// pins are known by name too: [`CircuitWarningKind::LabelOnlyNet`] reports them.
    pub(super) fn unknown_ground_nets(&self, options: &SpiceOptions) -> Vec<CircuitWarning> {
        let last_part = |name: &str| name.rsplit('/').next().map(str::to_ascii_lowercase);
        options
            .ground_nets
            .iter()
            .filter(|&name| {
                // A name of the ground has no effect, whether there is a net or not.
                spice_node_name(name) != GROUND
                    && !self.nets.iter().any(|net| &net.name == name)
                    && !self.pinless_nets.iter().any(|net| net.names.contains(name))
            })
            .map(|name| {
                let similar = self
                    .nets
                    .iter()
                    .filter(|net| {
                        (net.labeled && last_part(&net.name) == last_part(name))
                            || net.label_names().contains(name)
                    })
                    .map(|net| net.name.clone())
                    .collect();
                CircuitWarning::new(
                    CircuitWarningKind::UnknownGroundNet {
                        name: name.clone(),
                        similar,
                    },
                    Trace::default(),
                )
            })
            .collect()
    }

    /// The warnings about the pins of `parts` that are connected to an element of another component
    /// in `lines`, on a net other than the ground.
    pub(super) fn unused_pin_warnings(
        &self,
        parts: Vec<UnusedPins>,
        lines: &[PendingLine],
        nodes: &BTreeMap<usize, String>,
    ) -> Vec<CircuitWarning> {
        let mut lines_of_net: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, line) in lines.iter().enumerate() {
            for &net in &line.nets {
                lines_of_net.entry(net).or_default().push(index);
            }
        }
        (parts.into_iter())
            .filter_map(|part| {
                let pins: Vec<(String, String)> = (part.pins.into_iter())
                    .filter(|(_, net)| {
                        let simulated = (lines_of_net.get(net).into_iter().flatten())
                            .any(|line| !part.lines.contains(line));
                        simulated && nodes[net] != GROUND
                    })
                    .map(|(pin_id, net)| (pin_id, self.nets[net].name.clone()))
                    .collect();
                (!pins.is_empty()).then(|| {
                    CircuitWarning::new(
                        CircuitWarningKind::UnusedPinsConnected {
                            ref_name: part.component.ref_name.clone(),
                            pins,
                        },
                        part.component.trace.clone(),
                    )
                })
            })
            .collect()
    }
}

impl Models<'_> {
    /// Adds the elements with a floating node `GND` of the included model of `element`, used by the
    /// component at `trace`.
    pub(super) fn add_floating_gnd(&mut self, element: &SpiceElement, trace: &Trace) {
        if element.floating_gnd.is_empty() {
            return;
        }
        let model = instance_args(&element.args).map_or_else(String::new, |(name, _)| name);
        let elements = element.floating_gnd.clone();
        self.floating_gnd
            .entry(model.to_ascii_lowercase())
            .or_insert_with(|| floating_gnd(model, elements, trace));
    }

    /// The warnings about the nodes `GND` of the models that ngspice does not read as the ground.
    pub(super) fn floating_gnds(&self) -> Vec<CircuitWarning> {
        let inline = self.inline.values().filter_map(|model| {
            let elements = floating_gnd_elements(&model.text);
            (!elements.is_empty()).then(|| floating_gnd(model.name.clone(), elements, model.trace))
        });
        self.floating_gnd.values().cloned().chain(inline).collect()
    }

    /// The warnings about PSpice's `LIMIT` in the inline models and the arguments of `lines`, unless
    /// ngspice reads the whole deck in its PSpice mode or a model defines the function.
    pub(super) fn misread_limits(&self, lines: &[PendingLine]) -> Vec<CircuitWarning> {
        // With `a`, the mode applies to the deck, not only to the included files.
        let mode = SpiceDialect::ngbehavior(self.dialects.iter().copied());
        if matches!(mode, Some("psa" | "ltpsa"))
            || self.inline.contains_key(&("limit".to_string(), false))
        {
            return Vec::new();
        }
        let models = (self.inline.values()).map(|m| (&m.name, &m.text, m.trace));
        let elements = lines
            .iter()
            .map(|line| (&line.name, &line.args, line.trace));
        models
            .chain(elements)
            .filter(|(_, text, _)| misreads_limit(text))
            .map(|(name, _, trace)| {
                CircuitWarning::new(
                    CircuitWarningKind::MisreadLimitFunction { name: name.clone() },
                    trace.clone(),
                )
            })
            .collect()
    }
}

fn floating_gnd(model: String, elements: Vec<String>, trace: &Trace) -> CircuitWarning {
    CircuitWarning::new(
        CircuitWarningKind::FloatingGnd { model, elements },
        trace.clone(),
    )
}

/// The warnings about the ports `GND` in the models that are not on the ground with the node names
/// `nodes`, once for each line of a model.
pub(super) fn inner_gnd_warnings(
    lines: &[PendingLine],
    nodes: &BTreeMap<usize, String>,
) -> Vec<CircuitWarning> {
    let mut reported = HashSet::new();
    let mut warnings = Vec::new();
    for line in lines {
        for (inner, net) in &line.inner_gnd {
            if net.is_some_and(|net| nodes[&net] == GROUND)
                || !reported.insert((&inner.within, &inner.element))
            {
                continue;
            }
            warnings.push(CircuitWarning::new(
                CircuitWarningKind::InnerGndPort {
                    model: inner.within.clone(),
                    element: inner.element.clone(),
                    subcircuit: inner.subcircuit.clone(),
                    node: inner.node.clone(),
                },
                line.trace.clone(),
            ));
        }
    }
    warnings
}

/// The warning about the units of `component` that are not placed and have a pin used by
/// `elements` alone on its net, if any: the pin floats in the SPICE netlist.
pub(super) fn floating_unplaced_units(
    component: &Component,
    elements: &[SpiceElement],
    alone: impl Fn(&str) -> bool,
) -> Option<CircuitWarning> {
    let unplaced = component.unplaced_units();
    if unplaced.is_empty() {
        return None;
    }
    let used: HashSet<&str> = elements
        .iter()
        .flat_map(|element| element.nodes.iter().map(String::as_str))
        .collect();
    let unit_pins = component.part.unit_pins();
    let units: Vec<String> = unplaced
        .iter()
        .copied()
        .filter(|&unit| {
            unit_pins[unit as usize - 1]
                .pins
                .values()
                .any(|pin| used.contains(pin.as_str()) && alone(pin))
        })
        .map(|unit| component.unit_name(unit))
        .collect();
    (!units.is_empty()).then(|| {
        CircuitWarning::new(
            CircuitWarningKind::UnplacedUnitPinsFloating {
                ref_name: component.ref_name.clone(),
                units,
            },
            component.trace.clone(),
        )
    })
}

/// The pins of `component` that its model does not have (`unused`, without those `ignored`), and
/// whose connection may matter: not power inputs and pins without a connection, whose types say so,
/// and not pins connected inside the part to one of `elements`.
pub(super) fn unused_pins(
    component: &Component,
    elements: &[SpiceElement],
    unused: Vec<String>,
    ignored: &[String],
) -> Vec<String> {
    let used: HashSet<&str> = (elements.iter())
        .flat_map(|element| element.nodes.iter().map(String::as_str))
        .collect();
    let mut seen = HashSet::new();
    unused
        .into_iter()
        .filter(|pin| {
            !ignored.contains(pin)
                && !used.contains(pin.as_str())
                && !matches!(
                    component.pin_type(pin),
                    PinType::PowerIn | PinType::NoConnect
                )
                && !(component.pins).is_connected_to(pin, |other| used.contains(other))
                && seen.insert(pin.clone())
        })
        .collect()
}

/// The pins of `component` that its model does not have (`unused` or `ignored`), for the voltages of the
/// stress check: not those without a connection inside the part.
pub(super) fn unmodeled_pins<'a>(
    component: &Component,
    unused: &'a [String],
    ignored: &'a [String],
) -> Vec<&'a str> {
    (unused.iter().chain(ignored))
        .map(String::as_str)
        .filter(|pin| component.pin_type(pin) != PinType::NoConnect)
        .collect()
}

/// The warning about `component` marked DNP but simulated, unless its SPICE description is given
/// for the instance.
pub(super) fn simulated_dnp(component: &Component) -> Option<CircuitWarning> {
    let overrides = overrides(component);
    let dnp = overrides
        .and_then(|o| o.dnp)
        .unwrap_or_else(|| component.kicad.as_ref().is_some_and(|info| info.flags.dnp));
    if !dnp || overrides.is_some_and(|o| o.spice.is_some()) {
        return None;
    }
    Some(CircuitWarning::new(
        CircuitWarningKind::DnpSimulated {
            ref_name: component.ref_name.clone(),
        },
        component.trace.clone(),
    ))
}

/// The warning about the ratings of the part of `component` that the elements replacing its own cannot
/// be checked for.
pub(super) fn ratings_not_measured(component: &Component) -> Option<CircuitWarning> {
    let (part, overrides) = component.part.overridden()?;
    let (_, quantities) = kept_ratings(part, overrides);
    (!quantities.is_empty()).then(|| {
        CircuitWarning::new(
            CircuitWarningKind::RatingsNotMeasured {
                ref_name: component.ref_name.clone(),
                quantities,
            },
            component.trace.clone(),
        )
    })
}

/// The overrides of the part of `component`, if it has any.
fn overrides(component: &Component) -> Option<&PartOverrides> {
    component.part.overridden().map(|(_, overrides)| overrides)
}

/// The warning about the value of `component` replaced by
/// [`PartExt::with_value`](crate::parts::PartExt::with_value) while its `elements` keep another
/// one. Only certain cases are reported: both values are numbers, and the element the value
/// belongs to is known.
pub(super) fn unsimulated_value(
    component: &Component,
    elements: &[SpiceElement],
) -> Option<CircuitWarning> {
    let (part, overrides) = component.part.overridden()?;
    if overrides.spice.is_some() {
        return None;
    }
    let value = overrides.value.as_ref()?;
    let number = parse_value(value)?;
    let own = parse_value(&part.value());
    if own.is_some_and(|own| same(own, number)) {
        return None;
    }
    let simulated: Vec<(&str, f64)> = elements.iter().filter_map(element_value).collect();
    if simulated.iter().any(|&(_, v)| same(v, number)) {
        return None;
    }
    // Of several elements (a capacitor with its series resistance), the one with the value of the
    // part before the override.
    let (text, _) = match (simulated.as_slice(), elements) {
        ([only], [_]) => only,
        _ => simulated
            .iter()
            .find(|(_, v)| own.is_some_and(|own| same(own, *v)))?,
    };
    Some(CircuitWarning::new(
        CircuitWarningKind::SimulatedValueDiffers {
            ref_name: component.ref_name.clone(),
            value: value.clone(),
            simulated: (*text).to_string(),
        },
        component.trace.clone(),
    ))
}

/// The value of an `R`, `C` or `L` element, as written and as a number. `None` if a parameter
/// (`r=`, `resistance=`, ...) gives it, which ngspice prefers to the first argument.
fn element_value(element: &SpiceElement) -> Option<(&str, f64)> {
    if !matches!(element.device, 'R' | 'C' | 'L') {
        return None;
    }
    let tokens: Vec<&str> = element.args.split_whitespace().collect();
    let text = *tokens.first()?;
    if value_parameter(element.device, &tokens).is_some() {
        return None;
    }
    Some((text, parse_spice_number(text)?))
}

/// The warning about a tolerance on the value of `component` with a waveform in its `elements`.
pub(super) fn tolerance_not_in_transient(
    component: &Component,
    elements: &[SpiceElement],
    tolerances: &[(Parameter, Tolerance)],
) -> Option<CircuitWarning> {
    if !tolerances.iter().any(|(p, _)| *p == Parameter::Value) {
        return None;
    }
    let waveform = (elements.iter()).find_map(|e| transient_waveform(e.device, &e.args))?;
    Some(CircuitWarning::new(
        CircuitWarningKind::ToleranceNotInTransient {
            ref_name: component.ref_name.clone(),
            waveform,
        },
        component.trace.clone(),
    ))
}

/// The keyword of the waveform of a `V` or `I` element with the arguments `args`, if it has one
/// whose values replace the DC value in a transient analysis. (`TRNOISE` and `TRRANDOM` add to it.)
pub(super) fn transient_waveform(device: char, args: &str) -> Option<String> {
    if !matches!(device, 'V' | 'I') {
        return None;
    }
    args.split_whitespace()
        .filter_map(|token| token.split('(').next())
        .map(str::to_ascii_uppercase)
        .find(|word| {
            matches!(
                word.as_str(),
                "SIN" | "PULSE" | "EXP" | "AM" | "SFFM" | "PWL"
            )
        })
}
