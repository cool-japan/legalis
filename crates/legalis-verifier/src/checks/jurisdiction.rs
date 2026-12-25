//! A statute against the principles of one jurisdiction
//! ([`PrincipleRegistry`]).
//!
//! Every principle of the jurisdiction's rule set is decided by a predicate
//! the application registered for its id ([`PrinciplePredicate`]) or, when
//! there is none, by the built-in rules of [`super::principles`] for each of
//! its checks. Composite principles combine the verdicts of their
//! components. Nothing that was not decided is passed:
//!
//! * a jurisdiction without a registered rule set is not checked;
//! * a principle whose rules cannot decide it (a `Custom` check without a
//!   registered predicate, a check that needs legal judgement) is not
//!   checked;
//! * a composite that names a principle the rule set does not define, or
//!   whose verdict depends on an undecided component, is not checked; a
//!   composite with no components is not checked either (it states no
//!   requirement that could be met).

use super::outcome::{CheckKind, Unchecked, VerificationReport};
use super::principles::{PrincipleFinding, PrinciplePredicate, assess_principle};
use crate::{
    CombinationMode, PrincipleDefinition, PrincipleRegistry, VerificationError, VerificationResult,
};
use legalis_core::Statute;
use std::collections::HashMap;

/// The verdict on one principle: `Ok(true)` complies, `Ok(false)` violates
/// (with the reasons), `Err` not decided (with the reasons).
fn principle_verdict(
    statute: &Statute,
    principle: &PrincipleDefinition,
    predicates: &HashMap<String, PrinciplePredicate>,
) -> Result<(bool, Vec<String>), Vec<String>> {
    if let Some(predicate) = predicates.get(&principle.id) {
        return match predicate(statute) {
            PrincipleFinding::Complies => Ok((true, Vec::new())),
            PrincipleFinding::Violates { reasons } => Ok((false, reasons)),
            PrincipleFinding::NotChecked { reason } => Err(vec![reason]),
        };
    }
    if principle.checks.is_empty() {
        return Err(vec![format!(
            "principle {:?} has no checks and no registered predicate",
            principle.id
        )]);
    }
    let mut violations = Vec::new();
    let mut open = Vec::new();
    for check in &principle.checks {
        match assess_principle(statute, check) {
            PrincipleFinding::Complies => {}
            PrincipleFinding::Violates { reasons } => violations.extend(reasons),
            PrincipleFinding::NotChecked { reason } => open.push(reason),
        }
    }
    if !violations.is_empty() {
        // One violated check settles the principle, whatever the others say.
        Ok((false, violations))
    } else if open.is_empty() {
        Ok((true, Vec::new()))
    } else {
        Err(open)
    }
}

/// Checks `statute` against the rule set registered for `jurisdiction`
/// (see the [module documentation](self)). `predicates` decide the
/// principles with the same id instead of the built-in rules.
#[must_use]
pub fn verify_for_jurisdiction(
    registry: &PrincipleRegistry,
    statute: &Statute,
    jurisdiction: &str,
    predicates: &HashMap<String, PrinciplePredicate>,
) -> VerificationReport {
    let mut report = VerificationReport::new();
    let ids = || vec![statute.id.clone()];
    let Some(rule_set) = registry.get_jurisdiction(jurisdiction) else {
        report.push_unchecked(Unchecked::not_checked(
            CheckKind::ConstitutionalCompliance,
            ids(),
            format!("no rule set is registered for the jurisdiction {jurisdiction:?}"),
        ));
        return report;
    };
    let conflict = |name: &str, reasons: Vec<String>| {
        let mut failed =
            VerificationResult::fail(vec![VerificationError::ConstitutionalConflict {
                statute_id: statute.id.clone(),
                principle: name.to_string(),
            }]);
        for reason in reasons {
            failed = failed.with_warning(format!(
                "Statute {:?} and principle {:?}: {reason}",
                statute.id, name
            ));
        }
        failed
    };
    for principle in rule_set.principles_by_priority() {
        match principle_verdict(statute, principle, predicates) {
            Ok((true, _)) => {}
            Ok((false, reasons)) => report.result.merge(conflict(&principle.name, reasons)),
            Err(reasons) => report.push_unchecked(Unchecked::not_checked(
                CheckKind::ConstitutionalCompliance,
                ids(),
                format!("principle {:?}: {}", principle.name, reasons.join("; ")),
            )),
        }
    }
    for composite in &rule_set.composites {
        let mut passed = 0usize;
        let mut failed = 0usize;
        let mut open = Vec::new();
        let total = composite.components.len();
        for component in &composite.components {
            match rule_set.principles.iter().find(|p| &p.id == component) {
                None => open.push(format!(
                    "component {component:?} is not a principle of the jurisdiction {jurisdiction:?}"
                )),
                Some(principle) => match principle_verdict(statute, principle, predicates) {
                    Ok((true, _)) => passed += 1,
                    Ok((false, _)) => failed += 1,
                    Err(reasons) => open.extend(reasons),
                },
            }
        }
        let unknown = total - passed - failed;
        let verdict = if total == 0 {
            open.push("the composite has no components".to_string());
            None
        } else {
            match composite.combination_mode {
                CombinationMode::All if failed > 0 => Some(false),
                CombinationMode::All if unknown == 0 => Some(true),
                CombinationMode::Any if passed > 0 => Some(true),
                CombinationMode::Any if unknown == 0 => Some(false),
                CombinationMode::Majority if passed * 2 > total => Some(true),
                CombinationMode::Majority if (passed + unknown) * 2 <= total => Some(false),
                _ => None,
            }
        };
        match verdict {
            Some(true) => {}
            Some(false) => report.result.merge(conflict(&composite.name, Vec::new())),
            None => report.push_unchecked(Unchecked::not_checked(
                CheckKind::ConstitutionalCompliance,
                ids(),
                format!(
                    "composite principle {:?} is not decided: {}",
                    composite.name,
                    open.join("; ")
                ),
            )),
        }
    }
    report
}
