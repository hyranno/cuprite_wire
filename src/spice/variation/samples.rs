//! The samples of a corner or Monte Carlo analysis: a [`Variation`] and a temperature each.

use std::{fmt, num::NonZeroUsize};

use crate::spice::{
    SpiceDeck, SpiceNetlist,
    subcircuit::fnv1a,
    variation::{Adjustment, Distribution, Parameter, Tolerance, Variable, Variation},
};

/// The most samples [`Samples::corners`] makes: 2¹⁰, every combination of the ends of 10
/// tolerances.
pub const MAX_CORNERS: usize = 1 << 10;

/// One sample of a [`Samples`]: the adjustments of the values with a tolerance, and the temperature.
///
/// Its [`Display`](fmt::Display) tells how it was made and lists its adjustments, e.g.
/// `#5 (Monte Carlo, seed 42, draw 5) at 85 °C: /r1 value ×1.0032, /r2 value ×0.9971`.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    index: usize,
    origin: Origin,
    variation: Variation,
    /// Whether the change of a sample with one value changed is what matched values have in common
    /// ([`SpiceNetlist::with_matching`]).
    is_common: bool,
    temperature: Option<f64>,
}

/// How a sample was made, for its description and for
/// [`SampleResults::sensitivities`](crate::spice::variation::SampleResults::sensitivities).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Nominal,
    Given,
    Corner,
    /// One value at the end `End` of its tolerance, the only one in the variation.
    OneAtATime(End),
    /// The corner expected to give the lowest or the highest metric.
    WorstCorner(End),
    MonteCarlo {
        seed: u64,
        draw: usize,
    },
}

/// An end of a range: of a tolerance, or of a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Low,
    High,
}

impl End {
    pub(super) fn opposite(self) -> Self {
        match self {
            End::Low => End::High,
            End::High => End::Low,
        }
    }
}

impl Sample {
    fn new(origin: Origin, variation: Variation) -> Self {
        Self::at(origin, variation, None)
    }

    pub(super) fn at(origin: Origin, variation: Variation, temperature: Option<f64>) -> Self {
        Sample {
            index: 0,
            origin,
            variation,
            is_common: false,
            temperature,
        }
    }

    pub(super) fn is_common(&self) -> bool {
        self.is_common
    }

    pub(super) fn renumber(&mut self, index: usize) {
        self.index = index;
    }

    pub(super) fn origin(&self) -> Origin {
        self.origin
    }

    /// The position of the sample in its [`Samples`], or in the
    /// [`SampleResults`](crate::spice::variation::SampleResults) of several runs, from 0.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The adjustments of the values; the values without one are nominal.
    pub fn variation(&self) -> &Variation {
        &self.variation
    }

    /// The temperature in °C (`.temp`), or `None` for the default of the deck.
    pub fn temperature(&self) -> Option<f64> {
        self.temperature
    }

    /// The deck of the sample: `netlist` varied by the adjustments
    /// ([`SpiceNetlist::vary`]), with `.temp` if the sample has a temperature. This is the deck
    /// [`Samples::run`] gives to its closure, to run a sample again alone.
    ///
    /// # Panics
    /// If an adjustment is for a value `netlist` has no tolerance on.
    #[track_caller]
    pub fn deck(&self, netlist: &SpiceNetlist) -> SpiceDeck {
        let deck = netlist.vary(&self.variation).deck();
        match self.temperature {
            Some(celsius) => deck.temperature(celsius),
            None => deck,
        }
    }
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{} (", self.index)?;
        match self.origin {
            Origin::Nominal => write!(f, "nominal")?,
            Origin::Corner => write!(f, "corner")?,
            Origin::Given => write!(f, "given")?,
            Origin::OneAtATime(_) => write!(f, "one at a time")?,
            Origin::WorstCorner(End::Low) => write!(f, "worst corner, lowest")?,
            Origin::WorstCorner(End::High) => write!(f, "worst corner, highest")?,
            Origin::MonteCarlo { seed, draw } => {
                write!(f, "Monte Carlo, seed {seed}, draw {draw}")?;
            }
        }
        write!(f, ")")?;
        if let Some(celsius) = self.temperature {
            write!(f, " at {celsius} °C")?;
        }
        let mut separator = ": ";
        for (instance, parameter, adjustment) in self.variation.iter() {
            if !adjustment.is_nominal() {
                write!(f, "{separator}{instance} {parameter} {adjustment}")?;
                separator = ", ";
            }
        }
        if separator == ": " {
            write!(f, ": nominal values")?;
        }
        Ok(())
    }
}

