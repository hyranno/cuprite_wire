//! Definitions in SPICE model libraries (`.lib`, `.sp`, `.sub`, ...).
//!
//! Only what is needed to use a model from a part is read: the headers of the top-level
//! `.subckt` definitions (ports and parameters), the types of the top-level `.model` statements,
//! the names of the top-level `.param` / `.func` definitions, the files they include, and hints of
//! the dialect the library is written in. The bodies of the definitions are kept as text, to be
//! copied into a deck, but not interpreted: ngspice reads them. Only the files named by XSPICE code
//! models are looked for in them ([`file_refs`]), to resolve their paths.
//!
//! Vendor libraries are often written for PSpice: `.LIB "file"` includes a file, `$` is not a
//! comment (`$G_DPWR` is a node name), and `OPTIONAL:` ports and encrypted blocks
//! (`$CDNENCSTART` ... `$CDNENCFINISH`) may appear. These are recognized; see
//! [Parts from SPICE models](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_part_macro.md) for what ngspice can simulate.

use std::ops::Range;

use crate::Error;

/// The SPICE dialect a model is written in. Models in another dialect than ngspice's make
/// ngspice run in a compatibility mode (`set ngbehavior=...`; see [`Dialect::ngbehavior`]).
///
/// ngspice 44 translates PSpice's `IF(...)`, `&`, `|`, `STP(...)`, `LIMIT(...)` and `.LIB file`
/// in its PSpice mode, and LTspice's `uplim(...)` / `dnlim(...)` in its LTspice mode. In the other
/// modes, all of them are errors except `LIMIT(...)`, which is misread ([`misreads_limit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Dialect {
    #[default]
    Ngspice,
    Pspice,
    Ltspice,
}

impl Dialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Dialect::Ngspice => "ngspice",
            Dialect::Pspice => "pspice",
            Dialect::Ltspice => "ltspice",
        }
    }

    /// The value of ngspice's `ngbehavior` for models in these dialects, each with whether it is
    /// written into the deck (inline) rather than included: `None` (the default mode) for ngspice's
    /// own dialect, else `ps`, `lt` or `ltps`, followed by `a` if a model is inline.
    ///
    /// Without `a`, ngspice translates only the included files, which keeps the rest of the deck
    /// in its own dialect (e.g. a `$` after whitespace starts a comment only in the default mode).
    pub fn ngbehavior(models: impl IntoIterator<Item = (Dialect, bool)>) -> Option<&'static str> {
        let (mut pspice, mut ltspice, mut all) = (false, false, false);
        for (dialect, inline) in models {
            match dialect {
                Dialect::Ngspice => continue,
                Dialect::Pspice => pspice = true,
                Dialect::Ltspice => ltspice = true,
            }
            all |= inline;
        }
        Some(match (pspice, ltspice, all) {
            (false, false, _) => return None,
            (true, false, false) => "ps",
            (true, false, true) => "psa",
            (false, true, false) => "lt",
            (false, true, true) => "lta",
            (true, true, false) => "ltps",
            (true, true, true) => "ltpsa",
        })
    }
}

/// A top-level definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub name: String,
    pub kind: DefinitionKind,
    /// The definition as written in the library, from the `.subckt` / `.model` / `.func` line to
    /// `.ends` / the last continuation line, ending with a newline. A `.param` statement defining
    /// several parameters is split into one `.param name=value` line per parameter.
    pub text: String,
    /// The `.lib` section the definition is in (`.lib name` ... `.endl`).
    pub section: Option<String>,
    /// The definition contains an encrypted block, which ngspice cannot read.
    pub encrypted: bool,
    /// The definition is between an `.if` and its `.endif`.
    pub conditional: bool,
}

impl Definition {
    /// The parameters of a `.subckt` that `name=value` in an instance sets: those of its header and
    /// the `.param` statements directly in its body (ngspice 44.2 overrides these too, in every
    /// mode, but not those of a nested `.subckt`). `None` if they are not known: it is not a
    /// `.subckt`, or contains an encrypted block.
    pub fn instance_params(&self) -> Option<Vec<String>> {
        let DefinitionKind::Subckt { params, .. } = &self.kind else {
            return None;
        };
        if self.encrypted {
            return None;
        }
        let mut names: Vec<String> = params.iter().map(|(name, _)| name.clone()).collect();
        let mut depth = 0usize;
        for statement in statements(&self.text) {
            match keyword(&statement.text).to_ascii_lowercase().as_str() {
                ".subckt" => depth += 1,
                ".ends" => depth = depth.saturating_sub(1),
                ".param" if depth == 1 => names.extend(
                    param_assignments(&tokenize(&statement.text)[1..])
                        .into_iter()
                        .filter(|assignment| !assignment.is_function())
                        .map(|assignment| assignment.target),
                ),
                _ => {}
            }
        }
        Some(names)
    }

