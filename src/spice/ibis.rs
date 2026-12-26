//! Simulation-only parts of IBIS models (feature `ibis`): a driver that plays a
//! [`DigitalSequence`] through the I-V tables and edges (waveforms, or else ramps) of an output
//! buffer, and the receiver of an input buffer, single-ended or differential.
//!
//! An [`IbisBuffer`] is a `[Model]` of an IBIS file ([`crate::ibis`]) with the package
//! parasitics of a pin, at a [`Corner`]. [`IbisDriver`] and [`IbisReceiver`] put it in a test
//! bench, like [`DigitalDriver`](super::digital::DigitalDriver) and
//! [`DigitalLoad`](super::digital::DigitalLoad) with characteristics taken from a datasheet.
//! The buffer's `Vinl` and `Vinh` read the levels back from the simulated voltage
//! ([`IbisBuffer::input`]).
//!
//! The subcircuits use the XSPICE code model `pwl` (`analog.cm`), which the usual builds of
//! ngspice load. See the guide
//! [Simulating I/O buffers with IBIS models](https://github.com/hyranno/cuprite_wire/blob/main/doc/ibis.md).
//!
//! ```no_run
//! use cuprite_wire::{
//!     ibis::Corner,
//!     spice::{
//!         digital::{DigitalSequence, Level},
//!         ibis::{IbisBuffer, IbisDriver, IbisReceiver, read_file},
//!     },
//! };
//!
//! let ibs = read_file("models/mcu.ibs")?;
//! let tx = IbisBuffer::of_pin(&ibs, "MCU", "12", Corner::Typ)?;
//! let rx = IbisBuffer::of_pin(&ibs, "MCU", "13", Corner::Typ)?;
//! let driver = IbisDriver::new(tx, DigitalSequence::new(Level::High).uart(1e-6, 1e6, b"Hi"));
//! let receiver = IbisReceiver::new(rx.clone());
//! // ... connect them, simulate, and read the line with `rx.input().unwrap().decode(...)`.
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`ibis_part!`](crate::ibis_part) checks the pins at compile time and generates functions
//! returning their buffers in place of the `of_pin` calls.
//!
//! # Differential pairs
//!
//! An [`IbisDiffBuffer`] is a pair of `[Diff Pin]`: the buffers of its non-inverting and
//! inverting pins, the differential threshold `vdiff` and the delay `tdelay` of the non-inverting
//! pin. [`IbisDiffDriver`] drives the inverting pin with the complement of the sequence, and
//! [`IbisDiffReceiver`] puts the receivers on both pins; the levels are read from the voltage
//! between them against [`IbisDiffBuffer::vdiff`]. A `Series` model that the component maps
//! between the two pins (`[Series Pin Mapping]`, such as an on-die termination) is part of both;
//! [`IbisSeries`] is such a model as a part of its own.
//!
//! `Polarity` and `Enable` of the models are ignored: the sequence is the level of the pad (of
//! the non-inverting pin of a pair). [`IbisBuffer::notes`] lists an inverting `Polarity`, and the
//! keywords of the model that are not supported.

use std::{
    collections::BTreeSet,
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use cuprite_wire_ibis::{
    Corner, DiffPin, IbisFile, LookupError, Model, ModelType, Polarity,
    spice::{Drive, Edges, Parasitics, SubcircuitError, series_subcircuit, subcircuit},
};
use cuprite_wire_kicad_lib::deferred::Unavailable;

use crate::{
    __pin_nodes,
    parts::Part,
    spice::{
        ModelLibrary, ModelSource, SpiceElement, SpicePartInfo, Waveform,
        digital::{DigitalSequence, InputCharacteristics, Level},
        subcircuit::{SUBCIRCUIT_REFERENCE, hashed_definition, hashed_subcircuit, subcircuit_part},
    },
};

/// The reason [`IbisBuffer::of_pin`] (or [`read_file`]) has no buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IbisBufferError {
    /// The file cannot be read or is not a valid IBIS file.
    Read {
        /// The file.
        path: PathBuf,
        /// Why it cannot be read.
        message: String,
    },
    /// The file of a library that may be missing is not there ([`read_library`]).
    Missing {
        /// The library as given, with its variables.
        library: String,
        /// Where it was looked for and how to get it, or the variable that is not set.
        reason: String,
    },
    /// The file has no such component, pin, model or pair.
    Lookup(LookupError),
    /// The model cannot be simulated.
    Subcircuit(SubcircuitError),
}

impl fmt::Display for IbisBufferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IbisBufferError::Read { path, message } => {
                write!(f, "cannot read {}: {message}", path.display())
            }
            IbisBufferError::Missing { library, reason } => {
                write!(f, "the IBIS file {library:?} is missing: {reason}")
            }
            IbisBufferError::Lookup(error) => error.fmt(f),
            IbisBufferError::Subcircuit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for IbisBufferError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IbisBufferError::Read { .. } | IbisBufferError::Missing { .. } => None,
            IbisBufferError::Lookup(error) => Some(error),
            IbisBufferError::Subcircuit(error) => Some(error),
        }
    }
}

impl From<LookupError> for IbisBufferError {
    fn from(error: LookupError) -> Self {
        IbisBufferError::Lookup(error)
    }
}

impl From<SubcircuitError> for IbisBufferError {
    fn from(error: SubcircuitError) -> Self {
        IbisBufferError::Subcircuit(error)
    }
}

