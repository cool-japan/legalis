//! Tests of conflict resolution, preemption and harmonisation.

use super::*;
use crate::{ComparisonOp, Condition, Effect, EffectType, TemporalValidity};
use chrono::NaiveDate;

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid test date")
}

fn grant(id: &str, subject: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, subject))
}

fn revoke(id: &str, subject: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Revoke, subject))
}

fn age_at_least(n: u32) -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, n)
}

#[test]
fn default_ranks_put_international_above_state() {
    // 0.1.6: International = 10 = Local, below State = 20.
    assert!(
        JurisdictionLevel::International.precedence() > JurisdictionLevel::Federal.precedence()
    );
    assert!(JurisdictionLevel::Federal.precedence() > JurisdictionLevel::State.precedence());
    assert!(JurisdictionLevel::State.precedence() > JurisdictionLevel::Local.precedence());
    assert!(JurisdictionLevel::International.supersedes(&JurisdictionLevel::State));

    let mut resolver = JurisdictionConflictResolver::new();
    resolver.add_statute_with_level(grant("treaty", "Right"), JurisdictionLevel::International);
    resolver.add_statute_with_level(revoke("state", "Right"), JurisdictionLevel::State);
    let resolution = resolver.try_resolve_conflict(&["state", "treaty"]).unwrap();
    assert_eq!(resolution.winner, "treaty");
    assert_eq!(resolution.rule, ConflictRule::LexSuperior);
    assert_eq!(resolution.alternatives, vec!["state".to_string()]);
}

#[test]
fn precedence_table_is_configurable() {
    let table = PrecedenceTable::treaty_equals_federal();
    let mut resolver = JurisdictionConflictResolver::new().with_precedence_table(table);
    resolver.add_statute_with_level(
        grant("treaty", "Right")
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(1990, 1, 1))),
        JurisdictionLevel::International,
    );
    resolver.add_statute_with_level(
        revoke("fed", "Right")
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2005, 1, 1))),
        JurisdictionLevel::Federal,
    );
    // Same rank: neither supersedes; the later one prevails.
    let resolution = resolver.try_resolve_conflict(&["treaty", "fed"]).unwrap();
    assert_eq!(resolution.winner, "fed");
    assert_eq!(resolution.rule, ConflictRule::LexPosterior);
    let custom = PrecedenceTable::new(1, 2, 3, 4);
    assert_eq!(custom.rank(JurisdictionLevel::Local), 4);
    assert_eq!(
        custom
            .with_rank(JurisdictionLevel::Local, 9)
            .rank(JurisdictionLevel::Local),
        9
    );
}

#[test]
fn lex_specialis_picks_the_narrower_statute() {
    let mut resolver = JurisdictionConflictResolver::new();
    // The general statute is the newer one with the higher version: only
    // specificity can make the narrow one win.
    resolver.add_statute_with_level(
        grant("general", "Benefit")
            .with_precondition(age_at_least(18))
            .with_version(9)
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2020, 1, 1))),
        JurisdictionLevel::State,
    );
    resolver.add_statute_with_level(
        revoke("specific", "Benefit")
            .with_precondition(age_at_least(21))
            .with_precondition(Condition::has_attribute("veteran"))
            .with_version(1)
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2000, 1, 1))),
        JurisdictionLevel::State,
    );
    let resolution = resolver
        .try_resolve_conflict(&["general", "specific"])
        .unwrap();
    assert_eq!(resolution.winner, "specific");
    assert_eq!(resolution.rule, ConflictRule::LexSpecialis);
    assert_eq!(resolution.alternatives, vec!["general".to_string()]);
}