    /// The first file that the body of a `.subckt` includes, as written.
    pub fn included_file(&self) -> Option<String> {
        let mut statements = statements(&self.text).into_iter();
        statements.find_map(|statement| {
            let tokens = tokenize(&statement.text);
            let keyword = tokens.first()?.to_ascii_lowercase();
            let path = tokens.get(1)?;
            [".include", ".inc", ".lib"]
                .contains(&keyword.as_str())
                .then(|| unquote(path).to_string())
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefinitionKind {
    /// `.subckt NAME port... [OPTIONAL: port=default...] [PARAMS:] [name=value...]`
    Subckt {
        ports: Vec<String>,
        /// PSpice's `OPTIONAL:` ports with their default nodes.
        optional_ports: Vec<(String, String)>,
        /// Parameters with their default values, as written (`PARAMS:` / `TEXT:` or bare `name=value`).
        params: Vec<(String, String)>,
    },
    /// `.model NAME TYPE ...`; the type is lowercased (`d`, `npn`, `vdmos`, ...).
    Model { model_type: String },
    /// `.param NAME=value`
    Param,
    /// `.func NAME(args) ...`
    Func,
}

/// A file read by an `.include` / `.inc` / `.lib` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Include {
    /// The file, as written.
    pub path: String,
    /// `.lib file section`: only that section of the file is read.
    pub section: Option<String>,
    /// The section of this library the line is in.
    pub within: Option<String>,
    /// `.lib file` without a section: PSpice's include, which ngspice reads only in its PSpice
    /// compatibility mode.
    pub pspice: bool,
    /// The top-level `.subckt` whose body has the line: what the file defines is only known there.
    pub subckt: Option<String>,
    /// The line is between an `.if` and its `.endif`.
    pub conditional: bool,
}

/// A hint of the dialect: a construct that only that dialect (of those ngspice emulates) reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialectHint {
    pub dialect: Dialect,
    /// What was found, e.g. `IF(`.
    pub what: &'static str,
    pub line: usize,
    /// The `.lib` section the construct is in.
    pub section: Option<String>,
    /// The top-level `.subckt`, `.model` or `.func` the construct is in; `None` outside them, where
    /// it applies to whatever is used from the file.
    pub definition: Option<String>,
}

impl std::fmt::Display for DialectHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` (line {})", self.what, self.line)
    }
}

/// The definitions of a library file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpiceLib {
    pub definitions: Vec<Definition>,
    pub includes: Vec<Include>,
    /// Names of the `.lib` sections.
    pub sections: Vec<String>,
    /// The first occurrence of each construct hinting at a dialect, in each definition.
    pub hints: Vec<DialectHint>,
    /// Encrypted blocks outside any definition (they may hide whole definitions).
    pub encrypted_blocks: usize,
}

/// A statement: a line with its continuation lines.
struct Statement<'a> {
    /// The text without comments, continuation lines joined with a space.
    text: String,
    /// The physical lines, including comment lines that follow.
    lines: Vec<&'a str>,
    line: usize,
    /// An encrypted block (`$CDNENCSTART` ... `$CDNENCFINISH`), as one statement.
    encrypted: bool,
}

impl<'a> Statement<'a> {
    /// The physical lines without the trailing comment lines (which belong to the next statement).
    fn own_lines(&self) -> &[&'a str] {
        let end = self
            .lines
            .iter()
            .rposition(|l| !is_comment_line(l))
            .map_or(1, |i| i + 1);
        &self.lines[..end]
    }
}

/// Where a statement is, for its dialect hints.
struct HintScope {
    line: usize,
    section: Option<String>,
    definition: Option<String>,
}

struct OpenSubckt<'a> {
    name: String,
    /// `None` for nested subcircuits, which are part of the outer one.
    top: Option<(DefinitionKind, Vec<&'a str>, bool)>,
}

/// The state of [`SpiceLib::parse`].
struct Parser<'a> {
    lib: SpiceLib,
    /// The subcircuits being defined, outermost first.
    open: Vec<OpenSubckt<'a>>,
    /// The `.lib` section being defined.
    section: Option<String>,
    /// Whether the file ends sections with `.endl`.
    has_sections: bool,
    /// The number of open `.if`s outside the subcircuits.
    conditions: usize,
}

impl<'a> Parser<'a> {
    fn statement(&mut self, statement: &Statement<'a>) -> Result<(), String> {
        if statement.encrypted {
            match self.open.first_mut().and_then(|s| s.top.as_mut()) {
                Some((_, lines, encrypted)) => {
                    lines.extend(statement.own_lines());
                    *encrypted = true;
                }
                None => self.lib.encrypted_blocks += 1,
            }
            return Ok(());
        }
        let tokens = tokenize(&statement.text);
        let keyword = tokens
            .first()
            .map(|t| t.to_ascii_lowercase())
            .unwrap_or_default();
        let scope = self.scope(statement, &keyword, &tokens);
        self.lib.collect_hints(&statement.text, &scope);
        if let Some(OpenSubckt {
            top: Some((_, lines, _)),
            ..
        }) = self.open.first_mut()
        {
            lines.extend(statement.own_lines());
        }
        match keyword.as_str() {
            ".subckt" => self.subckt(statement, &tokens)?,
            ".ends" => self.ends(&tokens)?,
            ".include" | ".inc" => {
                let path = tokens
                    .get(1)
                    .ok_or_else(|| format!("`{keyword}` without a file"))?;
                self.include(path, None, false);
            }
            // Not the start of a section.
            ".lib" if self.open.is_empty() || tokens.len() > 2 || !self.has_sections => {
                self.dot_lib(&tokens, &scope)?
            }
            _ if !self.open.is_empty() => {}
            keyword if keyword.split('(').next() == Some(".if") => self.conditions += 1,
            ".endif" => self.conditions = self.conditions.saturating_sub(1),
            ".model" => self.model(statement, &tokens)?,
            ".param" => self.param(&tokens)?,
            ".func" => self.func(statement, &tokens)?,
            ".endl" => {
                self.section.take().ok_or("`.endl` outside a section")?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Where the statement is, for its dialect hints.
    fn scope(&self, statement: &Statement, keyword: &str, tokens: &[String]) -> HintScope {
        HintScope {
            line: statement.line,
            section: self.section.clone(),
            definition: match (self.open.first(), keyword) {
                (Some(subckt), _) => Some(subckt.name.clone()),
                (None, ".subckt" | ".model") => tokens.get(1).cloned(),
                (None, ".func") => tokens
                    .get(1)
                    .and_then(|t| t.split('(').next())
                    .map(str::to_string),
                _ => None,
            },
        }
    }

    fn subckt(&mut self, statement: &Statement<'a>, tokens: &[String]) -> Result<(), String> {
        let name = tokens.get(1).cloned().ok_or("`.subckt` without a name")?;
        let top = self.open.is_empty().then(|| {
            (
                subckt_header(&tokens[2..]),
                statement.own_lines().to_vec(),
                false,
            )
        });
        self.open.push(OpenSubckt { name, top });
        Ok(())
    }

    fn ends(&mut self, tokens: &[String]) -> Result<(), String> {
        let subckt = self.open.pop().ok_or("`.ends` without `.subckt`")?;
        if let Some(name) = tokens.get(1)
            && !name.eq_ignore_ascii_case(&subckt.name)
        {
            return Err(format!("`.ends {name}` closes `.subckt {}`", subckt.name));
        }
        if let Some((kind, lines, encrypted)) = subckt.top {
            self.lib.definitions.push(Definition {
                name: subckt.name,
                kind,
                text: join(&lines),
                section: self.section.clone(),
                encrypted,
                conditional: self.conditions > 0,
            });
        }
        Ok(())
    }

    fn model(&mut self, statement: &Statement, tokens: &[String]) -> Result<(), String> {
        let name = tokens.get(1).cloned().ok_or("`.model` without a name")?;
        let model_type = tokens
            .get(2)
            .map(|t| t.split('(').next().unwrap_or_default().to_ascii_lowercase())
            .unwrap_or_default();
        self.push(statement, name, DefinitionKind::Model { model_type });
        Ok(())
    }

    fn param(&mut self, tokens: &[String]) -> Result<(), String> {
        for assignment in param_assignments(&tokens[1..]) {
            let Assignment { target, value } = &assignment;
            if value.ends_with(|c| OPERATORS.contains(c)) {
                return Err(format!(
                    "the value of `.param {target}` ends with an operator: `{value}`"
                ));
            }
            self.lib.definitions.push(Definition {
                name: assignment.name().to_string(),
                kind: DefinitionKind::Param,
                text: format!(".param {target}={value}\n"),
                section: self.section.clone(),
                encrypted: false,
                conditional: self.conditions > 0,
            });
        }
        Ok(())
    }

    fn func(&mut self, statement: &Statement, tokens: &[String]) -> Result<(), String> {
        let name = tokens
            .get(1)
            .and_then(|t| t.split('(').next())
            .filter(|n| !n.is_empty())
            .ok_or("`.func` without a name")?
            .to_string();
        self.push(statement, name, DefinitionKind::Func);
        Ok(())
    }

    fn push(&mut self, statement: &Statement, name: String, kind: DefinitionKind) {
        self.lib.definitions.push(Definition {
            name,
            kind,
            text: join(statement.own_lines()),
            section: self.section.clone(),
            encrypted: false,
            conditional: self.conditions > 0,
        });
    }

    fn include(&mut self, path: &str, section: Option<String>, pspice: bool) {
        self.lib.includes.push(Include {
            path: unquote(path).to_string(),
            section,
            within: self.section.clone(),
            pspice,
            subckt: self.open.first().map(|subckt| subckt.name.clone()),
            conditional: self.conditions > 0,
        });
    }

    /// `.lib`: the start of a section, or an include.
    fn dot_lib(&mut self, tokens: &[String], scope: &HintScope) -> Result<(), String> {
        match &tokens[1..] {
            [name] if self.has_sections && self.section.is_none() => {
                self.section = Some(name.clone());
                self.lib.sections.push(name.clone());
            }
            [path] => {
                self.include(path, None, true);
                self.lib.hint(Dialect::Pspice, ".LIB file", scope);
            }
            [path, name] => self.include(path, Some(name.clone()), false),
            _ => return Err("expected `.lib file [section]` or `.lib section`".into()),
        }
        Ok(())
    }
}

impl SpiceLib {
    /// Parses the text of a SPICE library.
    ///
    /// # Errors
    ///
    /// If a statement is malformed.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let statements = statements(text);
        // A single-argument `.lib` starts a section if the file ends sections with `.endl`, and
        // includes a file (PSpice) otherwise.
        let has_sections = statements
            .iter()
            .any(|s| keyword(&s.text).eq_ignore_ascii_case(".endl"));
        let mut parser = Parser {
            lib: SpiceLib::default(),
            open: Vec::new(),
            section: None,
            has_sections,
            conditions: 0,
        };
        for statement in &statements {
            parser
                .statement(statement)
                .map_err(|message| Error::new(format!("line {}: {message}", statement.line)))?;
        }
        if let Some(subckt) = parser.open.first() {
            return Err(Error::new(format!(
                "`.subckt {}` is not closed with `.ends`",
                subckt.name
            )));
        }
        Ok(parser.lib)
    }

    fn hint(&mut self, dialect: Dialect, what: &'static str, scope: &HintScope) {
        if !self.hints.iter().any(|hint| {
            hint.what == what
                && hint.section == scope.section
                && hint.definition == scope.definition
        }) {
            self.hints.push(DialectHint {
                dialect,
                what,
                line: scope.line,
                section: scope.section.clone(),
                definition: scope.definition.clone(),
            });
        }
    }

    /// Constructs that ngspice reads only in a compatibility mode (checked with ngspice 44.2; the
    /// PSpice functions are translated only inside `.subckt`, where vendor models put them).
    fn collect_hints(&mut self, text: &str, scope: &HintScope) {
        let text = text.to_ascii_lowercase();
        // The condition of ngspice's `.if (...)` is not a call (`.elseif` does not look like one).
        let text = text.strip_prefix(".if").unwrap_or(&text);
        for (function, what) in [("if", "IF("), ("stp", "STP(")] {
            if calls(text, function) {
                self.hint(Dialect::Pspice, what, scope);
            }
        }
        if calls_limit(text) {
            self.hint(Dialect::Pspice, LIMIT, scope);
        }
        for (op, what) in [('&', "&"), ('|', "|")] {
            if single(text, op) {
                self.hint(Dialect::Pspice, what, scope);
            }
        }
        for (function, what) in [("uplim", "uplim("), ("dnlim", "dnlim(")] {
            if calls(text, function) {
                self.hint(Dialect::Ltspice, what, scope);
            }
        }
    }

    /// The `.subckt` or `.model` named `name` outside any section (case-insensitively, like SPICE).
    #[cfg(test)]
    pub fn find(&self, name: &str) -> Option<&Definition> {
        (self.find_subckt(name, None)).or_else(|| self.find_model(name, None))
    }

    /// The `.subckt` named `name` in `section` (`None`: outside any section). A `.model` may have the same
    /// name: ngspice tells them apart by the element.
    pub fn find_subckt(&self, name: &str, section: Option<&str>) -> Option<&Definition> {
        self.named(name, section)
            .find(|d| matches!(d.kind, DefinitionKind::Subckt { .. }))
    }

    /// The `.model` named `name` in `section` (`None`: outside any section).
    pub fn find_model(&self, name: &str, section: Option<&str>) -> Option<&Definition> {
        self.named(name, section)
            .find(|d| matches!(d.kind, DefinitionKind::Model { .. }))
    }

    /// The definitions of any kind named `name` in `section` (`None`: outside any section).
    pub fn named(&self, name: &str, section: Option<&str>) -> impl Iterator<Item = &Definition> {
        self.definitions(section)
            .filter(move |d| d.name.eq_ignore_ascii_case(name))
    }

    /// The definitions in `section` (`None`: outside any section).
    pub fn definitions(&self, section: Option<&str>) -> impl Iterator<Item = &Definition> {
        self.definitions
            .iter()
            .filter(move |d| same_section(d.section.as_deref(), section))
    }

    /// The includes in `section` (`None`: outside any section).
    pub fn includes(&self, section: Option<&str>) -> impl Iterator<Item = &Include> {
        self.includes
            .iter()
            .filter(move |i| same_section(i.within.as_deref(), section))
    }
}

/// The hint for PSpice's `LIMIT(x, lo, hi)`.
pub(crate) const LIMIT: &str = "LIMIT(";

/// Whether `text` (definitions or the arguments of an element) calls PSpice's `LIMIT(x, lo, hi)`
/// without defining a `.func limit`. Outside its PSpice mode, ngspice 44.2 evaluates it without an
/// error to 0 in the expression of a source, and to a random value in a `.param` or `{...}`:
/// its own `limit(nominal, variation)`, with two arguments, is a random function.
pub fn misreads_limit(text: &str) -> bool {
    !defines_limit(text)
        && statements(text)
            .iter()
            .any(|statement| calls_limit(&statement.text.to_ascii_lowercase()))
}

/// Whether `text` has a `.func limit`, at any level.
pub fn defines_limit(text: &str) -> bool {
    statements(text).iter().any(|statement| {
        let tokens = tokenize(&statement.text);
        tokens
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case(".func"))
            && tokens
                .get(1)
                .and_then(|t| t.split('(').next())
                .is_some_and(|name| name.eq_ignore_ascii_case("limit"))
    })
}

/// Whether `name` is `gnd` in any case, which ngspice reads as the ground (node 0) everywhere, even as
/// a port of a `.subckt`.
pub fn is_gnd(name: &str) -> bool {
    name.eq_ignore_ascii_case("gnd")
}

/// The starts of the lines whose case ngspice 44.2 keeps, as it reads them as commands (`inp_read` in
/// `inpcom.c`), of those that are also elements. The others (`source`, `shell`, `write`, ...) do not
/// make a valid element.
const CASE_KEPT: [&str; 4] = ["cd ", "codemodel", "echo", "load"];

/// The names of the elements in `text` whose node `GND` is not the ground: ngspice looks for `gnd` in
/// lowercase, but keeps the case of a line that starts like a command, such as that of a
/// capacitor `CD`. The node is then `gnd`, which nothing else is connected to, without an error.
/// Continuation lines are not affected, nor is `gnd` in lowercase.
pub fn floating_gnd_elements(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| strip_comment(line).trim_start())
        .filter(|line| {
            let line = line.to_ascii_lowercase();
            CASE_KEPT.iter().any(|start| line.starts_with(start))
        })
        .filter(|line| {
            line.split(|c: char| c.is_whitespace() || "(),".contains(c))
                .any(|token| is_gnd(token) && token != "gnd")
        })
        .map(|line| keyword(line).to_string())
        .collect()
}

/// An `X` element in a model that connects a port named `GND` of another `.subckt` to a node other
/// than the ground, which ngspice ignores ([`is_gnd`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerGndPort {
    /// The `.subckt` the element is in.
    pub within: String,
    pub element: String,
    /// The `.subckt` with the port.
    pub subcircuit: String,
    pub node: String,
    /// The index of the port of the model that the node is, if it is one: the element is correct if
    /// that port is on the ground.
    pub port: Option<usize>,
}

/// The [`InnerGndPort`]s of the `.subckt` `name` and of those it uses, as far as they are in
/// `definitions`.
pub fn inner_gnd_ports<'a>(
    name: &str,
    definitions: impl IntoIterator<Item = &'a Definition>,
) -> Vec<InnerGndPort> {
    let bodies: Vec<Body> = definitions
        .into_iter()
        .filter(|d| matches!(d.kind, DefinitionKind::Subckt { .. }) && !d.encrypted)
        .flat_map(|d| Body::read(&d.text))
        .collect();
    let Some(body) = Body::find(&[&bodies], name) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for port in body.inner_gnd_ports(&[&bodies], &mut Vec::new()) {
        if !found.contains(&port) {
            found.push(port);
        }
    }
    found
}

/// The `X` elements of a `.subckt`.
struct Body {
    name: String,
    ports: Vec<String>,
    /// The name, the nodes and the subcircuit of each.
    instances: Vec<(String, Vec<String>, String)>,
    /// The `.subckt`s defined in it.
    nested: Vec<Body>,
}

impl Body {
    /// The `.subckt`s in `text`.
    fn read(text: &str) -> Vec<Body> {
        // The last one holds what is outside.
        let mut open = vec![Body::new(String::new(), Vec::new())];
        for statement in statements(text) {
            let tokens = tokenize(&statement.text);
            let first = tokens.first().map_or("", String::as_str);
            match first.to_ascii_lowercase().as_str() {
                ".subckt" => {
                    let name = tokens.get(1).cloned().unwrap_or_default();
                    let ports = match subckt_header(tokens.get(2..).unwrap_or_default()) {
                        DefinitionKind::Subckt { ports, .. } => ports,
                        _ => Vec::new(),
                    };
                    open.push(Body::new(name, ports));
                }
                ".ends" if open.len() > 1 => {
                    let body = open.pop().expect("more than one is open");
                    open.last_mut().expect("one is left").nested.push(body);
                }
                keyword if keyword.starts_with('x') => {
                    let names = &tokens[1..1 + first_param(&tokens[1..])];
                    let mut nodes: Vec<String> = (names.iter())
                        .flat_map(|token| node_names(token))
                        .map(str::to_string)
                        .collect();
                    if let Some(subcircuit) = nodes.pop() {
                        let body = open.last_mut().expect("one is always open");
                        (body.instances).push((first.to_string(), nodes, subcircuit));
                    }
                }
                _ => {}
            }
        }
        open.swap_remove(0).nested
    }

    fn new(name: String, ports: Vec<String>) -> Self {
        Body {
            name,
            ports,
            instances: Vec::new(),
            nested: Vec::new(),
        }
    }

    /// The `.subckt` `name` in `scopes`, the innermost last.
    fn find<'a>(scopes: &[&'a [Body]], name: &str) -> Option<&'a Body> {
        (scopes.iter().rev())
            .find_map(|bodies| bodies.iter().find(|b| b.name.eq_ignore_ascii_case(name)))
    }

    /// See [`inner_gnd_ports`]. `users` are the names of the `.subckt`s using this one.
    fn inner_gnd_ports<'a>(
        &'a self,
        scopes: &[&'a [Body]],
        users: &mut Vec<&'a str>,
    ) -> Vec<InnerGndPort> {
        let mut found = Vec::new();
        if users
            .iter()
            .any(|user| user.eq_ignore_ascii_case(&self.name))
        {
            return found;
        }
        users.push(&self.name);
        let mut scopes = scopes.to_vec();
        scopes.push(&self.nested);
        for (element, nodes, subcircuit) in &self.instances {
            let Some(used) = Body::find(&scopes, subcircuit) else {
                continue;
            };
            // Not understood, or an error of ngspice.
            if used.ports.len() != nodes.len() {
                continue;
            }
            let own = (used.ports.iter().zip(nodes))
                .filter(|(port, node)| is_gnd(port) && !is_ground(node))
                .map(|(_, node)| InnerGndPort {
                    within: self.name.clone(),
                    element: element.clone(),
                    subcircuit: used.name.clone(),
                    node: node.clone(),
                    port: self.port(node),
                });
            found.extend(own);
            for inner in used.inner_gnd_ports(&scopes, users) {
                match inner.port.map(|port| &nodes[port]) {
                    Some(node) if is_ground(node) => {}
                    Some(node) => found.push(InnerGndPort {
                        port: self.port(node),
                        ..inner
                    }),
                    None => found.push(inner),
                }
            }
        }
        users.pop();
        found
    }

    fn port(&self, node: &str) -> Option<usize> {
        (self.ports.iter()).position(|port| port.eq_ignore_ascii_case(node))
    }
}

/// Whether the node `name` is the ground.
fn is_ground(name: &str) -> bool {
    name == "0" || is_gnd(name)
}

/// The name of the subcircuit and the names of the parameters in `args`, the arguments of an `X`
/// element after its nodes (`NAME [PARAMS:] a=1 b={2 * k}`). `None` without a name.
pub fn instance_args(args: &str) -> Option<(String, Vec<String>)> {
    let tokens = tokenize(args);
    let (names, params) = tokens.split_at(first_param(&tokens));
    let name = names.last()?.clone();
    let params = params
        .iter()
        .map(|token| without_params_keyword(token).unwrap_or(token))
        .filter_map(|token| token.split_once('='))
        .map(|(name, _)| name.to_string())
        .collect();
    Some((name, params))
}

/// The number of `tokens`, the arguments of an `X` element, before `PARAMS:` or the first `a=1`: the
/// nodes and, as the last one, the name of the subcircuit.
fn first_param(tokens: &[String]) -> usize {
    (tokens.iter())
        .position(|token| token.contains('=') || without_params_keyword(token).is_some())
        .unwrap_or(tokens.len())
}

/// What follows `PARAMS:` in `token`, if it starts with it (`PARAMS:a=1` without a space).
fn without_params_keyword(token: &str) -> Option<&str> {
    let (start, rest) = token.split_at_checked(7)?;
    start.eq_ignore_ascii_case("params:").then_some(rest)
}

/// A `.model` statement (the text of a [`Definition`]) on one line, without comments, whose parameters can
/// be read and set. ngspice reads the last of several values of a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStatement {
    text: String,
    name: Range<usize>,
    model_type: Range<usize>,
    /// The ranges of the name and of the value of each `name=value`.
    params: Vec<(Range<usize>, Range<usize>)>,
    /// Where a parameter is added: before the first `)`, as ngspice 44.2 ignores those after it for some
    /// types (`VDMOS(...) Vto=1`), or at the end.
    end: usize,
}

impl ModelStatement {
    /// Reads `text`. `None` if it does not start with a `.model` with a name and a type.
    pub fn parse(text: &str) -> Option<Self> {
        let text = statements(text).into_iter().next()?.text;
        let mut words = Words { text: &text, at: 0 };
        let keyword = words.word("=(),")?;
        if !text[keyword].eq_ignore_ascii_case(".model") {
            return None;
        }
        let name = words.word("")?;
        let model_type = words.word("(")?;
        let mut params = Vec::new();
        while let Some(param) = words.word("=(),") {
            if words.skip("=") {
                let Some(value) = words.word("(),") else {
                    break;
                };
                params.push((param, value));
            }
        }
        let end = words.first_closed(name.end).unwrap_or(text.len());
        let end = text[..end].trim_end().len();
        Some(ModelStatement {
            name,
            model_type,
            params,
            end,
            text,
        })
    }

    /// The statement, without a line break at the end.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The parameters set, with their values as written.
    pub fn params(&self) -> impl DoubleEndedIterator<Item = (&str, &str)> {
        (self.params.iter())
            .map(|(name, value)| (&self.text[name.clone()], &self.text[value.clone()]))
    }

    /// The value of the parameter `name` (case-insensitively), as written.
    pub fn param(&self, name: &str) -> Option<&str> {
        (self.params().rev())
            .find(|(param, _)| param.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// The statement with the parameter `name` set to `value`, one token: replaced wherever it is
    /// set (case-insensitively), or else added.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "what `parse` needs is before the parameters"
    )]
    pub fn with_param(&self, name: &str, value: &str) -> Self {
        let mut text = self.text.clone();
        let mut found = false;
        for (param, range) in self.params.iter().rev() {
            if self.text[param.clone()].eq_ignore_ascii_case(name) {
                text.replace_range(range.clone(), value);
                found = true;
            }
        }
        if !found {
            let space = if text[..self.end].ends_with('(') {
                ""
            } else {
                " "
            };
            text.insert_str(self.end, &format!("{space}{name}={value}"));
        }
        ModelStatement::parse(&text).expect("the keyword, the name and the type stay")
    }

    /// The statement with the name `name`.
    ///
    /// # Panics
    ///
    /// If `name` is not one word.
    #[must_use]
    pub fn with_name(&self, name: &str) -> Self {
        assert!(
            !name.is_empty() && !name.contains(char::is_whitespace),
            "the name of a model is one word: {name:?}"
        );
        let mut text = self.text.clone();
        text.replace_range(self.name.clone(), name);
        ModelStatement::parse(&text).expect("the keyword and the type stay")
    }

    /// Whether it has something that ngspice reads only in the compatibility mode of a dialect: a
    /// [`DialectHint`], a temperature parameter of PSpice (`T_MEASURED`), which ngspice 44.2
    /// renames in its PSpice mode and ignores with a warning in the others, a switch of PSpice (`VSWITCH`),
    /// or an ideal diode of LTspice (`D(Ron=1 Vfwd=0.4)`), which is a plain diode in the others.
    pub fn needs_dialect(&self) -> bool {
        let is_one_of =
            |word: &str, words: &[&str]| words.iter().any(|w| w.eq_ignore_ascii_case(word));
        let has_param = |names: &[&str]| self.params().any(|(name, _)| is_one_of(name, names));
        let model_type = &self.text[self.model_type.clone()];
        SpiceLib::parse(&self.text).is_ok_and(|lib| !lib.hints.is_empty())
            || is_one_of(model_type, &PSPICE_SWITCHES)
            || has_param(&PSPICE_TEMPERATURES)
            || (model_type.eq_ignore_ascii_case("d") && has_param(&LTSPICE_IDEAL_DIODE))
    }
}

/// The types of PSpice's `.model` that ngspice translates.
const PSPICE_SWITCHES: [&str; 2] = ["vswitch", "iswitch"];

/// The parameters that make a diode of LTspice an ideal one, each on its own.
const LTSPICE_IDEAL_DIODE: [&str; 9] = [
    "ron",
    "roff",
    "vfwd",
    "vrev",
    "rrev",
    "ilimit",
    "revilimit",
    "epsilon",
    "revepsilon",
];

/// The temperature parameters of PSpice's `.model`.
const PSPICE_TEMPERATURES: [&str; 4] = ["t_abs", "t_measured", "t_rel_global", "t_rel_local"];

/// The words of a statement, with their places.
struct Words<'a> {
    text: &'a str,
    at: usize,
}

impl Words<'_> {
    /// The next word, which ends at whitespace or one of `separators` outside braces, brackets and
    /// quotes. Parentheses and commas before it are skipped.
    fn word(&mut self, separators: &str) -> Option<Range<usize>> {
        let is_space = |c: char| c.is_whitespace() || "(),".contains(c);
        self.at += self.text[self.at..].find(|c| !is_space(c))?;
        let start = self.at;
        let mut nesting = Nesting::default();
        let end = (self.text[start..].char_indices())
            .find(|&(_, c)| nesting.is_outside(c) && (c.is_whitespace() || separators.contains(c)))
            .map_or(self.text.len(), |(i, _)| start + i);
        // A separator that starts a word, such as a stray `=`, is a word.
        self.at = if end == start { start + 1 } else { end };
        Some(start..self.at)
    }

    /// Skips `text` after any whitespace, if it follows.
    fn skip(&mut self, text: &str) -> bool {
        let rest = self.text[self.at..].trim_start();
        let found = rest.starts_with(text);
        if found {
            self.at = self.text.len() - rest.len() + text.len();
        }
        found
    }

    /// The first `)` after `start` outside braces, brackets and quotes.
    fn first_closed(&self, start: usize) -> Option<usize> {
        let mut nesting = Nesting::default();
        (self.text[start..].char_indices())
            .find(|&(_, c)| nesting.is_outside(c) && c == ')')
            .map(|(i, _)| start + i)
    }
}

/// Whether a character is outside `{...}`, `[...]` and quotes, reading them in order.
#[derive(Default)]
struct Nesting {
    depth: usize,
    quote: Option<char>,
}

impl Nesting {
    /// Reads `c`; false for the delimiters too.
    fn is_outside(&mut self, c: char) -> bool {
        match (self.quote, c) {
            (Some(quote), _) => {
                if c == quote {
                    self.quote = None;
                }
                return false;
            }
            (None, '\'' | '"') => self.quote = Some(c),
            (None, '{' | '[') => self.depth += 1,
            (None, '}' | ']') => {
                self.depth = self.depth.saturating_sub(1);
                return false;
            }
            (None, _) => {}
        }
        self.depth == 0 && self.quote.is_none()
    }
}

/// The parameters of XSPICE code models that name a file, by model type (lowercase). ngspice opens
/// these files relative to the directory it runs in, not to the library.
pub const FILE_PARAMS: &[(&str, &str)] = &[
    ("d_state", "state_file"),
    ("d_source", "input_file"),
    ("d_process", "process_file"),
    ("d_cosim", "simulation"),
    ("filesource", "file"),
    ("table2d", "file"),
    ("table3d", "file"),
];

/// A file named by a parameter of a code model ([`FILE_PARAMS`]) in a `.model` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    /// The name of the `.model`.
    pub model: String,
    /// The model type, lowercase (`d_state`).
    pub model_type: &'static str,
    pub param: &'static str,
    /// The path, as written (without quotes).
    pub path: String,
    /// The value in the text searched, with its quotes.
    pub range: std::ops::Range<usize>,
}

/// A path as written in a SPICE netlist, a `Sim.Library` field or a command of ngspice: with `/` as
/// the separator on Windows, as KiCad writes paths and since ngspice reads `\\` in commands as an
/// escape.
pub fn spice_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// The files named by code models in `text` (a definition, including the `.model` statements
/// nested in a `.subckt`).
pub fn file_refs(text: &str) -> Vec<FileRef> {
    let mut refs = Vec::new();
    for statement in statements(text) {
        if statement.encrypted {
            continue;
        }
        let tokens = tokenize(&statement.text);
        if !tokens
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case(".model"))
        {
            continue;
        }
        let (Some(model), Some(model_type)) = (tokens.get(1), tokens.get(2)) else {
            continue;
        };
        let model_type = model_type.split('(').next().unwrap_or_default();
        for &(file_type, param) in FILE_PARAMS {
            if !model_type.eq_ignore_ascii_case(file_type) {
                continue;
            }
            for line in statement.own_lines() {
                if is_comment_line(line) {
                    continue;
                }
                let offset = line.as_ptr() as usize - text.as_ptr() as usize;
                for (path, range) in param_values(strip_comment(line), param) {
                    refs.push(FileRef {
                        model: model.clone(),
                        model_type: file_type,
                        param,
                        path,
                        range: range.start + offset..range.end + offset,
                    });
                }
            }
        }
    }
    refs
}

/// The values of `param = value` in a line: the value without quotes, and its range with them.
fn param_values(line: &str, param: &str) -> Vec<(String, std::ops::Range<usize>)> {
    let lower = line.to_ascii_lowercase();
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut values = Vec::new();
    for (start, _) in lower.match_indices(param) {
        if lower[..start].ends_with(is_name) {
            continue;
        }
        let after = &line[start + param.len()..];
        let Some(rest) = after.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = rest.trim_start();
        let begin = line.len() - value.len();
        let (path, len) = match value.chars().next() {
            Some(q @ ('"' | '\'')) => match value[1..].find(q) {
                Some(end) => (&value[1..end + 1], end + 2),
                None => continue,
            },
            _ => {
                let end = value
                    .find(|c: char| c.is_whitespace() || c == ')' || c == ',')
                    .unwrap_or(value.len());
                (&value[..end], end)
            }
        };
        if !path.is_empty() {
            values.push((path.to_string(), begin..begin + len));
        }
    }
    values
}

/// Whether two sections (`None`: outside any section) are the same, case-insensitively.
pub(crate) fn same_section(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// Groups the lines into statements.
fn statements(text: &str) -> Vec<Statement<'_>> {
    let mut statements: Vec<Statement> = Vec::new();
    let mut encrypted = false;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if encrypted || upper.starts_with("$CDNENCSTART") {
            match statements.last_mut() {
                Some(last) if encrypted => last.lines.push(line),
                _ => statements.push(Statement {
                    text: String::new(),
                    lines: vec![line],
                    line: index + 1,
                    encrypted: true,
                }),
            }
            encrypted = !upper.starts_with("$CDNENCFINISH");
            continue;
        }
        let content = strip_comment(line).trim();
        if is_comment_line(line) || content.is_empty() {
            if let Some(last) = statements.last_mut() {
                last.lines.push(line);
            }
            continue;
        }
        if let Some(rest) = content.strip_prefix('+')
            && let Some(last) = statements.last_mut().filter(|s| !s.encrypted)
        {
            last.text.push(' ');
            last.text.push_str(rest);
            last.lines.push(line);
            continue;
        }
        statements.push(Statement {
            text: content.to_string(),
            lines: vec![line],
            line: index + 1,
            encrypted: false,
        });
    }
    statements
}

/// Whether `line` has nothing but a comment, or is empty.
pub fn is_comment_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('*') || strip_comment(trimmed).trim().is_empty()
}

/// Removes an inline comment: `;`, `//`, or a `$` after whitespace and followed by whitespace
/// (ngspice's `$` comment; `$G_DPWR` is a node name in PSpice and stays). As for tokens,
/// `{...}`, `'...'` and `"..."` are not searched (`.include "a;b.lib"`).
pub fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'{') => depth += 1,
            (None, b'}') => depth = depth.saturating_sub(1),
            (None, _) if depth > 0 => {}
            (None, b';') => return &line[..i],
            (None, b'/') if bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            (None, b'$')
                if (i == 0 || bytes[i - 1].is_ascii_whitespace())
                    && bytes
                        .get(i + 1)
                        .is_none_or(|next| next.is_ascii_whitespace()) =>
            {
                return &line[..i];
            }
            (None, _) => {}
        }
    }
    line
}

