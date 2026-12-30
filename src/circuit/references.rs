//! The reference designators of the parts: automatic, given with
//! [`PartExt::with_ref`](crate::parts::PartExt::with_ref), or kept from an earlier version of the
//! circuit ([`References`]).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    panic::Location,
};

use super::BuiltCircuit;
use crate::{
    error::{CircuitWarning, CircuitWarningKind},
    naming::{AUTO_NAME_SEPARATOR, HierPath, escape_name},
    netlist::NetlistSnapshot,
    parts::PartInstance,
    trace::{Loc, Trace},
};

/// The references of the parts of a circuit by their instance paths (`/amp/r_load`,
/// [`Component::instance_path`](crate::netlist::Component::instance_path)), for
/// [`BuiltCircuit::with_references`]. Made from the [`NetlistSnapshot`] of an earlier version of the
/// circuit, or from a table:
///
/// ```
/// use cuprite_wire::circuit::References;
///
/// let references = References::from([("/r_load", "R4"), ("/amp/r_feedback", "R12")]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct References {
    by_path: BTreeMap<String, String>,
}

impl References {
    /// No references.
    pub fn new() -> Self {
        Self::default()
    }

    /// These references, and `ref_name` for the part at the instance path `path`. It replaces the
    /// reference of that path if there is one.
    ///
    /// The reference of a part on a board
    /// ([`CircuitBuilder::instantiate_board`](super::CircuitBuilder::instantiate_board)) can be
    /// written with the name of the board (`supply/R4`), as in the snapshot of the whole circuit, or
    /// without it (`R4`).
    pub fn with(mut self, path: impl Into<String>, ref_name: impl Into<String>) -> Self {
        self.by_path.insert(path.into(), ref_name.into());
        self
    }

    /// These references, and `references` for the parts of the board `board`
    /// ([`Board::name`](super::Board::name)), whose paths are those on the board alone: e.g. the
    /// snapshot of [`Board::circuit`](super::Board::circuit). Boards of the same design can
    /// have the same references.
    pub fn with_board(mut self, board: &str, references: impl Into<References>) -> Self {
        let references = references.into().by_path.into_iter();
        self.by_path
            .extend(references.map(|(path, ref_name)| (format!("/{board}{path}"), ref_name)));
        self
    }

    /// The reference for the part at the instance path `path`.
    pub fn get(&self, path: &str) -> Option<&str> {
        self.by_path.get(path).map(String::as_str)
    }

    /// The instance paths and their references, sorted by path.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        (self.by_path.iter()).map(|(path, ref_name)| (path.as_str(), ref_name.as_str()))
    }

    /// The references for the parts in the board at `board`, by their paths on the board alone.
    fn on_board(&self, board: &HierPath) -> References {
        let board = board.to_string();
        (self.iter())
            .filter_map(|(path, ref_name)| Some((path.strip_prefix(&board)?, ref_name)))
            .map(|(path, ref_name)| (format!("/{path}"), ref_name))
            .collect()
    }
}

impl<P: Into<String>, R: Into<String>> FromIterator<(P, R)> for References {
    /// The references of the paths; the last one of a path that is given twice.
    fn from_iter<I: IntoIterator<Item = (P, R)>>(references: I) -> Self {
        let references = references.into_iter();
        References {
            by_path: references.map(|(p, r)| (p.into(), r.into())).collect(),
        }
    }
}

impl<P: Into<String>, R: Into<String>, const N: usize> From<[(P, R); N]> for References {
    fn from(references: [(P, R); N]) -> Self {
        references.into_iter().collect()
    }
}

impl From<&NetlistSnapshot> for References {
    /// The references of all the components of the snapshot.
    fn from(snapshot: &NetlistSnapshot) -> Self {
        (snapshot.components.iter())
            .map(|component| (component.path.as_str(), component.ref_name.as_str()))
            .collect()
    }
}

impl From<&References> for References {
    fn from(references: &References) -> Self {
        references.clone()
    }
}

