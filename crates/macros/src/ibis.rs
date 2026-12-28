//! `ibis_part!`: parsing its input and generating the type.

use cuprite_wire_kicad_lib::{
    ibis_part::{
        IbisLibrary, IbisPartDef, IbisPartKey, IbisPartOptions, IbisPinDef, IbisPinField,
        IbisPinKind, IbisPinOption, load_ibis_part,
    },
    resolve::Resolver,
};
use proc_macro2::{Span, TokenStream};
use quote::quote;
use std::fmt::Write;
use syn::{
    Ident, LitStr, Token, braced, bracketed,
    parse::{Parse, ParseStream},
};

use crate::{
    doc::{escape, where_to_get},
    external,
    input::{Header, Library, Spans, comma_separated, end, library, parse_keys},
    library_tokens,
};

pub struct IbisPartInput {
    pub header: Header,
    pub options: IbisPartOptions,
    /// The library if it is declared in `Cargo.toml`.
    named: Option<LitStr>,
    spans: IbisSpans,
    /// The function names, in the order of `options.pins`.
    names: Vec<Ident>,
}

/// Where each option is written, to point errors at it.
#[derive(Default)]
struct IbisSpans {
    library: Option<Span>,
    component: Option<Span>,
    /// Of each entry of the pins: the function name, the pin, the second pin and the model.
    pins: Vec<PinSpans>,
}

struct PinSpans {
    name: Span,
    pin: Span,
    pin2: Option<Span>,
    model: Option<Span>,
}

impl IbisSpans {
    fn of(&self, key: IbisPartKey, default: Span) -> Span {
        match key {
            IbisPartKey::Library => self.library,
            IbisPartKey::Component => self.component,
            IbisPartKey::Pin { index, field } => self.pins.get(index).map(|p| match field {
                IbisPinField::Pin | IbisPinField::Driver => p.pin,
                IbisPinField::Pin2 => p.pin2.unwrap_or(p.pin),
                IbisPinField::Model => p.model.unwrap_or(p.name),
            }),
        }
        .unwrap_or(default)
    }
}

#[derive(Clone, Copy)]
enum Key {
    Library,
    Component,
    Pins,
    DiffPins,
    Series,
}

const KEYS: &[(&str, Key)] = &[
    ("library", Key::Library),
    ("component", Key::Component),
    ("pins", Key::Pins),
    ("diff_pins", Key::DiffPins),
    ("series", Key::Series),
];

/// The function of the generated type returning the file.
const FILE: &str = "file";
/// The one returning where it is, if it may be missing.
const LIBRARY: &str = "library";

impl Parse for IbisPartInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let header: Header = input.parse()?;
        let mut options = IbisPartOptions::default();
        let mut spans = IbisSpans::default();
        let mut names: Vec<Ident> = Vec::new();
        let mut named = None;
        let content;
        braced!(content in input);
        parse_keys(
            &content,
            KEYS,
            &[("library", "`library: \"path/to/file.ibs\"` is required")],
            header.name.span(),
            |key, content, span| {
                match key {
                    Key::Library => {
                        match library(content)? {
                            Library::Given(library) => options.library = library,
                            Library::Named(name) => named = Some(name),
                        }
                        spans.library = Some(span);
                    }
                    Key::Component => {
                        options.component = Some(content.parse::<LitStr>()?.value());
                        spans.component = Some(span);
                    }
                    Key::Pins | Key::DiffPins | Key::Series => {
                        let entries;
                        braced!(entries in content);
                        comma_separated(&entries, |entries| {
                            let (option, pin_spans, name) = entry(entries, key)?;
                            if let Some(first) = names.iter().find(|n| **n == name) {
                                let mut error = syn::Error::new(
                                    name.span(),
                                    format!("the function `{name}` is defined twice"),
                                );
                                error.combine(syn::Error::new(first.span(), "first defined here"));
                                return Err(error);
                            }
                            names.push(name);
                            options.pins.push(option);
                            spans.pins.push(pin_spans);
                            Ok(())
                        })?;
                    }
                }
                Ok(None)
            },
            &mut Spans::default(),
        )?;
        end(input)?;
        // `library` is taken only if it is generated.
        let deferred = named.is_some() || options.library.deferred().is_some();
        if let Some(name) =
            (names.iter()).find(|name| *name == FILE || (deferred && *name == LIBRARY))
        {
            return Err(syn::Error::new(
                name.span(),
                format!("`{name}` is the name of the function returning the {name}"),
            ));
        }
        Ok(IbisPartInput {
            header,
            options,
            named,
            spans,
            names,
        })
    }
}

