//! Simulation-only devices for test benches: ideal resistors, capacitors and inductors, controlled
//! sources, voltage-controlled switches, diodes with their model given by values, and behavioral
//! subcircuits written in place.
//!
//! Like the parts of [`sources`](super::sources), they have no KiCad information, so a circuit
//! containing them cannot be exported to KiCad. [`SwitchModel`] and [`DiodeModel`] also make the
//! SPICE description of a part that has KiCad information, for
//! [`PartExt::with_spice`](crate::parts::PartExt::with_spice), and
//! [`PartExt::with_behavioral`](crate::parts::PartExt::with_behavioral) takes the lines of a
//! [`BehavioralModel`]:
//!
//! ```
//! use cuprite_wire::{
//!     basic::Led0603,
//!     circuit::CircuitBuilder,
//!     parts::PartExt,
//!     spice::{SpicePartInfo, devices::DiodeModel},
//! };
//!
//! // A red LED whose forward voltage is varied by the test.
//! let model = DiodeModel::new().saturation_current(1e-19).emission_coefficient(1.8);
//! let led = Led0603::new("red").with_spice(SpicePartInfo::element(model.element("a", "k")));
//! let mut c: CircuitBuilder = CircuitBuilder::new();
//! c.instantiate_part(led);
//! ```

use crate::{
    __pin_nodes,
    circuit::PartNodes,
    parts::Part,
    spice::{
        ModelSource, SpiceElement, SpicePartInfo,
        part::{check_param, set_named},
        spice_number,
        subcircuit::{hashed_text, is_identifier},
    },
};
use cuprite_wire_kicad_lib::spice_lib::{is_comment_line, strip_comment};
use std::{collections::HashSet, fmt::Write};

mod passives;

pub use passives::{Capacitor, CapacitorNodes, Inductor, InductorNodes, Resistor, ResistorNodes};

/// What controls a [`ControlledSource`] and what it drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// A voltage-controlled voltage source (SPICE `E`): `V(p, n) = gain × V(cp, cn)`.
    Vcvs,
    /// A voltage-controlled current source (SPICE `G`): `gain × V(cp, cn)` amperes (`gain` in
    /// siemens) from `p` through the source to `n`.
    Vccs,
    /// A current-controlled current source (SPICE `F`): `gain × I(cp → cn)` amperes from `p`
    /// through the source to `n`.
    Cccs,
    /// A current-controlled voltage source (SPICE `H`): `V(p, n) = gain × I(cp → cn)` (`gain` in
    /// ohms).
    Ccvs,
}

/// A linear controlled source with the output pins `p` and `n` and the control pins `cp` and
/// `cn`.
///
/// A current source drives its current from `p` through the source to `n` (so into the circuit
/// at `n`), as [`IndependentSource`](crate::spice::IndependentSource). A voltage-controlled source
/// draws no current at `cp` and `cn`. A current-controlled source is controlled by the current
/// flowing in at `cp` and out at `cn`, with no voltage between them: it is written as a
/// subcircuit holding a 0 V source in series with the control pins.
///
/// ```
/// use cuprite_wire::{circuit::CircuitBuilder, spice::devices::ControlledSource};
///
/// // An amplifier with a gain of 10 for a test bench.
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// let amp = c.instantiate_part(ControlledSource::vcvs(10.0));
/// # let _ = amp[ControlledSource::P];
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ControlledSource {
    /// What controls the source and what it drives.
    pub kind: ControlKind,
    /// The gain: no unit for [`ControlKind::Vcvs`] and [`ControlKind::Cccs`], siemens for
    /// [`ControlKind::Vccs`], ohms for [`ControlKind::Ccvs`].
    pub gain: f64,
}

/// The subcircuits of the current-controlled sources: the 0 V source `Vsense` measures the
/// current from `cp` to `cn`.
const CURRENT_CONTROLLED: [(&str, char); 2] = [("cuprite_cccs", 'F'), ("cuprite_ccvs", 'H')];

impl ControlledSource {
    /// The positive output pin.
    pub const P: &'static str = "p";
    /// The negative output pin.
    pub const N: &'static str = "n";
    /// The positive control pin.
    pub const CP: &'static str = "cp";
    /// The negative control pin.
    pub const CN: &'static str = "cn";

    /// A source of `kind` with `gain`.
    ///
    /// # Panics
    /// If `gain` is not finite.
    #[track_caller]
    pub fn new(kind: ControlKind, gain: f64) -> Self {
        let source = ControlledSource { kind, gain };
        source.validate();
        source
    }

