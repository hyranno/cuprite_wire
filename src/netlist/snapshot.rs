//! Snapshots of a netlist, and the semantic difference of two.
//!
//! A [`NetlistSnapshot`] is a normalized text form of a [`Netlist`]: one block for each component
//! (its instance path, reference, value, footprint, flags and fields) and one for each net (its
//! name, its net classes and the pins on it, one per line). Components are keyed by instance path, not by
//! reference, and nothing depends on UUIDs or on the order the circuit was described in, so a
//! snapshot committed next to the code turns a `git diff` into a review of the circuit change:
//!
//! ```text
//! # cuprite_wire netlist snapshot 1
//!
//! component /r R1
//!   value 10k
//!   footprint Resistor_SMD:R_0603_1608Metric
//!
//! net /OUT
//!   /c 1
//!   /r 2
//! ```
//!
//! [`NetlistSnapshot::diff`] compares two snapshots as a [`NetlistDiff`]: the components added,
//! removed or changed, the nets renamed, added, removed or of other net classes, and the pins that moved to another net.
//! [`NetlistSnapshot::assert_matches`] makes a test fail when the netlist no longer matches a
//! committed snapshot, with that difference as the message, and rewrites the file instead when
//! the environment variable `CUPRITE_WIRE_UPDATE_SNAPSHOTS` is set.
//!
//! See the guide [Verifying a Circuit in Tests](https://github.com/hyranno/cuprite_wire/blob/main/doc/verification.md).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    path::Path,
    str::FromStr,
};

use crate::{kicad::part::non_empty, naming::natural_cmp, netlist::Netlist};

/// The first line of a snapshot: the format and its version.
const HEADER: &str = "# cuprite_wire netlist snapshot 1";

/// The first text of the line of a net class.
const CLASS: &str = "class";

/// The environment variable that makes [`NetlistSnapshot::assert_matches`] rewrite the file.
pub const UPDATE_ENV: &str = "CUPRITE_WIRE_UPDATE_SNAPSHOTS";

/// A normalized text form of a [`Netlist`], made by [`Netlist::snapshot`] or read by
/// [`NetlistSnapshot::parse`]. `Display` writes the text.
///
/// Components are sorted by instance path and nets by name (both in natural order), and the pins
/// of a net by instance path and pin ID, so two snapshots of the same circuit are equal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct NetlistSnapshot {
    /// The components, sorted by instance path.
    pub components: Vec<SnapshotComponent>,
    /// The nets, sorted by name.
    pub nets: Vec<SnapshotNet>,
}

/// A component of a [`NetlistSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnapshotComponent {
    /// The instance path ([`Component::instance_path`](crate::netlist::Component::instance_path)),
    /// which identifies the component between two snapshots.
    pub path: String,
    /// The reference designator.
    pub ref_name: String,
    /// The properties, as keys and values, in the order they are written: `value`, and from the
    /// KiCad information `footprint`, `symbol` (the library symbol), `datasheet`, `description`,
    /// the flags `dnp`, `exclude_from_bom` and `exclude_from_board` (with an empty value), and the
    /// fields as `field:NAME` (but not the `Sim.*` fields).
    pub properties: Vec<(String, String)>,
}

impl SnapshotComponent {
    /// The value of the property `key`.
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// A net of a [`NetlistSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnapshotNet {
    /// The net name.
    pub name: String,
    /// The net classes ([`Net::net_classes`](crate::netlist::Net::net_classes)), sorted.
    pub classes: Vec<String>,
    /// The pins on the net, sorted.
    pub pins: Vec<PinRef>,
}

/// A pin of a component, by the instance path of the component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PinRef {
    /// The instance path of the component.
    pub component: String,
    /// The pin ID.
    pub pin: String,
}

impl PinRef {
    /// The pin `pin` of the component at the instance path `component`.
    pub fn new(component: impl Into<String>, pin: impl Into<String>) -> Self {
        PinRef {
            component: component.into(),
            pin: pin.into(),
        }
    }
}

impl Ord for PinRef {
    fn cmp(&self, other: &Self) -> Ordering {
        natural_cmp(&self.component, &other.component)
            .then_with(|| natural_cmp(&self.pin, &other.pin))
            .then_with(|| (&self.component, &self.pin).cmp(&(&other.component, &other.pin)))
    }
}

