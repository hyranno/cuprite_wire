//! Symbols of a KiCad symbol library (`.kicad_sym`).

use std::collections::BTreeMap;

use crate::{
    Error,
    naming::{natural_cmp, unit_letters},
    sexpr::{self, Sexpr},
};

/// Electrical type of a pin, as written in the library (`passive`, `power_in`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElectricalType {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
    Free,
    Unspecified,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NoConnect,
}

impl ElectricalType {
    /// All types, in the order of KiCad's pin conflict matrix.
    pub const ALL: [ElectricalType; 12] = [
        ElectricalType::Input,
        ElectricalType::Output,
        ElectricalType::Bidirectional,
        ElectricalType::TriState,
        ElectricalType::Passive,
        ElectricalType::Free,
        ElectricalType::Unspecified,
        ElectricalType::PowerIn,
        ElectricalType::PowerOut,
        ElectricalType::OpenCollector,
        ElectricalType::OpenEmitter,
        ElectricalType::NoConnect,
    ];

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "input" => ElectricalType::Input,
            "output" => ElectricalType::Output,
            "bidirectional" => ElectricalType::Bidirectional,
            "tri_state" => ElectricalType::TriState,
            "passive" => ElectricalType::Passive,
            "free" => ElectricalType::Free,
            "unspecified" => ElectricalType::Unspecified,
            "power_in" => ElectricalType::PowerIn,
            "power_out" => ElectricalType::PowerOut,
            "open_collector" => ElectricalType::OpenCollector,
            "open_emitter" => ElectricalType::OpenEmitter,
            "no_connect" => ElectricalType::NoConnect,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ElectricalType::Input => "input",
            ElectricalType::Output => "output",
            ElectricalType::Bidirectional => "bidirectional",
            ElectricalType::TriState => "tri_state",
            ElectricalType::Passive => "passive",
            ElectricalType::Free => "free",
            ElectricalType::Unspecified => "unspecified",
            ElectricalType::PowerIn => "power_in",
            ElectricalType::PowerOut => "power_out",
            ElectricalType::OpenCollector => "open_collector",
            ElectricalType::OpenEmitter => "open_emitter",
            ElectricalType::NoConnect => "no_connect",
        }
    }

    /// The name of the variant (`PowerIn`), which is also that of `cuprite_wire::parts::PinType`.
    pub fn variant_name(self) -> &'static str {
        match self {
            ElectricalType::Input => "Input",
            ElectricalType::Output => "Output",
            ElectricalType::Bidirectional => "Bidirectional",
            ElectricalType::TriState => "TriState",
            ElectricalType::Passive => "Passive",
            ElectricalType::Free => "Free",
            ElectricalType::Unspecified => "Unspecified",
            ElectricalType::PowerIn => "PowerIn",
            ElectricalType::PowerOut => "PowerOut",
            ElectricalType::OpenCollector => "OpenCollector",
            ElectricalType::OpenEmitter => "OpenEmitter",
            ElectricalType::NoConnect => "NoConnect",
        }
    }
}

/// A pin of a symbol.
#[derive(Debug, Clone, PartialEq)]
pub struct Pin {
    /// The pin number as written in the library. It is the footprint pad number, unless it is
    /// KiCad 10's stacked pin notation (`[1,3]`, `[1-4]`), which stands for several pads.
    pub number: String,
    /// The footprint pad numbers of the pin: `number` itself, or the pads of the stacked pin
    /// notation (see [`expand_stacked_pin_number`]).
    pub pads: Vec<String>,
    /// The pin name; `None` when the library has no name (`~` or empty).
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    /// The unit the pin belongs to; 0 for pins shared by all units.
    pub unit: u32,
    /// Position of the pin's connection point in the symbol (library coordinates).
    pub at: (f64, f64),
    pub hidden: bool,
}

/// A pin position in library coordinates (mm with at most 4 decimals), as an exact key.
pub type Position = (i64, i64);

impl Pin {
    /// [`Pin::at`] as an exact key, to find the pins at the same position.
    pub fn position(&self) -> Position {
        let key = |coordinate: f64| (coordinate * 1e4).round() as i64;
        (key(self.at.0), key(self.at.1))
    }
}

/// Where a pin of the library is.
#[derive(Debug, Clone, PartialEq)]
struct PlacedPin {
    number: String,
    /// As [`Pin::unit`].
    unit: u32,
    position: Position,
}

