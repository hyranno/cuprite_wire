//! An ideal resistor, capacitor and inductor given by a number.

use crate::{
    __pin_nodes,
    parts::Part,
    spice::{SpiceElement, SpicePartInfo, spice_number},
};

/// Defines a part that is one `R`, `C` or `L` element with the pins `p` and `n`.
///
/// The prefix of the references starts with the letter of the element, which ngspice needs, but is not that
/// letter alone: the parts of the circuit under test are numbered together with those of the bench, and a
/// bench with an `R1` of its own would change their references.
macro_rules! passive {
    (
        $(#[$doc:meta])*
        $part:ident, $nodes:ident, $device:literal, $prefix:literal, $what:literal;
        $(#[$value_doc:meta])*
        $value:ident
    ) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq)]
        #[non_exhaustive]
        pub struct $part {
            $(#[$value_doc])*
            pub $value: f64,
        }

        impl $part {
            /// The positive pin: a current from `p` through the part to `n` is positive.
            pub const P: &'static str = "p";
            /// The negative pin.
            pub const N: &'static str = "n";

            #[doc = concat!("A part of `", stringify!($value), "`.")]
            ///
            /// # Panics
            #[doc = concat!("If `", stringify!($value), "` is not finite and positive.")]
            #[track_caller]
            pub fn new($value: f64) -> Self {
                let part = $part { $value };
                part.validate();
                part
            }

            /// Checks the value, also when the netlist is written (the field is public).
            #[track_caller]
            fn validate(&self) {
                assert!(
                    self.$value.is_finite() && self.$value > 0.0,
                    concat!("the ", $what, " must be finite and positive: {}"),
                    self.$value
                );
            }
        }

        __pin_nodes! {
            #[doc = concat!("The nodes of the pins of a [`", stringify!($part), "`](super::", stringify!($part), ").")]
            pub struct $nodes {
                /// The positive pin.
                p: $part::P,
                /// The negative pin.
                n: $part::N,
            }
        }

        impl Part for $part {
            type Pins = $nodes;

            fn ref_prefix(&self) -> String {
                $prefix.into()
            }
            fn pin_ids(&self) -> Vec<String> {
                vec![Self::P.into(), Self::N.into()]
            }
            fn value(&self) -> String {
                self.validate();
                spice_number(self.$value)
            }
            fn spice(&self) -> Option<SpicePartInfo> {
                Some(SpicePartInfo::element(SpiceElement::new(
                    $device,
                    [Self::P, Self::N],
                    self.value(),
                )))
            }
        }
    };
}

passive! {
    /// An ideal resistor (SPICE `R`) for a test bench, with the pins `p` and `n`: a load, or the resistance of a
    /// battery or of the output of a microcontroller.
    ///
    /// Its references are `RIDEAL1`, `RIDEAL2`, ..., so the resistors of the circuit under test keep theirs.
    /// For a resistance between one pin and its net, without a change of the circuit, see
    /// [`SpiceNetlist::with_series`](crate::spice::SpiceNetlist::with_series).
    ///
    /// ```
    /// use cuprite_wire::{
    ///     circuit::CircuitBuilder,
    ///     naming::NetLabel,
    ///     spice::{IndependentSource, devices::Resistor},
    /// };
    ///
    /// // A battery of 3 V with an internal resistance of 10 Ω, and a load of 290 Ω.
    /// let mut c = CircuitBuilder::<()>::new();
    /// let cell = c.instantiate_part(IndependentSource::voltage(3.0));
    /// let internal = c.instantiate_part(Resistor::new(10.0));
    /// let load = c.instantiate_part(Resistor::new(290.0));
    /// c.connect(cell.p, internal.p);
    /// c.connect(internal.n, load.p);
    /// c.connect(load.n, cell.n);
    /// c.label(cell.n, NetLabel::global("GND"));
    ///
    /// let netlist = c.build(&()).to_netlist()?.to_spice()?;
    /// assert!(netlist.to_string().contains("RIDEAL2 Net-_RIDEAL1-n_ 0 290\n"));
    /// let current = netlist.deck().device_parameter(&load, "i")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    Resistor, ResistorNodes, 'R', "RIDEAL", "resistance of an ideal resistor";
    /// The resistance in ohms. Not 0, which ngspice would replace with a resistance of its own: connect the
    /// nodes instead.
    ohms
}

passive! {
    /// An ideal capacitor (SPICE `C`) for a test bench, with the pins `p` and `n`. Its references are `CIDEAL1`,
    /// `CIDEAL2`, ..., so the capacitors of the circuit under test keep theirs.
    ///
    /// The voltage it starts from in a [`Tran::with_uic`](crate::spice::analysis::Tran::with_uic) is the
    /// parameter `ic` of the element:
    ///
    /// ```
    /// use cuprite_wire::{circuit::CircuitBuilder, parts::PartExt, spice::devices::Capacitor};
    ///
    /// let mut c: CircuitBuilder = CircuitBuilder::new();
    /// // 4 µF, charged to 0.64 V.
    /// let charged = c.instantiate_part(Capacitor::new(4e-6).with_spice_params([("ic", "0.64")]));
    /// # let _ = charged.p;
    /// ```
    Capacitor, CapacitorNodes, 'C', "CIDEAL", "capacitance of an ideal capacitor";
    /// The capacitance in farads.
    farads
}

passive! {
    /// An ideal inductor (SPICE `L`) for a test bench, with the pins `p` (the dotted end) and `n`. Its references
    /// are `LIDEAL1`, `LIDEAL2`, ..., so the inductors of the circuit under test keep theirs.
    ///
    /// The current from `p` to `n` it starts from in a
    /// [`Tran::with_uic`](crate::spice::analysis::Tran::with_uic) is the parameter `ic` of the element, set as
    /// for a [`Capacitor`]. For an inductance between one pin and its net, without a change of the circuit, see
    /// [`SpiceNetlist::with_series`](crate::spice::SpiceNetlist::with_series).
    Inductor, InductorNodes, 'L', "LIDEAL", "inductance of an ideal inductor";
    /// The inductance in henries.
    henries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_elements() {
        let element = |device, value: &str| {
            Some(SpicePartInfo::element(SpiceElement::new(
                device,
                ["p", "n"],
                value,
            )))
        };
        assert_eq!(Resistor::new(4.7e3).spice(), element('R', "4700"));
        assert_eq!(Capacitor::new(1e-7).spice(), element('C', "1e-7"));
        assert_eq!(Inductor::new(1e-5).spice(), element('L', "1e-5"));
    }

    #[test]
    #[should_panic(expected = "the resistance of an ideal resistor must be finite and positive: 0")]
    fn test_zero_resistance() {
        Resistor::new(0.0);
    }

    #[test]
    #[should_panic(
        expected = "the capacitance of an ideal capacitor must be finite and positive: NaN"
    )]
    fn test_capacitance_nan() {
        Capacitor::new(f64::NAN);
    }

    #[test]
    #[should_panic(
        expected = "the inductance of an ideal inductor must be finite and positive: -1"
    )]
    fn test_negative_inductance() {
        Inductor::new(-1.0);
    }

    /// The field is public, so the value is checked again for the netlist.
    #[test]
    #[should_panic(expected = "must be finite and positive: inf")]
    fn test_changed_field() {
        let mut r = Resistor::new(1.0);
        r.ohms = f64::INFINITY;
        r.spice();
    }
}
