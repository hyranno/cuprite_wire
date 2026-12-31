//! Checks that the footprints of a netlist exist and have the pads of its nodes.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

use cuprite_wire_kicad_lib::{footprint::Footprint, resolve::Resolver};

use crate::{file_name, netlist::Netlist, problems::Problems, read};

/// Where footprint libraries are looked up.
pub struct Libraries {
    /// The libraries of the directories given, by their nickname. They come before those of KiCad, as
    /// the `fp-lib-table` of a project does.
    given: BTreeMap<String, PathBuf>,
    /// The directory of the libraries of KiCad.
    kicad: PathBuf,
}

/// A message about several components, with their references.
type Grouped = Vec<(String, Vec<String>)>;

fn add(messages: &mut Grouped, message: String, reference: &str) {
    match messages.iter_mut().find(|(other, _)| *other == message) {
        Some((_, references)) => references.push(reference.into()),
        None => messages.push((message, vec![reference.into()])),
    }
}

fn lines(messages: Grouped) -> Vec<String> {
    (messages.into_iter())
        .map(|(message, references)| format!("{}: {message}", references.join(", ")))
        .collect()
}

impl Libraries {
    /// The libraries `*.pretty` in `directories`, and those of KiCad where the macros look them up with
    /// the environment variables `env`.
    pub fn new(
        directories: &[PathBuf],
        env: impl Fn(&str) -> Option<String> + 'static,
    ) -> Result<Self, String> {
        let mut given = BTreeMap::<String, PathBuf>::new();
        for directory in directories {
            let error = |e| format!("cannot read {}: {e}", directory.display());
            let mut paths = (std::fs::read_dir(directory).map_err(error)?)
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            paths.retain(|path| path.extension().is_some_and(|e| e == "pretty") && path.is_dir());
            if paths.is_empty() {
                return Err(format!(
                    "there are no footprint libraries in {} (<nickname>.pretty)",
                    directory.display()
                ));
            }
            for path in paths {
                let name = file_name(&path);
                let nickname = name.strip_suffix(".pretty").unwrap_or(&name).to_string();
                if let Some(other) = given.get(&nickname)
                    && !is_same(other, &path)
                {
                    return Err(format!(
                        "two footprint libraries are named {nickname}: {} and {}; KiCad uses only one library \
                         for a nickname, so put their footprints into one directory, or rename one",
                        other.display(),
                        path.display()
                    ));
                }
                given.insert(nickname, path);
            }
        }
        // The empty path is the current directory.
        let kicad = Resolver::new("", env).footprint_dir();
        Ok(Libraries { given, kicad })
    }

    /// The footprint `id` (`Library:Name`).
    fn load(&self, id: &str) -> Result<Footprint, NotLoaded> {
        let (library, name) = (id.split_once(':'))
            .ok_or_else(|| NotLoaded::Other(format!("{id:?} is not a footprint, Library:Name")))?;
        let directory = match self.given.get(library) {
            Some(path) => path.clone(),
            None if !self.kicad.is_dir() => return Err(NotLoaded::NoKicad(library.into())),
            None => self.kicad.join(format!("{library}.pretty")),
        };
        if !directory.is_dir() {
            return Err(NotLoaded::Other(format!(
                "there is no footprint library {library} in {}, nor in a directory given with --footprints",
                self.kicad.display()
            )));
        }
        let path = directory.join(format!("{name}.kicad_mod"));
        if !path.is_file() {
            let hidden = self.given.contains_key(library)
                && (self.kicad.join(format!("{library}.pretty")))
                    .join(format!("{name}.kicad_mod"))
                    .is_file();
            let hint = if hidden {
                format!(
                    "; the library {library} of KiCad has it, but the one given with --footprints hides that \
                     library, also in KiCad, which uses only one library for a nickname: copy the footprint \
                     into {}, or give your library another name",
                    directory.display()
                )
            } else {
                String::new()
            };
            return Err(NotLoaded::Other(format!(
                "there is no footprint {id} ({}){hint}",
                path.display()
            )));
        }
        let text = read(&path).map_err(NotLoaded::Other)?;
        (Footprint::parse(&String::from_utf8_lossy(&text)))
            .map_err(|e| NotLoaded::Other(format!("cannot read {}: {e}", path.display())))
    }