/// A symbol with its `extends` resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    /// The symbol at the end of the `extends` chain, which has the pins; `name` if it extends none.
    pub base_name: String,
    /// Properties in the order of the library (`Reference`, `Value`, `Footprint`, `Sim.*`, ...).
    pub properties: Vec<(String, String)>,
    /// Pins sorted by number (in natural order: `2` before `10`). KiCad 10 allows several pins
    /// with the same number (but different names or types) on the same pad(s), called duplicate
    /// pins here. They are sorted as KiCad takes the first of them (whose name and type go to the
    /// netlist): by unit, then by position in the unit (left to right, then top to bottom), then
    /// in file order.
    pub pins: Vec<Pin>,
    /// Each pin of the library with its unit and position, for [`Symbol::stacked_pins`]: `pins` has
    /// a pin that is in several units once.
    placed: Vec<PlacedPin>,
    /// What KiCad appends to the reference of each unit, from unit 1: the unit's `unit_name`, or
    /// letters (`A`, `B`, ...). Empty for a symbol with a single unit.
    pub units: Vec<String>,
    pub power: bool,
    pub exclude_from_sim: bool,
    pub in_bom: bool,
    pub on_board: bool,
}

impl Symbol {
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The pins without duplicates: the first of the pins with the same number, which is the one
    /// KiCad takes (the others are connected to it).
    pub fn distinct_pins(&self) -> impl Iterator<Item = &Pin> {
        crate::unique_by(&self.pins, |pin| pin.number.as_str())
    }

    /// Groups of pin numbers placed at the same position in the same unit, which also has the pins shared
    /// by all units. KiCad connects such stacked pins in the schematic, so they are connected inside the
    /// part.
    /// (These are pin numbers; the pads of a stacked pin notation are not listed here.)
    pub fn stacked_pins(&self) -> Vec<Vec<String>> {
        let mut stacks: BTreeMap<(u32, Position), Vec<String>> = BTreeMap::new();
        for unit in 0..=self.units.len().max(1) as u32 {
            for pin in self.placed.iter().filter(|p| p.unit == 0 || p.unit == unit) {
                let stack = stacks.entry((unit, pin.position)).or_default();
                if !stack.contains(&pin.number) {
                    stack.push(pin.number.clone());
                }
            }
        }
        // The stacks of several units may share pins, which connects them all.
        let mut groups: Vec<Vec<String>> = Vec::new();
        for mut group in stacks.into_values().filter(|stack| stack.len() > 1) {
            let (joined, others): (Vec<_>, Vec<_>) = (groups.into_iter())
                .partition(|other| other.iter().any(|number| group.contains(number)));
            group.extend(joined.into_iter().flatten());
            group.sort_by(|a, b| natural_cmp(a, b));
            group.dedup();
            groups = others;
            groups.push(group);
        }
        groups.sort_by(|a, b| natural_cmp(&a[0], &b[0]));
        groups
    }
}

/// The properties that a derived symbol takes from its parent if its own are empty. KiCad does so
/// for every property; the others stay empty here, since the derived symbol may differ in them from
/// its parent (an empty `Footprint` is an error when it is used, not the package of the parent).
const INHERITED_IF_EMPTY: [&str; 2] = ["Datasheet", "Description"];

/// A parsed symbol library.
#[derive(Debug, Clone)]
pub struct SymbolLib {
    symbols: BTreeMap<String, Sexpr>,
}

