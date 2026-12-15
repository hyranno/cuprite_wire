//! The nodes of the pins of a part instance, keyed by pin ID or role: [`PartNodes`] and
//! [`UnitNodes`].

use std::collections::{HashMap, HashSet};

use super::Node;
// For the links of the documentation.
use crate::parts::UnitPins;
#[cfg(doc)]
use crate::{circuit::CircuitBuilder, parts::Part};

/// Nodes keyed by name, in order: the pins of [`PartNodes`] and [`UnitNodes`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyedNodes {
    pins: Vec<(String, Node)>,
    index: HashMap<String, usize>,
}

impl KeyedNodes {
    /// The nodes `pins`; of a repeated key, the first is kept.
    fn new(pins: impl IntoIterator<Item = (String, Node)>) -> Self {
        let mut keyed = KeyedNodes {
            pins: Vec::new(),
            index: HashMap::new(),
        };
        for (key, node) in pins {
            if !keyed.index.contains_key(&key) {
                keyed.index.insert(key.clone(), keyed.pins.len());
                keyed.pins.push((key, node));
            }
        }
        keyed
    }

    fn get(&self, key: &str) -> Option<Node> {
        self.index.get(key).map(|&i| self.pins[i].1)
    }

    fn iter(&self) -> KeyedIter<'_> {
        self.pins.iter().map(|(key, node)| (key.as_str(), *node))
    }

    fn keys(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.pins.iter().map(|(key, _)| key.as_str())
    }

    /// The node of `key`; panics with `owner` (e.g. "the part") and the keys if there is none.
    #[track_caller]
    fn by_key(&self, key: &str, owner: impl std::fmt::Display) -> &Node {
        match self.index.get(key) {
            Some(&i) => &self.pins[i].1,
            None => panic!(
                "{owner} has no pin `{key}` (pins: {})",
                self.keys().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

type KeyedIter<'a> =
    std::iter::Map<std::slice::Iter<'a, (String, Node)>, fn(&'a (String, Node)) -> (&'a str, Node)>;

/// The nodes of the pins of a part instance, keyed by pin ID: what
/// [`CircuitBuilder::instantiate_part`] returns.
///
/// Index it with the pin ID, as `&str` or `&String` (`u["1"]`, `u[&name]`); an unknown pin ID
/// panics, naming the ID and the known ones. [`get`](Self::get) returns `None` instead.
/// [`iter`](Self::iter) and [`ids`](Self::ids) follow the order of [`Part::pin_ids`].
///
/// [`unit`](Self::unit) gives the nodes of one unit of a part with several
/// ([`Part::unit_pins`]), keyed by their role in the unit (`u.unit(2)["out"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartNodes {
    pins: KeyedNodes,
    units: Vec<UnitNodes>,
}

impl PartNodes {
    /// The nodes `pins`, keyed by pin ID, and the nodes of the units `unit_pins`. Pins of a unit
    /// that are not in `pins`, or already in a unit, are left out.
    pub(super) fn new(pins: Vec<(String, Node)>, unit_pins: &[UnitPins]) -> Self {
        let pins = KeyedNodes::new(pins);
        let mut in_unit = HashSet::new();
        let roles: Vec<Vec<(String, Node)>> = unit_pins
            .iter()
            .map(|unit| {
                unit.pins
                    .iter()
                    .filter_map(|(role, pin)| {
                        let node = pins.get(pin)?;
                        in_unit.insert(pin.as_str()).then(|| (role.clone(), node))
                    })
                    .collect()
            })
            .collect();
        let common: Vec<_> = pins
            .iter()
            .filter(|(pin, _)| !in_unit.contains(pin))
            .map(|(pin, node)| (pin.to_string(), node))
            .collect();
        let units = roles
            .into_iter()
            .zip(1..)
            .map(|(roles, unit)| {
                UnitNodes::new(unit, roles.into_iter().chain(common.iter().cloned()))
            })
            .collect();
        PartNodes { pins, units }
    }

    /// The node of the pin `id`, or `None` if the part has no such pin.
    pub fn get(&self, id: &str) -> Option<Node> {
        self.pins.get(id)
    }

    /// The pin IDs and their nodes, in the order of [`Part::pin_ids`].
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, Node)> + '_ {
        self.pins.iter()
    }

    /// The pin IDs, in the order of [`Part::pin_ids`].
    pub fn ids(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.pins.keys()
    }

    /// The number of pins.
    pub fn len(&self) -> usize {
        self.pins.pins.len()
    }

    /// Whether the part has no pins.
    pub fn is_empty(&self) -> bool {
        self.pins.pins.is_empty()
    }

    /// The nodes of the unit `unit` (from 1), keyed by their role in the unit
    /// ([`Part::unit_pins`]).
    ///
    /// # Panics
    ///
    /// If the part has no such unit; [`get_unit`](Self::get_unit) returns `None` instead.
    #[track_caller]
    pub fn unit(&self, unit: u32) -> &UnitNodes {
        unit_or_panic(&self.units, unit, "the part")
    }

    /// The nodes of the unit `unit` (from 1), or `None` if the part has no such unit.
    pub fn get_unit(&self, unit: u32) -> Option<&UnitNodes> {
        get_unit(&self.units, unit)
    }

    /// The nodes of every unit, from unit 1; empty for a part without units.
    pub fn units(&self) -> &[UnitNodes] {
        &self.units
    }
}