impl BuiltCircuit {
    /// This circuit with the references of `references`, by instance path, instead of the numbers in
    /// the order of instantiation: a part added in the middle of the circuit then does not renumber
    /// those after it, whose references may be printed on a board that is already made.
    ///
    /// `references` is the [`NetlistSnapshot`] of the earlier version, or a table
    /// ([`References`]):
    ///
    /// ```
    /// use cuprite_wire::{
    ///     basic::Resistor0603,
    ///     circuit::{CircuitBuilder, Named},
    ///     netlist::NetlistSnapshot,
    /// };
    ///
    /// // Committed with the version that was made.
    /// let made = NetlistSnapshot::parse(
    ///     "# cuprite_wire netlist snapshot 1\n\
    ///      component /r_load R1\n",
    /// )?;
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// c.instantiate_part(Named("r_new", Resistor0603::new("1k")));
    /// c.instantiate_part(Named("r_load", Resistor0603::new("10k")));
    /// let netlist = c.build(&()).with_references(&made).to_netlist()?;
    /// let references = netlist.components.iter().map(|c| (c.name.as_str(), c.ref_name.as_str()));
    /// assert_eq!(references.collect::<Vec<_>>(), [("r_load", "R1"), ("r_new", "R2")]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// The other parts get the numbers that no part has and that are not in `references`, so that the
    /// reference of a removed part is not used again as long as `references` has it. A reference
    /// given with [`PartExt::with_ref`](crate::parts::PartExt::with_ref) comes before that of
    /// `references`. The circuits of the boards ([`BuiltCircuit::boards`]) get the same
    /// references. A second call replaces the references of the first.
    ///
    /// The parts are found by their names, so give names to them and to the subcircuits
    /// ([`Named`](super::Named)). [`BuiltCircuit::to_netlist`] warns about
    /// - paths without a part, as after a part was renamed or removed
    ///   ([`CircuitWarningKind::ReferencesWithoutPart`]),
    /// - automatic names (`R#2`) that may be those of other parts than before
    ///   ([`CircuitWarningKind::AutomaticNamesChanged`]),
    /// - references that a part cannot have ([`CircuitWarningKind::ReferenceNotKept`]).
    ///
    /// They are warnings, as such changes can be intended: they are gone when `references` is updated.
    #[track_caller]
    pub fn with_references(self, references: impl Into<References>) -> Self {
        self.with_references_at(&references.into(), Location::caller())
    }

    fn with_references_at(mut self, references: &References, location: Loc) -> Self {
        let boards = self.boards.iter().map(|board| &board.path).collect();
        (self.ref_names, self.warnings) =
            number_parts(&self.parts, boards, references, Trace::new(location));
        for board in &mut self.boards {
            let on_board = references.on_board(&board.path);
            board.circuit = (board.circuit.clone()).with_references_at(&on_board, location);
        }
        self
    }
}

/// The number of the reference `ref_name` if it is `prefix` followed by a number, written as the
/// automatic ones are (without leading zeros).
pub(super) fn reference_number(ref_name: &str, prefix: &str) -> Option<u32> {
    let number = ref_name.strip_prefix(prefix)?;
    let parsed = number.parse::<u32>().ok()?;
    (parsed.to_string() == number).then_some(parsed)
}

/// The reference `ref_name` in the whole circuit, of a part on the board `board`.
fn on_board(board: Option<&HierPath>, ref_name: &str) -> String {
    match board {
        Some(board) => format!("{}/{ref_name}", board.joined()),
        None => ref_name.to_string(),
    }
}

/// The reference without the name of the board.
fn without_board(ref_name: &str) -> &str {
    ref_name.rsplit('/').next().unwrap_or(ref_name)
}

/// The reference given to `part` with `with_ref`, if a part of its prefix can have it (reported by
/// `CircuitBuilder::add_part` otherwise).
fn given_reference(part: &PartInstance) -> Option<String> {
    let given = part.part.overridden()?.1.ref_name.clone()?;
    reference_number(&given, &part.part.ref_prefix())?;
    Some(given)
}