/// Reads and parses the IBIS file at `path`. Bytes that are not UTF-8 (in the comments of some
/// vendor files) are replaced.
///
/// # Errors
/// [`IbisBufferError::Read`] if the file cannot be read or parsed.
pub fn read_file(path: impl AsRef<Path>) -> Result<IbisFile, IbisBufferError> {
    let path = path.as_ref();
    let error = |message: String| IbisBufferError::Read {
        path: path.to_path_buf(),
        message,
    };
    let bytes = std::fs::read(path).map_err(|e| error(e.to_string()))?;
    cuprite_wire_ibis::parse_bytes(&bytes).map_err(|e| error(e.to_string()))
}

/// Reads and parses an IBIS file that may be missing: given by a path with environment variables, or
/// declared with where to get it ([`ExternalLibrary`](crate::spice::ExternalLibrary)). It is looked up
/// as the SPICE library of [`SpiceElement::from_library`] (see [`ModelLibrary`]), whose dialect does
/// not matter here.
///
/// # Errors
/// [`IbisBufferError::Missing`] if the file is not there, and [`IbisBufferError::Read`] if it is not
/// the one declared, or cannot be read or parsed.
pub fn read_library(library: impl Into<ModelLibrary>) -> Result<IbisFile, IbisBufferError> {
    let library = library.into();
    let path = library.locate().map_err(|e| match e {
        Unavailable::Missing(reason) => IbisBufferError::Missing {
            library: library.path(),
            reason,
        },
        Unavailable::Invalid(message) => IbisBufferError::Read {
            path: library.path().into(),
            message,
        },
    })?;
    read_file(path)
}

/// An IBIS `[Model]` with the package parasitics of a pin, at a corner, ready to simulate.
#[derive(Debug, Clone, PartialEq)]
pub struct IbisBuffer {
    model_name: String,
    model_type: ModelType,
    corner: Corner,
    /// The name of the subcircuit of the model, `cuprite_ibis_model_<hash>`.
    name: String,
    /// Its definition (ports `pin ref`, and `ku kd` for a driver).
    text: String,
    edges: Option<Edges>,
    notes: Vec<String>,
    input: Option<InputCharacteristics>,
}

impl IbisBuffer {
    /// The buffer of `model` behind `parasitics`, with the values of `corner`.
    ///
    /// # Errors
    /// If the model cannot be written as a subcircuit (see
    /// [`cuprite_wire_ibis::spice::subcircuit`]): its type is not supported or it lacks a table
    /// or the waveforms or `[Ramp]` it needs.
    pub fn new(
        model: &Model,
        parasitics: &Parasitics,
        corner: Corner,
    ) -> Result<Self, SubcircuitError> {
        let (name, subckt) = hashed_definition(
            "ibis_model",
            |name| subcircuit(name, model, parasitics, corner),
            |subckt| &subckt.text,
        )?;
        let input = model
            .thresholds(corner)
            .map(|(low, high)| InputCharacteristics {
                threshold_low: low,
                threshold_high: high,
                capacitance: model.c_comp.map_or(0.0, |c| c.get(corner)),
                pull: None,
                leakage: 0.0,
            });
        let mut notes = subckt.notes;
        if let Some((low, high)) = model.model_type.default_thresholds() {
            for (name, spec, value, default) in [
                ("Vinl", model.model_spec.vinl, model.vinl, low),
                ("Vinh", model.model_spec.vinh, model.vinh, high),
            ] {
                if spec.is_none() && value.is_none() {
                    notes.push(format!(
                        "the model lacks {name}: the default {default} V of the specification is assumed"
                    ));
                }
            }
        }
        if model.polarity == Some(Polarity::Inverting) {
            notes.push(
                "`Polarity Inverting` is not applied: the levels are those of the pin, not of the \
                 logic inside the device"
                    .to_string(),
            );
        }
        notes.extend(unsupported_notes(model));
        warn_unsupported(model);
        Ok(IbisBuffer {
            model_name: model.name.clone(),
            model_type: model.model_type,
            corner,
            name,
            text: subckt.text,
            edges: subckt.edges,
            notes,
            input,
        })
    }

    /// The buffer of the pin `pin` of the component `component` of `file`: its model, behind
    /// the parasitics of the pin ([`Parasitics::of_pin`]). For a pin naming a `[Model Selector]`,
    /// the default model of the selector (the first one); [`IbisBuffer::of_pin_model`] chooses
    /// another.
    ///
    /// # Errors
    /// If the file has no such component or pin, the pin has no model of the file (a supply or
    /// `NC` pin), or [`IbisBuffer::new`] fails.
    pub fn of_pin(
        file: &IbisFile,
        component: &str,
        pin: &str,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        Self::pin_buffer(file, component, pin, None, corner)
    }

    /// The buffer of the pin `pin` of the component `component` of `file`, as
    /// [`IbisBuffer::of_pin`] with the model `model` of the `[Model Selector]` of the pin.
    ///
    /// # Errors
    /// As [`IbisBuffer::of_pin`], and if `model` is not one of the models of the selector (or,
    /// for a pin naming a model, not that model).
    pub fn of_pin_model(
        file: &IbisFile,
        component: &str,
        pin: &str,
        model: &str,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        Self::pin_buffer(file, component, pin, Some(model), corner)
    }

    fn pin_buffer(
        file: &IbisFile,
        component: &str,
        pin: &str,
        choice: Option<&str>,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        let c = file.find_component(component)?;
        let (p, model) = file.buffer_model(c, pin, choice)?;
        Ok(Self::new(model, &Parasitics::of_pin(c, p, corner), corner)?)
    }

