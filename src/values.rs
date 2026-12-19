//! Component values: numbers in KiCad's notation, and the preferred values of the E series
//! (IEC 60063).
//!
//! ```
//! use cuprite_wire::values::{ESeries, Style, format_value, parse_value};
//!
//! assert_eq!(parse_value("4k7"), Some(4.7e3));
//! assert_eq!(ESeries::E24.nearest(4650.0), 4.7e3);
//! assert_eq!(format_value(ESeries::E24.round_up(4.75e3), Style::Rkm), "5k1");
//!
//! // A divider from 5 V to 3.3 V of E24 resistors between 1 kΩ and 100 kΩ.
//! let best = &ESeries::E24.divider(1e3..=100e3, 3.3 / 5.0)[0];
//! assert_eq!((best.top, best.bottom), (4.7e3, 9.1e3));
//! assert!(best.error.abs() < 0.001);
//! ```
//!
//! The module depends on neither SPICE nor KiCad: it chooses the values written into
//! [`Resistor0603::new`](crate::basic::Resistor0603::new) and the like.

use std::ops::RangeInclusive;

/// The value of a number in KiCad's notation: SI prefixes with `M` for mega (`100n`, `1M`,
/// `1Meg`), the RKM code (`4k7`, `2R2`, `1n5`), an exponent (`1.5e-9`), and an optional unit
/// (`Ω`, `ohm`, `R`, `F`, `H`, `V`, `A`). `None` for anything else, as an expression or a
/// tolerance (`10k 1%`).
///
/// ```
/// use cuprite_wire::values::parse_value;
///
/// assert_eq!(parse_value("100nF"), Some(100e-9));
/// assert_eq!(parse_value("1M"), Some(1e6));
/// assert_eq!(parse_value("2R2"), Some(2.2));
/// assert_eq!(parse_value("{R*2}"), None);
/// ```
pub fn parse_value(text: &str) -> Option<f64> {
    use cuprite_wire_kicad_lib::value::{to_f64, to_spice};
    // The device letter selects the unit that may follow; the number does not depend on it.
    ['R', 'C', 'L', 'V', 'I']
        .into_iter()
        .find_map(|device| to_spice(text, device))
        .and_then(|spice| to_f64(&spice))
}

/// How [`format_value`] writes a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    /// A decimal point and an SI prefix: `4.7k`, `100n`, `1M`, `2.2`.
    Si,
    /// The RKM code (IEC 60062): the prefix stands for the decimal point, `R` without a prefix:
    /// `4k7`, `100n`, `1M`, `2R2`.
    Rkm,
}

/// SI prefixes as KiCad reads them (`M` for mega, `u` for micro), by the power of ten.
const PREFIXES: [(i32, &str); 10] = [
    (-15, "f"),
    (-12, "p"),
    (-9, "n"),
    (-6, "u"),
    (-3, "m"),
    (0, ""),
    (3, "k"),
    (6, "M"),
    (9, "G"),
    (12, "T"),
];