impl SymbolLib {
    /// Parses the text of a `.kicad_sym` file.
    ///
    /// # Errors
    ///
    /// If it is not an S-expression, not a symbol library, or has a symbol without a name.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let root = sexpr::parse(text)?;
        if root.head() != Some("kicad_symbol_lib") {
            return Err(Error::new("not a KiCad symbol library (kicad_symbol_lib)"));
        }
        let mut symbols = BTreeMap::new();
        for symbol in root.children("symbol") {
            let name = symbol
                .arg(0)
                .ok_or_else(|| Error::new(format!("{}: symbol without a name", symbol.pos())))?;
            symbols.insert(name.to_string(), symbol.clone());
        }
        Ok(SymbolLib { symbols })
    }

    /// The symbol `name`, with properties and flags of its `extends` chain resolved.
    ///
    /// # Errors
    ///
    /// If the symbol or one it extends is missing, the chain is longer than 16, or the pins or
    /// units of its base symbol are invalid.
    pub fn symbol(&self, name: &str) -> Result<Symbol, Error> {
        let mut base_name = name;
        let mut base = self.raw(name)?;
        let mut chain = vec![base];
        while let Some(parent) = base.child("extends") {
            let parent_name = parent
                .arg(0)
                .ok_or_else(|| Error::new(format!("{}: extends without a name", parent.pos())))?;
            if chain.len() > 16 {
                return Err(Error::new(format!(
                    "symbol {name:?}: extends chain is too long"
                )));
            }
            base = self.raw(parent_name)?;
            base_name = parent_name;
            chain.push(base);
        }

        // Properties: from the base, overridden from parent to child. An empty datasheet or
        // description of a child does not override, as in KiCad.
        let mut properties: Vec<(String, String)> = Vec::new();
        for symbol in chain.iter().rev() {
            for property in symbol.children("property") {
                // `(property private "name" "value")` is a field that KiCad treats as others in the
                // netlists. A field may also be named "private", in quotes.
                let first = match property.args().first() {
                    Some(Sexpr::Atom(keyword, _)) if keyword == "private" => 1,
                    _ => 0,
                };
                let (Some(key), Some(value)) = (property.arg(first), property.arg(first + 1))
                else {
                    continue;
                };
                match properties.iter_mut().find(|(k, _)| k == key) {
                    Some(_) if value.is_empty() && INHERITED_IF_EMPTY.contains(&key) => {}
                    Some(entry) => entry.1 = value.to_string(),
                    None => properties.push((key.to_string(), value.to_string())),
                }
            }
        }
        // Flags: the nearest symbol in the chain that has them.
        let flag = |name: &str, default: bool| {
            chain
                .iter()
                .find_map(|symbol| symbol.flag(name))
                .unwrap_or(default)
        };

        let (pins, placed) = collect_pins(base, base_name)?;
        let units = collect_units(base, base_name)?;
        Ok(Symbol {
            name: name.to_string(),
            base_name: base_name.to_string(),
            properties,
            pins,
            placed,
            units,
            power: chain.iter().any(|symbol| symbol.child("power").is_some()),
            exclude_from_sim: flag("exclude_from_sim", false),
            in_bom: flag("in_bom", true),
            on_board: flag("on_board", true),
        })
    }

    fn raw(&self, name: &str) -> Result<&Sexpr, Error> {
        self.symbols
            .get(name)
            .ok_or_else(|| Error::new(format!("symbol {name:?} not found in the library")))
    }
}

/// Collects the pins of the unit sub-symbols `<base>_<unit>_<style>`. Only body style 1
/// (and 0, shared by all styles) is used: other styles (De Morgan) repeat the same pins.
fn collect_pins(base: &Sexpr, base_name: &str) -> Result<(Vec<Pin>, Vec<PlacedPin>), Error> {
    let mut pins: Vec<Pin> = Vec::new();
    let mut placed: Vec<PlacedPin> = Vec::new();
    for unit_symbol in base.children("symbol") {
        let (unit, style) = unit_and_style(unit_symbol, base_name)?;
        if style > 1 {
            continue;
        }
        for pin in unit_symbol.children("pin") {
            let pin = parse_pin(pin, unit)?;
            placed.push(PlacedPin {
                number: pin.number.clone(),
                unit,
                position: pin.position(),
            });
            // The same number with the same name and type in several units (e.g. a shared supply
            // pin) is one pin, of the lowest of the units whatever their order in the file. With
            // another name or type, it is a duplicate pin of the pad(s).
            match pins.iter_mut().find(|other| {
                other.number == pin.number
                    && other.electrical_type == pin.electrical_type
                    && other.name == pin.name
            }) {
                Some(other) if pin.unit < other.unit => *other = pin,
                Some(_) => {}
                None => pins.push(pin),
            }
        }
    }
    let mut pin_of_pad: BTreeMap<&str, &str> = BTreeMap::new();
    for pin in &pins {
        for pad in &pin.pads {
            match pin_of_pad.insert(pad, &pin.number) {
                Some(other) if other != pin.number => {
                    return Err(Error::new(format!(
                        "pad {pad:?} belongs to two pins ({other:?} and {:?})",
                        pin.number
                    )));
                }
                _ => {}
            }
        }
    }
    // Duplicate pins in the order of `Symbol::pins` (the sort is stable, keeping the file order).
    pins.sort_by(|a, b| {
        natural_cmp(&a.number, &b.number)
            .then(a.unit.cmp(&b.unit))
            .then(a.at.0.total_cmp(&b.at.0))
            .then(b.at.1.total_cmp(&a.at.1))
    });
    placed.sort_by(|a, b| natural_cmp(&a.number, &b.number));
    Ok((pins, placed))
}

