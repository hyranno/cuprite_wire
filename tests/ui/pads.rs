cuprite_wire::kicad_part! {
    struct UnknownPin {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pads: { "1" => "2", "2" => "1", "SH" => "9" },
    }
}

cuprite_wire::kicad_part! {
    struct UnknownPad {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pads: { "1" => "S1" },
    }
}

cuprite_wire::kicad_part! {
    struct SamePad {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pads: { "1" => "2" },
    }
}

fn main() {}