impl PartialOrd for PinRef {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PinRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", Token(&self.component), Token(&self.pin))
    }
}

/// Natural order, then plain order so that the order is total.
fn name_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp(a, b).then_with(|| a.cmp(b))
}

impl Netlist {
    /// The normalized text form of the netlist, to commit and compare
    /// ([`NetlistSnapshot::assert_matches`], [`NetlistSnapshot::diff`]).
    ///
    /// The KiCad properties (footprint, symbol, flags, fields) are those of
    /// [`Part::kicad`](crate::parts::Part::kicad); a part without KiCad information has only its
    /// value. Simulation models (and the `Sim.*` fields of KiCad, which hold the path of a model
    /// file), tolerances and ratings are not in the snapshot. Like the KiCad netlist, it has no pins
    /// that are not placed ([`Component::is_pin_placed`](crate::netlist::Component::is_pin_placed)),
    /// nor the nets with only such pins.
    pub fn snapshot(&self) -> NetlistSnapshot {
        let components = self
            .components
            .iter()
            .map(|component| {
                let mut properties = vec![("value".to_string(), component.part.value())];
                if let Some(info) = &component.kicad {
                    let mut add = |key: &str, value: String| properties.push((key.into(), value));
                    if let Some(footprint) = &info.footprint {
                        add("footprint", footprint.to_string());
                    }
                    if let Some(symbol) = &info.lib_source {
                        add("symbol", symbol.to_string());
                    }
                    if let Some(datasheet) = non_empty(&info.datasheet) {
                        add("datasheet", datasheet.to_string());
                    }
                    if let Some(description) = non_empty(&info.description) {
                        add("description", description.to_string());
                    }
                    for (flag, set) in [
                        ("dnp", info.flags.dnp),
                        ("exclude_from_bom", info.flags.exclude_from_bom),
                        ("exclude_from_board", info.flags.exclude_from_board),
                    ] {
                        if set {
                            add(flag, String::new());
                        }
                    }
                    // The simulation fields are left out: `Sim.Library` is an absolute path.
                    for (name, value) in info.fields.iter().filter(|(n, _)| !n.starts_with("Sim."))
                    {
                        add(&format!("field:{name}"), value.clone());
                    }
                }
                SnapshotComponent {
                    path: component.instance_path(),
                    ref_name: component.ref_name.clone(),
                    properties,
                }
            })
            .collect();
        let nets = self
            .nets
            .iter()
            .map(|net| SnapshotNet {
                name: net.name.clone(),
                classes: net.net_classes.clone(),
                pins: net
                    .nodes
                    .iter()
                    .filter(|node| self.components[node.component].is_pin_placed(&node.pin_id))
                    .map(|node| {
                        PinRef::new(
                            self.components[node.component].instance_path(),
                            node.pin_id.clone(),
                        )
                    })
                    .collect(),
            })
            .filter(|net: &SnapshotNet| !net.pins.is_empty())
            .collect();
        NetlistSnapshot::sorted(components, nets)
    }
}

impl NetlistSnapshot {
    /// The snapshot of `components` and `nets`, sorted.
    fn sorted(mut components: Vec<SnapshotComponent>, mut nets: Vec<SnapshotNet>) -> Self {
        components.sort_by(|a, b| name_cmp(&a.path, &b.path));
        for net in &mut nets {
            net.classes.sort();
            net.pins.sort();
        }
        nets.sort_by(|a, b| name_cmp(&a.name, &b.name));
        NetlistSnapshot { components, nets }
    }

