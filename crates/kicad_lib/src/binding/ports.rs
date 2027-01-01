//! Mapping the pins of a part to the ports of a model.

use std::collections::BTreeSet;

use super::{
    BindingField, FieldError, PartPin,
    diagnostics::{pin_table, suggestions},
    fail, fail_at,
};

/// Maps the pins of a part to the ports of a model (`what`, for messages): `mapping` is pin =>
/// port, ports are matched case-insensitively or else by number (from 1), and every port needs a
/// pin. Not `strict`, an empty
/// mapping connects the pins in order (KiCad without `Sim.Pins`).
///
/// Returns the pins in port order and, not `strict`, the pins neither mapped nor in `unused` or
/// `ignored`.
pub(crate) fn map_ports(
    part_pins: &[PartPin],
    mapping: &[(String, String)],
    [unused, ignored]: [&[String]; 2],
    ports: &[String],
    strict: bool,
    what: &str,
) -> Result<(Vec<String>, Vec<String>), FieldError> {
    use BindingField::{Ignored, Pins, Unused};
    let part_pin = |id: &str| part_pins.iter().any(|pin| pin.id == id);
    let mut nodes: Vec<Option<String>> = vec![None; ports.len()];
    if mapping.is_empty() && !strict {
        if part_pins.len() != ports.len() {
            return Err(fail(
                Pins,
                format!(
                    "the symbol has {} pins but {what} has {} ({}); add Sim.Pins",
                    part_pins.len(),
                    ports.len(),
                    ports.join(" ")
                ),
            ));
        }
        for (node, pin) in nodes.iter_mut().zip(part_pins) {
            *node = Some(pin.id.clone());
        }
    }
    let mut seen_pins = BTreeSet::new();
    for (entry, (pin, port)) in mapping.iter().enumerate() {
        if !part_pin(pin) {
            return Err(fail_at(Pins, entry, format!("the part has no pin {pin:?}")));
        }
        if !seen_pins.insert(pin) {
            return Err(fail_at(Pins, entry, format!("pin {pin:?} is mapped twice")));
        }
        let index = port_index(ports, port).ok_or_else(|| {
            fail_at(
                Pins,
                entry,
                format!(
                    "{what} has no port {port:?}; its ports are {}",
                    ports.join(" ")
                ),
            )
        })?;
        if let Some(other) = nodes[index].replace(pin.clone()) {
            return Err(fail_at(
                Pins,
                entry,
                format!(
                    "port {} is mapped twice (pins {other:?} and {pin:?})",
                    ports[index]
                ),
            ));
        }
    }
    for (field, pins) in [(Unused, unused), (Ignored, ignored)] {
        if let Some((entry, pin)) = pins.iter().enumerate().find(|(_, pin)| !part_pin(pin)) {
            return Err(fail_at(
                field,
                entry,
                format!("the part has no pin {pin:?}"),
            ));
        }
    }
    let left_out = |pin: &String| unused.contains(pin) || ignored.contains(pin);
    check_ports_mapped(part_pins, ports, &nodes, left_out, what)?;
    let nodes: Vec<String> = nodes.into_iter().map(Option::unwrap).collect();
    let unmapped_pins = if strict {
        Vec::new()
    } else {
        part_pins
            .iter()
            .filter(|pin| !nodes.contains(&pin.id) && !left_out(&pin.id))
            .map(|pin| pin.id.clone())
            .collect()
    };
    Ok((nodes, unmapped_pins))
}

/// The index of the port `port`: by name (case-insensitively), or by its number (from 1) as KiCad
/// also reads `Sim.Pins`.
fn port_index(ports: &[String], port: &str) -> Option<usize> {
    ports
        .iter()
        .position(|p| p.eq_ignore_ascii_case(port))
        .or_else(|| {
            port.parse::<usize>()
                .ok()
                .filter(|n| (1..=ports.len()).contains(n))
                .map(|n| n - 1)
        })
}

/// An error if a port has no pin in `nodes` (in port order), which suggests the pins that are
/// neither mapped nor `left_out`.
fn check_ports_mapped(
    part_pins: &[PartPin],
    ports: &[String],
    nodes: &[Option<String>],
    left_out: impl Fn(&String) -> bool,
    what: &str,
) -> Result<(), FieldError> {
    let unmapped_ports: Vec<&str> = ports
        .iter()
        .zip(nodes)
        .filter(|(_, node)| node.is_none())
        .map(|(port, _)| port.as_str())
        .collect();
    if unmapped_ports.is_empty() {
        return Ok(());
    }
    let mut message = format!(
        "no pin is mapped to the ports {} of {what}",
        unmapped_ports.join(", ")
    );
    message.push_str(&pin_table(part_pins, |pin| {
        nodes
            .iter()
            .position(|node| node.as_deref() == Some(pin))
            .map(|index| ports[index].clone())
            .into_iter()
            .collect()
    }));
    let free_pins: Vec<&PartPin> = part_pins
        .iter()
        .filter(|pin| !nodes.contains(&Some(pin.id.clone())) && !left_out(&pin.id))
        .collect();
    message.push_str(&suggestions(&free_pins, &unmapped_ports));
    Err(fail(BindingField::Pins, message))
}
