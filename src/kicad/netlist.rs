//! KiCad S-expression netlist (`.net`, `version "E"`) export.
//!
//! See [KiCad Netlist Format](https://github.com/hyranno/cuprite_wire/blob/main/doc/dev/kicad_netlist_format.md) for the format.

use std::{collections::HashSet, fmt, io};

use uuid::Uuid;

use crate::{
    erc::ErcMark,
    error::{CircuitError, CircuitErrorKind, CircuitErrors},
    kicad::{KicadPartInfo, LibId, PartFlags, PinInfoProblem, part::non_empty},
    naming::unit_uuid,
    netlist::{Component, Net, Netlist},
    sexpr::SExpr,
};

/// A netlist checked and resolved for KiCad. Write it with [`KicadNetlist::write`] or `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KicadNetlist {
    source: Option<String>,
    pub(super) components: Vec<KicadComponent>,
    nets: Vec<KicadNet>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KicadComponent {
    pub(super) ref_name: String,
    pub(super) value: String,
    pub(super) footprint: LibId,
    pub(super) fields: Vec<(String, String)>,
    pub(super) lib_source: Option<LibId>,
    pub(super) flags: PartFlags,
    pub(super) datasheet: String,
    pub(super) description: String,
    pub(super) sheet_names: String,
    pub(super) sheet_tstamps: String,
    /// One for each unit. The first is the component's UUID, which pcbnew takes as the
    /// footprint's path.
    pub(super) uuids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KicadNet {
    code: usize,
    name: String,
    /// Those other than `Default`.
    classes: Vec<String>,
    nodes: Vec<KicadNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct KicadNode {
    ref_name: String,
    pad: String,
    pin_function: Option<String>,
    pin_type: &'static str,
    /// Whether the pin type gets the suffix `+no_connect`.
    no_connect: bool,
}

impl Netlist {
    /// Resolves the KiCad information of every component and checks it.
    ///
    /// # Errors
    /// The problems found in the KiCad information (a part without KiCad information or without
    /// a footprint, a pin without KiCad pin information, pins sharing a pad, a NUL character in a
    /// text, ...). All errors are collected, each with
    /// the trace of the component.
    ///
    /// A circuit with boards ([`CircuitBuilder::instantiate_board`]) gives only
    /// [`CircuitErrorKind::KicadNetlistOfBoards`]: a KiCad netlist is that of one board, so convert
    /// the circuit of each ([`BuiltCircuit::boards`]).
    ///
    /// [`CircuitBuilder::instantiate_board`]: crate::circuit::CircuitBuilder::instantiate_board
    /// [`BuiltCircuit::boards`]: crate::circuit::BuiltCircuit::boards
    pub fn to_kicad(&self) -> Result<KicadNetlist, CircuitErrors> {
        if let Some(error) = self.boards_error() {
            return Err(CircuitErrors {
                errors: vec![error],
                warnings: self.warnings.clone(),
            });
        }
        let mut errors = Vec::new();
        let infos: Vec<Option<&KicadPartInfo>> = self
            .components
            .iter()
            .map(|component| check_component(component, &mut errors))
            .collect();

        let components = self
            .components
            .iter()
            .zip(&infos)
            .filter_map(|(component, info)| kicad_component(component, (*info)?))
            .collect();
        let duplicate_pins: Vec<HashSet<&str>> = self
            .components
            .iter()
            .zip(&infos)
            .map(|(component, info)| {
                info.map(|info| duplicate_pins(component, info))
                    .unwrap_or_default()
            })
            .collect();
        // The nets of pins that are not placed are left out, as KiCad has no such pins.
        let nets = self
            .nets
            .iter()
            .filter(|net| {
                net.nodes
                    .iter()
                    .any(|node| self.components[node.component].is_pin_placed(&node.pin_id))
            })
            .enumerate()
            .map(|(i, net)| self.kicad_net(i + 1, net, &infos, &duplicate_pins))
            .collect();

        CircuitErrors::into_result(
            errors,
            &self.warnings,
            KicadNetlist {
                source: None,
                components,
                nets,
            },
        )
    }

    /// The error for a netlist with boards, which cannot be that of one.
    fn boards_error(&self) -> Option<CircuitError> {
        let ((_, trace), others) = self.boards.split_first()?;
        let error = CircuitError::new(
            CircuitErrorKind::KicadNetlistOfBoards {
                boards: self.boards.iter().map(|(name, _)| name.clone()).collect(),
            },
            trace.clone(),
        );
        Some(others.iter().fold(error, |error, (name, trace)| {
            error.with_note(format!("the board {name:?} is here"), trace.clone())
        }))
    }

    /// The net `net` with the code `code`, with the placed pins of the components that have KiCad
    /// information `infos`, but not the pins `duplicate_pins`.
    fn kicad_net(
        &self,
        code: usize,
        net: &Net,
        infos: &[Option<&KicadPartInfo>],
        duplicate_pins: &[HashSet<&str>],
    ) -> KicadNet {
        let mut nodes: Vec<KicadNode> = net
            .nodes
            .iter()
            .filter(|node| !duplicate_pins[node.component].contains(node.pin_id.as_str()))
            .filter(|node| self.components[node.component].is_pin_placed(&node.pin_id))
            .filter_map(|node| {
                let pin = infos[node.component].as_ref()?.pins.get(&node.pin_id)?;
                Some(KicadNode {
                    ref_name: self.components[node.component].ref_name.clone(),
                    pad: pin.pad.clone(),
                    pin_function: pin.name.clone().filter(|name| !name.is_empty()),
                    pin_type: pin.pin_type.as_str(),
                    no_connect: false,
                })
            })
            .collect();
        // KiCad sorts nodes by reference and pad number, both in string order.
        nodes.sort();
        // Duplicate pins are left out above, other pins sharing a pad are rejected
        // (`DuplicatePad`), and references are unique (`DuplicateRef`).
        debug_assert!(
            nodes
                .windows(2)
                .all(|pair| (&pair[0].ref_name, &pair[0].pad) != (&pair[1].ref_name, &pair[1].pad)),
            "a pad is listed twice in net {:?}",
            net.name
        );
        // KiCad marks a pin alone on a net with a no-connect flag (not one of several).
        if let [node] = nodes.as_mut_slice() {
            node.no_connect = net.marks.iter().any(|mark| mark.mark == ErcMark::NoConnect);
        }
        KicadNet {
            code,
            name: net.name.clone(),
            classes: net.net_classes.clone(),
            nodes,
        }
    }
}

/// The component written into the netlist, `None` without a footprint.
fn kicad_component(component: &Component, info: &KicadPartInfo) -> Option<KicadComponent> {
    let text = |text: &Option<String>| non_empty(text).unwrap_or_default().to_string();
    Some(KicadComponent {
        ref_name: component.ref_name.clone(),
        value: component.part.value(),
        footprint: info.footprint.clone()?,
        fields: info.fields.clone(),
        lib_source: info.lib_source.clone(),
        datasheet: text(&info.datasheet),
        description: text(&info.description),
        flags: info.flags,
        sheet_names: component.path.to_string(),
        sheet_tstamps: component.path.tstamps(),
        uuids: (1..=info.unit_count())
            .filter(|unit| !component.unplaced_units().contains(unit))
            .map(|unit| unit_uuid(component.uuid, unit))
            .collect(),
    })
}

/// The placed pins on a pad of an earlier placed pin of the component (duplicate pins, connected
/// inside the part). They are left out: KiCad writes one node per pad, with the first pin's name
/// and type.
fn duplicate_pins<'a>(component: &'a Component, info: &KicadPartInfo) -> HashSet<&'a str> {
    let mut pads = HashSet::new();
    component
        .pins
        .ids()
        .iter()
        .filter(|id| component.is_pin_placed(id))
        .filter(|id| !pads.insert(&info.pins[*id].pad))
        .map(String::as_str)
        .collect()
}