    /// Reads the text that `Display` writes. Blank lines and lines starting with `#` (after the
    /// first line) are ignored, and `\r\n` line ends are accepted.
    ///
    /// # Errors
    /// The first line is not the header of this version of the format, a line is not a
    /// component, a net, a property, a net class or a pin, a text is not closed, or a component, a
    /// property of a component, a net, a class of a net or a pin is given twice.
    pub fn parse(text: &str) -> Result<Self, SnapshotParseError> {
        let mut lines = text.lines().enumerate().map(|(i, line)| (i + 1, line));
        let first = lines.next().map(|(_, line)| line.trim_end());
        if first != Some(HEADER) {
            return Err(SnapshotParseError::new(
                1,
                format!("the first line is not `{HEADER}`"),
            ));
        }
        enum Block {
            None,
            Component(SnapshotComponent),
            Net(SnapshotNet),
        }
        let mut components = Vec::new();
        let mut nets = Vec::new();
        let mut block = Block::None;
        let mut finish = |block: Block| match block {
            Block::None => {}
            Block::Component(component) => components.push(component),
            Block::Net(net) => nets.push(net),
        };
        for (number, line) in lines {
            let error = |message: String| SnapshotParseError::new(number, message);
            let content = line.trim();
            if content.is_empty() || content.starts_with('#') {
                continue;
            }
            let tokens = tokenize(content).map_err(error)?;
            let indented = line.starts_with(char::is_whitespace);
            match (indented, &mut block, tokens.as_slice()) {
                (false, _, [keyword, path, ref_name]) if keyword == "component" => {
                    finish(std::mem::replace(
                        &mut block,
                        Block::Component(SnapshotComponent {
                            path: path.clone(),
                            ref_name: ref_name.clone(),
                            properties: Vec::new(),
                        }),
                    ));
                }
                (false, _, [keyword, name]) if keyword == "net" => {
                    finish(std::mem::replace(
                        &mut block,
                        Block::Net(SnapshotNet {
                            name: name.clone(),
                            classes: Vec::new(),
                            pins: Vec::new(),
                        }),
                    ));
                }
                (true, Block::Component(component), [key, value @ ..]) if value.len() <= 1 => {
                    if component.property(key).is_some() {
                        return Err(error(format!("the property `{key}` is given twice")));
                    }
                    let value = value.first().cloned().unwrap_or_default();
                    component.properties.push((key.clone(), value));
                }
                // Not a pin: the path of a component starts with `/`.
                (true, Block::Net(net), [keyword, class]) if keyword == CLASS => {
                    if net.classes.contains(class) {
                        return Err(error(format!("the net class `{class}` is given twice")));
                    }
                    net.classes.push(class.clone());
                }
                (true, Block::Net(net), [component, pin]) => {
                    net.pins.push(PinRef::new(component.clone(), pin.clone()));
                }
                _ => {
                    return Err(error(format!("unexpected line `{content}`")));
                }
            }
        }
        finish(block);

        let snapshot = Self::sorted(components, nets);
        // Sorted, so a duplicate is next to the first.
        fn duplicate<T: PartialEq + fmt::Display>(
            items: impl IntoIterator<Item = T>,
            what: &str,
        ) -> Result<(), SnapshotParseError> {
            let items: Vec<T> = items.into_iter().collect();
            match items.windows(2).find(|pair| pair[0] == pair[1]) {
                Some(pair) => Err(SnapshotParseError::new(
                    0,
                    format!("{what} `{}` is given twice", pair[0]),
                )),
                None => Ok(()),
            }
        }
        duplicate(
            snapshot.components.iter().map(|c| Token(&c.path)),
            "the component",
        )?;
        duplicate(snapshot.nets.iter().map(|n| Token(&n.name)), "the net")?;
        let mut pins: Vec<&PinRef> = snapshot.nets.iter().flat_map(|n| &n.pins).collect();
        pins.sort();
        duplicate(pins, "the pin")?;
        Ok(snapshot)
    }

    /// The component at the instance path `path`.
    pub fn component(&self, path: &str) -> Option<&SnapshotComponent> {
        self.components.iter().find(|c| c.path == path)
    }

    /// The net named `name`.
    pub fn net(&self, name: &str) -> Option<&SnapshotNet> {
        self.nets.iter().find(|n| n.name == name)
    }

    /// The name of the net the pin `pin` is on.
    pub fn net_of(&self, pin: &PinRef) -> Option<&str> {
        self.nets
            .iter()
            .find(|net| net.pins.contains(pin))
            .map(|net| net.name.as_str())
    }

    /// The changes from this snapshot (the old one) to `new`.
    ///
    /// Components are matched by instance path. Nets are matched first by their pins (a net
    /// with the same pins and another name is renamed), then by name, and the rest by the pins
    /// they share (each with the one it shares the most pins with, when that one does too): a
    /// net matched this way under another name is also renamed, and the pins that do not follow
    /// it are moved. The order of the properties of a component is not a change.
    pub fn diff(&self, new: &NetlistSnapshot) -> NetlistDiff {
        NetlistDiff::between(self, new)
    }

