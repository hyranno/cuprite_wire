//! Procedural macros generating cuprite_wire parts from KiCad libraries, SPICE models and IBIS
//! files.
//!
//! Use them through the `cuprite_wire` crate (`cuprite_wire::kicad_part!`,
//! `cuprite_wire::spice_part!`, `cuprite_wire::ibis_part!` with the feature `ibis`,
//! `#[derive(cuprite_wire::subcircuit::Interface)]`, `#[derive(cuprite_wire::spice::cosim::DevicePins)]`
//! with the feature `shared-ngspice`), which documents them.

#![warn(clippy::format_push_string)]

mod device_pins;
mod doc;
mod external;
mod ibis;
mod input;
mod interface;
mod kicad_ibis;
mod pins;
mod probe_points;

use std::path::PathBuf;

use cuprite_wire_kicad_lib::{
    binding::DialectOption,
    deferred::{DeferredLibrary, ExternalLibrary},
    part::{OptionKey, PartDef, PartError, SchematicSymbolDef, load_part, load_spice_part},
    resolve::Resolver,
    sim::{Args, ElementDef, Elements, ModelDef, SpiceDef, Value},
    spice_lib::{Dialect, InnerGndPort},
};
use doc::{doc_lines, param_doc};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};

/// Generates a part type (a struct implementing `Part`) from a KiCad symbol and footprint.
///
/// `instantiate_part` returns a struct with a field for each pin of the part, `<name>Nodes`
/// (`amp.out_a`, `r.p1` for the pin `1`), and for each unit (`amp.unit2.out`). The type has a constant for each
/// parameter of its subcircuit model (`PARAM_VOS`).
///
/// The libraries are read at compile time; the generated code does not read them at run time,
/// except an IBIS file (`Sim.Device IBIS` or the `ibis` block), which `new` reads again, and libraries
/// that may be missing (`deferred` and `external`).
///
/// ```ignore
/// cuprite_wire::kicad_part! {
///     /// A dual op-amp in SOIC-8.
///     pub struct Lm358Soic {
///         symbol: "Amplifier_Operational:LM358",
///         footprint: "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm",
///     }
/// }
///
/// cuprite_wire::kicad_part! {
///     pub struct Resistor0603 {
///         symbol: "Device:R",
///         footprint: "Resistor_SMD:R_0603_1608Metric",
///         value: param, // `Resistor0603::new("10k")`
///     }
/// }
/// ```
///
/// Keys (only `symbol` is required):
///
/// | Key | Value | Default |
/// |---|---|---|
/// | `symbol` | `"Library:Name"` | |
/// | `footprint` | `"Library:Name"` or `none` | the symbol's `Footprint` property |
/// | `value` | `"text"` or `param` (a constructor argument) | the symbol's `Value`; text variables such as `${SIM.PARAMS}` are expanded from the fields |
/// | `ref_prefix` | reference prefix | the symbol's `Reference` |
/// | `pins` | `{ "1" => "out_a", ... }`: pin IDs by pin number | the pin numbers |
/// | `internal_connections` | `[["4", "ep"], ...]`: groups of pin IDs | stacked pins |
/// | `extra_pads` | `["9"]`: footprint pads without a symbol pin, made pins | none (such pads are an error) |
/// | `pads` | `{ "SH" => "S1" }`: pads by pin number, where the footprint numbers them otherwise than the symbol | the pin numbers |
/// | `footprint_pads` | `["1", "2"]`: the pads of a footprint whose file cannot be in the repository; it is not needed then | those of the file |
/// | `unit_pins` | `{ "1" => "out", ... }`: role names of the pins in their unit (`u.unit2.out`, `u.unit(2)["out"]`), by pin number; units drawn like an earlier one take its roles | the pin IDs |
/// | `pin_types` | `{ "8" => power_out, ... }`: electrical types for ERC and the netlist, by pin number, where those of the symbol are wrong | the symbol's |
/// | `spice` | `auto`, `none` (not simulated) or `excluded` (`exclude_from_sim`) | `auto` (from `Sim.*`) |
/// | `sim` | a library model replacing the symbol's `Sim.*` fields: `{ library, name, device, pins: { "1" => "PORT" }, unused, ignored, params, dialect }`, or a list of them with `suffix` | the `Sim.*` fields |
/// | `ibis` | an IBIS model replacing the symbol's `Sim.*` fields (feature `ibis`): `{ library, component, pin, model, diff: bool, driver: bool }`; `library` as in `spice_part!` | the `Sim.*` fields |
/// | `sim_model` | `include` or `inline` (copy model definitions into the code) | `include` |
/// | `fields` | `{ "MPN" => "..." }`: fields of the footprint (not `Value`, `Footprint`, `Reference`, which pcbnew ignores) | none |
/// | `ratings` | `{ power: 0.1, voltage: 75, current: 0.5, rms_current: 0.2 }`: maximum ratings for the stress check (`cuprite_wire::spice::stress`) | none |
/// | `symbol_dir`, `footprint_dir` | library directories, relative to the crate | `$KICAD10_SYMBOL_DIR`, `$KICAD9_SYMBOL_DIR` (and `FOOTPRINT`), else `/usr/share/kicad/...` |
/// | `sim_library_dir` | base of relative `Sim.Library` / `sim.library` / `ibis.library` paths, relative to the crate | the crate |
///
/// See the guide [Generating parts from KiCad libraries](https://github.com/hyranno/cuprite_wire/blob/main/doc/kicad_part_macro.md) for details.
#[proc_macro]
pub fn kicad_part(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let mut input = syn::parse_macro_input!(input as input::PartInput);
    let mut resolver = match resolver(input.sim_library_dir.as_ref()) {
        Ok(resolver) => resolver,
        Err(error) => return error.to_compile_error().into(),
    };
    resolver.symbol_dir = input.symbol_dir.as_ref().map(|s| PathBuf::from(s.value()));
    resolver.footprint_dir = input
        .footprint_dir
        .as_ref()
        .map(|s| PathBuf::from(s.value()));
    if let Err(error) = external::resolve_named(&input.named, &mut input.options.sim, &mut resolver)
    {
        return output(&input.header, Err(error), &resolver).into();
    }
    if let (Some(name), Some(source)) = (&input.named_ibis, &mut input.options.ibis) {
        match external::declared(name, &mut resolver) {
            Ok(library) => source.library = library,
            Err(error) => return output(&input.header, Err(error), &resolver).into(),
        }
    }
    let result = load_part(&input.options, &mut resolver);
    expand(
        &input.header,
        &input.spans,
        OptionKey::Symbol,
        result,
        input.ratings.as_ref(),
        &resolver,
    )
    .into()
}