#[test]
fn lex_posterior_uses_dates_not_versions() {
    let mut resolver = JurisdictionConflictResolver::new();
    resolver.add_statute_with_level(
        grant("old", "Benefit")
            .with_precondition(age_at_least(18))
            .with_version(7)
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(1999, 5, 1))),
        JurisdictionLevel::State,
    );
    resolver.add_statute_with_level(
        revoke("new", "Benefit")
            .with_precondition(age_at_least(18))
            .with_version(1)
            .with_temporal_validity(TemporalValidity::new().with_effective_date(date(2021, 3, 4))),
        JurisdictionLevel::State,
    );
    let resolution = resolver.try_resolve_conflict(&["old", "new"]).unwrap();
    assert_eq!(resolution.winner, "new");
    assert_eq!(resolution.rule, ConflictRule::LexPosterior);
    assert!(resolution.explanation.contains("2021-03-04"));
}

#[test]
fn unresolved_when_no_rule_decides() {
    let mut resolver = JurisdictionConflictResolver::new();
    resolver.add_statute_with_level(
        grant("a", "Benefit")
            .with_precondition(age_at_least(18))
            .with_version(2),
        JurisdictionLevel::State,
    );
    resolver.add_statute_with_level(
        revoke("b", "Benefit")
            .with_precondition(age_at_least(18))
            .with_version(5),
        JurisdictionLevel::State,
    );
    // 0.1.6 returned the higher version, or else the first statute labelled
    // "most significant relationship".
    #[allow(deprecated)]
    let resolution = resolver.resolve_conflict(&["a", "b"]);
    assert!(!resolution.is_resolved());
    assert!(resolution.explanation.starts_with("Unresolved: "));
    assert!(resolution.winner.is_empty());
    assert_eq!(
        resolution.alternatives,
        vec!["a".to_string(), "b".to_string()]
    );
    match resolver.try_resolve_conflict(&["a", "b"]) {
        Err(ConflictError::Unresolved { candidates, reason }) => {
            assert_eq!(candidates, vec!["a".to_string(), "b".to_string()]);
            assert!(reason.contains("no date of enactment"), "{reason}");
        }
        other => panic!("expected Unresolved, got {other:?}"),
    }
    // Equal dates do not decide either.
    let mut resolver = JurisdictionConflictResolver::new();
    for id in ["a", "b"] {
        resolver.add_statute_with_level(
            grant(id, "Benefit")
                .with_precondition(age_at_least(18))
                .with_temporal_validity(
                    TemporalValidity::new().with_effective_date(date(2000, 1, 1)),
                ),
            JurisdictionLevel::State,
        );
    }
    assert!(resolver.try_resolve_conflict(&["a", "b"]).is_err());
}

#[test]
fn unresolved_specificity_is_reported_not_guessed() {
    let mut resolver = JurisdictionConflictResolver::new();
    // Pattern conditions are not decided by the entailment procedure.
    for id in ["a", "b"] {
        resolver.add_statute_with_level(
            grant(id, "Benefit").with_precondition(Condition::Pattern {
                attribute: "name".to_string(),
                pattern: format!("^{id}"),
                negated: false,
            }),
            JurisdictionLevel::State,
        );
    }
    match resolver.try_resolve_conflict(&["a", "b"]) {
        Err(ConflictError::Unresolved { reason, .. }) => {
            assert!(reason.contains("not decided"), "{reason}");
        }
        other => panic!("expected Unresolved, got {other:?}"),
    }
}

#[test]
fn argument_errors() {
    let mut resolver = JurisdictionConflictResolver::new();
    resolver.add_statute_with_level(grant("a", "X"), JurisdictionLevel::State);
    assert_eq!(
        resolver.try_resolve_conflict(&[]),
        Err(ConflictError::NoStatutes)
    );
    assert_eq!(
        resolver.try_resolve_conflict(&["a", "ghost"]),
        Err(ConflictError::UnknownStatute("ghost".to_string()))
    );
    let single = resolver.try_resolve_conflict(&["a", "a"]);
    assert_eq!(single.map(|r| r.winner), Ok("a".to_string()));
    #[allow(deprecated)]
    let none = resolver.resolve_conflict(&[]);
    assert!(!none.is_resolved());
}

fn federal_with(lower: Statute, level: JurisdictionLevel) -> HierarchyManager {
    let mut manager = HierarchyManager::new();
    manager.add_statute(
        grant("fed", "Voting").with_precondition(age_at_least(18)),
        JurisdictionLevel::Federal,
        None,
    );
    manager.add_statute(lower, level, Some("fed".to_string()));
    manager
}

