use std::panic::Location;

use super::{ErcReport, ErcSettings};
use crate::{
    error::CircuitErrors,
    parts::PinType,
    subcircuit::{Constructed, Interface, InterfaceWith, SubcircuitGenerator, construct},
};

/// Runs ERC on a subcircuit alone.
///
/// `ports` gives, for each node of the subcircuit's interface, the pin the circuit around it is
/// expected to connect, as a virtual pin named `port <name>`: e.g. [`PinType::Output`] for a node
/// driven from outside, [`PinType::Input`] for one read from outside, and [`PinType::PowerOut`] for
/// a supply. Nodes given `None` are checked as if nothing were connected to them.
///
/// Of several nodes on one net of the subcircuit (the ground pins of a header), give one
/// [`PinType::PowerOut`] and the others [`PinType::Passive`]: two sources on a net are reported as a
/// pin conflict, like a supply shorted to the ground.
///
/// A subcircuit that places units of a shared part of the circuit around it
/// ([`CircuitBuilder::place_unit`](crate::circuit::CircuitBuilder::place_unit)) is given a
/// [`SharedPart`](crate::circuit::SharedPart) made by another builder. The part stands in the
/// subcircuit, with its instance name, as if it were instantiated at the first placement of its
/// units: ERC checks the pins of the units placed there, and leaves out the units placed outside
/// (without reporting them as not placed) and the pins common to every unit that no placement
/// connects to anything.
///
/// A violation on a net without a label has a note with the ports the net is, as the automatic name of
/// the net (`Net-(D1-A)`) does not tell.
///
/// The type of `ports` is the interface of the subcircuit with an `Option<PinType>` for each node,
/// [`InterfaceWith<G, Option<PinType>>`](InterfaceWith), to name it in a function that checks any
/// subcircuit:
///
/// ```
/// use cuprite_wire::{
///     erc::{ErcSettings, check_subcircuit},
///     parts::PinType,
///     subcircuit::{InterfaceWith, SubcircuitGenerator},
/// };
///
/// #[track_caller]
/// fn check<G: SubcircuitGenerator<Options = ()>>(
///     block: &G,
///     ports: &InterfaceWith<G, Option<PinType>>,
/// ) {
///     check_subcircuit(block, &(), ports, &ErcSettings::default())
///         .unwrap()
///         .assert_clean();
/// }
/// ```
///
/// # Errors
/// The errors of the netlist conversion
/// ([`BuiltCircuit::to_netlist`](crate::circuit::BuiltCircuit::to_netlist)) if the subcircuit
/// cannot be converted.
#[track_caller]
pub fn check_subcircuit<G: SubcircuitGenerator>(
    generator: &G,
    options: &G::Options,
    ports: &InterfaceWith<G, Option<PinType>>,
    settings: &ErcSettings,
) -> Result<ErcReport, CircuitErrors> {
    let Constructed {
        mut circuit,
        interface,
        ..
    } = construct(generator, options, Location::caller());
    let names = <G::Interface as Interface>::names();
    circuit.name_ports(&interface, &names);
    for ((node, name), pin_type) in interface.into_iter().zip(names).zip(ports.values()) {
        if let Some(pin_type) = pin_type {
            circuit.virtual_pin(node, *pin_type, &format!("port {name}"));
        }
    }
    Ok(circuit.build_alone(options).to_netlist()?.erc(settings))
}