/// `name => "pin"`, `name => { pin: "pin", model: "model" }` (pins and diff_pins) or
/// `name => ["pin1", "pin2"]` (series).
fn entry(input: ParseStream, key: Key) -> syn::Result<(IbisPinOption, PinSpans, Ident)> {
    let name: Ident = input.parse()?;
    input.parse::<Token![=>]>()?;
    let kind_of = |pin2: Option<&LitStr>| match (key, pin2) {
        (Key::Series, Some(pin2)) => IbisPinKind::Series(pin2.value()),
        (Key::DiffPins, _) => IbisPinKind::Diff,
        _ => IbisPinKind::Single,
    };
    let (pin, pin2, model) = if let Key::Series = key {
        let content;
        bracketed!(content in input);
        let pin: LitStr = content.parse()?;
        content.parse::<Token![,]>()?;
        let pin2: LitStr = content.parse()?;
        content.parse::<Option<Token![,]>>()?;
        if !content.is_empty() {
            return Err(content.error("a series model joins two pins: `[\"pin1\", \"pin2\"]`"));
        }
        (pin, Some(pin2), None)
    } else if input.peek(LitStr) {
        (input.parse()?, None, None)
    } else if input.peek(syn::token::Brace) {
        let content;
        braced!(content in input);
        let (mut pin, mut model) = (None, None);
        parse_keys(
            &content,
            &[("pin", true), ("model", false)],
            &[("pin", "`pin: \"...\"` is required")],
            name.span(),
            |is_pin, content, _| {
                let value: LitStr = content.parse()?;
                if is_pin {
                    pin = Some(value)
                } else {
                    model = Some(value)
                }
                Ok(None)
            },
            &mut Spans::default(),
        )?;
        let pin = pin.expect("`pin` is required");
        (pin, None, model)
    } else {
        return Err(input.error("expected a pin `\"1\"` or `{ pin: \"1\", model: \"...\" }`"));
    };
    let option = IbisPinOption {
        name: name.to_string(),
        kind: kind_of(pin2.as_ref()),
        pin: pin.value(),
        model: model.as_ref().map(LitStr::value),
        driver: false,
    };
    let spans = PinSpans {
        name: name.span(),
        pin: pin.span(),
        pin2: pin2.as_ref().map(LitStr::span),
        model: model.as_ref().map(LitStr::span),
    };
    Ok((option, spans, name))
}

pub fn expand(input: &mut IbisPartInput, resolver: &mut Resolver) -> TokenStream {
    if let Some(name) = &input.named {
        match external::declared(name, resolver) {
            Ok(library) => input.options.library = library,
            Err(error) => return crate::output(&input.header, Err(error), resolver),
        }
    }
    let result = load_ibis_part(&input.options, resolver)
        .map_err(|error| {
            let span = input.spans.of(error.key, input.header.name.span());
            syn::Error::new(span, error.error.message)
        })
        .and_then(|part| {
            // After the errors of the library and the component, which say more.
            if part.pins.is_empty() {
                return Err(syn::Error::new(
                    input.header.name.span(),
                    "the part has no pins; give them with `pins`, `diff_pins` or `series`",
                ));
            }
            Ok(generate(&input.header, &input.names, &part))
        });
    crate::output(&input.header, result, resolver)
}

fn generate(header: &Header, names: &[Ident], part: &IbisPartDef) -> TokenStream {
    let krate = quote!(::cuprite_wire);
    let attrs = &header.attrs;
    let vis = &header.vis;
    let name = &header.name;
    let doc = doc_lines(part);
    let file_items = file_items(part, &krate);
    let functions = part
        .pins
        .iter()
        .zip(names)
        .map(|(pin, name)| function(pin, name, &krate));
    quote! {
        #(#attrs)*
        #(#[doc = #doc])*
        #[derive(
            ::core::fmt::Debug,
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::cmp::PartialEq,
            ::core::cmp::Eq,
            ::core::default::Default,
        )]
        #vis struct #name;

        impl #name {
            #file_items

            #(#functions)*
        }
    }
}