#[test]
fn conflict_preemption() {
    let manager = federal_with(
        revoke("state", "Voting").with_precondition(age_at_least(21)),
        JurisdictionLevel::State,
    );
    assert!(manager.has_federal_preemption("fed"));
    let report = manager
        .preemption_report("fed")
        .expect("known federal statute");
    assert_eq!(report.preempted.len(), 1);
    assert_eq!(report.preempted[0].preempted_id, "state");
    assert!(matches!(
        report.preempted[0].kind,
        PreemptionKind::Conflict { .. }
    ));
}

#[test]
fn no_preemption_without_conflict() {
    // Same effect type: no conflict.
    let manager = federal_with(
        grant("state", "Voting").with_precondition(age_at_least(21)),
        JurisdictionLevel::State,
    );
    assert!(!manager.has_federal_preemption("fed"));
    // Opposed effect on another subject.
    let manager = federal_with(revoke("state", "Parking"), JurisdictionLevel::State);
    assert!(!manager.has_federal_preemption("fed"));
    // Opposed effect but never in the same context.
    let manager = federal_with(
        revoke("state", "Voting").with_precondition(Condition::age(ComparisonOp::LessThan, 18)),
        JurisdictionLevel::State,
    );
    assert!(!manager.has_federal_preemption("fed"));
    // A federal statute with nothing below it preempts nothing.
    let mut alone = HierarchyManager::new();
    alone.add_statute(grant("fed", "Voting"), JurisdictionLevel::Federal, None);
    assert!(!alone.has_federal_preemption("fed"));
    assert_eq!(alone.try_has_federal_preemption("fed"), Ok(false));
}

#[test]
fn only_descendants_are_preempted() {
    let mut manager = federal_with(
        revoke("state", "Voting").with_precondition(age_at_least(21)),
        JurisdictionLevel::State,
    );
    // A conflicting statute with no link to the federal one.
    manager.add_statute(
        revoke("elsewhere", "Voting"),
        JurisdictionLevel::State,
        Some("other-federal".to_string()),
    );
    let report = manager.preemption_report("fed").expect("known");
    let ids: Vec<&str> = report
        .preempted
        .iter()
        .map(|p| p.preempted_id.as_str())
        .collect();
    assert_eq!(ids, vec!["state"]);
}

#[test]
fn grandchildren_are_preempted_through_the_chain() {
    let mut manager = federal_with(grant("state", "Other"), JurisdictionLevel::State);
    manager.add_statute(
        revoke("city", "Voting").with_precondition(age_at_least(30)),
        JurisdictionLevel::Local,
        Some("state".to_string()),
    );
    let report = manager.preemption_report("fed").expect("known");
    assert_eq!(report.preempted.len(), 1);
    assert_eq!(report.preempted[0].preempted_id, "city");
}

#[test]
fn express_preemption_covers_everything_below() {
    let mut manager = federal_with(grant("state", "Unrelated"), JurisdictionLevel::State);
    assert!(!manager.has_federal_preemption("fed"));
    manager.set_express_preemption("fed");
    let report = manager.preemption_report("fed").expect("known");
    assert_eq!(report.preempted.len(), 1);
    assert_eq!(report.preempted[0].kind, PreemptionKind::Express);
}

#[test]
fn preemption_errors_and_undecided() {
    let manager = federal_with(grant("state", "X"), JurisdictionLevel::State);
    assert_eq!(
        manager.try_has_federal_preemption("ghost"),
        Err(PreemptionError::UnknownStatute("ghost".to_string()))
    );
    assert_eq!(
        manager.try_has_federal_preemption("state"),
        Err(PreemptionError::NotFederal("state".to_string()))
    );
    assert!(!manager.has_federal_preemption("state"));

    let mut manager = HierarchyManager::new();
    manager.add_statute(
        grant("fed", "Voting").with_precondition(Condition::Pattern {
            attribute: "name".to_string(),
            pattern: "^a".to_string(),
            negated: false,
        }),
        JurisdictionLevel::Federal,
        None,
    );
    manager.add_statute(
        revoke("state", "Voting"),
        JurisdictionLevel::State,
        Some("fed".to_string()),
    );
    assert!(!manager.has_federal_preemption("fed"));
    assert!(matches!(
        manager.try_has_federal_preemption("fed"),
        Err(PreemptionError::Undecided { .. })
    ));
    assert_eq!(
        manager.preemption_report("fed").map(|r| r.undecided.len()),
        Ok(1)
    );
}