/// The fields pcbnew drops from the `fields` of a component, comparing the names exactly: it takes
/// them from `ref`, `value` and `footprint`.
const RESERVED_FIELDS: [&str; 3] = ["Reference", "Value", "Footprint"];

/// Returns the KiCad information of a component if it can be exported.
fn check_component<'a>(
    component: &'a Component,
    errors: &mut Vec<CircuitError>,
) -> Option<&'a KicadPartInfo> {
    let ref_name = || component.ref_name.clone();
    let check = |info: &&KicadPartInfo| {
        let footprint = info
            .footprint
            .is_none()
            .then(|| CircuitErrorKind::FootprintMissing {
                ref_name: ref_name(),
            });
        let pins = component
            .pin_problems
            .iter()
            .cloned()
            .map(|problem| match problem {
                PinInfoProblem::Missing { pin_id } => CircuitErrorKind::PinInfoMissing {
                    ref_name: ref_name(),
                    pin_id,
                },
                PinInfoProblem::Unknown { pin_id } => CircuitErrorKind::UnknownPinId {
                    ref_name: ref_name(),
                    pin_id,
                },
                PinInfoProblem::DuplicatePad { pad } => CircuitErrorKind::DuplicatePad {
                    ref_name: ref_name(),
                    pad,
                },
                PinInfoProblem::UnknownUnit { pin_id, unit } => CircuitErrorKind::UnknownPinUnit {
                    ref_name: ref_name(),
                    pin_id,
                    unit,
                },
            });
        let value = component.part.value();
        let texts = [&value]
            .into_iter()
            .chain(info.fields.iter().flat_map(|(name, value)| [name, value]))
            .chain(info.datasheet.iter().chain(&info.description))
            .chain(&info.units)
            .chain(
                info.pins
                    .values()
                    .flat_map(|pin| std::iter::once(&pin.pad).chain(&pin.name)),
            );
        let nul = texts
            .filter(|text| text.contains('\0'))
            .map(|text| CircuitErrorKind::KicadNulCharacter {
                ref_name: ref_name(),
                text: text.clone(),
            })
            .collect::<Vec<_>>();
        let reserved = (info.fields.iter())
            .filter(|(name, _)| RESERVED_FIELDS.contains(&name.as_str()))
            .map(|(name, _)| CircuitErrorKind::ReservedFieldName {
                ref_name: ref_name(),
                name: name.clone(),
            });
        (footprint.into_iter())
            .chain(pins)
            .chain(reserved)
            .chain(nul)
            .collect()
    };
    component.checked_info(
        component.kicad.as_ref(),
        |ref_name| CircuitErrorKind::KicadUnsupported { ref_name },
        check,
        errors,
    )
}

