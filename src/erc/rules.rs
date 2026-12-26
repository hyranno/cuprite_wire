//! The checks made on each net, as pure functions of the electrical types of its pins.
//!
//! They follow KiCad 10's `ERC_TESTER::TestPinToPin` (`eeschema/erc/erc.cpp`),
//! `CONNECTION_GRAPH::ercCheckNoConnects` and `CONNECTION_GRAPH::ercCheckLabels`
//! (`eeschema/connection_graph.cpp`).

use std::collections::{BTreeSet, HashSet};

use super::{ErcRule, PinAllowance, PinMap, Severity};
use crate::parts::PinType;

/// A pin of a net, as seen by the checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetPin<'a> {
    pub pin_type: PinType,
    pub stack: Stack,
    /// The rules allowed for the pin.
    pub allowances: &'a [PinAllowance],
}

/// Where a pin of a net comes from, and which pins it is connected to inside its part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stack {
    /// A pin of a part in an internal connection group. Pins of the same type in the same group
    /// are stacked (like KiCad's stacked pins): a conflict between them is not reported, and they
    /// count as one pin.
    Group { component: usize, group: usize },
    /// A pin of a part in no internal connection group.
    Alone,
    /// A virtual pin ([`ErcMark::VirtualPin`](super::ErcMark::VirtualPin)).
    Virtual,
}

/// A problem found on one net. Pins are indices into the pins given to [`check_net`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NetFinding {
    PinToPin {
        pin: usize,
        other: usize,
        severity: Severity,
    },
    PinNotConnected {
        pin: usize,
    },
    PinNotDriven {
        pin: usize,
    },
    PowerPinNotDriven {
        pin: usize,
    },
    NoConnectConnected {
        pins: Vec<usize>,
    },
    LabelSinglePin {
        pin: usize,
    },
    /// Not a problem: a violation of `rule` was left out by the allowance of `pin`.
    Allowed {
        pin: usize,
        rule: ErcRule,
    },
}

/// What a net has besides its pins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct NetFlags {
    /// The net has a no-connect mark.
    pub no_connect: bool,
    /// The pins are all on one board, and the no-connect marks are outside it: they are about the
    /// interface of the board, which may connect several of its pins.
    pub no_connect_outside_board: bool,
    /// The net has a label.
    pub labeled: bool,
}

/// Pin types driving a net without `power_in` pins.
const DRIVING: [PinType; 5] = [
    PinType::Output,
    PinType::PowerOut,
    PinType::Passive,
    PinType::TriState,
    PinType::Bidirectional,
];

/// Pin types needing a driver on their net.
const DRIVEN: [PinType; 2] = [PinType::Input, PinType::PowerIn];

/// The order in which KiCad picks the pin a conflict is reported on (descending).
fn report_weight(pin_type: PinType) -> u32 {
    match pin_type {
        PinType::Free => 11,
        PinType::Unspecified => 10,
        PinType::Passive => 9,
        PinType::OpenCollector => 8,
        PinType::OpenEmitter => 7,
        PinType::Input => 6,
        PinType::TriState => 5,
        PinType::Bidirectional => 4,
        PinType::Output => 3,
        PinType::PowerIn => 2,
        PinType::PowerOut => 1,
        PinType::NoConnect => 0,
    }
}

fn is_stacked(a: &NetPin, b: &NetPin) -> bool {
    matches!(a.stack, Stack::Group { .. }) && a.stack == b.stack && a.pin_type == b.pin_type
}

/// The pins whose allowance of `rule` covers `pin`: the pin itself, and those stacked with it.
fn allowing(pins: &[NetPin], pin: usize, rule: ErcRule) -> Vec<usize> {
    (0..pins.len())
        .filter(|&other| other == pin || is_stacked(&pins[other], &pins[pin]))
        .filter(|&other| pins[other].allowances.iter().any(|a| a.rule == rule))
        .collect()
}