/// The samples of a corner or Monte Carlo analysis of a [`SpiceNetlist`], to run with
/// [`Samples::run`].
///
/// ```
/// use cuprite_wire::{
///     basic::{Capacitor0603, Resistor0603},
///     circuit::{CircuitBuilder, Named},
///     naming::NetLabel,
///     parts::PartExt,
///     spice::variation::{Samples, Tolerance},
/// };
///
/// let mut c: CircuitBuilder = CircuitBuilder::new();
/// let r = c.instantiate_part(Named("r1", Resistor0603::new("10k").with_tolerance(Tolerance::percent(1.0))));
/// let cap = c.instantiate_part(Named("c1", Capacitor0603::new("10n").with_tolerance(Tolerance::percent(10.0))));
/// c.connect(r.p2, cap.p1);
/// c.label(r.p1, NetLabel::global("IN"));
/// c.label(cap.p2, NetLabel::global("GND"));
/// let netlist = c.build(&()).to_netlist().unwrap().to_spice().unwrap();
///
/// // Both ends of both values, at three temperatures.
/// let corners = Samples::corners(&netlist).with_temperatures([-40.0, 25.0, 85.0]);
/// assert_eq!(corners.len(), 12);
/// assert_eq!(
///     corners.get(4).unwrap().to_string(),
///     "#4 (corner) at 25 °C: /c1 value ×0.9, /r1 value ×0.99"
/// );
/// // 100 random samples and the nominal one.
/// let monte_carlo = Samples::nominal().chain(Samples::monte_carlo(&netlist, 100, 42));
/// assert_eq!(monte_carlo.len(), 101);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Samples {
    samples: Vec<Sample>,
    pub(super) threads: Option<NonZeroUsize>,
}

impl Samples {
    pub(super) fn from_samples(samples: Vec<Sample>) -> Self {
        let mut samples = Samples {
            samples,
            threads: None,
        };
        samples.renumber();
        samples
    }

    fn renumber(&mut self) {
        self.renumber_from(0);
    }

    /// Numbers the samples from `first`, for those that continue the ones of another run.
    pub(super) fn renumber_from(&mut self, first: usize) {
        for (i, sample) in self.samples.iter_mut().enumerate() {
            sample.renumber(first + i);
        }
    }

    /// One sample with every value nominal.
    pub fn nominal() -> Self {
        Self::from_samples(vec![Sample::new(Origin::Nominal, Variation::new())])
    }

    /// One sample for each of the `variations`, in order: samples chosen by the caller, to run
    /// with [`Samples::run`] like the others.
    ///
    /// ```
    /// use cuprite_wire::spice::variation::{Parameter, Samples, Variation};
    ///
    /// // The worst case of a ratio: the two resistors at opposite ends.
    /// let ends = [(0.99, 1.01), (1.01, 0.99)].map(|(top, bottom)| {
    ///     Variation::new()
    ///         .with("/top", Parameter::Value, top)
    ///         .with("/bottom", Parameter::Value, bottom)
    /// });
    /// let samples = Samples::from_variations(ends);
    /// assert_eq!(
    ///     samples.get(0).unwrap().to_string(),
    ///     "#0 (given): /top value ×0.99, /bottom value ×1.01"
    /// );
    /// ```
    ///
    /// # Panics
    /// If there are no `variations`. A value the netlist has no tolerance on panics in
    /// [`Samples::run`].
    #[track_caller]
    pub fn from_variations(variations: impl IntoIterator<Item = Variation>) -> Self {
        let samples: Vec<_> = variations
            .into_iter()
            .map(|variation| Sample::new(Origin::Given, variation))
            .collect();
        assert!(!samples.is_empty(), "there are no variations to run");
        Self::from_samples(samples)
    }