impl KicadNetlist {
    /// Sets the `source` written in the `design` section (e.g. the name of the circuit description).
    ///
    /// # Panics
    /// If `source` contains a NUL character, where KiCad would end it.
    #[track_caller]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        let source = source.into();
        assert!(
            !source.contains('\0'),
            "the source of a netlist must not contain a NUL character: {source:?}"
        );
        self.source = Some(source);
        self
    }

    pub(crate) fn to_sexpr(&self) -> SExpr {
        let mut design = Vec::new();
        if let Some(source) = &self.source {
            design.push(SExpr::kv("source", source));
        }
        design.push(SExpr::kv(
            "tool",
            format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
        ));
        SExpr::node(
            "export",
            [
                SExpr::kv("version", "E"),
                SExpr::node("design", design),
                SExpr::node(
                    "components",
                    self.components.iter().map(KicadComponent::to_sexpr),
                ),
                SExpr::node("nets", self.nets.iter().map(KicadNet::to_sexpr)),
            ],
        )
    }

    /// Writes the netlist to `writer` as a `.net` file, followed by a newline.
    ///
    /// # Errors
    /// The error of `writer`.
    pub fn write(&self, writer: &mut impl io::Write) -> io::Result<()> {
        writeln!(writer, "{self}")
    }
}

impl fmt::Display for KicadNetlist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_sexpr())
    }
}

impl KicadComponent {
    fn to_sexpr(&self) -> SExpr {
        let value = if self.value.is_empty() {
            "~"
        } else {
            &self.value
        };
        let mut items = vec![
            SExpr::kv("ref", &self.ref_name),
            SExpr::kv("value", value),
            SExpr::kv("footprint", self.footprint.to_string()),
        ];
        // Eeschema omits them when empty.
        for (name, text) in [
            ("datasheet", &self.datasheet),
            ("description", &self.description),
        ] {
            if !text.is_empty() {
                items.push(SExpr::kv(name, text));
            }
        }
        if !self.fields.is_empty() {
            items.push(SExpr::node(
                "fields",
                self.fields.iter().map(|(name, value)| {
                    let mut field = vec![SExpr::kv("name", name)];
                    if !value.is_empty() {
                        field.push(SExpr::string(value));
                    }
                    SExpr::node("field", field)
                }),
            ));
        }
        if let Some(lib_source) = &self.lib_source {
            items.push(SExpr::node(
                "libsource",
                [
                    SExpr::kv("lib", lib_source.library()),
                    SExpr::kv("part", lib_source.name()),
                ],
            ));
        }
        let flags = [
            (self.flags.exclude_from_board, "exclude_from_board"),
            (self.flags.exclude_from_bom, "exclude_from_bom"),
            (self.flags.dnp, "dnp"),
        ];
        for (_, name) in flags.iter().filter(|(set, _)| *set) {
            items.push(SExpr::node("property", [SExpr::kv("name", *name)]));
        }
        items.push(SExpr::node(
            "sheetpath",
            [
                SExpr::kv("names", &self.sheet_names),
                SExpr::kv("tstamps", &self.sheet_tstamps),
            ],
        ));
        items.push(SExpr::node(
            "tstamps",
            self.uuids
                .iter()
                .map(|uuid| SExpr::string(uuid.to_string())),
        ));
        SExpr::node("comp", items)
    }
}

