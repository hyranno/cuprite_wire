//! SPICE netlist (deck body) export.
//!
//! See [SPICE Netlist Format](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/spice_netlist_format.md) for the format.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry},
    fmt, io,
    path::PathBuf,
    sync::Arc,
};

use cuprite_wire_kicad_lib::spice_lib::{
    InnerGndPort, floating_gnd_elements, instance_args, misreads_limit,
};

use crate::{
    error::{
        CircuitError, CircuitErrorKind, CircuitErrors, CircuitWarning, CircuitWarningKind, warn,
    },
    naming::{case_insensitive_duplicates, natural_cmp, unescape_name},
    netlist::{Component, Netlist},
    parts::{PartOverrides, PinType},
    spice::{
        ModelSource, NodeLocation, SpiceDeck, SpiceDialect, SpiceElement, SpicePartInfo,
        SpiceProblem, library,
        location::{self, NodePart},
        spice_number, spice_path,
        stress::{Ratings, check_ratings},
        terminals::{self, Names, Terminal},
        value::parse_spice_number,
        variation::{Adjustment, Parameter, Tolerance, Toleranced, Variation},
    },
    trace::Trace,
    values::{parse_value, same},
};

/// The node name of the ground.
pub const GROUND: &str = "0";

/// How [`Netlist::to_spice_with`] makes a SPICE netlist. The default is what [`Netlist::to_spice`] does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpiceOptions {
    /// Nets connected to the ground (node [`GROUND`]) besides `GND` (in any case) and `0`, by their
    /// exact net names (e.g. `AGND`, or `/sensor/AGND` for a local label in a subcircuit). A name no
    /// net has is reported ([`CircuitWarningKind::UnknownGroundNet`]).
    pub ground_nets: Vec<String>,
    /// Whether to leave out the parts without SPICE information
    /// ([`SpiceOptions::exclude_unsupported`]).
    pub exclude_unsupported: bool,
}

impl SpiceOptions {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a net connected to the ground, by its exact net name (e.g. `AGND`).
    #[must_use]
    pub fn ground_net(mut self, net_name: impl Into<String>) -> Self {
        self.ground_nets.push(net_name.into());
        self
    }

    /// Leaves out the parts that do not say how to simulate them ([`Part::spice`] is `None`)
    /// instead of reporting [`CircuitErrorKind::SpiceUnsupported`], as if they were
    /// [`SpicePartInfo::Excluded`]: for a test bench that looks at a few parts of a large circuit.
    ///
    /// The result is that of a circuit without these parts, which nothing in it tells.
    /// [`SpiceNetlist::excluded`] lists them: compare the list in the test, so that a part added
    /// later is not left out unnoticed. Mistakes in the SPICE information of a part and missing
    /// model libraries are still errors.
    ///
    /// [`Part::spice`]: crate::parts::Part::spice
    #[must_use]
    pub fn exclude_unsupported(mut self) -> Self {
        self.exclude_unsupported = true;
        self
    }

    fn is_ground_net(&self, net_name: &str) -> bool {
        self.ground_nets.iter().any(|name| name == net_name)
    }
}

/// A part that [`SpiceOptions::exclude_unsupported`] left out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExcludedPart {
    /// The instance path ([`Component::instance_path`]).
    pub instance: String,
    /// The reference, e.g. `J1`.
    pub ref_name: String,
    /// Where it was instantiated.
    pub trace: Trace,
}

/// A netlist checked and resolved for SPICE. Write it with [`SpiceNetlist::write`] or `Display`,
/// or add analyses with [`SpiceNetlist::deck`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiceNetlist {
    title: String,
    includes: BTreeSet<PathBuf>,
    /// Dialects of the models, with whether the model is inline (selecting ngspice's compatibility mode).
    dialects: BTreeSet<(SpiceDialect, bool)>,
    /// Inline model definitions, sorted by name (case-insensitively).
    models: Vec<String>,
    elements: Vec<SpiceLine>,
    /// SPICE node name of each net used by an element, keyed by the net name.
    nodes: BTreeMap<String, String>,
    /// The element names of each component with elements, keyed by its instance path
    /// ([`Component::instance_path`]).
    instances: BTreeMap<String, Vec<String>>,
    /// The values with a tolerance, sorted by the instance path.
    tolerances: Vec<TolerancedValue>,
    /// The components with elements, sorted by the instance path.
    parts: Vec<SimulatedPart>,
    /// The warnings of the conversion ([`SpiceNetlist::warnings`]).
    warnings: Vec<CircuitWarning>,
    /// The parts left out by [`SpiceOptions::exclude_unsupported`], sorted by the instance path.
    excluded: Vec<ExcludedPart>,
    /// The parts of each net used by an element, keyed by the net name.
    net_parts: Arc<BTreeMap<String, Vec<NodePart>>>,
    #[cfg(feature = "shared-ngspice")]
    cosim_devices: Vec<crate::spice::cosim::CosimInstance>,
}

/// A component with elements, for the stress check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SimulatedPart {
    pub(crate) instance: String,
    pub(crate) ref_name: String,
    pub(crate) ratings: Ratings,
    /// The indices of its elements in [`SpiceNetlist::elements`].
    pub(crate) elements: std::ops::Range<usize>,
    pub(crate) trace: Trace,
}

/// A value with a tolerance and where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TolerancedValue {
    item: Toleranced,
    places: Vec<ValuePlace>,
}

/// Where a value with a tolerance is written in the arguments of an element.
#[derive(Debug, Clone, PartialEq)]
struct ValuePlace {
    /// The index of the element in [`SpiceNetlist::elements`].
    element: usize,
    /// The index of the token in the arguments split at whitespace.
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
    fn adjusted(&self, adjustment: Adjustment) -> Result<f64, String> {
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
}

// The nominal value is a finite number read from the arguments.
impl Eq for ValuePlace {}

/// Finds `parameter` in the arguments `args` of the element `element` of `device`, and checks that
/// `tolerance` can vary it.
fn find_value(
    element: usize,
    device: char,
    args: &str,
    parameter: &Parameter,
    tolerance: &Tolerance,
) -> Result<ValuePlace, String> {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let (token, prefix, text) = match parameter {
        Parameter::Value => {
            if let Some(name) = value_parameter(device, &tokens) {
                return Err(format!(
                    "the parameter {name:?} gives the value that ngspice uses, so a tolerance on \
                     the first value has no effect (use `with_param_tolerance({name:?}, ...)`)"
                ));
            }
            let token = match device {
                'R' | 'C' | 'L' => 0,
                'V' | 'I' if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("dc")) => 1,
                'V' | 'I' => 0,
                _ => {
                    return Err(format!(
                        "a tolerance on the value needs an R, C, L, V or I element, not {device} \
                         (give the tolerance of a named parameter)"
                    ));
                }
            };
            let text = tokens
                .get(token)
                .ok_or_else(|| format!("the {device} element has no value"))?;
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
            .ok_or_else(|| {
                format!(
                    "the element has no parameter {name:?} to vary (set it with \
                     `PartExt::with_spice_params`)"
                )
            })?,
    };
    let nominal = parse_spice_number(text)
        .filter(|nominal| nominal.is_finite())
        .ok_or_else(|| {
            format!("the {parameter} {text:?} is not a number, so it cannot be varied")
        })?;
    let gives_value = match parameter {
        Parameter::Value => true,
        Parameter::Named(name) => {
            value_parameter(device, &tokens).is_some_and(|n| n.eq_ignore_ascii_case(name))
        }
    };
    let place = ValuePlace {
        element,
        token,
        prefix,
        nominal,
        keeps_sign: gives_value && matches!(device, 'R' | 'C' | 'L'),
    };
    for end in [tolerance.low(), tolerance.high()] {
        place
            .adjusted(end)
            .map_err(|reason| format!("the {parameter} is {reason}"))?;
    }
    Ok(place)
}

/// The name of the parameter in the arguments `tokens` of an element of `device` (`r=2k` or
/// `r 2k` in `R1 a b 1k r=2k`) that gives its value in place of the first one, if any: ngspice
/// prefers it.
fn value_parameter<'a>(device: char, tokens: &[&'a str]) -> Option<&'a str> {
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

