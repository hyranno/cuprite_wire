// Errors of a library given with `deferred`, and of one that is missing without it.

cuprite_wire::spice_part! {
    struct Missing {
        library: "${TEST_UNSET_MODELS}/vsup01.lib",
        name: "VSUP01",
    }
}

// Looked up in the directory the program runs in.
cuprite_wire::spice_part! {
    struct Relative {
        library: deferred("models/vsup01.lib"),
        name: "VSUP01",
        ports: ["IN", "OUT"],
    }
}

// The ports, to copy, as the library is there.
cuprite_wire::spice_part! {
    struct NoPorts {
        library: deferred("${TEST_MODELS}/vsup01.lib"),
        name: "VSUP01",
    }
}

cuprite_wire::spice_part! {
    struct WrongPorts {
        library: deferred("${TEST_MODELS}/vsup01.lib"),
        name: "VSUP01",
        ports: ["CTR", "CTS", "GND", "RESET", "SENSE", "VDD"],
    }
}

// Without the library too.
cuprite_wire::kicad_part! {
    struct UnmappedPin {
        symbol: "test:VSUP",
        sim: {
            library: deferred("${TEST_UNSET_MODELS}/vsup01.lib"),
            name: "VSUP01",
            pins: { "1" => "CTR", "2" => "CTS", "3" => "GND", "4" => "VDD", "5" => "SENSE" },
        },
    }
}

cuprite_wire::kicad_part! {
    struct Inline {
        symbol: "test:VSUP",
        sim: {
            library: deferred("${TEST_UNSET_MODELS}/clamp.lib"),
            name: "clamp",
            device: D,
            pins: { "1" => "A", "2" => "K" },
            unused: ["3", "4", "5", "6"],
        },
        sim_model: inline,
    }
}

cuprite_wire::kicad_part! {
    struct WrongDevice {
        symbol: "test:VSUP",
        sim: {
            library: "${TEST_MODELS}/clamp.lib",
            name: "clamp",
            device: NPN,
            pins: { "1" => "A", "2" => "K" },
        },
    }
}

cuprite_wire::spice_part! {
    struct UnknownDevice {
        library: deferred("${TEST_MODELS}/clamp.lib"),
        name: "clamp",
        device: DIODE,
    }
}

cuprite_wire::spice_part! {
    struct UnknownKeyword {
        library: external("vsup01"),
        name: "VSUP01",
    }
}

fn main() {}