impl KicadNet {
    fn to_sexpr(&self) -> SExpr {
        // KiCad writes several in the order of their priority, which only the project has, then of their names.
        let class = match self.classes.as_slice() {
            [] => "Default".to_string(),
            classes => classes.join(","),
        };
        let mut items = vec![
            SExpr::kv("code", self.code.to_string()),
            SExpr::kv("name", &self.name),
            SExpr::kv("class", class),
        ];
        items.extend(self.nodes.iter().map(|node| {
            let mut node_items = vec![
                SExpr::kv("ref", &node.ref_name),
                SExpr::kv("pin", &node.pad),
            ];
            if let Some(pin_function) = &node.pin_function {
                node_items.push(SExpr::kv("pinfunction", pin_function));
            }
            let pin_type = if node.no_connect {
                format!("{}+no_connect", node.pin_type)
            } else {
                node.pin_type.to_string()
            };
            node_items.push(SExpr::kv("pintype", pin_type));
            SExpr::node("node", node_items)
        }));
        SExpr::node("net", items)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::circuit::Node;

    use super::*;
    use crate::{
        circuit::{CircuitBuilder, Named},
        kicad::KicadPinInfo,
        naming::NetLabel,
        parts::PinType,
        spice::IndependentSource,
        subcircuit::SubcircuitGenerator,
        test_parts::{
            self, Capacitor, CustomPart, MultiGndIc, OpAmp, RcStage, Resistor, rc_filter,
        },
    };

    fn check_golden(name: &str, netlist: &KicadNetlist) {
        let mut actual = Vec::new();
        netlist.write(&mut actual).unwrap();
        test_parts::check_golden(name, &String::from_utf8(actual).unwrap());
    }

    fn export(circuit: &CircuitBuilder) -> KicadNetlist {
        circuit.build(&()).to_netlist().unwrap().to_kicad().unwrap()
    }

    #[test]
    fn test_golden_rc_filter() {
        let netlist = export(&rc_filter()).with_source("rc_filter");
        check_golden("rc_filter.net", &netlist);
    }

    /// pcbnew detects a KiCad netlist by a line matching `[ ]*\(export[ ]+`
    /// and reports "Cannot open netlist file" otherwise.
    #[test]
    fn test_first_line_is_recognized_by_pcbnew() {
        let text = export(&rc_filter()).to_string();
        assert!(
            text.lines()
                .next()
                .unwrap()
                .starts_with("(export (version \"E\")")
        );
    }

    /// As Eeschema: `datasheet` and `description` after `footprint`, omitted when empty or `~`.
    #[test]
    fn test_datasheet_and_description() {
        let mut circuit = CircuitBuilder::new();
        let mut part = CustomPart::valid();
        let info = part.kicad.as_mut().unwrap();
        info.datasheet = Some("https://example.com/x.pdf".into());
        info.description = Some("A part".into());
        circuit.instantiate_part(part);
        let mut tilde = CustomPart::valid();
        tilde.kicad.as_mut().unwrap().datasheet = Some("~".into());
        circuit.instantiate_part(tilde);
        let text = export(&circuit).to_string();
        assert!(text.contains(
            "(footprint \"Custom:Footprint\")\n      \
             (datasheet \"https://example.com/x.pdf\")\n      \
             (description \"A part\")\n"
        ));
        assert_eq!(text.matches("(datasheet").count(), 1);
    }

    /// A net has the classes given on any of its nodes, also those inside subcircuits.
    #[test]
    fn test_net_classes() {
        #[derive(Debug, Clone)]
        struct Inner;
        impl SubcircuitGenerator for Inner {
            type Options = ();
            type Interface = [Node; 2];
            type ProbePoints = ();

            fn construct_subcircuit(&self, _: &(), c: &mut CircuitBuilder, interface: [Node; 2]) {
                let r = c.instantiate_part(Resistor("1k"));
                c.net_class(r["1"], "H_PWR");
                c.connect(r["1"], interface[0]);
                c.connect(r["2"], interface[1]);
            }
        }
        let mut circuit = CircuitBuilder::new();
        let inner = circuit.instantiate_subcircuit(Inner);
        let load = circuit.instantiate_part(Resistor("1k"));
        circuit.connect(load["1"], inner[0]);
        circuit.label(inner[0], NetLabel::global("VBUS"));
        circuit.label(load["2"], NetLabel::global("GND"));
        for class in ["USB", "H_PWR", "24V"] {
            circuit.net_class(load["1"], class);
        }
        let text = export(&circuit).to_string();
        assert!(text.contains("(name \"VBUS\")\n      (class \"24V,H_PWR,USB\")"));
        assert!(text.contains("(name \"GND\")\n      (class \"Default\")"));
        assert_eq!(text.matches("(class \"Default\")").count(), 2);
    }

    #[test]
    fn test_golden_hierarchy() {
        let mut circuit = CircuitBuilder::new();
        let first = circuit.instantiate_subcircuit(Named("stage1", RcStage));
        let second = circuit.instantiate_subcircuit(RcStage);
        circuit.connect(first[1], second[0]);
        circuit.label(first[0], NetLabel::local("IN"));
        let test_point = circuit.instantiate_part(Named(
            "test_point",
            CustomPart {
                pin_ids: vec!["1"],
                kicad: Some(KicadPartInfo {
                    footprint: Some("TestPoint:TestPoint_Pad_D1.0mm".parse().unwrap()),
                    pins: BTreeMap::from([(
                        "1".into(),
                        KicadPinInfo::new("1", Some("1"), PinType::Passive),
                    )]),
                    fields: vec![
                        ("Note".into(), "probe \"here\"".into()),
                        ("Empty".into(), String::new()),
                    ],
                    flags: PartFlags {
                        dnp: true,
                        exclude_from_bom: true,
                        exclude_from_board: false,
                    },
                    ..Default::default()
                }),
                ..CustomPart::valid()
            },
        ));
        circuit.connect(test_point["1"], second[1]);

        let netlist = export(&circuit);
        check_golden("hierarchy.net", &netlist);
        // The output is deterministic.
        assert_eq!(netlist.to_string(), export(&circuit).to_string());
    }

    /// Node 0: input, node 1: output (labeled "X" inside).
    #[derive(Debug, Clone)]
    struct Inner;
    impl SubcircuitGenerator for Inner {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();

        fn construct_subcircuit(
            &self,
            _options: &(),
            circuit: &mut CircuitBuilder<()>,
            interface: Self::Interface,
        ) {
            let [input, output] = interface;
            let r_a = circuit.instantiate_part(Named("a", Resistor("1k")));
            let r_b = circuit.instantiate_part(Resistor("2k"));
            let c = circuit.instantiate_part(Capacitor("1n"));
            circuit.connect(input, r_a["1"]);
            circuit.connect(r_a["2"], r_b["1"]);
            circuit.connect(r_a["2"], c["1"]);
            circuit.label(c["2"], NetLabel::global("VCC"));
            circuit.connect(r_b["2"], output);
            circuit.label(output, NetLabel::local("X"));
        }
    }

    /// Node 0: input, node 1: output. Contains an `Inner`.
    #[derive(Debug, Clone)]
    struct Outer;
    impl SubcircuitGenerator for Outer {
        type Options = ();
        type Interface = [Node; 2];
        type ProbePoints = ();

        fn construct_subcircuit(
            &self,
            _options: &(),
            circuit: &mut CircuitBuilder<()>,
            interface: Self::Interface,
        ) {
            let [input, output] = interface;
            let inner = circuit.instantiate_subcircuit(Named("inner", Inner));
            let r_o = circuit.instantiate_part(Named("o", Resistor("3k")));
            circuit.connect(input, inner[0]);
            circuit.connect(inner[1], r_o["1"]);
            circuit.connect(r_o["2"], output);
        }
    }

    /// Nested subcircuits: nets inside a subcircuit, labels reaching up, and a net between
    /// subcircuits without a name.
    #[test]
    fn test_golden_nested_hierarchy() {
        let mut circuit = CircuitBuilder::new();
        let first = circuit.instantiate_subcircuit(Named("outer", Outer));
        let second = circuit.instantiate_subcircuit(Outer);
        let r_root = circuit.instantiate_part(Named("root", Resistor("10k")));
        circuit.label(r_root["1"], NetLabel::local("IN"));
        circuit.connect(r_root["1"], first[0]);
        circuit.connect(first[1], second[0]);
        circuit.label(r_root["2"], NetLabel::global("VCC"));
        check_golden("nested_hierarchy.net", &export(&circuit));
    }

    #[test]
    fn test_golden_multi_pin_ic() {
        let mut circuit = CircuitBuilder::new();
        let u_amp = circuit.instantiate_part(Named("amp", OpAmp));
        let u_ic = circuit.instantiate_part(Named("ic", MultiGndIc));
        let r_feedback = circuit.instantiate_part(Named("feedback", Resistor("100k")));
        circuit.connect(u_amp["out"], r_feedback["1"]);
        circuit.connect(r_feedback["2"], u_amp["in_n"]);
        circuit.connect(u_amp["out"], u_ic["io"]);
        circuit.label(u_amp["vss"], NetLabel::global("GND"));
        circuit.label(u_ic["gnd_b"], NetLabel::global("GND"));
        circuit.label(u_amp["vdd"], NetLabel::global("+3V3"));
        circuit.label(u_ic["vcc"], NetLabel::global("+3V3"));
        // A single pin with a no-connect flag gets the pin type suffix `+no_connect`.
        circuit.no_connect(u_amp["in_p"]);

        check_golden("multi_pin_ic.net", &export(&circuit));
    }

    /// Net names in mixed case, digits and symbols, to compare the order with KiCad's
    /// (`tools/compare_kicad_cli_netlist.py`).
    #[test]
    fn test_golden_net_order() {
        let mut circuit = CircuitBuilder::new();
        let labels = [
            NetLabel::local("ZZZ"),
            NetLabel::local("first"),
            NetLabel::local("a10"),
            NetLabel::local("a9"),
            NetLabel::local("b"),
            NetLabel::local("B"),
            NetLabel::local("_x"),
            NetLabel::local("Z9"),
            NetLabel::local("z10"),
            NetLabel::global("vcc"),
            NetLabel::global("GND"),
            NetLabel::global("+3V3"),
        ];
        for label in labels {
            let r = circuit.instantiate_part(Resistor("1k"));
            circuit.label(r["1"], label);
        }
        check_golden("net_order.net", &export(&circuit));
    }

    /// Versions of one circuit, for checking how pcbnew links footprints when the circuit changes
    /// (`tools/check_netlist_import.py --relink`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Revision {
        Before,
        /// A part with an explicit name is added before the others: references are renumbered.
        NamedAdded,
        /// A part with an automatic name is added before another one: the automatic names shift.
        AutoInserted,
    }