    /// Every combination of the ends of the tolerances of `netlist`
    /// ([`SpiceNetlist::tolerances`]): 2ⁿ samples for n tolerances, the first one with every
    /// value at its low end, the last one with every value at its high end. A tolerance of ±0
    /// is left out. The distributions are not used. What matched values have in common
    /// ([`SpiceNetlist::with_matching`]) is one more tolerance.
    ///
    /// The corners show the extremes when the result is monotonic in each value, as it is for
    /// most passive networks; a result with a maximum inside a range (a resonance tuned by two
    /// values) needs Monte Carlo samples too.
    ///
    /// # Panics
    /// If `netlist` has no tolerances, or the samples would be more than [`MAX_CORNERS`]
    /// (use [`SampleResults::worst_corners`](crate::spice::variation::SampleResults::worst_corners)
    /// or [`Samples::monte_carlo`] then, or leave out tolerances with
    /// [`SpiceNetlist::retain_tolerances`]).
    #[track_caller]
    pub fn corners(netlist: &SpiceNetlist) -> Self {
        let tolerances = varied_tolerances(netlist);
        assert!(
            tolerances.len() <= MAX_CORNERS.ilog2() as usize,
            "{} tolerances make 2^{} corners, more than {MAX_CORNERS}; take \
             `SampleResults::worst_corners` or `Samples::monte_carlo` instead, or leave out \
             tolerances with `SpiceNetlist::retain_tolerances`",
            tolerances.len(),
            tolerances.len()
        );
        let samples = (0..1usize << tolerances.len())
            .map(|bits| {
                let mut variation = Variation::new();
                for (i, t) in tolerances.iter().enumerate() {
                    // The first tolerance is the most significant bit, so the samples go from
                    // all low to all high in the order of the tolerances.
                    let high = bits >> (tolerances.len() - 1 - i) & 1 == 1;
                    let end = if high {
                        t.tolerance.high()
                    } else {
                        t.tolerance.low()
                    };
                    t.apply(&mut variation, end);
                }
                Sample::new(Origin::Corner, variation)
            })
            .collect();
        Self::from_samples(samples)
    }

    /// Each tolerance of `netlist` at its low end, then at its high end, the other values
    /// nominal: 2n samples for n tolerances, to see which values the result is sensitive to
    /// ([`SampleResults::sensitivities`](crate::spice::variation::SampleResults::sensitivities)).
    /// A tolerance of ±0 is left out.
    ///
    /// # Panics
    /// If `netlist` has no tolerances.
    #[track_caller]
    pub fn one_at_a_time(netlist: &SpiceNetlist) -> Self {
        let samples = varied_tolerances(netlist)
            .into_iter()
            .flat_map(|t| {
                let ends = [
                    (End::Low, t.tolerance.low()),
                    (End::High, t.tolerance.high()),
                ];
                ends.map(|(end, adjustment)| {
                    let mut variation = Variation::new();
                    t.apply(&mut variation, adjustment);
                    let mut sample = Sample::new(Origin::OneAtATime(end), variation);
                    sample.is_common = t.is_common;
                    sample
                })
            })
            .collect();
        Self::from_samples(samples)
    }

    /// `count` samples with each value drawn from its tolerance with its
    /// [`Distribution`], independently except for matched ones ([`SpiceNetlist::with_matching`]).
    ///
    /// The draws are made from `seed`: the same seed gives the same samples with the same version
    /// of this crate, to run a failing sample again. They may change between versions: a
    /// result that holds with one seed but not with another asks for more samples or a wider
    /// margin, not for a fixed seed. The draw of a value depends on the seed, the draw number and
    /// the value (instance path and parameter) only, so adding or removing a part does not
    /// change the draws of the others.
    ///
    /// # Panics
    /// If `netlist` has no tolerances, or `count` is 0.
    #[track_caller]
    pub fn monte_carlo(netlist: &SpiceNetlist, count: usize, seed: u64) -> Self {
        assert!(
            count > 0,
            "a Monte Carlo analysis needs at least one sample"
        );
        let tolerances = varied_tolerances(netlist);
        let samples = (0..count)
            .map(|draw| {
                let mut variation = Variation::new();
                for t in &tolerances {
                    let mut rng = Rng::for_value(seed, draw, t);
                    t.apply(&mut variation, rng.adjustment(t.tolerance));
                }
                Sample::new(Origin::MonteCarlo { seed, draw }, variation)
            })
            .collect();
        Self::from_samples(samples)
    }

    /// The samples of `self` followed by those of `other`, numbered again. The number of threads
    /// is that of `self`.
    #[must_use]
    pub fn chain(mut self, other: Samples) -> Self {
        self.samples.extend(other.samples);
        self.renumber();
        self
    }