    /// A voltage-controlled voltage source (`E`) of the voltage gain `gain`.
    ///
    /// # Panics
    /// If `gain` is not finite.
    #[track_caller]
    pub fn vcvs(gain: f64) -> Self {
        Self::new(ControlKind::Vcvs, gain)
    }

    /// A voltage-controlled current source (`G`) of the transconductance `siemens`.
    ///
    /// # Panics
    /// If `siemens` is not finite.
    #[track_caller]
    pub fn vccs(siemens: f64) -> Self {
        Self::new(ControlKind::Vccs, siemens)
    }

    /// A current-controlled current source (`F`) of the current gain `gain`.
    ///
    /// # Panics
    /// If `gain` is not finite.
    #[track_caller]
    pub fn cccs(gain: f64) -> Self {
        Self::new(ControlKind::Cccs, gain)
    }

    /// A current-controlled voltage source (`H`) of the transresistance `ohms`.
    ///
    /// # Panics
    /// If `ohms` is not finite.
    #[track_caller]
    pub fn ccvs(ohms: f64) -> Self {
        Self::new(ControlKind::Ccvs, ohms)
    }

    /// Checks the gain, also when the netlist is written (the fields are public).
    #[track_caller]
    fn validate(&self) {
        assert!(
            self.gain.is_finite(),
            "the gain of a controlled source must be finite: {}",
            self.gain
        );
    }

    fn device(&self) -> char {
        match self.kind {
            ControlKind::Vcvs => 'E',
            ControlKind::Vccs => 'G',
            ControlKind::Cccs => 'F',
            ControlKind::Ccvs => 'H',
        }
    }
}

__pin_nodes! {
    /// The nodes of the pins of a [`ControlledSource`].
    pub struct ControlledSourceNodes {
        /// The positive output pin.
        p: ControlledSource::P,
        /// The negative output pin.
        n: ControlledSource::N,
        /// The positive control pin.
        cp: ControlledSource::CP,
        /// The negative control pin.
        cn: ControlledSource::CN,
    }
}

impl Part for ControlledSource {
    type Pins = ControlledSourceNodes;

    fn ref_prefix(&self) -> String {
        self.device().to_string()
    }
    fn pin_ids(&self) -> Vec<String> {
        [Self::P, Self::N, Self::CP, Self::CN]
            .map(String::from)
            .into()
    }
    fn value(&self) -> String {
        self.validate();
        spice_number(self.gain)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let pins = [Self::P, Self::N, Self::CP, Self::CN];
        let gain = self.value();
        let device = self.device();
        let element = match CURRENT_CONTROLLED.iter().find(|(_, d)| *d == device) {
            None => SpiceElement::new(device, pins, gain),
            Some((name, _)) => {
                let text = format!(
                    ".subckt {name} p n cp cn params: gain=1\n\
                     Vsense cp cn DC 0\n\
                     {device}1 p n Vsense {{gain}}\n\
                     .ends {name}\n"
                );
                SpiceElement::new('X', pins, format!("{name} gain={gain}"))
                    .with_model(ModelSource::inline(*name, text))
            }
        };
        Some(SpicePartInfo::element(element))
    }
}

/// The model of a voltage-controlled switch (SPICE `S` with a `SW` model).
///
/// The switch turns on when the control voltage rises above `threshold + hysteresis` and off
/// when it falls below `threshold - hysteresis`. A large ratio of `off_resistance` to
/// `on_resistance` makes the switching edges harder for ngspice to converge (around 1e9 to 1e12 is
/// usually fine).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SwitchModel {
    /// The control voltage at the middle of the hysteresis, in volts (`VT`).
    pub threshold: f64,
    /// Half the width of the hysteresis, in volts (`VH`): 0 by default.
    pub hysteresis: f64,
    /// The resistance when on, in ohms (`RON`).
    pub on_resistance: f64,
    /// The resistance when off, in ohms (`ROFF`).
    pub off_resistance: f64,
}

impl SwitchModel {
    /// A switch turning on above `threshold` volts, without hysteresis.
    ///
    /// # Panics
    /// If `threshold` is not finite, or a resistance is not a positive finite number.
    #[track_caller]
    pub fn new(threshold: f64, on_resistance: f64, off_resistance: f64) -> Self {
        let model = SwitchModel {
            threshold,
            hysteresis: 0.0,
            on_resistance,
            off_resistance,
        };
        model.validate();
        model
    }

    /// The model with the half width of the hysteresis `volts`.
    ///
    /// # Panics
    /// If `volts` is negative or not finite.
    #[must_use]
    #[track_caller]
    pub fn with_hysteresis(mut self, volts: f64) -> Self {
        self.hysteresis = volts;
        self.validate();
        self
    }

