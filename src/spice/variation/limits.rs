//! The limits of a specification, checked over the results of samples.

use std::{collections::BTreeMap, fmt, ops::RangeInclusive, panic::Location};

use crate::spice::{
    value::Sig,
    variation::{Sample, SampleResults, Variation, run::checked_as, samples::Origin},
};

/// The limits of a specification on the results of samples, from [`SampleResults::limits`]: one
/// call for each metric, then [`LimitCheck::report`].
#[derive(Debug, Clone)]
#[must_use = "the limits are only checked by the `LimitReport` of `report`"]
pub struct LimitCheck<'a, T> {
    results: &'a SampleResults<T>,
    items: Vec<LimitItem>,
    all_limits: DrawCounter<'a>,
}

impl<T> SampleResults<T> {
    /// Compares several metrics with their limits over all the samples, and reports every one of
    /// them: its nominal value, its lowest and highest values and the margin left.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::variation::SampleResults;
    /// struct Response {
    ///     gain: f64,
    ///     cutoff: f64,
    /// }
    ///
    /// # fn f(results: SampleResults<Response>) {
    /// let report = results
    ///     .limits()
    ///     .at_least("gain", "dB", 20.6, |r| r.gain)
    ///     .within("cutoff", "Hz", 1000.0..=1250.0, |r| r.cutoff)
    ///     .report();
    /// assert!(report.passed(), "{report}");
    /// # }
    /// ```
    pub fn limits(&self) -> LimitCheck<'_, T> {
        LimitCheck {
            results: self,
            items: Vec::new(),
            all_limits: DrawCounter::default(),
        }
    }
}

impl<T> LimitCheck<'_, T> {
    /// `metric` must be `low` or more. `name` and `unit` (`""` for a ratio) are for the report.
    ///
    /// # Panics
    /// If `name` is empty or already used, `low` is not finite, or `metric` is NaN for a result,
    /// naming its sample.
    #[track_caller]
    pub fn at_least(self, name: &str, unit: &str, low: f64, metric: impl Fn(&T) -> f64) -> Self {
        self.check(name, unit, (Some(low), None), metric)
    }

    /// `metric` must be `high` or less. `name` and `unit` (`""` for a ratio) are for the report.
    ///
    /// # Panics
    /// As [`at_least`](Self::at_least), for `high`.
    #[track_caller]
    pub fn at_most(self, name: &str, unit: &str, high: f64, metric: impl Fn(&T) -> f64) -> Self {
        self.check(name, unit, (None, Some(high)), metric)
    }

    /// `metric` must be in `range`, the ends included. `name` and `unit` (`""` for a ratio) are for
    /// the report.
    ///
    /// # Panics
    /// As [`at_least`](Self::at_least), for both ends, and if the range is empty.
    #[track_caller]
    pub fn within(
        self,
        name: &str,
        unit: &str,
        range: RangeInclusive<f64>,
        metric: impl Fn(&T) -> f64,
    ) -> Self {
        let (low, high) = range.into_inner();
        self.check(name, unit, (Some(low), Some(high)), metric)
    }

    /// The report of the limits.
    ///
    /// # Panics
    /// If no limit was given.
    #[track_caller]
    pub fn report(self) -> LimitReport {
        assert!(!self.items.is_empty(), "there are no limits to check");
        LimitReport {
            items: self.items,
            samples: self.results.len(),
            draws: self.all_limits.count(),
        }
    }

    #[track_caller]
    fn check(
        mut self,
        name: &str,
        unit: &str,
        (low, high): (Option<f64>, Option<f64>),
        metric: impl Fn(&T) -> f64,
    ) -> Self {
        let caller = Location::caller();
        assert!(!name.trim().is_empty(), "a limit needs a name");
        assert!(
            self.items.iter().all(|item| item.name != name),
            "there are two limits called `{name}`"
        );
        for limit in [low, high].into_iter().flatten() {
            assert!(
                limit.is_finite(),
                "a limit of `{name}` is not finite: {limit}"
            );
        }
        if let (Some(low), Some(high)) = (low, high) {
            assert!(
                low <= high,
                "the range {low} ..= {high} of `{name}` is empty"
            );
        }

        let quoted = format!("`{name}`");
        let value_of =
            |(sample, result)| (sample, checked_as(&quoted, metric(result), sample, caller));
        let mut values = self.results.iter().map(value_of).peekable();
        let first = *values.peek().expect("the results are not empty");
        let (mut lowest, mut highest) = (first, first);
        let mut nominal: Option<(f64, f64)> = None;
        let mut draws = DrawCounter::default();
        for (sample, value) in values {
            if value < lowest.1 {
                lowest = (sample, value);
            }
            if value > highest.1 {
                highest = (sample, value);
            }
            if sample.origin() == Origin::Nominal {
                let (low, high) = nominal.unwrap_or((value, value));
                nominal = Some((low.min(value), high.max(value)));
            }
            let passed =
                low.is_none_or(|low| value >= low) && high.is_none_or(|high| value <= high);
            draws.add(sample, passed);
            self.all_limits.add(sample, passed);
        }
        self.items.push(LimitItem {
            name: name.into(),
            unit: unit.into(),
            low,
            high,
            nominal: nominal.map(|(low, high)| low..=high),
            lowest: lowest.1,
            lowest_at: lowest.0.clone(),
            highest: highest.1,
            highest_at: highest.0.clone(),
            draws: draws.count(),
        });
        self
    }
}