    /// The name of the model.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// The type of the model.
    pub fn model_type(&self) -> ModelType {
        self.model_type
    }

    /// The corner of the values.
    pub fn corner(&self) -> Corner {
        self.corner
    }

    /// Whether the model drives its pin (all the supported types but `Input`, `Input_ECL` and
    /// `Terminator`).
    pub fn is_driver(&self) -> bool {
        self.edges.is_some()
    }

    /// The edges of a driver: from its `[Rising Waveform]` and `[Falling Waveform]`, or else
    /// linear from `[Ramp]`.
    pub fn edges(&self) -> Option<&Edges> {
        self.edges.as_ref()
    }

    /// What of the model was left out or assumed, and may change the results:
    ///
    /// - waveforms with an unsupported fixture
    ///   ([`cuprite_wire_ibis::spice::Subcircuit::notes`]);
    /// - the default `Vinl` and `Vinh` of an input without them;
    /// - `Polarity Inverting`, as the levels are those of the pin;
    /// - the keywords that are not supported, such as `[Add Submodel]`
    ///   ([`Model::unsupported_keywords`]). These are also logged with [`log::warn!`], once per
    ///   process for a model name.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// The input thresholds of the model, to read levels from the voltage of the pin
    /// ([`InputCharacteristics::decode`]): `Vinl` and `Vinh` (of `[Model Spec]` at the corner if
    /// given, or else the defaults of the specification: [`Model::thresholds`], noted in
    /// [`IbisBuffer::notes`]), with `C_comp` as the capacitance and no pull or leakage. `None` if
    /// the model lacks `Vinl` or `Vinh` and its type has no default (outputs, ECL, differential).
    pub fn input(&self) -> Option<&InputCharacteristics> {
        self.input.as_ref()
    }

    /// Whether the model can drive the level: `HiZ` only for 3-state, I/O and open types (not
    /// `Output` and `Output_ECL`), `High` not for open drain and sink types, `Low` not for open
    /// source types.
    pub fn can_drive(&self, level: Level) -> bool {
        use ModelType::*;
        match level {
            Level::HiZ => self.is_driver() && !matches!(self.model_type, Output | OutputEcl),
            Level::High => {
                self.is_driver()
                    && !matches!(
                        self.model_type,
                        OpenDrain | IoOpenDrain | OpenSink | IoOpenSink
                    )
            }
            Level::Low => self.is_driver() && !matches!(self.model_type, OpenSource | IoOpenSource),
        }
    }

    /// The inline model of the subcircuit.
    fn model_source(&self) -> ModelSource {
        ModelSource::inline(self.name.clone(), self.text.clone())
    }

    /// An error unless the buffer drives and can drive the levels.
    fn check_drives(&self, levels: impl IntoIterator<Item = Level>) -> Result<(), String> {
        let model = format!("the IBIS model `{}` ({})", self.model_name, self.model_type);
        if !self.is_driver() {
            return Err(format!("{model} does not drive"));
        }
        match levels.into_iter().find(|level| !self.can_drive(*level)) {
            Some(level) => Err(format!("{model} cannot drive {level:?}")),
            None => Ok(()),
        }
    }

    /// The lines of a wrapper subcircuit playing `sequence`, each level mapped by `level`,
    /// delayed by `delay`, on the node `pin`: the sources of the weights and the buffer, with `id`
    /// after the names of the elements and the nodes of the weights.
    fn driver_lines(
        &self,
        sequence: &DigitalSequence,
        level: impl Fn(Level) -> Level,
        delay: f64,
        pin: &str,
        id: &str,
    ) -> String {
        let drive = |l| match level(l) {
            Level::Low => Drive::Low,
            Level::High => Drive::High,
            Level::HiZ => Drive::HiZ,
        };
        let events: Vec<_> = sequence
            .events()
            .iter()
            .map(|&(time, level)| (time + delay, drive(level)))
            .collect();
        let weights = self
            .edges
            .as_ref()
            .expect("a driver has edges")
            .weights(drive(sequence.initial()), &events);
        let reference = SUBCIRCUIT_REFERENCE;
        format!(
            "VKU{id} ku{id} {reference} {}\nVKD{id} kd{id} {reference} {}\nXB{id} {pin} {reference} ku{id} kd{id} {}\n",
            Waveform::Pwl(weights.ku).to_spice(),
            Waveform::Pwl(weights.kd).to_spice(),
            self.name
        )
    }

    /// The line of a wrapper subcircuit with the receiver on the node `pin`, with `id` after the
    /// name of the element: a driver with its weights at the reference (off).
    fn receiver_line(&self, pin: &str, id: &str) -> String {
        let reference = SUBCIRCUIT_REFERENCE;
        if self.is_driver() {
            format!(
                "XB{id} {pin} {reference} {reference} {reference} {}\n",
                self.name
            )
        } else {
            format!("XB{id} {pin} {reference} {}\n", self.name)
        }
    }
}

/// A note for each keyword of the model that is not simulated ([`Model::unsupported_keywords`]).
fn unsupported_notes(model: &Model) -> Vec<String> {
    model
        .unsupported_keywords()
        .into_iter()
        .map(|keyword| {
            let effect = match keyword {
                "[Add Submodel]" => "the submodels (bus hold, dynamic clamps) are left out",
                "[Driver Schedule]" => {
                    "the tables and edges of the model itself are used, not the scheduled models"
                }
                "[Receiver Thresholds]" => "the thresholds are `Vinl` and `Vinh`",
                "[External Model]" => "the tables of the model are used",
                // `[Composite Current]` and `[ISSO PU]` / `[ISSO PD]`.
                _ => "the supplies of the buffer are ideal",
            };
            format!("{keyword} is not supported: {effect}")
        })
        .collect()
}