    #[track_caller]
    fn validate(&self) {
        assert!(
            self.threshold.is_finite()
                && self.hysteresis.is_finite()
                && self.hysteresis >= 0.0
                && [self.on_resistance, self.off_resistance]
                    .iter()
                    .all(|r| r.is_finite() && *r > 0.0),
            "the threshold of a switch must be finite, its hysteresis not negative and its \
             resistances positive: {self:?}"
        );
    }

    /// The `.model` of the switch; inverted, it is on when the switch is off.
    fn model(&self, inverted: bool) -> (String, ModelSource) {
        self.validate();
        let threshold = if inverted {
            -self.threshold
        } else {
            self.threshold
        };
        let (name, text) = hashed_text("sw", |name| {
            format!(
                ".model {name} SW( vt={} vh={} ron={} roff={} )",
                spice_number(threshold),
                spice_number(self.hysteresis),
                spice_number(self.on_resistance),
                spice_number(self.off_resistance)
            )
        });
        (name.clone(), ModelSource::inline(name, text))
    }

    /// An `S` element switching between the pins `p` and `n`, on when the voltage from the pin
    /// `cp` to the pin `cn` is high, with its model.
    pub fn element(&self, p: &str, n: &str, cp: &str, cn: &str) -> SpiceElement {
        let (name, model) = self.model(false);
        SpiceElement::new('S', [p, n, cp, cn], name).with_model(model)
    }

    /// An `S` element switching between the pins `p` and `n`, on when the voltage from the pin
    /// `cp` to the pin `cn` is low (the normally closed contact of a changeover switch), with its
    /// model.
    pub fn normally_closed_element(&self, p: &str, n: &str, cp: &str, cn: &str) -> SpiceElement {
        // V(cn, cp) = -V(cp, cn) is above -threshold + hysteresis exactly when V(cp, cn) is
        // below threshold - hysteresis.
        let (name, model) = self.model(true);
        SpiceElement::new('S', [p, n, cn, cp], name).with_model(model)
    }
}

/// A voltage-controlled single-throw switch between the pins `p` and `n`, on when the voltage
/// from `cp` to `cn` is high ([`SwitchModel`]). The control pins draw no current.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct VoltageSwitch {
    /// The model of the switch.
    pub model: SwitchModel,
}

impl VoltageSwitch {
    /// One side of the switch.
    pub const P: &'static str = "p";
    /// The other side of the switch.
    pub const N: &'static str = "n";
    /// The positive control pin.
    pub const CP: &'static str = "cp";
    /// The negative control pin.
    pub const CN: &'static str = "cn";

    /// A switch of `model`.
    pub fn new(model: SwitchModel) -> Self {
        VoltageSwitch { model }
    }
}

__pin_nodes! {
    /// The nodes of the pins of a [`VoltageSwitch`].
    pub struct VoltageSwitchNodes {
        /// One side of the switch.
        p: VoltageSwitch::P,
        /// The other side of the switch.
        n: VoltageSwitch::N,
        /// The positive control pin.
        cp: VoltageSwitch::CP,
        /// The negative control pin.
        cn: VoltageSwitch::CN,
    }
}

impl Part for VoltageSwitch {
    type Pins = VoltageSwitchNodes;

    fn ref_prefix(&self) -> String {
        "S".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        [Self::P, Self::N, Self::CP, Self::CN]
            .map(String::from)
            .into()
    }
    fn value(&self) -> String {
        "SPST".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(self.model.element(
            Self::P,
            Self::N,
            Self::CP,
            Self::CN,
        )))
    }
}

/// A voltage-controlled changeover switch: `com` is connected to `no` when the voltage from `cp`
/// to `cn` is high, and to `nc` when it is low ([`SwitchModel`]; within the hysteresis, each
/// contact keeps its state). The control pins draw no current.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct VoltageSwitchSpdt {
    /// The model of each contact.
    pub model: SwitchModel,
}

impl VoltageSwitchSpdt {
    /// The common pin.
    pub const COM: &'static str = "com";
    /// The pin connected to `com` when the control voltage is high.
    pub const NO: &'static str = "no";
    /// The pin connected to `com` when the control voltage is low.
    pub const NC: &'static str = "nc";
    /// The positive control pin.
    pub const CP: &'static str = "cp";
    /// The negative control pin.
    pub const CN: &'static str = "cn";

    /// A switch whose contacts are of `model`.
    pub fn new(model: SwitchModel) -> Self {
        VoltageSwitchSpdt { model }
    }
}

