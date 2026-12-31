//! Finding the worst corners from the results with one value changed at a time.

use std::{cmp::Ordering, fmt, panic};

use crate::spice::{
    SpiceDeck, SpiceNetlist, spice_number,
    variation::{
        Adjustment, Parameter, Sample, SampleError, SampleResults, Samples, Variation,
        run::checked,
        samples::{End, MAX_CORNERS, Origin},
    },
};

/// Values that are not monotonic and change the metric by less than this part of the largest span are
/// not combined in the worst corners: they may look like this from numerical errors alone, and have
/// hardly any effect.
const NEGLIGIBLE_SPAN: f64 = 1e-3;

/// The same for a part of the nominal metric, for a metric that no value has an effect on: all the
/// spans are numerical errors.
const NEGLIGIBLE_CHANGE: f64 = 1e-6;

/// How a metric changes when one value goes to the ends of its tolerance and the others stay
/// nominal, from [`SampleResults::sensitivities`].
///
/// Its [`Display`](fmt::Display) is e.g.
/// `/r1 value ×0.99 / ×1.01 at 85 °C: 10.9 / 11.1, nominal 11`, followed by `(not monotonic)` if
/// so, or by `(negligible)` if it only looks so ([`Sensitivity::is_negligible`]). For matched values, it
/// starts with `/r1 value, /r2 value in common ×0.99 / ×1.01`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Sensitivity {
    /// The instance path of the part, the first one if `in_common` has several.
    pub instance: String,
    /// The value that changes.
    pub parameter: Parameter,
    /// If this is the effect of the tolerance that matched values have in common
    /// ([`SpiceNetlist::with_matching`]): the instance paths and the parameters of all of them, which change
    /// together. Empty for one value on its own, also a matched one.
    pub in_common: Vec<(String, Parameter)>,
    /// The temperature of the samples in °C, or `None` for the default of the deck.
    pub temperature: Option<f64>,
    /// The low end of the tolerance.
    pub low: Adjustment,
    /// The high end of the tolerance.
    pub high: Adjustment,
    /// The metric with every value nominal.
    pub nominal: f64,
    /// The metric with the value at the low end of its tolerance.
    pub at_low: f64,
    /// The metric with the value at the high end of its tolerance.
    pub at_high: f64,
    /// [`Sensitivity::is_negligible`], which depends on the other values.
    negligible: bool,
}

impl Sensitivity {
    /// How far the metric moves: the difference between the highest and the lowest of the
    /// nominal one and the ones at the two ends.
    pub fn span(&self) -> f64 {
        let values = [self.at_low, self.at_high];
        let highest = values.iter().copied().fold(self.nominal, f64::max);
        let lowest = values.iter().copied().fold(self.nominal, f64::min);
        // Also when all are the same infinity.
        if highest == lowest {
            0.0
        } else {
            highest - lowest
        }
    }

    /// Whether the nominal metric is between the ones at the two ends. If not, both ends move it
    /// to the same side: the metric has an extreme inside the range, such as the mistuning of a
    /// resonance or the distance from a target, and may be more extreme between the points tried.
    /// Add Monte Carlo samples for it.
    ///
    /// A value with hardly any effect may look like this from the numerical errors of the simulation
    /// alone: see [`is_negligible`](Sensitivity::is_negligible).
    pub fn is_monotonic(&self) -> bool {
        !(self.at_low < self.nominal && self.at_high < self.nominal
            || self.at_low > self.nominal && self.at_high > self.nominal)
    }

    /// Whether the value has hardly any effect on the metric: its [`span`](Sensitivity::span) is 0,
    /// less than 1/1000 of the largest finite one at the same temperature, or less than a millionth
    /// of the nominal metric. [`SampleResults::worst_corners`] does not combine such a value with
    /// the others if it is not monotonic.
    pub fn is_negligible(&self) -> bool {
        self.negligible
    }

    /// Makes the change `adjustment` in `variation`, on top of the others.
    fn apply(&self, variation: &mut Variation, adjustment: Adjustment) {
        if self.in_common.is_empty() {
            variation.compose(&self.instance, &self.parameter, adjustment);
        }
        for (instance, parameter) in &self.in_common {
            variation.compose(instance, parameter, adjustment);
        }
    }

    /// The adjustment that moves the metric the furthest towards `end`, `None` if neither end of
    /// the tolerance moves it there.
    fn towards(&self, end: End) -> Option<Adjustment> {
        let beyond = |a: f64, b: f64| match end {
            End::Low => a < b,
            End::High => a > b,
        };
        let (adjustment, value) = if beyond(self.at_high, self.at_low) {
            (self.high, self.at_high)
        } else {
            (self.low, self.at_low)
        };
        beyond(value, self.nominal).then_some(adjustment)
    }

    /// The end of the tolerance opposite to [`Self::towards`]: the worst one if the other values
    /// reverse the effect of this one. `None` if the value stays nominal there too.
    fn reversed(&self, end: End) -> Option<Adjustment> {
        match self.towards(end) {
            Some(worst) if worst == self.low => Some(self.high),
            Some(_) => Some(self.low),
            // One end is the nominal value, or changes nothing.
            None if self.is_monotonic() => self.towards(end.opposite()),
            None => None,
        }
    }
}

