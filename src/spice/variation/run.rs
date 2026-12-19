//! Running the samples of a [`Samples`] in parallel, and their results.

use std::{
    any::Any,
    error::Error,
    fmt,
    num::NonZeroUsize,
    panic::{self, AssertUnwindSafe},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use crate::spice::{
    SpiceDeck, SpiceNetlist,
    variation::{Sample, Samples},
};

impl Samples {
    /// Runs `simulate` on the deck of each sample ([`Sample::deck`]: `netlist` varied, with
    /// `.temp` if the sample has a temperature), and collects the results in the order of the
    /// samples.
    ///
    /// `simulate` adds the analyses, runs the deck and reads what to check, e.g. a gain or a
    /// cutoff frequency. The samples run on as many threads as
    /// [`std::thread::available_parallelism`] (or [`Samples::threads`]), which suits
    /// [`Ngspice`](crate::spice::Ngspice): each run is a process of its own.
    /// [`SharedNgspice`](crate::spice::SharedNgspice) works too, but runs one deck at a time.
    ///
    /// ```no_run
    /// # use cuprite_wire::spice::{SpiceNetlist, analysis::Ac, measure::Reference, variation::Samples};
    /// # fn f(netlist: SpiceNetlist) -> Result<(), Box<dyn std::error::Error>> {
    /// let results = Samples::corners(&netlist).run(&netlist, |deck| {
    ///     let out = deck.voltage("/OUT")?;
    ///     let ac = Ac::decade(20, 10.0, 1e6).probe(&out);
    ///     let response = deck.analysis(&ac).run()?.result(&ac)?.response(&out)?;
    ///     let band = response.band(Reference::Lowest, 3.0).ok_or("no -3 dB band")?;
    ///     Ok::<_, Box<dyn std::error::Error + Send + Sync>>(band.high.ok_or("no cutoff")?)
    /// })?;
    /// let (sample, cutoff) = results.lowest_by(|cutoff| *cutoff);
    /// assert!(*cutoff > 900.0, "{cutoff} Hz at {sample}");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// The error of the first sample (by index) `simulate` failed on, with the sample. The
    /// samples not started yet are not run after a failure. A run that ngspice failed keeps its
    /// directory ([`SimulationError::Ngspice`](crate::spice::SimulationError::Ngspice)); to
    /// run a sample again alone, take its [`Sample::deck`].
    ///
    /// # Panics
    /// If a sample has an adjustment for a value `netlist` has no tolerance on (the samples were made
    /// from another netlist), or `simulate` panics: the panic is raised again with the sample
    /// in its message.
    #[track_caller]
    pub fn run<T, E, F>(
        &self,
        netlist: &SpiceNetlist,
        simulate: F,
    ) -> Result<SampleResults<T>, SampleError<E>>
    where
        T: Send,
        E: Send,
        F: Fn(SpiceDeck) -> Result<T, E> + Sync,
    {
        // Check the adjustments here, for a panic at the caller rather than in a thread.
        let decks: Vec<SpiceDeck> = self.iter().map(|sample| sample.deck(netlist)).collect();
        let threads = self
            .threads
            .or_else(|| std::thread::available_parallelism().ok())
            .map_or(1, NonZeroUsize::get)
            .min(self.len());

        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let work = || {
            let mut done = Vec::new();
            while !failed.load(Ordering::Relaxed) {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(deck) = decks.get(index) else {
                    break;
                };
                let outcome = panic::catch_unwind(AssertUnwindSafe(|| simulate(deck.clone())));
                if !matches!(outcome, Ok(Ok(_))) {
                    failed.store(true, Ordering::Relaxed);
                }
                done.push((index, outcome));
            }
            done
        };
        let mut outcomes = if threads <= 1 {
            work()
        } else {
            std::thread::scope(|scope| {
                let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
                workers
                    .into_iter()
                    .flat_map(|worker| worker.join().expect("the panics are caught"))
                    .collect()
            })
        };
        outcomes.sort_by_key(|(index, _)| *index);

        let mut results = Vec::with_capacity(outcomes.len());
        for (index, outcome) in outcomes {
            let sample = self.get(index).expect("an index of a sample").clone();
            match outcome {
                Ok(Ok(value)) => results.push((sample, value)),
                Ok(Err(error)) => return Err(SampleError { sample, error }),
                Err(payload) => panic!("sample {sample} panicked: {}", panic_message(&*payload)),
            }
        }
        Ok(SampleResults { results })
    }
}

/// The message of a panic, if it has one.
fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

/// A sample [`Samples::run`] failed on, with the error of its closure.
#[derive(Debug)]
#[non_exhaustive]
pub struct SampleError<E> {
    /// The sample, to run again alone with [`Sample::deck`].
    pub sample: Sample,
    /// The error of the closure.
    pub error: E,
}

impl<E: fmt::Display> fmt::Display for SampleError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sample {} failed: {}", self.sample, self.error)
    }
}