__pin_nodes! {
    /// The nodes of the pins of a [`VoltageSwitchSpdt`].
    pub struct VoltageSwitchSpdtNodes {
        /// The common pin.
        com: VoltageSwitchSpdt::COM,
        /// The pin connected to `com` when the control voltage is high.
        no: VoltageSwitchSpdt::NO,
        /// The pin connected to `com` when the control voltage is low.
        nc: VoltageSwitchSpdt::NC,
        /// The positive control pin.
        cp: VoltageSwitchSpdt::CP,
        /// The negative control pin.
        cn: VoltageSwitchSpdt::CN,
    }
}

impl Part for VoltageSwitchSpdt {
    type Pins = VoltageSwitchSpdtNodes;

    fn ref_prefix(&self) -> String {
        "S".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        [Self::COM, Self::NO, Self::NC, Self::CP, Self::CN]
            .map(String::from)
            .into()
    }
    fn value(&self) -> String {
        "SPDT".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::elements([
            self.model
                .element(Self::COM, Self::NO, Self::CP, Self::CN)
                .with_suffix("NO"),
            self.model
                .normally_closed_element(Self::COM, Self::NC, Self::CP, Self::CN)
                .with_suffix("NC"),
        ]))
    }
}

/// The model of a diode (SPICE `D` with a `D` model), given by its parameters. Parameters not
/// set have ngspice's defaults (`IS=1e-14`, `N=1`, no series resistance, capacitance or
/// breakdown).
///
/// Each setter replaces an earlier value of the same parameter. Parameters without a setter go
/// through [`DiodeModel::param`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiodeModel {
    /// The parameters in order.
    params: Vec<(String, f64)>,
}

impl DiodeModel {
    /// A model with ngspice's defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// The saturation current in amperes (`IS`).
    ///
    /// # Panics
    /// If `amperes` is not finite.
    #[must_use]
    #[track_caller]
    pub fn saturation_current(self, amperes: f64) -> Self {
        self.param("IS", amperes)
    }

    /// The emission coefficient (`N`).
    ///
    /// # Panics
    /// If `n` is not finite.
    #[must_use]
    #[track_caller]
    pub fn emission_coefficient(self, n: f64) -> Self {
        self.param("N", n)
    }

    /// The series resistance in ohms (`RS`).
    ///
    /// # Panics
    /// If `ohms` is not finite.
    #[must_use]
    #[track_caller]
    pub fn series_resistance(self, ohms: f64) -> Self {
        self.param("RS", ohms)
    }

    /// The zero-bias junction capacitance in farads (`CJO`).
    ///
    /// # Panics
    /// If `farads` is not finite.
    #[must_use]
    #[track_caller]
    pub fn junction_capacitance(self, farads: f64) -> Self {
        self.param("CJO", farads)
    }

    /// The transit time in seconds (`TT`), which makes the reverse recovery.
    ///
    /// # Panics
    /// If `seconds` is not finite.
    #[must_use]
    #[track_caller]
    pub fn transit_time(self, seconds: f64) -> Self {
        self.param("TT", seconds)
    }

    /// The reverse breakdown voltage in volts (`BV`, positive), e.g. of a Zener diode.
    ///
    /// # Panics
    /// If `volts` is not finite.
    #[must_use]
    #[track_caller]
    pub fn breakdown_voltage(self, volts: f64) -> Self {
        self.param("BV", volts)
    }

    /// The current at the breakdown voltage in amperes (`IBV`).
    ///
    /// # Panics
    /// If `amperes` is not finite.
    #[must_use]
    #[track_caller]
    pub fn breakdown_current(self, amperes: f64) -> Self {
        self.param("IBV", amperes)
    }

    /// Any parameter of ngspice's diode model, e.g. `param("VJ", 0.7)`.
    ///
    /// # Panics
    /// If `name` is not made of ASCII letters, digits and `_`, or `value` is not finite.
    #[must_use]
    #[track_caller]
    pub fn param(mut self, name: &str, value: f64) -> Self {
        assert!(
            is_identifier(name),
            "a parameter name may only contain ASCII letters, digits and '_': {name:?}"
        );
        assert!(
            value.is_finite(),
            "the parameter {name} of a diode must be finite: {value}"
        );
        set_named(&mut self.params, name, value);
        self
    }

    /// The parameters set, in order.
    pub fn params(&self) -> &[(String, f64)] {
        &self.params
    }

    /// A `D` element from the pin `anode` to the pin `cathode`, with its model.
    pub fn element(&self, anode: &str, cathode: &str) -> SpiceElement {
        let (name, text) = hashed_text("d", |name| {
            let mut text = format!(".model {name} D(");
            for (param, value) in &self.params {
                let _ = write!(text, " {param}={}", spice_number(*value));
            }
            text.push_str(" )");
            text
        });
        SpiceElement::new('D', [anode, cathode], name.clone())
            .with_model(ModelSource::inline(name, text))
    }
}

