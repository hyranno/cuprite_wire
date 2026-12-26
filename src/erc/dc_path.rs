//! The rule about nets whose voltage nothing sets ([`ErcRule::NoDcPath`]).

use super::{ErcMark, ErcRule, ErcViolationKind, Reporter};
use crate::{
    error::Diagnostic,
    netlist::{Component, Netlist},
    spice::SpicePartInfo,
};

/// How many of the other pins of the net get a note.
const SHOWN_PINS: usize = 3;

/// Whether the part is a capacitor: a single `C` element in SPICE, or, without a SPICE description, a
/// symbol named `C` or `C_...` with two pins (`C_Feedthrough` has a conductor between two of its
/// pins). The reference is not asked, which may be anything.
fn is_capacitor(component: &Component) -> bool {
    match component.part.spice() {
        Some(SpicePartInfo::Elements { elements, .. }) => {
            matches!(elements.as_slice(), [element] if element.device.eq_ignore_ascii_case(&'C'))
        }
        Some(SpicePartInfo::Excluded) | None => {
            let symbol = (component.kicad.as_ref()).and_then(|info| info.lib_source.as_ref());
            component.pins.ids().len() == 2
                && symbol.is_some_and(|id| id.name() == "C" || id.name().starts_with("C_"))
        }
    }
}

impl Netlist {
    /// Reports the nets with several pins, all of them of capacitors. A ground net is left out, as it is
    /// the reference of the voltages, and so is a net with a virtual pin or a no-connect mark: something
    /// outside sets its voltage, or it is not used.
    pub(super) fn check_dc_paths(&self, report: &mut Reporter) {
        for net in &self.nets {
            let is_left_out =
                |mark: &ErcMark| matches!(mark, ErcMark::NoConnect | ErcMark::VirtualPin { .. });
            let nodes: Vec<_> = net.nodes.iter().filter(|n| self.is_placed(n)).collect();
            if nodes.len() < 2
                || net.is_ground()
                || net.marks.iter().any(|mark| is_left_out(&mark.mark))
                || !(nodes.iter()).all(|node| is_capacitor(&self.components[node.component]))
                || report.is_allowed(&net.marks, ErcRule::NoDcPath)
            {
                continue;
            }
            let (pins, _, places) = self.net_pins(net);
            let kind = ErcViolationKind::NoDcPath {
                net: net.name.clone(),
                pins: pins.clone(),
            };
            let mut diagnostic = Diagnostic::new(kind, places[0].trace.clone())
                .with_connections(&pins[0], places[0].connections);
            for (pin, place) in pins.iter().zip(&places).skip(1).take(SHOWN_PINS) {
                diagnostic = diagnostic
                    .with_note(format!("{pin} is here"), place.trace.clone())
                    .with_connections(pin, place.connections);
            }
            report.push(
                report.settings.severity(ErcRule::NoDcPath),
                diagnostic.with_ports(net),
            );
        }
    }
}
