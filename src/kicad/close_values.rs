//! Suggestions to stock fewer kinds of parts: values of a bill of materials close to each other.
//!
//! See the guide [Exporting a KiCad netlist](https://github.com/hyranno/cuprite_wire/blob/main/doc/kicad_netlist_usage.md).

use std::{cmp::Reverse, fmt};

use crate::{
    kicad::bom::{BomColumn, BomField, BomOptions, KicadBom, shorthand},
    naming::natural_cmp,
    values::{pairs, parse_value, same},
};

/// What [`KicadBom::close_values`] suggests.
#[derive(Debug, Clone, PartialEq)]
pub struct CloseValueOptions {
    /// The ratio of two values, the larger over the smaller, up to which they are close. 1.25 by
    /// default, which neighbors in E12 have (at most 1.5 / 1.2).
    pub max_ratio: f64,
    /// The labels of columns that may differ between parts of the same kind, as those that follow
    /// the value: a part number (`MPN`), a description. None by default.
    pub ignored_columns: Vec<String>,
    /// The values that stay whatever is close to them, as `3.9n` where a suggestion was turned down.
    /// Compared as numbers (`4k7` is `4.7k`), for resistors, capacitors and inductors alike. Those
    /// the BOM does not have are ignored, so that boards can share the options. None by default.
    pub kept_values: Vec<String>,
    /// How many [`CloseValue::combinations`] to list at most for a value. 3 by default.
    pub max_combinations: usize,
}

impl Default for CloseValueOptions {
    fn default() -> Self {
        CloseValueOptions {
            max_ratio: 1.25,
            ignored_columns: Vec::new(),
            kept_values: Vec::new(),
            max_combinations: 3,
        }
    }
}

impl CloseValueOptions {
    /// Compares parts also if they differ in the column labeled `label`
    /// ([`CloseValueOptions::ignored_columns`]).
    pub fn ignoring(mut self, label: impl Into<String>) -> Self {
        self.ignored_columns.push(label.into());
        self
    }

    /// Never suggests to replace `value` ([`CloseValueOptions::kept_values`]). Others may still be
    /// replaced by it, also one used more often: to turn down a suggestion for good, keep both of
    /// its values.
    pub fn keeping(mut self, value: impl Into<String>) -> Self {
        self.kept_values.push(value.into());
        self
    }
}

/// A value of a BOM and the components that have it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ValueUse {
    /// The value as it is written in the BOM (`4k7`).
    pub value: String,
    /// The number of the value (4700).
    pub number: f64,
    /// The references of the components, in natural order.
    pub references: Vec<String>,
}

/// How the two parts of a [`Combination`] are connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Connection {
    /// One after the other.
    Series,
    /// Side by side.
    Parallel,
}

/// Two parts that make about the value of one.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Combination {
    /// The values of the two parts as they are written in the BOM, the larger one first.
    pub values: [String; 2],
    /// How they are connected.
    pub connection: Connection,
    /// The value they make.
    pub number: f64,
    /// The relative error of `number` to the value they replace (-0.016 for 1.6 % low).
    pub error: f64,
}

/// A value of a BOM that the parts of other values might replace, by [`KicadBom::close_values`].
///
/// Only a suggestion: whether the circuit still works with it is for its tests to tell.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CloseValue {
    /// The value to replace.
    pub from: ValueUse,
    /// The close value: one used at least as often, or one to keep
    /// ([`CloseValueOptions::keeping`]).
    pub to: ValueUse,
    /// The relative error of `to` to `from` (-0.1 for 10 % low).
    pub error: f64,
    /// Two parts of the values that stay instead of each part of `from`, with at most half the error
    /// of `to`, the smallest first. To list fewer, remove some before the suggestion is printed:
    /// `close.combinations.retain(|c| c.error.abs() < 0.05)`.
    pub combinations: Vec<Combination>,
}

impl CloseValue {
    /// How many parts more the circuit has with one of the
    /// [`combinations`](CloseValue::combinations): one for each component of `from`.
    pub fn added_parts(&self) -> usize {
        self.from.references.len()
    }
}

impl fmt::Display for ValueUse {
    /// `10k (x3: R1-R3)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let references = shorthand(&self.references, &BomOptions::default());
        write!(
            f,
            "{} (x{}: {references})",
            self.value,
            self.references.len()
        )
    }
}

