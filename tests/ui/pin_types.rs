cuprite_wire::kicad_part! {
    struct UnknownPin {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pin_types: { "1" => power_out, "10" => power_in },
    }
}

cuprite_wire::kicad_part! {
    struct SameType {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pin_types: { "1" => output },
    }
}

cuprite_wire::kicad_part! {
    struct UnknownType {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        pin_types: { "1" => power },
    }
}

fn main() {}