    /// Checks the footprints of `netlist`.
    pub fn check(&self, netlist: &Netlist) -> Problems {
        let mut pads = HashMap::<&str, Vec<(&str, &str)>>::new();
        for node in &netlist.nodes {
            let pads = pads.entry(&node.reference).or_default();
            pads.push((&node.pad, &node.net));
        }
        let (mut errors, mut warnings) = (Grouped::new(), Grouped::new());
        let mut no_kicad = Vec::new();
        let mut footprints = HashMap::new();
        for component in &netlist.components {
            let (reference, id) = (&component.reference, component.footprint.as_str());
            let footprint = match footprints.entry(id).or_insert_with(|| self.load(id)) {
                Ok(footprint) => footprint,
                Err(NotLoaded::Other(message)) => {
                    add(&mut errors, message.clone(), reference);
                    continue;
                }
                Err(NotLoaded::NoKicad(library)) => {
                    if !no_kicad.contains(library) {
                        no_kicad.push(library.clone());
                    }
                    continue;
                }
            };
            let used = pads.remove(reference.as_str()).unwrap_or_default();
            let missing: Vec<String> = (used.iter())
                .filter(|(pad, _)| !footprint.has_pad(pad))
                .map(|(pad, net)| format!("{pad} (net {net})"))
                .collect();
            if !missing.is_empty() {
                let message = format!("the footprint {id} has no pad {}", missing.join(", "));
                add(&mut errors, message, reference);
            }
            let used: HashSet<&str> = used.iter().map(|(pad, _)| *pad).collect();
            let unused: Vec<&str> = (footprint.pad_numbers.iter().map(String::as_str))
                .filter(|pad| !used.contains(pad))
                .collect();
            if !unused.is_empty() {
                let unused = unused.join(", ");
                let message =
                    format!("no pin of the part is on pad {unused} of the footprint {id}");
                add(&mut warnings, message, reference);
            }
        }
        let mut errors = lines(errors);
        if !no_kicad.is_empty() {
            // One error, not one for each component.
            errors.push(format!(
                "the footprint libraries of KiCad are not in {}: set KICAD10_FOOTPRINT_DIR to their \
                 directory, or give the directory of these with --footprints: {}",
                self.kicad.display(),
                no_kicad.join(", ")
            ));
        }
        Problems {
            errors,
            warnings: lines(warnings),
        }
    }
}

/// Why a footprint is not there.
enum NotLoaded {
    /// The library is not one of those given, and those of KiCad are not found.
    NoKicad(String),
    Other(String),
}