/// The warning about the keywords of the model that are not simulated, if it has any.
fn unsupported_warning(model: &Model) -> Option<String> {
    let notes = unsupported_notes(model);
    (!notes.is_empty()).then(|| format!("IBIS model `{}`: {}", model.name, notes.join("; ")))
}

/// Logs [`unsupported_warning`], once per process for a model name: a buffer is usually made
/// again for each corner, pin and test.
fn warn_unsupported(model: &Model) {
    static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if let Some(warning) = unsupported_warning(model) {
        let mut warned = WARNED.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.insert(model.name.clone()) {
            // A logger may panic or make buffers.
            drop(warned);
            log::warn!("{warning}");
        }
    }
}

/// A `Series` model of an IBIS file, at a corner, as a part with pins `a` and `b`: its passive
/// elements between them ([`series_subcircuit`]).
#[derive(Debug, Clone, PartialEq)]
pub struct IbisSeries {
    model_name: String,
    corner: Corner,
    /// The name of the subcircuit, `cuprite_ibis_series_<hash>`.
    name: String,
    text: String,
}

impl IbisSeries {
    /// The first pin.
    pub const A: &'static str = "a";
    /// The second pin.
    pub const B: &'static str = "b";

    /// The series element of `model`, with the values of `corner`.
    ///
    /// # Errors
    /// If the model is not a `Series` model of passive elements
    /// ([`cuprite_wire_ibis::spice::series_subcircuit`]).
    pub fn new(model: &Model, corner: Corner) -> Result<Self, SubcircuitError> {
        let (name, subckt) = hashed_definition(
            "ibis_series",
            |name| series_subcircuit(name, model, corner),
            |subckt| &subckt.text,
        )?;
        Ok(IbisSeries {
            model_name: model.name.clone(),
            corner,
            name,
            text: subckt.text,
        })
    }

    /// The model that `[Series Pin Mapping]` of the component `component` of `file` puts between
    /// the pins `pin1` and `pin2` (in either order). The packages of the pins are not part of it.
    ///
    /// # Errors
    /// If the file has no such component, no row of `[Series Pin Mapping]` joins the pins, or
    /// [`IbisSeries::new`] fails.
    pub fn of_pins(
        file: &IbisFile,
        component: &str,
        pin1: &str,
        pin2: &str,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        let c = file.find_component(component)?;
        Self::of_component(file, c, pin1, pin2, corner)?.ok_or_else(|| {
            LookupError::NoSeriesPinMapping {
                component: component.to_string(),
                pin1: pin1.to_string(),
                pin2: pin2.to_string(),
            }
            .into()
        })
    }

    /// The model between the pins of the component, `None` if no row joins them.
    fn of_component(
        file: &IbisFile,
        component: &cuprite_wire_ibis::Component,
        pin1: &str,
        pin2: &str,
        corner: Corner,
    ) -> Result<Option<Self>, IbisBufferError> {
        let Some(model) = file.series_model(component, pin1, pin2)? else {
            return Ok(None);
        };
        Ok(Some(Self::new(model, corner)?))
    }

    /// The name of the model.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// The corner of the values.
    pub fn corner(&self) -> Corner {
        self.corner
    }

    /// The inline model of the subcircuit.
    fn model_source(&self) -> ModelSource {
        ModelSource::inline(self.name.clone(), self.text.clone())
    }
}

__pin_nodes! {
    /// The nodes of the pins of an [`IbisSeries`].
    pub struct IbisSeriesNodes {
        /// The first pin.
        a: IbisSeries::A,
        /// The second pin.
        b: IbisSeries::B,
    }
}

impl Part for IbisSeries {
    type Pins = IbisSeriesNodes;

    fn ref_prefix(&self) -> String {
        "SER".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::A.into(), Self::B.into()]
    }
    fn value(&self) -> String {
        format!("IBIS {}", self.model_name)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(SpicePartInfo::element(
            SpiceElement::new('X', [Self::A, Self::B], self.name.clone())
                .with_model(self.model_source()),
        ))
    }
}

/// A differential pair of IBIS buffers: the buffers of the non-inverting and inverting pins of a
/// row of `[Diff Pin]`, with its threshold and delay, and the series model between the pins, if
/// any.
#[derive(Debug, Clone, PartialEq)]
pub struct IbisDiffBuffer {
    p: IbisBuffer,
    n: IbisBuffer,
    vdiff: Option<f64>,
    tdelay: f64,
    termination: Option<IbisSeries>,
    notes: Vec<String>,
}

impl IbisDiffBuffer {
    /// The pair of the buffers `p` (non-inverting) and `n` (inverting), with the differential
    /// threshold `vdiff` (in volts) and the delay `tdelay` of `p` after `n` (in seconds; negative
    /// if `p` switches first), without a termination.
    ///
    /// # Panics
    /// If `vdiff` or `tdelay` is not finite.
    #[track_caller]
    pub fn new(p: IbisBuffer, n: IbisBuffer, vdiff: Option<f64>, tdelay: f64) -> Self {
        assert!(
            vdiff.is_none_or(f64::is_finite) && tdelay.is_finite(),
            "the threshold and the delay of a differential pair must be finite: {vdiff:?}, \
             {tdelay}"
        );
        IbisDiffBuffer {
            p,
            n,
            vdiff,
            tdelay,
            termination: None,
            notes: Vec::new(),
        }
    }

