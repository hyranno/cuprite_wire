#![doc = include_str!("../README.md")]
#![warn(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::format_push_string
)]

mod lex;
mod lookup;
mod number;
mod parse;
pub mod spice;

use std::fmt;

pub use lookup::LookupError;
pub use parse::{parse, parse_bytes};

/// The contents of an IBIS file.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IbisFile {
    /// The keywords describing the file.
    pub header: Header,
    /// The `[Component]`s, in the order of the file.
    pub components: Vec<Component>,
    /// The `[Model]`s, in the order of the file.
    pub models: Vec<Model>,
    /// The `[Model Selector]`s, which pins may name instead of a model, in the order of the
    /// file.
    pub model_selectors: Vec<ModelSelector>,
    /// The keywords and subparameters that were skipped, in order ([`Model::skipped`] has those of
    /// a model).
    pub skipped: Vec<Skipped>,
}

impl IbisFile {
    /// The component with the name.
    pub fn component(&self, name: &str) -> Option<&Component> {
        self.components.iter().find(|c| c.name == name)
    }

    /// The model with the name.
    pub fn model(&self, name: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.name == name)
    }

    /// The `[Model Selector]` with the name.
    pub fn model_selector(&self, name: &str) -> Option<&ModelSelector> {
        self.model_selectors.iter().find(|s| s.name == name)
    }

    /// The model that a pin naming `name` uses: the `[Model]` of the name, or one of the models of
    /// the `[Model Selector]` of the name, `choice` or else the first one (its default).
    ///
    /// # Errors
    /// If the file has neither a model nor a selector of the name, or `choice` is neither one of
    /// the models of the selector nor (for a model) its name.
    pub fn pin_model(&self, name: &str, choice: Option<&str>) -> Result<&Model, ModelLookupError> {
        let chosen = if let Some(selector) = self.model_selector(name) {
            match choice {
                Some(choice) => {
                    selector
                        .option(choice)
                        .ok_or_else(|| ModelLookupError::NotSelectable {
                            name: name.to_string(),
                            choice: choice.to_string(),
                        })?;
                    choice
                }
                None => selector.default_model(),
            }
        } else {
            if let Some(choice) = choice.filter(|&c| c != name) {
                return Err(ModelLookupError::NotSelectable {
                    name: name.to_string(),
                    choice: choice.to_string(),
                });
            }
            name
        };
        // The parser checks that the models of a selector exist.
        self.model(chosen)
            .ok_or_else(|| ModelLookupError::NoModel(chosen.to_string()))
    }
}

/// The reason [`IbisFile::pin_model`] has no model.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModelLookupError {
    /// The file has no `[Model]` or `[Model Selector]` of the name.
    NoModel(String),
    /// The choice is not one of the models of the selector (or not the model) of the name.
    NotSelectable {
        /// The model or selector.
        name: String,
        /// The model asked for.
        choice: String,
    },
}

impl fmt::Display for ModelLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelLookupError::NoModel(name) => {
                write!(f, "the file has no [Model] or [Model Selector] `{name}`")
            }
            ModelLookupError::NotSelectable { name, choice } => {
                write!(f, "`{choice}` is not a model of `{name}`")
            }
        }
    }
}

impl std::error::Error for ModelLookupError {}

/// A `[Model Selector]`: a name that pins use in place of a model, standing for one of several
/// models, such as the drive strengths of a programmable buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModelSelector {
    /// The name after `[Model Selector]`.
    pub name: String,
    /// The models to choose from, in the order of the file; there is at least one, and the
    /// first is the default.
    pub options: Vec<SelectorOption>,
}

impl ModelSelector {
    /// The name of the default model: the first one.
    pub fn default_model(&self) -> &str {
        &self.options[0].model
    }

    /// The option of the model with the name.
    pub fn option(&self, model: &str) -> Option<&SelectorOption> {
        self.options.iter().find(|o| o.model == model)
    }
}