fn keyword(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default()
}

/// Splits a statement into tokens: whitespace separates them, except inside `{...}`, `'...'`
/// and `"..."`; `name = value` is joined into `name=value`.
fn tokenize(text: &str) -> Vec<String> {
    let mut raw: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                current.push(c);
            }
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                current.push(c);
            }
            (None, '{') => {
                depth += 1;
                current.push(c);
            }
            (None, '}') => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            (None, c) if c.is_whitespace() && depth == 0 => {
                if !current.is_empty() {
                    raw.push(std::mem::take(&mut current));
                }
            }
            (None, c) => current.push(c),
        }
    }
    if !current.is_empty() {
        raw.push(current);
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut join_next = false;
    for token in raw {
        if (join_next || token.starts_with('='))
            && let Some(last) = tokens.last_mut()
        {
            last.push_str(&token);
            join_next = token == "=" || (token.ends_with('=') && !token.contains("=="));
            continue;
        }
        join_next = token.ends_with('=') && !token.ends_with("==");
        tokens.push(token);
    }
    tokens
}

/// The characters of the operators in an expression.
const OPERATORS: &str = "+-*/^<>=!&|?:";

/// An assignment of a `.param` statement.
struct Assignment {
    /// The name of the parameter, or of a function with its arguments (`f(a, b)`).
    target: String,
    /// The value, as written but for the whitespace.
    value: String,
}

