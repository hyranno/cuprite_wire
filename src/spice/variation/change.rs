//! The error of [`SpiceNetlist::with_changed`](crate::spice::SpiceNetlist::with_changed) and
//! [`SpiceNetlist::with_changed_by`](crate::spice::SpiceNetlist::with_changed_by).

use std::fmt;

use super::Parameter;
use crate::spice::{analysis::ProbeError, spice_number};

/// Why [`SpiceNetlist::with_changed`](crate::spice::SpiceNetlist::with_changed) or
/// [`SpiceNetlist::with_changed_by`](crate::spice::SpiceNetlist::with_changed_by) could not set a value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ChangeError {
    /// The instantiated part is not one of the outermost circuit of the netlist.
    Part(ProbeError),
    /// The netlist has no simulated part at this instance path.
    UnknownPart {
        /// The instance path asked for.
        name: String,
        /// The instance paths it may be meant for: those of the parts with the same last name or
        /// with this reference, or of all the simulated parts if there are none.
        candidates: Vec<String>,
    },
    /// The elements of the part do not have the value, or not as a number.
    NoValue {
        /// The instance path of the part.
        instance: String,
        /// The value asked for.
        parameter: Parameter,
        /// What is wrong.
        reason: String,
        /// The values of the part that can be changed.
        candidates: Vec<Parameter>,
    },
    /// The part cannot have the new value.
    InvalidValue {
        /// The instance path of the part.
        instance: String,
        /// The value to be changed.
        parameter: Parameter,
        /// The new value.
        value: f64,
        /// What is wrong.
        reason: String,
    },
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangeError::Part(error) => write!(f, "{error}"),
            ChangeError::UnknownPart { name, candidates } => {
                write!(f, "no simulated part has the instance path {name:?}")?;
                if candidates.is_empty() {
                    return write!(f, "; the netlist has no simulated part");
                }
                write!(f, "; it may be one of: {}", candidates.join(", "))
            }
            ChangeError::NoValue {
                instance,
                parameter,
                reason,
                candidates,
            } => {
                write!(
                    f,
                    "the {parameter} of {instance} cannot be changed: {reason}"
                )?;
                if candidates.is_empty() {
                    return write!(f, "; the part has no value that can be changed");
                }
                let names: Vec<String> = candidates.iter().map(Parameter::to_string).collect();
                write!(f, "; those that can be changed are: {}", names.join(", "))
            }
            ChangeError::InvalidValue {
                instance,
                parameter,
                value,
                reason,
            } => {
                let value = if value.is_finite() {
                    spice_number(*value)
                } else {
                    value.to_string()
                };
                write!(
                    f,
                    "the {parameter} of {instance} cannot be changed to {value}: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for ChangeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ChangeError::Part(error) => std::error::Error::source(error),
            _ => None,
        }
    }
}