/// A diode with the pins `a` (anode) and `k` (cathode) and a model given by values.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Diode {
    /// The model of the diode.
    pub model: DiodeModel,
}

impl Diode {
    /// The anode.
    pub const A: &'static str = "a";
    /// The cathode.
    pub const K: &'static str = "k";

    /// A diode of `model`.
    pub fn new(model: DiodeModel) -> Self {
        Diode { model }
    }
}

__pin_nodes! {
    /// The nodes of the pins of a [`Diode`].
    pub struct DiodeNodes {
        /// The anode.
        a: Diode::A,
        /// The cathode.
        k: Diode::K,
    }
}

impl Part for Diode {
    type Pins = DiodeNodes;

    fn ref_prefix(&self) -> String {
        "D".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::A.into(), Self::K.into()]
    }
    fn value(&self) -> String {
        "diode".into()
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(self.model.element(Self::A, Self::K)))
    }
}

/// SPICE lines written in place that simulate a part, without a model library: the body of a
/// subcircuit whose ports are the pins, so the lines name the nodes by the pin IDs. It is given to a
/// part with [`PartExt::with_behavioral`](crate::parts::PartExt::with_behavioral), which also takes
/// the lines alone, or is the model of a [`Behavioral`].
///
/// The body may hold any elements (behavioral sources `B`, controlled sources, `R`, `C`, ...)
/// and `.model` lines; its element and internal node names are local to the subcircuit. The
/// subcircuit is named after its definition (`cuprite_behavioral_<hash>`), so instances with the
/// same lines share it.
///
/// ```
/// use cuprite_wire::{
///     basic::Inductor0603, circuit::CircuitBuilder, parts::PartExt, spice::devices::BehavioralModel,
/// };
///
/// // An inductor with its series resistance, a parameter.
/// let model = BehavioralModel::new(["L1 1 a 10u", "R1 a 2 {dcr}"]).with_param("dcr", "6.8m");
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// c.instantiate_part(Inductor0603::new("10u").with_behavioral(model));
/// ```
///
/// A pin that no line names, also because its name is misspelled in the lines, is not in the
/// model: if the circuit connects it to a simulated part, `to_spice` warns
/// ([`CircuitWarningKind::UnusedPinsConnected`](crate::error::CircuitWarningKind::UnusedPinsConnected)),
/// unless it is given to [`BehavioralModel::with_ignored_pins`]. A name counts wherever it is a word
/// of a line, in any case, except as the name of an element or in a comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehavioralModel {
    lines: Vec<String>,
    params: Vec<(String, String)>,
    ignored_pins: Vec<String>,
}

impl BehavioralModel {
    /// The model with the subcircuit body `lines`. They are checked when the model is given to a part.
    pub fn new<L: Into<String>>(lines: impl IntoIterator<Item = L>) -> Self {
        BehavioralModel {
            lines: lines.into_iter().map(Into::into).collect(),
            params: Vec::new(),
            ignored_pins: Vec::new(),
        }
    }

    /// The model with the parameter `name` of the subcircuit, used in the lines as `{name}`. It is
    /// `default` unless an instance sets it with
    /// [`PartExt::with_spice_params`](crate::parts::PartExt::with_spice_params). Setting a parameter
    /// again replaces its default.
    ///
    /// # Panics
    /// If `name` is not made of ASCII letters, digits and `_`, or `default` is not one token that
    /// can be written in a deck.
    #[must_use]
    #[track_caller]
    pub fn with_param(mut self, name: &str, default: impl Into<String>) -> Self {
        let default = default.into();
        if let Err(message) = check_param(name, &default) {
            panic!("{message}");
        }
        set_named(&mut self.params, name, default);
        self
    }

    /// Declares pins that the circuit may connect although no line names them (see
    /// [`SpicePartInfo::with_ignored_pins`]). Their IDs may have characters that a line cannot name.
    #[must_use]
    pub fn with_ignored_pins<S: Into<String>>(mut self, pins: impl IntoIterator<Item = S>) -> Self {
        self.ignored_pins.extend(pins.into_iter().map(Into::into));
        self
    }