/// Writes a number in KiCad's notation, read back by [`parse_value`] and by KiCad (in the `Value`
/// field and its simulator): an SI prefix from `f` to `T` (`M` for mega, `u` for micro), and up
/// to 12 significant digits, enough to drop the rounding error of a computed value
/// (`format_value(0.1 + 0.2, Style::Si)` is `300m`).
///
/// ```
/// use cuprite_wire::values::{Style, format_value};
///
/// assert_eq!(format_value(4.7e3, Style::Si), "4.7k");
/// assert_eq!(format_value(4.7e3, Style::Rkm), "4k7");
/// assert_eq!(format_value(2.2, Style::Rkm), "2R2");
/// assert_eq!(format_value(0.47, Style::Rkm), "470m");
/// assert_eq!(format_value(1e6, Style::Si), "1M");
/// assert_eq!(format_value(-1.5e-9, Style::Si), "-1.5n");
/// ```
///
/// # Panics
///
/// If `value` is NaN or infinite.
#[track_caller]
pub fn format_value(value: f64, style: Style) -> String {
    assert!(value.is_finite(), "a value must be finite: {value}");
    if value == 0.0 {
        return "0".to_string();
    }
    // The decimal digits from Rust's formatting, not from scaling the value, which would bring
    // a rounding error of its own (4.7e-9 * 1e9 is 4.700000000000001).
    let scientific = format!("{:.11e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("the format has an exponent");
    let exponent: i32 = exponent.parse().expect("the exponent is a number");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let power = (exponent.div_euclid(3) * 3).clamp(-15, 12);
    let prefix = PREFIXES
        .iter()
        .find(|(p, _)| *p == power)
        .map_or("", |(_, prefix)| prefix);
    // Digits before the point: 1 to 3, or more above `T`, or none below `f`.
    let int_len = exponent - power + 1;
    let (int, frac) = if int_len <= 0 {
        let zeros = "0".repeat(usize::try_from(-int_len).unwrap_or(0));
        ("0".to_string(), format!("{zeros}{digits}"))
    } else {
        let int_len = usize::try_from(int_len).unwrap_or(0);
        if digits.len() <= int_len {
            (format!("{digits:0<int_len$}"), String::new())
        } else {
            (digits[..int_len].to_string(), digits[int_len..].to_string())
        }
    };
    let sign = if value < 0.0 { "-" } else { "" };
    match (style, frac.is_empty()) {
        (_, true) => format!("{sign}{int}{prefix}"),
        (Style::Si, false) => format!("{sign}{int}.{frac}{prefix}"),
        (Style::Rkm, false) => {
            let point = if prefix.is_empty() { "R" } else { prefix };
            format!("{sign}{int}{point}{frac}")
        }
    }
}

/// A series of preferred values (IEC 60063): the numbers of each decade that resistors,
/// capacitors and inductors are made in.
///
/// E3 to E24 have 2 significant digits, and E48 to E192 have 3. E24 and below are historical
/// values, a few of which are off the geometric progression (2.7, 3.0, 3.3 ... 8.2 of E24, where
/// 10^(n/24) would round to 2.6, 2.9, 3.2 ... 8.3); E48 and above follow it, except 9.20 of E192
/// (9.19 by the progression). Each series is a subset of the next one of its group: E12 is every
/// other value of E24, E96 every other value of E192.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ESeries {
    /// 3 values a decade: 1.0, 2.2, 4.7.
    E3,
    /// 6 values a decade, for a tolerance of 20 %.
    E6,
    /// 12 values a decade, for 10 %.
    E12,
    /// 24 values a decade, for 5 %.
    E24,
    /// 48 values a decade, for 2 %.
    E48,
    /// 96 values a decade, for 1 %.
    E96,
    /// 192 values a decade, for 0.5 % and finer.
    E192,
}

/// E24 in tenths (IEC 60063).
const E24: [u16; 24] = [
    10, 11, 12, 13, 15, 16, 18, 20, 22, 24, 27, 30, 33, 36, 39, 43, 47, 51, 56, 62, 68, 75, 82, 91,
];

/// E192 in hundredths (IEC 60063).
const E192: [u16; 192] = [
    100, 101, 102, 104, 105, 106, 107, 109, 110, 111, 113, 114, 115, 117, 118, 120, 121, 123, 124,
    126, 127, 129, 130, 132, 133, 135, 137, 138, 140, 142, 143, 145, 147, 149, 150, 152, 154, 156,
    158, 160, 162, 164, 165, 167, 169, 172, 174, 176, 178, 180, 182, 184, 187, 189, 191, 193, 196,
    198, 200, 203, 205, 208, 210, 213, 215, 218, 221, 223, 226, 229, 232, 234, 237, 240, 243, 246,
    249, 252, 255, 258, 261, 264, 267, 271, 274, 277, 280, 284, 287, 291, 294, 298, 301, 305, 309,
    312, 316, 320, 324, 328, 332, 336, 340, 344, 348, 352, 357, 361, 365, 370, 374, 379, 383, 388,
    392, 397, 402, 407, 412, 417, 422, 427, 432, 437, 442, 448, 453, 459, 464, 470, 475, 481, 487,
    493, 499, 505, 511, 517, 523, 530, 536, 542, 549, 556, 562, 569, 576, 583, 590, 597, 604, 612,
    619, 626, 634, 642, 649, 657, 665, 673, 681, 690, 698, 706, 715, 723, 732, 741, 750, 759, 768,
    777, 787, 796, 806, 816, 825, 835, 845, 856, 866, 876, 887, 898, 909, 920, 931, 942, 953, 965,
    976, 988,
];