    fn revised_circuit(revision: Revision) -> CircuitBuilder {
        let mut circuit = CircuitBuilder::new();
        let input = circuit.add_node();
        circuit.label(input, NetLabel::local("IN"));
        if revision == Revision::NamedAdded {
            let r_in = circuit.instantiate_part(Named("r_in", Resistor("1k")));
            circuit.connect(input, r_in["1"]);
            let input = circuit.add_node();
            circuit.connect(r_in["2"], input);
        }
        let r = circuit.instantiate_part(Named("r", Resistor("10k")));
        let gnd = circuit.add_node();
        circuit.label(gnd, NetLabel::global("GND"));
        if revision == Revision::AutoInserted {
            let r_new = circuit.instantiate_part(Resistor("47k"));
            circuit.connect(r_new["1"], r["2"]);
            circuit.connect(r_new["2"], gnd);
        }
        let r_load = circuit.instantiate_part(Resistor("22k"));
        let c = circuit.instantiate_part(Named("c", Capacitor("100n")));
        circuit.connect(input, r["1"]);
        circuit.connect(r["2"], c["1"]);
        circuit.connect(c["1"], r_load["1"]);
        circuit.label(c["1"], NetLabel::local("OUT"));
        circuit.connect(c["2"], gnd);
        circuit.connect(r_load["2"], gnd);
        circuit
    }