/// The unit and body style of a unit sub-symbol `<base>_<unit>_<style>`.
fn unit_and_style(unit_symbol: &Sexpr, base_name: &str) -> Result<(u32, u32), Error> {
    let unit_name = unit_symbol.arg(0).unwrap_or_default();
    unit_name
        .strip_prefix(base_name)
        .and_then(|rest| rest.strip_prefix('_'))
        .and_then(|rest| rest.split_once('_'))
        .and_then(|(unit, style)| Some((unit.parse::<u32>().ok()?, style.parse::<u32>().ok()?)))
        .ok_or_else(|| {
            Error::new(format!(
                "{}: unexpected unit symbol name {unit_name:?}",
                unit_symbol.pos()
            ))
        })
}

/// [`Symbol::units`]: as many as the highest unit number of the sub-symbols (as KiCad counts
/// them), each with its `unit_name` (from any body style) or its letters.
fn collect_units(base: &Sexpr, base_name: &str) -> Result<Vec<String>, Error> {
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    let mut count = 1;
    for unit_symbol in base.children("symbol") {
        let (unit, _) = unit_and_style(unit_symbol, base_name)?;
        count = count.max(unit);
        let name = unit_symbol.child("unit_name").and_then(|name| name.arg(0));
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            names.entry(unit).or_insert_with(|| name.to_string());
        }
    }
    if count == 1 {
        return Ok(Vec::new());
    }
    Ok((1..=count)
        .map(|unit| names.remove(&unit).unwrap_or_else(|| unit_letters(unit)))
        .collect())
}

fn parse_pin(pin: &Sexpr, unit: u32) -> Result<Pin, Error> {
    let error = |message: &str| Error::new(format!("{}: pin {message}", pin.pos()));
    let electrical_type = pin
        .arg(0)
        .and_then(ElectricalType::parse)
        .ok_or_else(|| error("without a valid electrical type"))?;
    let number = pin
        .child("number")
        .and_then(|n| n.arg(0))
        .ok_or_else(|| error("without a number"))?;
    if number.is_empty() {
        return Err(error("with an empty number"));
    }
    let name = pin
        .child("name")
        .and_then(|n| n.arg(0))
        .filter(|name| !name.is_empty() && *name != "~")
        .map(str::to_string);
    let at = pin.child("at").ok_or_else(|| error("without a position"))?;
    let coordinate = |i| {
        at.arg(i)
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(|| error("with an invalid position"))
    };
    let pads = expand_stacked_pin_number(number).map_err(|e| e.context(pin.pos()))?;
    Ok(Pin {
        number: number.to_string(),
        pads,
        name,
        electrical_type,
        unit,
        at: (coordinate(0)?, coordinate(1)?),
        hidden: pin.flag("hide").unwrap_or(false),
    })
}

/// The most pads a stacked pin number may stand for, so that a typo (`[1-100000000]`) does not
/// make the macro allocate without bound. Packages have a few thousand pads at most.
pub const MAX_STACKED_PADS: usize = 10_000;