/// Two values are the same within this relative difference, the rounding error of a computed
/// value (`1.0 / (1.0 / 4.7e3)`).
const SAME: f64 = 1e-9;

impl ESeries {
    /// All the series, from E3 to E192.
    pub const ALL: [ESeries; 7] = [
        ESeries::E3,
        ESeries::E6,
        ESeries::E12,
        ESeries::E24,
        ESeries::E48,
        ESeries::E96,
        ESeries::E192,
    ];

    /// The number of values in a decade: 3 for E3, 192 for E192.
    pub fn per_decade(self) -> usize {
        match self {
            ESeries::E3 => 3,
            ESeries::E6 => 6,
            ESeries::E12 => 12,
            ESeries::E24 => 24,
            ESeries::E48 => 48,
            ESeries::E96 => 96,
            ESeries::E192 => 192,
        }
    }

    /// The tolerance in percent the series is made for: 20 for E6, 5 for E24, 0.5 for E192 (which
    /// also serves 0.25 % and 0.1 %). `None` for E3, which is for tolerances wider than 20 %
    /// without a single figure.
    ///
    /// The tolerance of a part is its own; this is only the usual pairing of the two.
    pub fn tolerance(self) -> Option<f64> {
        match self {
            ESeries::E3 => None,
            ESeries::E6 => Some(20.0),
            ESeries::E12 => Some(10.0),
            ESeries::E24 => Some(5.0),
            ESeries::E48 => Some(2.0),
            ESeries::E96 => Some(1.0),
            ESeries::E192 => Some(0.5),
        }
    }

    /// The values of the decade from 1 to 10 (10 not included), in significant digits with the
    /// power of ten that scales them to that decade: `(47, -1)` is 4.7.
    fn digits(self) -> impl Iterator<Item = (u16, i32)> {
        let (table, step, scale): (&'static [u16], usize, i32) = match self {
            ESeries::E3 => (&E24, 8, -1),
            ESeries::E6 => (&E24, 4, -1),
            ESeries::E12 => (&E24, 2, -1),
            ESeries::E24 => (&E24, 1, -1),
            ESeries::E48 => (&E192, 4, -2),
            ESeries::E96 => (&E192, 2, -2),
            ESeries::E192 => (&E192, 1, -2),
        };
        table.iter().step_by(step).map(move |&d| (d, scale))
    }

    /// The values of a decade, from 10^`decade` (included) to 10^(`decade` + 1), each the `f64`
    /// nearest to the decimal value (4.7e3, not 4.7 * 1e3).
    fn decade(self, decade: i32) -> impl Iterator<Item = f64> {
        self.digits().map(move |(digits, scale)| {
            let power = decade + scale;
            let digits = f64::from(digits);
            // Both operands are exact up to 1e22, so a single rounding gives the nearest.
            if power >= 0 {
                digits * 10f64.powi(power)
            } else {
                digits / 10f64.powi(-power)
            }
        })
    }

    /// The decade of a positive value, the power of ten at or below it.
    #[track_caller]
    fn decade_of(value: f64) -> i32 {
        assert!(
            value.is_finite() && value > 0.0,
            "a value of an E series must be positive and finite: {value}"
        );
        #[allow(clippy::cast_possible_truncation)]
        let decade = value.log10().floor() as i32;
        decade
    }

    /// The values around `value`: the decades below, of and above it, in ascending order.
    fn around(self, value: f64) -> impl Iterator<Item = f64> {
        let decade = Self::decade_of(value);
        (decade - 1..=decade + 1).flat_map(move |d| self.decade(d))
    }

