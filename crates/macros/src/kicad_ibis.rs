//! The items of a `kicad_part!` type whose symbol is `Sim.Device IBIS` (or that has the `ibis`
//! block): it holds the driver or receiver of `cuprite_wire::spice::ibis` and connects its pins
//! to the symbol's.

use cuprite_wire_kicad_lib::sim::{
    assignments,
    ibis::{DcLevel, IbisDef, IbisInner, Stimulus},
};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};

use crate::ibis::{ERRORS_DOC, buffer_call, file_items, pins_doc};

/// What the generated type has in place of an ordinary part's.
pub struct IbisItems {
    /// The fields of the struct.
    pub fields: TokenStream,
    /// The items of `impl Name`.
    pub items: TokenStream,
    /// `Part::spice`.
    pub spice_fn: TokenStream,
}

pub fn items(def: &IbisDef, name: &Ident, krate: &TokenStream) -> IbisItems {
    let source = &def.source;
    let IbisInner {
        name: inner,
        buffer,
        deferred,
        pins: inner_pins,
        ..
    } = source.inner();
    let ibis = quote!(#krate::spice::ibis);
    let new_doc = new_doc(def);
    let inner = format_ident!("{inner}");
    let buffer = format_ident!("{buffer}");
    let inner_pins = inner_pins.iter().map(|pin| format_ident!("{pin}"));
    let inner_pins: Vec<TokenStream> = inner_pins.map(|pin| quote!(#ibis::#inner::#pin)).collect();
    let nodes = &def.nodes;
    let unused = &def.unused_pins;
    let unused =
        (!unused.is_empty()).then(|| quote!(.map(|info| info.with_unused_pins([#(#unused),*]))));

    let pin = &source.pin;
    let call = buffer_call(quote!(Self::IBIS_PIN), source.model.as_ref());
    let file_items = file_items(&def.part, krate);
    if def.part.library.deferred().is_some() {
        return deferred_items(def, &call, &format_ident!("{deferred}"), &inner_pins, krate);
    }
    let warn = (!def.corner_params.is_empty()).then(|| {
        let params = assignments(def.corner_params.iter().map(|(k, v)| (k, v)));
        let type_name = name.to_string();
        quote! {
            static WARNED: ::std::sync::Once = ::std::sync::Once::new();
            WARNED.call_once(|| #ibis::__kicad::warn_corners(#type_name, #params));
        }
    });
    let Driver {
        sequence_param,
        sequence_arg,
        panics,
        sequence_fn,
    } = Driver::items(source.driver, &inner, krate);
    let kicad_sequence = def.stimulus.map(|stimulus| kicad_sequence(stimulus, krate));

    IbisItems {
        fields: quote!({ inner: #ibis::#inner }),
        items: quote! {
            #file_items
            /// The pin of the component in the IBIS file.
            pub const IBIS_PIN: &'static str = #pin;

            #[doc = #new_doc]
            #[doc = ""]
            #[doc = #ERRORS_DOC]
            #panics
            pub fn new(
                corner: #krate::ibis::Corner #sequence_param
            ) -> ::core::result::Result<Self, #ibis::IbisBufferError> {
                #warn
                let buffer = #ibis::#buffer::#call?;
                ::core::result::Result::Ok(#name {
                    inner: #ibis::#inner::new(buffer #sequence_arg),
                })
            }

            /// The buffer (or buffers of the pair) of the model.
            pub fn buffer(&self) -> &#ibis::#buffer {
                self.inner.buffer()
            }

            #sequence_fn
            #kicad_sequence
        },
        spice_fn: quote! {
            fn spice(&self) -> ::core::option::Option<#krate::spice::SpicePartInfo> {
                #ibis::__kicad::renamed_spice(
                    &self.inner,
                    &[#((#inner_pins, #nodes)),*],
                ) #unused
            }
        },
    }
}

/// The items of a part whose file may be missing: `new` does not read it, so that only the SPICE
/// netlist needs it. `call` makes the buffer, and `inner` of `__kicad` the part simulating it.
/// (The `ibis` block has neither a stimulus nor corners per parameter.)
fn deferred_items(
    def: &IbisDef,
    call: &TokenStream,
    inner: &Ident,
    inner_pins: &[TokenStream],
    krate: &TokenStream,
) -> IbisItems {
    let source = &def.source;
    let ibis = quote!(#krate::spice::ibis);
    let buffer = format_ident!("{}", source.inner().buffer);
    let file_items = file_items(&def.part, krate);
    let nodes = &def.nodes;
    let unused = &def.unused_pins;
    let unused =
        (!unused.is_empty()).then(|| quote!(.map(|info| info.with_unused_pins([#(#unused),*]))));
    let pin = &source.pin;
    let model = format!("{} pin {pin}", def.part.component);
    let sequence_type = quote!(#krate::spice::digital::DigitalSequence);
    let driver = |tokens: TokenStream| source.driver.then_some(tokens);
    let sequence_field = driver(quote!(sequence: #sequence_type));
    let sequence = driver(quote!(sequence));
    let sequence_arg = driver(quote!(, &self.sequence));
    let sequence_fn = driver(quote! {
        /// The levels the part plays.
        pub fn sequence(&self) -> &#sequence_type {
            &self.sequence
        }
    });
    let new_doc = format!(
        "{} The IBIS file is not read: a missing one, or a pin or model that cannot be used{}, is an \
         error when the SPICE netlist is made.",
        new_doc(def),
        if source.driver {
            " (also for a level of the sequence)"
        } else {
            ""
        }
    );
    IbisItems {
        fields: quote!({ corner: #krate::ibis::Corner, #sequence_field }),
        items: quote! {
            #file_items
            /// The pin of the component in the IBIS file.
            pub const IBIS_PIN: &'static str = #pin;

            #[doc = #new_doc]
            pub fn new(corner: #krate::ibis::Corner, #sequence_field) -> Self {
                Self { corner, #sequence }
            }

            /// The buffer (or buffers of the pair) of the model, which needs the file.
            #[doc = ""]
            #[doc = #ERRORS_DOC]
            pub fn buffer(&self) -> ::core::result::Result<#ibis::#buffer, #ibis::IbisBufferError> {
                let corner = self.corner;
                #ibis::#buffer::#call
            }

            #sequence_fn
        },
        spice_fn: quote! {
            fn spice(&self) -> ::core::option::Option<#krate::spice::SpicePartInfo> {
                #ibis::__kicad::deferred_spice(
                    #ibis::__kicad::#inner(self.buffer() #sequence_arg),
                    Self::library(),
                    #model,
                    &[#((#inner_pins, #nodes)),*],
                ) #unused
            }
        },
    }
}

/// The documentation of `new`.
fn new_doc(def: &IbisDef) -> String {
    let source = &def.source;
    let corner_note = (!def.corner_params.is_empty()).then(|| {
        let params: Vec<String> = def
            .corner_params
            .iter()
            .map(|(k, v)| format!("`{k}={v}`"))
            .collect();
        format!(
            " The symbol's corners per parameter ({}) are not supported: `corner` is used for \
             the whole model, with a warning (through the `log` crate) at the first call.",
            params.join(", ")
        )
    });
    let pins = pins_doc(&def.part.pins[0]);
    let what = if source.diff {
        format!("the differential pair of {pins}")
    } else {
        pins
    };
    format!(
        "{} {what} at `corner`.{}",
        if source.driver {
            "Drives `sequence` from"
        } else {
            "Receives with"
        },
        corner_note.unwrap_or_default()
    )
}

/// What a driver has that a receiver does not: the sequence it drives.
#[derive(Default)]
struct Driver {
    /// The parameter of `new`.
    sequence_param: Option<TokenStream>,
    /// The argument of the inner type's `new`.
    sequence_arg: Option<TokenStream>,
    /// The `# Panics` section of `new`.
    panics: Option<TokenStream>,
    /// The `sequence` method.
    sequence_fn: Option<TokenStream>,
}

impl Driver {
    fn items(driver: bool, inner: &Ident, krate: &TokenStream) -> Driver {
        if !driver {
            return Driver::default();
        }
        let doc = format!(
            " If the sequence has a level the model cannot drive (see \
             [`{inner}::new`](cuprite_wire::spice::ibis::{inner}::new))."
        );
        Driver {
            sequence_param: Some(quote!(, sequence: #krate::spice::digital::DigitalSequence)),
            sequence_arg: Some(quote!(, sequence)),
            panics: Some(quote! {
                ///
                /// # Panics
                #[doc = #doc]
                #[track_caller]
            }),
            sequence_fn: Some(quote! {
                /// The levels the part plays.
                pub fn sequence(&self) -> &#krate::spice::digital::DigitalSequence {
                    self.inner.sequence()
                }
            }),
        }
    }
}

/// `kicad_sequence`: the stimulus of the symbol's KiCad simulation.
fn kicad_sequence(stimulus: Stimulus, krate: &TokenStream) -> TokenStream {
    let level = |l: DcLevel| {
        let l = format_ident!(
            "{}",
            match l {
                DcLevel::High => "High",
                DcLevel::Low => "Low",
                DcLevel::HiZ => "HiZ",
            }
        );
        quote!(#krate::spice::digital::Level::#l)
    };
    let (body, doc) = match stimulus {
        Stimulus::Dc(l) => (
            {
                let l = level(l);
                quote!(#krate::spice::digital::DigitalSequence::new(#l))
            },
            "the constant level of `Sim.Params` `dc`".to_string(),
        ),
        Stimulus::Rect { ton, toff, td, n } => (
            quote!(#krate::spice::ibis::__kicad::rect_sequence(#ton, #toff, #td, #n)),
            format!(
                "low, then {n} periods of high for {ton:e} s and low for {toff:e} s from \
                 {td:e} s (`Sim.Params` `ton` `toff` `td` `n`)"
            ),
        ),
    };
    let doc = format!(
        "The stimulus of the symbol's KiCad simulation as a sequence for \
         [`new`](Self::new): {doc}."
    );
    quote! {
        #[doc = #doc]
        pub fn kicad_sequence() -> #krate::spice::digital::DigitalSequence {
            #body
        }
    }
}