/// The pad numbers of a pin number: the number itself, or the pads of KiCad 10's stacked pin
/// notation, `[` and `]` around comma-separated pad numbers or ranges (`[1,3]`, `[1-4]`,
/// `[A1-A4,B2]`; the ends of a range share the prefix before their trailing digits). Expanded as
/// KiCad's `ExpandStackedPinNotation` does; KiCad keeps an invalid notation as a single pad number
/// (with an ERC warning), while this is an error. So is a notation of more than
/// [`MAX_STACKED_PADS`] pads, for which KiCad has no limit.
///
/// # Errors
///
/// If the notation is invalid or stands for more than [`MAX_STACKED_PADS`] pads.
pub fn expand_stacked_pin_number(number: &str) -> Result<Vec<String>, Error> {
    if !number.contains(['[', ']']) {
        return Ok(vec![number.to_string()]);
    }
    let invalid = || Error::new(format!("invalid stacked pin number {number:?}"));
    let too_many = || {
        Error::new(format!(
            "stacked pin number {number:?} has more than {MAX_STACKED_PADS} pads"
        ))
    };
    let inner = number
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(invalid)?;
    let mut pads = Vec::new();
    for part in inner
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let Some((start, end)) = part.split_once('-') else {
            if pads.len() == MAX_STACKED_PADS {
                return Err(too_many());
            }
            pads.push(part.to_string());
            continue;
        };
        let (prefix, start) = split_trailing_number(start.trim()).ok_or_else(invalid)?;
        let (end_prefix, end) = split_trailing_number(end.trim()).ok_or_else(invalid)?;
        if prefix != end_prefix || start > end {
            return Err(invalid());
        }
        if end - start >= (MAX_STACKED_PADS - pads.len()) as u64 {
            return Err(too_many());
        }
        pads.extend((start..=end).map(|n| format!("{prefix}{n}")));
    }
    if pads.is_empty() {
        return Err(invalid());
    }
    Ok(pads)
}