/// A model of a [`ModelSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SelectorOption {
    /// The name of the `[Model]`.
    pub model: String,
    /// The description of the model, for a user to choose it (empty if the file has none).
    pub description: String,
}

/// The keywords describing the file itself.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Header {
    /// The version of the specification the file follows (`[IBIS Ver]`, e.g. `"5.0"`).
    pub ibis_ver: String,
    /// The comment character in effect at the end of the file (`|` unless `[Comment Char]`
    /// changed it).
    pub comment_char: char,
    /// `[File Name]`.
    pub file_name: Option<String>,
    /// `[File Rev]`.
    pub file_rev: Option<String>,
    /// `[Date]`, as written.
    pub date: Option<String>,
    /// `[Source]`, with its lines joined by `\n` (as are the texts below).
    pub source: Option<String>,
    /// `[Notes]`.
    pub notes: Option<String>,
    /// `[Disclaimer]`.
    pub disclaimer: Option<String>,
    /// `[Copyright]`.
    pub copyright: Option<String>,
}

/// A `[Component]`: a device and its pins.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Component {
    /// The name after `[Component]`.
    pub name: String,
    /// `[Manufacturer]`.
    pub manufacturer: Option<String>,
    /// `[Package]` (all `None` when absent).
    pub package: Package,
    /// The rows of `[Pin]`, in order.
    pub pins: Vec<Pin>,
    /// The rows of `[Diff Pin]`: the differential pairs, in order.
    pub diff_pins: Vec<DiffPin>,
    /// The rows of `[Series Pin Mapping]`: the series models between pins, in order.
    pub series_pin_mappings: Vec<SeriesPinMapping>,
}

impl Component {
    /// The pin with the name (pin number).
    pub fn pin(&self, name: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.name == name)
    }

    /// The differential pair of the pin, which is either its non-inverting or its inverting pin.
    pub fn diff_pin(&self, pin: &str) -> Option<&DiffPin> {
        self.diff_pins
            .iter()
            .find(|d| d.pin == pin || d.inv_pin == pin)
    }

    /// The first row of `[Series Pin Mapping]` between the two pins, in either order. The
    /// specification allows several rows for the same pins, whose models are in parallel;
    /// [`IbisFile::series_model`] is an error for them.
    pub fn series_pin_mapping(&self, pin1: &str, pin2: &str) -> Option<&SeriesPinMapping> {
        self.series_pin_mappings
            .iter()
            .find(|m| m.joins(pin1, pin2))
    }
}

/// A row of `[Diff Pin]`: two pins of a component that form a differential pair. Each pin keeps
/// the model of its row of `[Pin]`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DiffPin {
    /// The non-inverting pin.
    pub pin: String,
    /// The inverting pin.
    pub inv_pin: String,
    /// The differential voltage threshold of a receiver, in volts (`None` for `NA`), as written:
    /// [`DiffPin::threshold`] is the one to use.
    pub vdiff: Option<f64>,
    /// The delay of the non-inverting pin after the inverting one when driving, in seconds (negative
    /// if the non-inverting pin switches first), as written but for a `tdelay_typ` of `NA`, which is
    /// 0. `None` when all three are `NA` or absent. [`DiffPin::delay`] is the one to use.
    pub tdelay: Option<TypMinMax<f64>>,
}

impl DiffPin {
    /// The threshold that the specification assumes for a receiver when `vdiff` is `NA`, in volts.
    pub const DEFAULT_VDIFF: f64 = 0.2;

    /// The differential voltage threshold of a receiver, in volts: the input is high above it and low
    /// below its negative. It is `vdiff` without its sign, or [`DiffPin::DEFAULT_VDIFF`] for `NA`.
    pub fn threshold(&self) -> f64 {
        self.vdiff.map_or(Self::DEFAULT_VDIFF, f64::abs)
    }