    /// Checks the lines, and that they can name each of `pins` that is not ignored.
    #[track_caller]
    pub(crate) fn assert_valid(&self, pins: &[String]) {
        assert!(
            !pins.is_empty() && !self.lines.is_empty(),
            "a behavioral model needs a pin and a line"
        );
        let named: Vec<&String> = (pins.iter())
            .filter(|pin| !self.ignored_pins.contains(pin))
            .collect();
        for (i, pin) in named.iter().enumerate() {
            assert!(
                is_identifier(pin),
                "a pin of a behavioral model may only contain ASCII letters, digits and '_': \
                 {pin:?} (give the pin another ID, with `pins` in `kicad_part!`, or declare it with \
                 `with_ignored_pins`)"
            );
            assert!(
                *pin != "0",
                "the pin name \"0\" would be the ground in ngspice"
            );
            assert!(
                !named[..i].iter().any(|p| p.eq_ignore_ascii_case(pin)),
                "the pin {pin:?} is given twice"
            );
        }
        for line in &self.lines {
            assert!(
                !line.chars().any(char::is_control),
                "a line of a behavioral model contains a line break: {line:?}"
            );
            let first = line.split_whitespace().next().unwrap_or_default();
            assert!(
                !(first.eq_ignore_ascii_case(".ends") || first.eq_ignore_ascii_case(".end")),
                "a line of a behavioral model ends the subcircuit: {line:?}"
            );
        }
        assert!(
            !self.ports(pins).is_empty(),
            "no line of a behavioral model names a pin of the part (its pins are {})",
            pins.join(", ")
        );
    }

    /// The pins of `pins` that a line names, which are the ports of the subcircuit.
    fn ports<'a>(&self, pins: &'a [String]) -> Vec<&'a String> {
        let words: HashSet<String> = (self.lines.iter()).flat_map(|line| words(line)).collect();
        pins.iter()
            .filter(|pin| {
                is_identifier(pin) && *pin != "0" && words.contains(&pin.to_ascii_lowercase())
            })
            .collect()
    }

    /// The name and the definition of the subcircuit with the ports `ports`.
    fn subcircuit(&self, ports: &[&String]) -> (String, String) {
        hashed_text("behavioral", |name| {
            let mut text = format!(".subckt {name}");
            for port in ports {
                let _ = write!(text, " {port}");
            }
            if !self.params.is_empty() {
                text.push_str(" params:");
                for (param, value) in &self.params {
                    let _ = write!(text, " {param}={value}");
                }
            }
            text.push('\n');
            for line in &self.lines {
                text.push_str(line);
                text.push('\n');
            }
            let _ = writeln!(text, ".ends {name}");
            text
        })
    }

    /// The SPICE description of a part with the pins `pins`. Those no line names are declared as
    /// unused.
    pub(crate) fn spice(&self, pins: &[String]) -> SpicePartInfo {
        let ports = self.ports(pins);
        let (name, text) = self.subcircuit(&ports);
        let unused = pins.iter().filter(|pin| !ports.contains(pin)).cloned();
        SpicePartInfo::element(
            SpiceElement::new('X', ports.iter().copied(), name.clone())
                .with_model(ModelSource::inline(name, text)),
        )
        .with_unused_pins(unused)
        .with_ignored_pins(self.ignored_pins.iter().cloned())
    }
}