    /// Puts the series element between the pins, such as an on-die termination.
    pub fn with_termination(mut self, termination: IbisSeries) -> Self {
        self.termination = Some(termination);
        self
    }

    /// The pair of `[Diff Pin]` of the component `component` of `file` that has the pin `pin`
    /// (either one): the buffers of its pins ([`IbisBuffer::of_pin`]), `vdiff`, `tdelay` at the
    /// corner ([`DiffPin::delay`]), and the `Series` model that `[Series Pin Mapping]` puts between the
    /// pins, if any.
    ///
    /// # Errors
    /// If the file has no such component, the pin is not in `[Diff Pin]`, a buffer fails
    /// ([`IbisBuffer::of_pin`]), or the series model fails ([`IbisSeries::new`]).
    pub fn of_pin(
        file: &IbisFile,
        component: &str,
        pin: &str,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        Self::pair(file, component, pin, None, corner)
    }

    /// The pair as [`IbisDiffBuffer::of_pin`], with the model `model` of the `[Model Selector]`
    /// of both pins.
    ///
    /// # Errors
    /// As [`IbisDiffBuffer::of_pin`], and as [`IbisBuffer::of_pin_model`].
    pub fn of_pin_model(
        file: &IbisFile,
        component: &str,
        pin: &str,
        model: &str,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        Self::pair(file, component, pin, Some(model), corner)
    }

    fn pair(
        file: &IbisFile,
        component: &str,
        pin: &str,
        choice: Option<&str>,
        corner: Corner,
    ) -> Result<Self, IbisBufferError> {
        let c = file.find_component(component)?;
        let diff = c.find_diff_pin(pin)?;
        let buffer = |pin| IbisBuffer::pin_buffer(file, component, pin, choice, corner);
        let (p, n) = (buffer(&diff.pin)?, buffer(&diff.inv_pin)?);
        let receives = p.model_type.is_receiver() || n.model_type.is_receiver();
        let drives = p.is_driver() || n.is_driver();
        Ok(IbisDiffBuffer {
            p,
            n,
            vdiff: (receives || diff.vdiff.is_some()).then(|| diff.threshold()),
            tdelay: diff.delay(corner),
            termination: IbisSeries::of_component(file, c, &diff.pin, &diff.inv_pin, corner)?,
            notes: default_notes(diff, corner, receives, drives),
        })
    }

    /// The buffer of the non-inverting pin.
    pub fn p(&self) -> &IbisBuffer {
        &self.p
    }

    /// The buffer of the inverting pin.
    pub fn n(&self) -> &IbisBuffer {
        &self.n
    }

    /// The differential threshold of a receiver, in volts: the input is high when the voltage of
    /// the non-inverting pin minus that of the inverting pin is above `vdiff`, and low below
    /// `-vdiff`. When the file gives `NA`, the default of the specification, 0.2 V, noted in
    /// [`IbisDiffBuffer::notes`], or `None` for a pair that only drives.
    pub fn vdiff(&self) -> Option<f64> {
        self.vdiff
    }

    /// The delay of the non-inverting pin after the inverting one when driving, in seconds (negative
    /// if the non-inverting pin switches first).
    pub fn tdelay(&self) -> f64 {
        self.tdelay
    }

    /// What was assumed of the pair and may change the results: the default `vdiff` of a pair that
    /// receives and the default `tdelay` of one that drives, where `[Diff Pin]` gives `NA`. What
    /// applies to each buffer is in its own [`IbisBuffer::notes`].
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// The series element between the pins.
    pub fn termination(&self) -> Option<&IbisSeries> {
        self.termination.as_ref()
    }

    /// The inline models of the buffers and the termination.
    fn model_sources(&self) -> Vec<ModelSource> {
        let mut models = vec![self.p.model_source(), self.n.model_source()];
        models.extend(self.termination.as_ref().map(IbisSeries::model_source));
        models
    }

    /// The line of the termination of a wrapper subcircuit, if any.
    fn termination_line(&self) -> String {
        self.termination
            .as_ref()
            .map(|t| format!("XT {} {} {}\n", DIFF_P, DIFF_N, t.name))
            .unwrap_or_default()
    }

    /// The SPICE element of a part with the wrapper subcircuit `body`.
    fn element(&self, body: &str) -> SpicePartInfo {
        let (name, text) = hashed_subcircuit("ibis", &[DIFF_P, DIFF_N], body);
        subcircuit_part([DIFF_P, DIFF_N, DIFF_GND], name, text, self.model_sources())
    }
}

/// A note for each default of the specification taken for a pair that `receives` or `drives`.
fn default_notes(diff: &DiffPin, corner: Corner, receives: bool, drives: bool) -> Vec<String> {
    let note = |name: &str, default: &str| {
        format!("[Diff Pin] gives no {name}: the default {default} of the specification is assumed")
    };
    let mut notes = Vec::new();
    if receives && diff.vdiff.is_none() {
        notes.push(note("vdiff", &format!("{} V", DiffPin::DEFAULT_VDIFF)));
    }
    if drives {
        match diff.tdelay {
            None => notes.push(note("tdelay_typ", "0 s")),
            // Other values without a minimum are the typical ones at this corner.
            Some(t) if corner == Corner::Min && t.min.is_none() && t.typ != 0.0 => {
                notes.push(note("tdelay_min", "0 s"));
            }
            Some(_) => {}
        }
    }
    notes
}

