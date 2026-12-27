// The constants of the parameters of a model.

cuprite_wire::spice_part! {
    pub struct Supervisor {
        library: "${TEST_MODELS}/vsup01.lib",
        name: "VSUP01",
    }
}

cuprite_wire::spice_part! {
    pub struct Deferred {
        library: deferred("${TEST_MODELS}/vsup01.lib"),
        name: "VSUP01",
        ports: ["CTR", "CTS", "GND", "RESET_B", "SENSE", "VDD"],
        params: { "VTH" => "0.6" },
    }
}

// The constant of a pin is that of a parameter.
cuprite_wire::spice_part! {
    struct SameConstant {
        library: "${TEST_MODELS}/vsup01.lib",
        name: "VSUP01",
        pins: { "VDD" => "vdd", "SENSE" => "param_vth" },
    }
}

fn main() {
    let _ = Supervisor::PARAM_VTHR;
    let _ = Deferred::PARAM_VTH;
    // The library is not read, so only the names in `params` are known.
    let _ = Deferred::PARAM_VDDMIN;
}
