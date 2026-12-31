//! The netlist with values that move together ([`SpiceNetlist::with_matching`]).

use super::{SpiceNetlist, values::TolerancedValue};
use crate::spice::variation::{
    Adjustment, Matching, MatchingError, Parameter, PartValueRef, Tolerance, Toleranced, Variable,
};

impl SpiceNetlist {
    /// The netlist with `values` that move together over their tolerance, and differ from each other only by
    /// `matching`: the resistors of a network, or two devices in one package. Their ratio is then as good as the
    /// datasheet says, where independent values would give a much worse one.
    ///
    /// The parts keep the tolerance of the datasheet, which must be the same for all `values`. In the
    /// [`Samples`](crate::spice::variation::Samples), each value is the nominal one × (1 + a deviation within the
    /// tolerance, the same for all) × (1 + a deviation within `matching`, of its own); of absolute tolerances,
    /// both deviations are added.
    ///
    /// `matching` is the deviation of one value. **A datasheet usually gives the one between two values**, which
    /// is twice as much: for a ratio within ±0.05 %, give ±0.025 %.
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::{CircuitBuilder, Named},
    ///     naming::NetLabel,
    ///     parts::PartExt,
    ///     spice::variation::{Samples, Tolerance},
    /// };
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// // Two resistors of a network: 1 %, with a ratio within 0.05 %.
    /// let [top, bottom] = ["top", "bottom"].map(|name| {
    ///     c.instantiate_part(Named(name, Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0))))
    /// });
    /// c.label(top.p1, NetLabel::global("IN"));
    /// c.connect(top.p2, bottom.p1);
    /// c.label(bottom.p2, NetLabel::global("GND"));
    /// let netlist = c.build(&()).to_netlist()?.to_spice()?;
    ///
    /// let matched = netlist.with_matching(Tolerance::percent(0.025), [&top, &bottom])?;
    /// // What they have in common, and each of them.
    /// assert_eq!(Samples::corners(&matched).len(), 8);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// Each of the `values` is a part (`&r1`, or the instance path of one inside a subcircuit), or a part with a
    /// [`Parameter`] ([`PartValueRef`]). Call it once for each set, such as once for each instance of a
    /// subcircuit with a network.
    ///
    /// [`SpiceNetlist::tolerances`] and [`SpiceNetlist::vary`] stay as they are.
    ///
    /// # Errors
    /// - If there is no such part, it is not simulated, or the value has no tolerance.
    /// - If there are fewer than two values, or one is given twice or is matched already.
    /// - If the values have different tolerances, or these are in percent and `matching` is absolute, or the
    ///   other way round.
    /// - If the range of `matching` is wider than the tolerance.
    /// - If an `R`, `C` or `L` element would reach 0 with both.
    pub fn with_matching(
        &self,
        matching: Tolerance,
        values: impl IntoIterator<Item = impl PartValueRef>,
    ) -> Result<SpiceNetlist, MatchingError> {
        let mut found: Vec<&TolerancedValue> = Vec::new();
        for value in values {
            let (instance, parameter) = value.find_value(self).map_err(MatchingError::Part)?;
            let value = self.find_toleranced(instance, parameter)?;
            let Toleranced {
                instance,
                parameter,
                ..
            } = &value.item;
            if found.iter().any(|other| other.item == value.item)
                || self.matchings.iter().any(|m| m.has(instance, parameter))
            {
                return Err(MatchingError::AlreadyMatched {
                    instance: instance.clone(),
                    parameter: parameter.clone(),
                });
            }
            found.push(value);
        }
        let [first, _, ..] = found[..] else {
            return Err(MatchingError::TooFew);
        };
        let tolerance = first.item.tolerance;
        if let Some(other) = found.iter().find(|v| v.item.tolerance != tolerance) {
            return Err(MatchingError::DifferentTolerances {
                first: Box::new(first.item.clone()),
                other: Box::new(other.item.clone()),
            });
        }
        if !matching.is_same_kind(&tolerance) {
            return Err(MatchingError::DifferentKinds {
                tolerance,
                matching,
            });
        }
        if matching.width() > tolerance.width() {
            return Err(MatchingError::TooWide {
                tolerance,
                matching,
            });
        }
        let ends = ends_together(tolerance, matching);
        for value in &found {
            value
                .check_ends(ends)
                .map_err(|reason| MatchingError::InvalidValue {
                    instance: value.item.instance.clone(),
                    parameter: value.item.parameter.clone(),
                    reason,
                })?;
        }
        let mut values: Vec<_> = (found.iter())
            .map(|value| (value.item.instance.clone(), value.item.parameter.clone()))
            .collect();
        // The order they are given in has no effect on the samples.
        values.sort();
        let mut netlist = self.clone();
        netlist.matchings.push(Matching {
            tolerance: matching,
            values,
        });
        Ok(netlist)
    }

    /// The value with a tolerance, or the error for one that is none.
    fn find_toleranced(
        &self,
        instance: &str,
        parameter: &Parameter,
    ) -> Result<&TolerancedValue, MatchingError> {
        let of_part = || (self.tolerances.iter()).filter(|v| v.item.instance == instance);
        if let Some(value) = of_part().find(|v| v.item.parameter.matches(parameter)) {
            return Ok(value);
        }
        if !self.parts.iter().any(|part| part.instance == instance) {
            return Err(MatchingError::UnknownPart {
                name: instance.to_string(),
                candidates: self.similar_parts(instance),
            });
        }
        Err(MatchingError::NoTolerance {
            instance: instance.to_string(),
            parameter: parameter.clone(),
            candidates: of_part().map(|v| v.item.parameter.clone()).collect(),
        })
    }

    fn matching_of(&self, value: &Toleranced) -> Option<&Matching> {
        (self.matchings.iter()).find(|m| m.has(&value.instance, &value.parameter))
    }

    /// The furthest that the samples change `value` to both sides.
    pub(super) fn ends_of(&self, value: &Toleranced) -> [Adjustment; 2] {
        match self.matching_of(value) {
            Some(matching) => ends_together(value.tolerance, matching.tolerance),
            None => [value.tolerance.low(), value.tolerance.high()],
        }
    }

    /// What the samples vary, each independently of the others: first what matched values have in common, then
    /// each value.
    pub(crate) fn variables(&self) -> Vec<Variable<'_>> {
        let common = self.matchings.iter().filter_map(|matching| {
            let values: Vec<&Toleranced> = (self.tolerances())
                .filter(|t| matching.has(&t.instance, &t.parameter))
                .collect();
            let (instance, parameter) = matching.values.first()?;
            Some(Variable {
                // `None` if `retain_tolerances` left none of them.
                tolerance: values.first()?.tolerance,
                values,
                key: (instance, parameter),
                is_common: true,
            })
        });
        let own = self.tolerances().map(|value| Variable {
            tolerance: (self.matching_of(value)).map_or(value.tolerance, |m| m.tolerance),
            values: vec![value],
            key: (&value.instance, &value.parameter),
            is_common: false,
        });
        common.chain(own).collect()
    }
}

/// The ends of `tolerance` and `matching` together, which are of the same kind.
fn ends_together(tolerance: Tolerance, matching: Tolerance) -> [Adjustment; 2] {
    [
        tolerance.low().and(matching.low()),
        tolerance.high().and(matching.high()),
    ]
}
