//! The pins of each unit of a part made from a multi-unit symbol, by their role in the unit.
//!
//! A unit whose pins are all at positions of an earlier unit (e.g. the second comparator of a
//! quad comparator, drawn like the first) takes the roles of that unit's pins at the same
//! positions: `unit(2)["out"]` is the output of unit 2. Any other unit (e.g. the power unit, or
//! the first unit of another kind) has roles of its own: the names given by `unit_pins`, else
//! the pin IDs. Matching by position works for symbols whose pins have no names (`74xx:74LS00`),
//! and a unit with fewer pins (the first unit of `Amplifier_Operational:ADA4084-4xCP` also has
//! no-connect pins) still matches.

use std::collections::{BTreeMap, BTreeSet};

use super::{OptionKey, PartError, PinDef, UnitDef, err_at, pins::default_pin_ids};
use crate::symbol::Symbol;

/// A pin position in library coordinates (mm with at most 4 decimals), as an exact key.
type Position = (i64, i64);

fn position(at: (f64, f64)) -> Position {
    ((at.0 * 1e4).round() as i64, (at.1 * 1e4).round() as i64)
}

/// The units of the part made from `symbol` with the pins `pins` (of `symbol_part_pins`), with
/// role names given by `given` (`(pin number, role name)`, the pin keyed as in `pins`). Empty for
/// a symbol with a single unit.
pub(super) fn unit_defs(
    symbol: &Symbol,
    pins: &[PinDef],
    given: &[(String, String)],
) -> Result<Vec<UnitDef>, PartError> {
    let unit_count = symbol.units.len() as u32;
    if unit_count == 0 {
        if !given.is_empty() {
            return err_at(
                OptionKey::UnitPins,
                0,
                "the symbol has a single unit, so its pins have no roles in units",
            );
        }
        return Ok(Vec::new());
    }
    // The position of each pin of a symbol pin; extra pads (the rest) have none, and are common.
    let positions: Vec<Position> = symbol
        .pins
        .iter()
        .flat_map(|pin| pin.pads.iter().map(|_| position(pin.at)))
        .collect();
    let members: Vec<Vec<usize>> = (1..=unit_count)
        .map(|unit| {
            (0..positions.len())
                .filter(|&i| pins[i].unit == unit)
                .collect()
        })
        .collect();

    // The unit each unit takes its roles from, and the pin it takes each role from.
    let mut roles_from: Vec<u32> = Vec::new();
    let mut role_pin: Vec<Option<usize>> = vec![None; pins.len()];
    for (unit, own) in (1..).zip(&members) {
        let reference = (1..unit)
            .filter(|&r| roles_from[r as usize - 1] == r)
            .find_map(|r| {
                match_positions(own, &members[r as usize - 1], &positions).map(|pairs| (r, pairs))
            });
        match reference {
            Some((r, pairs)) => {
                roles_from.push(r);
                for (pin, from) in pairs {
                    role_pin[pin] = Some(from);
                }
            }
            None => {
                roles_from.push(unit);
                for &pin in own {
                    role_pin[pin] = Some(pin);
                }
            }
        }
    }

    let roles = roles(pins, &roles_from, given)?;
    Ok((1..)
        .zip(&members)
        .map(|(unit, own)| UnitDef {
            roles_from: roles_from[unit as usize - 1],
            pins: own
                .iter()
                .map(|&pin| (roles[role_pin[pin].unwrap()].clone(), pins[pin].id.clone()))
                .collect(),
        })
        .collect())
}

/// Pairs each pin of `unit` with a pin of `reference` at the same position (in order, for pins
/// stacked at one position), or `None` if a pin of `unit` has no such pin.
fn match_positions(
    unit: &[usize],
    reference: &[usize],
    positions: &[Position],
) -> Option<Vec<(usize, usize)>> {
    let mut free: BTreeMap<Position, Vec<usize>> = BTreeMap::new();
    for &pin in reference.iter().rev() {
        free.entry(positions[pin]).or_default().push(pin);
    }
    unit.iter()
        .map(|&pin| Some((pin, free.get_mut(&positions[pin])?.pop()?)))
        .collect()
}

/// The role name of each pin of a unit that has roles of its own (indexed like `pins`; empty for
/// the others): the name given by `given`, else the pin ID.
fn roles(
    pins: &[PinDef],
    roles_from: &[u32],
    given: &[(String, String)],
) -> Result<Vec<String>, PartError> {
    let default_ids = default_pin_ids(pins);
    let mut roles: Vec<String> = pins
        .iter()
        .map(|pin| {
            let own = pin.unit != 0 && roles_from[pin.unit as usize - 1] == pin.unit;
            if own { pin.id.clone() } else { String::new() }
        })
        .collect();
    let mut seen = BTreeSet::new();
    for (entry, (key, role)) in given.iter().enumerate() {
        let error = |message: String| err_at(OptionKey::UnitPins, entry, message);
        let Some(pin) = default_ids.iter().position(|id| id == key) else {
            return error(format!("the symbol has no pin {key:?}"));
        };
        if !seen.insert(pin) {
            return error(format!("pin {key:?} is given a role twice"));
        }
        if role.is_empty() {
            return error(format!("empty role name for pin {key:?}"));
        }
        let unit = pins[pin].unit;
        if unit == 0 {
            return error(format!(
                "pin {key:?} is common to all units, so it has no role: it keeps its pin ID"
            ));
        }
        let from = roles_from[unit as usize - 1];
        if from != unit {
            return error(format!(
                "pin {key:?} of unit {unit} takes its role from the pin at the same position in \
                 unit {from}: name that pin instead"
            ));
        }
        if let Some(common) = pins.iter().find(|p| p.unit == 0 && p.id == *role) {
            return error(format!(
                "the role name {role:?} is the pin ID of the common pin {:?}",
                common.pad
            ));
        }
        roles[pin].clone_from(role);
    }
    // Each entry is checked against the pins not given a role and those of the earlier entries,
    // so that the error points at the second of two entries.
    let given_pins: Vec<usize> = given
        .iter()
        .map(|(key, _)| default_ids.iter().position(|id| id == key).unwrap())
        .collect();
    for (entry, &pin) in given_pins.iter().enumerate() {
        let unit = pins[pin].unit;
        let later = &given_pins[entry..];
        if let Some(other) = (0..pins.len())
            .find(|&p| !later.contains(&p) && pins[p].unit == unit && roles[p] == roles[pin])
        {
            return err_at(
                OptionKey::UnitPins,
                entry,
                format!(
                    "pin {:?} and pin {:?} of unit {unit} have the same role {:?}",
                    default_ids[other], default_ids[pin], roles[pin]
                ),
            );
        }
    }
    Ok(roles)
}