    /// Whether `value` is a value of the series (within a relative 1e-9, the rounding error of a
    /// computed value).
    ///
    /// ```
    /// use cuprite_wire::values::ESeries;
    ///
    /// assert!(ESeries::E12.contains(4.7e3));
    /// assert!(!ESeries::E12.contains(5.1e3));
    /// assert!(ESeries::E24.contains(5.1e3));
    /// ```
    ///
    /// # Panics
    ///
    /// If `value` is not positive and finite.
    #[track_caller]
    pub fn contains(self, value: f64) -> bool {
        self.around(value).any(|v| same(v, value))
    }

    /// The value of the series nearest to `value` in ratio: between two values, the one on the
    /// side of their geometric mean (4.85k rounds to 4.7k in E24, as 4.85 / 4.7 < 5.1 / 4.85).
    ///
    /// # Panics
    ///
    /// If `value` is not positive and finite.
    #[track_caller]
    pub fn nearest(self, value: f64) -> f64 {
        let down = self.round_down(value);
        let up = self.round_up(value);
        if value / down <= up / value { down } else { up }
    }

    /// The smallest value of the series at or above `value` (within a relative 1e-9).
    ///
    /// ```
    /// use cuprite_wire::values::ESeries;
    ///
    /// assert_eq!(ESeries::E12.round_up(5e3), 5.6e3);
    /// assert_eq!(ESeries::E12.round_up(4.7e3), 4.7e3);
    /// ```
    ///
    /// # Panics
    ///
    /// If `value` is not positive and finite.
    #[track_caller]
    pub fn round_up(self, value: f64) -> f64 {
        self.around(value)
            .find(|&v| v >= value || same(v, value))
            .expect("the decade above has a value above")
    }

    /// The largest value of the series at or below `value` (within a relative 1e-9).
    ///
    /// # Panics
    ///
    /// If `value` is not positive and finite.
    #[track_caller]
    pub fn round_down(self, value: f64) -> f64 {
        self.around(value)
            .take_while(|&v| v <= value || same(v, value))
            .last()
            .expect("the decade below has a value below")
    }

    /// The values of the series within `range` (its ends included within a relative 1e-9), in
    /// ascending order.
    ///
    /// ```
    /// use cuprite_wire::values::ESeries;
    ///
    /// assert_eq!(ESeries::E6.values_in(1e3..=10e3), [1e3, 1.5e3, 2.2e3, 3.3e3, 4.7e3, 6.8e3, 10e3]);
    /// ```
    ///
    /// # Panics
    ///
    /// If an end of `range` is not positive and finite.
    #[track_caller]
    pub fn values_in(self, range: RangeInclusive<f64>) -> Vec<f64> {
        let (&low, &high) = (range.start(), range.end());
        let (first, last) = (Self::decade_of(low), Self::decade_of(high));
        (first - 1..=last + 1)
            .flat_map(|d| self.decade(d))
            .filter(|&v| (v >= low || same(v, low)) && (v <= high || same(v, high)))
            .collect()
    }

    /// Pairs of values of the series within `range` whose `function` comes nearest to `target`,
    /// sorted by the relative error (then by the values). Every pair is tried: E192 over two
    /// decades is 385² pairs.
    ///
    /// The gain of a non-inverting amplifier, 1 + Rf / Rg:
    ///
    /// ```
    /// use cuprite_wire::values::ESeries;
    ///
    /// let pairs = ESeries::E24.pairs(1e3..=100e3, 7.5, |rf, rg| 1.0 + rf / rg);
    /// let best = &pairs[0];
    /// assert_eq!((best.top, best.bottom), (13e3, 2e3)); // Rf = 13k, Rg = 2k: 7.5
    /// assert!(best.error.abs() < 1e-12);
    /// ```
    ///
    /// The pair is named after a divider ([`Pair::top`] is the first argument of `function`), and
    /// pairs of equal ratio are all listed (1k / 2k, 10k / 20k ...): choose among them by
    /// another condition, as the current through them.
    ///
    /// # Panics
    ///
    /// If an end of `range` is not positive and finite, or `target` is zero or not finite.
    #[track_caller]
    pub fn pairs(
        self,
        range: RangeInclusive<f64>,
        target: f64,
        function: impl Fn(f64, f64) -> f64,
    ) -> Vec<Pair> {
        pairs(&self.values_in(range), target, function)
    }

