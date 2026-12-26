cuprite_wire::kicad_part! {
    /// `p2` is the field of pin 2.
    struct Clash {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        pins: { "1" => "p2" },
    }
}

cuprite_wire::kicad_part! {
    struct Resistor {
        symbol: "test:R",
        footprint: "test:R_0603",
        value: param,
        pins: { "1" => "a" },
    }
}

fn main() {
    let mut c = cuprite_wire::circuit::CircuitBuilder::<()>::new();
    let r = c.instantiate_part(Resistor::new("1k"));
    c.connect(r.a, r.p3);
}