    /// The delay of the non-inverting pin after the inverting one at the corner when driving, in
    /// seconds. As the specification says, `NA` is 0 as `tdelay_typ` and `tdelay_min`, and the
    /// typical delay as `tdelay_max`.
    pub fn delay(&self, corner: Corner) -> f64 {
        self.tdelay.map_or(0.0, |t| match corner {
            Corner::Min => t.min.unwrap_or(0.0),
            _ => t.get(corner),
        })
    }
}

/// A row of `[Series Pin Mapping]`: a `Series` or `Series_switch` model between two pins.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SeriesPinMapping {
    /// The first pin.
    pub pin1: String,
    /// The second pin.
    pub pin2: String,
    /// The name of the model.
    pub model: String,
    /// `function_table_group` of a series switch, if given.
    pub function_table_group: Option<String>,
}

impl SeriesPinMapping {
    /// Whether it is between the two pins, in either order.
    fn joins(&self, pin1: &str, pin2: &str) -> bool {
        (self.pin1 == pin1 && self.pin2 == pin2) || (self.pin1 == pin2 && self.pin2 == pin1)
    }
}

/// The default package parasitics of a component (`[Package]`), for pins without their own.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Package {
    /// `R_pkg`, in ohms.
    pub r_pkg: Option<TypMinMax<f64>>,
    /// `L_pkg`, in henries.
    pub l_pkg: Option<TypMinMax<f64>>,
    /// `C_pkg`, in farads.
    pub c_pkg: Option<TypMinMax<f64>>,
}

/// A row of `[Pin]`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Pin {
    /// The pin name, usually the pin number.
    pub name: String,
    /// The name of the signal on the pin.
    pub signal_name: String,
    /// What the pin connects to.
    pub model: PinModel,
    /// The resistance of this pin, in ohms, overriding `R_pkg` (`None` when absent or `NA`).
    pub r_pin: Option<f64>,
    /// The inductance of this pin, in henries, overriding `L_pkg`.
    pub l_pin: Option<f64>,
    /// The capacitance of this pin, in farads, overriding `C_pkg`.
    pub c_pin: Option<f64>,
}

/// What a pin connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinModel {
    /// A power supply pin (`POWER`).
    Power,
    /// A ground pin (`GND`).
    Gnd,
    /// A pin without connection (`NC`).
    Nc,
    /// A [`Model`] or a `[Model Selector]`, by name.
    Named(String),
}

