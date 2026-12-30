//! Parsing the input of `kicad_part!` and `spice_part!`.

use cuprite_wire_kicad_lib::{
    binding::{BindingField, DEVICE_NAMES, DialectOption, LibraryRef, ModelBinding, SUBCKT_DEVICE},
    deferred::DeferredLibrary,
    part::{CommonOptions, FootprintOption, OptionKey, PartOptions, SpiceOption, SpicePartOptions},
    sim::{
        ModelMode, Value,
        ibis::{IbisField, IbisSource},
    },
    spice_lib::Dialect,
    symbol::ElectricalType,
};
use proc_macro2::{Ident as Ident2, Span, TokenStream, TokenTree};
use syn::{
    Attribute, Ident, LitStr, Token, Visibility, braced, bracketed, parenthesized,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

use crate::external::{self, Named};

/// `#[attrs] vis struct Name`
pub struct Header {
    pub attrs: Vec<Attribute>,
    pub vis: Visibility,
    pub name: Ident,
}

impl Parse for Header {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        let vis: Visibility = input.parse()?;
        input.parse::<Token![struct]>()?;
        let name: Ident = input.parse()?;
        Ok(Header { attrs, vis, name })
    }
}

/// Where something is written, from its first token to its last. A [`Span`] covering several
/// tokens cannot be made on stable Rust (`Span::join` is nightly), so an error over them is
/// given the first and the last.
#[derive(Clone, Copy)]
pub struct Place {
    start: Span,
    end: Span,
}

impl Place {
    fn new(start: Span, end: Span) -> Self {
        Place { start, end }
    }

    /// An error over the place.
    pub fn error(self, message: impl std::fmt::Display) -> syn::Error {
        // `new_spanned` spans the first token to the last.
        let tokens: TokenStream = [self.start, self.end]
            .into_iter()
            .map(|span| TokenTree::from(Ident2::new("x", span)))
            .collect();
        syn::Error::new_spanned(tokens, message)
    }
}

impl From<Span> for Place {
    fn from(span: Span) -> Self {
        Place::new(span, span)
    }
}

/// An option as written: the whole value, and its entries if it is a map or a list.
struct Written {
    key: OptionKey,
    value: Span,
    entries: Vec<Place>,
}

/// Where each option is written, to point errors at it.
#[derive(Default)]
pub struct Spans {
    options: Vec<Written>,
    /// The blocks of the `sim` models.
    models: Vec<Span>,
}

impl Spans {
    /// The place of the `entry`-th entry of the option `key`, else of the whole option; for an
    /// option of a model that is not written, the model's block; else the place of `fallback`,
    /// else `default`.
    pub fn of(
        &self,
        key: OptionKey,
        entry: Option<usize>,
        fallback: OptionKey,
        default: Span,
    ) -> Place {
        let find = |key| self.options.iter().find(|written| written.key == key);
        let model = match key {
            OptionKey::Model { element, .. } => self.models.get(element).copied(),
            // An option of the `ibis` block that is not written: the block.
            OptionKey::Ibis(_) => find(OptionKey::IbisBlock).map(|w| w.value),
            _ => None,
        };
        let written = find(key);
        let entry = written.and_then(|w| w.entries.get(entry?).copied());
        entry
            .or(written.map(|w| w.value.into()))
            .or(model.map(Place::from))
            .or_else(|| find(fallback).map(|w| w.value.into()))
            .unwrap_or(default.into())
    }
}

/// What a key sets, if errors should point at it: the option, and the places of its entries.
pub(crate) type Recorded = Option<(OptionKey, Vec<Place>)>;

/// `#[attrs] vis struct Name { key: value, ... }` of `kicad_part!`.
pub struct PartInput {
    pub header: Header,
    pub options: PartOptions,
    pub symbol_dir: Option<LitStr>,
    pub footprint_dir: Option<LitStr>,
    pub sim_library_dir: Option<LitStr>,
    /// The libraries of `options.sim` declared in `Cargo.toml`.
    pub named: Vec<Named>,
    /// The library of `options.ibis` if it is declared in `Cargo.toml`.
    pub named_ibis: Option<LitStr>,
    pub ratings: Option<RatingsInput>,
    pub spans: Spans,
}