    /// Pairs of resistors of the series within `range` for a voltage divider of `ratio`, the
    /// output over the input, `bottom / (top + bottom)`: [`pairs`](Self::pairs) of that function.
    ///
    /// ```
    /// use cuprite_wire::values::ESeries;
    ///
    /// // 1.8 V from 12 V, drawing at most 100 µA.
    /// let best = ESeries::E96
    ///     .divider(1e3..=1e6, 1.8 / 12.0)
    ///     .into_iter()
    ///     .find(|pair| 12.0 / (pair.top + pair.bottom) <= 100e-6)
    ///     .unwrap();
    /// assert_eq!((best.top, best.bottom), (113e3, 20e3));
    /// assert!(best.error.abs() < 0.003);
    /// ```
    ///
    /// # Panics
    ///
    /// If an end of `range` is not positive and finite, or `ratio` is not between 0 and 1.
    #[track_caller]
    pub fn divider(self, range: RangeInclusive<f64>, ratio: f64) -> Vec<Pair> {
        divider(&self.values_in(range), ratio)
    }
}

/// Pairs of `values` whose `function` comes nearest to `target`, sorted by the relative error (then
/// by the values): [`ESeries::pairs`] for values that are not a whole series, as those in stock, of
/// a kit, or already on the board. Every pair is tried, also a value with itself. The order of
/// `values` does not matter, and values equal within a relative 1e-9 count once.
///
/// A resistance made of two in series, without a part of its own value:
///
/// ```
/// use cuprite_wire::values::pairs;
///
/// let stock = [1e3, 5.1e3, 10e3, 20e3];
/// let best = &pairs(&stock, 6.2e3, |a, b| a + b)[0];
/// assert_eq!((best.top, best.bottom), (1e3, 5.1e3)); // 6.1k
/// assert!((best.error + 0.016).abs() < 0.001); // 1.6 % low
/// ```
///
/// A function that does not depend on the order of the two, as this one, lists each pair of
/// different values twice. Pairs for which it is not finite are left out.
///
/// # Panics
///
/// If one of `values` is not positive and finite, or `target` is zero or not finite.
#[track_caller]
pub fn pairs(values: &[f64], target: f64, function: impl Fn(f64, f64) -> f64) -> Vec<Pair> {
    assert!(
        target.is_finite() && target != 0.0,
        "the target must be finite and not zero: {target}"
    );
    for value in values {
        assert!(
            value.is_finite() && *value > 0.0,
            "a value to choose from must be positive and finite: {value}"
        );
    }
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| same(*a, *b));
    let mut pairs: Vec<Pair> = values
        .iter()
        .flat_map(|&top| values.iter().map(move |&bottom| (top, bottom)))
        .map(|(top, bottom)| {
            let value = function(top, bottom);
            Pair {
                top,
                bottom,
                value,
                error: value / target - 1.0,
            }
        })
        .filter(|pair| pair.error.is_finite())
        .collect();
    pairs.sort_by(|a, b| {
        a.error
            .abs()
            .total_cmp(&b.error.abs())
            .then(a.top.total_cmp(&b.top))
            .then(a.bottom.total_cmp(&b.bottom))
    });
    pairs
}

/// Pairs of `values` for a voltage divider of `ratio`, the output over the input,
/// `bottom / (top + bottom)`: [`pairs`] of that function, and [`ESeries::divider`] for values that
/// are not a whole series.
///
/// ```
/// use cuprite_wire::values::divider;
///
/// // The ratio of 22k and 10k, without the 22k.
/// let stock = [1e3, 5.1e3, 10e3, 15e3, 20e3, 33e3];
/// let best = &divider(&stock, 10.0 / 32.0)[0];
/// assert_eq!((best.top, best.bottom), (33e3, 15e3));
/// assert!(best.error.abs() < 1e-12);
/// ```
///
/// # Panics
///
/// If one of `values` is not positive and finite, or `ratio` is not between 0 and 1.
#[track_caller]
pub fn divider(values: &[f64], ratio: f64) -> Vec<Pair> {
    assert!(
        ratio > 0.0 && ratio < 1.0,
        "the ratio of a divider must be between 0 and 1: {ratio}"
    );
    pairs(values, ratio, |top, bottom| bottom / (top + bottom))
}