/// A `[Model]`: the electrical behavior of a buffer.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Model {
    /// The name after `[Model]`.
    pub name: String,
    /// `Model_type`.
    pub model_type: ModelType,
    /// `Polarity`.
    pub polarity: Option<Polarity>,
    /// `Enable`.
    pub enable: Option<Enable>,
    /// `Vinl`: the highest input voltage read as low, in volts.
    pub vinl: Option<f64>,
    /// `Vinh`: the lowest input voltage read as high, in volts.
    pub vinh: Option<f64>,
    /// `Vmeas`: the voltage at which the timing is measured, in volts.
    pub vmeas: Option<f64>,
    /// `Vref`: the voltage the timing test load connects to, in volts.
    pub vref: Option<f64>,
    /// `Cref`: the capacitance of the timing test load, in farads.
    pub cref: Option<f64>,
    /// `Rref`: the resistance of the timing test load, in ohms.
    pub rref: Option<f64>,
    /// `C_comp`: the die capacitance, in farads. Without `C_comp`, the sum of `C_comp_pullup`,
    /// `C_comp_pulldown`, `C_comp_power_clamp` and `C_comp_gnd_clamp` (the parts of the die
    /// capacitance to each rail, which the model then holds as one capacitance to ground).
    /// `[C Comp Corner]`, if the model has it, replaces all of these with its own.
    pub c_comp: Option<TypMinMax<f64>>,
    /// `[Temperature Range]`, in degrees Celsius.
    pub temperature_range: Option<TypMinMax<f64>>,
    /// `[Voltage Range]`: the supply voltage, when the references below are absent, in volts.
    pub voltage_range: Option<TypMinMax<f64>>,
    /// `[Pullup Reference]`, in volts.
    pub pullup_reference: Option<TypMinMax<f64>>,
    /// `[Pulldown Reference]`, in volts.
    pub pulldown_reference: Option<TypMinMax<f64>>,
    /// `[POWER Clamp Reference]`, in volts.
    pub power_clamp_reference: Option<TypMinMax<f64>>,
    /// `[GND Clamp Reference]`, in volts.
    pub gnd_clamp_reference: Option<TypMinMax<f64>>,
    /// `[Pullup]`. Its voltages, like those of `[POWER Clamp]`, are relative to the reference
    /// (the supply voltage minus the pin voltage); those of `[Pulldown]` and `[GND Clamp]` are
    /// relative to ground.
    pub pullup: Option<IvTable>,
    /// `[Pulldown]`.
    pub pulldown: Option<IvTable>,
    /// `[GND Clamp]`.
    pub gnd_clamp: Option<IvTable>,
    /// `[POWER Clamp]`.
    pub power_clamp: Option<IvTable>,
    /// `[Rgnd]`: the resistance of a terminator from the die to `[GND Clamp Reference]`, in
    /// ohms.
    pub rgnd: Option<TypMinMax<f64>>,
    /// `[Rpower]`: the resistance of a terminator from the die to `[POWER Clamp Reference]`, in
    /// ohms.
    pub rpower: Option<TypMinMax<f64>>,
    /// `[Rac]`: the resistance of the AC termination of a terminator (in series with `[Cac]`
    /// from the die to `[GND Clamp Reference]`), in ohms.
    pub rac: Option<TypMinMax<f64>>,
    /// `[Cac]`: the capacitance of the AC termination, in farads.
    pub cac: Option<TypMinMax<f64>>,
    /// `[Ramp]`.
    pub ramp: Option<Ramp>,
    /// The `[Rising Waveform]`s, in the order of the file.
    pub rising_waveforms: Vec<Waveform>,
    /// The `[Falling Waveform]`s, in the order of the file.
    pub falling_waveforms: Vec<Waveform>,
    /// `[Model Spec]`: the values of the model that depend on the corner.
    pub model_spec: ModelSpec,
    /// The elements of a `Series` model (all `None` for the other types).
    pub series: SeriesElements,
    /// The keywords and subparameters of the model that were skipped, in order. They are in
    /// [`IbisFile::skipped`] too.
    pub skipped: Vec<Skipped>,
}

/// The passive elements of a `Series` model between its two pins, which are in parallel:
/// `[R Series]`, `[L Series]` in series with `[Rl Series]`, and `[C Series]` in series with
/// `[Lc Series]` and `[Rc Series]`. `None` leaves the element out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct SeriesElements {
    /// `[R Series]`, in ohms.
    pub r: Option<TypMinMax<f64>>,
    /// `[L Series]`, in henries.
    pub l: Option<TypMinMax<f64>>,
    /// `[Rl Series]`: the resistance in series with `[L Series]`, in ohms.
    pub rl: Option<TypMinMax<f64>>,
    /// `[C Series]`, in farads.
    pub c: Option<TypMinMax<f64>>,
    /// `[Lc Series]`: the inductance in series with `[C Series]`, in henries.
    pub lc: Option<TypMinMax<f64>>,
    /// `[Rc Series]`: the resistance in series with `[C Series]`, in ohms.
    pub rc: Option<TypMinMax<f64>>,
    /// Whether the model has `[Series Current]` or `[Series MOSFET]`, which are not read.
    pub nonlinear: bool,
}