impl fmt::Display for Sensitivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = |n: f64| {
            if n.is_finite() {
                spice_number(n)
            } else {
                n.to_string()
            }
        };
        if self.in_common.is_empty() {
            write!(f, "{} {}", self.instance, self.parameter)?;
        } else {
            let names: Vec<_> = (self.in_common.iter().map(|(i, p)| format!("{i} {p}"))).collect();
            write!(f, "{} in common", names.join(", "))?;
        }
        write!(f, " {} / {}", self.low, self.high)?;
        if let Some(celsius) = self.temperature {
            write!(f, " at {celsius} °C")?;
        }
        write!(
            f,
            ": {} / {}, nominal {}",
            number(self.at_low),
            number(self.at_high),
            number(self.nominal)
        )?;
        if !self.is_monotonic() {
            let note = if self.negligible {
                "negligible"
            } else {
                "not monotonic"
            };
            write!(f, " ({note})")?;
        }
        Ok(())
    }
}

impl Samples {
    /// Runs the samples as [`Samples::run`] does, then the [`SampleResults::worst_corners`] of each of
    /// the `metrics` found from them, and gives the results of both, numbered through
    /// ([`SampleResults::chain`]).
    ///
    /// The samples must have the nominal one and those of [`Samples::one_at_a_time`], at each
    /// temperature with either. Others may be chained, such as [`Samples::monte_carlo`] ones to see
    /// that none is outside the worst corners.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceDeck, SpiceNetlist, variation::Samples};
    /// # struct Response { gain: f64, cutoff: f64 }
    /// # fn simulate(deck: SpiceDeck) -> Result<Response, std::io::Error> { unimplemented!() }
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let results = Samples::nominal()
    ///     .chain(Samples::one_at_a_time(&netlist))
    ///     .with_temperatures([-40.0, 25.0, 85.0])
    ///     .run_with_worst_corners(&netlist, simulate, &[&|r| r.gain, &|r| r.cutoff])?;
    /// let report = results
    ///     .limits()
    ///     .at_least("gain", "dB", 20.6, |r| r.gain)
    ///     .within("cutoff", "Hz", 1000.0..=1250.0, |r| r.cutoff)
    ///     .report();
    /// assert!(report.passed(), "{report}");
    /// # Ok(()) }
    /// ```
    ///
    /// The corners are those of the `metrics` only: give every metric that is checked on the results.
    /// What [`SampleResults::worst_corners`] says about values that are not monotonic, and about
    /// values whose effect depends on another one, applies here too.
    ///
    /// # Errors
    /// As [`Samples::run`], for either run.
    ///
    /// # Panics
    /// Before anything is run, if `metrics` is empty, or the samples have not those described above.
    /// Then as [`Samples::run`] and [`SampleResults::worst_corners`].
    #[track_caller]
    pub fn run_with_worst_corners<T, E, F>(
        &self,
        netlist: &SpiceNetlist,
        simulate: F,
        metrics: &[&dyn Fn(&T) -> f64],
    ) -> Result<SampleResults<T>, SampleError<E>>
    where
        T: Send,
        E: Send,
        F: Fn(SpiceDeck) -> Result<T, E> + Sync,
    {
        assert!(
            !metrics.is_empty(),
            "there are no metrics to find the worst corners of (`Samples::run` runs the samples alone)"
        );
        check_one_at_a_time(&by_temperature(self.iter().map(|sample| (sample, &()))));

        let results = self.run(netlist, &simulate)?;
        let mut corners: Option<Samples> = None;
        // A loop rather than a closure, so that the panic is at the caller.
        for metric in metrics {
            let of_metric = results.worst_corners(metric);
            corners = Some(match corners {
                Some(corners) => corners.chain(of_metric),
                None => of_metric,
            });
        }
        let mut corners = corners.expect("there is a metric");
        corners.threads = self.threads;
        // A failure names the sample by its number in the results of both runs.
        corners.renumber_from(results.len());
        Ok(results.chain(corners.run(netlist, &simulate)?))
    }
}

/// The results at one temperature that the sensitivities are made from.
struct AtTemperature<'a, T> {
    temperature: Option<f64>,
    nominal: Option<(&'a Sample, &'a T)>,
    one_at_a_time: Vec<(End, &'a Sample, &'a T)>,
}

impl<T> SampleResults<T> {
    /// How much each value with a tolerance changes `metric` on its own: those of the first
    /// temperature first, and at each temperature the one that changes it the most first.
    ///
    /// The results must have the nominal sample and the ones of [`Samples::one_at_a_time`] at each
    /// temperature; other samples are ignored.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceDeck, SpiceNetlist, variation::Samples};
    /// # struct Response { gain: f64, cutoff: f64 }
    /// # fn simulate(deck: SpiceDeck) -> Result<Response, std::io::Error> { unimplemented!() }
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let one = Samples::nominal()
    ///     .chain(Samples::one_at_a_time(&netlist))
    ///     .with_temperatures([-40.0, 25.0, 85.0])
    ///     .run(&netlist, simulate)?;
    /// for sensitivity in one.sensitivities(|r| r.gain) {
    ///     println!("{sensitivity}");
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    /// If the results have no samples of [`Samples::one_at_a_time`], or at some temperature those
    /// without the nominal one or the nominal one without those, or `metric` is NaN for one of
    /// them.
    #[track_caller]
    pub fn sensitivities(&self, metric: impl Fn(&T) -> f64) -> Vec<Sensitivity> {
        self.sensitivities_by_temperature(&metric)
            .into_iter()
            .flat_map(|(_, mut sensitivities)| {
                sensitivities
                    .sort_by(|a, b| b.span().partial_cmp(&a.span()).unwrap_or(Ordering::Equal));
                sensitivities
            })
            .collect()
    }