    #[test]
    fn test_golden_revisions() {
        let before = export(&revised_circuit(Revision::Before));
        let named_added = export(&revised_circuit(Revision::NamedAdded));
        let auto_inserted = export(&revised_circuit(Revision::AutoInserted));
        check_golden("revision_before.net", &before);
        check_golden("revision_named_added.net", &named_added);
        check_golden("revision_auto_inserted.net", &auto_inserted);

        let by_uuid = |netlist: &KicadNetlist| -> BTreeMap<Uuid, (String, String)> {
            netlist
                .components
                .iter()
                .map(|c| (c.uuids[0], (c.ref_name.clone(), c.value.clone())))
                .collect()
        };
        let before = by_uuid(&before);
        let named_added = by_uuid(&named_added);
        let auto_inserted = by_uuid(&auto_inserted);
        let pairs = |map: &BTreeMap<Uuid, (String, String)>| -> Vec<(String, String)> {
            before
                .keys()
                .map(|uuid| map.get(uuid).cloned().unwrap_or_default())
                .collect()
        };
        // Before: R1 = r (10k), R2 = R#1 (22k), C1 = c.
        let v = |r: &str, value: &str| (r.to_string(), value.to_string());
        let mut expected = vec![v("C1", "100n"), v("R1", "10k"), v("R2", "22k")];
        let mut actual: Vec<_> = before.values().cloned().collect();
        actual.sort();
        assert_eq!(actual, expected);
        // Every part keeps its UUID, though R1 and R2 are renumbered to R2 and R3.
        let mut actual = pairs(&named_added);
        actual.sort();
        expected = vec![v("C1", "100n"), v("R2", "10k"), v("R3", "22k")];
        assert_eq!(actual, expected);
        // The new part takes the automatic name R#1, and with it the UUID of the 22k resistor.
        let mut actual = pairs(&auto_inserted);
        actual.sort();
        expected = vec![v("C1", "100n"), v("R1", "10k"), v("R2", "47k")];
        assert_eq!(actual, expected);
    }

