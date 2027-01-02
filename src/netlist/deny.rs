//! Failing on the warnings of a [`Netlist`].

use std::{fmt, panic::Location, sync::Arc};

use super::Netlist;
use crate::{
    erc::{ErcSettings, Severity},
    error::{CircuitWarning, CircuitWarningKind, DeniedWarnings},
    trace::Loc,
};

/// A function given to [`DenyOptions::accept`].
#[derive(Clone)]
struct Accept {
    accepts: Arc<dyn Fn(&CircuitWarningKind) -> bool + Send + Sync>,
    loc: Loc,
}

/// Which warnings [`Netlist::deny_warnings`] lets pass. The default: those that the circuit allows with
/// [`CircuitBuilder::erc_allow`](crate::circuit::CircuitBuilder::erc_allow).
///
/// ```
/// use cuprite_wire::{error::CircuitWarningKind, netlist::DenyOptions};
///
/// // The circuit has a net class for a connector that this variant leaves out.
/// let options = DenyOptions::default().accept(|kind| {
///     matches!(kind, CircuitWarningKind::NetClassWithoutPins { classes } if classes == &["HV"])
/// });
/// ```
#[derive(Clone)]
pub struct DenyOptions {
    erc_settings: ErcSettings,
    erc_allowances: bool,
    accept: Vec<Accept>,
    unused_accepts: bool,
}

impl Default for DenyOptions {
    fn default() -> Self {
        DenyOptions {
            erc_settings: ErcSettings::default(),
            erc_allowances: true,
            accept: Vec::new(),
            unused_accepts: false,
        }
    }
}

impl DenyOptions {
    /// Lets the warnings pass whose ERC rule ([`ErcRule::MultipleNetNames`], [`ErcRule::LabelOnlyNet`]) is
    /// [`Severity::Ignore`] in `settings`, those given to [`Netlist::erc`]. The other severities make no
    /// difference.
    ///
    /// [`ErcRule::MultipleNetNames`]: crate::erc::ErcRule::MultipleNetNames
    /// [`ErcRule::LabelOnlyNet`]: crate::erc::ErcRule::LabelOnlyNet
    pub fn with_erc_settings(mut self, settings: ErcSettings) -> Self {
        self.erc_settings = settings;
        self
    }

    /// Whether the warnings pass that the circuit allows with
    /// [`CircuitBuilder::erc_allow`](crate::circuit::CircuitBuilder::erc_allow) (the default). `false`
    /// denies them too, e.g. to review them.
    pub fn with_erc_allowances(mut self, respected: bool) -> Self {
        self.erc_allowances = respected;
        self
    }

    /// Lets the warnings pass for which `accept` returns `true`, in addition to those of earlier calls.
    /// It is for the warnings that are not about an ERC rule; prefer
    /// [`CircuitBuilder::erc_allow`](crate::circuit::CircuitBuilder::erc_allow) for the others, which ERC
    /// follows too. Compare the fields of the kind, so that a new warning of the same kind is not accepted.
    ///
    /// A function that accepts no warning is an error of [`Netlist::deny_warnings`]: it is wrong or not
    /// needed any more. See [`with_unused_accepts`](Self::with_unused_accepts) for options shared by several
    /// circuits.
    #[track_caller]
    pub fn accept(
        mut self,
        accept: impl Fn(&CircuitWarningKind) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.accept.push(Accept {
            accepts: Arc::new(accept),
            loc: Location::caller(),
        });
        self
    }

    /// Whether a function given to [`accept`](Self::accept) may accept no warning; by default it may not.
    /// `true` is for options shared by several circuits, of which only some have the warning.
    pub fn with_unused_accepts(mut self, allowed: bool) -> Self {
        self.unused_accepts = allowed;
        self
    }

    fn passes(&self, netlist: &Netlist, warning: &CircuitWarning) -> bool {
        let passes_erc = netlist.erc_rule_of(warning).is_some_and(|(rule, marks)| {
            self.erc_settings.severity(rule) == Severity::Ignore
                || (self.erc_allowances && marks.iter().any(|mark| mark.allows(rule)))
        });
        passes_erc
            || self
                .accept
                .iter()
                .any(|accept| (accept.accepts)(&warning.kind))
    }

    /// Where the functions that accept none of `warnings` were given, unless they are allowed. One for a
    /// warning that passes for another reason too is used.
    fn denied_accepts(&self, warnings: &[CircuitWarning]) -> Vec<Loc> {
        if self.unused_accepts {
            return Vec::new();
        }
        (self.accept.iter())
            .filter(|accept| !warnings.iter().any(|w| (accept.accepts)(&w.kind)))
            .map(|accept| accept.loc)
            .collect()
    }
}

impl fmt::Debug for DenyOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DenyOptions")
            .field("erc_settings", &self.erc_settings)
            .field("erc_allowances", &self.erc_allowances)
            .field(
                "accept",
                &self.accept.iter().map(|a| a.loc).collect::<Vec<_>>(),
            )
            .field("unused_accepts", &self.unused_accepts)
            .finish()
    }
}