    /// The corners expected to give the lowest and the highest `metric`, in this order for each
    /// temperature: each value at the end of its tolerance that moves the metric the furthest that
    /// way on its own. Run them to get the extremes of the metric with many tolerances:
    /// 2n + 1 samples and 2 for each metric, instead of the 2ⁿ of [`Samples::corners`].
    /// [`Samples::run_with_worst_corners`] does both runs.
    ///
    /// If both ends of a tolerance move the metric the same way ([`Sensitivity::is_monotonic`]),
    /// which of them is worse depends on the other values. There is then a corner for every
    /// combination of the ends of such values in that direction, and they are nominal in the opposite
    /// one. As these values may also reverse the effect of the others, each combination is made twice
    /// if there are others: with the others at the ends that are the worst on their own, and with all
    /// of them at the opposite ends. This is how the distance from a target behaves: take the value
    /// itself as the metric (`|r| r.gain`, not `|r| (r.gain - 11.0).abs()`) and check the lowest and
    /// the highest.
    /// Such a value is not combined if it has hardly any effect ([`Sensitivity::is_negligible`]).
    ///
    /// The results must have the nominal sample and the ones of [`Samples::one_at_a_time`] at each
    /// temperature; other samples are ignored.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceDeck, SpiceNetlist, variation::Samples};
    /// # struct Response { gain: f64, cutoff: f64 }
    /// # fn simulate(deck: SpiceDeck) -> Result<Response, std::io::Error> { unimplemented!() }
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let one = Samples::nominal()
    ///     .chain(Samples::one_at_a_time(&netlist))
    ///     .run(&netlist, simulate)?;
    /// let worst = one
    ///     .worst_corners(|r| r.gain)
    ///     .chain(one.worst_corners(|r| r.cutoff))
    ///     .run(&netlist, simulate)?;
    /// let (sample, lowest) = worst.lowest_by(|r| r.gain);
    /// assert!(lowest.gain > 10.5, "{} at {sample}", lowest.gain);
    /// # Ok(()) }
    /// ```
    ///
    /// These are the extremes if the metric moves one way with each value, whatever the other
    /// values are. A value that is monotonic with the others nominal, but whose effect changes
    /// direction with another value, is not seen (apart from all of them together, as above): check
    /// with [`Samples::monte_carlo`] that no sample is outside.
    ///
    /// # Panics
    /// As [`SampleResults::sensitivities`], and if the corners for the values that are not
    /// monotonic would be more than [`MAX_CORNERS`] in one direction at a temperature.
    #[track_caller]
    pub fn worst_corners(&self, metric: impl Fn(&T) -> f64) -> Samples {
        let mut samples = Vec::new();
        // Loops rather than closures, so that the panic is at the caller.
        for (temperature, sensitivities) in self.sensitivities_by_temperature(&metric) {
            for end in [End::Low, End::High] {
                let is_combined = |s: &Sensitivity| {
                    !s.is_monotonic() && s.towards(end).is_some() && !s.negligible
                };
                let combined = sensitivities.iter().filter(|s| is_combined(s)).count();
                // The combined values may move the metric past its extreme, where the others have
                // the opposite effect. Without combined values, the corner of the other direction
                // has all of them at the opposite ends already.
                let is_reversed = combined > 0
                    && (sensitivities.iter())
                        .any(|s| !is_combined(s) && !s.negligible && s.reversed(end).is_some());
                let doublings = combined + usize::from(is_reversed);
                assert!(
                    doublings <= MAX_CORNERS.ilog2() as usize,
                    "both ends of {combined} tolerances move the metric the same way, which makes \
                     2^{doublings} worst corners, more than {MAX_CORNERS}; take the value itself as \
                     the metric instead of its distance from a target, take \
                     `Samples::monte_carlo` instead, or leave out tolerances with \
                     `SpiceNetlist::retain_tolerances`"
                );
                let mut directions = vec![Sensitivity::towards as fn(&Sensitivity, End) -> _];
                if is_reversed {
                    directions.push(Sensitivity::reversed);
                }
                for worst_end in directions {
                    let mut variations = vec![Variation::new()];
                    for s in &sensitivities {
                        let ends = if is_combined(s) {
                            vec![s.low, s.high]
                        } else if let Some(worst) = worst_end(s, end) {
                            vec![worst]
                        } else {
                            continue; // Nominal.
                        };
                        let with = |v: &Variation, end| {
                            let mut v = v.clone();
                            s.apply(&mut v, end);
                            v
                        };
                        variations = (variations.iter())
                            .flat_map(|v| ends.iter().map(|&end| with(v, end)).collect::<Vec<_>>())
                            .collect();
                    }
                    samples.extend(
                        (variations.into_iter())
                            .map(|v| Sample::at(Origin::WorstCorner(end), v, temperature)),
                    );
                }
            }
        }
        Samples::from_samples(samples)
    }