/// The keyword of the waveform of a `V` or `I` element with the arguments `args`, if it has one
/// whose values replace the DC value in a transient analysis. (`TRNOISE` and `TRRANDOM` add to it.)
fn transient_waveform(device: char, args: &str) -> Option<String> {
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

/// The warning about a tolerance on the value of `component` with a waveform in its `elements`.
fn tolerance_not_in_transient(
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpiceLine {
    name: String,
    nodes: Vec<String>,
    args: String,
    /// The terminals with a source that measures the current, for the stress check.
    terminals: Vec<Terminal>,
}

impl SpiceLine {
    /// Writes the line of the element, after those of the sources at its terminals.
    fn write(&self, f: &mut impl fmt::Write) -> fmt::Result {
        let mut nodes = self.nodes.clone();
        for terminal in &self.terminals {
            let source = [terminal.net.clone(), terminal.inner.clone()];
            write_element_line(f, &terminal.source, &source, "0")?;
            for &place in &terminal.places {
                nodes[place].clone_from(&terminal.inner);
            }
        }
        write_element_line(f, &self.name, &nodes, &self.args)
    }
}

/// An element line whose nodes are still net indices.
struct PendingLine<'a> {
    name: String,
    nets: Vec<usize>,
    args: String,
    /// The pins on ports named `GND`.
    gnd_ports: Vec<GndPort>,
    /// The ports `GND` in its model that are not on the ground, or only if the net is.
    inner_gnd: Vec<(InnerGndPort, Option<usize>)>,
    /// The pins of the nodes, if the currents of the terminals are measured.
    measured_pins: Option<Vec<String>>,
    /// The trace of the component.
    trace: &'a Trace,
    #[cfg(feature = "shared-ngspice")]
    cosim_device: Option<crate::spice::cosim::CosimDevice>,
}

/// A pin on a port named `GND` of a subcircuit, which ngspice reads as the ground.
struct GndPort {
    ref_name: String,
    pin_id: String,
    /// The index of the net of the pin.
    net: usize,
    subcircuit: String,
    port: String,
}

/// The pins of a component that its model does not have ([`unused_pins`]), and the elements it has.
struct UnusedPins<'a> {
    component: &'a Component,
    /// The IDs of the pins with the indices of their nets.
    pins: Vec<(String, usize)>,
    /// The indices of the lines of the component.
    lines: std::ops::Range<usize>,
}

/// The models used by the elements.
#[derive(Default)]
struct Models<'a> {
    includes: BTreeSet<PathBuf>,
    dialects: BTreeSet<(SpiceDialect, bool)>,
    /// Lowercase name -> inline definition.
    inline: BTreeMap<String, InlineModel<'a>>,
    /// Lowercase name of an included model -> its elements with a floating node `GND`.
    floating_gnd: BTreeMap<String, CircuitWarning>,
}

struct InlineModel<'a> {
    name: String,
    text: String,
    /// The trace of the first component using it.
    trace: &'a Trace,
}

impl<'a> Models<'a> {
    /// Adds a model used by the component at `trace`. Reports an inline model defined
    /// differently by another component.
    fn add(&mut self, model: &ModelSource, trace: &'a Trace, errors: &mut Vec<CircuitError>) {
        self.dialects
            .insert((model.dialect(), matches!(model, ModelSource::Inline { .. })));
        match model {
            ModelSource::Include { path, .. } => {
                self.includes.insert(path.clone());
            }
            ModelSource::Inline { name, text, .. } => {
                let text = text.trim_end().to_string();
                match self.inline.entry(name.to_ascii_lowercase()) {
                    Entry::Vacant(entry) => {
                        entry.insert(InlineModel {
                            name: name.clone(),
                            text,
                            trace,
                        });
                    }
                    Entry::Occupied(entry) if entry.get().text != text => {
                        errors.push(
                            CircuitError::new(
                                CircuitErrorKind::SpiceModelConflict { name: name.clone() },
                                trace.clone(),
                            )
                            .with_note(
                                "first defined by the part instantiated here",
                                entry.get().trace.clone(),
                            ),
                        );
                    }
                    Entry::Occupied(_) => {}
                }
            }
        }
    }