    /// Instantiates a part and records the line of the caller.
    #[track_caller]
    fn add(
        circuit: &mut CircuitBuilder,
        part: impl crate::parts::Part + 'static,
        lines: &mut Vec<u32>,
    ) {
        lines.push(std::panic::Location::caller().line());
        circuit.instantiate_part(part);
    }

    #[test]
    fn test_unplaced_units_are_left_out() {
        // As in KiCad 10: the pins of an unplaced unit are on no net, and `tstamps` has the
        // placed units only.
        let mut c = CircuitBuilder::new();
        let u = c.shared_part(test_parts::dual_comparator());
        let b = c.place_unit(&u, 2);
        let r = c.instantiate_part(Resistor("1k"));
        c.connect(b["out"], r["1"]);
        let netlist = c.build(&()).to_netlist().unwrap();
        let [r1, u1] = [0, 1].map(|i| &netlist.components[i]);
        assert_eq!((r1.ref_name.as_str(), u1.ref_name.as_str()), ("R1", "U1"));
        let kicad = netlist.to_kicad().unwrap();
        assert_eq!(kicad.components[1].uuids, [unit_uuid(u1.uuid, 2)]);
        let nets: Vec<(usize, &str, Vec<&str>)> = kicad
            .nets
            .iter()
            .map(|net| {
                let pads = net.nodes.iter().map(|node| node.pad.as_str()).collect();
                (net.code, net.name.as_str(), pads)
            })
            .collect();
        assert_eq!(
            nets,
            [
                (1, "Net-(R1-Pad1)", vec!["1", "7"]),
                (2, "unconnected-(R1-Pad2)", vec!["2"]),
                (3, "unconnected-(U1-Pad4)", vec!["4"]),
                (4, "unconnected-(U1-Pad5)", vec!["5"]),
                (5, "unconnected-(U1-Pad6)", vec!["6"]),
                (6, "unconnected-(U1-Pad8)", vec!["8"]),
            ]
        );
    }

    /// A pad that a pin of a unit that is not placed shares with one of a placed unit is written with
    /// the placed pin, and the net is named after that one.
    #[test]
    fn test_duplicate_pin_of_unplaced_unit() {
        // Each net as `<name>: <pad> <pin name>`.
        let nets = |units: &[u32]| -> Vec<String> {
            let mut c = CircuitBuilder::new();
            let d = c.shared_part(test_parts::series_diodes());
            for &unit in units {
                c.place_unit(&d, unit);
            }
            (export(&c).nets.iter())
                .map(|net| {
                    let nodes: Vec<_> = (net.nodes.iter())
                        .map(|node| format!("{} {}", node.pad, node.pin_function.as_ref().unwrap()))
                        .collect();
                    format!("{}: {}", net.name, nodes.join(", "))
                })
                .collect()
        };
        assert_eq!(
            nets(&[2]),
            [
                "unconnected-(D1B-A-Pad6): 6 A",
                "unconnected-(D1B-K-Pad2): 2 K",
                "unconnected-(D1B-SUB-Pad3): 3 SUB",
            ]
        );
        assert_eq!(
            nets(&[1]),
            [
                "unconnected-(D1A-A-Pad1): 1 A",
                "unconnected-(D1A-K-Pad6): 6 K",
                "unconnected-(D1A-SUB-Pad3): 3 SUB",
            ]
        );
        // With both, the first of the duplicate pins is written.
        assert!(nets(&[1, 2]).contains(&"Net-(D1A-K): 6 K".to_string()));
    }