/// `#[attrs] vis struct Name { key: value, ... }` of `spice_part!`.
pub struct SpicePartInput {
    pub header: Header,
    pub options: SpicePartOptions,
    /// The library of `options.model` if it is declared in `Cargo.toml`.
    pub named: Vec<Named>,
    pub ratings: Option<RatingsInput>,
    pub spans: Spans,
}

/// `ratings: { power: 0.1, voltage: 75 }`: the maximum ratings of the part, by the name of the
/// `Ratings` method, with the span of the block.
pub struct RatingsInput {
    pub entries: Vec<(&'static str, f64)>,
    pub span: Span,
}

/// The keys of `ratings`, the names of the `Ratings` methods.
const RATING_KEYS: &[(&str, &str)] = &[
    ("power", "power"),
    ("voltage", "voltage"),
    ("current", "current"),
    ("rms_current", "rms_current"),
];

/// `{ power: 0.1, ... }` with numbers that are finite and positive.
fn ratings_block(input: ParseStream, span: Span) -> syn::Result<RatingsInput> {
    let content;
    braced!(content in input);
    let mut entries = Vec::new();
    parse_keys(
        &content,
        RATING_KEYS,
        &[],
        span,
        |key, content, value| {
            let number = if content.peek(syn::LitFloat) {
                content.parse::<syn::LitFloat>()?.base10_parse::<f64>()?
            } else {
                content.parse::<syn::LitInt>()?.base10_parse::<f64>()?
            };
            if !(number.is_finite() && number > 0.0) {
                return Err(syn::Error::new(
                    value,
                    "a rating must be finite and positive",
                ));
            }
            entries.push((key, number));
            Ok(None)
        },
        &mut Spans::default(),
    )?;
    if entries.is_empty() {
        return Err(syn::Error::new(
            span,
            "`ratings` has no rating; give one, or leave it out",
        ));
    }
    Ok(RatingsInput { entries, span })
}

/// The options shared by both macros.
#[derive(Clone, Copy)]
enum CommonKey {
    Value,
    RefPrefix,
    Pins,
    InternalConnections,
    SimModel,
}

/// The options of `kicad_part!` only.
#[derive(Clone, Copy)]
enum KicadKey {
    Symbol,
    Footprint,
    ExtraPads,
    Pads,
    FootprintPads,
    UnitPins,
    PinTypes,
    Spice,
    Sim,
    Ibis,
    Fields,
    Ratings,
    SymbolDir,
    FootprintDir,
    SimLibraryDir,
}

/// A key of `kicad_part!`.
#[derive(Clone, Copy)]
enum KicadPartKey {
    Common(CommonKey),
    Kicad(KicadKey),
}

/// A key of `spice_part!`.
#[derive(Clone, Copy)]
enum SpicePartKey {
    Common(CommonKey),
    Model(BindingField),
    Ports,
    Ratings,
}

/// The keys of each macro (and of the `sim` block), in the order the error message lists them.
const KICAD_KEYS: &[(&str, KicadPartKey)] = &[
    ("symbol", KicadPartKey::Kicad(KicadKey::Symbol)),
    ("footprint", KicadPartKey::Kicad(KicadKey::Footprint)),
    ("value", KicadPartKey::Common(CommonKey::Value)),
    ("ref_prefix", KicadPartKey::Common(CommonKey::RefPrefix)),
    ("pins", KicadPartKey::Common(CommonKey::Pins)),
    (
        "internal_connections",
        KicadPartKey::Common(CommonKey::InternalConnections),
    ),
    ("extra_pads", KicadPartKey::Kicad(KicadKey::ExtraPads)),
    ("pads", KicadPartKey::Kicad(KicadKey::Pads)),
    (
        "footprint_pads",
        KicadPartKey::Kicad(KicadKey::FootprintPads),
    ),
    ("unit_pins", KicadPartKey::Kicad(KicadKey::UnitPins)),
    ("pin_types", KicadPartKey::Kicad(KicadKey::PinTypes)),
    ("spice", KicadPartKey::Kicad(KicadKey::Spice)),
    ("sim", KicadPartKey::Kicad(KicadKey::Sim)),
    ("ibis", KicadPartKey::Kicad(KicadKey::Ibis)),
    ("sim_model", KicadPartKey::Common(CommonKey::SimModel)),
    ("fields", KicadPartKey::Kicad(KicadKey::Fields)),
    ("ratings", KicadPartKey::Kicad(KicadKey::Ratings)),
    ("symbol_dir", KicadPartKey::Kicad(KicadKey::SymbolDir)),
    ("footprint_dir", KicadPartKey::Kicad(KicadKey::FootprintDir)),
    (
        "sim_library_dir",
        KicadPartKey::Kicad(KicadKey::SimLibraryDir),
    ),
];
const SPICE_KEYS: &[(&str, SpicePartKey)] = &[
    ("library", SpicePartKey::Model(BindingField::Library)),
    ("name", SpicePartKey::Model(BindingField::Name)),
    ("value", SpicePartKey::Common(CommonKey::Value)),
    ("ref_prefix", SpicePartKey::Common(CommonKey::RefPrefix)),
    ("device", SpicePartKey::Model(BindingField::Device)),
    ("ports", SpicePartKey::Ports),
    ("pins", SpicePartKey::Common(CommonKey::Pins)),
    (
        "internal_connections",
        SpicePartKey::Common(CommonKey::InternalConnections),
    ),
    ("params", SpicePartKey::Model(BindingField::Params)),
    ("dialect", SpicePartKey::Model(BindingField::Dialect)),
    ("sim_model", SpicePartKey::Common(CommonKey::SimModel)),
    ("ratings", SpicePartKey::Ratings),
];
const SIM_KEYS: &[(&str, BindingField)] = &[
    ("library", BindingField::Library),
    ("name", BindingField::Name),
    ("device", BindingField::Device),
    ("pins", BindingField::Pins),
    ("unused", BindingField::Unused),
    ("ignored", BindingField::Ignored),
    ("params", BindingField::Params),
    ("dialect", BindingField::Dialect),
    ("suffix", BindingField::Suffix),
];

impl Parse for PartInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let header: Header = input.parse()?;
        let mut options = PartOptions {
            common: CommonOptions {
                type_name: header.name.to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let (mut symbol_dir, mut footprint_dir, mut sim_library_dir) = (None, None, None);
        let mut ratings = None;
        let mut named = Vec::new();
        let mut named_ibis = None;
        let mut spans = Spans::default();
        let mut sim_spans = Spans::default();
        let content;
        braced!(content in input);
        parse_keys(
            &content,
            KICAD_KEYS,
            &[("symbol", "`symbol: \"Library:Name\"` is required")],
            header.name.span(),
            |key, content, span| {
                let recorded = match key {
                    KicadPartKey::Common(key) => common_key(key, content, &mut options.common)?,
                    KicadPartKey::Kicad(KicadKey::Symbol) => {
                        options.symbol = content.parse::<LitStr>()?.value();
                        Some((OptionKey::Symbol, Vec::new()))
                    }
                    KicadPartKey::Kicad(KicadKey::Footprint) => {
                        options.footprint = if content.peek(LitStr) {
                            FootprintOption::Given(content.parse::<LitStr>()?.value())
                        } else {
                            keyword(content, &["none"])?;
                            FootprintOption::None
                        };
                        Some((OptionKey::Footprint, Vec::new()))
                    }
                    KicadPartKey::Kicad(KicadKey::Fields) => {
                        options.fields = fields(content)?;
                        None
                    }
                    KicadPartKey::Kicad(KicadKey::Ratings) => {
                        ratings = Some(ratings_block(content, span)?);
                        None
                    }
                    KicadPartKey::Kicad(KicadKey::ExtraPads) => {
                        let entries;
                        (options.extra_pads, entries) = string_list(content)?;
                        Some((OptionKey::ExtraPads, entries))
                    }
                    KicadPartKey::Kicad(KicadKey::Pads) => {
                        let entries;
                        (options.pads, entries) = string_map(content)?;
                        Some((OptionKey::Pads, entries))
                    }
                    KicadPartKey::Kicad(KicadKey::FootprintPads) => {
                        let (pads, entries) = string_list(content)?;
                        options.footprint_pads = Some(pads);
                        Some((OptionKey::FootprintPads, entries))
                    }
                    KicadPartKey::Kicad(KicadKey::UnitPins) => {
                        let entries;
                        (options.unit_pins, entries) = string_map(content)?;
                        Some((OptionKey::UnitPins, entries))
                    }
                    KicadPartKey::Kicad(KicadKey::PinTypes) => {
                        let entries;
                        (options.pin_types, entries) = type_map(content)?;
                        Some((OptionKey::PinTypes, entries))
                    }
                    KicadPartKey::Kicad(KicadKey::Spice) => {
                        options.spice =
                            match keyword(content, &["auto", "none", "excluded"])?.as_str() {
                                "auto" => SpiceOption::Auto,
                                "none" => SpiceOption::None,
                                _ => SpiceOption::Excluded,
                            };
                        Some((OptionKey::Spice, Vec::new()))
                    }
                    KicadPartKey::Kicad(KicadKey::Sim) => {
                        options.sim = sim_block(content, span, &mut named, &mut sim_spans)?;
                        None
                    }
                    KicadPartKey::Kicad(KicadKey::Ibis) => {
                        options.ibis =
                            Some(ibis_block(content, span, &mut named_ibis, &mut sim_spans)?);
                        Some((OptionKey::IbisBlock, Vec::new()))
                    }
                    KicadPartKey::Kicad(KicadKey::SymbolDir) => {
                        symbol_dir = Some(content.parse()?);
                        None
                    }
                    KicadPartKey::Kicad(KicadKey::FootprintDir) => {
                        footprint_dir = Some(content.parse()?);
                        None
                    }
                    KicadPartKey::Kicad(KicadKey::SimLibraryDir) => {
                        sim_library_dir = Some(content.parse()?);
                        None
                    }
                };
                Ok(recorded)
            },
            &mut spans,
        )?;
        spans.options.extend(sim_spans.options);
        spans.models = sim_spans.models;
        end(input)?;
        Ok(PartInput {
            header,
            options,
            symbol_dir,
            footprint_dir,
            sim_library_dir,
            named,
            named_ibis,
            ratings,
            spans,
        })
    }
}

impl Parse for SpicePartInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let header: Header = input.parse()?;
        let mut options = SpicePartOptions {
            common: CommonOptions {
                type_name: header.name.to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut spans = Spans::default();
        let mut named = Vec::new();
        let mut ratings = None;
        let content;
        braced!(content in input);
        parse_keys(
            &content,
            SPICE_KEYS,
            &[
                ("library", "`library: \"path\"` is required"),
                ("name", "`name: \"NAME\"` is required"),
            ],
            header.name.span(),
            |key, content, span| {
                let recorded = match key {
                    SpicePartKey::Common(key) => common_key(key, content, &mut options.common)?,
                    SpicePartKey::Ports => {
                        let (ports, entries) = string_list(content)?;
                        options.ports = Some(ports);
                        Some((OptionKey::Ports, entries))
                    }
                    SpicePartKey::Ratings => {
                        ratings = Some(ratings_block(content, span)?);
                        None
                    }
                    SpicePartKey::Model(field) => {
                        let entries = model_key(field, content, 0, &mut options.model, &mut named)?;
                        Some((OptionKey::Model { element: 0, field }, entries))
                    }
                };
                Ok(recorded)
            },
            &mut spans,
        )?;
        end(input)?;
        Ok(SpicePartInput {
            header,
            options,
            named,
            ratings,
            spans,
        })
    }
}

/// `sim: { ... }` or `sim: [{ ... }, ...]`.
fn sim_block(
    input: ParseStream,
    span: Span,
    named: &mut Vec<Named>,
    spans: &mut Spans,
) -> syn::Result<Vec<ModelBinding>> {
    let mut bindings = Vec::new();
    let mut one = |input: ParseStream| -> syn::Result<()> {
        let element = bindings.len();
        let mut binding = ModelBinding::default();
        let block = next_span(input);
        let content;
        braced!(content in input);
        parse_keys(
            &content,
            SIM_KEYS,
            &[
                ("library", "`library` is required in `sim`"),
                ("name", "`name` is required in `sim`"),
            ],
            block,
            |field, content, _| {
                let entries = model_key(field, content, element, &mut binding, named)?;
                Ok(Some((OptionKey::Model { element, field }, entries)))
            },
            spans,
        )?;
        spans.models.push(block);
        bindings.push(binding);
        Ok(())
    };
    if input.peek(syn::token::Bracket) {
        let list;
        bracketed!(list in input);
        if list.is_empty() {
            return Err(syn::Error::new(
                span,
                "`sim` has no model; leave it out to use the `Sim.*` fields of the symbol, or write \
                 `spice: none` for a part that is not simulated",
            ));
        }
        comma_separated(&list, one)?;
    } else {
        one(input)?;
    }
    Ok(bindings)
}

/// `ibis: { library: "...", pin: "...", ... }`.
fn ibis_block(
    input: ParseStream,
    block: Span,
    named: &mut Option<LitStr>,
    spans: &mut Spans,
) -> syn::Result<IbisSource> {
    let mut source = IbisSource::default();
    let content;
    braced!(content in input);
    parse_keys(
        &content,
        IBIS_KEYS,
        &[
            ("library", "`library` is required in `ibis`"),
            ("pin", "`pin` is required in `ibis`"),
        ],
        block,
        |field, content, _| {
            match field {
                IbisField::Library => match library(content)? {
                    Library::Given(library) => source.library = library,
                    Library::Named(name) => *named = Some(name),
                },
                IbisField::Component => source.component = Some(content.parse::<LitStr>()?.value()),
                IbisField::Pin => source.pin = content.parse::<LitStr>()?.value(),
                IbisField::Model => source.model = Some(content.parse::<LitStr>()?.value()),
                IbisField::Diff => source.diff = content.parse::<syn::LitBool>()?.value,
                IbisField::Driver => source.driver = content.parse::<syn::LitBool>()?.value,
                IbisField::Symbol => unreachable!("not a key"),
            }
            Ok(Some((OptionKey::Ibis(field), Vec::new())))
        },
        spans,
    )?;
    Ok(source)
}

const IBIS_KEYS: &[(&str, IbisField)] = &[
    ("library", IbisField::Library),
    ("component", IbisField::Component),
    ("pin", IbisField::Pin),
    ("model", IbisField::Model),
    ("diff", IbisField::Diff),
    ("driver", IbisField::Driver),
];

/// Parses `key: value` pairs separated by commas, with the keys of `keys`. `handle` is given the
/// span of the value; it parses the value and returns the option it sets (see [`Recorded`]). A
/// key of `required` that is not given is an error at `missing`, with the message given with the
/// key.
pub(crate) fn parse_keys<K: Copy>(
    content: ParseStream,
    keys: &[(&str, K)],
    required: &[(&str, &str)],
    missing: Span,
    mut handle: impl FnMut(K, ParseStream, Span) -> syn::Result<Recorded>,
    spans: &mut Spans,
) -> syn::Result<()> {
    let mut seen: Vec<String> = Vec::new();
    comma_separated(content, |content| {
        let key: Ident = content.parse()?;
        let key_name = key.to_string();
        let Some(&(_, handled)) = keys.iter().find(|(name, _)| key == name) else {
            let names: Vec<&str> = keys.iter().map(|(name, _)| *name).collect();
            return Err(syn::Error::new(
                key.span(),
                format!("unknown key `{key}`; expected one of: {}", names.join(", ")),
            ));
        };
        if seen.contains(&key_name) {
            return Err(syn::Error::new(
                key.span(),
                format!("`{key_name}` is given twice"),
            ));
        }
        seen.push(key_name);
        content.parse::<Token![:]>()?;
        let value = next_span(content);
        if let Some((key, entries)) = handle(handled, content, value)? {
            spans.options.push(Written {
                key,
                value,
                entries,
            });
        }
        Ok(())
    })?;
    match required
        .iter()
        .find(|(key, _)| !seen.iter().any(|s| s == key))
    {
        Some((_, message)) => Err(syn::Error::new(missing, *message)),
        None => Ok(()),
    }
}

/// The span of the next token tree: a group's covers its brackets and contents.
fn next_span(input: ParseStream) -> Span {
    input
        .cursor()
        .token_tree()
        .map_or_else(|| input.span(), |(tree, _)| tree.span())
}

/// Calls `item` for each item of the comma-separated list filling `input`; a trailing comma is
/// allowed.
pub(crate) fn comma_separated(
    input: ParseStream,
    mut item: impl FnMut(ParseStream) -> syn::Result<()>,
) -> syn::Result<()> {
    while !input.is_empty() {
        item(input)?;
        if input.is_empty() {
            break;
        }
        input.parse::<Token![,]>()?;
    }
    Ok(())
}

/// Parses an option shared by both macros.
fn common_key(
    key: CommonKey,
    content: ParseStream,
    options: &mut CommonOptions,
) -> syn::Result<Recorded> {
    Ok(match key {
        CommonKey::Value => {
            options.value = Some(if content.peek(LitStr) {
                Value::Fixed(content.parse::<LitStr>()?.value())
            } else {
                keyword(content, &["param"])?;
                Value::Param
            });
            Some((OptionKey::Value, Vec::new()))
        }
        CommonKey::RefPrefix => {
            options.ref_prefix = Some(content.parse::<LitStr>()?.value());
            Some((OptionKey::RefPrefix, Vec::new()))
        }
        CommonKey::Pins => {
            let entries;
            (options.pins, entries) = string_map(content)?;
            Some((OptionKey::Pins, entries))
        }
        CommonKey::InternalConnections => {
            let groups;
            bracketed!(groups in content);
            let mut places = Vec::new();
            options.internal_connections.clear();
            comma_separated(&groups, |group| {
                places.push(next_span(group).into());
                options.internal_connections.push(string_list(group)?.0);
                Ok(())
            })?;
            Some((OptionKey::InternalConnections, places))
        }
        CommonKey::SimModel => {
            options.sim_model = match keyword(content, &["include", "inline"])?.as_str() {
                "include" => ModelMode::Include,
                _ => ModelMode::Inline,
            };
            None
        }
    })
}

/// Parses an option of the model `element` (`spice_part!` and the `sim` block); returns the places of
/// its entries. A library declared in `Cargo.toml` is added to `named`.
fn model_key(
    field: BindingField,
    content: ParseStream,
    element: usize,
    binding: &mut ModelBinding,
    named: &mut Vec<Named>,
) -> syn::Result<Vec<Place>> {
    let mut entries = Vec::new();
    match field {
        BindingField::Library => match library(content)? {
            Library::Given(library) => binding.library = library,
            Library::Named(name) => named.push(Named { element, name }),
        },
        BindingField::Name => binding.name = content.parse::<LitStr>()?.value(),
        BindingField::Pins => (binding.pins, entries) = string_map(content)?,
        BindingField::Unused => (binding.unused, entries) = string_list(content)?,
        BindingField::Ignored => (binding.ignored, entries) = string_list(content)?,
        BindingField::Params => (binding.params, entries) = string_map(content)?,
        BindingField::Dialect => {
            binding.dialect =
                match keyword(content, &["auto", "ngspice", "pspice", "ltspice"])?.as_str() {
                    "ngspice" => DialectOption::Given(Dialect::Ngspice),
                    "pspice" => DialectOption::Given(Dialect::Pspice),
                    "ltspice" => DialectOption::Given(Dialect::Ltspice),
                    _ => DialectOption::Auto,
                }
        }
        BindingField::Device => {
            let devices = [DEVICE_NAMES, &[SUBCKT_DEVICE]].concat();
            let device = keyword(content, &devices)?;
            binding.device = devices.into_iter().find(|name| *name == device);
        }
        BindingField::Suffix => binding.suffix = content.parse::<LitStr>()?.value(),
    }
    Ok(entries)
}

/// The library of a model.
pub(crate) enum Library {
    Given(LibraryRef),
    /// The name of a declaration in `Cargo.toml`.
    Named(LitStr),
}

/// `"path"`, `deferred("path")`, `external { ... }` or `external("name")`.
pub(crate) fn library(input: ParseStream) -> syn::Result<Library> {
    if input.peek(LitStr) {
        let path = input.parse::<LitStr>()?.value();
        return Ok(Library::Given(LibraryRef::Path(path)));
    }
    let expected = "expected the path of a library (`\"...\"`), or for one that may be missing \
                    `deferred(\"${VAR}/...\")`, `external { ... }` or `external(\"name\")`";
    let keyword: Ident = input
        .parse()
        .map_err(|e| syn::Error::new(e.span(), expected))?;
    let text = |message| -> syn::Result<LitStr> {
        let content;
        parenthesized!(content in input);
        let text = content.parse::<LitStr>()?;
        end_of(&content, message)?;
        Ok(text)
    };
    let deferred = |library| Library::Given(LibraryRef::Deferred(library));
    if keyword == "deferred" && input.peek(syn::token::Paren) {
        let path = text("unexpected tokens after the path")?.value();
        Ok(deferred(DeferredLibrary::Path(path)))
    } else if keyword == "external" && input.peek(syn::token::Paren) {
        Ok(Library::Named(text("unexpected tokens after the name")?))
    } else if keyword == "external" && input.peek(syn::token::Brace) {
        let library = external::block(input, keyword.span())?;
        Ok(deferred(DeferredLibrary::External(library)))
    } else {
        Err(syn::Error::new(keyword.span(), expected))
    }
}

pub(crate) fn end(input: ParseStream) -> syn::Result<()> {
    end_of(input, "unexpected tokens after the part definition")
}

fn end_of(input: ParseStream, message: &str) -> syn::Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(input.error(message))
    }
}