/// For any error that displays, so that `?` takes a `SampleError` of a
/// `Box<dyn Error + Send + Sync>` (which is not an [`Error`] itself); the message includes the
/// error, which is not given as the source.
impl<E: fmt::Debug + fmt::Display> Error for SampleError<E> {}

/// The results of [`Samples::run`], each with its sample, in the order of the samples. Never
/// empty.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleResults<T> {
    results: Vec<(Sample, T)>,
}

impl<T> SampleResults<T> {
    /// The number of results, one per sample.
    pub fn len(&self) -> usize {
        self.results.len()
    }

    /// Always `false`: there is a result for each sample, and one sample at least.
    pub fn is_empty(&self) -> bool {
        self.results.is_empty()
    }

    /// The results of `self` followed by those of `other`, with the samples numbered again, as
    /// [`Samples::chain`] does before a run: for samples that are chosen from the results of others,
    /// such as [`SampleResults::worst_corners`]
    /// ([`Samples::run_with_worst_corners`] does it for these).
    ///
    /// Both must come from the same netlist and the same closure, or the numbers do not compare.
    /// [`SampleResults::stats`] counts every sample: take the mean or a quantile from Monte Carlo
    /// samples alone, before chaining others.
    #[must_use]
    pub fn chain(mut self, other: SampleResults<T>) -> Self {
        self.results.extend(other.results);
        for (index, (sample, _)) in self.results.iter_mut().enumerate() {
            sample.renumber(index);
        }
        self
    }

    /// The results with their samples, in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&Sample, &T)> {
        self.results.iter().map(|(sample, value)| (sample, value))
    }

    /// The results, in the order of the samples.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> {
        self.results.iter().map(|(_, value)| value)
    }

    /// The result with the lowest `metric` (the first one of equals), with its sample.
    ///
    /// # Panics
    /// If `metric` is NaN for a result, naming its sample.
    #[track_caller]
    pub fn lowest_by(&self, metric: impl Fn(&T) -> f64) -> (&Sample, &T) {
        self.extreme_by(metric, |candidate, best| candidate < best)
    }

    /// The result with the highest `metric` (the first one of equals), with its sample.
    ///
    /// # Panics
    /// If `metric` is NaN for a result, naming its sample.
    #[track_caller]
    pub fn highest_by(&self, metric: impl Fn(&T) -> f64) -> (&Sample, &T) {
        self.extreme_by(metric, |candidate, best| candidate > best)
    }

    #[track_caller]
    fn extreme_by(
        &self,
        metric: impl Fn(&T) -> f64,
        better: impl Fn(f64, f64) -> bool,
    ) -> (&Sample, &T) {
        let caller = panic::Location::caller();
        let mut best: Option<(f64, &Sample, &T)> = None;
        for (sample, value) in &self.results {
            let m = checked(metric(value), sample, caller);
            if best.is_none_or(|(b, _, _)| better(m, b)) {
                best = Some((m, sample, value));
            }
        }
        let (_, sample, value) = best.expect("the results are not empty");
        (sample, value)
    }

    /// The statistics of `metric` over the results, all of them: with corners among the samples, the
    /// mean, the standard deviation and the quantiles are not those of the circuits made.
    ///
    /// # Panics
    /// If `metric` is NaN for a result, naming its sample.
    #[track_caller]
    pub fn stats(&self, metric: impl Fn(&T) -> f64) -> Stats {
        let caller = panic::Location::caller();
        let mut values: Vec<f64> = (self.results.iter())
            .map(|(sample, value)| checked(metric(value), sample, caller))
            .collect();
        values.sort_by(f64::total_cmp);
        Stats::new(values)
    }
}

