//! The individual checks of [`StatuteVerifier`](crate::StatuteVerifier),
//! each returning a [`VerificationReport`].

use super::graph::{ReferenceCycle, find_reference_cycles};
use super::logic::{Decision, can_apply, entails, satisfiable, tautology};
use super::outcome::{CheckKind, Unchecked, VerificationReport};
use super::principles::{PrincipleFinding, PrinciplePredicate, assess_principle};
use super::walk::for_each_node;
use crate::{ConstitutionalPrinciple, VerificationError, VerificationResult};
use legalis_core::contradiction::analyze_contradictions;
use legalis_core::{Condition, MAX_CONDITION_DEPTH, Statute};
use std::collections::HashMap;

fn too_deep_reason() -> String {
    format!("a condition is nested deeper than {MAX_CONDITION_DEPTH} levels")
}

fn statute_too_deep(statute: &Statute) -> bool {
    super::walk::statute_roots(statute)
        .iter()
        .any(|c| c.exceeds_nesting(MAX_CONDITION_DEPTH))
}

/// Cycles of references (see [`crate::checks::graph`]).
#[must_use]
pub fn circular_references(statutes: &[Statute]) -> VerificationReport {
    let errors: Vec<VerificationError> = find_reference_cycles(statutes)
        .iter()
        .map(cycle_error)
        .collect();
    if errors.is_empty() {
        VerificationReport::new()
    } else {
        VerificationReport::from_result(VerificationResult::fail(errors))
    }
}

fn cycle_error(cycle: &ReferenceCycle) -> VerificationError {
    VerificationError::CircularReference {
        message: format!("Circular reference detected: {}", cycle.describe()),
    }
}

/// The report of one reference cycle.
pub(crate) fn cycle_report(cycle: &ReferenceCycle) -> VerificationReport {
    VerificationReport::from_result(VerificationResult::fail(vec![cycle_error(cycle)]))
}

/// Whether one statute can ever apply.
#[must_use]
pub fn dead_statute(statute: &Statute) -> VerificationReport {
    let mut report = VerificationReport::new();
    if statute_too_deep(statute) {
        report.push_unchecked(Unchecked::undecided(
            CheckKind::DeadStatutes,
            vec![statute.id.clone()],
            too_deep_reason(),
        ));
        return report;
    }
    match can_apply(statute) {
        Decision::No { .. } => {
            report.result.merge(VerificationResult::fail(vec![
                VerificationError::DeadStatute {
                    statute_id: statute.id.clone(),
                },
            ]));
        }
        Decision::Undecided { reason } => report.push_unchecked(Unchecked::undecided(
            CheckKind::DeadStatutes,
            vec![statute.id.clone()],
            reason,
        )),
        _ => {}
    }
    report
}

/// The constitutional principles for one statute.
#[must_use]
pub fn constitutional(
    statute: &Statute,
    principles: &[ConstitutionalPrinciple],
    predicates: &HashMap<String, PrinciplePredicate>,
) -> VerificationReport {
    let mut report = VerificationReport::new();
    for principle in principles {
        let finding = match predicates.get(&principle.id) {
            Some(predicate) => predicate(statute),
            None => assess_principle(statute, &principle.check),
        };
        match finding {
            PrincipleFinding::Violates { reasons } => {
                let mut failed =
                    VerificationResult::fail(vec![VerificationError::ConstitutionalConflict {
                        statute_id: statute.id.clone(),
                        principle: principle.name.clone(),
                    }]);
                for reason in reasons {
                    failed = failed.with_warning(format!(
                        "Statute {:?} and principle {:?}: {reason}",
                        statute.id, principle.name
                    ));
                }
                report.result.merge(failed);
            }
            PrincipleFinding::NotChecked { reason } => {
                report.push_unchecked(Unchecked::not_checked(
                    CheckKind::ConstitutionalCompliance,
                    vec![statute.id.clone()],
                    format!("principle {:?}: {reason}", principle.name),
                ));
            }
            _ => {}
        }
    }
    if statute.discretion_logic.is_some() {
        report.result = std::mem::replace(&mut report.result, VerificationResult::pass())
            .with_warning(format!(
                "Statute '{}' contains discretionary elements that require human review",
                statute.id
            ));
    }
    report
}