/// The words of `line` that may be nodes, in lowercase: without comments and the name of the
/// element. A `.` is part of a word, so that `1.5` is not the pin `1`, and so is the sign of an exponent, so that
/// `1e-3` is not the pin `3`.
fn words(line: &str) -> Vec<String> {
    if is_comment_line(line) {
        return Vec::new();
    }
    let line = strip_comment(line).trim_start();
    let nodes = if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
        (line.split_once(char::is_whitespace)).map_or("", |(_, rest)| rest)
    } else {
        line
    };
    let mut words = vec![String::new()];
    for c in nodes.chars().map(|c| c.to_ascii_lowercase()) {
        let word = words.last_mut().expect("there is one from the start");
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || (is_sign(c) && ends_in_e(word)) {
            word.push(c);
        } else if !word.is_empty() {
            words.push(String::new());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn is_sign(c: char) -> bool {
    c == '+' || c == '-'
}

/// Whether `word`, in lowercase, is a number up to the `e` of its exponent.
fn ends_in_e(word: &str) -> bool {
    word.strip_suffix('e').is_some_and(|number| {
        number.contains(|c: char| c.is_ascii_digit())
            && number.chars().all(|c| c.is_ascii_digit() || c == '.')
    })
}

impl<L: Into<String>, const N: usize> From<[L; N]> for BehavioralModel {
    fn from(lines: [L; N]) -> Self {
        BehavioralModel::new(lines)
    }
}

impl<L: Into<String>> From<Vec<L>> for BehavioralModel {
    fn from(lines: Vec<L>) -> Self {
        BehavioralModel::new(lines)
    }
}

impl<L: Into<String> + Clone> From<&[L]> for BehavioralModel {
    fn from(lines: &[L]) -> Self {
        BehavioralModel::new(lines.iter().cloned())
    }
}

/// A part for test benches that has only a [`BehavioralModel`]: the pins and the SPICE lines that
/// simulate it. For a part that has KiCad information, give the lines to
/// [`PartExt::with_behavioral`](crate::parts::PartExt::with_behavioral) instead.
///
/// ```
/// use cuprite_wire::{circuit::CircuitBuilder, spice::devices::Behavioral};
///
/// // A buffer with the gain `k`, driving `out` through 10 ohms.
/// let buffer = Behavioral::new(
///     ["inp", "out", "ref"],
///     ["B1 int ref V = {k} * V(inp, ref)", "R1 int out 10"],
/// )
/// .with_param("k", "2");
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// let b = c.instantiate_part(buffer);
/// # let _ = b["out"];
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behavioral {
    pins: Vec<String>,
    model: BehavioralModel,
}

impl Behavioral {
    /// A part with the pins `pins`, simulated by the subcircuit body `lines` (see
    /// [`BehavioralModel`]).
    ///
    /// # Panics
    /// If there is no pin or no line, no line names a pin, a pin name is not made of ASCII letters,
    /// digits and `_`, is `0` (the ground) or is given twice (case-insensitively), or a line contains
    /// a line break or ends the subcircuit (`.ends`, `.end`).
    #[track_caller]
    pub fn new<P: Into<String>, L: Into<String>>(
        pins: impl IntoIterator<Item = P>,
        lines: impl IntoIterator<Item = L>,
    ) -> Self {
        let pins: Vec<String> = pins.into_iter().map(Into::into).collect();
        let model = BehavioralModel::new(lines);
        model.assert_valid(&pins);
        Behavioral { pins, model }
    }

    /// The part with the parameter `name` of the subcircuit, `default` unless an instance sets
    /// it (see [`BehavioralModel::with_param`]).
    ///
    /// # Panics
    /// If `name` is not made of ASCII letters, digits and `_`, or `default` is not one token that
    /// can be written in a deck.
    #[must_use]
    #[track_caller]
    pub fn with_param(mut self, name: &str, default: impl Into<String>) -> Self {
        self.model = self.model.with_param(name, default);
        self
    }

    /// Declares pins that the circuit may connect although no line names them (see
    /// [`BehavioralModel::with_ignored_pins`]).
    #[must_use]
    pub fn with_ignored_pins<S: Into<String>>(mut self, pins: impl IntoIterator<Item = S>) -> Self {
        self.model = self.model.with_ignored_pins(pins);
        self
    }

    /// The name and the definition of the subcircuit.
    fn subcircuit(&self) -> (String, String) {
        self.model.subcircuit(&self.model.ports(&self.pins))
    }
}

impl Part for Behavioral {
    type Pins = PartNodes;

    fn ref_prefix(&self) -> String {
        "B".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        self.pins.clone()
    }
    fn value(&self) -> String {
        self.subcircuit().0
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(self.model.spice(&self.pins))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_controlled_sources() {
        let e = ControlledSource::vcvs(3.0).spice().unwrap();
        assert_eq!(
            e,
            SpicePartInfo::element(SpiceElement::new('E', ["p", "n", "cp", "cn"], "3"))
        );
        assert_eq!(ControlledSource::vccs(1e-3).ref_prefix(), "G");
        let SpicePartInfo::Elements { elements, .. } =
            ControlledSource::cccs(10.0).spice().unwrap()
        else {
            unreachable!()
        };
        assert_eq!(elements[0].device, 'X');
        assert_eq!(elements[0].args, "cuprite_cccs gain=10");
        assert_eq!(
            elements[0].models,
            [ModelSource::inline(
                "cuprite_cccs",
                ".subckt cuprite_cccs p n cp cn params: gain=1\n\
                 Vsense cp cn DC 0\n\
                 F1 p n Vsense {gain}\n\
                 .ends cuprite_cccs\n"
            )]
        );
        assert_eq!(ControlledSource::ccvs(500.0).ref_prefix(), "H");
    }

    #[test]
    #[should_panic(expected = "the gain of a controlled source must be finite")]
    fn test_controlled_source_nan() {
        ControlledSource::vcvs(f64::NAN);
    }

    #[test]
    fn test_switch_models() {
        let model = SwitchModel::new(1.0, 1.0, 1e9).with_hysteresis(0.1);
        let on = model.element("p", "n", "cp", "cn");
        let ModelSource::Inline { name, text, .. } = &on.models[0] else {
            unreachable!()
        };
        assert!(name.starts_with("cuprite_sw_"), "{name}");
        assert_eq!(on.args, *name);
        assert_eq!(
            *text,
            format!(".model {name} SW( vt=1 vh=0.1 ron=1 roff=1e9 )")
        );
        let off = model.normally_closed_element("p", "n", "cp", "cn");
        assert_eq!(off.nodes, ["p", "n", "cn", "cp"]);
        let ModelSource::Inline { text, .. } = &off.models[0] else {
            unreachable!()
        };
        assert!(text.contains("vt=-1 vh=0.1"), "{text}");
        // Equal models share the name.
        assert_eq!(SwitchModel::new(1.0, 1.0, 1e9).with_hysteresis(0.1), model);
        assert_eq!(
            SwitchModel::new(1.0, 1.0, 1e9)
                .with_hysteresis(0.1)
                .element("a", "b", "c", "d")
                .args,
            on.args
        );
    }

    #[test]
    #[should_panic(expected = "its resistances positive")]
    fn test_switch_zero_resistance() {
        SwitchModel::new(1.0, 0.0, 1e9);
    }

    #[test]
    fn test_diode_model() {
        let model = DiodeModel::new()
            .saturation_current(1e-14)
            .emission_coefficient(1.5)
            .param("is", 2e-14);
        assert_eq!(model.params(), [("IS".into(), 2e-14), ("N".into(), 1.5)]);
        let element = Diode::new(model).spice().unwrap();
        let SpicePartInfo::Elements { elements, .. } = element else {
            unreachable!()
        };
        let ModelSource::Inline { name, text, .. } = &elements[0].models[0] else {
            unreachable!()
        };
        assert_eq!(elements[0].nodes, ["a", "k"]);
        assert_eq!(*text, format!(".model {name} D( IS=2e-14 N=1.5 )"));
        assert_ne!(
            DiodeModel::new().element("a", "k").args,
            elements[0].args,
            "different models have different names"
        );
    }

    #[test]
    fn test_behavioral() {
        let part =
            Behavioral::new(["inp", "out"], ["B1 out 0 V = {k} * V(inp)"]).with_param("k", "2");
        let (name, text) = part.subcircuit();
        assert!(name.starts_with("cuprite_behavioral_"), "{name}");
        assert_eq!(
            text,
            format!(
                ".subckt {name} inp out params: k=2\nB1 out 0 V = {{k}} * V(inp)\n.ends {name}\n"
            )
        );
        assert_ne!(part.with_param("k", "3").subcircuit().0, name);
    }

    #[test]
    #[should_panic(expected = "would be the ground in ngspice")]
    fn test_behavioral_ground_pin() {
        Behavioral::new(["in", "0"], ["R1 in 0 1k"]);
    }

    #[test]
    #[should_panic(expected = "no line of a behavioral model names a pin of the part")]
    fn test_behavioral_without_a_pin() {
        Behavioral::new(["in"], ["R1 inn 0 1k"]);
    }

    /// Only the pins that a line names are ports.
    #[test]
    fn test_behavioral_ports() {
        let ports = |pins: &[&str], lines: &[&str]| {
            let pins: Vec<String> = pins.iter().map(|pin| pin.to_string()).collect();
            let model = BehavioralModel::from(lines);
            let ports = model.ports(&pins).into_iter().cloned();
            ports.collect::<Vec<_>>()
        };
        for (line, expected) in [
            ("R1 1 0 1k", vec!["1"]),
            ("R2 1 0 2.2", vec!["1"]),
            ("B1 x 0 V={k}*V(INP,ref)", vec!["inp", "ref"]),
            ("+ inp 0 1k", vec!["inp"]),
            (".ic v(inp)=5", vec!["inp"]),
            // A value that is the same word as a pin counts as the pin.
            ("R1 inp 0 2", vec!["2", "inp"]),
            ("inp 1 0 1k", vec!["1"]),
            ("* inp", vec![]),
            ("R1 1 0 1k ; inp", vec!["1"]),
            ("R1 1 0 1k $ inp", vec!["1"]),
            ("R1 inp_a 0 1k", vec![]),
            // The exponent of a number is a part of it, but an operator is not.
            ("G1 inp 0 ref 0 1e-2", vec!["inp", "ref"]),
            ("G1 inp 0 ref 0 {1.5E+2}", vec!["inp", "ref"]),
            ("B1 inp 0 V={k1e-2}", vec!["2", "inp"]),
            ("B1 inp 0 V={3-2}", vec!["2", "inp"]),
        ] {
            assert_eq!(
                ports(&["1", "2", "inp", "ref"], &[line]),
                expected,
                "{line}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "ends the subcircuit")]
    fn test_behavioral_ends() {
        Behavioral::new(["a"], ["R1 a 0 1k", ".ends"]);
    }
}
