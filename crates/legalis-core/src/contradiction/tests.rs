use super::*;
use crate::applicability::assess;
use crate::{AttributeBasedContext, ComparisonOp, StatuteConflictAnalyzer, StatuteException};
use chrono::NaiveDate;
use std::collections::HashMap;

fn statute(id: &str, ty: EffectType, what: &str) -> Statute {
    Statute::new(id, id, Effect::new(ty, what))
}

/// The age named by a witness description (`Age = U32(Some(n))`).
fn witness_age(description: &str) -> Option<u32> {
    let re = regex::Regex::new(r"Age = U32\(Some\((\d+)\)\)").ok()?;
    re.captures(description)?.get(1)?.as_str().parse().ok()
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
}

#[test]
fn overlapping_but_different_preconditions_are_detected_with_a_witness() {
    // 0.1.6 compared precondition vectors for equality and missed this.
    let grant = statute("grant", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let revoke = statute("revoke", EffectType::Revoke, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    let report = analyze_contradictions(&[grant.clone(), revoke.clone()]);
    assert!(report.undecided.is_empty());
    assert_eq!(report.contradictions.len(), 1);
    let c = &report.contradictions[0];
    assert_eq!(c.contradiction_type, ContradictionType::ConflictingEffects);
    assert_eq!(c.severity, ErrorSeverity::Critical);
    // The witness really makes both statutes apply.
    let age = witness_age(&c.description);
    assert!(age.is_some(), "{}", c.description);
    let ctx = AttributeBasedContext::new(HashMap::from([(
        "age".to_string(),
        age.unwrap_or_default().to_string(),
    )]));
    assert!(assess(&grant, &ctx).applies());
    assert!(assess(&revoke, &ctx).applies());
    // The analyzer's entry point agrees.
    assert_eq!(
        StatuteConflictAnalyzer::detect_contradictions(&[grant, revoke]).len(),
        1
    );
}

#[test]
fn disjoint_preconditions_do_not_contradict() {
    let adults = statute("a", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    let minors = statute("m", EffectType::Revoke, "Voting")
        .with_precondition(Condition::age(ComparisonOp::LessThan, 18));
    assert_eq!(
        analyze_contradictions(&[adults, minors]),
        ContradictionReport::default()
    );
}

#[test]
fn disjoint_periods_of_validity_do_not_contradict() {
    // 0.1.6 flagged every pair with empty preconditions.
    let old = statute("old", EffectType::Grant, "Licence").with_temporal_validity(
        TemporalValidity::new()
            .with_effective_date(date(2000, 1, 1))
            .with_expiry_date(date(2009, 12, 31)),
    );
    let new = statute("new", EffectType::Revoke, "Licence")
        .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2010, 1, 1)));
    assert!(StatuteConflictAnalyzer::detect_contradictions(&[old.clone(), new.clone()]).is_empty());
    // Touching periods (the expiry day is the effective day) overlap.
    let touching = statute("t", EffectType::Revoke, "Licence")
        .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2009, 12, 31)));
    assert_eq!(
        analyze_contradictions(&[old, touching])
            .contradictions
            .len(),
        1
    );
}

#[test]
fn an_exception_that_covers_the_overlap_removes_the_contradiction() {
    let grant = statute("g", EffectType::Grant, "Benefit")
        .with_precondition(Condition::income(ComparisonOp::LessThan, 30_000));
    let revoke = statute("r", EffectType::Revoke, "Benefit")
        .with_precondition(Condition::has_attribute("convicted"))
        .with_exception(StatuteException::new(
            "low-income",
            "not for low incomes",
            Condition::income(ComparisonOp::LessThan, 30_000),
        ));
    assert!(
        analyze_contradictions(&[grant, revoke])
            .contradictions
            .is_empty()
    );
}

#[test]
fn only_conflicting_effect_types_on_the_same_subject_are_compared() {
    let a = statute("a", EffectType::Grant, "Voting");
    let other_subject = statute("b", EffectType::Revoke, "Driving");
    let not_conflicting = statute("c", EffectType::MonetaryTransfer, "Voting");
    let duty = statute("d", EffectType::Obligation, "Report");
    let ban = statute("e", EffectType::Prohibition, "Report");
    let report = analyze_contradictions(&[a, other_subject, not_conflicting, duty, ban]);
    assert_eq!(report.contradictions.len(), 1);
    let c = &report.contradictions[0];
    assert_eq!(
        (c.statute_a_id.as_str(), c.statute_b_id.as_str()),
        ("d", "e")
    );
    // Identical (empty) preconditions.
    assert_eq!(
        c.contradiction_type,
        ContradictionType::IdenticalConditionsConflictingEffects
    );
}

#[test]
fn undecidable_pairs_are_reported_not_assumed() {
    let grant = statute("g", EffectType::Grant, "Code")
        .with_precondition(Condition::matches_pattern("code", "^A"));
    let revoke = statute("r", EffectType::Revoke, "Code");
    let report = analyze_contradictions(&[grant.clone(), revoke.clone()]);
    assert!(report.contradictions.is_empty());
    assert_eq!(report.undecided.len(), 1);
    let flagged = StatuteConflictAnalyzer::detect_contradictions(&[grant, revoke]);
    assert_eq!(flagged.len(), 1);
    assert_eq!(flagged[0].severity, ErrorSeverity::Warning);
}
