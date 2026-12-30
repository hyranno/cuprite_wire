//! The warning about switches in the analyses where ngspice takes them as open.
//!
//! ngspice does not give the state of a switch at the operating point to the small-signal analyses
//! (`doc/dev/spice_netlist_format.md` section 6.7), so a closed one gives a wrong gain without a
//! message. Whether a circuit has one is read from what ngspice lists of it: the models in included
//! files are expanded there, and a PSpice `VSWITCH`, which ngspice turns into an XSPICE switch that
//! has its state, is not an `S` element.

use std::{fmt::Write as _, fs, path::Path};

/// The front-end commands of the analyses in which a switch is open.
pub(crate) const ANALYSES: [&str; 4] = ["ac", "noise", "pz", "sp"];

/// The file in the run directory that ngspice lists the expanded circuit in.
pub(crate) const LISTING_FILE: &str = "expanded_circuit.txt";

/// The command that writes [`LISTING_FILE`], at `path`.
pub(crate) fn listing_command(path: &str) -> String {
    format!("listing e > {path}")
}

/// The warning for a run in `dir` with the analyses `analyses` (of [`ANALYSES`]), if its circuit has
/// a switch.
pub(crate) fn warning(dir: &Path, analyses: &[&str]) -> Option<String> {
    if analyses.is_empty() {
        return None;
    }
    let listing = fs::read(dir.join(LISTING_FILE)).ok()?;
    let listing = String::from_utf8_lossy(&listing);
    let switches = switches(&listing);
    if switches.is_empty() {
        return None;
    }
    const SHOWN: usize = 5;
    let mut names = switches[..switches.len().min(SHOWN)].join(", ");
    if let Some(more @ 1..) = switches.len().checked_sub(SHOWN) {
        let _ = write!(names, " and {more} more");
    }
    let analyses: Vec<String> = analyses.iter().map(|name| format!("`{name}`")).collect();
    Some(format!(
        "ngspice takes a switch as open in {}, also if it is closed at the operating point: {names}",
        analyses.join(" and ")
    ))
}

/// The names of the switches (`S` and `W` elements) in a listing of ngspice (`    12 : su1 a b c 0
/// model`), those in a subcircuit with its instance path (`s.xu2.s1`).
fn switches(listing: &str) -> Vec<&str> {
    elements(listing)
        .filter(|name| name.starts_with(['s', 'S', 'w', 'W']))
        .collect()
}

/// The names of the elements in a listing of ngspice, those in a subcircuit with its instance path.
pub(crate) fn elements(listing: &str) -> impl Iterator<Item = &str> {
    listing.lines().filter_map(|line| {
        let (number, element) = line.split_once(':')?;
        // The first line is the title.
        let is_element = number.trim().parse::<u32>().is_ok_and(|number| number > 1);
        let name = element.split_whitespace().next().filter(|_| is_element)?;
        // Not a directive, such as a `.model`.
        (!name.starts_with('.')).then_some(name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_switches() {
        let listing = "\tsw title\n\n\
            \x20    1 : sw title\n\
            \x20    4 : v1 in 0 dc 1 ac 1\n\
            \x20   36 : a.x1.as1 %gd c 0 %gd a out x1:asm\n\
            \x20   38 : s.x1.s2 a out c 0 x1:sn \n\
            \x20   39 : .model x1:sn sw(vt=2.5 vh=0.1 ron=1 roff=1e9)\n\
            \x20   44 : w.x1.w2 a out v.x1.vx2 x1:sp \n\
            \x20   10 : su2 a out c 0 sz\n";
        assert_eq!(switches(listing), ["s.x1.s2", "w.x1.w2", "su2"]);
    }
}