/// The constants `LIBRARY` and `COMPONENT`, and the function `file` reading the file once. If it may
/// be missing, the function `library` instead of `LIBRARY`.
pub(crate) fn file_items(part: &IbisPartDef, krate: &TokenStream) -> TokenStream {
    let component = &part.component;
    let path = match &part.library {
        IbisLibrary::File { path, .. } => path.to_string_lossy(),
        IbisLibrary::Deferred(library) => {
            let library = library_tokens(library, krate);
            return quote! {
                /// The `[Component]` of the file.
                pub const COMPONENT: &'static str = #component;

                /// Where the IBIS file is looked up (its `path()` has the variables as written),
                /// and where to get it if that is declared.
                pub fn library() -> #krate::spice::ModelLibrary {
                    #library
                }

                /// The IBIS file, read and parsed at the first call that finds it.
                ///
                /// # Errors
                /// If the file is missing, is not the one declared, or cannot be read or parsed.
                pub fn file() -> ::core::result::Result<
                    &'static #krate::ibis::IbisFile,
                    #krate::spice::ibis::IbisBufferError,
                > {
                    static FILE: ::std::sync::OnceLock<#krate::ibis::IbisFile> =
                        ::std::sync::OnceLock::new();
                    #krate::spice::ibis::__kicad::deferred_file(&FILE, Self::library())
                }
            };
        }
    };
    quote! {
            /// The IBIS file (absolute), read at run time.
            pub const LIBRARY: &'static str = #path;
            /// The `[Component]` of the file.
            pub const COMPONENT: &'static str = #component;

            /// The IBIS file, read and parsed at the first call.
            ///
            /// # Errors
            /// If the file cannot be read or parsed.
            pub fn file() -> ::core::result::Result<
                &'static #krate::ibis::IbisFile,
                #krate::spice::ibis::IbisBufferError,
            > {
                static FILE: ::std::sync::OnceLock<
                    ::core::result::Result<
                        #krate::ibis::IbisFile,
                        #krate::spice::ibis::IbisBufferError,
                    >,
                > = ::std::sync::OnceLock::new();
                FILE.get_or_init(|| #krate::spice::ibis::read_file(Self::LIBRARY))
                    .as_ref()
                    .map_err(::core::clone::Clone::clone)
            }
    }
}

