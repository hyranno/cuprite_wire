// The footprint has a pad (9) that is not a pin of the symbol.
cuprite_wire::kicad_part! {
    struct DualAmp {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
    }
}

// The footprint is there, with other pads than those listed.
cuprite_wire::kicad_part! {
    struct OtherPads {
        symbol: "test:R",
        footprint: "test:R_0603",
        footprint_pads: ["1", "2", "3"],
        extra_pads: ["3"],
    }
}

cuprite_wire::kicad_part! {
    struct RepeatedPad {
        symbol: "test:R",
        footprint: "vendor:R_SPECIAL",
        footprint_pads: ["1", "2", "1"],
    }
}

fn main() {}
