//! A crate of parts whose SPICE models are not in it, as one that is published would be: they are
//! declared in its `Cargo.toml` or in the macros. It compiles without them;
//! `tests/external_models.rs` uses it as another crate would.

use cuprite_wire::{kicad_part, spice_part};

kicad_part! {
    /// A supervisor with the model declared in `Cargo.toml`.
    pub struct Vsup {
        symbol: "test:VSUP",
        pins: { "6" => "reset_n" },
        sim: {
            library: external("vsup01"),
            name: "VSUP01",
            pins: { "1" => "CTR", "2" => "CTS", "3" => "GND", "4" => "VDD", "5" => "SENSE", "6" => "RESET_B" },
        },
        symbol_dir: "../../crates/kicad_lib/tests/fixtures/symbols",
        footprint_dir: "../../crates/kicad_lib/tests/fixtures/footprints",
    }
}

spice_part! {
    /// The same library, declared here.
    pub struct Supervisor {
        library: external {
            url: "https://example.com/vsup01.zip",
            page: "https://example.com/vsup01",
            files: {
                "vsup01_aux.lib" => "40b9f01918d34a5273aff056e754fc22edd0e13a20b317930aba9459d4dad201",
                "vsup01.lib" => "6e46b00ab136e57218b5d162bbc45afe81a8aad5e5d94fda3b545ab3fad3572e",
            },
            entry: "vsup01.lib",
        },
        name: "VSUP01",
        ports: ["VDD", "GND", "SENSE", "RESET_B", "CTR", "CTS"],
        dialect: pspice,
    }
}

spice_part! {
    /// A library of one file, with only a page.
    pub struct Clamp {
        library: external {
            page: "https://example.com/clamp",
            files: { "clamp.lib" => "e388a7416678794c7e6aaaa6c203b02103d9b17e005dc42022cd35042d9d136f" },
        },
        name: "clamp",
        device: D,
    }
}