/// The function of an entry of the pins.
fn function(pin: &IbisPinDef, name: &Ident, krate: &TokenStream) -> TokenStream {
    let option = &pin.option;
    let p = &option.pin;
    let (ty, call, doc) = match &option.kind {
        IbisPinKind::Single => {
            let call = buffer_call(quote!(#p), option.model.as_ref());
            let doc = format!("The buffer of {}, at `corner`.", pins_doc(pin));
            (quote!(IbisBuffer), call, doc)
        }
        IbisPinKind::Diff => {
            let call = buffer_call(quote!(#p), option.model.as_ref());
            let termination = pin
                .series
                .as_ref()
                .map(|s| format!(", terminated by the series model `{s}`"))
                .unwrap_or_default();
            let doc = format!(
                "The differential pair of {}{termination}, at `corner`.",
                pins_doc(pin)
            );
            (quote!(IbisDiffBuffer), call, doc)
        }
        IbisPinKind::Series(p2) => {
            let call = quote!(of_pins(Self::file()?, Self::COMPONENT, #p, #p2, corner));
            let series = (pin.series.as_ref()).map_or(String::new(), |s| format!(" `{s}`"));
            let doc =
                format!("The series model{series} between the pins `{p}` and `{p2}`, at `corner`.");
            (quote!(IbisSeries), call, doc)
        }
    };
    quote! {
        #[doc = #doc]
        #[doc = ""]
        #[doc = #ERRORS_DOC]
        pub fn #name(
            corner: #krate::ibis::Corner,
        ) -> ::core::result::Result<
            #krate::spice::ibis::#ty,
            #krate::spice::ibis::IbisBufferError,
        > {
            #krate::spice::ibis::#ty::#call
        }
    }
}

/// The `# Errors` section of the functions generated for the IBIS buffers.
pub(crate) const ERRORS_DOC: &str = "# Errors\n\
    If the file cannot be read at run time, or does not have the pins and models, which are \
    checked when compiling if the file is there then.";

/// The call of `IbisBuffer` or `IbisDiffBuffer` making the buffer of `pin`, with the model chosen
/// if any.
pub(crate) fn buffer_call(pin: TokenStream, model: Option<&String>) -> TokenStream {
    match model {
        Some(model) => quote!(of_pin_model(Self::file()?, Self::COMPONENT, #pin, #model, corner)),
        None => quote!(of_pin(Self::file()?, Self::COMPONENT, #pin, corner)),
    }
}

/// The pins of a buffer or of a pair with their models, as far as they are known.
pub(crate) fn pins_doc(pin: &IbisPinDef) -> String {
    let option = &pin.option;
    let buffers: Vec<String> = (pin.buffers.iter())
        .map(|b| format!("`{}` ({})", b.pin, describe(b)))
        .collect();
    match buffers.as_slice() {
        [] => {
            let model =
                (option.model.as_ref()).map_or(String::new(), |m| format!(" (model `{m}`)"));
            format!("the pin `{}`{model}", option.pin)
        }
        [one] => format!("the pin {one}"),
        pair => format!("the pins {}", pair.join(" and ")),
    }
}

/// `signal TX, model out_3s (3-state)`, with the selector if any.
fn describe(buffer: &cuprite_wire_kicad_lib::ibis_part::BufferDef) -> String {
    let selector = buffer
        .selector
        .as_ref()
        .map(|s| format!(" of the selector `{s}`"))
        .unwrap_or_default();
    format!(
        "signal `{}`, model `{}`{selector}, {}",
        buffer.signal_name, buffer.model, buffer.model_type
    )
}

/// Documentation appended to the user's: the file and the functions.
fn doc_lines(part: &IbisPartDef) -> Vec<String> {
    let mut lines = vec![String::new()];
    let IbisLibrary::File {
        path,
        manufacturer,
        ibis_ver,
        file_rev,
    } = &part.library
    else {
        return deferred_doc_lines(part);
    };
    let rev = file_rev
        .as_ref()
        .map(|r| format!(", revision {r}"))
        .unwrap_or_default();
    let manufacturer = manufacturer
        .as_ref()
        .map(|m| format!(" by {m}"))
        .unwrap_or_default();
    lines.push(format!(
        "Generated from the component `{}`{manufacturer} of the IBIS file `{}` (IBIS {ibis_ver}{rev}), \
         for simulation. The file is read when a function is first called.",
        part.component,
        path.display(),
    ));
    lines.push(String::new());
    lines.push("| Function | Pins | Signals | Models |".into());
    lines.push("|---|---|---|---|".into());
    for pin in &part.pins {
        let join = |f: &dyn Fn(&cuprite_wire_kicad_lib::ibis_part::BufferDef) -> String| {
            pin.buffers.iter().map(f).collect::<Vec<_>>().join(", ")
        };
        let (pins, signals, mut models) = match &pin.option.kind {
            IbisPinKind::Series(p2) => (
                format!("`{}`, `{p2}`", pin.option.pin),
                String::new(),
                String::new(),
            ),
            _ => (
                join(&|b| format!("`{}`", b.pin)),
                join(&|b| format!("`{}`", b.signal_name)),
                join(&|b| format!("`{}` ({})", b.model, b.model_type)),
            ),
        };
        if let Some(series) = &pin.series {
            if !models.is_empty() {
                models.push_str(", ");
            }
            let _ = write!(models, "`{series}` (Series)");
        }
        lines.push(format!(
            "| [`{name}`](Self::{name}) | {pins} | {signals} | {models} |",
            name = pin.option.name,
            pins = escape(&pins),
            signals = escape(&signals),
            models = escape(&models),
        ));
    }
    lines.into_iter().map(|line| format!(" {line}")).collect()
}

/// The documentation of a part whose file may be missing, which does not depend on whether it is.
fn deferred_doc_lines(part: &IbisPartDef) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        format!(
            "Generated for the component `{}` of the IBIS file `{}`, for simulation. The file is \
             read when a function is called and may be missing until then.",
            part.component,
            part.library.path(),
        ),
        String::new(),
    ];
    if let Some(sources) = part.library.deferred().and_then(where_to_get) {
        lines.extend([sources, String::new()]);
    }
    lines.push("| Function | Returns |".into());
    lines.push("|---|---|".into());
    for pin in &part.pins {
        let option = &pin.option;
        let what = match &option.kind {
            IbisPinKind::Single => format!("the buffer of {}", pins_doc(pin)),
            IbisPinKind::Diff => format!("the differential pair of {}", pins_doc(pin)),
            IbisPinKind::Series(p2) => {
                format!(
                    "the series model between the pins `{}` and `{p2}`",
                    option.pin
                )
            }
        };
        lines.push(format!(
            "| [`{name}`](Self::{name}) | {} |",
            escape(&what),
            name = option.name
        ));
    }
    lines.into_iter().map(|line| format!(" {line}")).collect()
}