impl Assignment {
    fn new(token: &str) -> Option<Self> {
        let (target, value) = token.split_once('=')?;
        let name = target.split('(').next().unwrap_or_default();
        // Not the comparisons `a>=b`, `a!=b` and `a==b`.
        let is_name = !name.is_empty()
            && !name.contains(|c: char| OPERATORS.contains(c) || ",(){}'\"".contains(c));
        let is_target = is_name && (name == target || target.ends_with(')'));
        (is_target && !value.starts_with('=')).then(|| Assignment {
            target: target.to_string(),
            value: value.to_string(),
        })
    }

    fn name(&self) -> &str {
        self.target.split('(').next().unwrap_or_default()
    }

    fn is_function(&self) -> bool {
        self.target.contains('(')
    }
}

/// The assignments in the tokens after `.param`. As in ngspice, the value of one goes on to the next
/// (`a = 1k + 2k b = 3`), and a comma may separate them.
fn param_assignments(tokens: &[String]) -> Vec<Assignment> {
    let mut assignments: Vec<Assignment> = Vec::new();
    // The tokens before the first assignment: the start of `f(a, b) = ...`.
    let mut start = String::new();
    for token in tokens {
        if assignments.is_empty() {
            start.push_str(token);
            if let Some(assignment) = Assignment::new(&start).or_else(|| Assignment::new(token)) {
                assignments.push(assignment);
            } else {
                start.push(' ');
            }
        } else if let Some(assignment) = Assignment::new(token) {
            assignments.push(assignment);
        } else if let Some(last) = assignments.last_mut() {
            last.value.push(' ');
            last.value.push_str(token);
        }
    }
    for assignment in &mut assignments {
        let value = assignment
            .value
            .trim_end_matches(|c: char| c == ',' || c.is_whitespace());
        assignment.value.truncate(value.len());
    }
    assignments
}