    /// Each sample at each of the `temperatures` (°C, `.temp`): the samples of the first
    /// temperature come first.
    ///
    /// # Panics
    /// If `temperatures` is empty or has a value that is not finite.
    #[track_caller]
    #[must_use]
    pub fn with_temperatures(mut self, temperatures: impl IntoIterator<Item = f64>) -> Self {
        let temperatures: Vec<f64> = temperatures.into_iter().collect();
        assert!(
            !temperatures.is_empty() && temperatures.iter().all(|t| t.is_finite()),
            "the temperatures must be finite, and at least one: {temperatures:?}"
        );
        self.samples = temperatures
            .iter()
            .flat_map(|&celsius| {
                self.samples.iter().map(move |sample| Sample {
                    temperature: Some(celsius),
                    ..sample.clone()
                })
            })
            .collect();
        self.renumber();
        self
    }

    /// Runs the samples on `threads` threads in [`Samples::run`], instead of
    /// [`std::thread::available_parallelism`]. More threads than the limit of
    /// [`Ngspice::run`](crate::spice::Ngspice::run) wait for each other.
    #[must_use]
    pub fn threads(mut self, threads: NonZeroUsize) -> Self {
        self.threads = Some(threads);
        self
    }

    /// The number of samples (never 0).
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Always `false`: every way of making samples makes one at least.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The sample at `index`.
    pub fn get(&self, index: usize) -> Option<&Sample> {
        self.samples.get(index)
    }

    /// The samples in order.
    pub fn iter(&self) -> std::slice::Iter<'_, Sample> {
        self.samples.iter()
    }
}

impl<'a> IntoIterator for &'a Samples {
    type Item = &'a Sample;
    type IntoIter = std::slice::Iter<'a, Sample>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The tolerances of `netlist` that vary a value.
#[track_caller]
fn varied_tolerances(netlist: &SpiceNetlist) -> Vec<Variable<'_>> {
    let tolerances: Vec<Variable<'_>> = (netlist.variables().into_iter())
        .filter(|t| !t.tolerance.low().is_nominal() || !t.tolerance.high().is_nominal())
        .collect();
    assert!(
        !tolerances.is_empty(),
        "the netlist has no tolerances to vary (give them with `PartExt::with_tolerance`; \
         `SpiceNetlist::retain_tolerances` may have left none)"
    );
    tolerances
}

/// SplitMix64 (Steele, Lea and Flood, 2014): a small generator, good enough for drawing values
/// and with no dependency. A generator is seeded for each value of each draw.
struct Rng(u64);