    /// Compares the snapshot with the one in the file `path` and panics with their
    /// [`NetlistDiff`] if they differ. For tests: commit the file, and when the circuit is
    /// changed on purpose, run the tests with the environment variable
    /// `CUPRITE_WIRE_UPDATE_SNAPSHOTS=1` to (re)write it instead.
    ///
    /// The file is compared by its content (formatting, line ends and the order of the properties
    /// do not matter), and a relative `path` is relative to the current directory, which
    /// `cargo test` sets to the directory of the package.
    ///
    /// # Panics
    /// The file differs, is missing or cannot be read (without `CUPRITE_WIRE_UPDATE_SNAPSHOTS`),
    /// or it cannot be written. A snapshot that could not be read back from the file, as a part has
    /// two fields with the same name, also panics.
    #[track_caller]
    pub fn assert_matches(&self, path: impl AsRef<Path>) {
        let update = std::env::var_os(UPDATE_ENV).is_some_and(|v| !v.is_empty() && v != "0");
        self.check_file(path.as_ref(), update);
    }

    /// [`NetlistSnapshot::assert_matches`], which writes the file if `update`.
    #[track_caller]
    fn check_file(&self, path: &Path, update: bool) {
        let text = self.to_string();
        if let Err(error) = NetlistSnapshot::parse(&text) {
            panic!("the netlist has no valid snapshot: {error}");
        }
        let old = match std::fs::read_to_string(path) {
            Ok(text) => Some(NetlistSnapshot::parse(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("cannot read {}: {error}", path.display()),
        };
        match (old, update) {
            (Some(Ok(old)), _) if old == *self => {}
            (_, true) => {
                if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                    std::fs::create_dir_all(dir)
                        .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
                }
                std::fs::write(path, text)
                    .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
            }
            (None, false) => panic!(
                "the netlist snapshot {} is missing; run with {UPDATE_ENV}=1 to write it",
                path.display()
            ),
            (Some(Err(error)), false) => panic!(
                "the netlist snapshot {} cannot be read: {error}; run with {UPDATE_ENV}=1 to \
                 rewrite it",
                path.display()
            ),
            (Some(Ok(old)), false) => {
                // Empty if only the order of the properties differs.
                let diff = old.diff(self);
                assert!(
                    diff.is_empty(),
                    "the netlist differs from the snapshot {}; run with {UPDATE_ENV}=1 to update \
                     it if the change is intended\n{diff}",
                    path.display()
                );
            }
        }
    }
}

impl fmt::Display for NetlistSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{HEADER}")?;
        for component in &self.components {
            writeln!(f)?;
            writeln!(
                f,
                "component {} {}",
                Token(&component.path),
                Token(&component.ref_name)
            )?;
            for (key, value) in &component.properties {
                if value.is_empty() {
                    writeln!(f, "  {}", Token(key))?;
                } else {
                    writeln!(f, "  {} {}", Token(key), Token(value))?;
                }
            }
        }
        for net in &self.nets {
            writeln!(f)?;
            writeln!(f, "net {}", Token(&net.name))?;
            for class in &net.classes {
                writeln!(f, "  {CLASS} {}", Token(class))?;
            }
            for pin in &net.pins {
                writeln!(f, "  {pin}")?;
            }
        }
        Ok(())
    }
}

impl FromStr for NetlistSnapshot {
    type Err = SnapshotParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        NetlistSnapshot::parse(text)
    }
}

/// A text that [`NetlistSnapshot::parse`] cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnapshotParseError {
    /// The line (from 1), or 0 for a problem of the whole snapshot (a duplicate).
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl SnapshotParseError {
    fn new(line: usize, message: String) -> Self {
        SnapshotParseError { line, message }
    }
}

impl fmt::Display for SnapshotParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}", self.message)
        } else {
            write!(f, "line {}: {}", self.line, self.message)
        }
    }
}

impl std::error::Error for SnapshotParseError {}

/// A text written bare, or quoted if it is empty or has spaces, quotes, backslashes or a leading
/// `#`.
#[derive(PartialEq)]
struct Token<'a>(&'a str);

