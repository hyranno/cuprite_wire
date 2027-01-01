cuprite_wire::kicad_part! {
    struct Logo {
        symbol: "test:LOGO",
        footprint: "test:HOLE",
    }
}

cuprite_wire::kicad_part! {
    struct Numbered {
        symbol: "test:LOGO",
        footprint: "test:HOLE",
        ref_prefix: "LOGO1",
    }
}

// Given by hand.
cuprite_wire::kicad_part! {
    struct Named {
        symbol: "test:LOGO",
        footprint: "test:HOLE",
        ref_prefix: "LOGO",
    }
}

fn uses(_: Logo, _: Numbered, _: Named) {}

fn main() {}
