// Errors of the declaration of an external library; they need no file.

// No place to get it from.
cuprite_wire::spice_part! {
    struct NoSource {
        library: external {
            files: { "a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" },
        },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct NoFiles {
        library: external { url: "https://example.com/a.zip" },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct Insecure {
        library: external {
            url: "http://example.com/a.zip",
            files: { "a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" },
        },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct WrongHash {
        library: external {
            url: "https://example.com/a.zip",
            files: {
                "a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "b.lib" => "ba7816bf",
            },
            entry: "a.lib",
        },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct OutsidePath {
        library: external {
            url: "https://example.com/a.zip",
            files: { "../a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" },
        },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct NoEntry {
        library: external {
            url: "https://example.com/a.zip",
            files: {
                "a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "b.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
        },
        name: "AMP",
        ports: ["IN", "OUT"],
    }
}

cuprite_wire::spice_part! {
    struct UnknownKey {
        library: external { sha256: "ba7816bf" },
        name: "AMP",
    }
}

// The Cargo.toml of the test declares nothing.
cuprite_wire::kicad_part! {
    struct Undeclared {
        symbol: "test:VSUP",
        sim: {
            library: external("vsup01"),
            name: "VSUP01",
            pins: { "1" => "CTR" },
        },
    }
}

// The pins may not depend on the library.
cuprite_wire::spice_part! {
    struct NoPorts {
        library: external {
            page: "https://example.com/a",
            files: { "a.lib" => "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" },
        },
        name: "AMP",
    }
}

fn main() {}
