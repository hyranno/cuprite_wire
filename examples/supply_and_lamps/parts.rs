//! The parts of both boards that are not in `cuprite_wire::basic`.

use cuprite_wire::kicad_part;

kicad_part! {
    /// A 1x04 pin header.
    pub struct Header1x04 {
        symbol: "Connector_Generic:Conn_01x04",
        footprint: "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical",
        spice: excluded,
    }
}

kicad_part! {
    /// A hole for an M3 screw. The symbol has no pins: it is only placed on the board, and neither
    /// simulated nor in the bill of materials.
    pub struct MountingHole {
        symbol: "Mechanical:MountingHole",
        footprint: "MountingHole:MountingHole_3.2mm_M3",
    }
}

kicad_part! {
    /// A 5 V linear regulator. The symbol has no model, so the example has one of its own.
    pub struct Regulator5V {
        symbol: "Regulator_Linear:AMS1117-5.0",
        pins: { "1" => "gnd", "2" => "out", "3" => "in" },
        sim: {
            library: "examples/supply_and_lamps/ldo_5v.lib",
            name: "ldo_5v",
            pins: { "1" => "gnd", "2" => "out", "3" => "in" },
        },
    }
}