const DIFF_P: &str = "p";
const DIFF_N: &str = "n";
const DIFF_GND: &str = "gnd";

/// An IBIS output buffer playing a [`DigitalSequence`], with pins `out` and `gnd`.
///
/// It is written as a subcircuit of its own (`cuprite_ibis_<hash>`), holding the sources of the
/// weights `ku` and `kd` ([`Edges::weights`]) and the subcircuit of the buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct IbisDriver {
    buffer: IbisBuffer,
    sequence: DigitalSequence,
}

impl IbisDriver {
    /// The output pin.
    pub const OUT: &'static str = "out";
    /// The ground of the model, which its voltages are relative to.
    pub const GND: &'static str = "gnd";

    /// # Panics
    /// If the buffer does not drive (an `Input` model), or the sequence has a level the model
    /// cannot drive ([`IbisBuffer::can_drive`]).
    #[track_caller]
    pub fn new(buffer: IbisBuffer, sequence: DigitalSequence) -> Self {
        Self::checked(buffer, sequence).unwrap_or_else(|reason| panic!("{reason}"))
    }

    /// [`IbisDriver::new`] with an error instead of a panic.
    fn checked(buffer: IbisBuffer, sequence: DigitalSequence) -> Result<Self, String> {
        buffer.check_drives(sequence.levels())?;
        Ok(IbisDriver { buffer, sequence })
    }

    /// The buffer.
    pub fn buffer(&self) -> &IbisBuffer {
        &self.buffer
    }

    /// The levels the output plays.
    pub fn sequence(&self) -> &DigitalSequence {
        &self.sequence
    }

    /// The subcircuit name and definition ([`hashed_subcircuit`]).
    fn subcircuit(&self) -> (String, String) {
        let body = self
            .buffer
            .driver_lines(&self.sequence, |l| l, 0.0, Self::OUT, "");
        hashed_subcircuit("ibis", &[Self::OUT], &body)
    }
}

__pin_nodes! {
    /// The nodes of the pins of an [`IbisDriver`].
    pub struct IbisDriverNodes {
        /// The output pin.
        out: IbisDriver::OUT,
        /// The ground of the model, which its voltages are relative to.
        gnd: IbisDriver::GND,
    }
}

impl Part for IbisDriver {
    type Pins = IbisDriverNodes;

    fn ref_prefix(&self) -> String {
        "DRV".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::OUT.into(), Self::GND.into()]
    }
    fn value(&self) -> String {
        format!("IBIS {}", self.buffer.model_name)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let (name, text) = self.subcircuit();
        Some(subcircuit_part(
            [Self::OUT, Self::GND],
            name,
            text,
            [self.buffer.model_source()],
        ))
    }
}

/// An IBIS input buffer, with pins `in` and `gnd`: the package, `C_comp` and the clamps (and the
/// resistors of a `Terminator` model).
///
/// A buffer that drives (an I/O model) is the receiver with its driver off. The levels are read
/// from the voltage of the pin with [`IbisBuffer::input`].
#[derive(Debug, Clone, PartialEq)]
pub struct IbisReceiver {
    buffer: IbisBuffer,
}

impl IbisReceiver {
    /// The input pin.
    pub const IN: &'static str = "in";
    /// The ground of the model, which its voltages are relative to.
    pub const GND: &'static str = "gnd";

    /// The receiver of the buffer.
    pub fn new(buffer: IbisBuffer) -> Self {
        IbisReceiver { buffer }
    }

    /// The buffer.
    pub fn buffer(&self) -> &IbisBuffer {
        &self.buffer
    }
}

__pin_nodes! {
    /// The nodes of the pins of an [`IbisReceiver`].
    pub struct IbisReceiverNodes {
        /// The input pin.
        r#in: IbisReceiver::IN,
        /// The ground of the model, which its voltages are relative to.
        gnd: IbisReceiver::GND,
    }
}

impl Part for IbisReceiver {
    type Pins = IbisReceiverNodes;

    fn ref_prefix(&self) -> String {
        "RX".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::IN.into(), Self::GND.into()]
    }
    fn value(&self) -> String {
        format!("IBIS {}", self.buffer.model_name)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let pins = [Self::IN, Self::GND];
        let model = self.buffer.model_source();
        Some(if self.buffer.is_driver() {
            let body = self.buffer.receiver_line(Self::IN, "");
            let (name, text) = hashed_subcircuit("ibis", &[Self::IN], &body);
            subcircuit_part(pins, name, text, [model])
        } else {
            SpicePartInfo::element(
                SpiceElement::new('X', pins, self.buffer.name.clone()).with_model(model),
            )
        })
    }
}

/// A differential IBIS driver playing a [`DigitalSequence`], with pins `p`, `n` and `gnd`: the
/// non-inverting pin plays the sequence delayed by [`IbisDiffBuffer::tdelay`], the inverting pin its
/// complement (`HiZ` stays `HiZ`). A negative delay delays the inverting pin instead.
/// A pin whose buffer cannot drive `High` (open drain and sink types) or `Low` (open source
/// types) is released instead, as in current-mode pairs such as TMDS.
///
/// It is written as a subcircuit of its own (`cuprite_ibis_<hash>`), holding the sources of the
/// weights of both buffers, the buffers and the termination.
#[derive(Debug, Clone, PartialEq)]
pub struct IbisDiffDriver {
    buffer: IbisDiffBuffer,
    sequence: DigitalSequence,
}