/// The references of `parts`, and the warnings about `references` given at `trace`.
///
/// The references of each prefix are numbered in the order of the parts, on each board and outside
/// the boards separately: a part on a board has its reference on the board alone, after the name of
/// the board. The numbers given with `with_ref` and those in `references` are skipped.
pub(super) fn number_parts(
    parts: &[PartInstance],
    boards: Vec<&HierPath>,
    references: &References,
    trace: Trace,
) -> (Vec<String>, Vec<CircuitWarning>) {
    let paths: Vec<String> = (parts.iter())
        .map(|part| format!("{}{}", part.path, escape_name(&part.name)))
        .collect();
    let mut warnings = missing_part_warnings(references, &paths, &trace);

    let mut ref_names: Vec<Option<String>> = (parts.iter())
        .map(|part| Some(on_board(part.board.as_ref(), &given_reference(part)?)))
        .collect();
    let mut taken: HashSet<String> = ref_names.iter().flatten().cloned().collect();
    let mut not_kept = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let Some(kept) = references.get(&paths[i]) else {
            continue;
        };
        let kept = without_board(kept);
        let full = on_board(part.board.as_ref(), kept);
        let prefix = part.part.ref_prefix();
        let reason = if ref_names[i].as_ref() == Some(&full) {
            continue;
        } else if ref_names[i].is_some() {
            "`with_ref` gives it another one".to_string()
        } else if reference_number(kept, &prefix).is_none() {
            format!("it is not {prefix:?} followed by a number")
        } else if !taken.insert(full.clone()) {
            "another part has it".to_string()
        } else {
            ref_names[i] = Some(full);
            continue;
        };
        not_kept.push((i, kept.to_string(), reason));
    }

    let boards: Vec<(String, &HierPath)> = (boards.into_iter())
        .map(|board| (board.to_string(), board))
        .collect();
    let reserved = references.iter().map(|(path, ref_name)| {
        let board = boards.iter().find(|(prefix, _)| path.starts_with(prefix));
        on_board(board.map(|&(_, board)| board), without_board(ref_name))
    });
    taken.extend(reserved);
    let mut counters = HashMap::<(Option<&HierPath>, String), u32>::new();
    let ref_names: Vec<String> = (parts.iter().zip(ref_names))
        .map(|(part, ref_name)| {
            ref_name.unwrap_or_else(|| {
                let board = part.board.as_ref();
                let prefix = part.part.ref_prefix();
                let counter = counters.entry((board, prefix.clone())).or_insert(0);
                loop {
                    *counter += 1;
                    let ref_name = on_board(board, &format!("{prefix}{counter}"));
                    if !taken.contains(&ref_name) {
                        return ref_name;
                    }
                }
            })
        })
        .collect();

    warnings.extend(not_kept.into_iter().map(|(i, ref_name, reason)| {
        let kind = CircuitWarningKind::ReferenceNotKept {
            path: paths[i].clone(),
            ref_name,
            new_ref: ref_names[i].clone(),
            reason,
        };
        CircuitWarning::new(kind, parts[i].trace.clone())
    }));
    (ref_names, warnings)
}

/// The warnings about the paths of `references` that are not those of the parts, at `paths`, or may
/// be those of other parts than before.
fn missing_part_warnings(
    references: &References,
    paths: &[String],
    trace: &Trace,
) -> Vec<CircuitWarning> {
    let mut kinds = Vec::new();
    let known: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let missing: Vec<_> = (references.iter())
        .filter(|(path, _)| !known.contains(path))
        .map(|(path, ref_name)| (path.to_string(), ref_name.to_string()))
        .collect();
    if !missing.is_empty() {
        kinds.push(CircuitWarningKind::ReferencesWithoutPart {
            references: missing,
        });
    }
    let before = automatic_names(references.iter().map(|(path, _)| path));
    let now = automatic_names(paths.iter().map(String::as_str));
    for (names, before) in before {
        // Without any of them now, their paths are among the missing ones.
        if let Some(now) = now.get(names)
            && *now != before
        {
            kinds.push(CircuitWarningKind::AutomaticNamesChanged {
                names: names.to_string(),
                before: before.len(),
                now: now.len(),
            });
        }
    }
    (kinds.into_iter())
        .map(|kind| CircuitWarning::new(kind, trace.clone()))
        .collect()
}