    /// Adds the elements with a floating node `GND` of the included model of `element`, used by the
    /// component at `trace`.
    fn add_floating_gnd(&mut self, element: &SpiceElement, trace: &Trace) {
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
    fn floating_gnds(&self) -> Vec<CircuitWarning> {
        let inline = self.inline.values().filter_map(|model| {
            let elements = floating_gnd_elements(&model.text);
            (!elements.is_empty()).then(|| floating_gnd(model.name.clone(), elements, model.trace))
        });
        self.floating_gnd.values().cloned().chain(inline).collect()
    }

    /// The warnings about PSpice's `LIMIT` in the inline models and the arguments of `lines`, unless
    /// ngspice reads the whole deck in its PSpice mode or a model defines the function.
    fn misread_limits(&self, lines: &[PendingLine]) -> Vec<CircuitWarning> {
        // With `a`, the mode applies to the deck, not only to the included files.
        let mode = SpiceDialect::ngbehavior(self.dialects.iter().copied());
        if matches!(mode, Some("psa" | "ltpsa")) || self.inline.contains_key("limit") {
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

/// The warnings about the ports `GND` in the models that are not on the ground with the node names
/// `nodes`, once for each line of a model.
fn inner_gnd_warnings(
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

fn floating_gnd(model: String, elements: Vec<String>, trace: &Trace) -> CircuitWarning {
    CircuitWarning::new(
        CircuitWarningKind::FloatingGnd { model, elements },
        trace.clone(),
    )
}

/// Writes the line of an element: its name, its nodes and the arguments, if any.
pub(crate) fn write_element_line(
    f: &mut impl fmt::Write,
    name: &str,
    nodes: &[String],
    args: &str,
) -> fmt::Result {
    write!(f, "{name}")?;
    for node in nodes {
        write!(f, " {node}")?;
    }
    if !args.is_empty() {
        write!(f, " {args}")?;
    }
    writeln!(f)
}

/// Converts a net name to a SPICE node name like KiCad: escapes are undone, text markup is
/// replaced by its text (`~{CS}` -> `~CS`, `V_{OUT}` -> `VOUT`, `x^{2}` -> `x2`),
/// `% ( ) , [ ] < > ~` and whitespace become `_` (`Net-(R1-Pad2)` -> `Net-_R1-Pad2_`,
/// `Net-(U1-~{CS})` -> `Net-_U1-_CS_`),
/// a leading `//` (a comment in ngspice) becomes `/root/`, and the ground net (`GND` in any case, or `0`)
/// becomes [`GROUND`].
///
/// Unlike KiCad, it adds a `_` to the words `limit`, `temper`, `gauss`, `agauss`, `unif` and `aunif` (in
/// any case) in the name (`/x/LIMIT` -> `/x/LIMIT_`): ngspice reads them as its functions in the
/// expression of a `B` source with the voltage of the node, and fails or crashes.
pub fn spice_node_name(net_name: &str) -> String {
    let name: String = strip_markup(&unescape_name(net_name))
        .chars()
        .map(|c| match c {
            '%' | '(' | ')' | ',' | '[' | ']' | '<' | '>' | '~' => '_',
            c if c.is_whitespace() => '_',
            c => c,
        })
        .collect();
    if name == GROUND || name.eq_ignore_ascii_case("GND") {
        GROUND.to_string()
    } else if let Some(rest) = name.strip_prefix("//") {
        escape_functions(&format!("/root/{rest}"))
    } else {
        escape_functions(&name)
    }
}

/// The words ngspice 44.2 looks for in the text of an expression without regard to the `V(...)`
/// they are in (`inp_parse_temper` and `eval_agauss` in `inp.c`). Other names of functions and
/// variables are safe.
const MISREAD_WORDS: [&str; 6] = ["limit", "temper", "gauss", "agauss", "unif", "aunif"];

/// `name` with a `_` after each of [`MISREAD_WORDS`] in it. They are delimited as ngspice does it
/// (`search_identifier` in `inpcom.c`), by the characters of operators.
fn escape_functions(name: &str) -> String {
    let mut escaped = String::new();
    for piece in name.split_inclusive(is_operator) {
        let word = piece.trim_end_matches(is_operator);
        escaped.push_str(word);
        if MISREAD_WORDS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
            escaped.push('_');
        }
        escaped.push_str(&piece[word.len()..]);
    }
    escaped
}

/// Whether ngspice reads `c` as an operator in an expression, as far as it can be in a node name.
fn is_operator(c: char) -> bool {
    "+-*/^:?!&|\\".contains(c)
}

/// The text of `name` without KiCad's markup: an overbar `~{..}` becomes `~` and its text, a
/// subscript `_{..}` or a superscript `^{..}` its text. Markup nests; an unclosed one is plain
/// text. Inside markup, `{identifier}` is text (KiCad's escape sequences).
fn strip_markup(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut text = String::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((inner, end)) = markup_at(&chars, i) {
            text.push_str(&inner);
            i = end;
        } else {
            text.push(chars[i]);
            i += 1;
        }
    }
    text
}

/// The text of the markup starting at `start` and the index after it, if a closed markup starts there.
fn markup_at(chars: &[char], start: usize) -> Option<(String, usize)> {
    let (&control, &'{') = (chars.get(start)?, chars.get(start + 1)?) else {
        return None;
    };
    let mut text = match control {
        '~' => String::from('~'),
        '_' | '^' => String::new(),
        _ => return None,
    };
    let mut i = start + 2;
    loop {
        match chars.get(i)? {
            '}' => return Some((text, i + 1)),
            '{' => {
                let end = identifier_end(chars, i + 1);
                if end > i + 1 && chars.get(end) == Some(&'}') {
                    text.extend(&chars[i..=end]);
                    i = end + 1;
                    continue;
                }
                text.push('{');
                i += 1;
            }
            &c => {
                if let Some((inner, end)) = markup_at(chars, i) {
                    text.push_str(&inner);
                    i = end;
                } else {
                    text.push(c);
                    i += 1;
                }
            }
        }
    }
}

/// The end of an identifier (`[A-Za-z_][A-Za-z0-9_]*`) starting at `start`, or `start` if none does.
fn identifier_end(chars: &[char], start: usize) -> usize {
    match chars.get(start) {
        Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
            start
                + 1
                + chars[start + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
                    .count()
        }
        _ => start,
    }
}

/// Why a converted node name cannot be used, found by testing ngspice 44.2.
fn check_node_name(node: &str) -> Option<String> {
    if node.is_empty() {
        return Some("the name is empty".into());
    }
    if let Some(c) = node.chars().find(|c| !c.is_ascii()) {
        return Some(format!(
            "{c:?} is not ASCII (ngspice replaces it, which can merge nets)"
        ));
    }
    if let Some(c) = node.chars().find(|c| c.is_ascii_control()) {
        return Some(format!("it contains the control character {c:?}"));
    }
    if let Some(c) = node
        .chars()
        .find(|c| matches!(c, '=' | '{' | '}' | '\'' | '"' | ';'))
    {
        return Some(format!("ngspice cannot parse {c:?} in a node name"));
    }
    // A `$` after whitespace starts a comment. A leading `*` or `+` only matters at the start of a line,
    // where node names never are.
    if node.starts_with('$') {
        return Some("a node name cannot start with '$'".into());
    }
    None
}

/// The name of the element of `device` of `component` with the suffix `suffix`.
///
/// On a board, it is the device letter followed by the reference with `:` after the name of the
/// board (`Rsupply:R1` for `supply/R1`): ngspice reads `/` in `@Rsupply/R1[p]` as a division
/// (44.2). Other characters of the name of the board than ASCII letters, digits and `_` become
/// `_`, as the `#` of automatic names. The device letter is always written, so that the
/// elements of the boards `x` and `Rx` differ.
fn component_element_name(component: &Component, device: char, suffix: &str) -> String {
    let Some(board) = &component.board else {
        return element_name(device, &component.ref_name, suffix);
    };
    let mut name = String::from(device);
    for part in board.names() {
        name.extend(part.chars().map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' => c,
            _ => '_',
        }));
        name.push(':');
    }
    // The reference on the board: the name of the board is everything before the last `/`.
    let ref_name = component.ref_name.rsplit('/').next().unwrap_or_default();
    name + ref_name + suffix
}

/// The element name: the device letter followed by the reference, unless the reference
/// already starts with it (case-sensitively, like KiCad), and the suffix.
fn element_name(device: char, ref_name: &str, suffix: &str) -> String {
    if ref_name.starts_with(device) {
        format!("{ref_name}{suffix}")
    } else {
        format!("{device}{ref_name}{suffix}")
    }
}

/// The warning about the units of `component` that are not placed and have a pin used by
/// `elements` alone on its net, if any: the pin floats in the SPICE netlist.
fn floating_unplaced_units(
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

/// The overrides of the part of `component`, if it has any.
fn overrides(component: &Component) -> Option<&PartOverrides> {
    component.part.overridden().map(|(_, overrides)| overrides)
}

/// The pins of `component` that its model does not have (`unused`, without those `ignored`), and
/// whose connection may matter: not power inputs and pins without a connection, whose types say so,
/// and not pins connected inside the part to one of `elements`.
fn unused_pins(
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

/// The warning about `component` marked DNP but simulated, unless its SPICE description is given
/// for the instance.
fn simulated_dnp(component: &Component) -> Option<CircuitWarning> {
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

/// The warning about the value of `component` replaced by
/// [`PartExt::with_value`](crate::parts::PartExt::with_value) while its `elements` keep another
/// one. Only certain cases are reported: both values are numbers, and the element the value
/// belongs to is known.
fn unsimulated_value(component: &Component, elements: &[SpiceElement]) -> Option<CircuitWarning> {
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

/// What [`Netlist::to_spice_with`] collects from the components, in their order.
#[derive(Default)]
struct Conversion<'a> {
    lines: Vec<PendingLine<'a>>,
    /// [`SpiceNetlist::instances`].
    instances: BTreeMap<String, Vec<String>>,
    tolerances: Vec<TolerancedValue>,
    parts: Vec<SimulatedPart>,
    excluded: Vec<ExcludedPart>,
    unused_pins: Vec<UnusedPins<'a>>,
    models: Models<'a>,
    /// Whether the elements of a component are missing because of an error.
    incomplete: bool,
    errors: Vec<CircuitError>,
    warnings: Vec<CircuitWarning>,
}

impl<'a> Conversion<'a> {
    /// Checks `component` and adds its elements, unless it has none or cannot be exported. `net`
    /// is the index of the net of a pin, and `alone` whether the pin is the only one on it. With
    /// `exclude_unsupported`, one without SPICE information is left out.
    fn add_component(
        &mut self,
        component: &'a Component,
        net: impl Fn(&str) -> usize,
        alone: impl Fn(&str) -> bool,
        exclude_unsupported: bool,
    ) {
        let info = component.part.spice();
        if info.is_none() && exclude_unsupported {
            self.excluded.push(ExcludedPart {
                instance: component.instance_path(),
                ref_name: component.ref_name.clone(),
                trace: component.trace.clone(),
            });
            return;
        }
        let Some(info) = check_component(component, info, &mut self.errors) else {
            self.incomplete = true;
            return;
        };
        let SpicePartInfo::Elements {
            elements,
            unused_pins: unused,
            ignored_pins: ignored,
            tolerances,
            ratings,
        } = info
        else {
            return;
        };
        self.warnings
            .extend(floating_unplaced_units(component, &elements, alone));
        self.warnings.extend(simulated_dnp(component));
        self.warnings
            .extend(unsimulated_value(component, &elements));
        self.warnings.extend(tolerance_not_in_transient(
            component,
            &elements,
            &tolerances,
        ));
        self.add_part(component, &elements, ratings);
        self.add_tolerances(component, &elements, tolerances);
        self.unused_pins.push(UnusedPins {
            component,
            pins: (unused_pins(component, &elements, unused, &ignored).into_iter())
                .map(|pin_id| {
                    let net = net(&pin_id);
                    (pin_id, net)
                })
                .collect(),
            lines: self.lines.len()..self.lines.len() + elements.len(),
        });
        self.add_lines(component, &elements, ratings.needs_current(), net);
    }

    /// Adds `component` with its `ratings` for the stress check, before the lines of its
    /// `elements`.
    fn add_part(&mut self, component: &Component, elements: &[SpiceElement], ratings: Ratings) {
        if let Err(reason) = check_ratings(&ratings, elements.iter().map(|e| e.device)) {
            self.errors.push(CircuitError::new(
                CircuitErrorKind::InvalidRating {
                    ref_name: component.ref_name.clone(),
                    reason,
                },
                component.trace.clone(),
            ));
        }
        let first = self.lines.len();
        self.parts.push(SimulatedPart {
            instance: component.instance_path(),
            ref_name: component.ref_name.clone(),
            ratings,
            elements: first..first + elements.len(),
            trace: component.trace.clone(),
        });
    }

    /// Adds the `tolerances` of `component` with the places of the values, before the lines of its
    /// `elements`.
    fn add_tolerances(
        &mut self,
        component: &Component,
        elements: &[SpiceElement],
        tolerances: Vec<(Parameter, Tolerance)>,
    ) {
        for (parameter, tolerance) in tolerances {
            let places = elements
                .iter()
                .zip(self.lines.len()..)
                .map(|(element, index)| {
                    let args = element.args.trim();
                    find_value(index, element.device, args, &parameter, &tolerance)
                })
                .collect::<Result<Vec<_>, String>>();
            match places {
                Ok(places) => self.tolerances.push(TolerancedValue {
                    item: Toleranced {
                        instance: component.instance_path(),
                        parameter,
                        tolerance,
                    },
                    places,
                }),
                Err(reason) => self.errors.push(CircuitError::new(
                    CircuitErrorKind::InvalidTolerance {
                        ref_name: component.ref_name.clone(),
                        reason,
                    },
                    component.trace.clone(),
                )),
            }
        }
    }

    /// Adds the lines of the `elements` of `component` and their models. With `measured`, the
    /// stress check needs the currents of the elements.
    fn add_lines(
        &mut self,
        component: &'a Component,
        elements: &[SpiceElement],
        measured: bool,
        net: impl Fn(&str) -> usize,
    ) {
        let names: Vec<String> = elements
            .iter()
            .map(|element| component_element_name(component, element.device, &element.suffix))
            .collect();
        for (element, name) in elements.iter().zip(&names) {
            for model in &element.models {
                self.models.add(model, &component.trace, &mut self.errors);
            }
            self.models.add_floating_gnd(element, &component.trace);
            self.lines.push(PendingLine {
                name: name.clone(),
                nets: element.nodes.iter().map(|pin_id| net(pin_id)).collect(),
                args: element.args.trim().to_string(),
                gnd_ports: gnd_ports(component, element, &net),
                inner_gnd: (element.inner_gnd_ports().into_iter())
                    .map(|inner| {
                        let pin_id = inner.port.and_then(|port| element.nodes.get(port));
                        let net = pin_id.map(|pin_id| net(pin_id));
                        (inner, net)
                    })
                    .collect(),
                measured_pins: (measured && terminals::DEVICES.contains(&element.device))
                    .then(|| element.nodes.clone()),
                trace: &component.trace,
                #[cfg(feature = "shared-ngspice")]
                cosim_device: component.part.cosim_device().cloned(),
            });
        }
        self.instances.insert(component.instance_path(), names);
    }
}

/// The pins of `component` on the ports named `GND` of the subcircuit of `element`.
fn gnd_ports(
    component: &Component,
    element: &SpiceElement,
    net: impl Fn(&str) -> usize,
) -> Vec<GndPort> {
    let Some((subcircuit, ports)) = element.gnd_ports() else {
        return Vec::new();
    };
    ports
        .into_iter()
        .filter_map(|(index, port)| {
            let pin_id = element.nodes.get(index)?;
            Some(GndPort {
                ref_name: component.ref_name.clone(),
                pin_id: pin_id.clone(),
                net: net(pin_id),
                subcircuit: subcircuit.clone(),
                port,
            })
        })
        .collect()
}

impl Netlist {
    /// The warnings about the names of [`SpiceOptions::ground_nets`] no net has. Nets without part
    /// pins are known by name too: [`CircuitWarningKind::LabelOnlyNet`] reports them.
    fn unknown_ground_nets(&self, options: &SpiceOptions) -> Vec<CircuitWarning> {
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

    /// Resolves the SPICE information of every component and checks it, with the default
    /// [`SpiceOptions`].
    ///
    /// # Errors
    /// See [`Netlist::to_spice_with`].
    pub fn to_spice(&self) -> Result<SpiceNetlist, CircuitErrors> {
        self.to_spice_with(&SpiceOptions::default())
    }

    /// Resolves the SPICE information of every component and checks it.
    ///
    /// # Errors
    /// The problems found in the SPICE information (a part without SPICE information, an unused
    /// pin not declared unused, colliding node or element names, conflicting models, no ground,
    /// ...). All errors are collected, each with the trace of the
    /// component or the net.
    pub fn to_spice_with(&self, options: &SpiceOptions) -> Result<SpiceNetlist, CircuitErrors> {
        let Conversion {
            lines,
            instances,
            mut tolerances,
            mut parts,
            mut excluded,
            unused_pins,
            models,
            incomplete,
            mut errors,
            mut warnings,
        } = self.convert_components(options);

        warnings.extend(models.misread_limits(&lines));
        warnings.extend(models.floating_gnds());

        let nodes = self.resolve_nodes(
            lines.iter().flat_map(|line| line.nets.iter().copied()),
            options,
            &mut errors,
        );
        // A component left out because of its error may be the one on the ground.
        if !incomplete && !nodes.values().any(|node| node == GROUND) {
            errors.push(CircuitError::new(
                CircuitErrorKind::GroundMissing,
                Trace::default(),
            ));
        }
        warnings.extend(inner_gnd_warnings(&lines, &nodes));
        warnings.extend(self.unused_pin_warnings(unused_pins, &lines, &nodes));
        self.check_gnd_ports(&lines, &nodes, &mut errors);
        check_element_names(
            lines.iter().map(|line| (line.name.as_str(), line.trace)),
            &mut errors,
        );

        let simulated: HashSet<&str> = parts.iter().map(|part| part.instance.as_str()).collect();
        let used_nets = nodes.keys().map(|&net| &self.nets[net]);
        let net_parts = location::parts_of_nets(used_nets, &self.components, &simulated);
        let elements = Elements::new(lines, &nodes);
        let mut nodes: BTreeMap<String, String> = nodes
            .into_iter()
            .map(|(net, node)| (self.nets[net].name.clone(), node))
            .collect();
        self.add_sim_aliases(&mut nodes, &mut errors);
        tolerances.sort_by(|a, b| natural_cmp(&a.item.instance, &b.item.instance));
        parts.sort_by(|a, b| natural_cmp(&a.instance, &b.instance));
        excluded.sort_by(|a, b| natural_cmp(&a.instance, &b.instance));
        for warning in &warnings {
            warn(warning);
        }
        let all_warnings: Vec<_> = self.warnings.iter().chain(&warnings).cloned().collect();
        CircuitErrors::into_result(
            errors,
            &all_warnings,
            SpiceNetlist {
                title: env!("CARGO_PKG_NAME").to_string(),
                includes: models.includes,
                dialects: models.dialects,
                models: models
                    .inline
                    .into_values()
                    .map(|model| model.text)
                    .collect(),
                elements: elements.lines,
                nodes,
                instances,
                tolerances,
                parts,
                warnings,
                excluded,
                net_parts: Arc::new(net_parts),
                #[cfg(feature = "shared-ngspice")]
                cosim_devices: elements.cosim_devices,
            },
        )
    }

    /// The warnings about the pins of `parts` that are connected to an element of another component
    /// in `lines`, on a net other than the ground.
    fn unused_pin_warnings(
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

    /// Reports the pins on ports named `GND` whose net is not the ground in `nodes`, once each.
    fn check_gnd_ports(
        &self,
        lines: &[PendingLine],
        nodes: &BTreeMap<usize, String>,
        errors: &mut Vec<CircuitError>,
    ) {
        let mut reported = HashSet::new();
        for line in lines {
            for port in &line.gnd_ports {
                if nodes[&port.net] == GROUND || !reported.insert((&port.ref_name, &port.pin_id)) {
                    continue;
                }
                let net = &self.nets[port.net];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::GndPortNotGrounded {
                            ref_name: port.ref_name.clone(),
                            pin_id: port.pin_id.clone(),
                            net: net.name.clone(),
                            subcircuit: port.subcircuit.clone(),
                            port: port.port.clone(),
                        },
                        line.trace.clone(),
                    )
                    .with_note("the net is named here", net.trace.clone()),
                );
            }
        }
    }

    /// Checks the components and collects what they add to the SPICE netlist.
    fn convert_components(&self, options: &SpiceOptions) -> Conversion<'_> {
        let net_of_pin: HashMap<(usize, &str), usize> = self
            .nets
            .iter()
            .enumerate()
            .flat_map(|(net, n)| {
                n.nodes
                    .iter()
                    .map(move |node| ((node.component, node.pin_id.as_str()), net))
            })
            .collect();
        let mut conversion = Conversion {
            warnings: self.unknown_ground_nets(options),
            ..Conversion::default()
        };
        for (index, component) in self.components.iter().enumerate() {
            let net = |pin_id: &str| {
                *net_of_pin
                    .get(&(index, pin_id))
                    .expect("every pin of a component belongs to a net")
            };
            let alone = |pin_id: &str| self.nets[net(pin_id)].nodes.len() == 1;
            conversion.add_component(component, net, alone, options.exclude_unsupported);
        }
        conversion
    }

    /// SPICE node names of the nets used by elements, after checking them.
    ///
    /// The nets of [`SpiceOptions::ground_nets`] are meant to be merged into the ground, so they
    /// are not checked for collisions.
    fn resolve_nodes(
        &self,
        used: impl Iterator<Item = usize>,
        options: &SpiceOptions,
        errors: &mut Vec<CircuitError>,
    ) -> BTreeMap<usize, String> {
        let nodes: BTreeMap<usize, String> = used
            .map(|net| {
                let name = &self.nets[net].name;
                let node = if options.is_ground_net(name) {
                    GROUND.to_string()
                } else {
                    spice_node_name(name)
                };
                (net, node)
            })
            .collect();
        let nets: Vec<usize> = nodes.keys().copied().collect();
        let checked: Vec<usize> = (0..nets.len())
            .filter(|&i| !options.is_ground_net(&self.nets[nets[i]].name))
            .collect();
        let collisions: HashMap<usize, usize> =
            case_insensitive_duplicates(checked.iter().map(|&i| nodes[&nets[i]].as_str()))
                .into_iter()
                .map(|(i, first)| (checked[i], checked[first]))
                .collect();
        for (i, (&net, node)) in nodes.iter().enumerate() {
            let name = &self.nets[net].name;
            let trace = &self.nets[net].trace;
            if let Some(reason) = check_node_name(node) {
                errors.push(CircuitError::new(
                    CircuitErrorKind::InvalidSpiceNodeName {
                        name: name.clone(),
                        reason,
                    },
                    trace.clone(),
                ));
            }
            if let Some(&first) = collisions.get(&i) {
                let other = &self.nets[nets[first]];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::SpiceNodeCollision {
                            name: name.clone(),
                            other: other.name.clone(),
                            node: node.clone(),
                        },
                        trace.clone(),
                    )
                    .with_note("the other net is named here", other.trace.clone()),
                );
            }
        }
        nodes
    }
}

impl Netlist {
    /// Adds the simulation aliases of the nets used by elements to `nodes` (keyed by net name),
    /// after reporting the aliases naming another net.
    fn add_sim_aliases(
        &self,
        nodes: &mut BTreeMap<String, String>,
        errors: &mut Vec<CircuitError>,
    ) {
        let mut names: HashMap<String, usize> = self
            .nets
            .iter()
            .enumerate()
            .map(|(i, net)| (net.name.clone(), i))
            .collect();
        for (i, net) in self.nets.iter().enumerate() {
            for alias in &net.sim_aliases {
                let name = alias.net_name();
                let first = *names.entry(name.clone()).or_insert(i);
                if first == i {
                    if let Some(node) = nodes.get(&net.name).cloned() {
                        nodes.insert(name, node);
                    }
                    continue;
                }
                let other = &self.nets[first];
                errors.push(
                    CircuitError::new(
                        CircuitErrorKind::SimAliasCollision {
                            alias: name,
                            net: net.name.clone(),
                            other: other.name.clone(),
                        },
                        alias.trace.clone(),
                    )
                    .with_note("the other net is named here", other.trace.clone()),
                );
            }
        }
    }
}

/// The element lines of a [`SpiceNetlist`].
struct Elements {
    lines: Vec<SpiceLine>,
    #[cfg(feature = "shared-ngspice")]
    cosim_devices: Vec<crate::spice::cosim::CosimInstance>,
}

impl Elements {
    /// The elements of `lines`, with the node names `nodes` of their nets.
    fn new(lines: Vec<PendingLine<'_>>, nodes: &BTreeMap<usize, String>) -> Self {
        #[cfg(feature = "shared-ngspice")]
        let mut cosim_devices = Vec::new();
        let mut elements = Vec::new();
        let mut element_names = Names::new(lines.iter().map(|line| line.name.as_str()));
        let mut node_names = Names::new(nodes.values().map(String::as_str));
        for line in lines {
            let line_nodes: Vec<String> = line.nets.iter().map(|net| nodes[net].clone()).collect();
            let terminals = line.measured_pins.map_or_else(Vec::new, |pins| {
                terminals::terminals(
                    &line.name,
                    &pins,
                    &line_nodes,
                    &mut element_names,
                    &mut node_names,
                )
            });
            let element = SpiceLine {
                name: line.name,
                nodes: line_nodes,
                args: line.args,
                terminals,
            };
            #[cfg(feature = "shared-ngspice")]
            if let Some(device) = line.cosim_device {
                cosim_devices.push(crate::spice::cosim::CosimInstance {
                    element: element.name.clone(),
                    nodes: element.nodes.clone(),
                    device,
                });
            }
            elements.push(element);
        }
        Elements {
            lines: elements,
            #[cfg(feature = "shared-ngspice")]
            cosim_devices,
        }
    }
}

/// Returns the SPICE information `info` of a component if it can be exported.
fn check_component(
    component: &Component,
    info: Option<SpicePartInfo>,
    errors: &mut Vec<CircuitError>,
) -> Option<SpicePartInfo> {
    let check = |info: &SpicePartInfo| -> Vec<_> {
        info.check(&component.pins)
            .into_iter()
            .map(|problem| problem_kind(problem, component.ref_name.clone()))
            .collect()
    };
    let unsupported = |ref_name| CircuitErrorKind::SpiceUnsupported { ref_name };
    let info = component.checked_info(info, unsupported, check, errors)?;
    let SpicePartInfo::Elements { elements, .. } = &info else {
        return Some(info);
    };
    if elements.iter().all(|element| element.library.is_none()) {
        return Some(info);
    }
    let (info, problems) = library::resolve(info, &component.ref_name, &component.pins);
    let resolved = problems.is_empty().then_some(&info);
    let problems = resolved.map_or(problems, check);
    component.checked_info(Some(info), unsupported, |_| problems, errors)
}

fn problem_kind(problem: SpiceProblem, ref_name: String) -> CircuitErrorKind {
    match problem {
        SpiceProblem::NoElements => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: "no SPICE elements (use `SpicePartInfo::Excluded` to leave the part out)"
                .into(),
        },
        SpiceProblem::InvalidElement { suffix, reason } => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: if suffix.is_empty() {
                reason
            } else {
                format!("element {suffix:?}: {reason}")
            },
        },
        SpiceProblem::DuplicateSuffix { suffix } => CircuitErrorKind::InvalidSpiceElement {
            ref_name,
            reason: format!("more than one element has the suffix {suffix:?}"),
        },
        SpiceProblem::UnknownParam {
            subcircuit,
            param,
            known,
        } => CircuitErrorKind::UnknownSpiceParam {
            ref_name,
            subcircuit,
            param,
            known,
        },
        SpiceProblem::UnknownPin { pin_id } => CircuitErrorKind::UnknownPinId { ref_name, pin_id },
        SpiceProblem::UnmappedPin { pin_id } => {
            CircuitErrorKind::SpicePinUnmapped { ref_name, pin_id }
        }
    }
}