/// Generates a simulation-only part type from a `.subckt` or `.model` of a SPICE library.
///
/// ```ignore
/// cuprite_wire::spice_part! {
///     /// A voltage supervisor (simulation only).
///     pub struct Supervisor {
///         library: "models/vsup01.lib",
///         name: "VSUP01",
///         pins: { "RESET_B" => "reset_n" }, // pin IDs are the port names otherwise
///     }
/// }
/// ```
///
/// Keys (`library` and `name` are required):
///
/// | Key | Value | Default |
/// |---|---|---|
/// | `library` | the library file, relative to the crate, or `${VAR}/...`; `deferred("${VAR}/...")`, `external { url, page, files: { "name" => "SHA-256" }, entry }` or `external("name")` (declared in `Cargo.toml`) if it may be missing until the SPICE netlist is made | |
/// | `name` | the `.subckt` or `.model` | |
/// | `device` | `D`, `NPN`, `PNP`, `NMOS`, `PMOS`, `NJFET` or `PJFET`: the device of a `.model`; needed with `deferred` and `external`. `SUBCKT` for a `.subckt`; one of them is needed if a `.model` and a `.subckt` have the same name | that of the model |
/// | `ports` | `["IN+", ...]`: the ports of the `.subckt`, which are the pins; needed with `deferred` and `external` | those in the library |
/// | `pins` | `{ "IN+" => "in_p", ... }`: pin IDs by port name | the port names |
/// | `internal_connections` | `[["a", "b"], ...]`: groups of pin IDs | none |
/// | `params` | `{ "TD" => "1m" }`: parameters of the `.subckt`; an instance sets them with `with_spice_params` and the constants `PARAM_TD` | the model's defaults |
/// | `value` | `"text"` or `param` | the model name |
/// | `ref_prefix` | reference prefix | `U` for a `.subckt`; `D` or `Q` for a `.model` |
/// | `dialect` | `auto`, `ngspice`, `pspice` or `ltspice` | `auto` (detected from the library) |
/// | `sim_model` | `include` or `inline` | `include` |
/// | `ratings` | `{ power: 0.1, voltage: 75, current: 0.5, rms_current: 0.2 }`: maximum ratings for the stress check | none |
///
/// See the guide [Parts from SPICE models](https://github.com/hyranno/cuprite_wire/blob/main/doc/spice_part_macro.md) for details.
#[proc_macro]
pub fn spice_part(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let mut input = syn::parse_macro_input!(input as input::SpicePartInput);
    let mut resolver = match resolver(None) {
        Ok(resolver) => resolver,
        Err(error) => return error.to_compile_error().into(),
    };
    if let Err(error) = external::resolve_named(
        &input.named,
        std::slice::from_mut(&mut input.options.model),
        &mut resolver,
    ) {
        return output(&input.header, Err(error), &resolver).into();
    }
    let result = load_spice_part(&input.options, &mut resolver);
    let name = OptionKey::Model {
        element: 0,
        field: cuprite_wire_kicad_lib::binding::BindingField::Name,
    };
    expand(
        &input.header,
        &input.spans,
        name,
        result,
        input.ratings.as_ref(),
        &resolver,
    )
    .into()
}