impl fmt::Display for Token<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.0;
        let bare = !text.is_empty()
            && !text.starts_with('#')
            && !text.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\');
        if bare {
            return f.write_str(text);
        }
        f.write_str("\"")?;
        for c in text.chars() {
            match c {
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                '\n' => f.write_str("\\n")?,
                '\r' => f.write_str("\\r")?,
                '\t' => f.write_str("\\t")?,
                c => write!(f, "{c}")?,
            }
        }
        f.write_str("\"")
    }
}

/// Splits a line into its texts, bare or quoted ([`Token`]).
fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            return Ok(tokens);
        };
        let mut token = String::new();
        if first == '"' {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("a quoted text is not closed".into()),
                    Some('"') => break,
                    Some('\\') => token.push(match chars.next() {
                        Some('n') => '\n',
                        Some('r') => '\r',
                        Some('t') => '\t',
                        Some(c @ ('"' | '\\')) => c,
                        other => {
                            return Err(format!(
                                "unknown escape `\\{}`",
                                other.map(String::from).unwrap_or_default()
                            ));
                        }
                    }),
                    Some(c) => token.push(c),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                return Err("a quoted text is followed by other text".into());
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                if c == '"' || c == '\\' {
                    return Err(format!("`{c}` in a bare text"));
                }
                token.push(c);
            }
        }
        tokens.push(token);
    }
}

/// The changes between two [`NetlistSnapshot`]s, made by [`NetlistSnapshot::diff`]. `Display`
/// writes a summary to read, with the components of which only the reference changed, and the nets
/// whose automatic name did (`Net-(R1-Pad2)`), in a section of their own at the end.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct NetlistDiff {
    /// The components only in the new snapshot.
    pub added: Vec<SnapshotComponent>,
    /// The components only in the old snapshot.
    pub removed: Vec<SnapshotComponent>,
    /// The components in both whose reference or properties changed.
    pub changed: Vec<ComponentChange>,
    /// The nets matched under another name, as (old name, new name).
    pub renamed_nets: Vec<(String, String)>,
    /// The names of the nets only in the new snapshot.
    pub added_nets: Vec<String>,
    /// The names of the nets only in the old snapshot.
    pub removed_nets: Vec<String>,
    /// The nets whose net classes changed, and the added nets with classes.
    pub changed_classes: Vec<NetClassChange>,
    /// The pins whose net changed (other than by a rename), including the pins of added and
    /// removed components.
    pub moved_pins: Vec<PinMove>,
}

/// A component whose reference or properties changed, in a [`NetlistDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentChange {
    /// The instance path.
    pub path: String,
    /// The old reference.
    pub old_ref: String,
    /// The new reference (the same as `old_ref` if only properties changed).
    pub new_ref: String,
    /// The properties that changed, in the order of the new component, then the removed ones.
    pub properties: Vec<PropertyChange>,
}

/// A property of a component that changed, in a [`ComponentChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PropertyChange {
    /// The key.
    pub key: String,
    /// The old value, `None` if the property was added.
    pub old: Option<String>,
    /// The new value, `None` if the property was removed.
    pub new: Option<String>,
}

/// A net whose net classes changed, in a [`NetlistDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NetClassChange {
    /// The name of the net in the new snapshot.
    pub net: String,
    /// The old net classes, empty for `Default` and for an added net.
    pub old: Vec<String>,
    /// The new net classes, empty for `Default`.
    pub new: Vec<String>,
}

/// A pin whose net changed, in a [`NetlistDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PinMove {
    /// The pin.
    pub pin: PinRef,
    /// The old net, `None` if the pin was on no net (its component or the pin was added).
    pub old: Option<String>,
    /// The new net, `None` if the pin is on no net (its component or the pin was removed).
    pub new: Option<String>,
}