#[test]
fn highest_authority_follows_the_table() {
    let mut manager = HierarchyManager::new();
    manager.add_statute(grant("treaty", "X"), JurisdictionLevel::International, None);
    manager.add_statute(grant("state", "X"), JurisdictionLevel::State, None);
    manager.add_statute(grant("fed", "X"), JurisdictionLevel::Federal, None);
    assert_eq!(
        manager
            .highest_authority(&["state", "treaty", "fed"])
            .as_deref(),
        Some("treaty")
    );
    let manager = manager.with_precedence_table(PrecedenceTable::new(5, 30, 20, 10));
    assert_eq!(
        manager
            .highest_authority(&["state", "treaty", "fed"])
            .as_deref(),
        Some("fed")
    );
}

#[test]
fn text_similarity_matches_an_independent_tf_idf() {
    // Expected values from python: idf = ln((1+n)/(1+df)) + 1 over the
    // three documents "contract law r1", "property law o1",
    // "contract law r1"; cosine of the two distinct ones = 0.185492531961.
    let mut h = StatuteHarmonizer::new();
    h.add_statute(
        "US",
        Statute::new("us-1", "Contract Law", Effect::new(EffectType::Grant, "R1")),
    );
    h.add_statute(
        "US",
        Statute::new(
            "us-2",
            "Property Law",
            Effect::new(EffectType::Obligation, "O1"),
        ),
    );
    h.add_statute(
        "UK",
        Statute::new("uk-1", "Contract Law", Effect::new(EffectType::Grant, "R1")),
    );

    let us1 = &h.get_statutes("US").expect("US")[0];
    let us2 = &h.get_statutes("US").expect("US")[1];
    let uk1 = &h.get_statutes("UK").expect("UK")[0];
    // Same text, no conditions, same effect type: 0.5 + 0.3 + 0.2.
    assert!((h.statute_similarity(us1, uk1) - 1.0).abs() < 1e-12);
    // 0.5 * 0.185492531961 + 0.3 (no conditions on both) + 0 (effect types differ).
    let expected = 0.5 * 0.185_492_531_961_211_26 + 0.3;
    assert!((h.statute_similarity(us2, uk1) - expected).abs() < 1e-9);
    // Mean of the best matches: (1.0 + 0.392746... + 1.0) / 3.
    let score = h.find_similarities("US", "UK");
    assert!((score - 0.797_582_088_660_218_6).abs() < 1e-9, "{score}");
    // Symmetric.
    assert!((score - h.find_similarities("UK", "US")).abs() < 1e-12);
}

#[test]
fn similarity_uses_the_condition_tree() {
    // Soft Jaccard of {age>=18, veteran} and {age>=21, veteran}:
    // leaf similarity of the ages is 0.5 * (1 - 3/21) = 3/7, overlap
    // (1 + 3/7), union 4 - overlap: 5/9.
    let a = [age_at_least(18), Condition::has_attribute("veteran")];
    let b = [age_at_least(21), Condition::has_attribute("veteran")];
    assert!((similarity::condition_similarity(&a, &b) - 5.0 / 9.0).abs() < 1e-12);
    // Nested conditions are flattened: And(age>=18, veteran) has the same leaves.
    let nested = [Condition::And(
        Box::new(age_at_least(18)),
        Box::new(Condition::has_attribute("veteran")),
    )];
    assert!((similarity::condition_similarity(&nested, &a) - 1.0).abs() < 1e-12);
    assert_eq!(similarity::condition_similarity(&a, &[]), 0.0);
    assert_eq!(similarity::condition_similarity(&[], &[]), 1.0);
    assert_eq!(
        similarity::condition_similarity(
            &[Condition::has_attribute("a")],
            &[Condition::has_attribute("b")]
        ),
        0.0
    );
}

