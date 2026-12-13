cuprite_wire::kicad_part! {
    /// Pin 7 is in unit 2, which takes its roles from unit 1.
    struct FollowerUnit {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        unit_pins: { "1" => "out", "7" => "out" },
    }
}

cuprite_wire::kicad_part! {
    struct SameRole {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        unit_pins: { "1" => "out", "2" => "in", "3" => "in" },
    }
}

cuprite_wire::kicad_part! {
    struct CommonPinRole {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9"],
        unit_pins: { "1" => "9" },
    }
}

cuprite_wire::kicad_part! {
    struct SingleUnit {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        unit_pins: { "1" => "a" },
    }
}

fn main() {}