impl NetlistDiff {
    /// The changes from `old` to `new` ([`NetlistSnapshot::diff`]).
    pub fn between(old: &NetlistSnapshot, new: &NetlistSnapshot) -> Self {
        let mut diff = NetlistDiff::default();

        let old_components: HashMap<&str, &SnapshotComponent> = old
            .components
            .iter()
            .map(|c| (c.path.as_str(), c))
            .collect();
        let new_components: HashMap<&str, &SnapshotComponent> = new
            .components
            .iter()
            .map(|c| (c.path.as_str(), c))
            .collect();
        for component in &new.components {
            match old_components.get(component.path.as_str()) {
                None => diff.added.push(component.clone()),
                Some(old) => diff.changed.extend(component_change(old, component)),
            }
        }
        diff.removed = old
            .components
            .iter()
            .filter(|c| !new_components.contains_key(c.path.as_str()))
            .cloned()
            .collect();

        let matched = match_nets(old, new);
        for (old_index, new_index) in matched.iter().enumerate() {
            let old_name = &old.nets[old_index].name;
            match new_index {
                Some(i) if new.nets[*i].name != *old_name => diff
                    .renamed_nets
                    .push((old_name.clone(), new.nets[*i].name.clone())),
                Some(_) => {}
                None => diff.removed_nets.push(old_name.clone()),
            }
        }
        let matched_new: BTreeSet<usize> = matched.iter().flatten().copied().collect();
        diff.added_nets = (0..new.nets.len())
            .filter(|i| !matched_new.contains(i))
            .map(|i| new.nets[i].name.clone())
            .collect();

        let old_nets: HashMap<usize, &SnapshotNet> = (matched.iter().zip(&old.nets))
            .filter_map(|(new_index, net)| Some(((*new_index)?, net)))
            .collect();
        for (i, net) in new.nets.iter().enumerate() {
            let old_classes = old_nets.get(&i).map_or(&[][..], |old| &old.classes);
            if *old_classes != *net.classes {
                diff.changed_classes.push(NetClassChange {
                    net: net.name.clone(),
                    old: old_classes.to_vec(),
                    new: net.classes.clone(),
                });
            }
        }

        // The net of each pin, as indices into the nets of each snapshot.
        let index = |snapshot: &NetlistSnapshot| -> BTreeMap<PinRef, usize> {
            snapshot
                .nets
                .iter()
                .enumerate()
                .flat_map(|(i, net)| net.pins.iter().map(move |pin| (pin.clone(), i)))
                .collect()
        };
        let old_pins = index(old);
        let new_pins = index(new);
        let pins: BTreeSet<&PinRef> = old_pins.keys().chain(new_pins.keys()).collect();
        for pin in pins {
            let old_net = old_pins.get(pin).copied();
            let new_net = new_pins.get(pin).copied();
            if let (Some(o), Some(n)) = (old_net, new_net)
                && matched[o] == Some(n)
            {
                continue;
            }
            diff.moved_pins.push(PinMove {
                pin: pin.clone(),
                old: old_net.map(|i| old.nets[i].name.clone()),
                new: new_net.map(|i| new.nets[i].name.clone()),
            });
        }
        diff
    }

    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        *self == NetlistDiff::default()
    }

    /// The components whose reference changed (from `old_ref` to `new_ref`), sorted by instance
    /// path, whether or not their properties changed too. Adding a part shifts the references of
    /// those after it, which documents may name.
    ///
    /// ```
    /// # use cuprite_wire::{basic::Resistor0603, circuit::{CircuitBuilder, Named}};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut circuit = CircuitBuilder::new();
    /// circuit.instantiate_part(Named("load", Resistor0603::new("10k")));
    /// let old = circuit.build(&()).to_netlist()?.snapshot();
    ///
    /// let mut circuit = CircuitBuilder::new();
    /// circuit.instantiate_part(Named("series", Resistor0603::new("100")));
    /// circuit.instantiate_part(Named("load", Resistor0603::new("10k")));
    /// let new = circuit.build(&()).to_netlist()?.snapshot();
    ///
    /// let diff = old.diff(&new);
    /// let renumbered: Vec<_> = diff.renumbered().collect();
    /// assert_eq!(renumbered.len(), 1);
    /// assert_eq!(renumbered[0].path, "/load");
    /// assert_eq!((&*renumbered[0].old_ref, &*renumbered[0].new_ref), ("R1", "R2"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn renumbered(&self) -> impl Iterator<Item = &ComponentChange> {
        self.changed.iter().filter(|c| c.old_ref != c.new_ref)
    }
}

/// Whether both names of a renamed net are automatic and of the same form, so that only the
/// reference in them changed. Names from labels start with `/` or are those of global labels.
fn renamed_by_reference(old: &str, new: &str) -> bool {
    ["Net-(", "unconnected-("]
        .iter()
        .any(|form| old.starts_with(form) && new.starts_with(form))
}

