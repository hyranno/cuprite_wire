//! The report of ERC, and what collects the violations for it.

use std::{collections::HashSet, fmt};

use super::{
    ErcMark, ErcPin, ErcRule, ErcSettings, ErcViolation, ErcViolationKind, NodeMark, PinAllowance,
    Severity, notes::Place, rules::NetFinding,
};
use crate::{
    error::{Diagnostic, quoted_list, write_lines},
    naming::NodeLabel,
    netlist::Net,
    trace::Trace,
};

/// An allowance that excluded nothing ([`ErcReport::unused_allowances`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnusedAllowance {
    /// The allowed rule.
    pub rule: ErcRule,
    /// The net: its name, or the names its labels give it if it has no part pins.
    pub net: String,
    /// The pin, if the rule is allowed for a pin
    /// ([`CircuitBuilder::erc_allow_pin`](crate::circuit::CircuitBuilder::erc_allow_pin)) and not
    /// for the net ([`CircuitBuilder::erc_allow`](crate::circuit::CircuitBuilder::erc_allow)).
    pub pin: Option<ErcPin>,
    /// The names, if only these are allowed
    /// ([`CircuitBuilder::allow_board_names`](crate::circuit::CircuitBuilder::allow_board_names)).
    pub board_names: Vec<String>,
    /// Where the rule was allowed.
    pub trace: Trace,
}

impl fmt::Display for UnusedAllowance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let UnusedAllowance {
            rule,
            net,
            pin,
            board_names,
            trace,
        } = self;
        write!(f, "net {net:?}: {rule:?} is allowed")?;
        if let Some(pin) = pin {
            write!(f, " for {pin}")?;
        }
        if board_names.is_empty() {
            write!(f, " but not violated")?;
        } else {
            write!(
                f,
                " for the names {}, but the boards do not differ in these alone",
                quoted_list(board_names)
            )?;
        }
        if !trace.0.is_empty() {
            write!(f, "\n{trace}")?;
        }
        Ok(())
    }
}

/// The violations found by ERC, without the ignored ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErcReport {
    /// The reported violations, errors and warnings alike.
    pub violations: Vec<ErcViolation>,
    /// The allowances ([`CircuitBuilder::erc_allow`], [`CircuitBuilder::erc_allow_pin`] and
    /// [`CircuitBuilder::allow_board_names`]) that excluded nothing. They are not violations, and
    /// `Display` leaves them out: a subcircuit may need an allowance only when it is checked alone, or
    /// only on the board.
    ///
    /// [`CircuitBuilder::erc_allow`]: crate::circuit::CircuitBuilder::erc_allow
    /// [`CircuitBuilder::erc_allow_pin`]: crate::circuit::CircuitBuilder::erc_allow_pin
    /// [`CircuitBuilder::allow_board_names`]: crate::circuit::CircuitBuilder::allow_board_names
    pub unused_allowances: Vec<UnusedAllowance>,
}

impl ErcReport {
    /// The violations of [`Severity::Error`].
    pub fn errors(&self) -> impl Iterator<Item = &ErcViolation> {
        self.violations
            .iter()
            .filter(|v| v.severity == Severity::Error)
    }

    /// The violations of [`Severity::Warning`].
    pub fn warnings(&self) -> impl Iterator<Item = &ErcViolation> {
        self.violations
            .iter()
            .filter(|v| v.severity == Severity::Warning)
    }

    /// Whether any violation is an error.
    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }

    /// Whether there is no violation at all, warnings included.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Fails a test if there is an error.
    ///
    /// # Panics
    /// If any violation is an error, with all violations (warnings included) in the message.
    #[track_caller]
    pub fn assert_no_errors(&self) {
        assert!(!self.has_errors(), "ERC found errors:\n{self}");
    }

    /// Fails a test if there is any violation.
    ///
    /// # Panics
    /// If there is any violation, warnings included, with all violations in the message.
    #[track_caller]
    pub fn assert_clean(&self) {
        assert!(self.is_clean(), "ERC found violations:\n{self}");
    }

    /// Fails a test if an allowance excluded nothing ([`ErcReport::unused_allowances`]), so that it does
    /// not stay when it is not needed any more. It does not look at the violations: use it after
    /// [`ErcReport::assert_clean`].
    ///
    /// It is for the check of a whole board. In the check of a subcircuit alone, or of a board that
    /// uses it, an allowance that only the other one needs is unused.
    ///
    /// # Panics
    /// If there is any unused allowance, with all of them in the message.
    #[track_caller]
    pub fn assert_allowances_used(&self) {
        if !self.unused_allowances.is_empty() {
            let unused: Vec<String> = (self.unused_allowances.iter())
                .map(ToString::to_string)
                .collect();
            panic!("ERC allowances excluded nothing:\n{}", unused.join("\n"));
        }
    }
}

impl fmt::Display for ErcReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_lines(f, &self.violations)
    }
}

/// Collects the violations while the checks run, and the allowances that exclude some.
pub(super) struct Reporter<'a> {
    pub(super) settings: &'a ErcSettings,
    pub(super) violations: Vec<ErcViolation>,
    /// The allowances of nets and pins in the netlist that excluded a violation, by their address.
    pub(super) used_marks: HashSet<*const NodeMark>,
    pub(super) used_allowances: HashSet<*const PinAllowance>,
}