#[test]
fn unrelated_statutes_are_not_similar_and_japanese_text_works() {
    let mut h = StatuteHarmonizer::new();
    h.add_statute(
        "A",
        Statute::new(
            "a",
            "Maritime salvage",
            Effect::new(EffectType::Grant, "Salvage award"),
        ),
    );
    h.add_statute(
        "B",
        Statute::new(
            "b",
            "Data retention",
            Effect::new(EffectType::Obligation, "Delete logs"),
        ),
    );
    h.add_statute(
        "JP",
        Statute::new(
            "jp",
            "個人情報保護法",
            Effect::new(EffectType::Obligation, "個人情報の保護"),
        ),
    );
    h.add_statute(
        "JP2",
        Statute::new(
            "jp2",
            "個人情報の保護に関する法律",
            Effect::new(EffectType::Obligation, "個人情報の保護"),
        ),
    );
    let unrelated = h.find_similarities("A", "B");
    let related = h.find_similarities("JP", "JP2");
    assert!(unrelated < 0.35, "{unrelated}");
    assert!(related > 0.7, "{related}");
    assert_eq!(h.find_similarities("A", "missing"), 0.0);
}

#[test]
fn conflicts_need_opposed_effects_and_overlap() {
    let mut h = StatuteHarmonizer::new();
    h.add_statute(
        "US",
        grant("us-vote", "Right to vote").with_precondition(age_at_least(18)),
    );
    h.add_statute("US", grant("us-park", "Parking permit"));
    h.add_statute(
        "UK",
        revoke("uk-vote", "Right to vote").with_precondition(age_at_least(21)),
    );
    h.add_statute(
        "UK",
        revoke("uk-young", "Right to vote")
            .with_precondition(Condition::age(ComparisonOp::LessThan, 16)),
    );
    h.add_statute(
        "UK",
        revoke("uk-franchise", "Voting right to vote").with_precondition(age_at_least(25)),
    );
    // The empty title of 0.1.6's heuristic flagged every pair; titles do
    // not matter now.
    h.add_statute(
        "UK",
        Statute::new(
            "uk-empty",
            "",
            Effect::new(EffectType::Revoke, "Parking permit"),
        ),
    );

    let conflicts = h.find_conflicts("US", "UK");
    assert!(conflicts.contains(&("us-vote".to_string(), "uk-vote".to_string())));
    // Same wording of the subject modulo extra words: similar descriptions.
    assert!(conflicts.contains(&("us-vote".to_string(), "uk-franchise".to_string())));
    // Disjoint ages: both can never apply.
    assert!(!conflicts.contains(&("us-vote".to_string(), "uk-young".to_string())));
    // Parking permit grant against parking permit revoke with no conditions.
    assert!(conflicts.contains(&("us-park".to_string(), "uk-empty".to_string())));
    assert_eq!(conflicts.len(), 3);
    let report = h.analyze_conflicts("US", "UK");
    assert!(report.conflicts.iter().all(|c| !c.witness.is_empty()));
    assert!(report.undecided.is_empty());
}

#[test]
fn undecided_conflicts_are_reported_separately() {
    let mut h = StatuteHarmonizer::new();
    h.add_statute(
        "A",
        grant("a", "Right").with_precondition(Condition::Pattern {
            attribute: "n".to_string(),
            pattern: "^x".to_string(),
            negated: false,
        }),
    );
    h.add_statute("B", revoke("b", "Right"));
    assert!(h.find_conflicts("A", "B").is_empty());
    let report = h.analyze_conflicts("A", "B");
    assert_eq!(report.undecided.len(), 1);
    assert_eq!(
        (
            report.undecided[0].0.as_str(),
            report.undecided[0].1.as_str()
        ),
        ("a", "b")
    );
}
