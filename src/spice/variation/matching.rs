//! Values that move together ([`SpiceNetlist::with_matching`](crate::spice::SpiceNetlist::with_matching)), and
//! the variables that the samples vary.

use std::fmt;

use super::{Adjustment, Parameter, Tolerance, Toleranced, Variation};
#[cfg(doc)]
use crate::spice::SpiceNetlist;
use crate::spice::analysis::{PartRef, ProbeError};

/// A value of a part, given to [`SpiceNetlist::with_matching`]:
///
/// - the part (`&r1`, or its instance path, as in [`PartRef`]), for its value ([`Parameter::Value`]).
/// - the part with the parameter, `(&amp, Parameter::Named("vos1".into()))`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a value of a part",
    label = "neither a part nor a part with a `Parameter`",
    note = "give a reference to what `instantiate_part` returned (`&r`) or the instance path (`\"/sub/r1\"`), alone or with the parameter (`(&r, Parameter::Named(\"tc1\".into()))`)"
)]
pub trait PartValueRef: sealed::Sealed {}

impl<P: PartRef> PartValueRef for P {}
impl<P: PartRef> PartValueRef for (P, Parameter) {}

pub(crate) mod sealed {
    use super::{Parameter, PartRef};
    use crate::spice::{SpiceNetlist, analysis::ProbeError};

    pub trait Sealed {
        /// The instance path of the part, not checked if it is given as a name, and the parameter.
        fn find_value<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a Parameter), ProbeError>;
    }

    impl<P: PartRef> Sealed for P {
        fn find_value<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a Parameter), ProbeError> {
            Ok((netlist.part_name(self)?, &Parameter::Value))
        }
    }

    impl<P: PartRef> Sealed for (P, Parameter) {
        fn find_value<'a>(
            &'a self,
            netlist: &'a SpiceNetlist,
        ) -> Result<(&'a str, &'a Parameter), ProbeError> {
            Ok((netlist.part_name(&self.0)?, &self.1))
        }
    }
}

/// The values of one [`SpiceNetlist::with_matching`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Matching {
    /// How far each value may be from the tolerance that they have in common.
    pub(crate) tolerance: Tolerance,
    /// The instance paths and the parameters, sorted. Those whose tolerance
    /// [`SpiceNetlist::retain_tolerances`] removed stay, so that the draws of the others stay the same.
    pub(crate) values: Vec<(String, Parameter)>,
}

impl Matching {
    pub(crate) fn has(&self, instance: &str, parameter: &Parameter) -> bool {
        (self.values.iter()).any(|(i, p)| i == instance && p.matches(parameter))
    }
}

/// What a sample varies independently of the rest: a value, or what the values of a [`Matching`] have in
/// common.
pub(crate) struct Variable<'a> {
    pub(crate) tolerance: Tolerance,
    pub(crate) values: Vec<&'a Toleranced>,
    /// What the draws are made from, besides `is_common`.
    pub(crate) key: (&'a str, &'a Parameter),
    pub(crate) is_common: bool,
}

impl Variable<'_> {
    /// Changes the values in `variation` by `adjustment`, on top of what the other variables do.
    pub(super) fn apply(&self, variation: &mut Variation, adjustment: Adjustment) {
        for value in &self.values {
            variation.compose(&value.instance, &value.parameter, adjustment);
        }
    }
}

/// Why [`SpiceNetlist::with_matching`] could not make the values move together.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MatchingError {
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
    /// The value has no tolerance, so it does not move.
    NoTolerance {
        /// The instance path of the part.
        instance: String,
        /// The value.
        parameter: Parameter,
        /// The values of the part with a tolerance.
        candidates: Vec<Parameter>,
    },
    /// Fewer than two values: there is nothing to match.
    TooFew,
    /// The value is given twice, or matched with others already.
    AlreadyMatched {
        /// The instance path of the part.
        instance: String,
        /// The value.
        parameter: Parameter,
    },
    /// The values have different tolerances, so it is not known what they have in common.
    DifferentTolerances {
        /// The first value.
        first: Box<Toleranced>,
        /// One with another tolerance.
        other: Box<Toleranced>,
    },
    /// One of the tolerance of the values and the matching is in percent, the other absolute.
    DifferentKinds {
        /// The tolerance of the values.
        tolerance: Tolerance,
        /// The matching.
        matching: Tolerance,
    },
    /// The matching has a wider range than the tolerance of the values: they would differ more than independent
    /// ones.
    TooWide {
        /// The tolerance of the values.
        tolerance: Tolerance,
        /// The matching.
        matching: Tolerance,
    },
    /// The part cannot have a value at the ends of the tolerance and the matching together.
    InvalidValue {
        /// The instance path of the part.
        instance: String,
        /// The value.
        parameter: Parameter,
        /// What is wrong.
        reason: String,
    },
}

impl fmt::Display for MatchingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MatchingError::Part(error) => write!(f, "{error}"),
            MatchingError::UnknownPart { name, candidates } => {
                write!(f, "no simulated part has the instance path {name:?}")?;
                if candidates.is_empty() {
                    return write!(f, "; the netlist has no simulated part");
                }
                write!(f, "; it may be one of: {}", candidates.join(", "))
            }
            MatchingError::NoTolerance {
                instance,
                parameter,
                candidates,
            } => {
                write!(
                    f,
                    "the {parameter} of {instance} has no tolerance, so it has nothing in common with others \
                     (give it the one of the datasheet with `PartExt::with_tolerance` or `with_param_tolerance`)"
                )?;
                if candidates.is_empty() {
                    return Ok(());
                }
                let names: Vec<String> = candidates.iter().map(Parameter::to_string).collect();
                write!(f, "; those of the part with one are: {}", names.join(", "))
            }
            MatchingError::TooFew => write!(f, "matching needs at least two values"),
            MatchingError::AlreadyMatched {
                instance,
                parameter,
            } => write!(
                f,
                "the {parameter} of {instance} is matched already (give all the values that match in one call, \
                 each once)"
            ),
            MatchingError::DifferentTolerances { first, other } => write!(
                f,
                "matched values need the same tolerance, but the {} of {} has {} and the {} of {} has {}",
                first.parameter,
                first.instance,
                first.tolerance,
                other.parameter,
                other.instance,
                other.tolerance
            ),
            MatchingError::DifferentKinds {
                tolerance,
                matching,
            } => write!(
                f,
                "the matching {matching} and the tolerance {tolerance} of the values must both be in percent, or \
                 both absolute"
            ),
            MatchingError::TooWide {
                tolerance,
                matching,
            } => write!(
                f,
                "the matching {matching} is wider than the tolerance {tolerance} of the values, so they would \
                 differ more than without it"
            ),
            MatchingError::InvalidValue {
                instance,
                parameter,
                reason,
            } => write!(
                f,
                "with the tolerance and the matching together, the {parameter} of {instance} is {reason}"
            ),
        }
    }
}

impl std::error::Error for MatchingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MatchingError::Part(error) => std::error::Error::source(error),
            _ => None,
        }
    }
}
