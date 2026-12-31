// A part, a net name or a part without a pin ID is not a pin of a part.
use cuprite_wire::{
    basic::Resistor0603,
    circuit::CircuitBuilder,
    spice::{PartPinError, Series, SpiceNetlist},
};

fn add(netlist: &SpiceNetlist, series: Series) -> Result<(), PartPinError> {
    let mut c = CircuitBuilder::<()>::new();
    let r = c.instantiate_part(Resistor0603::new("1k"));
    netlist.with_series(&r, series)?;
    netlist.with_series("/OUT", series)?;
    // These are.
    netlist.with_series(r.p1, series)?;
    netlist.with_series((&r, "1"), series)?;
    netlist.with_series(("/sub/r1", "1"), series)?;
    Ok(())
}

fn main() {}