/// The change of a component that is in both snapshots, if any.
fn component_change(old: &SnapshotComponent, new: &SnapshotComponent) -> Option<ComponentChange> {
    let mut properties: Vec<PropertyChange> = new
        .properties
        .iter()
        .filter_map(|(key, value)| {
            let old_value = old.property(key);
            (old_value != Some(value.as_str())).then(|| PropertyChange {
                key: key.clone(),
                old: old_value.map(str::to_string),
                new: Some(value.clone()),
            })
        })
        .collect();
    properties.extend(
        old.properties
            .iter()
            .filter(|(key, _)| new.property(key).is_none())
            .map(|(key, value)| PropertyChange {
                key: key.clone(),
                old: Some(value.clone()),
                new: None,
            }),
    );
    (old.ref_name != new.ref_name || !properties.is_empty()).then(|| ComponentChange {
        path: new.path.clone(),
        old_ref: old.ref_name.clone(),
        new_ref: new.ref_name.clone(),
        properties,
    })
}

/// For each net of `old`, the index of the net of `new` it is matched with ([`NetlistSnapshot::diff`]).
fn match_nets(old: &NetlistSnapshot, new: &NetlistSnapshot) -> Vec<Option<usize>> {
    let mut matched: Vec<Option<usize>> = vec![None; old.nets.len()];
    let mut taken = vec![false; new.nets.len()];
    fn pair(matched: &mut [Option<usize>], taken: &mut [bool], o: usize, n: usize) {
        matched[o] = Some(n);
        taken[n] = true;
    }

    // The same pins.
    let by_pins: HashMap<&[PinRef], usize> = new
        .nets
        .iter()
        .enumerate()
        .map(|(i, net)| (net.pins.as_slice(), i))
        .collect();
    for (o, net) in old.nets.iter().enumerate() {
        if let Some(&n) = by_pins.get(net.pins.as_slice()) {
            pair(&mut matched, &mut taken, o, n);
        }
    }
    // The same name.
    let by_name: HashMap<&str, usize> = new
        .nets
        .iter()
        .enumerate()
        .map(|(i, net)| (net.name.as_str(), i))
        .collect();
    for (o, net) in old.nets.iter().enumerate() {
        if matched[o].is_some() {
            continue;
        }
        if let Some(&n) = by_name.get(net.name.as_str())
            && !taken[n]
        {
            pair(&mut matched, &mut taken, o, n);
        }
    }
    // The most shared pins, both ways.
    let new_net_of: HashMap<&PinRef, usize> = new
        .nets
        .iter()
        .enumerate()
        .filter(|(i, _)| !taken[*i])
        .flat_map(|(i, net)| net.pins.iter().map(move |pin| (pin, i)))
        .collect();
    // (old, new) -> shared pins, among the unmatched nets.
    let mut shared: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (o, net) in old.nets.iter().enumerate() {
        if matched[o].is_some() {
            continue;
        }
        for pin in &net.pins {
            if let Some(&n) = new_net_of.get(pin) {
                *shared.entry((o, n)).or_default() += 1;
            }
        }
    }
    // The best partner of each net: the most shared pins, then the lowest index.
    let best = |key: fn(&(usize, usize)) -> usize| {
        let mut best: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
        for (pair, &count) in &shared {
            let entry = best.entry(key(pair)).or_insert(*pair);
            if count > shared[entry] {
                *entry = *pair;
            }
        }
        best
    };
    let best_of_old = best(|&(o, _)| o);
    let best_of_new = best(|&(_, n)| n);
    for (&o, &(_, n)) in &best_of_old {
        if best_of_new[&n] == (o, n) {
            pair(&mut matched, &mut taken, o, n);
        }
    }
    matched
}

impl fmt::Display for NetlistDiff {
    /// A summary for people to read, without a newline at the end.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return write!(f, "no changes");
        }
        let mut lines = String::new();
        self.write_lines(&mut lines)?;
        f.write_str(lines.trim_end_matches('\n'))
    }
}