/// The automatic names in `paths` by what they number: `/amp/R#` with `1` and `2` for `/amp/R#1` and
/// `/amp/R#2`, also of the subcircuits in the paths (`/Stage#1/r`).
fn automatic_names<'a>(
    paths: impl Iterator<Item = &'a str>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut names = BTreeMap::<&str, BTreeSet<&str>>::new();
    for path in paths {
        // An explicit name has no `#`.
        for (separator, _) in path.match_indices(AUTO_NAME_SEPARATOR) {
            let (base, rest) = path.split_at(separator + AUTO_NAME_SEPARATOR.len_utf8());
            let number = rest.split('/').next().unwrap_or(rest);
            names.entry(base).or_default().insert(number);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        error::CircuitErrorKind,
        parts::PartExt,
        subcircuit::SubcircuitGenerator,
        test_parts::{Capacitor, RcStage, Resistor},
    };

    /// The instance paths and references, in the order of the netlist.
    fn references(circuit: &BuiltCircuit) -> Vec<(String, String)> {
        let netlist = circuit.to_netlist().unwrap();
        (netlist.components.iter())
            .map(|c| (c.instance_path(), c.ref_name.clone()))
            .collect()
    }

    fn pairs(references: &[(&str, &str)]) -> Vec<(String, String)> {
        (references.iter())
            .map(|(path, ref_name)| (path.to_string(), ref_name.to_string()))
            .collect()
    }

    fn warnings(circuit: &BuiltCircuit) -> Vec<CircuitWarningKind> {
        let netlist = circuit.to_netlist().unwrap();
        netlist.warnings.into_iter().map(|w| w.kind).collect()
    }

    /// Resistors with these names.
    fn resistors(names: &[&str]) -> BuiltCircuit {
        let mut c = CircuitBuilder::new();
        for name in names {
            c.instantiate_part(Named(name, Resistor("1k")));
        }
        c.build(&())
    }

    /// A board with two resistors, the second of which is `R7`.
    #[derive(Debug, Clone)]
    struct Pair;

    impl SubcircuitGenerator for Pair {
        type Options = ();
        type Interface = ();
        type ProbePoints = ();

        fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, (): ()) {
            c.instantiate_part(Named("a", Resistor("1k")));
            c.instantiate_part(Named("b", Resistor("1k").with_ref("R7")));
        }
    }

    #[test]
    fn test_with_ref() {
        let mut c = CircuitBuilder::new();
        c.instantiate_part(Named("a", Resistor("1k")));
        c.instantiate_part(Named("b", Resistor("1k")));
        c.instantiate_part(Named("c", Resistor("1k").with_ref("R2").dnp()));
        c.instantiate_part(Named("d", Resistor("1k").with_ref("R9").with_ref("R1")));
        c.instantiate_part(Named("e", Capacitor("1n")));
        assert_eq!(
            references(&c.build(&())),
            pairs(&[
                ("/e", "C1"),
                ("/d", "R1"),
                ("/c", "R2"),
                ("/a", "R3"),
                ("/b", "R4")
            ])
        );
    }

    #[test]
    fn test_invalid_with_ref() {
        for ref_name in [
            "C4",
            "R",
            "R04",
            "R4A",
            "R+4",
            "supply/R4",
            "R4 ",
            "R99999999999",
        ] {
            let mut c: CircuitBuilder = CircuitBuilder::new();
            let line = line!() + 1;
            c.instantiate_part(Named("r", Resistor("1k").with_ref(ref_name)));
            let errors = c.build(&()).to_netlist().unwrap_err().errors;
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert_eq!(errors[0].trace.0[0].line(), line);
            assert_eq!(
                errors[0].kind.to_string(),
                format!(
                    "part \"r\": the reference {ref_name:?} is not \"R\" followed by a number, such as \"R4\""
                )
            );
        }
    }

    #[test]
    fn test_with_ref_on_boards_and_in_instances() {
        let mut c = CircuitBuilder::new();
        c.instantiate_board(Named("x", Pair));
        c.instantiate_board(Named("y", Pair));
        let built = c.build(&());
        assert_eq!(
            references(&built),
            pairs(&[
                ("/x/a", "x/R1"),
                ("/x/b", "x/R7"),
                ("/y/a", "y/R1"),
                ("/y/b", "y/R7")
            ])
        );
        assert_eq!(
            references(built.boards()[1].circuit()),
            pairs(&[("/a", "R1"), ("/b", "R7")])
        );

        // On one board, the instances have the same reference.
        let mut c = CircuitBuilder::new();
        c.instantiate_subcircuit(Pair);
        c.instantiate_subcircuit(Pair);
        let errors = c.build(&()).to_netlist().unwrap_err().errors;
        let duplicate = CircuitErrorKind::DuplicateRef {
            ref_name: "R7".into(),
        };
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, duplicate);
        assert!(duplicate.to_string().contains("with_references"));
    }

    #[test]
    fn test_added_part_keeps_references() {
        let made = resistors(&["a", "b", "c"]).to_netlist().unwrap().snapshot();
        let new = resistors(&["new", "a", "b", "new2", "c"]).with_references(&made);
        assert_eq!(
            references(&new),
            pairs(&[
                ("/a", "R1"),
                ("/b", "R2"),
                ("/c", "R3"),
                ("/new", "R4"),
                ("/new2", "R5")
            ])
        );
        assert_eq!(warnings(&new), []);
        // The new snapshot gives the same references again.
        let snapshot = new.to_netlist().unwrap().snapshot();
        let again = resistors(&["new", "a", "b", "new2", "c"]).with_references(&snapshot);
        assert_eq!(references(&again), references(&new));
    }

    #[test]
    fn test_removed_part_is_reported_and_its_reference_not_used() {
        let new = resistors(&["a", "new"]).with_references([("/a", "R2"), ("/gone", "R1")]);
        assert_eq!(references(&new), pairs(&[("/a", "R2"), ("/new", "R3")]));
        let [warning] = &warnings(&new)[..] else {
            panic!()
        };
        assert_eq!(
            warning.to_string(),
            "references are given for instance paths without a part, which was removed or renamed: /gone (R1)"
        );
        // Without the part in the references, its number is free.
        let new = resistors(&["a", "new"]).with_references([("/a", "R2")]);
        assert_eq!(references(&new), pairs(&[("/new", "R1"), ("/a", "R2")]));
        assert_eq!(warnings(&new), []);
    }

    #[test]
    fn test_references_not_kept() {
        let mut c = CircuitBuilder::new();
        c.instantiate_part(Named("a", Resistor("1k")));
        c.instantiate_part(Named("b", Resistor("1k")));
        c.instantiate_part(Named("c", Resistor("1k").with_ref("R3")));
        c.instantiate_part(Named("d", Resistor("1k").with_ref("R5")));
        c.instantiate_part(Named("e", Resistor("1k").with_ref("R6")));
        let built =
            c.build(&())
                .with_references([("/a", "C1"), ("/b", "R3"), ("/c", "R3"), ("/d", "R4")]);
        assert_eq!(
            references(&built),
            pairs(&[
                ("/a", "R1"),
                ("/b", "R2"),
                ("/c", "R3"),
                ("/d", "R5"),
                ("/e", "R6")
            ])
        );
        let texts: Vec<_> = warnings(&built).iter().map(|w| w.to_string()).collect();
        assert_eq!(
            texts,
            [
                "part /a gets the reference R1 instead of C1: it is not \"R\" followed by a number",
                "part /b gets the reference R2 instead of R3: another part has it",
                "part /d gets the reference R5 instead of R4: `with_ref` gives it another one",
            ]
        );
    }

    #[test]
    fn test_automatic_names_are_reported() {
        let circuit = |stages: usize, resistors: usize| {
            let mut c = CircuitBuilder::new();
            for _ in 0..stages {
                c.instantiate_subcircuit(RcStage);
            }
            for _ in 0..resistors {
                c.instantiate_part(Resistor("1k"));
            }
            c.build(&())
        };
        let made = circuit(2, 1).to_netlist().unwrap().snapshot();
        assert_eq!(warnings(&circuit(2, 1).with_references(&made)), []);
        let changed = |names: &str, before, now| CircuitWarningKind::AutomaticNamesChanged {
            names: names.into(),
            before,
            now,
        };
        assert_eq!(
            warnings(&circuit(3, 2).with_references(&made)),
            [changed("/R#", 1, 2), changed("/RcStage#", 2, 3)]
        );
        // Without any left, only the paths are missing.
        let warnings = warnings(&circuit(2, 0).with_references(&made));
        assert!(
            matches!(&warnings[..], [CircuitWarningKind::ReferencesWithoutPart { references }]
                if *references == pairs(&[("/R#1", "R1")])),
            "{warnings:?}"
        );
    }

    #[test]
    fn test_references_of_boards() {
        let mut c = CircuitBuilder::new();
        c.instantiate_part(Named("m", Resistor("1k")));
        c.instantiate_board(Named("x", Pair));
        c.instantiate_board(Named("y", Pair));
        // From the snapshot of the whole circuit, with the name of the board, or without it.
        let table = References::from([("/x/a", "x/R4"), ("/m", "R3")])
            .with("/m", "R2")
            .with_board("y", [("/a", "R5"), ("/gone", "R1")]);
        assert_eq!(table.get("/y/a"), Some("R5"));
        let built = c.build(&()).with_references(&table);
        assert_eq!(
            references(&built),
            pairs(&[
                ("/m", "R2"),
                ("/x/a", "x/R4"),
                ("/x/b", "x/R7"),
                ("/y/a", "y/R5"),
                ("/y/b", "y/R7")
            ])
        );
        let [x, y] = built.boards() else { panic!() };
        assert_eq!(
            references(x.circuit()),
            pairs(&[("/a", "R4"), ("/b", "R7")])
        );
        assert_eq!(
            references(y.circuit()),
            pairs(&[("/a", "R5"), ("/b", "R7")])
        );
        // The missing part is reported in the whole circuit and on its board only.
        let missing = |path: &str| CircuitWarningKind::ReferencesWithoutPart {
            references: pairs(&[(path, "R1")]),
        };
        assert_eq!(warnings(&built), [missing("/y/gone")]);
        assert_eq!(warnings(x.circuit()), []);
        assert_eq!(warnings(y.circuit()), [missing("/gone")]);

        // The snapshot of the whole circuit gives the same.
        let snapshot = built.to_netlist().unwrap().snapshot();
        let again = c.build(&()).with_references(&snapshot);
        assert_eq!(references(&again), references(&built));
    }

    /// New parts on a board skip the references of its removed parts, in the whole circuit as on
    /// the board alone.
    #[test]
    fn test_reserved_references_of_boards() {
        let mut c = CircuitBuilder::new();
        c.instantiate_part(Named("m", Resistor("1k")));
        c.instantiate_board(Named("x", Pair));
        let built = (c.build(&())).with_references([("/x/gone", "x/R1")]);
        assert_eq!(
            references(&built),
            pairs(&[("/m", "R1"), ("/x/a", "x/R2"), ("/x/b", "x/R7")])
        );
        assert_eq!(
            references(built.boards()[0].circuit()),
            pairs(&[("/a", "R2"), ("/b", "R7")])
        );
    }
}