/// A pair of values chosen by [`pairs`] or [`divider`], of a list or of an [`ESeries`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Pair {
    /// The first value: the upper resistor of a divider, from the input to the output.
    pub top: f64,
    /// The second value: the lower resistor of a divider, from the output to the ground.
    pub bottom: f64,
    /// What the pair gives: the function of the two.
    pub value: f64,
    /// The relative error from the target, `value / target - 1`.
    pub error: f64,
}

/// Whether `a` and `b` are the same value but for rounding errors.
pub(crate) fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= SAME * a.abs().max(b.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tables() {
        // E48 and above follow the progression 10^(n/N), except 9.20 of E192.
        for series in [ESeries::E48, ESeries::E96, ESeries::E192] {
            let n = series.per_decade();
            assert_eq!(series.digits().count(), n);
            for (i, (digits, _)) in series.digits().enumerate() {
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let progression = (10f64.powf(i as f64 / n as f64) * 100.0).round() as u16;
                let expected = if series == ESeries::E192 && i == 185 {
                    920
                } else {
                    progression
                };
                assert_eq!(digits, expected, "{series:?} {i}");
            }
        }
        let e12: Vec<u16> = ESeries::E12.digits().map(|(d, _)| d).collect();
        assert_eq!(e12, [10, 12, 15, 18, 22, 27, 33, 39, 47, 56, 68, 82]);
        let e6: Vec<u16> = ESeries::E6.digits().map(|(d, _)| d).collect();
        assert_eq!(e6, [10, 15, 22, 33, 47, 68]);
        let e3: Vec<u16> = ESeries::E3.digits().map(|(d, _)| d).collect();
        assert_eq!(e3, [10, 22, 47]);
        for series in ESeries::ALL {
            assert_eq!(series.digits().count(), series.per_decade());
            // Each series is in the next of its group.
            for value in series.values_in(1.0..=10.0) {
                assert!(ESeries::E24.contains(value) || series >= ESeries::E48);
                assert!(ESeries::E192.contains(value) || series <= ESeries::E24);
            }
        }
    }

    #[test]
    fn test_decimal_values() {
        // Each value is the `f64` of its decimal notation.
        assert_eq!(ESeries::E24.values_in(4e-9..=5e-9), [4.3e-9, 4.7e-9]);
        assert_eq!(
            ESeries::E96.values_in(9e5..=1e6),
            [9.09e5, 9.31e5, 9.53e5, 9.76e5, 1e6]
        );
        assert_eq!(
            ESeries::E3.values_in(1e-12..=1e-11),
            [1e-12, 2.2e-12, 4.7e-12, 1e-11]
        );
    }

    #[test]
    fn test_rounding() {
        let e24 = ESeries::E24;
        assert_eq!(e24.nearest(4.85e3), 4.7e3);
        assert_eq!(e24.nearest(4.9e3), 5.1e3);
        assert_eq!(e24.nearest(9.6), 10.0);
        assert_eq!(e24.nearest(0.95), 0.91);
        assert_eq!(e24.round_up(9.2), 10.0);
        assert_eq!(e24.round_down(1.05), 1.0);
        assert_eq!(e24.round_down(0.99), 0.91);
        // A computed value within the rounding error is the value.
        let computed = 1.0 / (1.0 / 4.7e3);
        assert_eq!(e24.round_up(computed * (1.0 + 1e-12)), 4.7e3);
        assert_eq!(e24.round_down(computed * (1.0 - 1e-12)), 4.7e3);
        assert!(e24.contains(4.7e3 * (1.0 + 1e-12)));
        assert!(!e24.contains(4.7e3 * (1.0 + 1e-6)));
        assert_eq!(ESeries::E192.nearest(9.2), 9.2);
        assert!(!ESeries::E192.contains(9.19));
    }

    #[test]
    #[should_panic(expected = "a value of an E series must be positive and finite: 0")]
    fn test_rounding_zero() {
        ESeries::E24.nearest(0.0);
    }

    #[test]
    fn test_pairs() {
        let pairs = ESeries::E12.divider(1e3..=10e3, 0.5);
        // Equal values give 0.5 exactly; sorted by the values among them.
        assert_eq!((pairs[0].top, pairs[0].bottom), (1e3, 1e3));
        assert_eq!(pairs[0].error, 0.0);
        assert!(pairs.iter().take(13).all(|p| p.top == p.bottom));
        assert!(
            pairs
                .windows(2)
                .all(|w| w[0].error.abs() <= w[1].error.abs())
        );
        assert_eq!(pairs.len(), 13 * 13);
    }

    /// The order and the repetitions of the list do not matter, up to the rounding error.
    #[test]
    fn test_pairs_of_a_list() {
        let computed = 1.0 / (1.0 / 4.7e3) * (1.0 + 1e-12);
        let list = [10e3, 4.7e3, 1e3, computed, 10e3];
        let found = pairs(&list, 2.0, |a, b| a / b);
        assert_eq!(found.len(), 3 * 3);
        assert_eq!((found[0].top, found[0].bottom), (10e3, 4.7e3));
        assert_eq!(found, pairs(&[1e3, 4.7e3, 10e3], 2.0, |a, b| a / b));
        assert!(pairs(&[], 2.0, |a, b| a / b).is_empty());
        // 1 / (a - b) is infinite for equal values.
        assert_eq!(pairs(&[1.0, 2.0], 1.0, |a, b| 1.0 / (a - b)).len(), 2);
    }

    #[test]
    #[should_panic(expected = "a value to choose from must be positive and finite: 0")]
    fn test_pairs_of_zero() {
        pairs(&[1e3, 0.0], 2.0, |a, b| a / b);
    }

    #[test]
    #[should_panic(expected = "a value to choose from must be positive and finite: NaN")]
    fn test_divider_of_nan() {
        divider(&[1e3, f64::NAN], 0.5);
    }

    #[test]
    fn test_parse_value() {
        for (text, value) in [
            ("4k7", 4.7e3),
            ("10kΩ", 10e3),
            ("1MEG", 1e6),
            ("1µF", 1e-6),
            ("10uH", 10e-6),
            ("3.3V", 3.3),
            ("1mA", 1e-3),
            ("0R", 0.0),
            ("-2.5", -2.5),
        ] {
            assert_eq!(parse_value(text), Some(value), "{text}");
        }
        for text in ["", "abc", "10k 1%", "R47", "{x}", "1u5u"] {
            assert_eq!(parse_value(text), None, "{text}");
        }
    }

    #[test]
    fn test_format_value() {
        for (value, si, rkm) in [
            (4.7e3, "4.7k", "4k7"),
            (10e3, "10k", "10k"),
            (100.0, "100", "100"),
            (2.2, "2.2", "2R2"),
            (1.0, "1", "1"),
            (0.47, "470m", "470m"),
            (1.5e-9, "1.5n", "1n5"),
            (4.7e-9, "4.7n", "4n7"),
            (1e6, "1M", "1M"),
            (2.49e5, "249k", "249k"),
            (1.02e3, "1.02k", "1k02"),
            (-3.3e-6, "-3.3u", "-3u3"),
            (0.0, "0", "0"),
            (1e15, "1000T", "1000T"),
            (1e-18, "0.001f", "0f001"),
            (1.0 / 3.0, "333.333333333m", "333m333333333"),
            (0.1 + 0.2, "300m", "300m"),
            (4.7e3 * 1.1 / 1.1, "4.7k", "4k7"),
        ] {
            assert_eq!(format_value(value, Style::Si), si, "{value}");
            assert_eq!(format_value(value, Style::Rkm), rkm, "{value}");
        }
    }

    #[test]
    fn test_round_trip() {
        for series in ESeries::ALL {
            for value in series.values_in(1e-12..=1e9) {
                for style in [Style::Si, Style::Rkm] {
                    let text = format_value(value, style);
                    assert_eq!(parse_value(&text), Some(value), "{text}");
                }
            }
        }
    }
}