/// Generates a type whose functions return the IBIS buffers of the pins of a component.
///
/// ```ignore
/// cuprite_wire::ibis_part! {
///     /// The I/O of a microcontroller.
///     pub struct Mcu {
///         library: "models/mcu.ibs",
///         component: "MCU",
///         pins: { tx => "12", io => { pin: "14", model: "IO_8MA" } },
///         diff_pins: { usb => "20" },
///         series: { odt => ["30", "31"] },
///     }
/// }
/// let tx = Mcu::tx(Corner::Typ)?; // an `IbisBuffer`
/// ```
///
/// The file is read at compile time to check the component, the pins, the models and that they
/// can be simulated at every corner; the generated code reads it again at run time. With a
/// `library` that may be missing (`deferred` and `external`, as in `spice_part!`), the checks are made
/// if it is there, and `component` is required.
///
/// See the guide [Parts from IBIS models](https://github.com/hyranno/cuprite_wire/blob/main/doc/ibis_part_macro.md) for details.
#[proc_macro]
pub fn ibis_part(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let mut input = syn::parse_macro_input!(input as ibis::IbisPartInput);
    let mut resolver = match resolver(None) {
        Ok(resolver) => resolver,
        Err(error) => return error.to_compile_error().into(),
    };
    ibis::expand(&mut input, &mut resolver).into()
}