impl Netlist {
    /// The netlist itself if it has no [`warnings`](Netlist::warnings) but those that `options` lets pass:
    /// `circuit.to_netlist()?.deny_warnings(&DenyOptions::default())?`.
    ///
    /// The warnings that pass stay in [`Netlist::warnings`], which may thus not be empty afterwards.
    ///
    /// # Errors
    /// The warnings that do not pass and the unused [`accept`](DenyOptions::accept)s, if there is any.
    pub fn deny_warnings(
        self,
        options: &DenyOptions,
    ) -> Result<Self, DeniedWarnings<CircuitWarning>> {
        let warnings: Vec<_> = (self.warnings.iter())
            .filter(|warning| !options.passes(&self, warning))
            .cloned()
            .collect();
        let unused_accepts = options.denied_accepts(&self.warnings);
        if warnings.is_empty() && unused_accepts.is_empty() {
            Ok(self)
        } else {
            Err(DeniedWarnings {
                warnings,
                unused_accepts,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{circuit::CircuitBuilder, erc::ErcRule, naming::NetLabel, test_parts::Resistor};

    /// A circuit with a warning of each ERC rule and one of no rule.
    fn netlist(allowed: &[ErcRule]) -> Netlist {
        let mut c = CircuitBuilder::<()>::new();
        let r = c.instantiate_part(Resistor("1k"));
        c.label(r["1"], NetLabel::global("A"));
        c.label(r["1"], NetLabel::global("B"));
        let unused = c.add_node();
        c.label(unused, NetLabel::global("UNUSED"));
        let classed = c.add_node();
        c.net_class(classed, "HV");
        for &rule in allowed {
            let node = match rule {
                ErcRule::MultipleNetNames => r["1"],
                _ => unused,
            };
            c.erc_allow(node, rule);
        }
        c.build(&()).to_netlist().unwrap()
    }

    /// Which kinds of warnings `options` denies.
    fn denied(netlist: &Netlist, options: &DenyOptions) -> Vec<&'static str> {
        let Err(error) = netlist.clone().deny_warnings(options) else {
            return Vec::new();
        };
        let mut kinds: Vec<_> = (error.warnings.iter())
            .map(|warning| match warning.kind {
                CircuitWarningKind::MultipleNetNames { .. } => "names",
                CircuitWarningKind::LabelOnlyNet { .. } => "label",
                CircuitWarningKind::NetClassWithoutPins { .. } => "class",
                _ => panic!("{warning}"),
            })
            .collect();
        kinds.sort_unstable();
        kinds
    }

    const BOTH: [ErcRule; 2] = [ErcRule::MultipleNetNames, ErcRule::LabelOnlyNet];

    fn accept_class() -> DenyOptions {
        DenyOptions::default()
            .accept(|kind| matches!(kind, CircuitWarningKind::NetClassWithoutPins { .. }))
    }

    #[test]
    fn test_erc_allowances_pass() {
        let options = DenyOptions::default();
        assert_eq!(denied(&netlist(&[]), &options), ["class", "label", "names"]);
        assert_eq!(denied(&netlist(&BOTH[..1]), &options), ["class", "label"]);
        assert_eq!(denied(&netlist(&BOTH[1..]), &options), ["class", "names"]);
        // An allowance of another rule on the net does not count.
        let other = netlist(&[ErcRule::NoConnectDangling]);
        assert_eq!(denied(&other, &options), ["class", "label", "names"]);

        let allowed = netlist(&BOTH);
        assert_eq!(denied(&allowed, &options), ["class"]);
        let strict = options.with_erc_allowances(false);
        assert_eq!(denied(&allowed, &strict), ["class", "label", "names"]);
    }

    #[test]
    fn test_ignored_rules_pass() {
        for (severity, expected) in [
            (Severity::Ignore, &["class", "names"][..]),
            (Severity::Warning, &["class", "label", "names"]),
        ] {
            let settings = ErcSettings::default().with_severity(ErcRule::LabelOnlyNet, severity);
            let options = DenyOptions::default().with_erc_settings(settings);
            assert_eq!(denied(&netlist(&[]), &options), expected);
        }
    }

    #[test]
    fn test_accepted_warnings_pass() {
        assert_eq!(denied(&netlist(&[]), &accept_class()), ["label", "names"]);
        // A second call adds to the first.
        let options =
            accept_class().accept(|kind| matches!(kind, CircuitWarningKind::LabelOnlyNet { .. }));
        assert_eq!(denied(&netlist(&[]), &options), ["names"]);
    }

    #[test]
    fn test_unused_accepts() {
        let never = |_: &CircuitWarningKind| false;
        let (options, line) = (accept_class().accept(never), line!());
        let allowed = netlist(&BOTH);
        let error = allowed.clone().deny_warnings(&options).unwrap_err();
        assert_eq!(error.warnings, []);
        let lines: Vec<_> = error.unused_accepts.iter().map(|loc| loc.line()).collect();
        assert_eq!(lines, [line]);
        let message = error.to_string();
        assert!(
            message.starts_with("this `accept` accepted no"),
            "{message}"
        );
        assert!(message.ends_with(&error.unused_accepts[0].to_string()));

        // With a denied warning, both are told.
        let error = netlist(&BOTH[..1]).deny_warnings(&options).unwrap_err();
        assert_eq!((error.warnings.len(), error.unused_accepts.len()), (1, 1));
        let message = error.to_string();
        assert!(message.starts_with("there are warnings"), "{message}");
        assert!(message.contains("\nthis `accept` accepted no"), "{message}");

        let shared = options.with_unused_accepts(true);
        assert_eq!(denied(&allowed, &shared), [""; 0]);

        // One for a warning that `erc_allow` lets pass is used.
        let twice =
            accept_class().accept(|kind| matches!(kind, CircuitWarningKind::LabelOnlyNet { .. }));
        assert!(allowed.deny_warnings(&twice).is_ok());
    }

    #[test]
    fn test_passed_warnings_are_kept() {
        let netlist = netlist(&BOTH).deny_warnings(&accept_class()).unwrap();
        assert_eq!(netlist.warnings.len(), 3);
        // ERC still finds the allowances, and that they are used.
        let report = netlist.erc(&ErcSettings::default());
        report.assert_allowances_used();
    }
}
