//! Failing on the warnings of a [`Netlist`].

use std::{fmt, sync::Arc};

use super::Netlist;
use crate::{
    erc::{ErcSettings, Severity},
    error::{CircuitWarning, CircuitWarningKind, DeniedWarnings},
};

type Accept = Arc<dyn Fn(&CircuitWarningKind) -> bool + Send + Sync>;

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
}

impl Default for DenyOptions {
    fn default() -> Self {
        DenyOptions {
            erc_settings: ErcSettings::default(),
            erc_allowances: true,
            accept: Vec::new(),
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
    pub fn accept(
        mut self,
        accept: impl Fn(&CircuitWarningKind) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.accept.push(Arc::new(accept));
        self
    }

    fn passes(&self, netlist: &Netlist, warning: &CircuitWarning) -> bool {
        let passes_erc = netlist.erc_rule_of(warning).is_some_and(|(rule, marks)| {
            self.erc_settings.severity(rule) == Severity::Ignore
                || (self.erc_allowances && marks.iter().any(|mark| mark.allows(rule)))
        });
        passes_erc || self.accept.iter().any(|accept| accept(&warning.kind))
    }
}

impl fmt::Debug for DenyOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DenyOptions")
            .field("erc_settings", &self.erc_settings)
            .field("erc_allowances", &self.erc_allowances)
            .field("accept", &self.accept.len())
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
    /// The warnings that do not pass, if there is any.
    pub fn deny_warnings(
        self,
        options: &DenyOptions,
    ) -> Result<Self, DeniedWarnings<CircuitWarning>> {
        let denied = (self.warnings.iter())
            .filter(|warning| !options.passes(&self, warning))
            .cloned()
            .collect();
        DeniedWarnings::check(denied, |denied: &Vec<_>| denied)?;
        Ok(self)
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
    fn test_passed_warnings_are_kept() {
        let netlist = netlist(&BOTH).deny_warnings(&accept_class()).unwrap();
        assert_eq!(netlist.warnings.len(), 3);
        // ERC still finds the allowances, and that they are used.
        let report = netlist.erc(&ErcSettings::default());
        report.assert_allowances_used();
    }
}