    /// The sensitivities at each temperature, in the order of the samples.
    #[track_caller]
    fn sensitivities_by_temperature(
        &self,
        metric: &dyn Fn(&T) -> f64,
    ) -> Vec<(Option<f64>, Vec<Sensitivity>)> {
        let caller = panic::Location::caller();
        let groups = by_temperature(self.iter());
        check_one_at_a_time(&groups);
        let mut sensitivities_of_groups = Vec::new();
        for group in groups {
            let (sample, value) = group.nominal.expect("the groups are checked");
            let nominal = checked(metric(value), sample, caller);
            let mut sensitivities: Vec<Sensitivity> = Vec::new();
            let of_end = |wanted: End| {
                (group.one_at_a_time.iter())
                    .filter(move |(end, ..)| *end == wanted)
                    .map(|&(_, sample, value)| (changed(sample), sample, value))
            };
            for ((instance, parameter, low), low_sample, low_value) in of_end(End::Low) {
                let is_common = low_sample.is_common();
                let same = |common: bool, i: &str, p: &Parameter| {
                    common == is_common && i == instance && p.matches(parameter)
                };
                if (sensitivities.iter())
                    .any(|s| same(!s.in_common.is_empty(), &s.instance, &s.parameter))
                {
                    continue; // Chained twice.
                }
                let ((_, _, high), high_sample, high_value) = of_end(End::High)
                    .find(|((i, p, _), sample, _)| same(sample.is_common(), i, p))
                    .expect("the samples of both ends are made together");
                sensitivities.push(Sensitivity {
                    instance: instance.to_string(),
                    parameter: parameter.clone(),
                    in_common: (low_sample.variation().iter())
                        .filter(|_| is_common)
                        .map(|(i, p, _)| (i.to_string(), p.clone()))
                        .collect(),
                    temperature: group.temperature,
                    low,
                    high,
                    nominal,
                    at_low: checked(metric(low_value), low_sample, caller),
                    at_high: checked(metric(high_value), high_sample, caller),
                    negligible: false,
                });
            }
            mark_negligible(&mut sensitivities);
            sensitivities_of_groups.push((group.temperature, sensitivities));
        }
        sensitivities_of_groups
    }
}

/// The nominal sample and the ones with one value changed, by temperature in the order of the
/// samples. A temperature with neither is left out.
fn by_temperature<'a, T>(
    results: impl Iterator<Item = (&'a Sample, &'a T)>,
) -> Vec<AtTemperature<'a, T>> {
    let mut groups: Vec<AtTemperature<'a, T>> = Vec::new();
    for (sample, value) in results {
        let origin = sample.origin();
        if !matches!(origin, Origin::Nominal | Origin::OneAtATime(_)) {
            continue;
        }
        let temperature = sample.temperature();
        let i = groups
            .iter()
            .position(|group| group.temperature == temperature)
            .unwrap_or_else(|| {
                groups.push(AtTemperature {
                    temperature,
                    nominal: None,
                    one_at_a_time: Vec::new(),
                });
                groups.len() - 1
            });
        match origin {
            Origin::OneAtATime(end) => groups[i].one_at_a_time.push((end, sample, value)),
            _ => {
                groups[i].nominal.get_or_insert((sample, value));
            }
        }
    }
    groups
}

