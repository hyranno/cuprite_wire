cuprite_wire::kicad_part! {
    struct UnknownKey {
        symbol: "test:R",
        colour: "red",
    }
}

cuprite_wire::kicad_part! {
    struct NoSymbol {
        footprint: "test:R_0603",
    }
}

cuprite_wire::kicad_part! {
    struct Twice {
        symbol: "test:R",
        symbol: "test:R",
    }
}

cuprite_wire::kicad_part! {
    struct BadKeyword {
        symbol: "test:R",
        spice: maybe,
    }
}

cuprite_wire::kicad_part! {
    struct BadPins {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        pins: { "1" => "a", "3" => "b" },
    }
}

cuprite_wire::kicad_part! {
    struct BadGroup {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        internal_connections: [["1", "x"]],
    }
}

cuprite_wire::kicad_part! {
    struct KeyTwice {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        fields: { "MPN" => "a", "MPN" => "b" },
    }
}

cuprite_wire::kicad_part! {
    struct SimField {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        fields: { "MPN" => "a", "Sim.Device" => "R" },
    }
}

cuprite_wire::kicad_part! {
    struct UpperCaseClash {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        pins: { "1" => "out", "2" => "OUT" },
    }
}

// `PINS` is the constant of all pin IDs.
cuprite_wire::kicad_part! {
    struct PinsClash {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        pins: { "1" => "pins" },
    }
}

cuprite_wire::kicad_part! {
    struct NoRatings {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        ratings: {},
    }
}

cuprite_wire::kicad_part! {
    struct ExtraPadTwice {
        symbol: "test:DUAL_AMP",
        footprint: "test:SOIC-8-EP",
        extra_pads: ["9", "9"],
    }
}

fn main() {}

cuprite_wire::kicad_part! {
    struct UnknownRating {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        ratings: { power: 0.1, temperature: 125 },
    }
}

cuprite_wire::kicad_part! {
    struct ZeroRating {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        ratings: { voltage: 0.0 },
    }
}

// pcbnew takes the value from the component.
cuprite_wire::kicad_part! {
    struct ReservedField {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        fields: { "value" => "a field like any other", "Value" => "10k" },
    }
}

cuprite_wire::kicad_part! {
    struct RatingsNotSimulated {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        spice: excluded,
        ratings: { power: 0.1 },
    }
}

cuprite_wire::kicad_part! {
    struct ReservedFootprint {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        fields: { "Footprint" => "test:R_0805" },
    }
}

cuprite_wire::kicad_part! {
    struct ReservedReference {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        fields: { "Reference" => "R7" },
    }
}