impl IbisDiffDriver {
    /// The non-inverting pin.
    pub const P: &'static str = DIFF_P;
    /// The inverting pin.
    pub const N: &'static str = DIFF_N;
    /// The ground of the models, which their voltages are relative to.
    pub const GND: &'static str = DIFF_GND;

    /// # Panics
    /// If a buffer does not drive, or the sequence has `HiZ` and a buffer cannot release
    /// ([`IbisBuffer::can_drive`]).
    #[track_caller]
    pub fn new(buffer: IbisDiffBuffer, sequence: DigitalSequence) -> Self {
        Self::checked(buffer, sequence).unwrap_or_else(|reason| panic!("{reason}"))
    }

    /// [`IbisDiffDriver::new`] with an error instead of a panic.
    fn checked(buffer: IbisDiffBuffer, sequence: DigitalSequence) -> Result<Self, String> {
        for (b, invert) in [(&buffer.p, false), (&buffer.n, true)] {
            b.check_drives(sequence.levels().map(|l| pad_level(b, l, invert)))?;
        }
        Ok(IbisDiffDriver { buffer, sequence })
    }

    /// The buffers.
    pub fn buffer(&self) -> &IbisDiffBuffer {
        &self.buffer
    }

    /// The levels the non-inverting pin plays.
    pub fn sequence(&self) -> &DigitalSequence {
        &self.sequence
    }

    /// The body of the wrapper subcircuit.
    fn body(&self) -> String {
        let b = &self.buffer;
        let (delay_p, delay_n) = if b.tdelay >= 0.0 {
            (b.tdelay, 0.0)
        } else {
            (0.0, -b.tdelay)
        };
        let p = |l| pad_level(&b.p, l, false);
        let n = |l| pad_level(&b.n, l, true);
        b.p.driver_lines(&self.sequence, p, delay_p, DIFF_P, "P")
            + &b.n.driver_lines(&self.sequence, n, delay_n, DIFF_N, "N")
            + &b.termination_line()
    }
}

/// The level a pin of a differential driver plays for the level of the sequence: complemented
/// on the inverting pin, and released where the buffer cannot drive it.
fn pad_level(buffer: &IbisBuffer, level: Level, invert: bool) -> Level {
    let level = match (level, invert) {
        (Level::Low, true) => Level::High,
        (Level::High, true) => Level::Low,
        (level, _) => level,
    };
    if level != Level::HiZ && !buffer.can_drive(level) {
        Level::HiZ
    } else {
        level
    }
}

__pin_nodes! {
    /// The nodes of the pins of an [`IbisDiffDriver`].
    pub struct IbisDiffDriverNodes {
        /// The non-inverting pin.
        p: IbisDiffDriver::P,
        /// The inverting pin.
        n: IbisDiffDriver::N,
        /// The ground of the models, which their voltages are relative to.
        gnd: IbisDiffDriver::GND,
    }
}

impl Part for IbisDiffDriver {
    type Pins = IbisDiffDriverNodes;

    fn ref_prefix(&self) -> String {
        "DRV".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::P.into(), Self::N.into(), Self::GND.into()]
    }
    fn value(&self) -> String {
        format!("IBIS {}", self.buffer.p.model_name)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        Some(self.buffer.element(&self.body()))
    }
}

/// A differential IBIS receiver, with pins `p`, `n` and `gnd`: the receivers of both buffers
/// (as [`IbisReceiver`]) and the termination.
///
/// The levels are read from the voltage of `p` minus that of `n` against
/// [`IbisDiffBuffer::vdiff`].
#[derive(Debug, Clone, PartialEq)]
pub struct IbisDiffReceiver {
    buffer: IbisDiffBuffer,
}

impl IbisDiffReceiver {
    /// The non-inverting pin.
    pub const P: &'static str = DIFF_P;
    /// The inverting pin.
    pub const N: &'static str = DIFF_N;
    /// The ground of the models, which their voltages are relative to.
    pub const GND: &'static str = DIFF_GND;

    /// The receiver of the buffers.
    pub fn new(buffer: IbisDiffBuffer) -> Self {
        IbisDiffReceiver { buffer }
    }

    /// The buffers.
    pub fn buffer(&self) -> &IbisDiffBuffer {
        &self.buffer
    }
}

__pin_nodes! {
    /// The nodes of the pins of an [`IbisDiffReceiver`].
    pub struct IbisDiffReceiverNodes {
        /// The non-inverting pin.
        p: IbisDiffReceiver::P,
        /// The inverting pin.
        n: IbisDiffReceiver::N,
        /// The ground of the models, which their voltages are relative to.
        gnd: IbisDiffReceiver::GND,
    }
}

impl Part for IbisDiffReceiver {
    type Pins = IbisDiffReceiverNodes;

    fn ref_prefix(&self) -> String {
        "RX".into()
    }
    fn pin_ids(&self) -> Vec<String> {
        vec![Self::P.into(), Self::N.into(), Self::GND.into()]
    }
    fn value(&self) -> String {
        format!("IBIS {}", self.buffer.p.model_name)
    }
    fn spice(&self) -> Option<SpicePartInfo> {
        let b = &self.buffer;
        let body = b.p.receiver_line(DIFF_P, "P")
            + &b.n.receiver_line(DIFF_N, "N")
            + &b.termination_line();
        Some(b.element(&body))
    }
}