/// Checks that each temperature has both the nominal sample and the ones with one value changed, and
/// that there is one.
#[track_caller]
fn check_one_at_a_time<T>(groups: &[AtTemperature<'_, T>]) {
    assert!(
        !groups.is_empty(),
        "there are no samples with one value changed (run \
         `Samples::nominal().chain(Samples::one_at_a_time(&netlist))`)"
    );
    // A loop rather than a closure, so that the panics are at the caller.
    for group in groups {
        let at = group
            .temperature
            .map_or(String::new(), |celsius| format!(" at {celsius} °C"));
        assert!(
            group.nominal.is_some(),
            "there is no nominal sample{at} to compare with (chain `Samples::nominal()` before \
             `with_temperatures`)"
        );
        assert!(
            !group.one_at_a_time.is_empty(),
            "there is a nominal sample{at} but none with one value changed (chain \
             `Samples::one_at_a_time` before `with_temperatures`)"
        );
    }
}

/// Sets [`Sensitivity::is_negligible`] of the values at one temperature.
fn mark_negligible(sensitivities: &mut [Sensitivity]) {
    // An infinite span is never negligible, and does not make the others so.
    let spans = sensitivities.iter().map(Sensitivity::span);
    let least = spans.filter(|s| s.is_finite()).fold(0.0, f64::max) * NEGLIGIBLE_SPAN;
    for s in sensitivities {
        let span = s.span();
        s.negligible = span == 0.0 || span < least || span < s.nominal.abs() * NEGLIGIBLE_CHANGE;
    }
}

/// The only value changed in a sample of [`Samples::one_at_a_time`], or the first of matched ones.
fn changed(sample: &Sample) -> (&str, &Parameter, Adjustment) {
    let mut adjustments = sample.variation().iter();
    adjustments.next().expect("one value is changed")
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        naming::NetLabel,
        parts::PartExt,
        spice::variation::Tolerance,
        test_parts::{Resistor, spice_netlist},
    };

    /// Resistors of 1k between `A` and `GND`, named `r0`, `r1`, ..., with the tolerances.
    fn resistors(tolerances: &[Tolerance]) -> SpiceNetlist {
        let mut circuit = CircuitBuilder::new();
        for (i, tolerance) in tolerances.iter().enumerate() {
            let part = Resistor("1k").with_tolerance(*tolerance);
            let r = circuit.instantiate_part(Named(&format!("r{i}"), part));
            circuit.label(r["1"], NetLabel::local("A"));
            circuit.label(r["2"], NetLabel::global("GND"));
        }
        spice_netlist(&circuit)
    }

    /// The resistances of the deck in kΩ, and its temperature (25 °C by default).
    fn read(deck: SpiceDeck) -> Result<(Vec<f64>, f64), Infallible> {
        let text = deck.to_string();
        let values = (text.lines().filter(|line| line.starts_with('R')))
            .map(|line| {
                // `1k` if nominal, a number in Ω if varied.
                let value = line.split_whitespace().last().unwrap();
                match value.strip_suffix('k') {
                    Some(kilo) => kilo.parse().unwrap(),
                    None => value.parse::<f64>().unwrap() / 1e3,
                }
            })
            .collect();
        let temperature = (text.lines())
            .find_map(|line| line.strip_prefix(".temp "))
            .map_or(25.0, |celsius| celsius.parse().unwrap());
        Ok((values, temperature))
    }

    fn one_at_a_time(netlist: &SpiceNetlist) -> Samples {
        Samples::nominal().chain(Samples::one_at_a_time(netlist))
    }

    fn described(samples: &Samples) -> Vec<String> {
        samples.iter().map(ToString::to_string).collect()
    }

    type Read = (Vec<f64>, f64);

    /// Two stages of gain, each the ratio of two resistors with its own tolerance.
    fn gain((r, _): &Read) -> f64 {
        r[0] / r[1] * (1.0 + r[2] / r[3])
    }

    #[test]
    fn test_worst_corners_are_those_of_all_the_corners() {
        let netlist = resistors(&[
            Tolerance::percent(1.0),
            Tolerance::range(-20.0, 80.0),
            Tolerance::percent(5.0),
            Tolerance::absolute(-100.0, 20.0),
            // Without an effect on the gain.
            Tolerance::percent(10.0),
        ]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let corners = one.worst_corners(gain);
        assert_eq!(
            described(&corners),
            [
                "#0 (worst corner, lowest): \
                 /r0 value ×0.99, /r1 value ×1.8, /r2 value ×0.95, /r3 value +20",
                "#1 (worst corner, highest): \
                 /r0 value ×1.01, /r1 value ×0.8, /r2 value ×1.05, /r3 value -100",
            ]
        );
        let worst = corners.run(&netlist, read).unwrap().stats(gain);
        let all = (Samples::corners(&netlist).run(&netlist, read))
            .unwrap()
            .stats(gain);
        assert_eq!((worst.min(), worst.max()), (all.min(), all.max()));

        let sensitivities = one.sensitivities(gain);
        let order: Vec<_> = sensitivities.iter().map(|s| s.instance.as_str()).collect();
        assert_eq!(order, ["/r1", "/r3", "/r2", "/r0", "/r4"]);
        assert!(sensitivities.iter().all(Sensitivity::is_monotonic));
        assert_eq!(sensitivities[4].span(), 0.0);
        assert_eq!(
            sensitivities[3].to_string(),
            "/r0 value ×0.99 / ×1.01: 1.98 / 2.02, nominal 2"
        );
    }

    #[test]
    fn test_not_monotonic() {
        // The mistuning of r0 and r1, 0 at the nominal values, and r2 in proportion.
        let mistuning = |(r, _): &Read| (r[0] - r[1]).abs() + r[2];
        let one_percent = Tolerance::percent(1.0);
        let netlist = resistors(&[Tolerance::range(-1.0, 2.0), one_percent, one_percent]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let sensitivities = one.sensitivities(mistuning);
        assert_eq!(sensitivities[0].instance, "/r0");
        assert!(!sensitivities[0].is_monotonic());
        assert!(sensitivities[0].to_string().ends_with("(not monotonic)"));
        assert!((sensitivities[0].span() - 0.02).abs() < 1e-9);
        // Nominal for the lowest, and every combination of the ends for the highest, with r2 at
        // either end.
        assert_eq!(
            described(&one.worst_corners(mistuning)),
            [
                "#0 (worst corner, lowest): /r2 value ×0.99",
                "#1 (worst corner, highest): /r0 value ×0.99, /r1 value ×0.99, /r2 value ×1.01",
                "#2 (worst corner, highest): /r0 value ×0.99, /r1 value ×1.01, /r2 value ×1.01",
                "#3 (worst corner, highest): /r0 value ×1.02, /r1 value ×0.99, /r2 value ×1.01",
                "#4 (worst corner, highest): /r0 value ×1.02, /r1 value ×1.01, /r2 value ×1.01",
                "#5 (worst corner, highest): /r0 value ×0.99, /r1 value ×0.99, /r2 value ×0.99",
                "#6 (worst corner, highest): /r0 value ×0.99, /r1 value ×1.01, /r2 value ×0.99",
                "#7 (worst corner, highest): /r0 value ×1.02, /r1 value ×0.99, /r2 value ×0.99",
                "#8 (worst corner, highest): /r0 value ×1.02, /r1 value ×1.01, /r2 value ×0.99",
            ]
        );
        // The other way round.
        let corners = one.worst_corners(|r| -mistuning(r));
        assert_eq!(corners.len(), 9);
        assert_eq!(
            corners.get(8).unwrap().to_string(),
            "#8 (worst corner, highest): /r2 value ×0.99"
        );
    }

    /// The end of each resistor that moves the distance from the target more is the lower one, and
    /// both at the lower end leave the divider as it is.
    #[test]
    fn test_distance_from_a_target() {
        let distance = |(r, _): &Read| (r[1] / (r[0] + r[1]) - 0.5).abs();
        let netlist = resistors(&[Tolerance::percent(10.0), Tolerance::percent(10.0)]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let worst = one.worst_corners(distance).run(&netlist, read).unwrap();
        let all = Samples::corners(&netlist).run(&netlist, read).unwrap();
        assert!((worst.stats(distance).max() - 0.05).abs() < 1e-9);
        assert_eq!(worst.stats(distance).max(), all.stats(distance).max());
    }

    /// The values that are not monotonic move the sum past the target, where the others have the
    /// opposite effect.
    #[test]
    fn test_distance_from_a_target_with_asymmetric_tolerances() {
        let wide = Tolerance::range(-20.0, 80.0);
        for (tolerances, targets) in [
            // The first two are not monotonic for the targets near the nominal sum.
            ([wide, wide, Tolerance::percent(5.0)], [3.03, 3.2, 3.5, 4.0]),
            // One end of the last one is the nominal value, on either side.
            (
                [wide, wide, Tolerance::range(0.0, 5.0)],
                [3.03, 3.2, 3.5, 4.0],
            ),
            (
                [wide, wide, Tolerance::range(-5.0, 0.0)],
                [2.99, 3.2, 3.5, 4.0],
            ),
        ] {
            let netlist = resistors(&tolerances);
            let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
            let all = Samples::corners(&netlist).run(&netlist, read).unwrap();
            for target in targets {
                let distance = |(r, _): &Read| (r.iter().sum::<f64>() - target).abs();
                let worst = one.worst_corners(distance).run(&netlist, read).unwrap();
                let (worst, all) = (worst.stats(distance).max(), all.stats(distance).max());
                assert!((worst - all).abs() < 1e-9, "{target}: {worst} vs {all}");
            }
        }
    }

    /// Numerical errors make a value without an effect look not monotonic.
    #[test]
    fn test_negligible_values_are_not_combined() {
        let netlist = resistors(&[Tolerance::percent(1.0); 12]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let noise = |(r, _): &Read| r[1..].iter().map(|r| (r - 1.0).abs()).sum::<f64>();
        assert_eq!(one.worst_corners(|r| r.0[0] + 1e-5 * noise(r)).len(), 2);
        // Also if no value has an effect.
        assert_eq!(one.worst_corners(|r| 1.0 + 1e-6 * noise(r)).len(), 2);
    }

    /// The list of sensitivities says the same as the worst corners do.
    #[test]
    fn test_negligible_values_are_displayed_so() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        // `ends` for r1 at the ends of its tolerance, and `effect` of r0 in proportion.
        let of_r1 = |nominal: f64, ends: [f64; 2], effect: f64| {
            let metric = |(r, _): &Read| {
                let value = match r[1] {
                    r if r < 0.995 => ends[0],
                    r if r > 1.005 => ends[1],
                    _ => nominal,
                };
                value + effect * (r[0] - 1.0)
            };
            let sensitivities = one.sensitivities(metric);
            let r1 = sensitivities.into_iter().find(|s| s.instance == "/r1");
            (r1.unwrap(), one.worst_corners(metric).len())
        };
        // A real simulation: 7e-8 of the nominal metric.
        let (s, corners) = of_r1(0.6572035587, [0.6572036038, 0.6572035942], 0.0);
        assert!(s.is_negligible() && !s.is_monotonic());
        assert!(s.to_string().ends_with(" (negligible)"), "{s}");
        assert_eq!(corners, 2);
        // Small next to r0, which moves the metric by 0.02.
        let (s, corners) = of_r1(1.0, [1.00001, 1.00001], 1.0);
        assert!(s.to_string().ends_with(" (negligible)"), "{s}");
        assert_eq!(corners, 2);
        let (s, corners) = of_r1(1.0, [1.001, 1.001], 1.0);
        assert!(!s.is_negligible());
        assert!(s.to_string().ends_with(" (not monotonic)"), "{s}");
        assert!(corners > 2);
        // One way: nothing is said.
        let (s, _) = of_r1(1.0, [0.999995, 1.000005], 1.0);
        assert!(s.is_negligible() && s.is_monotonic());
        assert!(s.to_string().ends_with("nominal 1"), "{s}");
        // No effect at all, also of a metric of 0.
        assert!(of_r1(0.0, [0.0, 0.0], 0.0).0.is_negligible());
        // An infinite effect is not negligible, nor makes the others so.
        let (s, _) = of_r1(1.0, [f64::INFINITY, f64::INFINITY], 1.0);
        assert!(!s.is_negligible());
        assert!(s.to_string().ends_with(" (not monotonic)"), "{s}");
        let metric = |(r, _): &Read| if r[1] == 1.0 { r[0] } else { f64::INFINITY };
        assert!(one.sensitivities(metric).iter().all(|s| !s.is_negligible()));
    }

    #[test]
    #[should_panic(expected = "both ends of 11 tolerances move the metric the same way")]
    fn test_too_many_values_to_combine() {
        let netlist = resistors(&[Tolerance::percent(1.0); 11]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let _ = one.worst_corners(|(r, _)| (r.iter().sum::<f64>() - 11.0).abs());
    }

    /// The distance of the sum of the first ten from a target, and the last one in proportion.
    fn ten_combined_and(tolerance: Tolerance, effect: f64) -> Samples {
        let mut tolerances = [Tolerance::percent(1.0); 11];
        tolerances[10] = tolerance;
        let netlist = resistors(&tolerances);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        one.worst_corners(|(r, _)| (r[..10].iter().sum::<f64>() - 10.0).abs() + effect * r[10])
    }

    #[test]
    fn test_negligible_values_do_not_double_the_corners() {
        let samples = ten_combined_and(Tolerance::percent(1.0), 1e-5);
        assert_eq!(samples.len(), 1 + MAX_CORNERS);
    }

    #[test]
    #[should_panic(expected = "10 tolerances move the metric the same way, which makes 2^11 worst")]
    fn test_too_many_values_to_combine_with_another() {
        let _ = ten_combined_and(Tolerance::percent(1.0), 1.0);
    }

    /// The direction of a value may depend on the temperature.
    #[test]
    fn test_worst_corners_by_temperature() {
        let metric = |(r, celsius): &Read| r[0] * (celsius - 25.0);
        let netlist = resistors(&[Tolerance::percent(1.0)]);
        let one = one_at_a_time(&netlist)
            .with_temperatures([-40.0, 85.0])
            // Ignored.
            .chain(Samples::monte_carlo(&netlist, 3, 1).with_temperatures([0.0]))
            .run(&netlist, read)
            .unwrap();
        assert_eq!(
            described(&one.worst_corners(metric)),
            [
                "#0 (worst corner, lowest) at -40 °C: /r0 value ×1.01",
                "#1 (worst corner, highest) at -40 °C: /r0 value ×0.99",
                "#2 (worst corner, lowest) at 85 °C: /r0 value ×0.99",
                "#3 (worst corner, highest) at 85 °C: /r0 value ×1.01",
            ]
        );
        let temperatures: Vec<_> = (one.sensitivities(metric).iter())
            .map(|s| s.temperature)
            .collect();
        assert_eq!(temperatures, [Some(-40.0), Some(85.0)]);
    }

    /// An infinite metric (e.g. a margin without a crossing) is a value like the others.
    #[test]
    fn test_infinite_metric() {
        let netlist = resistors(&[Tolerance::percent(1.0)]);
        let one = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let constant = &one.sensitivities(|_| f64::INFINITY)[0];
        assert_eq!(constant.span(), 0.0);
        let crossing = |(r, _): &Read| if r[0] > 1.005 { f64::INFINITY } else { r[0] };
        let crossing = one.sensitivities(crossing);
        assert_eq!(crossing[0].span(), f64::INFINITY);
        assert!(crossing[0].to_string().contains("0.99 / inf, nominal 1"));
    }

    fn sensitivities_of(samples: impl Fn(&SpiceNetlist) -> Samples) {
        let netlist = resistors(&[Tolerance::percent(1.0)]);
        let results = samples(&netlist).run(&netlist, read).unwrap();
        let _ = results.sensitivities(|(r, _)| r[0]);
    }

    #[test]
    #[should_panic(expected = "there are no samples with one value changed")]
    fn test_only_corners() {
        sensitivities_of(Samples::corners);
    }

    #[test]
    #[should_panic(expected = "there is a nominal sample but none with one value changed")]
    fn test_only_nominal() {
        sensitivities_of(|_| Samples::nominal());
    }

    #[test]
    #[should_panic(expected = "there is no nominal sample at 85 °C")]
    fn test_nominal_at_another_temperature() {
        sensitivities_of(|netlist| {
            let one = Samples::one_at_a_time(netlist);
            one.with_temperatures([85.0]).chain(Samples::nominal())
        });
    }

    #[test]
    #[should_panic(expected = "the metric is NaN for sample #0 (nominal)")]
    fn test_nan() {
        let netlist = resistors(&[Tolerance::percent(1.0)]);
        let results = one_at_a_time(&netlist).run(&netlist, read).unwrap();
        let _ = results.worst_corners(|_| f64::NAN);
    }

    /// The same samples and results as the two runs made by hand.
    #[test]
    fn test_run_with_worst_corners() {
        let sum = |(r, _): &Read| r[0] + r[1];
        let ratio = |(r, celsius): &Read| r[0] / r[1] * (celsius - 25.0);
        let netlist = resistors(&[Tolerance::percent(1.0), Tolerance::range(-20.0, 80.0)]);
        let samples = one_at_a_time(&netlist)
            .chain(Samples::monte_carlo(&netlist, 5, 1))
            .with_temperatures([-40.0, 85.0]);
        let results = samples
            .run_with_worst_corners(&netlist, read, &[&sum, &ratio])
            .unwrap();

        let first = samples.run(&netlist, read).unwrap();
        let corners = first.worst_corners(sum).chain(first.worst_corners(ratio));
        let second = corners.run(&netlist, read).unwrap();
        assert_eq!((first.len(), second.len()), (20, 8));
        assert_eq!(results, first.clone().chain(second));
        let indices: Vec<_> = results.iter().map(|(sample, _)| sample.index()).collect();
        assert_eq!(indices, (0..28).collect::<Vec<_>>());

        assert_eq!(results.sensitivities(sum), first.sensitivities(sum));
        let all = Samples::corners(&netlist).with_temperatures([-40.0, 85.0]);
        let all = all.run(&netlist, read).unwrap();
        for metric in [&sum as &dyn Fn(&Read) -> f64, &ratio] {
            let (stats, all) = (results.stats(metric), all.stats(metric));
            assert_eq!((stats.min(), stats.max()), (all.min(), all.max()));
        }
    }

    /// The type of the results is inferred in the list of metrics, and a metric that is the most
    /// extreme in the first run keeps that sample.
    #[test]
    fn test_extreme_in_the_first_run() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        // Both ends of both values lower it, and the effects cancel in every corner.
        let dip = |(r, _): &Read| -((r[0] - 1.0).abs() - (r[1] - 1.0).abs()).abs();
        let results = one_at_a_time(&netlist)
            .run_with_worst_corners(&netlist, read, &[&|r| r.0[0], &dip])
            .unwrap();
        let (sample, _) = results.lowest_by(dip);
        assert!(sample.to_string().contains("(one at a time)"), "{sample}");
        let report = (results.limits())
            .at_least("dip", "", -0.005, dip)
            .at_least("r0", "kΩ", 0.98, |r| r.0[0])
            .report();
        let violations: Vec<_> = report.violations().map(|item| item.name.as_str()).collect();
        assert_eq!(violations, ["dip"]);
        assert_eq!(report.samples(), results.len());
    }

    /// Fails for both resistors at their high ends, which only the second run has.
    fn fails_in_a_corner(deck: SpiceDeck) -> Result<Read, &'static str> {
        let Ok(read) = read(deck);
        if read.0.iter().all(|&r| r > 1.005) {
            Err("too high")
        } else {
            Ok(read)
        }
    }

    #[test]
    fn test_error_in_the_second_run() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        let error = one_at_a_time(&netlist)
            .run_with_worst_corners(&netlist, fails_in_a_corner, &[&|r| r.0[0] + r.0[1]])
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "sample #6 (worst corner, highest): /r0 value ×1.01, /r1 value ×1.01 failed: too high"
        );
    }

    #[test]
    #[should_panic(expected = "sample #6 (worst corner, highest): /r0 value ×1.01, /r1 value")]
    fn test_panic_in_the_second_run() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        let simulate = |deck| Ok::<_, Infallible>(fails_in_a_corner(deck).unwrap());
        let _ = one_at_a_time(&netlist).run_with_worst_corners(
            &netlist,
            simulate,
            &[&|r| r.0[0] + r.0[1]],
        );
    }

    /// The second run has as many threads as the first.
    #[test]
    fn test_threads_of_the_second_run() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        let caller = std::thread::current().id();
        let simulate = |deck| {
            // A single thread is that of the caller.
            assert_eq!(std::thread::current().id(), caller);
            read(deck)
        };
        let results = one_at_a_time(&netlist)
            .threads(std::num::NonZeroUsize::MIN)
            .run_with_worst_corners(&netlist, simulate, &[&gain_of_two])
            .unwrap();
        assert_eq!(results.len(), 7);
    }

    fn gain_of_two((r, _): &Read) -> f64 {
        r[0] / r[1]
    }

    /// `samples` is refused before anything is run.
    fn refused(samples: Samples, metrics: &[&dyn Fn(&Read) -> f64]) {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        let simulate = |_| -> Result<Read, Infallible> { panic!("a sample was run") };
        let _ = samples.run_with_worst_corners(&netlist, simulate, metrics);
    }

    #[test]
    #[should_panic(expected = "there are no metrics to find the worst corners of")]
    fn test_no_metrics() {
        refused(Samples::nominal(), &[]);
    }

    #[test]
    #[should_panic(expected = "there is a nominal sample but none with one value changed")]
    fn test_worst_corners_of_the_nominal_sample_only() {
        refused(Samples::nominal(), &[&gain_of_two]);
    }

    #[test]
    #[should_panic(expected = "there is no nominal sample to compare with")]
    fn test_worst_corners_without_the_nominal_sample() {
        let netlist = resistors(&[Tolerance::percent(1.0); 2]);
        refused(Samples::one_at_a_time(&netlist), &[&gain_of_two]);
    }
}