impl fmt::Display for Combination {
    /// `5.1k + 1k in series, -1.6 %`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b] = &self.values;
        let connection = match self.connection {
            Connection::Series => "series",
            Connection::Parallel => "parallel",
        };
        write!(f, "{a} + {b} in {connection}, {}", percent(self.error))
    }
}

impl fmt::Display for CloseValue {
    /// A line for the close value, and one for each combination.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}, {}", self.from, self.to, percent(self.error))?;
        let added = self.added_parts();
        let parts = if added == 1 { "part" } else { "parts" };
        for combination in &self.combinations {
            write!(f, "\n  or {combination}, {added} more {parts}")?;
        }
        Ok(())
    }
}

/// A relative error in percent, without a sign if it is only a rounding error; with one decimal, or as
/// many as a smaller one needs not to look like none.
fn percent(error: f64) -> String {
    if same(1.0 + error, 1.0) {
        "0 %".to_string()
    } else {
        let shown = |decimals: usize| format!("{:+.decimals$} %", error * 100.0);
        (1..12)
            .map(shown)
            .find(|text| text.contains(|c| ('1'..='9').contains(&c)))
            .unwrap_or_else(|| shown(1))
    }
}

/// What two values must have in common to be compared: the letter of the references, and the cells
/// that tell parts apart.
type Kind<'a> = (&'a str, Vec<&'a str>);

impl KicadBom {
    /// The values of resistors, capacitors and inductors (references `R`, `C`, `L`) that another
    /// value of the same kind of part is close to, and the pairs of the other values that make them
    /// more exactly. Each suggestion followed saves one kind of part; a value is only replaced by
    /// values that no suggestion replaces, so all of them can be followed.
    ///
    /// The value used less becomes the one used more, unless it is one to keep
    /// ([`CloseValueOptions::keeping`]). Parts are of the same kind if all the cells
    /// but the value, the references and the quantity are equal, so what must not be mixed up (a
    /// rating, a tolerance) has to be a column ([`BomOptions::with_field`]), and a column that
    /// follows the value (a part number) has to be ignored ([`CloseValueOptions::ignoring`]), or
    /// nothing is found. Components that are not populated, or whose value is not a positive number
    /// ([`parse_value`]), are left out.
    ///
    /// ```
    /// # use cuprite_wire::{basic::Resistor0603, circuit::CircuitBuilder};
    /// use cuprite_wire::kicad::{BomOptions, CloseValueOptions};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let mut circuit = CircuitBuilder::new();
    /// # for value in ["5.1k", "5.1k", "1k", "6.2k"] {
    /// #     circuit.instantiate_part(Resistor0603::new(value));
    /// # }
    /// # let netlist = circuit.build(&()).to_netlist()?.to_kicad()?;
    /// let close = netlist.bom(&BomOptions::default()).close_values(&CloseValueOptions::default());
    /// assert_eq!(
    ///     close[0].to_string(),
    ///     "6.2k (x1: R4) -> 5.1k (x2: R1,R2), -17.7 %\n  \
    ///        or 5.1k + 1k in series, -1.6 %, 1 more part"
    /// );
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// If the BOM has no column with the value ([`BomField::Value`]) or none with the label of an
    /// ignored one, if a value to keep is not a positive number, or if the `max_ratio` is below 1 or
    /// not finite.
    #[track_caller]
    pub fn close_values(&self, options: &CloseValueOptions) -> Vec<CloseValue> {
        let max_ratio = options.max_ratio;
        assert!(
            max_ratio.is_finite() && max_ratio >= 1.0,
            "the ratio of close values must be finite and at least 1: {max_ratio}"
        );
        let columns = self.columns();
        let value_column = columns.iter().position(|c| c.field == BomField::Value);
        let value_column =
            value_column.expect("the BOM needs a column with the value to compare values");
        for label in &options.ignored_columns {
            assert!(
                columns.iter().any(|c| c.label == *label),
                "the BOM has no column {label:?} to ignore"
            );
        }

        let mut kept_numbers = Vec::new();
        for value in &options.kept_values {
            let number = parse_value(value).filter(|number| *number > 0.0);
            assert!(
                number.is_some(),
                "the value to keep must be a positive number: {value:?}"
            );
            kept_numbers.extend(number);
        }
        let keeps = |used: &ValueUse| kept_numbers.iter().any(|n| same(*n, used.number));

        let mut uses = self.value_uses(value_column, &options.ignored_columns);
        // The values to keep first, then the most used (in the order of the BOM if equal), so that a
        // value is only replaced by one that stays.
        uses.sort_by_key(|(_, used)| (!keeps(used), Reverse(used.references.len())));
        let mut kept: Vec<(Kind, ValueUse)> = Vec::new();
        let mut replaced: Vec<(Kind, ValueUse, ValueUse)> = Vec::new();
        for (kind, from) in uses {
            // A value to keep only becomes the same value written in another way.
            let max_ratio = if keeps(&from) { 1.0 } else { max_ratio };
            let ratio = |to: &ValueUse| (from.number / to.number).max(to.number / from.number);
            let closest = kept
                .iter()
                .filter(|(other, _)| *other == kind)
                .map(|(_, to)| (to, ratio(to)))
                .min_by(|(_, a), (_, b)| a.total_cmp(b));
            match closest {
                // The margin is for the rounding of the division.
                Some((to, ratio)) if ratio <= max_ratio * (1.0 + 1e-9) => {
                    let to = to.clone();
                    replaced.push((kind, from, to));
                }
                _ => kept.push((kind, from)),
            }
        }
        replaced
            .into_iter()
            .map(|(kind, from, to)| {
                let error = to.number / from.number - 1.0;
                let stay: Vec<&ValueUse> = kept
                    .iter()
                    .filter(|(other, _)| *other == kind)
                    .map(|(_, used)| used)
                    .collect();
                let mut combinations = combinations(kind.0, &stay, from.number, error.abs());
                combinations.truncate(options.max_combinations);
                CloseValue {
                    from,
                    to,
                    error,
                    combinations,
                }
            })
            .collect()
    }