/// Checks one net. `pins` are its part pins followed by its virtual pins. Findings are in a
/// deterministic order.
pub(crate) fn check_net(pins: &[NetPin], flags: NetFlags, pin_map: &PinMap) -> Vec<NetFinding> {
    let NetFlags {
        no_connect,
        no_connect_outside_board,
        labeled,
    } = flags;
    let mut findings = pin_to_pin(pins, pin_map);

    // Pins of parts, counting connected pins of one part once.
    let mut seen = HashSet::new();
    let unique: Vec<usize> = (0..pins.len())
        .filter(|&i| match pins[i].stack {
            Stack::Group { .. } => seen.insert((pins[i].stack, pins[i].pin_type)),
            Stack::Alone => true,
            Stack::Virtual => false,
        })
        .collect();
    // Several pins of a board whose interface is not connected are a net of the board like any
    // other: not a mistake, but they need a driver.
    let no_connect = no_connect && !(no_connect_outside_board && unique.len() > 1);

    // Pins needing a driver. A net with a `power_in` pin is a power net, which only `power_out`
    // pins drive; on it, a `power_in` pin is reported rather than an input pin.
    let power_net = pins.iter().any(|pin| pin.pin_type == PinType::PowerIn);
    let needs_driver = |pin: &NetPin| {
        if power_net {
            pin.pin_type == PinType::PowerIn
        } else {
            DRIVEN.contains(&pin.pin_type)
        }
    };
    let has_driver = pins.iter().any(|pin| {
        if power_net {
            pin.pin_type == PinType::PowerOut
        } else {
            DRIVING.contains(&pin.pin_type)
        }
    });
    if !has_driver && !no_connect {
        let rule = if power_net {
            ErcRule::PowerPinNotDriven
        } else {
            ErcRule::PinNotDriven
        };
        // The first pin the rule is not allowed for.
        for pin in (0..pins.len()).filter(|&pin| needs_driver(&pins[pin])) {
            if report_allowed(pins, pin, rule, &mut findings) {
                continue;
            }
            findings.push(if power_net {
                NetFinding::PowerPinNotDriven { pin }
            } else {
                NetFinding::PinNotDriven { pin }
            });
            break;
        }
    }

    if no_connect {
        if unique.len() > 1 {
            findings.push(NetFinding::NoConnectConnected { pins: unique });
        }
    } else if unique.len() == 1 && !pins.iter().any(|pin| pin.stack == Stack::Virtual) {
        // Like KiCad, a label counts as a connection of the pin, and is reported instead.
        let pin = unique[0];
        if labeled {
            if !report_allowed(pins, pin, ErcRule::LabelSinglePin, &mut findings) {
                findings.push(NetFinding::LabelSinglePin { pin });
            }
        } else if !matches!(pins[pin].pin_type, PinType::NoConnect | PinType::Free)
            && !report_allowed(pins, pin, ErcRule::PinNotConnected, &mut findings)
        {
            findings.push(NetFinding::PinNotConnected { pin });
        }
    }
    findings
}

/// Whether `rule` is allowed for `pin`, which violates it: adds the allowances to `findings` if so.
fn report_allowed(
    pins: &[NetPin],
    pin: usize,
    rule: ErcRule,
    findings: &mut Vec<NetFinding>,
) -> bool {
    let allowing = allowing(pins, pin, rule);
    findings.extend((allowing.iter()).map(|&pin| NetFinding::Allowed { pin, rule }));
    !allowing.is_empty()
}