/// `metric` of the result of `sample`, which must not be NaN.
pub(super) fn checked(metric: f64, sample: &Sample, caller: &panic::Location<'_>) -> f64 {
    checked_as("the metric", metric, sample, caller)
}

/// [`checked`] for the metric called `name` in the message.
pub(super) fn checked_as(
    name: &str,
    metric: f64,
    sample: &Sample,
    caller: &panic::Location<'_>,
) -> f64 {
    assert!(
        !metric.is_nan(),
        "{name} is NaN for sample {sample} (checked at {caller})"
    );
    metric
}

impl<T> IntoIterator for SampleResults<T> {
    type Item = (Sample, T);
    type IntoIter = std::vec::IntoIter<(Sample, T)>;

    fn into_iter(self) -> Self::IntoIter {
        self.results.into_iter()
    }
}

/// Statistics of a metric over the results of samples, from [`SampleResults::stats`].
///
/// ```
/// # use cuprite_wire::spice::variation::Stats;
/// # fn f(stats: Stats) {
/// // The 99th percentile, and the mean ± 3 σ.
/// let p99 = stats.quantile(0.99);
/// let (low, high) = (stats.mean() - 3.0 * stats.std_dev(), stats.mean() + 3.0 * stats.std_dev());
/// # }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// Sorted, not empty and without NaN.
    sorted: Vec<f64>,
    mean: f64,
    std_dev: f64,
}

impl Stats {
    fn new(sorted: Vec<f64>) -> Self {
        let n = sorted.len() as f64;
        let mean = sorted.iter().sum::<f64>() / n;
        let std_dev = if sorted.len() < 2 {
            0.0
        } else {
            (sorted.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
        };
        Stats {
            sorted,
            mean,
            std_dev,
        }
    }

    /// The number of values.
    pub fn count(&self) -> usize {
        self.sorted.len()
    }

    /// The lowest value.
    pub fn min(&self) -> f64 {
        self.sorted[0]
    }

    /// The highest value.
    pub fn max(&self) -> f64 {
        self.sorted[self.sorted.len() - 1]
    }

    /// The mean.
    pub fn mean(&self) -> f64 {
        self.mean
    }

    /// The sample standard deviation (with n - 1), 0 for one value.
    pub fn std_dev(&self) -> f64 {
        self.std_dev
    }

    /// The `q` quantile (0.5 for the median), linear between the sorted values: the value
    /// at the position `q (n - 1)`.
    ///
    /// # Panics
    /// If `q` is not from 0 to 1.
    #[track_caller]
    pub fn quantile(&self, q: f64) -> f64 {
        assert!(
            (0.0..=1.0).contains(&q),
            "a quantile is from 0 to 1, not {q}"
        );
        let position = q * (self.sorted.len() - 1) as f64;
        let i = position.floor() as usize;
        match self.sorted.get(i + 1) {
            // An infinite value has no difference to another one.
            Some(next) if position > i as f64 && *next != self.sorted[i] => {
                let value = self.sorted[i];
                value + (next - value) * (position - i as f64)
            }
            _ => self.sorted[i],
        }
    }
}

impl fmt::Display for Stats {
    /// `min .. max, mean ± std_dev (n samples)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} .. {}, mean {} ± {} ({} samples)",
            self.min(),
            self.max(),
            self.mean,
            self.std_dev,
            self.count()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        naming::NetLabel,
        parts::PartExt,
        spice::{analysis::Ac, measure::Reference, variation::Tolerance},
        test_parts::{Capacitor, Resistor, spice_netlist},
    };