/// Implements `Interface` for a struct with one type parameter whose fields have that type, that of
/// another interface with the parameter, or an array of them, e.g.
/// `struct Ports<T = Node> { spi: SpiPorts<T>, leds: [T; 8], gnd: T }`. The order of the fields is
/// the order of the interface. `cuprite_wire::subcircuit::Interface` documents it.
#[proc_macro_derive(Interface)]
pub fn derive_interface(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    interface::derive(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Implements `ProbePoints` for a struct whose fields implement it: nets (`ProbePoint`), parts
/// (`ProbePart<Resistor0603>`), other such structs, and arrays of them.
/// `cuprite_wire::subcircuit::ProbePoints` documents it.
#[proc_macro_derive(ProbePoints)]
pub fn derive_probe_points(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    probe_points::derive(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives the trait `DevicePins` for the pins of a co-simulated device: see
/// `cuprite_wire::spice::cosim::DevicePins`.
#[proc_macro_derive(DevicePins)]
pub fn derive_device_pins(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    device_pins::derive(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn resolver(sim_library_dir: Option<&syn::LitStr>) -> syn::Result<Resolver> {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .map_err(|_| syn::Error::new(Span::call_site(), "CARGO_MANIFEST_DIR is not set"))?;
    let mut resolver = Resolver::new(manifest_dir, |name| std::env::var(name).ok());
    resolver.sim_library_dir = sim_library_dir.map(|s| PathBuf::from(s.value()));
    Ok(resolver)
}

/// The generated code, or the error pointing at the option concerned (`fallback` if it is not written).
fn expand(
    header: &input::Header,
    spans: &input::Spans,
    fallback: OptionKey,
    result: Result<PartDef, PartError>,
    ratings: Option<&input::RatingsInput>,
    resolver: &Resolver,
) -> TokenStream {
    let result = result
        .map_err(|error| {
            spans
                .of(error.key, error.entry, fallback, header.name.span())
                .error(error.error.message)
        })
        .and_then(|part| {
            if let Some(ratings) = ratings
                && !matches!(part.spice, SpiceDef::Elements(_))
            {
                return Err(syn::Error::new(
                    ratings.span,
                    "`ratings` needs a part simulated by SPICE elements (not `spice: none`, \
                     `spice: excluded` or `ibis`)",
                ));
            }
            Ok(generate(header, &part, ratings))
        });
    output(header, result, resolver)
}

/// The generated code or the error, with the tracking of what was read: even when it failed, so
/// that fixing a library file triggers a rebuild. A file that does not exist cannot be tracked
/// (`include_bytes!` fails, and stable Rust has no other way), so creating it does not: the
/// source has to be touched.
///
/// With the error comes an empty struct of the name, so that the code using the type does not
/// add "cannot find type" errors to it.
fn output(
    header: &input::Header,
    result: syn::Result<TokenStream>,
    resolver: &Resolver,
) -> TokenStream {
    let code = result.unwrap_or_else(|error| {
        let error = error.into_compile_error();
        let input::Header { attrs, vis, name } = header;
        quote! {
            #error
            #(#attrs)*
            #vis struct #name;
        }
    });
    let tracking = tracking(resolver);
    quote! { #code #tracking }
}

/// Makes the compiler rebuild when a file read or an environment variable consulted changes.
/// Files that do not exist are left out (see [`output`]).
fn tracking(resolver: &Resolver) -> TokenStream {
    let files = resolver
        .files
        .iter()
        .filter(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned());
    let vars = &resolver.env_vars;
    quote! {
        const _: () = {
            #( const _: &[u8] = ::core::include_bytes!(#files); )*
            #( const _: ::core::option::Option<&str> = ::core::option_env!(#vars); )*
        };
    }
}

fn generate(
    header: &input::Header,
    part: &PartDef,
    ratings: Option<&input::RatingsInput>,
) -> TokenStream {
    let krate = quote!(::cuprite_wire);
    let attrs = &header.attrs;
    let vis = &header.vis;
    let name = &header.name;
    let doc = doc_lines(part);

    let pin_ids: Vec<&str> = part.pins.iter().map(|pin| pin.id.as_str()).collect();
    let pin_consts = part.pin_constants.iter().map(|(name, id)| {
        let ident = format_ident!("{name}");
        let doc = format!("The pin ID `{id}`.");
        quote! { #[doc = #doc] pub const #ident: &'static str = #id; }
    });

    let param_consts = part.param_constants.iter().map(|constant| {
        let ident = format_ident!("{}", constant.constant);
        let doc = param_doc(constant);
        let param = &constant.param;
        quote! { #[doc = #doc] pub const #ident: &'static str = #param; }
    });

    let ValueItems {
        mut fields,
        mut constructor,
        value_fn,
    } = value_items(part, name, &krate);
    let mut default_impl = matches!(part.value, Value::Fixed(_)).then(|| {
        quote! {
            impl ::core::default::Default for #name {
                fn default() -> Self {
                    #name
                }
            }
        }
    });

    let ref_prefix = &part.ref_prefix;
    let groups = part
        .internal_connections
        .iter()
        .map(|group| quote!(::std::vec![#(::std::string::String::from(#group)),*]));
    let global_labels_fn = (!part.global_labels.is_empty()).then(|| {
        let (ids, nets): (Vec<_>, Vec<_>) = part.global_labels.iter().cloned().unzip();
        quote! {
            fn global_labels(&self) -> ::std::vec::Vec<(::std::string::String, ::std::string::String)> {
                ::std::vec![#((::std::string::String::from(#ids), ::std::string::String::from(#nets))),*]
            }
        }
    });
    let kicad_fn = kicad_fn(part, &krate);
    let unit_pins_fn = unit_pins_fn(part, &krate);
    let schematic_symbols_fn = schematic_symbols_fn(part, &krate);
    let pins::PinStructs {
        name: pins_name,
        items: pins_items,
    } = pins::structs(part, header, &krate);
    let mut spice_fn = spice_fn(part, ratings, &krate);
    let mut eq = Some(quote!(::core::cmp::Eq,));
    if let SpiceDef::Ibis(def) = &part.spice {
        // The part holds the driver or receiver it is simulated with.
        let items = kicad_ibis::items(def, name, &krate);
        fields = items.fields;
        constructor = items.items;
        spice_fn = Some(items.spice_fn);
        default_impl = None;
        eq = None;
    }

    quote! {
        #(#attrs)*
        #(#[doc = #doc])*
        #[derive(
            ::core::fmt::Debug,
            ::core::clone::Clone,
            ::core::cmp::PartialEq,
            #eq
        )]
        #vis struct #name #fields

        impl #name {
            /// The pin IDs of the part.
            pub const PINS: &'static [&'static str] = &[#(#pin_ids),*];
            #(#pin_consts)*
            #(#param_consts)*
            #constructor
        }

        #default_impl

        #pins_items

        impl #krate::parts::Part for #name {
            type Pins = #pins_name;

            fn ref_prefix(&self) -> ::std::string::String {
                ::std::string::String::from(#ref_prefix)
            }
            fn pin_ids(&self) -> ::std::vec::Vec<::std::string::String> {
                Self::PINS.iter().copied().map(::std::string::String::from).collect()
            }
            fn value(&self) -> ::std::string::String {
                #value_fn
            }
            fn internal_connections(&self) -> ::std::vec::Vec<::std::vec::Vec<::std::string::String>> {
                ::std::vec![#(#groups),*]
            }
            #global_labels_fn
            #kicad_fn
            #spice_fn
            #unit_pins_fn
            #schematic_symbols_fn
        }
    }
}

/// The items of a part that depend on its value.
struct ValueItems {
    /// The fields of the struct.
    fields: TokenStream,
    /// `new`.
    constructor: TokenStream,
    /// The body of `Part::value`.
    value_fn: TokenStream,
}

fn value_items(part: &PartDef, name: &Ident, krate: &TokenStream) -> ValueItems {
    match &part.value {
        Value::Param => {
            let (check, panics) = value_check(part, krate).unzip();
            ValueItems {
                fields: quote!({ value: ::std::string::String }),
                constructor: quote! {
                    /// Creates the part with the given value (e.g. `"10k"`).
                    #panics
                    pub fn new(value: impl ::core::convert::Into<::std::string::String>) -> Self {
                        let value = value.into();
                        #check
                        #name { value }
                    }
                },
                value_fn: quote!(self.value.clone()),
            }
        }
        Value::Fixed(value) => ValueItems {
            fields: quote!(;),
            constructor: quote! {
                pub const fn new() -> Self {
                    #name
                }
            },
            value_fn: quote!(::std::string::String::from(#value)),
        },
    }
}

/// The check of a given value in `new`, with its `# Panics` section: the devices that write the
/// value must read it as a number. `None` if no device writes it.
fn value_check(part: &PartDef, krate: &TokenStream) -> Option<(TokenStream, TokenStream)> {
    let mut devices: Vec<char> = match &part.spice {
        SpiceDef::Elements(Elements { elements, .. }) => elements
            .iter()
            .filter(|element| matches!(element.args, Args::Value { .. }))
            .map(|element| element.device)
            .collect(),
        _ => Vec::new(),
    };
    devices.sort_unstable();
    devices.dedup();
    if devices.is_empty() {
        return None;
    }
    Some((
        quote! {
            #(
                if let ::core::result::Result::Err(error) =
                    #krate::spice::spice_value(#devices, &value)
                {
                    ::core::panic!("{}", error);
                }
            )*
        },
        quote! {
            ///
            /// # Panics
            ///
            /// If the value is not a number in KiCad's notation (e.g. `"4k7"`, `"1M"`
            /// for mega), which the simulation needs.
            #[track_caller]
        },
    ))
}

fn kicad_fn(part: &PartDef, krate: &TokenStream) -> Option<TokenStream> {
    let kicad = part.kicad.as_ref()?;
    let footprint = match &kicad.footprint {
        Some(id) => {
            let (library, name) = (id.library(), id.name());
            quote!(::core::option::Option::Some(#krate::kicad::LibId::new(#library, #name).unwrap()))
        }
        None => quote!(::core::option::Option::None),
    };
    let (symbol_library, symbol_name) = (kicad.symbol.library(), kicad.symbol.name());
    let pin_entries = part.pins.iter().map(|pin| {
        let id = &pin.id;
        let pad = &pin.pad;
        let pin_name = match &pin.name {
            Some(n) => quote!(::core::option::Option::Some(#n)),
            None => quote!(::core::option::Option::None),
        };
        let pin_type = format_ident!("{}", pin.electrical_type.variant_name());
        // A single unit is written as 0, as for hand-written parts.
        let unit = if kicad.units.is_empty() { 0 } else { pin.unit };
        quote! {
            (::std::string::String::from(#id), #krate::kicad::KicadPinInfo::new(#pad, #pin_name, #krate::parts::PinType::#pin_type).with_unit(#unit))
        }
    });
    let units = &kicad.units;
    let field_entries = kicad
        .fields
        .iter()
        .map(|(key, value)| quote!((::std::string::String::from(#key), ::std::string::String::from(#value))));
    let (exclude_from_bom, exclude_from_board) = (kicad.exclude_from_bom, kicad.exclude_from_board);
    let optional_text = |text: &Option<String>| match text {
        Some(text) => quote!(::core::option::Option::Some(::std::string::String::from(#text))),
        None => quote!(::core::option::Option::None),
    };
    let (datasheet, description) = (
        optional_text(&kicad.datasheet),
        optional_text(&kicad.description),
    );
    Some(quote! {
        fn kicad(&self) -> ::core::option::Option<#krate::kicad::KicadPartInfo> {
            ::core::option::Option::Some(#krate::kicad::KicadPartInfo {
                footprint: #footprint,
                pins: [#(#pin_entries),*].into_iter().collect(),
                lib_source: ::core::option::Option::Some(#krate::kicad::LibId::new(#symbol_library, #symbol_name).unwrap()),
                fields: ::std::vec![#(#field_entries),*],
                flags: #krate::kicad::PartFlags {
                    dnp: false,
                    exclude_from_bom: #exclude_from_bom,
                    exclude_from_board: #exclude_from_board,
                },
                datasheet: #datasheet,
                description: #description,
                units: ::std::vec![#(::std::string::String::from(#units)),*],
            })
        }
    })
}

/// `Part::schematic_symbols`, if the library tells what the netlist does not.
fn schematic_symbols_fn(part: &PartDef, krate: &TokenStream) -> Option<TokenStream> {
    let (constructor, pins) = match part.schematic_symbol.as_ref()? {
        SchematicSymbolDef::Diode { anode, cathode } => ("diode", vec![anode, cathode]),
        SchematicSymbolDef::Schottky { anode, cathode } => ("schottky", vec![anode, cathode]),
        SchematicSymbolDef::Npn {
            collector,
            base,
            emitter,
        } => ("npn", vec![collector, base, emitter]),
        SchematicSymbolDef::Pnp {
            collector,
            base,
            emitter,
        } => ("pnp", vec![collector, base, emitter]),
        SchematicSymbolDef::Nmos {
            drain,
            gate,
            source,
        } => ("nmos", vec![drain, gate, source]),
        SchematicSymbolDef::Pmos {
            drain,
            gate,
            source,
        } => ("pmos", vec![drain, gate, source]),
    };
    let constructor = format_ident!("{constructor}");
    Some(quote! {
        fn schematic_symbols(&self) -> ::core::option::Option<::std::vec::Vec<#krate::schematic::SchematicSymbol>> {
            ::core::option::Option::Some(::std::vec![#krate::schematic::SchematicSymbol::#constructor(#(#pins),*)])
        }
    })
}

fn unit_pins_fn(part: &PartDef, krate: &TokenStream) -> Option<TokenStream> {
    if part.units.is_empty() {
        return None;
    }
    let units = part.units.iter().map(|unit| {
        let (roles, ids): (Vec<_>, Vec<_>) = unit.pins.iter().cloned().unzip();
        quote!(#krate::parts::UnitPins::new([#((#roles, #ids)),*]))
    });
    Some(quote! {
        fn unit_pins(&self) -> ::std::vec::Vec<#krate::parts::UnitPins> {
            ::std::vec![#(#units),*]
        }
    })
}

fn spice_fn(
    part: &PartDef,
    ratings: Option<&input::RatingsInput>,
    krate: &TokenStream,
) -> Option<TokenStream> {
    let body = match &part.spice {
        SpiceDef::Unsupported | SpiceDef::Ibis(_) => return None,
        SpiceDef::Excluded => quote!(#krate::spice::SpicePartInfo::Excluded),
        SpiceDef::Elements(Elements {
            elements,
            unused_pins,
            ignored_pins,
        }) => {
            let elements = elements
                .iter()
                .map(|element| element_tokens(element, krate));
            let unused =
                (!unused_pins.is_empty()).then(|| quote!(.with_unused_pins([#(#unused_pins),*])));
            let ignored = (!ignored_pins.is_empty())
                .then(|| quote!(.with_ignored_pins([#(#ignored_pins),*])));
            let ratings = ratings.map(|ratings| {
                let calls = ratings.entries.iter().map(|(method, value)| {
                    let method = format_ident!("{method}");
                    quote!(.#method(#value))
                });
                quote!(.with_ratings(#krate::spice::stress::Ratings::new() #(#calls)*))
            });
            quote! {
                #krate::spice::SpicePartInfo::elements([#(#elements),*])
                #unused
                #ignored
                #ratings
            }
        }
    };
    Some(quote! {
        fn spice(&self) -> ::core::option::Option<#krate::spice::SpicePartInfo> {
            ::core::option::Option::Some(#body)
        }
    })
}

fn element_tokens(element: &ElementDef, krate: &TokenStream) -> TokenStream {
    let device = element.device;
    let nodes = &element.nodes;
    let args = match &element.args {
        Args::Fixed(text) => quote!(#text),
        Args::Value { prefix, suffix } => quote! {
            ::std::format!(
                "{}{}{}",
                #prefix,
                // Checked by `new`.
                #krate::spice::spice_value(#device, &self.value)
                    .unwrap_or_else(|error| ::core::panic!("{}", error)),
                #suffix
            )
        },
    };
    let dialect = match element.dialect {
        Dialect::Ngspice => None,
        Dialect::Pspice => Some(quote!(.pspice())),
        Dialect::Ltspice => Some(quote!(.ltspice())),
    };
    let models = element.models.iter().map(|model| match model {
        ModelDef::Include(path) => {
            let path = path.to_string_lossy();
            quote!(.with_model(#krate::spice::ModelSource::include(#path) #dialect))
        }
        ModelDef::Inline { name, text } => {
            quote!(.with_model(#krate::spice::ModelSource::inline(#name, #text) #dialect))
        }
        // The library of the element (`new`).
        ModelDef::Deferred { .. } => TokenStream::new(),
    });
    let suffix = &element.suffix;
    let suffix = (!suffix.is_empty()).then(|| quote!(.with_suffix(#suffix)));
    // `to_spice` does not read included libraries; an inline definition has its parameters
    // and ports.
    let included = (element.models.iter()).any(|model| matches!(model, ModelDef::Include(_)));
    let params = (element.info.as_ref())
        .and_then(|info| info.instance_params.as_ref())
        .filter(|_| included)
        .map(|params| quote!(.with_declared_params::<&str>([#(#params),*])));
    let ground = (element.info.as_ref())
        .filter(|info| included && info.sim_device == "SUBCKT")
        .map(|info| {
            let ports = &info.ports;
            let floating = &info.floating_gnd;
            let floating =
                (!floating.is_empty()).then(|| quote!(.with_floating_gnd([#(#floating),*])));
            let inner = info.inner_gnd.iter().map(|inner| {
                let InnerGndPort {
                    within,
                    element,
                    subcircuit,
                    node,
                    port,
                } = inner;
                let port = match port {
                    Some(port) => quote!(::core::option::Option::Some(#port)),
                    None => quote!(::core::option::Option::None),
                };
                quote!(.with_inner_gnd_port(#within, #element, #subcircuit, #node, #port))
            });
            quote!(.with_declared_ports::<&str>([#(#ports),*]) #floating #(#inner)*)
        });
    let new = match deferred_tokens(element, &args, krate) {
        Some(new) => new,
        None => quote!(#krate::spice::SpiceElement::new(#device, [#(#nodes),*], #args)),
    };
    quote!(#new #suffix #(#models)* #params #ground)
}

/// An element of a library that is read when the SPICE netlist is made, if it is one: the nodes by the
/// names of their ports.
fn deferred_tokens(
    element: &ElementDef,
    args: &TokenStream,
    krate: &TokenStream,
) -> Option<TokenStream> {
    let (library, dialect) = element.deferred()?;
    let library = library_tokens(library, krate);
    let dialect = match dialect {
        DialectOption::Auto => None,
        DialectOption::Given(Dialect::Ngspice) => Some(quote!(.ngspice())),
        DialectOption::Given(Dialect::Pspice) => Some(quote!(.pspice())),
        DialectOption::Given(Dialect::Ltspice) => Some(quote!(.ltspice())),
    };
    let nodes = &element.nodes;
    let ports = &element.info.as_ref()?.ports;
    let device = match element.info.as_ref()?.sim_device {
        "D" => Some(quote!(Diode)),
        "NPN" => Some(quote!(Npn)),
        "PNP" => Some(quote!(Pnp)),
        "NMOS" => Some(quote!(Nmos)),
        "PMOS" => Some(quote!(Pmos)),
        "NJFET" => Some(quote!(Njfet)),
        "PJFET" => Some(quote!(Pjfet)),
        // A `.subckt`.
        _ => None,
    }
    .map(|device| quote!(.with_model_device(#krate::spice::ModelDevice::#device)));
    Some(quote! {
        #krate::spice::SpiceElement::from_library(
            #library #dialect,
            #args,
            [#((#nodes, #ports)),*],
        ) #device
    })
}

/// The `ModelLibrary` of `library`.
pub(crate) fn library_tokens(library: &DeferredLibrary, krate: &TokenStream) -> TokenStream {
    match library {
        DeferredLibrary::Path(path) => quote!(#krate::spice::ModelLibrary::new(#path)),
        DeferredLibrary::External(library) => {
            let library = external_tokens(library, krate);
            quote!(#krate::spice::ModelLibrary::external(#library))
        }
    }
}

fn external_tokens(library: &ExternalLibrary, krate: &TokenStream) -> TokenStream {
    let (names, hashes): (Vec<_>, Vec<_>) = library.files().iter().cloned().unzip();
    let url = library.url().map(|url| quote!(.with_url(#url)));
    let page = library.page().map(|page| quote!(.with_page(#page)));
    let entry = library.entry();
    let entry = (names.len() > 1).then(|| quote!(.with_entry(#entry)));
    quote! {
        #krate::spice::ExternalLibrary::new([#((#names, #hashes)),*]) #url #page #entry
    }
}