    /// pcbnew ignores fields named like the reference, value and footprint of the component.
    #[test]
    fn test_reserved_field_names() {
        use crate::parts::PartExt;
        let mut c = CircuitBuilder::new();
        c.instantiate_part(
            Resistor("1k")
                .with_field("Value", "2k")
                .with_field("Footprint", "A:B")
                .with_field("Reference", "R7"),
        );
        // pcbnew compares the names exactly: these are fields like any other.
        c.instantiate_part(
            Resistor("1k")
                .with_field("value", "2k")
                .with_field("Datasheet", "x")
                .with_field("Value 2", "y")
                .with_value("2k"),
        );
        let errors = c.build(&()).to_netlist().unwrap().to_kicad().unwrap_err();
        let kinds: Vec<_> = errors.errors.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(
            kinds,
            ["Value", "Footprint", "Reference"].map(|name| {
                CircuitErrorKind::ReservedFieldName {
                    ref_name: "R1".into(),
                    name: name.into(),
                }
            })
        );
        for (name, instead) in [
            ("Value", "set the value with `with_value`"),
            ("Footprint", "set the footprint with `with_footprint`"),
            ("Reference", "set the reference with `with_ref`"),
        ] {
            let expected = format!("R1: pcbnew ignores a field named {name:?}: {instead}");
            assert!(errors.to_string().contains(&expected), "{errors}");
        }
    }

    #[test]
    fn test_kicad_errors_are_collected() {
        let mut circuit = CircuitBuilder::new();
        let mut lines = Vec::new();
        let valid = CustomPart::valid;
        let no_footprint = KicadPartInfo {
            footprint: None,
            ..valid().kicad.unwrap()
        };
        let mut duplicate_pad = valid().kicad.unwrap();
        duplicate_pad.pins.get_mut("2").unwrap().pad = "1".into();
        let mut nul = valid().kicad.unwrap();
        nul.fields.push(("Note".into(), "a\0b".into()));

        add(&mut circuit, IndependentSource::voltage(5.0), &mut lines);
        add(
            &mut circuit,
            CustomPart {
                kicad: Some(no_footprint),
                ..valid()
            },
            &mut lines,
        );
        add(
            &mut circuit,
            CustomPart {
                pin_ids: vec!["1", "2", "3"],
                ..valid()
            },
            &mut lines,
        );
        add(
            &mut circuit,
            CustomPart {
                pin_ids: vec!["1"],
                ..valid()
            },
            &mut lines,
        );
        add(
            &mut circuit,
            CustomPart {
                kicad: Some(duplicate_pad),
                ..valid()
            },
            &mut lines,
        );
        add(
            &mut circuit,
            CustomPart {
                kicad: Some(nul),
                ..valid()
            },
            &mut lines,
        );

        // Parts without KiCad information do not prevent creating the netlist.
        let netlist = circuit.build(&()).to_netlist().unwrap();
        let errors = netlist.to_kicad().unwrap_err().errors;
        let kinds: Vec<_> = errors.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                CircuitErrorKind::KicadUnsupported {
                    ref_name: "V1".into()
                },
                CircuitErrorKind::FootprintMissing {
                    ref_name: "X1".into()
                },
                CircuitErrorKind::PinInfoMissing {
                    ref_name: "X2".into(),
                    pin_id: "3".into()
                },
                CircuitErrorKind::UnknownPinId {
                    ref_name: "X3".into(),
                    pin_id: "2".into()
                },
                CircuitErrorKind::DuplicatePad {
                    ref_name: "X4".into(),
                    pad: "1".into()
                },
                CircuitErrorKind::KicadNulCharacter {
                    ref_name: "X5".into(),
                    text: "a\0b".into()
                },
            ]
        );
        let error_lines: Vec<_> = errors
            .iter()
            .map(|e| e.trace.innermost().unwrap().line())
            .collect();
        // Components are sorted by reference: V1, X1, ..., X5.
        assert_eq!(error_lines, lines);
        let message = CircuitErrors::into_result(errors, &[], ())
            .unwrap_err()
            .to_string();
        assert!(message.contains(&format!(
            "error: V1: the part cannot be exported to KiCad\n  at {}:{}:",
            file!(),
            lines[0]
        )));
    }
}