/// Whether each Monte Carlo draw passed at every temperature: by its seed and number, with each of
/// its variations. The same seed and number give other values for another netlist or selection of
/// tolerances, which is another circuit.
#[derive(Debug, Clone, Default)]
struct DrawCounter<'a>(BTreeMap<(u64, usize), Vec<(&'a Variation, bool)>>);

impl<'a> DrawCounter<'a> {
    fn add(&mut self, sample: &'a Sample, passed: bool) {
        if let Origin::MonteCarlo { seed, draw } = sample.origin() {
            let variation = sample.variation();
            let circuits = self.0.entry((seed, draw)).or_default();
            match circuits.iter_mut().find(|(v, _)| *v == variation) {
                Some((_, all_passed)) => *all_passed &= passed,
                None => circuits.push((variation, passed)),
            }
        }
    }

    fn count(&self) -> Option<Draws> {
        let circuits = || self.0.values().flatten();
        (!self.0.is_empty()).then(|| Draws {
            passed: circuits().filter(|(_, passed)| *passed).count(),
            total: circuits().count(),
        })
    }
}

/// How many of the Monte Carlo draws are within the limits. A draw is one circuit as it may be
/// built: it passes if it does at every temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draws {
    /// The draws within the limits.
    pub passed: usize,
    /// All the draws.
    pub total: usize,
}

impl fmt::Display for Draws {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.passed, self.total)
    }
}

/// A metric of a [`LimitReport`] over the samples.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LimitItem {
    /// The name of the metric.
    pub name: String,
    /// Its unit, empty for a ratio.
    pub unit: String,
    /// The lowest value allowed.
    pub low: Option<f64>,
    /// The highest value allowed.
    pub high: Option<f64>,
    /// The nominal value, from its lowest to its highest over the temperatures. `None` without
    /// [`Samples::nominal`](crate::spice::variation::Samples::nominal) among the samples.
    pub nominal: Option<RangeInclusive<f64>>,
    /// The lowest value.
    pub lowest: f64,
    /// The sample of the lowest value (the first one of equals).
    pub lowest_at: Sample,
    /// The highest value.
    pub highest: f64,
    /// The sample of the highest value (the first one of equals).
    pub highest_at: Sample,
    /// The Monte Carlo draws within the limits, `None` without any. Corners do not count: they have
    /// no probability.
    pub draws: Option<Draws>,
}

impl LimitItem {
    /// Whether the value is within the limits for every sample.
    pub fn passed(&self) -> bool {
        self.margin() >= 0.0
    }

    /// The distance from the limits to the value nearest to them, in the unit of the metric;
    /// negative if a value is outside.
    pub fn margin(&self) -> f64 {
        let low = self.low.map(|low| self.lowest - low);
        let high = self.high.map(|high| high - self.highest);
        low.into_iter().chain(high).fold(f64::INFINITY, f64::min)
    }

    /// The limits, e.g. `>= 20.6 dB`.
    fn limits(&self) -> String {
        let unit = self.unit_suffix();
        match (self.low, self.high) {
            (Some(low), Some(high)) => format!(
                "{low:.5} .. {high:.5}{unit}",
                low = Sig(low),
                high = Sig(high)
            ),
            (Some(low), None) => format!(">= {:.5}{unit}", Sig(low)),
            (None, Some(high)) => format!("<= {:.5}{unit}", Sig(high)),
            (None, None) => unreachable!("a limit has an end"),
        }
    }

    fn unit_suffix(&self) -> String {
        if self.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", self.unit)
        }
    }
}