/// One of `allowed` as a bare identifier.
fn keyword(input: ParseStream, allowed: &[&str]) -> syn::Result<String> {
    let ident: Ident = input.parse()?;
    let text = ident.to_string();
    if allowed.contains(&text.as_str()) {
        Ok(text)
    } else {
        let expected: Vec<String> = allowed.iter().map(|a| format!("`{a}`")).collect();
        Err(syn::Error::new(
            ident.span(),
            format!("expected {}", expected.join(" or ")),
        ))
    }
}

/// `["a", "b"]`, with the places of the items.
fn string_list(input: ParseStream) -> syn::Result<(Vec<String>, Vec<Place>)> {
    let content;
    bracketed!(content in input);
    let items = Punctuated::<LitStr, Token![,]>::parse_terminated(&content)?;
    Ok((
        items.iter().map(LitStr::value).collect(),
        items.iter().map(|item| item.span().into()).collect(),
    ))
}

/// The pairs of a map.
pub(crate) type Pairs = Vec<(String, String)>;

/// `{ "a" => "b", ... }` with distinct keys, with the places of the entries.
pub(crate) fn string_map(input: ParseStream) -> syn::Result<(Pairs, Vec<Place>)> {
    let entries: Vec<Entry> = entries(input)?;
    let places = entries
        .iter()
        .map(|e| Place::new(e.key.span(), e.value.span()))
        .collect();
    Ok((pairs(entries), places))
}

