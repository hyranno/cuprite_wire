//! The notes of a violation: where its pins are connected, and which port of the subcircuit its net is.

use super::{ErcPin, ErcViolationKind};
use crate::{error::Diagnostic, netlist::Net, trace::Trace};

/// How many places a pin is connected at are shown.
const SHOWN_CONNECTIONS: usize = 3;

/// Where a pin of a net comes from.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place<'a> {
    /// Where the part was instantiated, or the virtual pin attached.
    pub trace: &'a Trace,
    /// Where the pin was connected or labeled. Empty for a virtual pin.
    pub connections: &'a [Trace],
}

impl Diagnostic<ErcViolationKind> {
    /// Adds a note at each place where `pin` is connected, the first few of them, except where the
    /// violation itself is traced to (a label).
    pub(super) fn with_connections(mut self, pin: &ErcPin, connections: &[Trace]) -> Self {
        let mut places = Vec::<&Trace>::new();
        for trace in connections {
            // The same line in a loop is one place.
            if *trace != self.trace && !places.contains(&trace) {
                places.push(trace);
            }
        }
        let (shown, hidden) = places.split_at(places.len().min(SHOWN_CONNECTIONS));
        for (k, trace) in shown.iter().enumerate() {
            let more = match hidden.len() {
                0 => String::new(),
                _ if k + 1 < shown.len() => String::new(),
                1 => " (and at 1 other place)".to_string(),
                more => format!(" (and at {more} other places)"),
            };
            self = self.with_note(format!("{pin} is connected here{more}"), (*trace).clone());
        }
        self
    }

    /// Adds a note with the ports of the subcircuit checked alone that `net` is, if the net has only
    /// an automatic name.
    pub(super) fn with_ports(self, net: &Net) -> Self {
        // The interfaces of the subcircuits inside it have the name of an instance in their path.
        let ports: Vec<String> = (net.interface_ports.iter())
            .filter(|port| port.instance.names().is_empty())
            .map(|port| match port.name.parse::<usize>() {
                Ok(index) => format!("[{index}]"),
                Err(_) => port.name.clone(),
            })
            .collect();
        if net.labeled || ports.is_empty() {
            return self;
        }
        let relation = match ports.len() {
            1 => "is the port",
            _ => "connects the ports",
        };
        let message = format!("net {:?} {relation} {}", net.name, ports.join(", "));
        self.with_note(message, Trace::default())
    }
}