impl Model {
    /// The skipped keywords that describe behavior of the buffer, so that a simulation without
    /// them may differ from the device: `[C Comp Model]`, `[Add Submodel]`, `[Driver Schedule]`,
    /// `[Receiver Thresholds]`, `[External Model]`, `[Composite Current]`, `[ISSO PU]` and
    /// `[ISSO PD]`. Each is given once, as spelled here. The others of [`Model::skipped`], such as
    /// measurement conditions, are left out.
    pub fn unsupported_keywords(&self) -> Vec<&'static str> {
        const KEYWORDS: [&str; 8] = [
            "[C Comp Model]",
            "[Add Submodel]",
            "[Driver Schedule]",
            "[Receiver Thresholds]",
            "[External Model]",
            "[Composite Current]",
            "[ISSO PU]",
            "[ISSO PD]",
        ];
        let written = |s: &Skipped| {
            let name = s.name.strip_prefix('[')?.strip_suffix(']')?;
            Some(lex::normalize(name))
        };
        let skipped: Vec<String> = self.skipped.iter().filter_map(written).collect();
        KEYWORDS
            .into_iter()
            .filter(|k| skipped.contains(&lex::normalize(&k[1..k.len() - 1])))
            .collect()
    }

    /// The input thresholds (low, high) at the corner: `Vinl` and `Vinh` of `[Model Spec]`, or
    /// else of the model, or else the defaults of the specification for the model type
    /// ([`ModelType::default_thresholds`]). `None` if one is still missing.
    pub fn thresholds(&self, corner: Corner) -> Option<(f64, f64)> {
        let default = self.model_type.default_thresholds();
        let low = (self.model_spec.vinl.map(|v| v.get(corner)))
            .or(self.vinl)
            .or(default.map(|d| d.0))?;
        let high = (self.model_spec.vinh.map(|v| v.get(corner)))
            .or(self.vinh)
            .or(default.map(|d| d.1))?;
        Some((low, high))
    }
}

/// The subparameters of `[Model Spec]` that are read (the others are skipped).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ModelSpec {
    /// `Vinl` at the corners, in volts.
    pub vinl: Option<TypMinMax<f64>>,
    /// `Vinh` at the corners, in volts.
    pub vinh: Option<TypMinMax<f64>>,
}

/// `Model_type` of a [`Model`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ModelType {
    /// `Input`.
    Input,
    /// `Output`.
    Output,
    /// `I/O`.
    Io,
    /// `3-state`.
    ThreeState,
    /// `Open_drain`.
    OpenDrain,
    /// `I/O_open_drain`.
    IoOpenDrain,
    /// `Open_sink`.
    OpenSink,
    /// `I/O_open_sink`.
    IoOpenSink,
    /// `Open_source`.
    OpenSource,
    /// `I/O_open_source`.
    IoOpenSource,
    /// `Input_ECL`.
    InputEcl,
    /// `Output_ECL`.
    OutputEcl,
    /// `I/O_ECL`.
    IoEcl,
    /// `3-state_ECL`.
    ThreeStateEcl,
    /// `Terminator`.
    Terminator,
    /// `Series`.
    Series,
    /// `Series_switch`.
    SeriesSwitch,
    /// `Input_diff`.
    InputDiff,
    /// `Output_diff`.
    OutputDiff,
    /// `I/O_diff`.
    IoDiff,
    /// `3-state_diff`.
    ThreeStateDiff,
}

impl ModelType {
    /// The thresholds (`Vinl`, `Vinh`) that the specification assumes when a model of the type
    /// lacks them: 0.8 V and 2.0 V for `Input`, `I/O` and `I/O_open_*` (which must have them, so
    /// a parser warns). `None` for the other types, including `Input_ECL` and `I/O_ECL`, whose
    /// defaults differ between versions of the specification.
    pub fn default_thresholds(self) -> Option<(f64, f64)> {
        use ModelType::*;
        match self {
            Input | Io | IoOpenDrain | IoOpenSink | IoOpenSource => Some((0.8, 2.0)),
            _ => None,
        }
    }