/// Electrical types by pin number.
type PinTypes = Vec<(String, ElectricalType)>;

/// `{ "8" => power_out, ... }`, with the places of the entries.
fn type_map(input: ParseStream) -> syn::Result<(PinTypes, Vec<Place>)> {
    let entries: Vec<Entry<PinTypeName>> = entries(input)?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            let place = Place::new(entry.key.span(), entry.value.span);
            ((entry.key.value(), entry.value.pin_type), place)
        })
        .unzip())
}

/// The name of an electrical type, as in KiCad's libraries (`power_out`).
struct PinTypeName {
    pin_type: ElectricalType,
    span: Span,
}

impl Parse for PinTypeName {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let span = next_span(input);
        let name = keyword(input, &ElectricalType::ALL.map(ElectricalType::as_str))?;
        let pin_type = ElectricalType::parse(&name)
            .ok_or_else(|| syn::Error::new(span, "unknown electrical type"))?;
        Ok(PinTypeName { pin_type, span })
    }
}

fn pairs(entries: Vec<Entry>) -> Pairs {
    entries
        .into_iter()
        .map(|e| (e.key.value(), e.value.value()))
        .collect()
}

/// The entries of `{ "a" => "b", ... }`, rejecting a key given twice.
fn entries<V: Parse>(input: ParseStream) -> syn::Result<Vec<Entry<V>>> {
    let content;
    braced!(content in input);
    let entries: Vec<Entry<V>> = Punctuated::<Entry<V>, Token![,]>::parse_terminated(&content)?
        .into_iter()
        .collect();
    let mut keys = std::collections::BTreeSet::new();
    for entry in &entries {
        if !keys.insert(entry.key.value()) {
            return Err(syn::Error::new(
                entry.key.span(),
                format!("{:?} is given twice", entry.key.value()),
            ));
        }
    }
    Ok(entries)
}

