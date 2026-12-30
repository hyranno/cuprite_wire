//! The rules about circuits of several boards
//! ([`CircuitBuilder::instantiate_board`](crate::circuit::CircuitBuilder::instantiate_board)).

use std::collections::BTreeMap;

use super::{ErcMark, ErcPin, ErcRule, ErcViolationKind, Reporter};
use crate::{
    error::Diagnostic,
    naming::{HierPath, NodeLabel},
    netlist::{Net, Netlist, choose_label},
};

/// Whether `pin` is on a connector, by the reference prefix `J` of KiCad's connectors (`supply/J1`).
fn is_on_connector(pin: &ErcPin) -> bool {
    match pin {
        ErcPin::Part { ref_name, .. } => ref_name
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with('J')),
        ErcPin::Virtual { .. } => false,
    }
}

/// Whether two boards that give a net the labels `a` and `b` have a name for it in common, in
/// whatever (sub)circuits of the boards.
fn share_name(a: &[&NodeLabel], b: &[&NodeLabel]) -> bool {
    a.iter()
        .any(|a| b.iter().any(|b| a.label.name() == b.label.name()))
}

impl Netlist {
    /// The board that has every pin on `net`, if the net reaches the interface of the board and
    /// is connected to nothing outside: no pin or virtual pin, outside the boards or on another one,
    /// and no other net of the board with pins. Labels and interface values without pins on their
    /// board are not connections.
    pub(super) fn only_board<'a>(&self, net: &'a Net) -> Option<&'a HierPath> {
        let mut ports = net
            .interface_ports
            .iter()
            .filter_map(|port| Some((&port.instance, port.board_net?)));
        let first = ports.next()?;
        if ports.any(|port| port != first) {
            return None;
        }
        let (board, _) = first;
        let mut pins = net.nodes.iter().filter(|node| self.is_placed(node));
        let pins_on_board = pins
            .clone()
            .all(|node| self.components[node.component].board.as_ref() == Some(board));
        let has_virtual_pin_outside = net.marks.iter().any(|mark| {
            matches!(mark.mark, ErcMark::VirtualPin { .. }) && mark.board.as_ref() != Some(board)
        });
        (pins.next().is_some() && pins_on_board && !has_virtual_pin_outside).then_some(board)
    }

    /// Reports the interface values of boards that are connected to nothing outside the board,
    /// unless they are marked no-connect.
    pub(super) fn check_board_ports(&self, report: &mut Reporter) {
        for net in &self.nets {
            let Some(board) = self.only_board(net) else {
                continue;
            };
            if net.marks.iter().any(|mark| mark.mark == ErcMark::NoConnect)
                || report.is_allowed(&net.marks, ErcRule::BoardPortNotConnected)
            {
                continue;
            }
            let board = board.joined();
            let trace = self
                .boards
                .iter()
                .find(|(name, _)| *name == board)
                .map(|(_, trace)| trace.clone())
                .unwrap_or_default();
            let ports = net
                .interface_ports
                .iter()
                .filter(|port| port.board_net.is_some())
                .map(|port| port.name.clone())
                .collect();
            // `only_board`: every pin on the net is on the board.
            let (mut pins, ..) = self.net_pins(net);
            pins.sort_by_key(|pin| !is_on_connector(pin));
            let kind = ErcViolationKind::BoardPortNotConnected {
                net: net.name.clone(),
                board,
                ports,
                pins,
            };
            report.push(
                report.settings.severity(ErcRule::BoardPortNotConnected),
                Diagnostic::new(kind, trace),
            );
        }
    }

    /// Reports the nets that boards name differently. Boards without a name for the net are not
    /// compared, nor are the names given outside the boards.
    pub(super) fn check_board_net_names(&self, report: &mut Reporter) {
        for net in &self.nets {
            let mut by_board = BTreeMap::<&HierPath, Vec<&NodeLabel>>::new();
            for label in &net.labels {
                if let Some(board) = &label.board {
                    by_board.entry(board).or_default().push(label);
                }
            }
            // A board with two names for the net joins the boards that use either.
            let mut signals = Vec::<Vec<&NodeLabel>>::new();
            for mut labels in by_board.into_values() {
                let (same, others): (Vec<_>, Vec<_>) = signals
                    .into_iter()
                    .partition(|signal| share_name(signal, &labels));
                labels.extend(same.into_iter().flatten());
                signals = others;
                signals.push(labels);
            }
            let mut names: Vec<_> = signals
                .iter()
                .filter_map(|signal| choose_label(signal))
                .map(|label| (label.net_name(), &label.trace))
                .collect();
            names.sort_by(|(a, _), (b, _)| a.cmp(b));
            let [(_, trace), others @ ..] = names.as_slice() else {
                continue;
            };
            if others.is_empty() {
                continue;
            }
            // Both are asked, so that the allowances of both kinds count as used.
            let allowed = [
                report.is_allowed(&net.marks, ErcRule::BoardNetNamesDiffer),
                report.allows_board_names(&net.marks, &signals),
            ];
            if allowed.contains(&true) {
                continue;
            }
            let kind = ErcViolationKind::BoardNetNamesDiffer {
                net: net.name.clone(),
                names: names.iter().map(|(name, _)| name.clone()).collect(),
            };
            let mut diagnostic = Diagnostic::new(kind, (*trace).clone());
            for (name, trace) in others {
                diagnostic = diagnostic.with_note(format!("named {name:?} here"), (*trace).clone());
            }
            report.push(
                report.settings.severity(ErcRule::BoardNetNamesDiffer),
                diagnostic,
            );
        }
    }
}