fn check_element_names<'a>(
    names: impl Iterator<Item = (&'a str, &'a Trace)>,
    errors: &mut Vec<CircuitError>,
) {
    let names: Vec<_> = names.collect();
    for (i, first) in case_insensitive_duplicates(names.iter().map(|&(name, _)| name)) {
        let ((name, trace), (other, other_trace)) = (names[i], names[first]);
        errors.push(
            CircuitError::new(
                CircuitErrorKind::SpiceElementCollision {
                    name: name.to_string(),
                    other: other.to_string(),
                },
                trace.clone(),
            )
            .with_note("the other part is instantiated here", other_trace.clone()),
        );
    }
}

impl SpiceNetlist {
    /// The co-simulated devices, with their elements and nodes.
    #[cfg(feature = "shared-ngspice")]
    pub(crate) fn cosim_devices(&self) -> &[crate::spice::cosim::CosimInstance] {
        &self.cosim_devices
    }

    /// The warnings of the conversion to SPICE, also logged: what is simulated may not be what was
    /// meant ([`CircuitWarningKind::SimulatedValueDiffers`], [`CircuitWarningKind::DnpSimulated`],
    /// [`CircuitWarningKind::UnknownGroundNet`], [`CircuitWarningKind::MisreadLimitFunction`],
    /// [`CircuitWarningKind::FloatingGnd`], [`CircuitWarningKind::InnerGndPort`],
    /// [`CircuitWarningKind::UnusedPinsConnected`]), a
    /// tolerance has no effect in a transient analysis
    /// ([`CircuitWarningKind::ToleranceNotInTransient`]), or pins of units that are not placed float
    /// ([`CircuitWarningKind::UnplacedUnitPinsFloating`]).
    /// Those of the netlist are in [`Netlist::warnings`].
    pub fn warnings(&self) -> &[CircuitWarning] {
        &self.warnings
    }

