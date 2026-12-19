//! Suggestions to stock fewer kinds of parts: values of the bill of materials close to each other.

use std::{cmp::Reverse, fmt};

use cuprite_wire::{
    kicad::{BomField, BomRow, KicadBom},
    values::parse_value,
};

/// The ratio of two values up to which they are close: neighbors in E12 are (at most 1.5 / 1.2).
pub const E12_NEIGHBORS: f64 = 1.25;

/// The components of a row of the BOM might have the value of another row, which then replaces it.
/// Only a suggestion: whether the circuit still works with it is for its tests to tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseValue {
    /// The value to replace, and the references of the components with it.
    pub from: (String, Vec<String>),
    /// The value used at least as often, and the references of the components with it.
    pub to: (String, Vec<String>),
}

impl fmt::Display for CloseValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let side = |(value, references): &(String, Vec<String>)| {
            format!("{value} (x{}: {})", references.len(), references.join(","))
        };
        write!(f, "{} -> {}", side(&self.from), side(&self.to))
    }
}

/// The values of `bom` that another value of the same kind of part is close to, by a ratio of at
/// most `max_ratio`. Following all the suggestions saves one kind of part each.
///
/// Parts are of the same kind if all the columns of the BOM but the value, the references and the
/// quantity are equal, so what must not be mixed up (a rating, a tolerance) has to be a column. The
/// `Value` column is needed; rows that are not populated, or whose value is not a positive number,
/// are left out.
pub fn close_values(bom: &KicadBom, max_ratio: f64) -> Vec<CloseValue> {
    let value_column = bom
        .columns()
        .iter()
        .position(|c| c.field == BomField::Value);
    let value_column = value_column.expect("the BOM has a column with the value");
    let kind = |row: &BomRow| -> (String, Vec<String>) {
        let prefix = row.references[0].trim_end_matches(|c: char| c.is_ascii_digit());
        let cells = bom.columns().iter().zip(&row.cells);
        let cells = cells.filter(|(column, _)| {
            !matches!(
                column.field,
                BomField::Value | BomField::Reference | BomField::Quantity
            )
        });
        (prefix.into(), cells.map(|(_, cell)| cell.clone()).collect())
    };
    let mut rows: Vec<(&BomRow, f64)> = bom
        .rows()
        .iter()
        .filter(|row| !row.dnp)
        .filter_map(|row| Some((row, parse_value(&row.cells[value_column])?)))
        .filter(|(_, number)| *number > 0.0)
        .collect();
    // The most used values first (in the order of the BOM if equal), so that a value is only
    // replaced by one that stays.
    rows.sort_by_key(|(row, _)| Reverse(row.references.len()));
    let side = |row: &BomRow| (row.cells[value_column].clone(), row.references.clone());
    let mut kept: Vec<(&BomRow, f64)> = Vec::new();
    let mut suggestions = Vec::new();
    for (row, number) in rows {
        let ratio = |other: f64| (number / other).max(other / number);
        let closest = kept
            .iter()
            .filter(|(other, _)| kind(other) == kind(row))
            .map(|(other, value)| (other, ratio(*value)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b));
        match closest {
            // The margin is for the rounding of the division.
            Some((other, ratio)) if ratio <= max_ratio * (1.0 + 1e-9) => {
                suggestions.push(CloseValue {
                    from: side(row),
                    to: side(other),
                });
            }
            _ => kept.push((row, number)),
        }
    }
    suggestions
}

#[cfg(test)]
mod tests {
    use cuprite_wire::{
        basic::{Capacitor0603, Resistor0603},
        circuit::CircuitBuilder,
        kicad::BomOptions,
        parts::{Part, PartExt},
    };

    use super::*;

    /// The suggestions for a board of `parts`, whose BOM has the column `Tolerance`.
    fn suggestions(parts: impl IntoIterator<Item = Box<dyn Part>>) -> Vec<String> {
        let mut circuit: CircuitBuilder = CircuitBuilder::new();
        for part in parts {
            circuit.instantiate_part(part);
        }
        let netlist = circuit.build(&()).to_netlist().unwrap();
        let options = BomOptions::default().with_field("Tolerance");
        let bom = netlist.to_kicad().unwrap().bom(&options);
        let close = close_values(&bom, E12_NEIGHBORS);
        close.iter().map(ToString::to_string).collect()
    }

    fn resistors(values: &[&str]) -> Vec<Box<dyn Part>> {
        let part = |value: &&str| Box::new(Resistor0603::new(*value)) as Box<dyn Part>;
        values.iter().map(part).collect()
    }

    /// The value used less becomes the one used more, whichever is larger or comes first.
    #[test]
    fn toward_the_most_used() {
        assert_eq!(
            suggestions(resistors(&["12k", "10k", "10k"])),
            ["12k (x1: R1) -> 10k (x2: R2,R3)"]
        );
        assert_eq!(
            suggestions(resistors(&["12k", "12k", "10k"])),
            ["10k (x1: R3) -> 12k (x2: R1,R2)"]
        );
    }

    /// The widest step of E12 (12 to 15) is close, two steps are not.
    #[test]
    fn neighbors_in_e12() {
        assert_eq!(suggestions(resistors(&["12k", "15k"])).len(), 1);
        assert!(suggestions(resistors(&["10k", "15k"])).is_empty());
    }

    /// 15k is close to 12k but not to 10k, so it stays when 12k becomes 10k.
    #[test]
    fn never_toward_a_replaced_value() {
        assert_eq!(
            suggestions(resistors(&["10k", "10k", "10k", "12k", "12k", "15k"])),
            ["12k (x2: R4,R5) -> 10k (x3: R1,R2,R3)"]
        );
    }

    /// The same value written in two ways makes two rows.
    #[test]
    fn same_value_written_differently() {
        assert_eq!(
            suggestions(resistors(&["4.7k", "4k7"])),
            ["4k7 (x1: R2) -> 4.7k (x1: R1)"]
        );
    }

    /// Other kinds of parts, other cells, parts not populated and values that are no positive
    /// numbers (a 0 ohm link) are not compared.
    #[test]
    fn only_comparable_parts() {
        let precise = Resistor0603::new("12").with_field("Tolerance", "0.1%");
        let parts: [Box<dyn Part>; 6] = [
            Box::new(Resistor0603::new("10")),
            Box::new(Capacitor0603::new("10")),
            Box::new(precise),
            Box::new(Resistor0603::new("12").dnp()),
            Box::new(Resistor0603::new("0")),
            Box::new(Resistor0603::new("10").with_value("10 (fusible)")),
        ];
        assert_eq!(suggestions(parts), Vec::<String>::new());
    }
}