fn is_same(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        netlist::{Component, Node},
        test_util::TempDir,
    };

    /// A netlist of the components (reference, footprint, pads), with each pad on the net `N<pad>`.
    fn netlist(components: &[(&str, &str, &[&str])]) -> Netlist {
        Netlist {
            components: (components.iter())
                .map(|(reference, footprint, _)| Component {
                    reference: reference.to_string(),
                    footprint: footprint.to_string(),
                    ..Component::default()
                })
                .collect(),
            net_classes: Vec::new(),
            nodes: (components.iter())
                .flat_map(|(reference, _, pads)| {
                    pads.iter().map(|pad| Node {
                        reference: reference.to_string(),
                        pad: pad.to_string(),
                        net: format!("N{pad}"),
                    })
                })
                .collect(),
        }
    }

    /// Libraries with `given` in a directory of the project and the directory of KiCad `kicad`.
    fn libraries(dir: &TempDir, given: &[&str], kicad: &str) -> Result<Libraries, String> {
        let given: Vec<PathBuf> = given.iter().map(|name| dir.path().join(name)).collect();
        let kicad = dir.path().join(kicad).to_str().unwrap().to_string();
        Libraries::new(&given, move |name| {
            (name == "KICAD10_FOOTPRINT_DIR").then(|| kicad.clone())
        })
    }

    fn with_libraries() -> TempDir {
        let dir = TempDir::new();
        let r = br#"(footprint "R" (pad "1" smd rect) (pad "2" smd rect))"#;
        let ic = br#"(footprint "IC" (pad "1" smd rect) (pad "2" smd rect) (pad "EP" smd rect) (pad "" smd rect))"#;
        dir.write("kicad/Std.pretty/R.kicad_mod", r);
        dir.write("kicad/Std.pretty/broken.kicad_mod", b"(symbol)");
        dir.write("libs/mine.pretty/IC.kicad_mod", ic);
        dir
    }

    #[test]
    fn test_ok() {
        let dir = with_libraries();
        let libraries = libraries(&dir, &["libs", "libs"], "kicad").unwrap();
        let netlist = netlist(&[
            ("R1", "Std:R", &["1", "2"]),
            ("U1", "mine:IC", &["1", "2", "EP"]),
        ]);
        assert_eq!(libraries.check(&netlist), Problems::default());
    }

    #[test]
    fn test_problems() {
        let dir = with_libraries();
        let libraries = libraries(&dir, &["libs"], "kicad").unwrap();
        let problems = libraries.check(&netlist(&[
            ("R1", "Std:R_0604", &["1", "2"]),
            ("R2", "Std:R", &["1", "3"]),
            ("R3", "Std:R_0604", &["1", "2"]),
            ("R4", "Sdt:R", &["1", "2"]),
            ("R5", "Std:broken", &["1", "2"]),
            ("R6", "R", &["1", "2"]),
            ("U1", "mine:IC", &["1", "2"]),
            ("U2", "mine:IC", &["1", "2"]),
        ]));
        let kicad = dir.path().join("kicad");
        let file = |name: &str| kicad.join("Std.pretty").join(name).display().to_string();
        let expected = [
            format!(
                "R1, R3: there is no footprint Std:R_0604 ({})",
                file("R_0604.kicad_mod")
            ),
            "R2: the footprint Std:R has no pad 3 (net N3)".into(),
            format!(
                "R4: there is no footprint library Sdt in {}, nor in a directory given with --footprints",
                kicad.display()
            ),
            format!(
                "R5: cannot read {}: not a KiCad footprint (footprint)",
                file("broken.kicad_mod")
            ),
            "R6: \"R\" is not a footprint, Library:Name".into(),
        ];
        assert_eq!(problems.errors, expected);
        let expected = [
            "R2: no pin of the part is on pad 2 of the footprint Std:R",
            "U1, U2: no pin of the part is on pad EP of the footprint mine:IC",
        ];
        assert_eq!(problems.warnings, expected);
    }

    #[test]
    fn test_no_kicad() {
        let dir = with_libraries();
        let libraries = libraries(&dir, &["libs"], "nowhere").unwrap();
        // Those of the project do not need KiCad.
        let mine = netlist(&[("U1", "mine:IC", &["1", "2", "EP"])]);
        assert_eq!(libraries.check(&mine), Problems::default());
        let problems = libraries.check(&netlist(&[
            ("C1", "Cap:C", &["1"]),
            ("R1", "Std:R", &["1"]),
            ("R2", "Std:R", &["1"]),
        ]));
        assert_eq!(problems.errors.len(), 1, "{problems:?}");
        let error = &problems.errors[0];
        assert!(error.contains("set KICAD10_FOOTPRINT_DIR"), "{error}");
        assert!(error.ends_with("--footprints: Cap, Std"), "{error}");
    }

    #[test]
    fn test_directories() {
        let dir = with_libraries();
        let error = |given: &[&str]| libraries(&dir, given, "kicad").err().unwrap();
        assert!(error(&["nowhere"]).starts_with("cannot read "));
        // The library itself instead of the directory it is in.
        let message = error(&["libs/mine.pretty"]);
        assert!(message.starts_with("there are no footprint libraries in "));
        dir.write("other/mine.pretty/IC.kicad_mod", b"");
        let message = error(&["libs", "other"]);
        assert!(message.starts_with("two footprint libraries are named mine: "));
        assert!(message.contains("put their footprints into one directory"));

        // A library of the project hides that of KiCad with the same name.
        dir.write(
            "std/Std.pretty/R.kicad_mod",
            br#"(footprint "R" (pad "1" smd rect))"#,
        );
        let libraries = libraries(&dir, &["std"], "kicad").unwrap();
        let r = netlist(&[("R1", "Std:R", &["1"])]);
        assert_eq!(libraries.check(&r), Problems::default());

        // Also the footprints it does not have itself, and the error tells why.
        dir.write("kicad/Std.pretty/C.kicad_mod", br#"(footprint "C")"#);
        let error = |id| {
            libraries
                .check(&netlist(&[("X1", id, &[])]))
                .errors
                .remove(0)
        };
        let hidden = error("Std:C");
        let library = dir.path().join("std").join("Std.pretty");
        let copy = format!("copy the footprint into {},", library.display());
        assert!(
            hidden.contains("the library Std of KiCad has it"),
            "{hidden}"
        );
        assert!(hidden.contains(&copy), "{hidden}");
        let nowhere = error("Std:L");
        assert!(nowhere.ends_with("L.kicad_mod)"), "{nowhere}");
    }
}
