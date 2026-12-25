//! Measurements over statutes shared by the self-healing components.

use crate::checks::logic::{Decision, entails, tautology};
use crate::checks::walk::{for_each_node, statute_roots};
use crate::quantum_verification::grover::applicability_condition;
use legalis_core::{Condition, Statute, StatuteException};

/// The number of condition nodes of a statute (preconditions and exception
/// conditions, every node of every tree).
pub(super) fn condition_nodes(statute: &Statute) -> usize {
    let mut count = 0usize;
    for_each_node(statute_roots(statute), |_| count += 1);
    count
}

/// The condition under which a statute applies, apart from its period of
/// validity (`None`: always).
pub(super) fn applicability(statute: &Statute) -> Option<Condition> {
    applicability_condition(statute)
}

/// Whether `premise` entails `hypothesis`, where `None` stands for "always".
pub(super) fn entails_opt(premise: Option<&Condition>, hypothesis: Option<&Condition>) -> Decision {
    match (premise, hypothesis) {
        (_, None) => Decision::Yes { evidence: None },
        (None, Some(h)) => tautology(h),
        (Some(p), Some(h)) => entails(p, h),
    }
}

/// The period of validity of a statute as a condition on the current date
/// (`None` when it is valid without limit).
pub(super) fn validity_condition(statute: &Statute) -> Option<Condition> {
    let v = &statute.temporal_validity;
    if v.effective_date.is_none() && v.expiry_date.is_none() {
        None
    } else {
        Some(Condition::DateRange {
            start: v.effective_date,
            end: v.expiry_date,
        })
    }
}

/// The condition "`other` is in force and applies" (`None` when it holds
/// everywhere and always).
pub(super) fn in_force_and_applies(other: &Statute) -> Option<Condition> {
    let parts: Vec<Condition> = validity_condition(other)
        .into_iter()
        .chain(applicability(other))
        .collect();
    parts
        .into_iter()
        .reduce(|a, b| Condition::And(Box::new(a), Box::new(b)))
}

/// An exception that takes `other`'s domain out of `statute`: `statute` no
/// longer applies where `other` is in force and applies. `None` when
/// `other` applies everywhere (the exception would kill `statute`).
pub(super) fn carve_out(other: &Statute) -> Option<StatuteException> {
    in_force_and_applies(other).map(|condition| {
        StatuteException::new(
            format!("carve-out:{}", other.id),
            format!(
                "does not apply where statute {} is in force and applies",
                other.id
            ),
            condition,
        )
    })
}

/// `statute` with `exception` added.
pub(super) fn with_exception(statute: &Statute, exception: StatuteException) -> Statute {
    let mut clone = statute.clone();
    clone.exceptions.push(exception);
    clone
}

/// The percentage of `statutes` that refer to one of the statutes named in
/// `touched` through a `statute:<id>` condition or `derives_from` (rounded
/// to the nearest percent; 0 for an empty slice).
pub(super) fn dependents_percent(statutes: &[Statute], touched: &[&str]) -> u8 {
    if statutes.is_empty() || touched.is_empty() {
        return 0;
    }
    let dependents = statutes
        .iter()
        .filter(|s| {
            crate::checks::graph::statute_references(s)
                .iter()
                .any(|r| touched.contains(&r.as_str()))
                || s.derives_from.iter().any(|d| touched.contains(&d.as_str()))
        })
        .count();
    let percent = (dependents as f64 * 100.0 / statutes.len() as f64).round();
    // 0.0..=100.0 by construction.
    percent as u8
}