/// Conflicting pairs of pin types. Like KiCad, each pin with a conflict is reported once, starting
/// from the pins with the larger [`report_weight`], and the conflicts reported with a pin are not
/// reported again. KiCad pairs the pin with the nearest conflicting pin on the sheet; here it is
/// paired with the conflicting pin of the highest severity (the first one among those).
///
/// A pin with an allowance may be connected to a supply and to the other pins with one. Its conflict
/// with any other pin stays: the allowance of a grounded output does not hide the output of another
/// part shorted to the ground, even if no pin of the type `power_out` is there to conflict with it.
fn pin_to_pin(pins: &[NetPin], pin_map: &PinMap) -> Vec<NetFinding> {
    let is_supply = |pin: &NetPin| matches!(pin.pin_type, PinType::PowerOut | PinType::PowerIn);
    let allowing: Vec<Vec<usize>> = (0..pins.len())
        .map(|pin| allowing(pins, pin, ErcRule::PinToPin))
        .collect();
    let mut used = BTreeSet::new();
    let mut conflicts = Vec::new();
    for (i, a) in pins.iter().enumerate() {
        for (j, b) in pins.iter().enumerate().skip(i + 1) {
            let severity = pin_map.get(a.pin_type, b.pin_type);
            if severity == Severity::Ignore || is_stacked(a, b) {
                continue;
            }
            let allowed = match (allowing[i].is_empty(), allowing[j].is_empty()) {
                (true, true) => false,
                (false, true) => is_supply(b),
                (true, false) => is_supply(a),
                (false, false) => true,
            };
            if allowed {
                used.extend(allowing[i].iter().chain(&allowing[j]).copied());
            } else {
                conflicts.push((i, j, severity));
            }
        }
    }
    let mut order: Vec<usize> = (0..pins.len())
        .filter(|&pin| conflicts.iter().any(|&(i, j, _)| i == pin || j == pin))
        .collect();
    // A stable sort keeps the pin order among the pins of the same weight. The pins with an
    // allowance come last, so that a pin that conflicts with several of them is reported once.
    order.sort_by_key(|&pin| {
        let weight = std::cmp::Reverse(report_weight(pins[pin].pin_type));
        (!allowing[pin].is_empty(), weight)
    });

    let rule = ErcRule::PinToPin;
    let mut findings: Vec<_> = (used.into_iter())
        .map(|pin| NetFinding::Allowed { pin, rule })
        .collect();
    for pin in order {
        let (involved, rest): (Vec<_>, Vec<_>) = conflicts
            .into_iter()
            .partition(|&(i, j, _)| i == pin || j == pin);
        conflicts = rest;
        let partner = involved
            .into_iter()
            .map(|(i, j, severity)| (if i == pin { j } else { i }, severity))
            .min_by_key(|&(other, severity)| (std::cmp::Reverse(severity), other));
        if let Some((other, severity)) = partner {
            findings.push(NetFinding::PinToPin {
                pin,
                other,
                severity,
            });
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use PinType::*;

    /// Pins of different parts.
    fn pins(types: &[PinType]) -> Vec<NetPin<'static>> {
        types
            .iter()
            .map(|&pin_type| NetPin {
                pin_type,
                stack: Stack::Alone,
                allowances: &[],
            })
            .collect()
    }

    fn virtual_pin(pin_type: PinType) -> NetPin<'static> {
        NetPin {
            pin_type,
            stack: Stack::Virtual,
            allowances: &[],
        }
    }

    fn check(pins: &[NetPin]) -> Vec<NetFinding> {
        check_net(pins, NetFlags::default(), &PinMap::default())
    }

    fn check_with(pins: &[NetPin], no_connect: bool, labeled: bool) -> Vec<NetFinding> {
        let flags = NetFlags {
            no_connect,
            labeled,
            ..Default::default()
        };
        check_net(pins, flags, &PinMap::default())
    }

    #[test]
    fn test_pin_map_is_kicads_default() {
        // erc.pin_map of a KiCad 9 or 10 project, in the order of PinType::ALL.
        let kicad = [
            [0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2],
            [0, 2, 0, 1, 0, 0, 1, 0, 2, 2, 2, 2],
            [0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 2],
            [0, 1, 0, 0, 0, 0, 1, 1, 2, 1, 1, 2],
            [0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2],
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            [1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 2],
            [0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 2],
            [0, 2, 1, 2, 0, 0, 1, 0, 2, 2, 2, 2],
            [0, 2, 0, 1, 0, 0, 1, 0, 2, 0, 0, 2],
            [0, 2, 1, 1, 0, 0, 1, 0, 2, 0, 0, 2],
            [2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2],
        ];
        let pin_map = PinMap::default();
        for a in PinType::ALL {
            for b in PinType::ALL {
                let expected = [Severity::Ignore, Severity::Warning, Severity::Error]
                    [kicad[a.index()][b.index()]];
                assert_eq!(pin_map.get(a, b), expected, "{a} - {b}");
                // Every cell is checked against a pin pair on a net.
                let conflicts: Vec<_> = check(&pins(&[a, b]))
                    .into_iter()
                    .filter_map(|finding| match finding {
                        NetFinding::PinToPin { severity, .. } => Some(severity),
                        _ => None,
                    })
                    .collect();
                let expected_conflicts = if expected == Severity::Ignore {
                    vec![]
                } else {
                    vec![expected]
                };
                assert_eq!(conflicts, expected_conflicts, "{a} - {b}");
            }
        }
    }

    #[test]
    fn test_conflicts_are_reported_once_per_pin() {
        // The unspecified pin (largest weight) is reported first with all its conflicts;
        // the two outputs are then reported together.
        assert_eq!(
            check(&pins(&[Output, Unspecified, Output])),
            vec![
                NetFinding::PinToPin {
                    pin: 1,
                    other: 0,
                    severity: Severity::Warning
                },
                NetFinding::PinToPin {
                    pin: 0,
                    other: 2,
                    severity: Severity::Error
                },
            ]
        );
        // The most severe conflict of a pin is reported.
        assert_eq!(
            check(&pins(&[TriState, PowerOut, Output])),
            vec![
                NetFinding::PinToPin {
                    pin: 0,
                    other: 1,
                    severity: Severity::Error
                },
                NetFinding::PinToPin {
                    pin: 2,
                    other: 1,
                    severity: Severity::Error
                },
            ]
        );
    }

    #[test]
    fn test_stacked_pins_do_not_conflict() {
        let stacked = [
            NetPin {
                pin_type: Output,
                stack: Stack::Group {
                    component: 0,
                    group: 0,
                },
                allowances: &[],
            },
            NetPin {
                pin_type: Output,
                stack: Stack::Group {
                    component: 0,
                    group: 0,
                },
                allowances: &[],
            },
            NetPin {
                pin_type: Input,
                stack: Stack::Group {
                    component: 1,
                    group: 0,
                },
                allowances: &[],
            },
        ];
        assert_eq!(check(&stacked), vec![]);
        // Pins of one part that are not connected inside it conflict, and count as two pins.
        let separate = [
            NetPin {
                pin_type: Output,
                stack: Stack::Group {
                    component: 0,
                    group: 0,
                },
                allowances: &[],
            },
            NetPin {
                pin_type: Output,
                stack: Stack::Group {
                    component: 0,
                    group: 1,
                },
                allowances: &[],
            },
        ];
        assert_eq!(
            check(&separate),
            vec![NetFinding::PinToPin {
                pin: 0,
                other: 1,
                severity: Severity::Error
            }]
        );
        // Stacked pins alone are not connected to anything else.
        assert_eq!(
            check(&stacked[..2]),
            vec![NetFinding::PinNotConnected { pin: 0 }]
        );
    }

    #[test]
    fn test_drivers() {
        for driver in [Output, PowerOut, Passive, TriState, Bidirectional] {
            assert_eq!(check(&pins(&[Input, driver])), vec![], "{driver}");
        }
        for other in [Input, Unspecified, OpenCollector, OpenEmitter, Free] {
            assert!(
                check(&pins(&[Input, other])).contains(&NetFinding::PinNotDriven { pin: 0 }),
                "{other}"
            );
        }
        // Only power_out drives a net with a power_in pin, and the power_in pin is reported.
        assert_eq!(
            check(&pins(&[Input, PowerIn, Passive, Output])),
            vec![NetFinding::PowerPinNotDriven { pin: 1 }]
        );
        assert_eq!(check(&pins(&[Input, PowerIn, PowerOut])), vec![]);
        // A virtual pin drives the net.
        assert_eq!(check(&[pins(&[PowerIn])[0], virtual_pin(PowerOut)]), vec![]);
        // Nothing to drive.
        assert_eq!(check(&pins(&[Passive, Output])), vec![]);
    }

    #[test]
    fn test_unconnected_pins() {
        assert_eq!(
            check(&pins(&[Passive])),
            vec![NetFinding::PinNotConnected { pin: 0 }]
        );
        // KiCad reports both for a lone input pin.
        assert_eq!(
            check(&pins(&[Input])),
            vec![
                NetFinding::PinNotDriven { pin: 0 },
                NetFinding::PinNotConnected { pin: 0 }
            ]
        );
        assert_eq!(check(&pins(&[NoConnect])), vec![]);
        assert_eq!(check(&pins(&[Free])), vec![]);
        // A virtual pin is something to connect to.
        assert_eq!(check(&[pins(&[Passive])[0], virtual_pin(Output)]), vec![]);
    }

    #[test]
    fn test_no_connect_mark() {
        // The mark silences unconnected and undriven pins.
        assert_eq!(check_with(&pins(&[Input]), true, false), vec![]);
        assert_eq!(
            check_with(&pins(&[Input, Passive]), true, false),
            vec![NetFinding::NoConnectConnected { pins: vec![0, 1] }]
        );
        // Virtual pins do not count as connections.
        assert_eq!(
            check_with(&[pins(&[Passive])[0], virtual_pin(Output)], true, false),
            vec![]
        );
        // Nor does a label on a single pin.
        assert_eq!(check_with(&pins(&[Passive]), true, true), vec![]);
    }

    #[test]
    fn test_label_single_pin() {
        // Reported instead of the unconnected pin, for any pin type.
        for pin_type in [Passive, NoConnect, Free] {
            assert_eq!(
                check_with(&pins(&[pin_type]), false, true),
                vec![NetFinding::LabelSinglePin { pin: 0 }],
                "{pin_type}"
            );
        }
        let stacked = [NetPin {
            pin_type: Passive,
            stack: Stack::Group {
                component: 0,
                group: 0,
            },
            allowances: &[],
        }; 2];
        assert_eq!(
            check_with(&stacked, false, true),
            vec![NetFinding::LabelSinglePin { pin: 0 }]
        );
        assert_eq!(check_with(&pins(&[Passive, Passive]), false, true), vec![]);
        assert_eq!(
            check_with(&[pins(&[Passive])[0], virtual_pin(PowerOut)], false, true),
            vec![]
        );
    }

    fn allowance(rule: ErcRule) -> [PinAllowance; 1] {
        [PinAllowance {
            rule,
            trace: Default::default(),
        }]
    }

    /// The pins `types`, of which those in `allowed` have `allowances`.
    fn allowed_pins<'a>(
        types: &[PinType],
        allowed: &[usize],
        allowances: &'a [PinAllowance],
    ) -> Vec<NetPin<'a>> {
        let mut pins = pins(types);
        for &pin in allowed {
            pins[pin].allowances = allowances;
        }
        pins
    }

    #[test]
    fn test_allowed_conflicts() {
        let rule = ErcRule::PinToPin;
        let allowances = allowance(rule);
        let used = |pin| NetFinding::Allowed { pin, rule };
        let error = |pin, other| NetFinding::PinToPin {
            pin,
            other,
            severity: Severity::Error,
        };
        let check = |types: &[PinType], allowed: &[usize]| {
            check(&allowed_pins(types, allowed, &allowances))
        };
        // Two grounded outputs, with and without a source on the ground.
        assert_eq!(
            check(&[Output, Output, Passive], &[0, 1]),
            [used(0), used(1)]
        );
        assert_eq!(
            check(&[Output, Output, PowerOut], &[0, 1]),
            [used(0), used(1)]
        );
        // A tri-state output conflicts with the ground pins of the other parts.
        assert_eq!(check(&[TriState, PowerIn, PowerOut], &[0]), [used(0)]);
        // The output of another part is still reported, whether or not a source is there.
        assert_eq!(check(&[Output, Output], &[0]), [error(1, 0)]);
        // Once, however many pins are allowed.
        assert_eq!(
            check(&[Output, Output, Output, PowerOut], &[0, 1]),
            [used(0), used(1), error(2, 0)]
        );
        // Nothing to allow.
        assert_eq!(check(&[Output, Passive], &[0]), []);
    }

    #[test]
    fn test_allowed_pins_of_the_other_rules() {
        // The next pin that is not driven is reported instead.
        let allowances = allowance(ErcRule::PinNotDriven);
        let used = |pin| NetFinding::Allowed {
            pin,
            rule: ErcRule::PinNotDriven,
        };
        assert_eq!(
            check(&allowed_pins(&[Input, Input], &[0], &allowances)),
            [used(0), NetFinding::PinNotDriven { pin: 1 }]
        );
        assert_eq!(
            check(&allowed_pins(&[Input, Input], &[0, 1], &allowances)),
            [used(0), used(1)]
        );
        // Another rule is not allowed with it.
        assert_eq!(
            check(&allowed_pins(&[Input], &[0], &allowances)),
            [used(0), NetFinding::PinNotConnected { pin: 0 }]
        );
        assert_eq!(
            check(&allowed_pins(&[PowerIn, Passive], &[0], &allowances)),
            [NetFinding::PowerPinNotDriven { pin: 0 }]
        );
        let rule = ErcRule::PowerPinNotDriven;
        assert_eq!(
            check(&allowed_pins(&[PowerIn, Input], &[0], &allowance(rule))),
            [NetFinding::Allowed { pin: 0, rule }]
        );
        let rule = ErcRule::LabelSinglePin;
        assert_eq!(
            check_with(
                &allowed_pins(&[Passive], &[0], &allowance(rule)),
                false,
                true
            ),
            [NetFinding::Allowed { pin: 0, rule }]
        );
    }

    #[test]
    fn test_stacked_pins_are_allowed_together() {
        let rule = ErcRule::PinNotConnected;
        let allowances = allowance(rule);
        let mut stacked = pins(&[Passive, Passive]);
        for pin in &mut stacked {
            pin.stack = Stack::Group {
                component: 0,
                group: 0,
            };
        }
        stacked[1].allowances = &allowances;
        assert_eq!(check(&stacked), [NetFinding::Allowed { pin: 1, rule }]);
    }
}