    /// The parts left out because of [`SpiceOptions::exclude_unsupported`], sorted by the instance
    /// path. Empty without the option: parts that are [`SpicePartInfo::Excluded`] themselves are
    /// not listed.
    pub fn excluded(&self) -> &[ExcludedPart] {
        &self.excluded
    }

    /// Where the node `node` of a message of ngspice is in the circuit, if it is known.
    pub(crate) fn locate(&self, node: &str) -> Option<NodeLocation> {
        let net = (self.nodes.iter())
            .filter(|(_, n)| n.eq_ignore_ascii_case(node))
            // A simulation alias has the node of its net, but no entry in `net_parts`.
            .find_map(|(net, _)| self.net_parts.get_key_value(net));
        if let Some((net, parts)) = net {
            return Some(NodeLocation {
                node: node.to_string(),
                net: Some(net.clone()),
                parts: parts.clone(),
            });
        }
        let part = self.parts.iter().find(|part| {
            self.elements[part.elements.clone()].iter().any(|element| {
                location::belongs_to(node, &element.name)
                    || (element.terminals.iter()).any(|terminal| {
                        location::belongs_to(node, &terminal.source)
                            || terminal.inner.eq_ignore_ascii_case(node)
                    })
            })
        })?;
        Some(NodeLocation {
            node: node.to_string(),
            net: None,
            parts: vec![NodePart {
                instance: part.instance.clone(),
                ref_name: part.ref_name.clone(),
                pins: Vec::new(),
                simulated: true,
            }],
        })
    }