/// Splits `A12` into `("A", 12)`; `None` without trailing digits.
fn split_trailing_number(text: &str) -> Option<(&str, u64)> {
    let prefix = text.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = text[prefix.len()..].parse().ok()?;
    Some((prefix, number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::strings;

    const LIB: &str = r#"(kicad_symbol_lib (version 20241209) (generator "test")
  (symbol "AMP"
    (exclude_from_sim no) (in_bom yes) (on_board yes)
    (property "Reference" "U" (at 0 0 0))
    (property "Value" "AMP" (at 0 0 0))
    (property "Description" "base" (at 0 0 0))
    (symbol "AMP_0_1" (rectangle (start 0 0) (end 1 1)))
    (symbol "AMP_1_1"
      (pin output line (at 5 0 180) (length 2) (name "~" (effects)) (number "1" (effects)))
      (pin input line (at -5 1 0) (length 2) (name "+" (effects)) (number "3" (effects)))
      (pin input line (at -5 -1 0) (length 2) (name "-" (effects)) (number "2" (effects))))
    (symbol "AMP_1_2"
      (pin output line (at 5 0 180) (length 2) (name "~" (effects)) (number "1" (effects))))
    (symbol "AMP_2_1"
      (unit_name "PWR")
      (pin power_in line (at 0 5 270) (length 2) (name "V+" (effects)) (number "10" (effects)))
      (pin power_in line (at 0 -5 90) (length 2) (name "V-" (effects)) (number "4" (effects)))
      (pin passive line (at 0 -5 90) (length 2) (hide yes) (name "V-" (effects)) (number "5" (effects)))))
  (symbol "AMP2"
    (extends "AMP")
    (in_bom no)
    (property "Value" "AMP2" (at 0 0 0))
    (property "Sim.Device" "SUBCKT" (at 0 0 0))))
"#;

    #[test]
    fn test_symbol() {
        let lib = SymbolLib::parse(LIB).unwrap();
        let symbol = lib.symbol("AMP").unwrap();
        let numbers: Vec<_> = symbol.pins.iter().map(|pin| pin.number.as_str()).collect();
        assert_eq!(numbers, ["1", "2", "3", "4", "5", "10"]);
        let units: Vec<u32> = symbol.pins.iter().map(|pin| pin.unit).collect();
        assert_eq!(units.iter().max(), Some(&2));
        assert_eq!(symbol.pins[0].name, None);
        assert_eq!(symbol.pins[2].name.as_deref(), Some("+"));
        assert_eq!(symbol.pins[5].electrical_type, ElectricalType::PowerIn);
        assert!(symbol.pins[4].hidden);
        assert_eq!(
            symbol.stacked_pins(),
            vec![vec!["4".to_string(), "5".to_string()]]
        );
        assert!(symbol.in_bom);
        assert_eq!(symbol.base_name, "AMP");
        // Unit 2 has a `unit_name`.
        assert_eq!(symbol.units, ["A", "PWR"]);
    }

    #[test]
    fn test_extends() {
        let lib = SymbolLib::parse(LIB).unwrap();
        let symbol = lib.symbol("AMP2").unwrap();
        assert_eq!((&*symbol.name, &*symbol.base_name), ("AMP2", "AMP"));
        assert_eq!(symbol.property("Value"), Some("AMP2"));
        assert_eq!(symbol.property("Description"), Some("base"));
        assert_eq!(symbol.property("Sim.Device"), Some("SUBCKT"));
        assert_eq!(symbol.pins.len(), 6);
        assert_eq!(symbol.units, ["A", "PWR"]);
        assert!(!symbol.in_bom);
        assert!(lib.symbol("NONE").is_err());
    }

    #[test]
    fn test_extends_empty_properties() {
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib
  (symbol "A"
    (property "Footprint" "Lib:A") (property "Datasheet" "https://example.com/a.pdf")
    (property "Description" "base") (property "MPN" "A-1"))
  (symbol "B" (extends "A")
    (property "Footprint" "") (property "Datasheet" "") (property "Description" "")
    (property "MPN" ""))
  (symbol "C" (extends "B") (property "Datasheet" "~")))"#,
        )
        .unwrap();
        let b = lib.symbol("B").unwrap();
        assert_eq!(b.property("Datasheet"), Some("https://example.com/a.pdf"));
        assert_eq!(b.property("Description"), Some("base"));
        // The derived symbol may be in another package: no footprint is an error later.
        assert_eq!(b.property("Footprint"), Some(""));
        assert_eq!(b.property("MPN"), Some(""));
        let c = lib.symbol("C").unwrap();
        assert_eq!(c.property("Datasheet"), Some("~"));
        assert_eq!(c.property("Description"), Some("base"));
    }

    #[test]
    fn test_expand_stacked_pin_number() {
        let expand = |number| expand_stacked_pin_number(number).map_err(|e| e.message);
        assert_eq!(expand("1"), Ok(strings(&["1"])));
        assert_eq!(expand("[2,13]"), Ok(strings(&["2", "13"])));
        assert_eq!(expand("[1-4]"), Ok(strings(&["1", "2", "3", "4"])));
        assert_eq!(
            expand("[ A1 - A3 , B2,]"),
            Ok(strings(&["A1", "A2", "A3", "B2"]))
        );
        assert_eq!(expand("[AA9-AA10]"), Ok(strings(&["AA9", "AA10"])));
        assert_eq!(expand("[7]"), Ok(strings(&["7"])));
        assert_eq!(expand("[1-10000]").map(|pads| pads.len()), Ok(10_000));
        assert_eq!(expand("[1-9999,A]").map(|pads| pads.len()), Ok(10_000));
        for too_many in ["[0-10000]", "[1-99999999]", "[1-10000,A]", "[A,1-10000]"] {
            assert_eq!(
                expand(too_many),
                Err(format!(
                    "stacked pin number {too_many:?} has more than 10000 pads"
                ))
            );
        }
        for invalid in [
            "[1,2", "1]", "x[1]", "[]", "[ , ]", "[A1-B2]", "[4-1]", "[A-C]",
        ] {
            assert_eq!(
                expand(invalid),
                Err(format!("invalid stacked pin number {invalid:?}"))
            );
        }
    }

    #[test]
    fn test_stacked_pin_notation() {
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib (symbol "X"
                 (symbol "X_1_1"
                   (pin power_in line (at 0 0 0) (name "GND") (number "[2,4-5]"))
                   (pin input line (at 0 1 0) (name "A") (number "1")))))"#,
        )
        .unwrap();
        let symbol = lib.symbol("X").unwrap();
        assert_eq!(symbol.pins[0].number, "1");
        assert_eq!(symbol.pins[1].number, "[2,4-5]");
        assert_eq!(symbol.pins[1].pads, strings(&["2", "4", "5"]));
        assert!(symbol.units.is_empty());
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib (symbol "X"
                 (symbol "X_1_1" (pin input line (at 0 0 0) (name "A") (number "[1")))))"#,
        )
        .unwrap();
        let message = lib.symbol("X").unwrap_err().message;
        assert!(
            message.ends_with("invalid stacked pin number \"[1\""),
            "{message}"
        );
    }

    #[test]
    fn test_duplicate_pins() {
        // Like Diode:BAT54SDW (pad 6: K of unit 1, A of unit 2), with the units in reverse order,
        // a shared supply pin, and duplicates in one unit like 74xx_IEEE:74278.
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib (symbol "X"
                 (symbol "X_2_1"
                   (pin passive line (at 0 0 0) (name "A") (number "6"))
                   (pin power_in line (at 0 5 0) (name "V") (number "1")))
                 (symbol "X_1_1"
                   (pin passive line (at 0 0 0) (name "K") (number "6"))
                   (pin power_in line (at 0 5 0) (name "V") (number "1"))
                   (pin output line (at 2 -1 0) (name "P") (number "7"))
                   (pin output line (at 2 1 0) (name "Y") (number "7"))
                   (pin output line (at 1 -3 0) (name "Q") (number "7")))))"#,
        )
        .unwrap();
        let symbol = lib.symbol("X").unwrap();
        let pins: Vec<_> = symbol
            .pins
            .iter()
            .map(|pin| (pin.number.as_str(), pin.name.as_deref().unwrap(), pin.unit))
            .collect();
        assert_eq!(
            pins,
            [
                ("1", "V", 1),
                ("6", "K", 1),
                ("6", "A", 2),
                ("7", "Q", 1),
                ("7", "Y", 1),
                ("7", "P", 1),
            ]
        );
        assert!(symbol.stacked_pins().is_empty());
        assert_eq!(symbol.units, ["A", "B"]);
    }

    /// `private` is not the name of the field, unless it is in quotes.
    #[test]
    fn test_private_property() {
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib (symbol "X"
                 (property private "Sim.Device" "R" (at 0 0 0))
                 (property "private" "yes" (at 0 0 0))
                 (property private "Sim.Params" "r=4k7" (at 0 0 0)))
               (symbol "Y" (extends "X") (property "Sim.Params" "r=1k" (at 0 0 0))))"#,
        )
        .unwrap();
        let symbol = lib.symbol("X").unwrap();
        assert_eq!(symbol.property("Sim.Device"), Some("R"));
        assert_eq!(symbol.property("Sim.Params"), Some("r=4k7"));
        assert_eq!(symbol.property("private"), Some("yes"));
        assert_eq!(symbol.properties.len(), 3);
        let derived = lib.symbol("Y").unwrap();
        assert_eq!(derived.property("Sim.Params"), Some("r=1k"));
    }

    /// A pin shared by all units (unit 0), or repeated in several units, is stacked on the pins at its
    /// place in each unit.
    #[test]
    fn test_stacked_pins_of_units() {
        let stacked = |symbols: &str| {
            let text = format!("(kicad_symbol_lib (symbol \"X\" {symbols}))");
            let lib = SymbolLib::parse(&text).unwrap();
            lib.symbol("X").unwrap().stacked_pins()
        };
        let shared = stacked(
            r#"(symbol "X_0_1" (pin passive line (at 0 0 0) (name "V") (number "9")))
               (symbol "X_1_1"
                 (pin input line (at 0 0 0) (name "A") (number "1"))
                 (pin input line (at 5 0 0) (name "B") (number "2")))
               (symbol "X_2_1"
                 (pin input line (at 0 0 0) (name "A") (number "3"))
                 (pin input line (at 5 0 0) (name "B") (number "4")))"#,
        );
        assert_eq!(shared, [strings(&["1", "3", "9"])]);
        let repeated = stacked(
            r#"(symbol "X_1_1" (pin power_in line (at 0 9 0) (name "V") (number "9")))
               (symbol "X_2_1"
                 (pin power_in line (at 0 0 0) (name "V") (number "9"))
                 (pin input line (at 0 0 0) (name "A") (number "3")))"#,
        );
        assert_eq!(repeated, [strings(&["3", "9"])]);
        // The pins of two units at one place are not.
        let apart = stacked(
            r#"(symbol "X_1_1" (pin input line (at 0 0 0) (name "A") (number "1")))
               (symbol "X_2_1" (pin input line (at 0 0 0) (name "A") (number "3")))"#,
        );
        assert!(apart.is_empty(), "{apart:?}");
    }

    #[test]
    fn test_pad_of_two_pins() {
        let lib = SymbolLib::parse(
            r#"(kicad_symbol_lib (symbol "X"
                 (symbol "X_1_1" (pin input line (at 0 0 0) (name "A") (number "1")))
                 (symbol "X_2_1" (pin output line (at 0 0 0) (name "B") (number "[1-2]")))))"#,
        )
        .unwrap();
        assert!(
            lib.symbol("X")
                .unwrap_err()
                .to_string()
                .contains("pad \"1\" belongs to two pins")
        );
    }
}