/// Whether the text of `definition` uses `other`, as ngspice reads it: a `.subckt` as that of an `X` element, a
/// `.param` or `.func` in a value or an expression, and not as a node, the name of a parameter that is set, or a
/// name that `definition` defines itself. For a `.model`, any word counts.
pub fn uses(definition: &Definition, other: &Definition) -> bool {
    let is_other = |name: &str| name.eq_ignore_ascii_case(&other.name);
    let mut own: Vec<String> = definition.instance_params().unwrap_or_default();
    let is_subckt = matches!(other.kind, DefinitionKind::Subckt { .. });
    let mut used = false;
    for (i, statement) in statements(&definition.text).iter().enumerate() {
        let tokens = tokenize(&statement.text);
        let first = tokens
            .first()
            .map_or("", String::as_str)
            .to_ascii_lowercase();
        if i > 0 && first == ".subckt" && is_subckt {
            own.extend(tokens.get(1).cloned());
        }
        if first == ".func" || matches!(definition.kind, DefinitionKind::Func) {
            let args = (statement.text.split_once('('))
                .and_then(|(_, rest)| rest.split_once(')'))
                .map_or("", |(args, _)| args);
            own.extend(args.split(',').map(|arg| arg.trim().to_string()));
        }
        used |= match other.kind {
            DefinitionKind::Subckt { .. } => {
                first.starts_with('x') && {
                    let names = &tokens[1..1 + first_param(&tokens[1..])];
                    (names
                        .iter()
                        .rev()
                        .flat_map(|token| node_names(token).last()))
                    .next()
                    .is_some_and(is_other)
                }
            }
            DefinitionKind::Model { .. } => (statement
                .text
                .split(|c: char| c.is_whitespace() || "(),={}'\"".contains(c)))
            .any(is_other),
            DefinitionKind::Param | DefinitionKind::Func => {
                let values = &tokens[value_start(&first, &tokens).min(tokens.len())..];
                expression_names(&values.join(" "))
                    .into_iter()
                    .any(is_other)
            }
        };
    }
    used && !own.iter().any(|name| is_other(name))
}

/// The index of the first of the `tokens` of a statement, which starts with `first`, that may be a value: after the
/// name and the nodes of an element, as far as their number is known.
fn value_start(first: &str, tokens: &[String]) -> usize {
    let nodes = match first.chars().next() {
        Some('.') => {
            return match first {
                // The name and the ports.
                ".subckt" => 2 + first_param(tokens.get(2..).unwrap_or_default()),
                _ => 1,
            };
        }
        Some('x') => return 1 + first_param(&tokens[1..]),
        Some('r' | 'c' | 'l' | 'v' | 'i' | 'b' | 'd' | 'e' | 'f' | 'g' | 'h' | 'k' | 'w') => 2,
        Some('q' | 'j' | 'z' | 'u') => 3,
        Some('m' | 's' | 't' | 'o') => 4,
        _ => 0,
    };
    let mut names = 0;
    for (i, token) in tokens.iter().enumerate().skip(1) {
        if names >= nodes {
            return i;
        }
        names += node_names(token).count();
    }
    tokens.len()
}

/// The names in values and expressions, without those that are set (`name=1`) and those in `v(...)` and `i(...)`.
fn expression_names(text: &str) -> Vec<&str> {
    let is_separator =
        |c: char| c.is_whitespace() || OPERATORS.contains(c) || "(){}[],'\";~%".contains(c);
    let mut names = Vec::new();
    // For each open parenthesis, whether nodes or sources are in it.
    let mut probes: Vec<bool> = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if is_separator(c) {
            match c {
                '(' => probes.push(false),
                ')' => {
                    probes.pop();
                }
                _ => {}
            }
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (name, after) = rest.split_at(rest.find(is_separator).unwrap_or(rest.len()));
        rest = after;
        if after.starts_with('(') && ["v", "i"].iter().any(|f| name.eq_ignore_ascii_case(f)) {
            probes.push(true);
            rest = &after[1..];
        } else if !probes.contains(&true) {
            let next = after.trim_start();
            if !next.starts_with('=') || next.starts_with("==") {
                names.push(name);
            }
        }
    }
    names
}

/// The names of the nodes in a token of a `.subckt` or `X` line: ngspice reads parentheses and commas around them
/// as spaces.
fn node_names(token: &str) -> impl Iterator<Item = &str> {
    token.split(['(', ')', ',']).filter(|name| !name.is_empty())
}

/// Parses the tokens after `.subckt NAME`.
fn subckt_header(tokens: &[String]) -> DefinitionKind {
    #[derive(PartialEq)]
    enum Part {
        Ports,
        Optional,
        Params,
    }
    let mut part = Part::Ports;
    let mut ports = Vec::new();
    let mut optional_ports = Vec::new();
    let mut params = Vec::new();
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        let mut token = token.as_str();
        for (keyword, next) in [
            ("optional:", Part::Optional),
            ("params:", Part::Params),
            ("text:", Part::Params),
        ] {
            if lower.starts_with(keyword) {
                part = next;
                token = &token[keyword.len()..];
                break;
            }
        }
        if token.is_empty() {
            continue;
        }
        if part == Part::Ports && token.contains('=') {
            part = Part::Params;
        }
        let pair = || {
            let (name, value) = token.split_once('=').unwrap_or((token, ""));
            (name.to_string(), value.to_string())
        };
        match part {
            Part::Ports => ports.extend(node_names(token).map(str::to_string)),
            Part::Optional => optional_ports.push(pair()),
            Part::Params => params.push(pair()),
        }
    }
    DefinitionKind::Subckt {
        ports,
        optional_ports,
        params,
    }
}