impl NetlistDiff {
    /// The lines of the summary, each with a newline.
    fn write_lines(&self, f: &mut impl fmt::Write) -> fmt::Result {
        // The pins of added and removed components are listed with them.
        let pins_of = |path: &str, new: bool| -> Vec<String> {
            self.moved_pins
                .iter()
                .filter(|m| m.pin.component == path)
                .filter_map(|m| {
                    let net = if new { &m.new } else { &m.old };
                    net.as_ref()
                        .map(|net| format!("{}: {}", Token(&m.pin.pin), Token(net)))
                })
                .collect()
        };
        let component_line = |component: &SnapshotComponent| {
            let properties: Vec<String> = component
                .properties
                .iter()
                .map(|(key, value)| property_text(key, value))
                .collect();
            format!(
                "{} ({}) {}",
                Token(&component.path),
                Token(&component.ref_name),
                properties.join(", ")
            )
        };
        for component in &self.added {
            writeln!(f, "+ component {}", component_line(component))?;
            for pin in pins_of(&component.path, true) {
                writeln!(f, "    {pin}")?;
            }
        }
        for component in &self.removed {
            writeln!(f, "- component {}", component_line(component))?;
            for pin in pins_of(&component.path, false) {
                writeln!(f, "    {pin}")?;
            }
        }
        // The changes of references alone are many and say little: they come last.
        let (renumbered, changed): (Vec<_>, Vec<_>) =
            self.changed.iter().partition(|c| c.properties.is_empty());
        let (renamed_by_reference, renamed): (Vec<_>, Vec<_>) = self
            .renamed_nets
            .iter()
            .partition(|(old, new)| renamed_by_reference(old, new));
        for change in changed {
            write!(f, "~ component {}", Token(&change.path))?;
            if change.old_ref == change.new_ref {
                write!(f, " ({})", Token(&change.new_ref))?;
            } else {
                write!(
                    f,
                    " ({} -> {})",
                    Token(&change.old_ref),
                    Token(&change.new_ref)
                )?;
            }
            writeln!(f)?;
            // A flag is `(set)` or `(none)`.
            let value = |value: &Option<String>| match value.as_deref() {
                None => "(none)".to_string(),
                Some("") => "(set)".to_string(),
                Some(value) => Token(value).to_string(),
            };
            for property in &change.properties {
                writeln!(
                    f,
                    "    {}: {} -> {}",
                    Token(&property.key),
                    value(&property.old),
                    value(&property.new)
                )?;
            }
        }
        for (old, new) in renamed {
            writeln!(f, "~ net {} -> {}", Token(old), Token(new))?;
        }
        for name in &self.added_nets {
            writeln!(f, "+ net {}", Token(name))?;
        }
        for name in &self.removed_nets {
            writeln!(f, "- net {}", Token(name))?;
        }
        for change in &self.changed_classes {
            let classes = |classes: &[String]| match classes {
                [] => "(none)".to_string(),
                classes => (classes.iter().map(|class| Token(class).to_string()))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            writeln!(
                f,
                "~ net {} {CLASS}: {} -> {}",
                Token(&change.net),
                classes(&change.old),
                classes(&change.new)
            )?;
        }
        let listed: BTreeSet<&str> = self
            .added
            .iter()
            .chain(&self.removed)
            .map(|c| c.path.as_str())
            .collect();
        for change in &self.moved_pins {
            if listed.contains(change.pin.component.as_str()) {
                continue;
            }
            let net = |net: &Option<String>| match net {
                Some(net) => Token(net).to_string(),
                None => "(none)".to_string(),
            };
            writeln!(
                f,
                "~ pin {}: {} -> {}",
                change.pin,
                net(&change.old),
                net(&change.new)
            )?;
        }
        if !renumbered.is_empty() || !renamed_by_reference.is_empty() {
            writeln!(f, "only the reference, or an automatic net name, changed:")?;
        }
        for change in renumbered {
            writeln!(
                f,
                "~ component {} ({} -> {})",
                Token(&change.path),
                Token(&change.old_ref),
                Token(&change.new_ref)
            )?;
        }
        for (old, new) in renamed_by_reference {
            writeln!(f, "~ net {} -> {}", Token(old), Token(new))?;
        }
        Ok(())
    }
}

/// A property as written in a summary: `key value`, or the key alone for a flag.
fn property_text(key: &str, value: &str) -> String {
    if value.is_empty() {
        Token(key).to_string()
    } else {
        format!("{} {}", Token(key), Token(value))
    }
}

#[cfg(test)]
mod tests;