/// The result of [`SampleResults::limits`]: each metric with its limits, over the samples.
///
/// Its `Display` is a table of every metric, also of those within their limits, to see the margins,
/// followed by the samples of the values outside:
///
/// ```text
/// limits: 1 of 2 metrics outside (21 samples; 19/20 Monte Carlo draws within all limits)
///   metric  limits           nominal  lowest  highest  margin  draws
///   gain    >= 20.6 dB       20.828   20.66   20.99    0.06    20/20
///   cutoff  1000 .. 1250 Hz  1120     1041    1262     -12     19/20
/// error: cutoff is 1262 Hz at #7 (Monte Carlo, seed 1, draw 6): /c value ×0.951
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct LimitReport {
    items: Vec<LimitItem>,
    samples: usize,
    draws: Option<Draws>,
}

impl LimitReport {
    /// Every metric checked, in the order of the limits.
    pub fn items(&self) -> &[LimitItem] {
        &self.items
    }

    /// The metrics outside their limits.
    pub fn violations(&self) -> impl Iterator<Item = &LimitItem> {
        self.items.iter().filter(|item| !item.passed())
    }

    /// Whether every metric is within its limits for every sample.
    pub fn passed(&self) -> bool {
        self.violations().next().is_none()
    }

    /// The metric called `name`, if there is one.
    pub fn get(&self, name: &str) -> Option<&LimitItem> {
        self.items.iter().find(|item| item.name == name)
    }

    /// The number of samples.
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// The Monte Carlo draws within all the limits at once (the yield), `None` without any.
    pub fn draws(&self) -> Option<Draws> {
        self.draws
    }
}