fn unquote(text: &str) -> &str {
    text.trim_matches(['"', '\''])
}

/// Whether lowercase `text` calls `function` (`if(`, `if (`), not as part of a longer name.
fn calls(text: &str, function: &str) -> bool {
    call_arguments(text, function).next().is_some()
}

/// The text after the `(` of each call of `function` in lowercase `text`.
fn call_arguments<'a>(text: &'a str, function: &'a str) -> impl Iterator<Item = &'a str> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(function).filter_map(move |(i, _)| {
        if text[..i].ends_with(is_name) {
            return None;
        }
        text[i + function.len()..].trim_start().strip_prefix('(')
    })
}

/// Whether a lowercase statement calls `limit` with three arguments, as PSpice's. The type of a
/// `.model` (XSPICE has a code model `limit`) is not a call.
fn calls_limit(text: &str) -> bool {
    let text = match text.strip_prefix(".model") {
        Some(rest) => rest
            .split_once('(')
            .map_or("", |(_, parameters)| parameters),
        None => text,
    };
    call_arguments(text, "limit").any(|arguments| argument_count(arguments) == 3)
}

/// The number of arguments in `text`, which starts after the `(` of a call.
fn argument_count(text: &str) -> usize {
    let mut depth = 0usize;
    let mut count = 1;
    for c in text.chars() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' if depth == 0 => break,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

/// Whether `text` has `op` not doubled (`&` but not `&&`).
fn single(text: &str, op: char) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).any(|i| {
        chars[i] == op
            && (i == 0 || chars[i - 1] != op)
            && chars.get(i + 1).is_none_or(|&c| c != op)
    })
}