    /// Sets the title line (default: the crate name). Line breaks are replaced by spaces.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into().lines().collect::<Vec<_>>().join(" ");
        self
    }

    /// The SPICE node name of a net, e.g. `"/out"` for the net `/out`, `"0"` for `GND`.
    /// `net_name` may also be a simulation alias
    /// ([`CircuitBuilder::sim_alias`](crate::circuit::CircuitBuilder::sim_alias)).
    /// `None` if no element uses the net.
    pub fn node(&self, net_name: &str) -> Option<&str> {
        self.nodes.get(net_name).map(String::as_str)
    }

    /// The name of the element `name` (matched case-insensitively, as ngspice does) if `accept`
    /// accepts it, or, for an instance path (starting with `/`, [`Component::instance_path`]), the
    /// only element of the component that `accept` accepts.
    pub(crate) fn element(&self, name: &str, accept: impl Fn(&str) -> bool) -> Option<&str> {
        if name.starts_with('/') {
            let mut accepted = self
                .instances
                .get(name)?
                .iter()
                .filter(|element| accept(element));
            match (accepted.next(), accepted.next()) {
                (Some(element), None) => Some(element),
                _ => None,
            }
        } else {
            self.elements
                .iter()
                .find(|element| element.name.eq_ignore_ascii_case(name))
                .map(|element| element.name.as_str())
                .filter(|element| accept(element))
        }
    }

    /// The components with elements, sorted by the instance path.
    pub(crate) fn simulated_parts(&self) -> &[SimulatedPart] {
        &self.parts
    }

    /// The name, the nodes and the measured terminals of the element at `index` (see
    /// [`SimulatedPart::elements`]).
    pub(crate) fn element_at(&self, index: usize) -> (&str, &[String], &[Terminal]) {
        let element = &self.elements[index];
        (&element.name, &element.nodes, &element.terminals)
    }

    /// The measured terminals of all the elements.
    pub(crate) fn terminals(&self) -> impl Iterator<Item = &Terminal> + Clone {
        self.elements.iter().flat_map(|element| &element.terminals)
    }

    /// A net (or simulation alias) of `node`.
    pub(crate) fn net_of_node(&self, node: &str) -> Option<&str> {
        self.nodes
            .iter()
            .find(|(_, n)| *n == node)
            .map(|(net, _)| net.as_str())
    }

    /// The elements `accept` accepts, each with the instance path of its component, sorted by
    /// the element name.
    pub(crate) fn elements_with_instances(
        &self,
        accept: impl Fn(&str) -> bool,
    ) -> Vec<(String, String)> {
        let mut elements: Vec<_> = self
            .instances
            .iter()
            .flat_map(|(instance, elements)| {
                elements
                    .iter()
                    .filter(|element| accept(element))
                    .map(|element| (element.clone(), instance.clone()))
            })
            .collect();
        elements.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        elements
    }

    /// The value of ngspice's `ngbehavior` the models need (`ps`, `psa`, `lt`, ...; see
    /// [`SpiceDialect::ngbehavior`]), or `None` for the default mode.
    /// [`Ngspice::run`](crate::spice::Ngspice::run) sets it; to run the deck yourself, put
    /// `set ngbehavior=<value>` into `.spiceinit` in the working directory (`.options ngbehavior=`
    /// in the deck has no effect).
    pub fn ngbehavior(&self) -> Option<&'static str> {
        SpiceDialect::ngbehavior(self.dialects.iter().copied())
    }

    /// The values with a tolerance ([`PartExt::with_tolerance`](crate::parts::PartExt::with_tolerance)),
    /// sorted by the instance path of the part, then in the order the tolerances were given.
    pub fn tolerances(&self) -> impl Iterator<Item = &Toleranced> {
        self.tolerances.iter().map(|value| &value.item)
    }

    /// The netlist with only the tolerances `keep` is true for; the other values stay nominal in
    /// the [`Samples`](crate::spice::variation::Samples) made from it. This leaves out the parts of
    /// a test bench, or looks at one block. The elements are unchanged.
    ///
    /// ```
    /// # use cuprite_wire::spice::{SpiceNetlist, variation::Samples};
    /// use cuprite_wire::naming::is_within;
    ///
    /// # fn f(netlist: SpiceNetlist) {
    /// let amp = netlist.retain_tolerances(|t| is_within(&t.instance, "/amp"));
    /// let corners = Samples::corners(&amp);
    /// # }
    /// ```
    ///
    /// If none is left, making samples panics; [`SpiceNetlist::vary`] panics for a value whose
    /// tolerance was removed.
    #[must_use]
    pub fn retain_tolerances(&self, mut keep: impl FnMut(&Toleranced) -> bool) -> SpiceNetlist {
        let mut netlist = self.clone();
        netlist.tolerances.retain(|value| keep(&value.item));
        netlist
    }

    /// The netlist with each value with a tolerance changed by its
    /// [`Adjustment`] in `variation` (written as a number, e.g. `10.1k` becomes `10100`); the
    /// values without one keep their text. Every element of the part gets the same adjustment.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::{CircuitBuilder, Named},
    ///     naming::NetLabel,
    ///     parts::PartExt,
    ///     spice::variation::{Parameter, Tolerance, Variation},
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// let r = c.instantiate_part(Named("r1", Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0))));
    /// c.label(r.p1, NetLabel::global("IN"));
    /// c.label(r.p2, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
    ///
    /// let high = netlist.vary(&Variation::new().with("/r1", Parameter::Value, 1.01));
    /// assert!(high.to_string().contains("R1 IN 0 10100\n"));
    /// ```
    ///
    /// # Panics
    /// - If `variation` has an adjustment for a value without a tolerance (e.g. a wrong instance
    ///   path), listing the values with one.
    /// - If an adjustment is a factor on a value of 0, which has no effect, or would make the value
    ///   of an `R`, `C` or `L` element 0 or change its sign.
    #[track_caller]
    #[must_use]
    pub fn vary(&self, variation: &Variation) -> SpiceNetlist {
        for (instance, parameter, _) in variation.iter() {
            if !self
                .tolerances()
                .any(|t| t.instance == instance && t.parameter.matches(parameter))
            {
                let known: Vec<String> = self
                    .tolerances()
                    .map(|t| format!("{} {}", t.instance, t.parameter))
                    .collect();
                panic!(
                    "the {parameter} of {instance} has no tolerance; the values with one are: [{}]",
                    known.join(", ")
                );
            }
        }
        let mut netlist = self.clone();
        for value in &self.tolerances {
            let Toleranced {
                instance,
                parameter,
                ..
            } = &value.item;
            let Some(adjustment) = (variation.get(instance, parameter)).filter(|a| !a.is_nominal())
            else {
                continue;
            };
            for place in &value.places {
                let varied = place
                    .adjusted(adjustment)
                    .unwrap_or_else(|reason| panic!("the {parameter} of {instance} is {reason}"));
                let element = &mut netlist.elements[place.element];
                let mut tokens: Vec<String> =
                    element.args.split_whitespace().map(String::from).collect();
                tokens[place.token] = format!("{}{}", place.prefix, spice_number(varied));
                element.args = tokens.join(" ");
            }
        }
        netlist
    }

    /// A deck of this netlist, to add analyses and run it.
    pub fn deck(self) -> SpiceDeck {
        SpiceDeck::new(self)
    }

    /// Writes everything but `.end`.
    pub(crate) fn fmt_body(&self, f: &mut impl fmt::Write) -> fmt::Result {
        writeln!(f, ".title {}", self.title)?;
        if let Some(mode) = self.ngbehavior() {
            writeln!(f, "* requires: set ngbehavior={mode} (.spiceinit)")?;
        }
        for path in &self.includes {
            writeln!(f, ".include \"{}\"", spice_path(path))?;
        }
        for model in &self.models {
            writeln!(f, "{model}")?;
        }
        for element in &self.elements {
            element.write(f)?;
        }
        Ok(())
    }

    /// Writes the netlist (as [`Display`](fmt::Display) formats it, ending with `.end`) to `writer`.
    ///
    /// # Errors
    /// The error of `writer`.
    pub fn write(&self, writer: &mut impl io::Write) -> io::Result<()> {
        write!(writer, "{self}")
    }
}