/// Pairs of statutes with conflicting effects that can apply together
/// ([`legalis_core::contradiction`]): an unconditional statute is compared
/// like any other, and Grant / Revoke (Obligation / Prohibition) conflict
/// only for the same effect description.
#[must_use]
pub fn contradictions(statutes: &[Statute]) -> VerificationReport {
    let analysis = analyze_contradictions(statutes);
    let mut report = VerificationReport::new();
    let errors: Vec<VerificationError> = analysis
        .contradictions
        .into_iter()
        .map(|c| VerificationError::LogicalContradiction {
            message: c.description,
        })
        .collect();
    if !errors.is_empty() {
        report.result.merge(VerificationResult::fail(errors));
    }
    for pair in analysis.undecided {
        report.push_unchecked(Unchecked::undecided(
            CheckKind::Contradictions,
            vec![pair.statute_a_id, pair.statute_b_id],
            pair.reason,
        ));
    }
    report
}

/// Preconditions implied by another precondition of the same statute.
#[must_use]
pub fn redundant_conditions(statute: &Statute) -> VerificationReport {
    let mut report = VerificationReport::new();
    let pre = &statute.preconditions;
    if pre.len() < 2 {
        return report;
    }
    if statute_too_deep(statute) {
        report.push_unchecked(Unchecked::undecided(
            CheckKind::RedundantConditions,
            vec![statute.id.clone()],
            too_deep_reason(),
        ));
        return report;
    }
    let mut reported = vec![false; pre.len()];
    let mut undecided = None;
    for j in 0..pre.len() {
        for i in 0..pre.len() {
            if i == j || reported[j] || reported[i] {
                continue;
            }
            match entails(&pre[i], &pre[j]) {
                Decision::Yes { .. } => {
                    reported[j] = true;
                    report.result.suggestions.push(format!(
                        "In statute '{}': precondition {} ({:?}) is redundant (implied by precondition {} ({:?}))",
                        statute.id,
                        j + 1,
                        pre[j],
                        i + 1,
                        pre[i]
                    ));
                }
                Decision::Undecided { reason } => {
                    undecided.get_or_insert(reason);
                }
                _ => {}
            }
        }
    }
    if let Some(reason) = undecided {
        report.push_unchecked(Unchecked::undecided(
            CheckKind::RedundantConditions,
            vec![statute.id.clone()],
            reason,
        ));
    }
    report
}

/// The first unreachable branch of one condition, if any.
fn unreachable_in(condition: &Condition) -> Result<Option<String>, String> {
    match satisfiable(condition) {
        Decision::No { .. } => {
            return Ok(Some(format!(
                "Unreachable branch: condition {condition:?} can never be satisfied"
            )));
        }
        Decision::Undecided { reason } => return Err(reason),
        _ => {}
    }
    let mut found = None;
    let mut open = None;
    for_each_node([condition], |node| {
        if found.is_some() {
            return;
        }
        match node {
            Condition::Or(left, right) => {
                for (side, branch) in [("Left", left), ("Right", right)] {
                    match satisfiable(branch) {
                        Decision::No { .. } => {
                            found = Some(format!(
                                "{side} branch of OR is always false, making it redundant"
                            ));
                            return;
                        }
                        Decision::Undecided { reason } => {
                            open.get_or_insert(reason);
                        }
                        _ => {}
                    }
                }
            }
            Condition::Not(inner) => match tautology(inner) {
                Decision::Yes { .. } => {
                    found = Some("NOT of a tautology is always false".to_string());
                }
                Decision::Undecided { reason } => {
                    open.get_or_insert(reason);
                }
                _ => {}
            },
            _ => {}
        }
    });
    match (found, open) {
        (Some(message), _) => Ok(Some(message)),
        (None, Some(reason)) => Err(reason),
        (None, None) => Ok(None),
    }
}

/// Branches of the preconditions that can never be taken.
#[must_use]
pub fn unreachable_branches(statute: &Statute) -> VerificationReport {
    let mut report = VerificationReport::new();
    for (idx, condition) in statute.preconditions.iter().enumerate() {
        if condition.exceeds_nesting(MAX_CONDITION_DEPTH) {
            report.push_unchecked(Unchecked::undecided(
                CheckKind::UnreachableBranches,
                vec![statute.id.clone()],
                format!("precondition {}: {}", idx + 1, too_deep_reason()),
            ));
            continue;
        }
        match unreachable_in(condition) {
            Ok(Some(message)) => report.result.warnings.push(format!(
                "In statute '{}', precondition {}: {}",
                statute.id,
                idx + 1,
                message
            )),
            Ok(None) => {}
            Err(reason) => report.push_unchecked(Unchecked::undecided(
                CheckKind::UnreachableBranches,
                vec![statute.id.clone()],
                format!("precondition {}: {reason}", idx + 1),
            )),
        }
    }
    report
}