    /// The values that can be compared, in the order of the BOM. Rows of the same kind with the same
    /// text of the value, which differ in an ignored column or are not grouped, are one.
    fn value_uses(&self, value_column: usize, ignored: &[String]) -> Vec<(Kind<'_>, ValueUse)> {
        let tells_apart = |column: &BomColumn| {
            !matches!(
                column.field,
                BomField::Value | BomField::Reference | BomField::Quantity
            ) && !ignored.contains(&column.label)
        };
        let mut uses: Vec<(Kind, ValueUse)> = Vec::new();
        for row in self.rows().iter().filter(|row| !row.dnp) {
            let letter = row.references[0].trim_end_matches(|c: char| c.is_ascii_digit());
            let value = &row.cells[value_column];
            let Some(number) = parse_value(value).filter(|number| *number > 0.0) else {
                continue;
            };
            if !matches!(letter, "R" | "C" | "L") {
                continue;
            }
            let cells = self.columns().iter().zip(&row.cells);
            let cells = cells.filter(|(column, _)| tells_apart(column));
            let kind = (letter, cells.map(|(_, cell)| cell.as_str()).collect());
            let found = uses
                .iter_mut()
                .find(|(other, used)| *other == kind && used.value == *value);
            if let Some((_, used)) = found {
                used.references.extend(row.references.iter().cloned());
                used.references.sort_by(|a, b| natural_cmp(a, b));
            } else {
                let used = ValueUse {
                    value: value.clone(),
                    number,
                    references: row.references.clone(),
                };
                uses.push((kind, used));
            }
        }
        uses
    }
}