    /// Whether a model of the type receives: `Input*` and `I/O*`.
    pub fn is_receiver(self) -> bool {
        use ModelType::*;
        matches!(
            self,
            Input
                | Io
                | IoOpenDrain
                | IoOpenSink
                | IoOpenSource
                | InputEcl
                | IoEcl
                | InputDiff
                | IoDiff
        )
    }

    const NAMES: [(&str, ModelType); 21] = [
        ("Input", ModelType::Input),
        ("Output", ModelType::Output),
        ("I/O", ModelType::Io),
        ("3-state", ModelType::ThreeState),
        ("Open_drain", ModelType::OpenDrain),
        ("I/O_open_drain", ModelType::IoOpenDrain),
        ("Open_sink", ModelType::OpenSink),
        ("I/O_open_sink", ModelType::IoOpenSink),
        ("Open_source", ModelType::OpenSource),
        ("I/O_open_source", ModelType::IoOpenSource),
        ("Input_ECL", ModelType::InputEcl),
        ("Output_ECL", ModelType::OutputEcl),
        ("I/O_ECL", ModelType::IoEcl),
        ("3-state_ECL", ModelType::ThreeStateEcl),
        ("Terminator", ModelType::Terminator),
        ("Series", ModelType::Series),
        ("Series_switch", ModelType::SeriesSwitch),
        ("Input_diff", ModelType::InputDiff),
        ("Output_diff", ModelType::OutputDiff),
        ("I/O_diff", ModelType::IoDiff),
        ("3-state_diff", ModelType::ThreeStateDiff),
    ];

    /// The type of the name, case-insensitive.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|&(_, t)| t)
    }

    /// The name as written in the specification (`"I/O_open_drain"`).
    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|&&(_, t)| t == self)
            .map(|&(n, _)| n)
            .unwrap_or_default()
    }
}

impl fmt::Display for ModelType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `Polarity` of a [`Model`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Polarity {
    /// `Non-Inverting`: the output follows the input.
    NonInverting,
    /// `Inverting`.
    Inverting,
}

/// `Enable` of a [`Model`]: the level of the enable input that turns the driver on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Enable {
    /// `Active-High`.
    ActiveHigh,
    /// `Active-Low`.
    ActiveLow,
}

/// One of the three columns of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Corner {
    /// The typical value.
    #[default]
    Typ,
    /// The minimum: the slow, weak corner (for currents, the smallest magnitude).
    Min,
    /// The maximum: the fast, strong corner.
    Max,
}

/// A value with typical, minimum and maximum columns. The minimum and maximum may be `NA`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypMinMax<T> {
    /// The typical value.
    pub typ: T,
    /// The minimum, `None` for `NA`.
    pub min: Option<T>,
    /// The maximum, `None` for `NA`.
    pub max: Option<T>,
}

impl<T: Copy> TypMinMax<T> {
    /// The value of the corner; the typical value when the column is `NA`.
    pub fn get(&self, corner: Corner) -> T {
        match corner {
            Corner::Typ => self.typ,
            Corner::Min => self.min.unwrap_or(self.typ),
            Corner::Max => self.max.unwrap_or(self.typ),
        }
    }
}

/// The values of a row of a table at the three corners, `None` where the row has `NA`.
///
/// The columns of a table may sample different points: a row may have `NA` in any column, even
/// the typical one. [`IvTable::curve`] and [`Waveform::curve`] pick the rows of a corner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerValues {
    /// The typical value.
    pub typ: Option<f64>,
    /// The minimum value.
    pub min: Option<f64>,
    /// The maximum value.
    pub max: Option<f64>,
}

impl CornerValues {
    /// The value of the corner, `None` where it is `NA`.
    pub fn at(&self, corner: Corner) -> Option<f64> {
        match corner {
            Corner::Typ => self.typ,
            Corner::Min => self.min,
            Corner::Max => self.max,
        }
    }
}