/// The unit `unit` (from 1) of `units`, or `None` if there is no such unit.
fn get_unit(units: &[UnitNodes], unit: u32) -> Option<&UnitNodes> {
    let index = usize::try_from(unit.checked_sub(1)?).ok()?;
    units.get(index)
}

/// The unit `unit` (from 1) of `units`; panics with `owner` (e.g. "the part") if there is none.
#[track_caller]
pub(super) fn unit_or_panic(
    units: &[UnitNodes],
    unit: u32,
    owner: impl std::fmt::Display,
) -> &UnitNodes {
    match get_unit(units, unit) {
        Some(nodes) => nodes,
        None if units.is_empty() => panic!("{owner} has no unit {unit} (it has no units)"),
        None => panic!("{owner} has no unit {unit} (units: 1 to {})", units.len()),
    }
}

impl std::ops::Index<&str> for PartNodes {
    type Output = Node;

    #[track_caller]
    fn index(&self, id: &str) -> &Node {
        self.pins.by_key(id, "the part")
    }
}

impl std::ops::Index<&String> for PartNodes {
    type Output = Node;

    #[track_caller]
    fn index(&self, id: &String) -> &Node {
        self.pins.by_key(id, "the part")
    }
}

impl<'a> IntoIterator for &'a PartNodes {
    type Item = (&'a str, Node);
    type IntoIter = KeyedIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.pins.iter()
    }
}

/// The nodes of the pins of one unit of a part instance ([`PartNodes::unit`]): the pins of the
/// unit keyed by their role ([`Part::unit_pins`]), then the pins common to every unit keyed by
/// their pin IDs.
///
/// Index it as [`PartNodes`]: `a["out"]`, `a[&role]`; an unknown key panics, naming the key and
/// the known ones, and [`get`](Self::get) returns `None` instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitNodes {
    unit: u32,
    pins: KeyedNodes,
}

impl UnitNodes {
    /// The nodes `pins` of the unit `unit` (from 1), keyed by their role or pin ID.
    pub(super) fn new(unit: u32, pins: impl IntoIterator<Item = (String, Node)>) -> Self {
        UnitNodes {
            unit,
            pins: KeyedNodes::new(pins),
        }
    }

    /// The unit number, from 1.
    pub fn unit(&self) -> u32 {
        self.unit
    }

    /// The node of the pin `key` (a role, or the pin ID of a common pin), or `None` if the unit
    /// has no such pin.
    pub fn get(&self, key: &str) -> Option<Node> {
        self.pins.get(key)
    }

    /// The keys and their nodes: the roles in order, then the common pins in the order of
    /// [`Part::pin_ids`].
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, Node)> + '_ {
        self.pins.iter()
    }

    /// The keys, in the order of [`iter`](Self::iter).
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.pins.keys()
    }

    /// The number of pins.
    pub fn len(&self) -> usize {
        self.pins.pins.len()
    }

    /// Whether the unit has no pins.
    pub fn is_empty(&self) -> bool {
        self.pins.pins.is_empty()
    }
}

impl std::ops::Index<&str> for UnitNodes {
    type Output = Node;

    #[track_caller]
    fn index(&self, key: &str) -> &Node {
        self.pins
            .by_key(key, format_args!("unit {} of the part", self.unit))
    }
}

impl std::ops::Index<&String> for UnitNodes {
    type Output = Node;

    #[track_caller]
    fn index(&self, key: &String) -> &Node {
        &self[key.as_str()]
    }
}

impl<'a> IntoIterator for &'a UnitNodes {
    type Item = (&'a str, Node);
    type IntoIter = KeyedIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.pins.iter()
    }
}