    /// A low-pass RC filter, 1k ±1 % and 100n ±10 %, from `IN` (1 V AC) to `OUT`.
    fn low_pass() -> SpiceNetlist {
        use crate::spice::IndependentSource;
        let mut circuit = CircuitBuilder::new();
        let v =
            circuit.instantiate_part(Named("vin", IndependentSource::voltage(0.0).with_ac(1.0)));
        let r = circuit.instantiate_part(Named(
            "r",
            Resistor("1k").with_tolerance(Tolerance::percent(1.0)),
        ));
        let c = circuit.instantiate_part(Named(
            "c",
            Capacitor("100n").with_tolerance(Tolerance::percent(10.0)),
        ));
        circuit.connect(v[IndependentSource::P], r["1"]);
        circuit.connect(r["2"], c["1"]);
        circuit.label(r["2"], NetLabel::local("OUT"));
        circuit.label(c["2"], NetLabel::global("GND"));
        circuit.label(v[IndependentSource::N], NetLabel::global("GND"));
        spice_netlist(&circuit)
    }

    fn cutoff(deck: SpiceDeck) -> Result<f64, Box<dyn Error + Send + Sync>> {
        let out = deck.voltage("/OUT")?;
        // From far below the cutoff, to the half power (-3.01 dB).
        let ac = Ac::decade(50, 1.0, 100e3).probe(&out);
        let response = deck.analysis(&ac).run()?.result(&ac)?.response(&out)?;
        let half_power = 10.0 * 2f64.log10();
        let band = (response.band(Reference::Lowest, half_power)).ok_or("no band")?;
        Ok(band.high.ok_or("no cutoff")?)
    }

    #[test]
    fn test_corners_of_a_low_pass() {
        let netlist = low_pass();
        let results = Samples::corners(&netlist).run(&netlist, cutoff).unwrap();
        let f = |r: f64, c: f64| 1.0 / (std::f64::consts::TAU * r * c);
        let expected = [
            f(990.0, 90e-9),
            f(1010.0, 90e-9),
            f(990.0, 110e-9),
            f(1010.0, 110e-9),
        ];
        // The corners are ordered by the instance path: /c first.
        assert_eq!(results.len(), 4);
        for ((sample, cutoff), expected) in results.iter().zip(expected) {
            assert!(
                (cutoff / expected - 1.0).abs() < 1e-3,
                "{sample}: {cutoff} vs {expected}"
            );
        }
        let (lowest, _) = results.lowest_by(|f| *f);
        assert_eq!(lowest.index(), 3);
        let (highest, _) = results.highest_by(|f| *f);
        assert_eq!(highest.index(), 0);
        let stats = results.stats(|f| *f);
        assert_eq!(stats.min(), *results.values().nth(3).unwrap());
    }

    #[test]
    fn test_worst_corners_of_a_low_pass() {
        let netlist = low_pass();
        let one = Samples::nominal()
            .chain(Samples::one_at_a_time(&netlist))
            .run(&netlist, cutoff)
            .unwrap();
        let first = &one.sensitivities(|f| *f)[0];
        assert_eq!(first.instance, "/c");
        assert!(first.is_monotonic() && first.at_low > first.at_high);
        let worst = (one.worst_corners(|f| *f).run(&netlist, cutoff)).unwrap();
        let corners = Samples::corners(&netlist).run(&netlist, cutoff).unwrap();
        let ends = |results: &SampleResults<f64>| {
            let stats = results.stats(|f| *f);
            (stats.min(), stats.max())
        };
        assert_eq!(ends(&worst), ends(&corners));
    }

    #[test]
    fn test_parallel_order() {
        // The results are in the order of the samples, whatever the threads.
        let netlist = low_pass();
        let samples = Samples::monte_carlo(&netlist, 12, 3);
        let index = |deck: SpiceDeck| -> Result<String, ()> { Ok(deck.netlist().to_string()) };
        let serial = samples
            .clone()
            .threads(NonZeroUsize::MIN)
            .run(&netlist, index)
            .unwrap();
        let parallel = samples
            .threads(NonZeroUsize::new(5).unwrap())
            .run(&netlist, index)
            .unwrap();
        assert_eq!(serial, parallel);
        for (sample, text) in parallel.iter() {
            assert_eq!(*text, sample.deck(&netlist).netlist().to_string());
        }
    }