/// The (x, y) points of a table at the corner: the rows with a value in the column of the corner,
/// or the typical column if the corner has no values at all.
fn column(
    rows: impl Iterator<Item = (f64, CornerValues)> + Clone,
    corner: Corner,
) -> Vec<(f64, f64)> {
    let pick = |corner| -> Vec<_> {
        rows.clone()
            .filter_map(|(x, y)| y.at(corner).map(|y| (x, y)))
            .collect()
    };
    let points = pick(corner);
    if points.is_empty() {
        pick(Corner::Typ)
    } else {
        points
    }
}

/// An I-V table (`[Pullup]`, `[Pulldown]`, `[GND Clamp]`, `[POWER Clamp]`).
#[derive(Debug, Clone, PartialEq)]
pub struct IvTable {
    /// The rows, in the order of the file.
    pub points: Vec<IvPoint>,
}

impl IvTable {
    /// The (voltage, current) points of the corner, in the order of the file: the rows with a
    /// value for the corner, or the typical values if the column of the corner is all `NA`.
    pub fn curve(&self, corner: Corner) -> Vec<(f64, f64)> {
        column(self.points.iter().map(|p| (p.voltage, p.current)), corner)
    }
}

/// A row of an [`IvTable`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IvPoint {
    /// In volts.
    pub voltage: f64,
    /// The current into the pin at the voltage, in amperes.
    pub current: CornerValues,
}

/// `[Ramp]`: the rise and fall rates of a driver, measured from 20% to 80% of the swing into
/// `r_load`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Ramp {
    /// `dV/dt_r`: the rising edge.
    pub dv_dt_r: TypMinMax<Slope>,
    /// `dV/dt_f`: the falling edge.
    pub dv_dt_f: TypMinMax<Slope>,
    /// `R_load`: the test load, in ohms (`None` for the default of 50 ohms).
    pub r_load: Option<f64>,
}

/// A `[Rising Waveform]` or `[Falling Waveform]`: the voltage of the die over time as the driver
/// switches into a test fixture, from the moment it is told to switch.
///
/// The fixture is `R_fixture` (in series with `L_fixture`) from the die to `V_fixture`, with
/// `C_fixture` from the die to ground. `R_dut`, `L_dut` and `C_dut` are a package between the die
/// and the fixture, which the waveforms usually leave out.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Waveform {
    /// `R_fixture`, in ohms.
    pub r_fixture: f64,
    /// `V_fixture` and its corners `V_fixture_min` and `V_fixture_max`, in volts.
    pub v_fixture: TypMinMax<f64>,
    /// `L_fixture`, in henries.
    pub l_fixture: Option<f64>,
    /// `C_fixture`, in farads.
    pub c_fixture: Option<f64>,
    /// `R_dut`, in ohms.
    pub r_dut: Option<f64>,
    /// `L_dut`, in henries.
    pub l_dut: Option<f64>,
    /// `C_dut`, in farads.
    pub c_dut: Option<f64>,
    /// The rows of the table, in the order of the file.
    pub points: Vec<VtPoint>,
}

impl Waveform {
    /// The (time, voltage) points of the corner, in increasing time: the rows with a value for
    /// the corner, or the typical values if the column of the corner is all `NA`.
    pub fn curve(&self, corner: Corner) -> Vec<(f64, f64)> {
        column(self.points.iter().map(|p| (p.time, p.voltage)), corner)
    }
}

/// A row of a [`Waveform`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VtPoint {
    /// In seconds.
    pub time: f64,
    /// The voltage of the die at the time, in volts.
    pub voltage: CornerValues,
}

/// A rate given as a voltage change over a time (`dV/dt`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slope {
    /// In volts.
    pub dv: f64,
    /// In seconds; positive in a parsed file.
    pub dt: f64,
}

/// A keyword or subparameter the parser does not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The keyword with its brackets (`[Test Load]`) or the subparameter, as written.
    pub name: String,
    /// The line number (1-based).
    pub line: usize,
}

/// An error reading a file, at a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The line number (1-based).
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl Error {
    pub(crate) fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Error {}