/// The pairs of `values` that make `target` in series or in parallel with at most half the error of
/// the close value, `single`, sorted by the error, for parts with the references `letter`. None if
/// the close value has no error.
fn combinations(letter: &str, values: &[&ValueUse], target: f64, single: f64) -> Vec<Combination> {
    // For the rounding error.
    const MARGIN: f64 = 1e-9;
    if single < MARGIN {
        return Vec::new();
    }
    // Resistances and inductances add up in series, capacitances in parallel.
    let (sum, reciprocal_sum) = if letter == "C" {
        (Connection::Parallel, Connection::Series)
    } else {
        (Connection::Series, Connection::Parallel)
    };
    let numbers: Vec<f64> = values.iter().map(|used| used.number).collect();
    let text = |number: f64| {
        let used = values.iter().find(|used| same(used.number, number));
        used.expect("the pair is of the values").value.clone()
    };
    let make = |connection, function: fn(f64, f64) -> f64| {
        pairs(&numbers, target, function)
            .into_iter()
            // Each pair comes in both orders.
            .filter(|pair| pair.top >= pair.bottom && pair.error.abs() <= single / 2.0 + MARGIN)
            .map(move |pair| Combination {
                values: [text(pair.top), text(pair.bottom)],
                connection,
                number: pair.value,
                error: pair.error,
            })
    };
    let mut found: Vec<Combination> = make(sum, |a, b| a + b)
        .chain(make(reciprocal_sum, |a, b| a * b / (a + b)))
        .collect();
    found.sort_by(|a, b| a.error.abs().total_cmp(&b.error.abs()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        basic::{Capacitor0603, Inductor0603, Resistor0603},
        circuit::CircuitBuilder,
        kicad::BomGrouping,
        parts::{Part, PartExt},
    };

    fn bom(parts: impl IntoIterator<Item = Box<dyn Part>>, options: &BomOptions) -> KicadBom {
        let mut circuit: CircuitBuilder = CircuitBuilder::new();
        for part in parts {
            circuit.instantiate_part(part);
        }
        let netlist = circuit.build(&()).to_netlist().unwrap();
        netlist.to_kicad().unwrap().bom(options)
    }

    /// The suggestions for a board of `parts`, whose BOM has the column `Tolerance`.
    fn suggestions(parts: impl IntoIterator<Item = Box<dyn Part>>) -> Vec<String> {
        let bom = bom(parts, &BomOptions::default().with_field("Tolerance"));
        let close = bom.close_values(&CloseValueOptions::default());
        close.iter().map(ToString::to_string).collect()
    }

    fn resistors(values: &[&str]) -> Vec<Box<dyn Part>> {
        let part = |value: &&str| Box::new(Resistor0603::new(*value)) as Box<dyn Part>;
        values.iter().map(part).collect()
    }

    /// The value used less becomes the one used more, whichever is larger or comes first.
    #[test]
    fn test_toward_the_most_used() {
        assert_eq!(
            suggestions(resistors(&["12k", "10k", "10k"])),
            ["12k (x1: R1) -> 10k (x2: R2,R3), -16.7 %"]
        );
        assert_eq!(
            suggestions(resistors(&["12k", "12k", "10k"])),
            ["10k (x1: R3) -> 12k (x2: R1,R2), +20.0 %"]
        );
    }

    /// The widest step of E12 (12 to 15) is close, two steps are not.
    #[test]
    fn test_neighbors_in_e12() {
        assert_eq!(suggestions(resistors(&["12k", "15k"])).len(), 1);
        assert!(suggestions(resistors(&["10k", "15k"])).is_empty());
    }

    /// 15k is close to 12k but not to 10k, so it stays when 12k becomes 10k.
    #[test]
    fn test_never_toward_a_replaced_value() {
        assert_eq!(
            suggestions(resistors(&["10k", "10k", "10k", "12k", "12k", "15k"])),
            ["12k (x2: R4,R5) -> 10k (x3: R1-R3), -16.7 %"]
        );
    }

    /// The same value written in two ways makes two rows. No combination is better.
    #[test]
    fn test_same_value_written_differently() {
        assert_eq!(
            suggestions(resistors(&["4.7k", "4k7", "2.35k"])),
            ["4k7 (x1: R2) -> 4.7k (x1: R1), 0 %"]
        );
    }

    /// A tiny error is not shown as none, with the sign of one.
    #[test]
    fn test_tiny_error() {
        assert_eq!(
            suggestions(resistors(&["10k", "10k", "9.997k"])),
            ["9.997k (x1: R3) -> 10k (x2: R1,R2), +0.03 %"]
        );
        assert_eq!(percent(-0.000_004), "-0.0004 %");
        assert_eq!(percent(0.0006), "+0.1 %");
        assert_eq!(percent(1e-15), "0 %");
    }

    /// Other kinds of parts, other cells, parts not populated, values that are no positive
    /// numbers (a 0 ohm link) and parts other than R, L and C are not compared.
    #[test]
    fn test_only_comparable_parts() {
        let precise = Resistor0603::new("12").with_field("Tolerance", "0.1%");
        let crystal = |value| crate::test_parts::CustomPart::valid().with_value(value);
        let parts: [Box<dyn Part>; 8] = [
            Box::new(Resistor0603::new("10")),
            Box::new(Capacitor0603::new("10")),
            Box::new(precise),
            Box::new(Resistor0603::new("12").dnp()),
            Box::new(Resistor0603::new("0")),
            Box::new(Resistor0603::new("10").with_value("10 (fusible)")),
            Box::new(crystal("8M")),
            Box::new(crystal("10M")),
        ];
        assert_eq!(suggestions(parts), Vec::<String>::new());
    }

    /// Pairs of the values that stay, the smallest error first; 27k is replaced too, so it is in
    /// none of them.
    #[test]
    fn test_combinations() {
        let values = ["10k", "10k", "20k", "20k", "27k", "33k", "33k", "30k"];
        assert_eq!(
            suggestions(resistors(&values)),
            [
                "27k (x1: R5) -> 33k (x2: R6,R7), +22.2 %\n  \
                   or 20k + 10k in series, +11.1 %, 1 more part",
                "30k (x1: R8) -> 33k (x2: R6,R7), +10.0 %\n  \
                   or 20k + 10k in series, 0 %, 1 more part",
            ]
        );
    }

    /// A row without a close value gets no suggestion, though 10k + 10k would make it.
    #[test]
    fn test_no_combination_without_a_close_value() {
        assert!(suggestions(resistors(&["10k", "20k"])).is_empty());
    }

    /// Inductances add up in series as resistances, capacitances in parallel; the reciprocals the
    /// other way round. Every component of the row needs a second part.
    #[test]
    fn test_connection_by_kind() {
        let connections = |make: fn(&'static str) -> Box<dyn Part>| -> Vec<_> {
            // 11 is the sum of 10 and 1, 5 the reciprocal sum of 10 and 10.
            let values = ["10u", "10u", "10u", "1u", "11u", "11u"];
            let sum = bom(values.map(make), &BomOptions::default());
            let values = ["10u", "10u", "6u", "6u", "5u"];
            let reciprocal = bom(values.map(make), &BomOptions::default());
            [sum, reciprocal]
                .iter()
                .map(|bom| {
                    let close = &bom.close_values(&CloseValueOptions::default())[0];
                    let best = &close.combinations[0];
                    (best.values.clone(), best.connection, close.added_parts())
                })
                .collect()
        };
        let expected = |sum, reciprocal| {
            vec![
                (["10u".to_string(), "1u".to_string()], sum, 2),
                (["10u".to_string(), "10u".to_string()], reciprocal, 1),
            ]
        };
        let (series, parallel) = (Connection::Series, Connection::Parallel);
        assert_eq!(
            connections(|v| Box::new(Resistor0603::new(v))),
            expected(series, parallel)
        );
        assert_eq!(
            connections(|v| Box::new(Inductor0603::new(v))),
            expected(series, parallel)
        );
        assert_eq!(
            connections(|v| Box::new(Capacitor0603::new(v))),
            expected(parallel, series)
        );
    }

    #[test]
    fn test_options() {
        let values = ["100", "100", "68", "68", "47", "47", "10", "10", "1", "110"];
        let bom = bom(resistors(&values), &BomOptions::default());
        let count = |options: CloseValueOptions| {
            let close = bom.close_values(&options);
            close
                .iter()
                .map(|c| c.combinations.len())
                .collect::<Vec<_>>()
        };
        let default = CloseValueOptions::default;
        // 100 + 10, and 68 + 47 with half the error of 100. 100 + 1 is hardly better than 100.
        assert_eq!(count(default()), [2]);
        assert_eq!(
            count(CloseValueOptions {
                max_combinations: 1,
                ..default()
            }),
            [1]
        );
        assert!(
            count(CloseValueOptions {
                max_ratio: 1.05,
                ..default()
            })
            .is_empty()
        );
    }

    /// The suggestions for a board of resistors with `keep` as the values to keep.
    fn keeping(values: &[&str], keep: &[&str]) -> Vec<String> {
        let options = keep
            .iter()
            .fold(CloseValueOptions::default(), |o, v| o.keeping(*v));
        let close = bom(resistors(values), &BomOptions::default()).close_values(&options);
        close.iter().map(ToString::to_string).collect()
    }

    /// A value to keep is not replaced, but replaces others, also those used more often. With both
    /// values of a suggestion kept, it does not come back the other way round.
    #[test]
    fn test_kept_values() {
        let values = ["12k", "10k", "10k"];
        assert_eq!(
            keeping(&values, &["12k"]),
            ["10k (x2: R2,R3) -> 12k (x1: R1), +20.0 %"]
        );
        assert!(keeping(&values, &["12k", "10k"]).is_empty());
        assert!(keeping(&["12k", "12k", "10k"], &["12k", "10k"]).is_empty());
        // Other values are still compared.
        assert_eq!(
            keeping(&["12k", "10k", "10k", "1k", "1k", "1.1k"], &["12k", "10k"]),
            ["1.1k (x1: R6) -> 1k (x2: R4,R5), -9.1 %"]
        );
    }

    /// 1.1k stays only because it is kept, and makes 11.1k with 10k.
    #[test]
    fn test_kept_value_in_a_combination() {
        let values = ["10k", "10k", "11.1k", "1k", "1k", "1.1k"];
        assert_eq!(
            keeping(&values, &["1k", "1.1k"]),
            ["11.1k (x1: R3) -> 10k (x2: R1,R2), -9.9 %\n  \
                or 10k + 1.1k in series, 0 %, 1 more part\n  \
                or 10k + 1k in series, -0.9 %, 1 more part"]
        );
    }

    /// Values to keep are numbers, not texts: however they are written, and whether the board has
    /// them or not. The same value written in two ways is still one to write in one way.
    #[test]
    fn test_kept_values_are_numbers() {
        assert!(keeping(&["4k7", "5.1k", "5.1k"], &["4.7k", "5100"]).is_empty());
        assert_eq!(keeping(&["12k", "10k", "10k"], &["4.7k"]).len(), 1);
        assert_eq!(
            keeping(&["4.7k", "4.7k", "4k7"], &["4.7k"]),
            ["4k7 (x1: R3) -> 4.7k (x2: R1,R2), 0 %"]
        );
    }

    /// 4.7n in series with 220n is 4.6n: hardly closer to 3.9n than 4.7n alone, for one more part.
    #[test]
    fn test_no_combination_hardly_better() {
        let values = ["4.7n", "4.7n", "220n", "3.9n"];
        let parts = values.map(|v| Box::new(Capacitor0603::new(v)) as Box<dyn Part>);
        assert_eq!(
            suggestions(parts),
            ["3.9n (x1: C4) -> 4.7n (x2: C1,C2), +20.5 %"]
        );
    }

    /// A part number differs with the value, so nothing is of the same kind unless it is ignored.
    /// The parts of the same value with several part numbers count together.
    #[test]
    fn test_ignored_column() {
        let part = |value: &str, mpn: &str| -> Box<dyn Part> {
            Box::new(Resistor0603::new(value).with_field("MPN", mpn))
        };
        let parts = [
            part("10k", "A"),
            part("12k", "B"),
            part("12k", "B"),
            part("10k", "C"),
            part("10k", "C"),
        ];
        let bom = bom(parts, &BomOptions::default().with_field("MPN"));
        assert!(bom.close_values(&CloseValueOptions::default()).is_empty());
        let close = bom.close_values(&CloseValueOptions::default().ignoring("MPN"));
        assert_eq!(close.len(), 1);
        assert_eq!(
            close[0].to_string(),
            "12k (x2: R2,R3) -> 10k (x3: R1,R4,R5), -16.7 %"
        );
    }

    /// The grouping of the rows makes no difference.
    #[test]
    fn test_a_row_per_component() {
        let options = BomOptions {
            group: BomGrouping::None,
            ..Default::default()
        };
        let values = ["12k", "10k", "10k"];
        let close =
            |options| bom(resistors(&values), options).close_values(&CloseValueOptions::default());
        let grouped = BomOptions::default();
        assert_eq!(close(&options), close(&grouped));
        assert_eq!(close(&options).len(), 1);
    }

    #[test]
    #[should_panic(expected = "the BOM has no column \"MNP\" to ignore")]
    fn test_unknown_ignored_column() {
        bom([], &BomOptions::default().with_field("MPN"))
            .close_values(&CloseValueOptions::default().ignoring("MNP"));
    }

    #[test]
    #[should_panic(expected = "the value to keep must be a positive number: \"3,9n\"")]
    fn test_unreadable_kept_value() {
        bom([], &BomOptions::default()).close_values(&CloseValueOptions::default().keeping("3,9n"));
    }

    #[test]
    #[should_panic(expected = "the BOM needs a column with the value")]
    fn test_no_value_column() {
        let options = BomOptions {
            columns: vec![BomColumn::new(BomField::Reference, "Refs")],
            ..Default::default()
        };
        bom([], &options).close_values(&CloseValueOptions::default());
    }

    #[test]
    #[should_panic(expected = "must be finite and at least 1: 0.8")]
    fn test_ratio_below_one() {
        let options = CloseValueOptions {
            max_ratio: 0.8,
            ..Default::default()
        };
        bom([], &BomOptions::default()).close_values(&options);
    }
}