impl fmt::Display for SpiceNetlist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_body(f)?;
        writeln!(f, ".end")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spice_node_names() {
        let cases = [
            ("/OUT", "/OUT"),
            ("Net-(R1-Pad2)", "Net-_R1-Pad2_"),
            ("Net-(U1-+)", "Net-_U1-+_"),
            ("unconnected-(U1-NC-Pad7)", "unconnected-_U1-NC-Pad7_"),
            ("/amp/I{slash}O", "/amp/I/O"),
            ("/a b,c[d]<e>~f%", "/a_b_c_d__e__f_"),
            ("{slash}{slash}x", "/root/x"),
            ("GND", "0"),
            ("gnd", "0"),
            ("0", "0"),
            ("/GND", "/GND"),
            ("/stage#1/OUT", "/stage#1/OUT"),
            // Markup, as KiCad 10 converts it.
            ("Net-(U1-~{CS})", "Net-_U1-_CS_"),
            ("Net-(U1-~{SYNC}{slash}~{RESET})", "Net-_U1-_SYNC/_RESET_"),
            ("/V_{OUT}", "/VOUT"),
            ("/x^{2}", "/x2"),
            ("/~{A_{1}}", "/_A1"),
            ("/~{a{b}c}", "/_a{b}c"),
            ("/~{open", "/_{open"),
            ("/a{b}", "/a{b}"),
            ("/~{}", "/_"),
            // Words ngspice misreads, as it delimits them.
            ("/x/limit", "/x/limit_"),
            ("LIMIT", "LIMIT_"),
            ("TEMPER/limit", "TEMPER_/limit_"),
            ("Net-(U1-GAUSS-Pad1)", "Net-_U1-GAUSS_-Pad1_"),
            ("Net-(U1-LIMIT)", "Net-_U1-LIMIT_"),
            ("board:Unif", "board:Unif_"),
            ("{slash}{slash}aunif", "/root/aunif_"),
            ("/limit_", "/limit_"),
            ("/x#1/i_limit.1", "/x#1/i_limit.1"),
        ];
        for (net, node) in cases {
            assert_eq!(spice_node_name(net), node, "{net}");
        }
    }

    #[test]
    fn test_invalid_node_names() {
        for node in [
            "/é", "/a=b", "/a{b}", "/a'b", "/a\"b", "/a;b", "$a", "/a\tb",
        ] {
            assert!(
                check_node_name(node).is_some(),
                "{node:?} should be rejected"
            );
        }
        for node in [
            "/a$b",
            "/a*b",
            "/a+b",
            "+5V",
            "*a",
            "-5V",
            "/stage#1/OUT",
            "/a:b.c@d",
            "0",
        ] {
            assert_eq!(check_node_name(node), None, "{node:?} should be accepted");
        }
    }

    #[test]
    fn test_element_names() {
        assert_eq!(element_name('R', "R1", ""), "R1");
        assert_eq!(element_name('R', "Rload1", ""), "Rload1");
        assert_eq!(element_name('X', "U1", "A"), "XU1A");
        assert_eq!(element_name('M', "Q2", ""), "MQ2");
        assert_eq!(element_name('R', "r1", ""), "Rr1");
    }
}