fn join(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Decodes a text file: UTF-8, or Windows-1252 if it is not valid UTF-8 (vendor models often
/// have `µ`, `°` or `Ω` in comments in that encoding).
///
/// # Errors
///
/// If it is UTF-16, which ngspice cannot read (`UTF-8 syntax error in input deck`).
pub fn decode(bytes: Vec<u8>) -> Result<String, Error> {
    // With a byte order mark, or an ASCII character first.
    if matches!(
        bytes.as_slice(),
        [0xff, 0xfe, ..] | [0xfe, 0xff, ..] | [0, _, ..] | [_, 0, ..]
    ) {
        return Err(Error::new(
            "the file is UTF-16 text, which ngspice cannot read; save it as UTF-8",
        ));
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => e.into_bytes().iter().map(|&b| windows_1252(b)).collect(),
    })
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::pairs;

    const LIB: &str = "\
* A test library
.subckt amp in+ in- out params: GAIN=10
+ ROUT=1
* the gain stage
E1 out 0 in+ in- {GAIN}
.subckt inner a b
R1 a b 1k
.ends inner
.model Dlimit D N=0.01
.ends amp

.MODEL D1N4148 D(IS=2.52n RS=0.568
+ N=1.752) ; fitted
.subckt varistor A B threshold=1k
.ends
.include \"other.lib\"
";

    type Header<'a> = (&'a [String], &'a [(String, String)], &'a [(String, String)]);

    fn subckt(def: &Definition) -> Header<'_> {
        match &def.kind {
            DefinitionKind::Subckt {
                ports,
                optional_ports,
                params,
            } => (ports, optional_ports, params),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn test_model_statement() {
        let set = |text: &str| {
            let model = ModelStatement::parse(text).unwrap();
            model
                .with_name("new")
                .with_param("Vto", "2.5")
                .text()
                .to_string()
        };
        assert_eq!(
            set(".model M VDMOS(vto=2.0 Kp=1)\n"),
            ".model new VDMOS(vto=2.5 Kp=1)"
        );
        // Continuation lines, comments and spaces.
        assert_eq!(
            set(".MODEL M VDMOS ( Kp = 1 ; one\n* two\n+ VTO = 2.0 , pchan )"),
            ".MODEL new VDMOS ( Kp = 1  VTO = 2.5 , pchan )"
        );
        // Every one of a repeated parameter, also after `)`.
        assert_eq!(
            set(".model M NMOS(Vto=1 Vto=2) Vto=3"),
            ".model new NMOS(Vto=2.5 Vto=2.5) Vto=2.5"
        );
        // Added inside the parentheses, not to a name it is a part of.
        assert_eq!(
            set(".model M NMOS(Vto2={(1+2) * 3} ) Kp=1"),
            ".model new NMOS(Vto2={(1+2) * 3} Vto=2.5 ) Kp=1"
        );
        assert_eq!(
            set(".model M NMOS level=1"),
            ".model new NMOS level=1 Vto=2.5"
        );
        assert_eq!(set(".model M NMOS()"), ".model new NMOS(Vto=2.5)");
        assert_eq!(set(".model M NMOS"), ".model new NMOS Vto=2.5");
        assert_eq!(
            set(".model M NMOS(a=[0 1] b='x y')"),
            ".model new NMOS(a=[0 1] b='x y' Vto=2.5)"
        );
        // Neither the name nor the type is a parameter.
        assert_eq!(set(".model Vto Vto(Is=1)"), ".model new Vto(Is=1 Vto=2.5)");

        let model = ModelStatement::parse(".model M D(Is = 1n off RS={r*2} is=2n)").unwrap();
        let params: Vec<_> = model.params().collect();
        assert_eq!(params, [("Is", "1n"), ("RS", "{r*2}"), ("is", "2n")]);
        assert_eq!(model.param("IS"), Some("2n"));
        assert_eq!(model.param("off"), None);
        for text in ["", ".model", ".model M", ".subckt a b c\n.ends"] {
            assert_eq!(ModelStatement::parse(text), None, "{text}");
        }
        for text in [".model M D(a=", ".model M D(a==1)", ".model M D(={'"] {
            let _ = ModelStatement::parse(text).unwrap().with_param("x", "1");
        }
    }

    #[test]
    fn test_model_that_needs_its_dialect() {
        let needs = |text: &str| ModelStatement::parse(text).unwrap().needs_dialect();
        assert!(needs(".model M D(Is={IF(1>0,1n,1u)})"));
        assert!(needs(".model M D(Is=1n T_Measured=100)"));
        assert!(!needs(".model M D(Is=1n TNOM=100)"));
        for param in [
            "Ron=1",
            "ROFF=1G",
            "Vfwd=0.4",
            "Vrev=5",
            "Epsilon=0.1",
            "Ilimit=2",
        ] {
            assert!(needs(&format!(".model M D({param})")), "{param}");
        }
        assert!(!needs(".model M VDMOS(Ron=1)"));
        assert!(!needs(".model M SW(Ron=1 Roff=1G)"));
        assert!(needs(".model M vswitch(Ron=1 Von=3)"));
        assert!(needs(".model M ISWITCH (Ron=1 Ion=3)"));
    }

    #[test]
    fn test_definitions() {
        let lib = SpiceLib::parse(LIB).unwrap();
        let names: Vec<_> = lib.definitions.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["amp", "D1N4148", "varistor"]);
        let amp = lib.find("AMP").unwrap();
        let (ports, _, params) = subckt(amp);
        assert_eq!(ports, ["in+", "in-", "out"]);
        assert_eq!(params, pairs(&[("GAIN", "10"), ("ROUT", "1")]));
        assert!(amp.text.starts_with(".subckt amp"));
        assert!(amp.text.ends_with(".ends amp\n"));
        assert!(amp.text.contains(".ends inner"));
        let diode = lib.find("d1n4148").unwrap();
        assert_eq!(
            diode.kind,
            DefinitionKind::Model {
                model_type: "d".into()
            }
        );
        assert_eq!(
            diode.text,
            ".MODEL D1N4148 D(IS=2.52n RS=0.568\n+ N=1.752) ; fitted\n"
        );
        let (ports, _, params) = subckt(lib.find("varistor").unwrap());
        assert_eq!(ports, ["A", "B"]);
        assert_eq!(params, pairs(&[("threshold", "1k")]));
        assert!(
            lib.find("Dlimit").is_none(),
            "models inside a subcircuit are local"
        );
        assert_eq!(
            lib.includes
                .iter()
                .map(|i| i.path.as_str())
                .collect::<Vec<_>>(),
            ["other.lib"]
        );
        assert!(lib.hints.is_empty());
    }

    #[test]
    fn test_pspice_header() {
        let lib = SpiceLib::parse(
            "*$\n.SUBCKT SUP CTR CTS GND RESET_B SENSE VDD\n+ OPTIONAL: DPWR=$G_DPWR DGND = $G_DGND\n\
             + PARAMS: VTH = {0.5 * 2} TD=1m\n+ TEXT: NAME=\"x y\"\n.ENDS SUP\n",
        )
        .unwrap();
        let (ports, optional, params) = subckt(lib.find("sup").unwrap());
        assert_eq!(ports, ["CTR", "CTS", "GND", "RESET_B", "SENSE", "VDD"]);
        assert_eq!(optional, pairs(&[("DPWR", "$G_DPWR"), ("DGND", "$G_DGND")]));
        assert_eq!(
            params,
            pairs(&[("VTH", "{0.5 * 2}"), ("TD", "1m"), ("NAME", "\"x y\"")])
        );
    }

    #[test]
    fn test_ports_in_parentheses() {
        for header in ["(a b)", "( a, b )", "(a b) params: k=1", "a,b k=1"] {
            let lib = SpiceLib::parse(&format!(".subckt s {header}\n.ends\n")).unwrap();
            assert_eq!(subckt(lib.find("s").unwrap()).0, ["a", "b"], "{header}");
        }
        let lib = SpiceLib::parse(".subckt s (a gnd)\n.ends\n.subckt t a b\nX1 (a, b) s\n.ends\n");
        let found = inner_gnd_ports("t", &lib.unwrap().definitions);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].node.as_str(), found[0].port), ("b", Some(1)));
    }

    #[test]
    fn test_params_funcs_and_comments() {
        let lib = SpiceLib::parse(
            ".PARAM VREF=1.2 VHYS = {VREF/100}\n.FUNC clamp(x) {min(max(x, 0), 1)}\n\
             .subckt s a b $ ngspice comment\n.ends\n",
        )
        .unwrap();
        let kinds: Vec<_> = lib
            .definitions
            .iter()
            .map(|d| (d.name.as_str(), d.text.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("VREF", ".param VREF=1.2\n"),
                ("VHYS", ".param VHYS={VREF/100}\n"),
                ("clamp", ".FUNC clamp(x) {min(max(x, 0), 1)}\n"),
                ("s", ".subckt s a b $ ngspice comment\n.ends\n"),
            ]
        );
        assert_eq!(subckt(lib.find("s").unwrap()).0, ["a", "b"]);
        assert!(
            lib.find("VREF").is_none(),
            "find looks for models and subcircuits only"
        );
    }

    #[test]
    fn test_param_statements() {
        let params = |text: &str| -> Vec<(String, String)> {
            SpiceLib::parse(text)
                .unwrap()
                .definitions
                .into_iter()
                .map(|d| (d.name, d.text))
                .collect()
        };
        for (text, expected) in [
            // ngspice reads the value up to the next assignment, with or without spaces.
            (".param r = 1k + 2k", &[("r", ".param r=1k + 2k\n")][..]),
            (
                ".param y = 1 + 2 x = y * 3\n+ z={y}",
                &[
                    ("y", ".param y=1 + 2\n"),
                    ("x", ".param x=y * 3\n"),
                    ("z", ".param z={y}\n"),
                ],
            ),
            (
                ".param a=1, b = max(a, 2)",
                &[("a", ".param a=1\n"), ("b", ".param b=max(a, 2)\n")],
            ),
            // Comparisons are not assignments.
            (
                ".param x = a >= b ? 1 : 2 y = a == b z = c != d w = a <= b",
                &[
                    ("x", ".param x=a >=b ? 1 : 2\n"),
                    ("y", ".param y=a== b\n"),
                    ("z", ".param z=c !=d\n"),
                    ("w", ".param w=a <=b\n"),
                ],
            ),
            (".param x = y + z==w", &[("x", ".param x=y + z==w\n")]),
            (".param params: x=3", &[("x", ".param x=3\n")]),
            // A function.
            (
                ".param f(a, b) = a * b x = f(2, 3)",
                &[("f", ".param f(a, b)=a * b\n"), ("x", ".param x=f(2, 3)\n")],
            ),
        ] {
            assert_eq!(params(text), pairs(expected), "{text}");
        }
        for text in [
            ".param a=1\n.param x = 1 +",
            ".param a=1\n.param x = 2 * y = 3",
        ] {
            let error = SpiceLib::parse(text).unwrap_err().to_string();
            assert!(
                error.starts_with("line 2: the value of `.param x` ends with an operator"),
                "{error}"
            );
        }
        let lib =
            SpiceLib::parse(".subckt s a b\n.param x = 1 + y >= 2 z = 3\n.param f(a)=a\n.ends")
                .unwrap();
        assert_eq!(
            lib.definitions[0].instance_params(),
            Some(vec!["x".to_string(), "z".to_string()])
        );
    }

    #[test]
    fn test_comment_markers_in_quotes_and_braces() {
        assert_eq!(
            strip_comment(".include \"a;b.lib\" ; c"),
            ".include \"a;b.lib\" "
        );
        assert_eq!(
            strip_comment(".lib 'x // y.lib' // c"),
            ".lib 'x // y.lib' "
        );
        assert_eq!(strip_comment(".param p={a $ b} $ c"), ".param p={a $ b} ");
        assert_eq!(strip_comment("$ c"), "");
        assert_eq!(strip_comment("x1 a $G_DPWR s"), "x1 a $G_DPWR s");
        let lib = SpiceLib::parse(".include \"a;b.lib\"\n").unwrap();
        assert_eq!(lib.includes[0].path, "a;b.lib");
    }

    #[test]
    fn test_includes_and_sections() {
        let lib = SpiceLib::parse(".LIB \"vendor.lib\"\n.lib 'corner.lib' TT\n").unwrap();
        assert_eq!(
            lib.includes,
            vec![
                Include {
                    path: "vendor.lib".into(),
                    section: None,
                    within: None,
                    pspice: true,
                    subckt: None,
                    conditional: false,
                },
                Include {
                    path: "corner.lib".into(),
                    section: Some("TT".into()),
                    within: None,
                    pspice: false,
                    subckt: None,
                    conditional: false,
                },
            ]
        );
        assert_eq!(lib.hints[0].what, ".LIB file");

        let lib = SpiceLib::parse(
            ".lib TT\n.param corner=0\n.model n NMOS\n.include tt.lib\n.endl TT\n.lib FF\n.model n NMOS\n.endl\n",
        )
        .unwrap();
        assert_eq!(lib.sections, ["TT", "FF"]);
        assert!(lib.find("n").is_none());
        assert!(
            lib.find_model("N", Some("ff"))
                .unwrap()
                .section
                .as_deref()
                .is_some_and(|s| s == "FF")
        );
        assert_eq!(lib.includes(Some("tt")).count(), 1);
        assert_eq!(lib.includes(None).count(), 0);
        assert!(lib.hints.is_empty());
    }

    #[test]
    fn test_inner_gnd_ports() {
        let text = ".subckt TOP in ref com\n\
            X1 in mid INNER\nX2 in REF inner PARAMS: a=1\nX3 in 0 INNER\nX4 in gnd INNER\n\
            X5 in com MIDDLE\nX6 in 0 MIDDLE\nX7 in LOCAL\nX8 a b c INNER\nX9 a b UNKNOWN\n\
            .subckt LOCAL a\nX1 a q INNER\n.ends\n.ends\n\
            .subckt MIDDLE a c\nXM a c INNER\nXR a c MIDDLE\n.ends\n\
            .subckt INNER a GND params: a=0\nC1 a GND 1p\n.ends\n";
        let lib = SpiceLib::parse(text).unwrap();
        let found: Vec<_> = inner_gnd_ports("top", &lib.definitions)
            .into_iter()
            .map(|p| (p.within, p.element, p.node, p.port))
            .collect();
        let entry = |within: &str, element: &str, node: &str, port| {
            (
                within.to_string(),
                element.to_string(),
                node.to_string(),
                port,
            )
        };
        assert_eq!(
            found,
            [
                entry("TOP", "X1", "mid", None),
                entry("TOP", "X2", "REF", Some(1)),
                entry("MIDDLE", "XM", "c", Some(2)),
                entry("LOCAL", "X1", "q", None),
            ]
        );
        assert_eq!(inner_gnd_ports("INNER", &lib.definitions), []);
        assert_eq!(inner_gnd_ports("none", &lib.definitions), []);
    }

    /// A node with the name of the subcircuit is not taken for the subcircuit.
    #[test]
    fn test_inner_gnd_ports_with_a_node_named_like_the_subcircuit() {
        for params in ["", " a=1", " PARAMS: a=1", " params:a=1"] {
            let text = format!(
                ".subckt TOP INNER\nX1 INNER mid INNER{params}\n.ends\n\
                 .subckt INNER a GND params: a=0\nC1 a GND 1p\n.ends\n"
            );
            let lib = SpiceLib::parse(&text).unwrap();
            let found = inner_gnd_ports("TOP", &lib.definitions);
            let nodes: Vec<_> = found.iter().map(|port| port.node.as_str()).collect();
            assert_eq!(nodes, ["mid"], "{params:?}");
        }
    }

    #[test]
    fn test_floating_gnd_elements() {
        // Each checked with ngspice 44.2 (`listing e`).
        for line in [
            "CD in GND 4p",
            "  cd in Gnd 4p",
            "CODEMODEL1 in GND 4p",
            "LOAD in GND 1u",
            "ECHO1 out 0 in GND 2",
        ] {
            let text = format!(".subckt P in GND\nR1 in GND 1k\n{line}\n.ends\n");
            let name = line.split_whitespace().next().unwrap();
            assert_eq!(floating_gnd_elements(&text), [name], "{line}");
        }
        for line in [
            "CD in gnd 4p",
            "CD in\n+ GND 4p",
            "CD\tin GND 4p",
            "CDX in GND 4p",
            "CD in GND1 4p",
            "CD in 0 4p ; to GND",
            "* cd GND",
        ] {
            assert_eq!(floating_gnd_elements(line), [""; 0], "{line}");
        }
    }

    #[test]
    fn test_misreads_limit() {
        for text in [
            "E1 b 0 VALUE = { LIMIT(V(a), 0, 1) }",
            "B1 b 0 V = 2 *\n+ limit (V(a, c), min(1, 2), 1)",
            ".subckt s a b\n.param r={Limit(5, 0, 1)}\n.ends",
            ".model d D(is={limit(1, 2, 3)})",
            "V = limit(V(a), 0, 1)",
        ] {
            assert!(misreads_limit(text), "{text}");
        }
        for text in [
            // ngspice's random function.
            ".param r={limit(5k, 10)}",
            // Its own function, and a code model with commas between its parameters.
            ".subckt s a b\n.FUNC LIMIT(x, a, b) {min(max(x, a), b)}\nB1 b 0 V=limit(V(a), 0, 1)\n.ends",
            ".model lim limit(gain=1, out_lower_limit=0, out_upper_limit=1)",
            "B1 b 0 V=uplimit(V(a), 0, 1) + V(limit)",
            "* limit(V(a), 0, 1)\nR1 a b 1k ; limit(1, 2, 3)",
        ] {
            assert!(!misreads_limit(text), "{text}");
        }
    }

    #[test]
    fn test_instance_args() {
        let args = |text: &str| {
            let (name, params) = instance_args(text)?;
            Some((name, params.join(" ")))
        };
        let expected = |name: &str, params: &str| Some((name.to_string(), params.to_string()));
        assert_eq!(args("SUB"), expected("SUB", ""));
        assert_eq!(args("0 SUB A=1 b = { 2 + k }"), expected("SUB", "A b"));
        assert_eq!(args("SUB Params: a=1 b='1 + 2'"), expected("SUB", "a b"));
        assert_eq!(args("SUB PARAMS:a=1"), expected("SUB", "a"));
        assert_eq!(args(""), None);
        assert_eq!(args("a=1"), None);
    }

    #[test]
    fn test_instance_params() {
        let lib = SpiceLib::parse(
            ".subckt s a b\n+ PARAMS: Q=1\n+ RR = 1k\n.param z={rr / 2} w = 3\n\
             .subckt t a b x=1\n.param y=1\n.ends\n.PARAM after=1\n.ends\n\
             .subckt none a b\n.ends\n\
             .subckt locked a b\n$CDNENCSTART\n00\n$CDNENCFINISH\n.ends\n.model d D\n",
        )
        .unwrap();
        let params = |name: &str| lib.find(name).unwrap().instance_params();
        assert_eq!(
            params("s").unwrap().join(" "),
            "Q RR z w after",
            "not those of the nested subcircuit"
        );
        assert_eq!(params("none"), Some(vec![]));
        assert_eq!(params("locked"), None);
        assert_eq!(params("d"), None);
    }

    #[test]
    fn test_hints() {
        let lib = SpiceLib::parse(
            ".subckt s a b\nE1 b 0 VALUE = { IF(V(a) > 1 & V(a) < 2, 1, 0) }\n\
             E2 c 0 VALUE = { LIMIT(V(a), 0, 1) && 1 }\nB1 d 0 V=uplim(V(a), 1, 0.1)\n* IF(x) | y\n.ends\n",
        )
        .unwrap();
        let hints: Vec<_> = lib
            .hints
            .iter()
            .map(|h| (h.dialect, h.what, h.line))
            .collect();
        assert_eq!(
            hints,
            [
                (Dialect::Pspice, "IF(", 2),
                (Dialect::Pspice, "&", 2),
                (Dialect::Pspice, "LIMIT(", 3),
                (Dialect::Ltspice, "uplim(", 4),
            ]
        );
        assert!(!calls("ifx(1)", "if") && !calls("dif(1)", "if") && calls("a+if (1)", "if"));

        // `.if (` is a statement of ngspice, not PSpice's function.
        let hints = |text: &str| SpiceLib::parse(text).unwrap().hints.len();
        assert_eq!(
            hints(
                ".subckt s a b\n.if (x == 1)\nR1 a b 1\n.ELSEIF (x == 2)\nR1 a b 2\n.endif\n.ends"
            ),
            0
        );
        assert_eq!(hints(".IF(x)\n.param y=1\n.endif"), 0);
        assert_eq!(hints(".if (if(x, 1, 0))\n.endif"), 1);
        assert_eq!(hints(".elseif (if(x, 1, 0))\n.endif"), 1);

        // Each definition and section has its own hints; a statement outside them has none.
        let lib = SpiceLib::parse(
            ".subckt a x params: p={IF(1,2,3)}\nE1 x 0 VALUE={IF(V(x)>1,1,0)}\n.ends\n\
             .model b D(is={IF(1,2,3)})\n.lib s\n.func c(x) {IF(x,1,0)}\n.endl\n.param q={IF(1,2,3)}\n",
        )
        .unwrap();
        let hints: Vec<_> = lib
            .hints
            .iter()
            .map(|h| (h.line, h.section.as_deref(), h.definition.as_deref()))
            .collect();
        assert_eq!(
            hints,
            [
                (1, None, Some("a")),
                (4, None, Some("b")),
                (6, Some("s"), Some("c")),
                (8, None, None),
            ]
        );
    }

    #[test]
    fn test_encrypted() {
        let lib = SpiceLib::parse(
            ".subckt s a b\n$CDNENCSTART\n.subckt fake\n0123abcd\n$CDNENCFINISH\n.ends s\n\
             $CDNENCSTART\nffee\n$CDNENCFINISH\n.model d D\n",
        )
        .unwrap();
        let s = lib.find("s").unwrap();
        assert!(s.encrypted);
        assert!(s.text.contains("0123abcd"));
        assert!(!lib.find("d").unwrap().encrypted);
        assert_eq!(lib.encrypted_blocks, 1);
        assert_eq!(lib.definitions.len(), 2);
    }

    #[test]
    fn test_errors() {
        let error = |text: &str| SpiceLib::parse(text).unwrap_err().to_string();
        assert_eq!(
            error(".subckt a x\n.ends b\n"),
            "line 2: `.ends b` closes `.subckt a`"
        );
        assert_eq!(
            error(".subckt a x\n"),
            "`.subckt a` is not closed with `.ends`"
        );
        assert_eq!(error(".ends\n"), "line 1: `.ends` without `.subckt`");
        assert_eq!(error(".endl\n"), "line 1: `.endl` outside a section");
    }

    #[test]
    fn test_vendor_style_fixture() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/models/vsup01.lib"
        );
        let text = decode(std::fs::read(path).unwrap()).unwrap();
        assert!(text.contains("0 \u{b5}s"), "Windows-1252 is decoded");
        let lib = SpiceLib::parse(&text).unwrap();
        let sup = lib.find("vsup01").unwrap();
        let (ports, optional, params) = subckt(sup);
        assert_eq!(ports, ["CTR", "CTS", "GND", "RESET_B", "SENSE", "VDD"]);
        assert!(optional.is_empty());
        assert_eq!(params, pairs(&[("VTH", "0.5"), ("VDDMIN", "0.8")]));
        assert!(sup.text.ends_with(".ENDS VSUP01\n") && !sup.text.contains('\r'));
        let names: Vec<_> = lib.definitions.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["VSUP_RON", "VSUP_DRIVE", "VSUP01", "D_VSUP_ESD"]);
        assert_eq!(lib.includes[0].path, "vsup01_aux.lib");
        assert!(lib.includes[0].pspice);
        let hints: Vec<_> = lib.hints.iter().map(|h| (h.dialect, h.what)).collect();
        assert_eq!(
            hints,
            [
                (Dialect::Pspice, ".LIB file"),
                (Dialect::Pspice, "IF("),
                (Dialect::Pspice, "&")
            ]
        );

        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/models/vsup_unsupported.lib"
        );
        let lib = SpiceLib::parse(&decode(std::fs::read(path).unwrap()).unwrap()).unwrap();
        assert_eq!(subckt(lib.find("VSUP_DIGITAL").unwrap()).1.len(), 2);
        assert!(lib.find("VSUP_LOCKED").unwrap().encrypted);
    }

    #[test]
    fn test_file_refs() {
        let text = "\
.subckt counter clk q
a0 [d] clk [q] state1
.model state1 d_state(state_file = \"count.in\" reset_state=0)
* .model state2 d_state(state_file = \"commented.in\")
.MODEL src FileSource (FILE=wave.txt amploffset=[0])
.model tab table2d (offset=0.0 gain=1
+ file = 'tab le.tbl') ; file=\"comment\"
.model other d_source(state_file=\"x\" profile=\"y\")
.model g filesource(profile=1)
.ends counter
";
        let refs = file_refs(text);
        let found: Vec<_> = refs
            .iter()
            .map(|r| (r.model.as_str(), r.model_type, r.param, r.path.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("state1", "d_state", "state_file", "count.in"),
                ("src", "filesource", "file", "wave.txt"),
                ("tab", "table2d", "file", "tab le.tbl"),
            ]
        );
        let values: Vec<_> = refs.iter().map(|r| &text[r.range.clone()]).collect();
        assert_eq!(values, ["\"count.in\"", "wave.txt", "'tab le.tbl'"]);
    }

    #[test]
    fn test_decode() {
        assert_eq!(decode(b"1\xb5F \x80\r\n".to_vec()).unwrap(), "1µF €\r\n");
        assert_eq!(decode("µ".as_bytes().to_vec()).unwrap(), "µ");
        // CRLF line ends are handled by `str::lines`.
        let lib = SpiceLib::parse(".subckt a x y\r\n.ends a\r\n").unwrap();
        assert_eq!(subckt(lib.find("a").unwrap()).0, ["x", "y"]);
        assert_eq!(lib.find("a").unwrap().text, ".subckt a x y\n.ends a\n");
    }

    #[test]
    fn test_ngbehavior() {
        use Dialect::*;
        assert_eq!(
            Dialect::ngbehavior([(Ngspice, false), (Ngspice, true)]),
            None
        );
        assert_eq!(
            Dialect::ngbehavior([(Ngspice, true), (Pspice, false)]),
            Some("ps")
        );
        assert_eq!(Dialect::ngbehavior([(Pspice, true)]), Some("psa"));
        assert_eq!(Dialect::ngbehavior([(Ltspice, false)]), Some("lt"));
        assert_eq!(
            Dialect::ngbehavior([(Ltspice, false), (Pspice, true), (Ngspice, false)]),
            Some("ltpsa")
        );
    }
}