impl fmt::Display for LimitReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.items.len();
        let metrics = if total == 1 { "metric" } else { "metrics" };
        match self.violations().count() {
            0 => write!(f, "limits: {total} {metrics} within")?,
            outside => write!(f, "limits: {outside} of {total} {metrics} outside")?,
        }
        let samples = if self.samples == 1 {
            "sample"
        } else {
            "samples"
        };
        write!(f, " ({} {samples}", self.samples)?;
        if let Some(draws) = self.draws {
            write!(f, "; {draws} Monte Carlo draws within all limits")?;
        }
        write!(f, ")")?;

        let number = |value: f64| format!("{:.5}", Sig(value));
        let header = [
            "metric", "limits", "nominal", "lowest", "highest", "margin", "draws",
        ];
        let mut rows = vec![header.map(String::from)];
        rows.extend(self.items.iter().map(|item| {
            let nominal = item.nominal.as_ref().map(|range| {
                let (low, high) = (number(*range.start()), number(*range.end()));
                if low == high {
                    low
                } else {
                    format!("{low} .. {high}")
                }
            });
            [
                item.name.clone(),
                item.limits(),
                nominal.unwrap_or_else(|| "-".into()),
                number(item.lowest),
                number(item.highest),
                number(item.margin()),
                item.draws.map_or_else(|| "-".into(), |d| d.to_string()),
            ]
        }));
        let widths: [usize; 7] = std::array::from_fn(|column| {
            let widths = rows.iter().map(|row| row[column].chars().count());
            widths.max().unwrap_or(0)
        });
        for row in &rows {
            let cells: Vec<String> = std::iter::zip(row, widths)
                .map(|(cell, width)| format!("{cell:width$}"))
                .collect();
            write!(f, "\n  {}", cells.join("  ").trim_end())?;
        }

        for item in self.violations() {
            let ends = [
                (
                    item.low.is_some_and(|low| item.lowest < low),
                    item.lowest,
                    &item.lowest_at,
                ),
                (
                    item.high.is_some_and(|high| item.highest > high),
                    item.highest,
                    &item.highest_at,
                ),
            ];
            for (_, value, sample) in ends.into_iter().filter(|(outside, ..)| *outside) {
                let (name, unit) = (&item.name, item.unit_suffix());
                write!(f, "\nerror: {name} is {}{unit} at {sample}", number(value))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        num::NonZeroUsize,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        naming::NetLabel,
        parts::PartExt,
        spice::{
            SpiceNetlist,
            variation::{Samples, Tolerance},
        },
        test_parts::{Resistor, spice_netlist},
    };

    /// A resistor `/r` of 1k ±1 %.
    fn netlist() -> SpiceNetlist {
        let mut circuit = CircuitBuilder::new();
        let part = Resistor("1k").with_tolerance(Tolerance::percent(1.0));
        let r = circuit.instantiate_part(Named("r", part));
        circuit.label(r["1"], NetLabel::local("IN"));
        circuit.label(r["2"], NetLabel::global("GND"));
        spice_netlist(&circuit)
    }

    /// Results with `values` for the `samples`, in order, without a simulation.
    fn results<T: Copy + Send + Sync>(samples: Samples, values: &[T]) -> SampleResults<T> {
        assert_eq!(samples.len(), values.len());
        let next = AtomicUsize::new(0);
        samples
            .threads(NonZeroUsize::MIN)
            .run(&netlist(), |_| {
                Ok::<_, ()>(values[next.fetch_add(1, Ordering::Relaxed)])
            })
            .unwrap()
    }

    /// The nominal sample and the two corners, with `values`.
    fn corners(values: [f64; 3]) -> SampleResults<f64> {
        let samples = Samples::nominal().chain(Samples::corners(&netlist()));
        results(samples, &values)
    }

    #[test]
    fn test_within_the_limits() {
        let results = corners([1.0, 0.5, 2.0]);
        // The ends are within the limits.
        let report = results
            .limits()
            .within("range", "V", 0.5..=2.0, |v| *v)
            .at_least("low", "V", 0.25, |v| *v)
            .at_most("ratio", "", 8.0, |v| v * 2.0)
            .report();
        assert!(report.passed());
        assert_eq!(report.violations().count(), 0);
        assert_eq!((report.samples(), report.draws()), (3, None));
        let margins: Vec<f64> = report.items().iter().map(LimitItem::margin).collect();
        assert_eq!(margins, [0.0, 0.25, 4.0]);
        let low = report.get("low").unwrap();
        assert_eq!((low.lowest, low.lowest_at.index()), (0.5, 1));
        assert_eq!((low.highest, low.highest_at.index()), (2.0, 2));
        assert_eq!(low.nominal, Some(1.0..=1.0));
        assert_eq!(report.get("other"), None);
        assert_eq!(
            report.to_string(),
            "limits: 3 metrics within (3 samples)
  metric  limits      nominal  lowest  highest  margin  draws
  range   0.5 .. 2 V  1        0.5     2        0       -
  low     >= 0.25 V   1        0.5     2        0.25    -
  ratio   <= 8        2        1       4        4       -"
        );
    }

    #[test]
    fn test_outside_the_limits() {
        let report = corners([1.0, 0.5, 2.0])
            .limits()
            .within("both", "V", 0.75..=1.5, |v| *v)
            .at_most("high", "V", 1.5, |v| *v)
            .at_most("fine", "V", 3.0, |v| *v)
            .report();
        assert!(!report.passed());
        let names: Vec<_> = report.violations().map(|item| &item.name).collect();
        assert_eq!(names, ["both", "high"]);
        assert_eq!(report.get("both").unwrap().margin(), -0.5);
        assert_eq!(
            report.to_string(),
            "limits: 2 of 3 metrics outside (3 samples)
  metric  limits         nominal  lowest  highest  margin  draws
  both    0.75 .. 1.5 V  1        0.5     2        -0.5    -
  high    <= 1.5 V       1        0.5     2        -0.5    -
  fine    <= 3 V         1        0.5     2        1       -
error: both is 0.5 V at #1 (corner): /r value ×0.99
error: both is 2 V at #2 (corner): /r value ×1.01
error: high is 2 V at #2 (corner): /r value ×1.01"
        );
    }

    /// The draws of two temperatures are the same circuits, and only they are counted.
    #[test]
    fn test_draws() {
        let netlist = netlist();
        let samples = Samples::nominal()
            .chain(Samples::corners(&netlist))
            .chain(Samples::monte_carlo(&netlist, 3, 7))
            .with_temperatures([0.0, 50.0]);
        // Nominal, two corners, three draws, at each temperature. The corners are outside.
        let values = [
            (1.0, 1.0),
            (9.0, 1.0),
            (9.0, 1.0),
            (1.0, 1.0),
            (3.0, 1.0),
            (1.0, 1.0),
            //
            (1.5, 1.0),
            (9.0, 1.0),
            (9.0, 1.0),
            (1.0, 1.0),
            (3.0, 1.0),
            (1.0, 3.0),
        ];
        let report = results(samples, &values)
            .limits()
            .at_most("a", "V", 2.0, |v| v.0)
            .at_most("b", "V", 2.0, |v| v.1)
            .at_most("c", "V", 10.0, |v| v.0)
            .report();
        let draws = |passed| Some(Draws { passed, total: 3 });
        let of = |name| report.get(name).unwrap().draws;
        assert_eq!((of("a"), of("b"), of("c")), (draws(2), draws(2), draws(3)));
        // Draw 1 is outside for `a`, draw 2 for `b`.
        assert_eq!(report.draws(), draws(1));
        assert_eq!(report.get("a").unwrap().nominal, Some(1.0..=1.5));
        let text = report.to_string();
        assert!(
            text.starts_with(
                "limits: 2 of 3 metrics outside (12 samples; 1/3 Monte Carlo draws within all limits)"
            ),
            "{text}"
        );
        assert!(
            text.contains("  1 .. 1.5  1       9        -7      2/3\n"),
            "{text}"
        );
    }

    /// The draws of another seed are other circuits.
    #[test]
    fn test_draws_of_two_seeds() {
        let netlist = netlist();
        let samples =
            Samples::monte_carlo(&netlist, 2, 1).chain(Samples::monte_carlo(&netlist, 2, 2));
        let report = results(samples, &[1.0; 4])
            .limits()
            .at_most("v", "V", 2.0, |v| *v)
            .report();
        assert_eq!(
            report.draws(),
            Some(Draws {
                passed: 4,
                total: 4
            })
        );
        assert_eq!(report.items()[0].nominal, None);
    }

    /// The same seed and numbers with other tolerances are other circuits, also when chained; the
    /// same draws chained twice are not.
    #[test]
    fn test_draws_of_other_tolerances() {
        let netlist = netlist();
        let wide = {
            let mut circuit = CircuitBuilder::new();
            let part = Resistor("1k").with_tolerance(Tolerance::percent(5.0));
            let r = circuit.instantiate_part(Named("r", part));
            circuit.label(r["1"], NetLabel::local("IN"));
            circuit.label(r["2"], NetLabel::global("GND"));
            spice_netlist(&circuit)
        };
        let samples = Samples::monte_carlo(&netlist, 2, 1)
            .chain(Samples::monte_carlo(&wide, 2, 1))
            .chain(Samples::monte_carlo(&netlist, 2, 1));
        let report = results(samples, &[1.0, 1.0, 1.0, 9.0, 1.0, 1.0])
            .limits()
            .at_most("v", "V", 2.0, |v| *v)
            .report();
        let expected = Some(Draws {
            passed: 3,
            total: 4,
        });
        assert_eq!(
            (report.draws(), report.items()[0].draws),
            (expected, expected)
        );
    }

    /// An infinite metric, such as a gain margin without a crossing, is a value like the others.
    #[test]
    fn test_infinite_metric() {
        let infinite = corners([f64::INFINITY; 3]);
        let report = infinite
            .limits()
            .at_least("margin", "dB", 6.0, |v| *v)
            .at_most("peak", "dB", 6.0, |v| *v)
            .report();
        let passed: Vec<bool> = report.items().iter().map(LimitItem::passed).collect();
        assert_eq!(passed, [true, false]);
        assert!(report.to_string().contains("peak is inf dB"), "{report}");
    }

    #[test]
    #[should_panic(expected = "`gain` is NaN for sample #1 (corner)")]
    fn test_nan() {
        let _ = corners([1.0, f64::NAN, 1.0])
            .limits()
            .at_least("gain", "", 0.0, |v| *v)
            .report();
    }

    #[test]
    #[should_panic(expected = "there are no limits to check")]
    fn test_no_limits() {
        let _ = corners([1.0; 3]).limits().report();
    }

    #[test]
    #[should_panic(expected = "there are two limits called `gain`")]
    fn test_same_name() {
        let results = corners([1.0; 3]);
        let check = results.limits().at_least("gain", "", 0.0, |v| *v);
        let _ = check.at_most("gain", "", 2.0, |v| *v);
    }

    #[test]
    #[should_panic(expected = "a limit of `gain` is not finite: NaN")]
    fn test_nan_limit() {
        let _ = corners([1.0; 3])
            .limits()
            .within("gain", "", f64::NAN..=1.0, |v| *v);
    }

    #[test]
    #[should_panic(expected = "the range 2 ..= 1 of `gain` is empty")]
    fn test_empty_range() {
        let range = RangeInclusive::new(2.0, 1.0);
        let _ = corners([1.0; 3]).limits().within("gain", "", range, |v| *v);
    }

    #[test]
    #[should_panic(expected = "a limit needs a name")]
    fn test_empty_name() {
        let _ = corners([1.0; 3]).limits().at_least("", "V", 1.0, |v| *v);
    }
}