/// `fields`: the `Sim.*` fields are written from the `sim` block (or are the symbol's), and pcbnew
/// ignores `Reference`, `Value` and `Footprint` (its comparison is exact), so the user cannot give
/// them.
fn fields(input: ParseStream) -> syn::Result<Pairs> {
    let entries: Vec<Entry> = entries(input)?;
    if let Some(entry) = entries
        .iter()
        .find(|e| e.key.value().to_ascii_lowercase().starts_with("sim."))
    {
        return Err(syn::Error::new(
            entry.key.span(),
            "`Sim.*` fields cannot be given in `fields`; give the model with `sim`",
        ));
    }
    for entry in &entries {
        let message = match entry.key.value().as_str() {
            "Value" => "pcbnew ignores a field named `Value`; give it with `value`",
            "Footprint" => "pcbnew ignores a field named `Footprint`; give it with `footprint`",
            "Reference" => {
                "pcbnew ignores a field named `Reference`; the circuit numbers the parts \
                 (`PartExt::with_ref` gives an instance its reference)"
            }
            _ => continue,
        };
        return Err(syn::Error::new(entry.key.span(), message));
    }
    Ok(pairs(entries))
}

struct Entry<V = LitStr> {
    key: LitStr,
    value: V,
}

impl<V: Parse> Parse for Entry<V> {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let key: LitStr = input.parse()?;
        input.parse::<Token![=>]>()?;
        let value: V = input.parse()?;
        if key.value().is_empty() {
            return Err(syn::Error::new(key.span(), "empty key"));
        }
        Ok(Entry { key, value })
    }
}