/// Used by the code of `ibis_part!`, and of `kicad_part!` for `Sim.Device IBIS`.
#[doc(hidden)]
pub mod __kicad {
    use std::sync::OnceLock;

    use cuprite_wire_ibis::IbisFile;
    use cuprite_wire_kicad_lib::deferred::Unavailable;

    use super::{
        IbisBuffer, IbisBufferError, IbisDiffBuffer, IbisDiffDriver, IbisDiffReceiver, IbisDriver,
        IbisReceiver, read_library,
    };
    use crate::{
        parts::Part,
        spice::{
            ModelLibrary, SpiceElement, SpicePartInfo, digital::DigitalSequence, digital::Level,
            library::LibraryModel,
        },
    };

    /// The file of `library`, kept in `file` once it has been read: a missing one is looked for
    /// again at the next call.
    pub fn deferred_file(
        file: &'static OnceLock<IbisFile>,
        library: ModelLibrary,
    ) -> Result<&'static IbisFile, IbisBufferError> {
        match file.get() {
            Some(file) => Ok(file),
            None => {
                let read = read_library(library)?;
                Ok(file.get_or_init(|| read))
            }
        }
    }

    /// The part simulating a model whose file may be missing, or why there is none.
    pub type Inner<T> = Result<T, Unavailable>;

    fn unavailable(error: IbisBufferError) -> Unavailable {
        match error {
            IbisBufferError::Missing { reason, .. } => Unavailable::Missing(reason),
            IbisBufferError::Read { message, .. } => Unavailable::Invalid(message),
            error => Unavailable::Invalid(error.to_string()),
        }
    }

    pub fn driver(
        buffer: Result<IbisBuffer, IbisBufferError>,
        sequence: &DigitalSequence,
    ) -> Inner<IbisDriver> {
        let buffer = buffer.map_err(unavailable)?;
        IbisDriver::checked(buffer, sequence.clone()).map_err(Unavailable::Invalid)
    }

    pub fn diff_driver(
        buffer: Result<IbisDiffBuffer, IbisBufferError>,
        sequence: &DigitalSequence,
    ) -> Inner<IbisDiffDriver> {
        let buffer = buffer.map_err(unavailable)?;
        IbisDiffDriver::checked(buffer, sequence.clone()).map_err(Unavailable::Invalid)
    }

    pub fn receiver(buffer: Result<IbisBuffer, IbisBufferError>) -> Inner<IbisReceiver> {
        buffer.map(IbisReceiver::new).map_err(unavailable)
    }

    pub fn diff_receiver(
        buffer: Result<IbisDiffBuffer, IbisBufferError>,
    ) -> Inner<IbisDiffReceiver> {
        buffer.map(IbisDiffReceiver::new).map_err(unavailable)
    }

    /// [`renamed_spice`] of `inner`. If there is none, an element on the same pins that is an error
    /// about `model` of `library` when the SPICE netlist is made, and only then.
    pub fn deferred_spice<T: Part>(
        inner: Inner<T>,
        library: ModelLibrary,
        model: &str,
        pins: &[(&str, &str)],
    ) -> Option<SpicePartInfo> {
        let error = match inner {
            Ok(inner) => return renamed_spice(&inner, pins),
            Err(error) => error,
        };
        let (ports, nodes): (Vec<String>, Vec<String>) = pins
            .iter()
            .map(|(port, node)| (port.to_string(), node.to_string()))
            .unzip();
        let mut element = SpiceElement::new('X', nodes, "ibis");
        element.library = Some(LibraryModel::new(library, ports).failed(model.to_string(), error));
        Some(SpicePartInfo::element(element))
    }

    /// The SPICE information of `inner` with its pins renamed by `pins` (from, to).
    pub fn renamed_spice(inner: &dyn Part, pins: &[(&str, &str)]) -> Option<SpicePartInfo> {
        let mut info = inner.spice()?;
        if let SpicePartInfo::Elements { elements, .. } = &mut info {
            for node in elements.iter_mut().flat_map(|e| e.nodes.iter_mut()) {
                if let Some((_, to)) = pins.iter().find(|(from, _)| from == node) {
                    *node = to.to_string();
                }
            }
        }
        Some(info)
    }

    /// Warns that the `Sim.Params` choosing corners per parameter are not simulated.
    pub fn warn_corners(type_name: &str, params: &str) {
        log::warn!(
            "{type_name}: the Sim.Params {params} choose the corner of each parameter, which is \
             not supported yet; the corner given to `{type_name}::new` is used for the whole model"
        );
    }

    /// KiCad's rectangular stimulus: low, then `n` periods of high for `ton` and low for
    /// `toff`, starting at `td`.
    ///
    /// Not [`DigitalSequence::pwm`]: the falling edges are at `start + ton` as KiCad gives them,
    /// not at `start + duty * period` with its rounding, and `ton == toff == 0` (a period of 0,
    /// which `pwm` rejects) is accepted as KiCad accepts it.
    pub fn rect_sequence(ton: f64, toff: f64, td: f64, n: u32) -> DigitalSequence {
        let mut sequence = DigitalSequence::new(Level::Low);
        for i in 0..n {
            let start = td + f64::from(i) * (ton + toff);
            sequence.push(start, Level::High);
            sequence.push(start + ton, Level::Low);
        }
        sequence
    }
}

#[cfg(test)]
mod tests;