    /// The text of the netlist of `sample`.
    fn text(sample: &Sample, netlist: &SpiceNetlist) -> String {
        sample.deck(netlist).netlist().to_string()
    }

    #[test]
    fn test_first_error() {
        let netlist = low_pass();
        let samples = Samples::one_at_a_time(&netlist).threads(NonZeroUsize::new(4).unwrap());
        // Every sample but #0 fails: #1 is reported.
        let first = text(samples.get(0).unwrap(), &netlist);
        let error = samples
            .run(&netlist, |deck| {
                if deck.netlist().to_string() == first {
                    Ok(())
                } else {
                    Err("not the first")
                }
            })
            .unwrap_err();
        assert_eq!(error.sample.index(), 1);
        assert_eq!(
            error.to_string(),
            "sample #1 (one at a time): /c value ×1.1 failed: not the first"
        );
    }

    #[test]
    #[should_panic(expected = "sample #2 (one at a time): /r value ×0.99 panicked: too low")]
    fn test_panic() {
        let netlist = low_pass();
        let _ = Samples::one_at_a_time(&netlist).run(&netlist, |deck| -> Result<(), ()> {
            assert!(!deck.netlist().to_string().contains(" 990\n"), "too low");
            Ok(())
        });
    }

    #[test]
    #[should_panic(expected = "the value of /x has no tolerance")]
    fn test_other_netlist() {
        let mut circuit = CircuitBuilder::new();
        let r = circuit.instantiate_part(Named(
            "x",
            Resistor("1k").with_tolerance(Tolerance::percent(1.0)),
        ));
        circuit.connect(r["1"], r["2"]);
        circuit.label(r["1"], NetLabel::global("GND"));
        let samples = Samples::corners(&spice_netlist(&circuit));
        let _ = samples.run(&low_pass(), |_| Ok::<_, ()>(()));
    }

    #[test]
    #[should_panic(expected = "the metric is NaN for sample #1 (corner)")]
    fn test_nan_metric() {
        let netlist = low_pass();
        let samples = Samples::corners(&netlist);
        let nan = text(samples.get(1).unwrap(), &netlist);
        let results = samples
            .run(&netlist, |deck| Ok::<_, ()>(deck.netlist().to_string()))
            .unwrap();
        let _ = results.lowest_by(|text| if *text == nan { f64::NAN } else { 0.0 });
    }

    #[test]
    fn test_stats() {
        let stats = Stats::new(vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!((stats.min(), stats.max(), stats.count()), (1.0, 4.0, 4));
        assert_eq!(stats.mean(), 2.5);
        assert!((stats.std_dev() - (5.0f64 / 3.0).sqrt()).abs() < 1e-12);
        assert_eq!(stats.quantile(0.0), 1.0);
        assert_eq!(stats.quantile(0.5), 2.5);
        assert_eq!(stats.quantile(1.0), 4.0);
        assert!((stats.quantile(0.9) - 3.7).abs() < 1e-12);
        // Infinite values, such as a gain margin without a crossing.
        let inf = f64::INFINITY;
        let infinite = Stats::new(vec![-inf, -inf, 1.0, 2.0, inf, inf, inf]);
        let quantiles = [0.0, 0.1, 2.0 / 6.0, 0.5, 0.6, 0.75, 1.0].map(|q| infinite.quantile(q));
        assert_eq!(quantiles, [-inf, -inf, 1.0, 2.0, inf, inf, inf]);
        let one = Stats::new(vec![5.0]);
        assert_eq!((one.std_dev(), one.quantile(0.3)), (0.0, 5.0));
        assert_eq!(
            stats.to_string(),
            format!("1 .. 4, mean 2.5 ± {} (4 samples)", stats.std_dev())
        );
    }
}