impl Rng {
    /// The generator of the value `t` in the draw `draw` from `seed`, by a hash of them that does
    /// not change between platforms or Rust versions.
    fn for_value(seed: u64, draw: usize, t: &Variable<'_>) -> Self {
        let mut key = Vec::new();
        key.extend(seed.to_le_bytes());
        key.extend((draw as u64).to_le_bytes());
        let (instance, parameter) = t.key;
        key.extend(instance.as_bytes());
        key.push(0);
        match parameter {
            Parameter::Value => key.push(0),
            Parameter::Named(name) => {
                key.push(1);
                // Names match case-insensitively.
                key.extend(name.to_ascii_lowercase().as_bytes());
            }
        }
        if t.is_common {
            // In no name of a parameter.
            key.push(0);
        }
        Rng(fnv1a(&key))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in [0, 1).
    fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A number of the standard normal distribution (Box–Muller).
    fn normal(&mut self) -> f64 {
        let u1 = 1.0 - self.uniform(); // (0, 1], for the logarithm
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    /// An adjustment drawn from `tolerance`.
    fn adjustment(&mut self, tolerance: Tolerance) -> Adjustment {
        let fraction = match tolerance.distribution() {
            Distribution::Uniform => self.uniform(),
            Distribution::Gaussian { sigmas } => (1.0 + self.gaussian(sigmas)) / 2.0,
        };
        tolerance.low().towards(tolerance.high(), fraction)
    }

    /// A number in [-1, 1] of a normal distribution centred on 0 with the ends `sigmas` standard
    /// deviations away.
    fn gaussian(&mut self, sigmas: f64) -> f64 {
        if sigmas < 1.0 {
            // Most normal numbers would be out of a narrow range: draw within it, and
            // keep by the density, exp(-z^2 / 2) >= 0.6.
            loop {
                let x = 2.0 * self.uniform() - 1.0;
                let z = x * sigmas;
                if self.uniform() < (-z * z / 2.0).exp() {
                    return x;
                }
            }
        }
        // Cut at the ends by drawing again: with the ends 1 σ away, 68 % are kept.
        loop {
            let z = self.normal();
            if z.abs() <= sigmas {
                return z / sigmas;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        naming::NetLabel,
        parts::PartExt,
        spice::variation::Tolerance,
        test_parts::{Capacitor, Resistor, spice_netlist},
    };

    /// Resistors in series from `GND` to `GND`, each with its tolerance.
    fn chain(parts: &[(&str, Tolerance)]) -> SpiceNetlist {
        let mut circuit = CircuitBuilder::new();
        let mut previous = None;
        for (name, tolerance) in parts {
            let r =
                circuit.instantiate_part(Named(name, Resistor("1k").with_tolerance(*tolerance)));
            match previous {
                Some(pin) => circuit.connect(pin, r["1"]),
                None => circuit.label(r["1"], NetLabel::global("GND")),
            }
            previous = Some(r["2"]);
        }
        circuit.label(previous.unwrap(), NetLabel::global("GND"));
        spice_netlist(&circuit)
    }

    fn factor(sample: &Sample, instance: &str, parameter: &Parameter) -> f64 {
        match sample.variation().get(instance, parameter) {
            Some(Adjustment::Factor(factor)) => factor,
            None => 1.0,
            Some(offset) => panic!("{offset} of {instance}"),
        }
    }

    fn factors(samples: &Samples, instance: &str) -> Vec<f64> {
        samples
            .iter()
            .map(|s| factor(s, instance, &Parameter::Value))
            .collect()
    }

    #[test]
    fn test_corners() {
        let netlist = chain(&[
            ("a", Tolerance::percent(1.0)),
            ("b", Tolerance::range(-20.0, 80.0)),
            ("zero", Tolerance::percent(0.0)),
        ]);
        let corners = Samples::corners(&netlist);
        assert_eq!(factors(&corners, "/a"), [0.99, 0.99, 1.01, 1.01]);
        assert_eq!(factors(&corners, "/b"), [0.8, 1.8, 0.8, 1.8]);
        assert!(corners.iter().all(|s| s.variation().iter().count() == 2));
        assert_eq!(
            corners.get(1).unwrap().to_string(),
            "#1 (corner): /a value ×0.99, /b value ×1.8"
        );
    }

    #[test]
    fn test_absolute_tolerance() {
        let offset = Tolerance::absolute(-5.0, 10.0);
        let netlist = chain(&[
            ("a", Tolerance::percent(1.0)),
            ("b", offset),
            ("zero", Tolerance::absolute(0.0, 0.0)),
        ]);
        let corners: Vec<_> = Samples::corners(&netlist)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(corners.len(), 4);
        assert_eq!(corners[1], "#1 (corner): /a value ×0.99, /b value +10");
        assert_eq!(corners[2], "#2 (corner): /a value ×1.01, /b value -5");
        let one = Samples::one_at_a_time(&netlist);
        assert_eq!(
            one.get(2).unwrap().to_string(),
            "#2 (one at a time): /b value -5"
        );
        let deck = one.get(2).unwrap().deck(&netlist).to_string();
        assert!(deck.contains(" 995\n"), "{deck}");

        for distribution in [Distribution::Uniform, Distribution::gaussian(3.0)] {
            let netlist = chain(&[("b", offset.with_distribution(distribution))]);
            let samples = Samples::monte_carlo(&netlist, 1000, 1);
            let drawn: Vec<f64> = samples
                .iter()
                .map(|s| match s.variation().get("/b", &Parameter::Value) {
                    Some(Adjustment::Offset(offset)) => offset,
                    other => panic!("{other:?}"),
                })
                .collect();
            assert!(drawn.iter().all(|o| (-5.0..=10.0).contains(o)));
            let mean = drawn.iter().sum::<f64>() / 1000.0;
            assert!((mean - 2.5).abs() < 0.6, "{distribution:?}: {mean}");
        }
    }

    #[test]
    #[should_panic(expected = "11 tolerances make 2^11 corners, more than 1024")]
    fn test_too_many_corners() {
        let names: Vec<String> = (0..11).map(|i| format!("r{i}")).collect();
        let parts: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), Tolerance::percent(1.0)))
            .collect();
        let _ = Samples::corners(&chain(&parts));
    }

    #[test]
    #[should_panic(expected = "the netlist has no tolerances")]
    fn test_no_tolerances() {
        let _ = Samples::one_at_a_time(&chain(&[("a", Tolerance::percent(0.0))]));
    }

    #[test]
    fn test_from_variations() {
        let netlist = chain(&[("a", Tolerance::percent(1.0))]);
        let high = Variation::new().with("/a", Parameter::Value, 1.02);
        let samples = Samples::from_variations([Variation::new(), high]).with_temperatures([85.0]);
        let described: Vec<String> = samples.iter().map(ToString::to_string).collect();
        assert_eq!(
            described,
            [
                "#0 (given) at 85 °C: nominal values",
                "#1 (given) at 85 °C: /a value ×1.02",
            ]
        );
        let deck = samples.get(1).unwrap().deck(&netlist).to_string();
        assert!(deck.contains("R1 0 0 1020\n"), "{deck}");
    }

    #[test]
    #[should_panic(expected = "there are no variations to run")]
    fn test_from_no_variations() {
        let _ = Samples::from_variations([]);
    }

    #[test]
    fn test_retain_tolerances() {
        let one_percent = Tolerance::percent(1.0);
        let netlist = chain(&[("a", one_percent), ("ab", one_percent), ("b", one_percent)]);
        let retained = netlist.retain_tolerances(|t| crate::naming::is_within(&t.instance, "/a"));
        let left: Vec<_> = retained.tolerances().map(|t| t.instance.as_str()).collect();
        assert_eq!(left, ["/a"]);
        assert_eq!(retained.to_string(), netlist.to_string());
        let corners = Samples::corners(&retained);
        assert_eq!(corners.len(), 2);
        // The samples fit the netlist with all its tolerances too.
        for sample in &corners {
            assert_eq!(
                sample.deck(&retained).to_string(),
                sample.deck(&netlist).to_string()
            );
        }
    }

    #[test]
    #[should_panic(expected = "`SpiceNetlist::retain_tolerances` may have left none")]
    fn test_retain_no_tolerances() {
        let netlist = chain(&[("a", Tolerance::percent(1.0))]);
        let _ = Samples::corners(&netlist.retain_tolerances(|_| false));
    }

    #[test]
    fn test_one_at_a_time() {
        let netlist = chain(&[
            ("a", Tolerance::percent(1.0)),
            ("b", Tolerance::percent(5.0)),
        ]);
        let samples = Samples::one_at_a_time(&netlist);
        assert_eq!(factors(&samples, "/a"), [0.99, 1.01, 1.0, 1.0]);
        assert_eq!(factors(&samples, "/b"), [1.0, 1.0, 0.95, 1.05]);
        assert_eq!(
            samples.get(2).unwrap().to_string(),
            "#2 (one at a time): /b value ×0.95"
        );
    }

    #[test]
    fn test_monte_carlo() {
        let tolerances = [
            ("a", Tolerance::percent(1.0)),
            (
                "b",
                Tolerance::range(-20.0, 80.0).with_distribution(Distribution::gaussian(2.0)),
            ),
        ];
        let netlist = chain(&tolerances);
        let samples = Samples::monte_carlo(&netlist, 4000, 7);
        assert_eq!(samples.len(), 4000);
        assert_eq!(samples, Samples::monte_carlo(&netlist, 4000, 7));
        assert_ne!(samples, Samples::monte_carlo(&netlist, 4000, 8));
        for (instance, (low, high), mean, std_dev) in [
            // Uniform: the standard deviation of the range / √12.
            ("/a", (0.99, 1.01), 1.0, 0.02 / 12f64.sqrt()),
            // Gaussian with the ends 2 σ away from the centre 1.3, cut there: σ = 0.25, and
            // 0.88 σ once cut.
            ("/b", (0.8, 1.8), 1.3, 0.25 * 0.880),
        ] {
            let values = factors(&samples, instance);
            assert!(
                values.iter().all(|v| (low..=high).contains(v)),
                "{instance}"
            );
            let n = values.len() as f64;
            let m = values.iter().sum::<f64>() / n;
            let s = (values.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
            assert!(
                (m - mean).abs() < 4.0 * std_dev / n.sqrt(),
                "{instance}: mean {m}"
            );
            assert!((s / std_dev - 1.0).abs() < 0.05, "{instance}: σ {s}");
        }
        assert!(
            samples
                .get(3)
                .unwrap()
                .to_string()
                .starts_with("#3 (Monte Carlo, seed 7, draw 3): /a value ×")
        );
    }

    /// The draws of a seed stay the same from one version to the next.
    #[test]
    fn test_monte_carlo_fixed_draws() {
        let first = |parameter: Parameter, is_common| {
            let variable = Variable {
                tolerance: Tolerance::percent(1.0),
                values: Vec::new(),
                key: ("/amp/r#1", &parameter),
                is_common,
            };
            Rng::for_value(7, 3, &variable).next_u64()
        };
        let ic = || Parameter::Named("IC".into());
        assert_eq!(first(Parameter::Value, false), 26396765448097862);
        assert_eq!(first(ic(), false), 4264082000016270293);
        // What matched values have in common is drawn on its own.
        assert_ne!(first(Parameter::Value, true), 26396765448097862);
        assert_ne!(first(ic(), true), 4264082000016270293);
    }

    #[test]
    fn test_monte_carlo_stable_draws() {
        // Adding a part changes no other draw; nor does the case of a parameter name.
        let a = Tolerance::percent(1.0);
        let one = Samples::monte_carlo(&chain(&[("a", a)]), 10, 1);
        let two = Samples::monte_carlo(&chain(&[("a", a), ("b", a)]), 10, 1);
        assert_eq!(factors(&one, "/a"), factors(&two, "/a"));

        let named = |name: &str| {
            let mut circuit = CircuitBuilder::new();
            let c = circuit.instantiate_part(Named(
                "c",
                Capacitor("1n")
                    .with_spice_params([(name, "1")])
                    .with_param_tolerance(name, a),
            ));
            circuit.connect(c["1"], c["2"]);
            circuit.label(c["1"], NetLabel::global("GND"));
            Samples::monte_carlo(&spice_netlist(&circuit), 3, 1)
                .iter()
                .map(|s| factor(s, "/c", &Parameter::Named("ic".into())))
                .collect::<Vec<_>>()
        };
        assert_eq!(named("ic"), named("IC"));
    }

    #[test]
    fn test_chain_and_temperatures() {
        let netlist = chain(&[("a", Tolerance::percent(1.0))]);
        let samples = Samples::nominal()
            .chain(Samples::corners(&netlist))
            .with_temperatures([-40.0, 85.0]);
        let described: Vec<String> = samples.iter().map(ToString::to_string).collect();
        assert_eq!(
            described,
            [
                "#0 (nominal) at -40 °C: nominal values",
                "#1 (corner) at -40 °C: /a value ×0.99",
                "#2 (corner) at -40 °C: /a value ×1.01",
                "#3 (nominal) at 85 °C: nominal values",
                "#4 (corner) at 85 °C: /a value ×0.99",
                "#5 (corner) at 85 °C: /a value ×1.01",
            ]
        );
        let deck = samples.get(5).unwrap().deck(&netlist).to_string();
        assert!(deck.contains("R1 0 0 1010\n"), "{deck}");
        assert!(deck.contains(".temp 85\n"), "{deck}");
        let nominal = Samples::nominal().get(0).unwrap().deck(&netlist);
        assert!(!nominal.to_string().contains(".temp"));
    }

    #[test]
    #[should_panic(expected = "the temperatures must be finite, and at least one: []")]
    fn test_no_temperatures() {
        let _ = Samples::nominal().with_temperatures([]);
    }

    /// A range much narrower than the deviation is nearly uniform, and drawn without trying
    /// (almost) forever.
    #[test]
    fn test_gaussian_narrow() {
        for sigmas in [f64::MIN_POSITIVE, 1e-9, 0.5] {
            let tolerance =
                Tolerance::percent(10.0).with_distribution(Distribution::gaussian(sigmas));
            let drawn = factors(
                &Samples::monte_carlo(&chain(&[("r", tolerance)]), 1000, 1),
                "/r",
            );
            assert!(drawn.iter().all(|f| (0.9..=1.1).contains(f)));
            let mean = drawn.iter().sum::<f64>() / 1000.0;
            assert!((mean - 1.0).abs() < 0.01, "{sigmas}: {mean}");
            let outer = drawn.iter().filter(|f| (*f - 1.0).abs() > 0.05).count();
            assert!((400..600).contains(&outer), "{sigmas}: {outer}");
        }
    }
}