impl Reporter<'_> {
    /// Whether `rule`, which a net violates, is allowed by its `marks`. Records the use of the marks.
    pub(super) fn is_allowed(&mut self, marks: &[NodeMark], rule: ErcRule) -> bool {
        let mut allowed = false;
        for mark in marks.iter().filter(|mark| mark.allows(rule)) {
            self.used_marks.insert(std::ptr::from_ref(mark));
            allowed = true;
        }
        allowed
    }

    /// Whether the names of `signals`, the names that boards without a name in common give a net, are
    /// allowed by its `marks`: one mark has a name of each. Records the use of the marks.
    pub(super) fn allows_board_names(
        &mut self,
        marks: &[NodeMark],
        signals: &[Vec<&NodeLabel>],
    ) -> bool {
        let mut allowed = false;
        for mark in marks {
            let ErcMark::AllowBoardNames(names) = &mark.mark else {
                continue;
            };
            let has_name = |label: &&NodeLabel| names.iter().any(|name| name == label.label.name());
            if signals.iter().all(|labels| labels.iter().any(has_name)) {
                self.used_marks.insert(std::ptr::from_ref(mark));
                allowed = true;
            }
        }
        allowed
    }

    /// Whether `rule`, which a pin violates, is in its `allowances`. Records the use of those.
    pub(super) fn use_allowances(&mut self, allowances: &[PinAllowance], rule: ErcRule) -> bool {
        let mut allowed = false;
        for allowance in allowances.iter().filter(|a| a.rule == rule) {
            self.used_allowances.insert(std::ptr::from_ref(allowance));
            allowed = true;
        }
        allowed
    }

    pub(super) fn push(&mut self, severity: Severity, diagnostic: Diagnostic<ErcViolationKind>) {
        if severity != Severity::Ignore {
            self.violations.push(ErcViolation {
                severity,
                diagnostic,
            });
        }
    }

    /// Reports a finding on `net`, unless the net allows its rule.
    pub(super) fn net_finding(
        &mut self,
        net: &Net,
        finding: NetFinding,
        pins: &[ErcPin],
        places: &[Place],
        no_connect: Option<&NodeMark>,
    ) {
        let name = net.name.clone();
        // The severity given by the pin map, for pin conflicts.
        let mut map_severity = None;
        // A violation about one pin, traced to it.
        let at_pin = |pin: usize, kind: fn(String, ErcPin) -> ErcViolationKind| {
            Diagnostic::new(
                kind(net.name.clone(), pins[pin].clone()),
                places[pin].trace.clone(),
            )
            .with_connections(&pins[pin], places[pin].connections)
        };
        let (rule, diagnostic) = match finding {
            NetFinding::PinToPin {
                pin,
                other,
                severity,
            } => {
                map_severity = Some(severity);
                let kind = ErcViolationKind::PinToPin {
                    net: name,
                    pin: pins[pin].clone(),
                    other: pins[other].clone(),
                };
                let note = format!("{} is here", pins[other]);
                (
                    ErcRule::PinToPin,
                    Diagnostic::new(kind, places[pin].trace.clone())
                        .with_connections(&pins[pin], places[pin].connections)
                        .with_note(note, places[other].trace.clone())
                        .with_connections(&pins[other], places[other].connections),
                )
            }
            NetFinding::PinNotConnected { pin } => (
                ErcRule::PinNotConnected,
                at_pin(pin, |net, pin| ErcViolationKind::PinNotConnected {
                    net,
                    pin,
                }),
            ),
            NetFinding::PinNotDriven { pin } => (
                ErcRule::PinNotDriven,
                at_pin(pin, |net, pin| ErcViolationKind::PinNotDriven { net, pin }),
            ),
            NetFinding::PowerPinNotDriven { pin } => (
                ErcRule::PowerPinNotDriven,
                at_pin(pin, |net, pin| ErcViolationKind::PowerPinNotDriven {
                    net,
                    pin,
                }),
            ),
            NetFinding::LabelSinglePin { pin } => {
                let kind = ErcViolationKind::LabelSinglePin {
                    net: name,
                    pin: pins[pin].clone(),
                };
                let note = format!("{} is here", pins[pin]);
                (
                    ErcRule::LabelSinglePin,
                    Diagnostic::new(kind, net.trace.clone())
                        .with_note(note, places[pin].trace.clone())
                        .with_connections(&pins[pin], places[pin].connections),
                )
            }
            NetFinding::NoConnectConnected { pins: connected } => {
                let kind = ErcViolationKind::NoConnectConnected {
                    net: name,
                    pins: connected.iter().map(|&pin| pins[pin].clone()).collect(),
                };
                let trace = no_connect
                    .map(|mark| mark.trace.clone())
                    .unwrap_or_default();
                let mut diagnostic = Diagnostic::new(kind, trace);
                for &pin in &connected {
                    diagnostic = diagnostic
                        .with_note(format!("{} is here", pins[pin]), places[pin].trace.clone())
                        .with_connections(&pins[pin], places[pin].connections);
                }
                (ErcRule::NoConnectConnected, diagnostic)
            }
            // Handled by the caller.
            NetFinding::Allowed { .. } => return,
        };
        if self.is_allowed(&net.marks, rule) {
            return;
        }
        let severity = self.settings.severity(rule);
        self.push(
            map_severity.map_or(severity, |s| s.min(severity)),
            diagnostic.with_ports(net),
        );
    }
}
