//! Tests of the self-healing components. Expected values are worked out by
//! hand from the rules stated in the module documentation.

use super::*;
use chrono::{NaiveDate, TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, Statute, StatuteException,
};

fn create_test_statute(id: &str, title: &str, effect_type: EffectType) -> Statute {
    Statute::new(id, title, Effect::new(effect_type, "test"))
}

fn voting(id: &str, effect: EffectType, condition: Condition) -> Statute {
    Statute::new(id, id, Effect::new(effect, "Voting")).with_precondition(condition)
}

fn age(op: ComparisonOp, years: u32) -> Condition {
    Condition::age(op, years)
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
}

fn clock(y: i32, m: u32, d: u32, h: u32) -> FixedClock {
    FixedClock::new(
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0)
            .single()
            .expect("valid"),
    )
}

fn strategies(suggestions: &[ResolutionSuggestion]) -> Vec<ResolutionStrategy> {
    suggestions.iter().map(|s| s.strategy).collect()
}

// ------------------------------------------------------------ vocabulary

#[test]
fn test_resolution_strategy_display() {
    assert_eq!(ResolutionStrategy::Harmonize.to_string(), "Harmonize");
    assert_eq!(ResolutionStrategy::Repeal.to_string(), "Repeal");
    assert_eq!(ResolutionStrategy::Clarify.to_string(), "Clarify");
}

#[test]
fn test_resolution_suggestion_creation() {
    let suggestion = ResolutionSuggestion::new(
        ResolutionStrategy::Harmonize,
        0.85,
        "Test suggestion".to_string(),
        vec!["LAW-001".to_string()],
    );

    assert_eq!(suggestion.strategy, ResolutionStrategy::Harmonize);
    assert_eq!(suggestion.confidence, 0.85);
    assert_eq!(suggestion.affected_statutes.len(), 1);
}

#[test]
fn test_proposed_change_creation() {
    let change = ProposedChange::new(
        "LAW-001".to_string(),
        ChangeType::TextModification,
        "old text".to_string(),
        "new text".to_string(),
        "improve clarity".to_string(),
    );

    assert_eq!(change.statute_id, "LAW-001");
    assert_eq!(change.change_type, ChangeType::TextModification);
}

#[test]
fn test_correction_proposal_creation() {
    let proposal = CorrectionProposal::new(
        "LAW-001".to_string(),
        CorrectionType::AmbiguousLanguage,
        "Fix ambiguity".to_string(),
        0.9,
    );

    assert_eq!(proposal.confidence, 0.9);
    assert_eq!(proposal.correction_type, CorrectionType::AmbiguousLanguage);
    assert!(proposal.correction_code.is_none());
}

#[test]
fn test_self_healing_config_default() {
    let config = SelfHealingConfig::default();

    assert!(config.enable_ml_suggestions);
    assert!(config.enable_auto_correction);
    assert!(config.enable_violation_prediction);
    assert_eq!(config.min_confidence_threshold, 0.6);
}

/// The public types keep their auto traits.
#[test]
fn public_types_are_send_sync_and_unwind_safe() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<ConflictResolutionSuggester>();
    check::<StatuteCorrector>();
    check::<ViolationPredictor>();
    check::<ComplianceOptimizer>();
    check::<StatuteOptimizer>();
    check::<ConflictAnalysis>();
    check::<ResolutionCostModel>();
    check::<ComplianceCostModel>();
    check::<CorrectionEdit>();
}

// ------------------------------------------------------- conflict analysis

#[test]
fn test_suggest_resolutions_disabled() {
    let config = SelfHealingConfig {
        enable_ml_suggestions: false,
        ..Default::default()
    };
    let suggester = ConflictResolutionSuggester::new(config);
    let statutes = vec![
        voting(
            "a",
            EffectType::Grant,
            age(ComparisonOp::GreaterOrEqual, 18),
        ),
        voting(
            "b",
            EffectType::Revoke,
            age(ComparisonOp::GreaterOrEqual, 21),
        ),
    ];
    assert!(suggester.suggest_resolutions(&statutes).is_empty());
    // The conflict is still found.
    assert_eq!(suggester.analyze(&statutes).conflicts.len(), 1);
}

#[test]
fn test_conflict_resolution_suggester_creation() {
    let suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    assert!(suggester.historical_patterns.is_empty());
    assert_eq!(suggester.outcomes_recorded(), 0);
}

/// 0.1.6: any two statutes with different effect types conflicted. An
/// obligation and a prohibition about different things do not, and neither
/// do a grant and a revocation for disjoint ages.
#[test]
fn statutes_that_cannot_apply_together_do_not_conflict() {
    let suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let different_things = vec![
        Statute::new("a", "A", Effect::new(EffectType::Obligation, "Must do X")),
        Statute::new(
            "b",
            "B",
            Effect::new(EffectType::Prohibition, "Cannot do X"),
        ),
    ];
    let disjoint = vec![
        voting("a", EffectType::Grant, age(ComparisonOp::LessThan, 18)),
        voting(
            "b",
            EffectType::Revoke,
            age(ComparisonOp::GreaterOrEqual, 21),
        ),
    ];
    let unrelated = vec![
        create_test_statute("a", "A", EffectType::Obligation),
        create_test_statute("b", "B", EffectType::Obligation),
    ];
    for statutes in [different_things, disjoint, unrelated] {
        let analysis = suggester.analyze(&statutes);
        assert!(analysis.conflicts.is_empty(), "{analysis:?}");
        assert!(analysis.suggestions.is_empty());
    }
}

/// Grant at 18, revocation at 21: the revocation's domain lies within the
/// grant's. Lex specialis: the general grant gets an exception.
#[test]
fn a_nested_conflict_gets_a_checked_exception_and_a_harmonization() {
    let suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let statutes = vec![
        voting(
            "LAW-001",
            EffectType::Grant,
            age(ComparisonOp::GreaterOrEqual, 18),
        ),
        voting(
            "LAW-002",
            EffectType::Revoke,
            age(ComparisonOp::GreaterOrEqual, 21),
        ),
    ];
    let analysis = suggester.analyze(&statutes);
    assert_eq!(analysis.conflicts.len(), 1);
    let conflict = &analysis.conflicts[0];
    assert_eq!(conflict.overlap, ConflictOverlap::SecondWithinFirst);
    assert_eq!(conflict.severity, 75);
    assert_eq!(conflict.effect_pair, "grant_vs_revoke");
    assert!(!conflict.witness.is_empty());

    // No dates and equal versions: no lex posterior, no basis to repeal.
    // Harmonize would leave the specific statute dead (its whole domain is
    // taken out), so it is not offered either.
    assert_eq!(
        strategies(&analysis.suggestions),
        [ResolutionStrategy::CreateException]
    );
    let suggestion = &analysis.suggestions[0];
    assert_eq!(
        suggestion.id,
        "CreateException:second_within_first:LAW-001+LAW-002"
    );
    // Prior (4, 1): the posterior mean without outcomes is 4 / 5.
    assert!((suggestion.confidence - 0.8).abs() < 1e-12);
    assert_eq!(suggestion.proposed_changes.len(), 1);
    assert_eq!(suggestion.proposed_changes[0].statute_id, "LAW-001");
    assert_eq!(
        suggestion.proposed_changes[0].change_type,
        ChangeType::Addition
    );
    assert_eq!(suggestion.estimated_effort, 0.0);
    assert_eq!(suggestion.risk_level, 0);
    // Nodes: 2 before (one condition each); after, LAW-001 has the exception
    // as well: 3. (3 - 2) / 2 = +50 %.
    assert_eq!(suggestion.trade_offs.complexity_delta, 50);
    assert_eq!(suggestion.trade_offs.compliance_burden_delta, 0);
    assert!(!suggestion.trade_offs.benefits.is_empty());
}

/// A partial overlap is harmonized; the effort follows the configured cost
/// model (two edits and one new statute).
#[test]
fn a_partial_overlap_is_harmonized_and_priced_by_the_model() {
    let statutes = vec![
        voting(
            "a",
            EffectType::Grant,
            age(ComparisonOp::GreaterOrEqual, 18),
        ),
        voting(
            "b",
            EffectType::Revoke,
            Condition::income(ComparisonOp::GreaterOrEqual, 100),
        ),
    ];
    let plain = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let analysis = plain.analyze(&statutes);
    assert_eq!(analysis.conflicts[0].overlap, ConflictOverlap::Partial);
    assert_eq!(analysis.conflicts[0].severity, 50);
    assert_eq!(
        strategies(&analysis.suggestions),
        [ResolutionStrategy::Harmonize]
    );
    assert_eq!(analysis.suggestions[0].estimated_effort, 0.0);
    assert_eq!(analysis.suggestions[0].proposed_changes.len(), 3);
    // Prior (2, 1).
    assert!((analysis.suggestions[0].confidence - 2.0 / 3.0).abs() < 1e-12);

    let priced = ConflictResolutionSuggester::new(SelfHealingConfig::default())
        .with_cost_model(ResolutionCostModel::new(2.0, 8.0));
    let suggestion = &priced.analyze(&statutes).suggestions[0];
    assert!((suggestion.estimated_effort - (2.0 * 2.0 + 8.0)).abs() < 1e-12);
}

/// With effective dates the later statute prevails (lex posterior) and the
/// older one can be repealed.
#[test]
fn dated_statutes_get_lex_posterior_and_repeal() {
    let mut old = voting(
        "old",
        EffectType::Grant,
        age(ComparisonOp::GreaterOrEqual, 18),
    );
    old.temporal_validity.effective_date = Some(date(2020, 1, 1));
    let mut new = voting(
        "new",
        EffectType::Revoke,
        age(ComparisonOp::GreaterOrEqual, 21),
    );
    new.temporal_validity.effective_date = Some(date(2024, 1, 1));
    let suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let analysis = suggester.analyze(&[old.clone(), new.clone()]);
    assert_eq!(
        strategies(&analysis.suggestions),
        [ResolutionStrategy::Prioritize, ResolutionStrategy::Repeal]
    );
    assert_eq!(
        analysis.suggestions[0].proposed_changes[0].statute_id,
        "old"
    );
    assert_eq!(
        analysis.suggestions[1].proposed_changes[0].statute_id,
        "old"
    );
    assert_eq!(
        analysis.suggestions[1].proposed_changes[0].change_type,
        ChangeType::Removal
    );
    // The exception really removes the conflict: apply it and ask again.
    let carve = super::common::carve_out(&new).expect("the later statute is conditional");
    let patched = super::common::with_exception(&old, carve);
    assert!(crate::checks::logic::can_apply_together(&patched, &new).is_no());
    assert!(crate::checks::logic::can_apply(&patched).is_yes());
}

/// Identical unconditional statutes cannot be repaired by an edit that could
/// be checked, and "defer" starts at 0.5, below the threshold; two recorded
/// successes bring it above.
#[test]
fn defer_to_authority_appears_only_when_outcomes_support_it() {
    let statutes = vec![
        create_test_statute("LAW-001", "Must do X", EffectType::Obligation),
        create_test_statute("LAW-002", "Cannot do X", EffectType::Prohibition),
    ];
    let mut suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let analysis = suggester.analyze(&statutes);
    assert_eq!(analysis.conflicts.len(), 1);
    assert_eq!(analysis.conflicts[0].overlap, ConflictOverlap::Identical);
    assert_eq!(analysis.conflicts[0].severity, 100);
    assert!(analysis.suggestions.is_empty());

    let id = "DeferToAuthority:identical:LAW-001+LAW-002";
    let fixed = clock(2026, 1, 1, 0);
    for _ in 0..2 {
        suggester
            .try_learn_from_outcome_at(id, true, "ruled".to_string(), &fixed)
            .expect("a suggestion id");
    }
    assert_eq!(suggester.outcomes_recorded(), 2);
    // (1 + 2) / (2 + 2)
    let confidence = suggester.confidence_for(
        ResolutionStrategy::DeferToAuthority,
        ConflictOverlap::Identical,
    );
    assert!((confidence - 0.75).abs() < 1e-12);
    let analysis = suggester.analyze(&statutes);
    assert_eq!(
        strategies(&analysis.suggestions),
        [ResolutionStrategy::DeferToAuthority]
    );
    assert!(analysis.suggestions[0].proposed_changes.is_empty());
    assert!(analysis.suggestions[0].trade_offs.benefits.is_empty());
}

#[test]
fn failed_outcomes_lower_the_confidence_until_the_strategy_disappears() {
    let statutes = vec![
        voting(
            "a",
            EffectType::Grant,
            age(ComparisonOp::GreaterOrEqual, 18),
        ),
        voting(
            "b",
            EffectType::Revoke,
            Condition::income(ComparisonOp::GreaterOrEqual, 100),
        ),
    ];
    let mut suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let fixed = clock(2026, 1, 1, 0);
    for _ in 0..3 {
        suggester
            .try_learn_from_outcome_at("Harmonize:partial:a+b", false, String::new(), &fixed)
            .expect("a suggestion id");
    }
    // (2 + 0) / (3 + 3)
    let confidence =
        suggester.confidence_for(ResolutionStrategy::Harmonize, ConflictOverlap::Partial);
    assert!((confidence - 2.0 / 6.0).abs() < 1e-12);
    assert!(suggester.analyze(&statutes).suggestions.is_empty());
    // Another overlap kind is not affected.
    assert!(
        (suggester.confidence_for(ResolutionStrategy::Harmonize, ConflictOverlap::Identical)
            - 2.0 / 3.0)
            .abs()
            < 1e-12
    );
}

#[test]
fn an_unknown_suggestion_id_is_an_error() {
    let mut suggester = ConflictResolutionSuggester::new(SelfHealingConfig::default());
    let fixed = clock(2026, 1, 1, 0);
    for id in [
        "test-id",
        "",
        "Harmonize:partial",
        "Nonsense:partial:a+b",
        "Harmonize:wide:a+b",
    ] {
        assert!(
            suggester
                .try_learn_from_outcome_at(id, true, String::new(), &fixed)
                .is_err(),
            "{id}"
        );
    }
    assert_eq!(suggester.outcomes_recorded(), 0);
    #[allow(deprecated)]
    suggester.learn_from_outcome("test-id", true, "ignored".to_string());
    assert_eq!(suggester.outcomes_recorded(), 0);
}

#[test]
fn undecided_overlaps_are_reported_apart() {
    let a = Statute::new("a", "A", Effect::new(EffectType::Grant, "Voting")).with_precondition(
        Condition::Pattern {
            attribute: "name".to_string(),
            pattern: "^a".to_string(),
            negated: false,
        },
    );
    let b = voting(
        "b",
        EffectType::Revoke,
        age(ComparisonOp::GreaterOrEqual, 21),
    );
    let analysis = ConflictResolutionSuggester::new(SelfHealingConfig::default()).analyze(&[a, b]);
    assert!(analysis.conflicts.is_empty());
    assert!(analysis.suggestions.is_empty());
    assert_eq!(analysis.undecided_pairs.len(), 1);
    assert_eq!(analysis.undecided_pairs[0].statute_a_id, "a");
}

/// The risk of a suggestion is the share of the statutes that depend on one
/// it modifies.
#[test]
fn risk_is_the_share_of_dependent_statutes() {
    let reference = Statute::new("c", "C", Effect::new(EffectType::Grant, "Other"))
        .with_precondition(Condition::Custom {
            description: "statute:LAW-001".to_string(),
        });
    let statutes = vec![
        voting(
            "LAW-001",
            EffectType::Grant,
            age(ComparisonOp::GreaterOrEqual, 18),
        ),
        voting(
            "LAW-002",
            EffectType::Revoke,
            age(ComparisonOp::GreaterOrEqual, 21),
        ),
        reference,
    ];
    let analysis =
        ConflictResolutionSuggester::new(SelfHealingConfig::default()).analyze(&statutes);
    // LAW-001 gets the exception; one of three statutes refers to it.
    assert_eq!(analysis.suggestions[0].risk_level, 33);
}

#[test]
fn max_resolution_options_truncates_after_sorting() {
    let mut old = voting(
        "old",
        EffectType::Grant,
        age(ComparisonOp::GreaterOrEqual, 18),
    );
    old.temporal_validity.effective_date = Some(date(2020, 1, 1));
    let mut new = voting(
        "new",
        EffectType::Revoke,
        age(ComparisonOp::GreaterOrEqual, 21),
    );
    new.temporal_validity.effective_date = Some(date(2024, 1, 1));
    let config = SelfHealingConfig {
        max_resolution_options: 1,
        ..Default::default()
    };
    let analysis = ConflictResolutionSuggester::new(config).analyze(&[old, new]);
    assert_eq!(analysis.suggestions.len(), 1);
}

// ---------------------------------------------------------------- corrector

#[test]
fn test_statute_corrector_creation() {
    let corrector = StatuteCorrector::new(SelfHealingConfig::default());
    assert!(corrector.correction_history.is_empty());
}

#[test]
fn test_identify_corrections_disabled() {
    let config = SelfHealingConfig {
        enable_auto_correction: false,
        ..Default::default()
    };
    let corrector = StatuteCorrector::new(config);
    let statutes = vec![create_test_statute(
        "LAW-001",
        "Test",
        EffectType::Obligation,
    )];
    assert!(corrector.identify_corrections(&statutes).is_empty());
}

#[test]
fn test_title_heuristics_still_find_their_words() {
    let corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let must = create_test_statute("LAW-001", "must and optional", EffectType::Obligation);
    assert!(corrector.check_logical_inconsistency(&must).is_some());
    let vague = create_test_statute("LAW-001", "may consider", EffectType::Obligation);
    assert!(corrector.check_ambiguous_language(&vague).is_some());
    let old = create_test_statute("LAW-001", "repealed statute", EffectType::Obligation);
    assert!(corrector.check_outdated_references(&old).is_some());
}

/// 0.1.6 returned Ok and changed nothing. A proposal that needs a human is
/// refused and leaves the statute alone.
#[test]
fn a_proposal_without_an_edit_is_refused() {
    let mut corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let mut statute = create_test_statute("LAW-001", "Test", EffectType::Obligation);
    let proposal = CorrectionProposal::new(
        statute.id.clone(),
        CorrectionType::LogicalInconsistency,
        "Fix inconsistency".to_string(),
        0.8,
    );
    let before = statute.title.clone();
    assert!(corrector.apply_correction(&proposal, &mut statute).is_err());
    assert_eq!(statute.title, before);
    assert!(corrector.rollback("LAW-001").is_err());
}

#[test]
fn a_redundant_precondition_is_removed_and_the_impact_is_measured() {
    let mut corrector =
        StatuteCorrector::new(SelfHealingConfig::default()).with_cost_per_rule(250.0);
    let mut statute = Statute::new("S", "Rule", Effect::new(EffectType::Grant, "x"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 21))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    statute.applies_to = vec!["citizen".to_string(), "resident".to_string()];
    let original = statute.clone();

    // Precondition 0 is not implied by the other; precondition 1 is.
    let proposals = corrector.identify_corrections(std::slice::from_ref(&statute));
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].confidence, 1.0);
    let edit = CorrectionEdit::decode(proposals[0].correction_code.as_deref().expect("an edit"))
        .expect("decodes");
    assert_eq!(
        edit,
        CorrectionEdit::RemovePrecondition {
            index: 1,
            expected: age(ComparisonOp::GreaterOrEqual, 18)
        }
    );

    let fixed = clock(2026, 3, 1, 12);
    let impact = corrector
        .try_apply_correction_at(&proposals[0], &mut statute, &fixed)
        .expect("applies");
    assert_eq!(
        statute.preconditions,
        vec![age(ComparisonOp::GreaterOrEqual, 21)]
    );
    assert_eq!(impact.affected_entities, 2);
    assert_eq!(impact.affected_rules, 1);
    // 2 nodes before, 1 after.
    assert!((impact.complexity_reduction - 50.0).abs() < 1e-12);
    assert!((impact.estimated_cost - 250.0).abs() < 1e-12);
    assert_eq!(impact.risk_level, 0);

    // Nothing is left to correct, and the record rolls back once.
    assert!(
        corrector
            .identify_corrections(std::slice::from_ref(&statute))
            .is_empty()
    );
    let back = corrector.rollback("S").expect("history");
    assert_eq!(back.preconditions, original.preconditions);
    assert!(corrector.rollback("S").is_err());
}

#[test]
fn an_exception_that_cannot_hold_with_the_preconditions_is_removed() {
    let mut corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let mut statute = Statute::new("S", "Rule", Effect::new(EffectType::Grant, "x"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    statute.exceptions.push(legalis_core::StatuteException::new(
        "never",
        "minors are exempt",
        age(ComparisonOp::LessThan, 10),
    ));
    statute.exceptions.push(legalis_core::StatuteException::new(
        "real",
        "seniors are exempt",
        age(ComparisonOp::GreaterOrEqual, 65),
    ));
    let proposals = corrector.identify_corrections(std::slice::from_ref(&statute));
    assert_eq!(proposals.len(), 1);
    assert!(proposals[0].description.contains("never"));
    let fixed = clock(2026, 3, 1, 12);
    corrector
        .try_apply_correction_at(&proposals[0], &mut statute, &fixed)
        .expect("applies");
    assert_eq!(statute.exceptions.len(), 1);
    assert_eq!(statute.exceptions[0].id, "real");
}

/// An edit that would change when the statute applies is refused, whatever
/// the proposal claims.
#[test]
fn an_edit_that_changes_the_applicability_is_refused() {
    let mut corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let mut statute = Statute::new("S", "Rule", Effect::new(EffectType::Grant, "x"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 21))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let proposal = CorrectionProposal::new(
        "S".to_string(),
        CorrectionType::LogicalInconsistency,
        "drop the strict one".to_string(),
        1.0,
    )
    .with_edit(&CorrectionEdit::RemovePrecondition {
        index: 0,
        expected: age(ComparisonOp::GreaterOrEqual, 21),
    })
    .expect("encodes");
    let before = statute.preconditions.clone();
    let error = corrector
        .apply_correction(&proposal, &mut statute)
        .expect_err("changes the meaning");
    assert!(error.contains("change when the statute applies"), "{error}");
    assert_eq!(statute.preconditions, before);
    assert!(corrector.correction_history.is_empty());
}

#[test]
fn stale_and_foreign_proposals_are_refused() {
    let mut corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let mut statute = Statute::new("S", "Rule", Effect::new(EffectType::Grant, "x"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let edit = CorrectionEdit::RemovePrecondition {
        index: 0,
        expected: age(ComparisonOp::GreaterOrEqual, 99),
    };
    let stale = CorrectionProposal::new(
        "S".into(),
        CorrectionType::LogicalInconsistency,
        "x".into(),
        1.0,
    )
    .with_edit(&edit)
    .expect("encodes");
    assert!(corrector.apply_correction(&stale, &mut statute).is_err());
    let foreign = CorrectionProposal::new(
        "OTHER".into(),
        CorrectionType::LogicalInconsistency,
        "x".into(),
        1.0,
    )
    .with_edit(&edit)
    .expect("encodes");
    assert!(corrector.apply_correction(&foreign, &mut statute).is_err());
    let mut garbage = foreign.clone();
    garbage.statute_id = "S".to_string();
    garbage.correction_code = Some("{not json".to_string());
    assert!(corrector.apply_correction(&garbage, &mut statute).is_err());
    assert_eq!(statute.preconditions.len(), 1);
}

#[test]
fn a_title_edit_does_not_touch_the_conditions() {
    let mut corrector = StatuteCorrector::new(SelfHealingConfig::default());
    let mut statute = Statute::new(
        "S",
        "Persons may apply",
        Effect::new(EffectType::Grant, "x"),
    )
    .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let proposal = CorrectionProposal::new(
        "S".into(),
        CorrectionType::AmbiguousLanguage,
        "x".into(),
        0.7,
    )
    .with_edit(&CorrectionEdit::ReplaceTitleText {
        from: "may".to_string(),
        to: "shall".to_string(),
    })
    .expect("encodes");
    let impact = corrector
        .apply_correction(&proposal, &mut statute)
        .expect("applies");
    assert_eq!(statute.title, "Persons shall apply");
    assert_eq!(impact.affected_rules, 0);
    assert_eq!(impact.complexity_reduction, 0.0);
}

// ---------------------------------------------------------------- predictor

#[test]
fn test_violation_predictor_creation() {
    let predictor = ViolationPredictor::new(SelfHealingConfig::default());
    assert!(predictor.historical_violations.is_empty());
}

#[test]
fn test_predict_violations_disabled() {
    let config = SelfHealingConfig {
        enable_violation_prediction: false,
        ..Default::default()
    };
    let predictor = ViolationPredictor::new(config);
    let statutes = vec![create_test_statute(
        "LAW-001",
        "Test",
        EffectType::Obligation,
    )];
    assert!(predictor.predict_violations(&statutes).is_empty());
}

fn risky(id: &str, effect: EffectType) -> Statute {
    let title = format!(
        "{} mandatory deadline penalty report",
        "Very long complex regulation text that exceeds one hundred characters to trigger complexity risk factor. "
    );
    create_test_statute(id, &title, effect)
}

fn violation(id: &str, kind: ViolationType, at: chrono::DateTime<Utc>) -> HistoricalViolation {
    HistoricalViolation {
        statute_id: id.to_string(),
        violation_type: kind,
        timestamp: at,
        severity: 50,
    }
}

/// 0.1.6 predicted DeadlineMiss with two fixed actions for everything.
#[test]
fn the_predicted_type_and_confidence_come_from_the_statutes_history() {
    let now = clock(2026, 6, 1, 0);
    let mut predictor = ViolationPredictor::new(SelfHealingConfig::default());
    for kind in [
        ViolationType::ReportingFailure,
        ViolationType::ReportingFailure,
        ViolationType::DocumentationFailure,
    ] {
        predictor.record_violation_at(
            violation(
                "LAW-001",
                kind,
                Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
                    .single()
                    .expect("valid"),
            ),
            &now,
        );
    }
    // Another statute's violation does not count.
    predictor.record_violation_at(
        violation(
            "OTHER",
            ViolationType::ProceduralError,
            Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
                .single()
                .expect("valid"),
        ),
        &now,
    );
    let predictions = predictor.predict_violations(&[risky("LAW-001", EffectType::Obligation)]);
    assert_eq!(predictions.len(), 1);
    let p = &predictions[0];
    assert_eq!(p.predicted_violation_type, ViolationType::ReportingFailure);
    // (2 + 1) / (3 + 2)
    assert!((p.confidence - 0.6).abs() < 1e-12);
    assert!(
        p.preventive_actions[0]
            .action
            .contains("3 violation(s) recorded for statute LAW-001")
    );
    assert!(
        p.preventive_actions
            .iter()
            .any(|a| a.action.contains("reports"))
    );
    assert_eq!(p.preventive_actions[0].priority, 1);
    assert_eq!(p.preventive_actions[1].priority, 2);
    assert_eq!(p.preventive_actions[0].estimated_effort, 0.0);
}

#[test]
fn without_history_the_structure_decides_and_the_confidence_is_zero() {
    let predictor =
        ViolationPredictor::new(SelfHealingConfig::default()).with_effort_per_action(1.5);
    let mut timed = risky("TIMED", EffectType::Obligation);
    timed.preconditions.push(Condition::Duration {
        operator: ComparisonOp::LessOrEqual,
        value: 30,
        unit: DurationUnit::Days,
    });
    let mut discretionary = risky("DISC", EffectType::Grant);
    discretionary.discretion_logic = Some("the officer decides".to_string());
    let plain = risky("PLAIN", EffectType::Prohibition);
    let predictions = predictor.predict_violations(&[timed, discretionary, plain]);
    assert_eq!(predictions.len(), 3);
    assert_eq!(
        predictions[0].predicted_violation_type,
        ViolationType::DeadlineMiss
    );
    assert_eq!(
        predictions[1].predicted_violation_type,
        ViolationType::ProceduralError
    );
    assert_eq!(
        predictions[2].predicted_violation_type,
        ViolationType::NonCompliance
    );
    for p in &predictions {
        assert_eq!(p.confidence, 0.0);
        assert!(
            p.preventive_actions
                .iter()
                .all(|a| a.estimated_effort == 1.5)
        );
    }
    // The deadline action names the statute's own time condition.
    assert!(
        predictions[0].preventive_actions[0]
            .action
            .contains("TIMED")
    );
    assert!(predictions[0].preventive_actions[0].action.contains("30"));
    assert!(
        predictions[1].preventive_actions[0]
            .action
            .contains("the officer decides")
    );
}

#[test]
fn test_calculate_risk_score() {
    let predictor = ViolationPredictor::new(SelfHealingConfig::default());
    let statute = create_test_statute("LAW-001", "deadline mandatory", EffectType::Obligation);
    assert!(predictor.calculate_risk_score(&statute) > 0.0);
}

/// 365-day window, measured from the injected clock.
#[test]
fn old_violations_leave_the_window() {
    let mut predictor = ViolationPredictor::new(SelfHealingConfig::default());
    let now = clock(2026, 6, 1, 0);
    let old = Utc
        .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
        .single()
        .expect("valid");
    let recent = Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("valid");
    predictor.record_violation_at(violation("A", ViolationType::DeadlineMiss, old), &now);
    assert!(predictor.historical_violations.is_empty());
    predictor.record_violation_at(violation("A", ViolationType::DeadlineMiss, recent), &now);
    assert_eq!(predictor.historical_violations.len(), 1);
}

// ---------------------------------------------------------------- optimizer

fn failing_statute(id: &str) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Obligation, "report"))
        .with_precondition(Condition::Duration {
            operator: ComparisonOp::LessOrEqual,
            value: 30,
            unit: DurationUnit::Days,
        });
    s.exceptions.push(legalis_core::StatuteException::new(
        "e",
        "exception",
        age(ComparisonOp::GreaterOrEqual, 65),
    ));
    s
}

fn events(
    optimizer: &mut ComplianceOptimizer,
    id: &str,
    start_hour: u32,
    failures: u32,
    successes: u32,
    gap_hours: u32,
) {
    let mut hour = start_hour;
    for _ in 0..failures {
        let day = 1 + hour / 24;
        optimizer.record_event(ComplianceEvent {
            statute_id: id.to_string(),
            success: false,
            timestamp: Utc
                .with_ymd_and_hms(2026, 1, day, hour % 24, 0, 0)
                .single()
                .expect("valid"),
        });
        hour += gap_hours;
    }
    for _ in 0..successes {
        optimizer.record_event(ComplianceEvent {
            statute_id: id.to_string(),
            success: true,
            timestamp: Utc
                .with_ymd_and_hms(2026, 1, 28, 0, 0, 0)
                .single()
                .expect("valid"),
        });
    }
}

#[test]
fn test_compliance_optimizer_creation() {
    let optimizer = ComplianceOptimizer::new(SelfHealingConfig::default());
    assert!(optimizer.compliance_history.is_empty());
    assert!(optimizer.adaptive_rules.is_empty());
}

#[test]
fn test_optimize_strategy_disabled() {
    let config = SelfHealingConfig {
        enable_adaptive_compliance: false,
        ..Default::default()
    };
    let mut optimizer = ComplianceOptimizer::new(config);
    let strategy = optimizer.optimize_strategy(&[failing_statute("S")]);
    assert!(strategy.rules.is_empty());
    assert!(strategy.cost_benefit.roi_percentage.is_nan());
}

/// 0.1.6: every cause was "complexity", every strategy had the same prices.
#[test]
fn causes_prices_and_plan_are_computed_from_the_history() {
    let statutes = vec![failing_statute("S"), failing_statute("T")];
    let model = ComplianceCostModel::new(1000.0, 200.0, 500.0, 0.6);
    let mut optimizer =
        ComplianceOptimizer::new(SelfHealingConfig::default()).with_cost_model(model);
    // S: 5 failures, six hours apart, and 5 successes; T: 2 failures only.
    events(&mut optimizer, "S", 0, 5, 5, 6);
    events(&mut optimizer, "T", 3, 2, 0, 6);

    let patterns = optimizer.analyze_compliance_failures(&statutes);
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].statute_id, "S");
    assert_eq!(patterns[0].failure_count, 5);
    assert_eq!(patterns[0].total_events, 10);
    assert_eq!(
        patterns[0].common_causes,
        [
            "deadline: 1 time condition(s)",
            "exceptions: 1 exception(s)"
        ]
    );

    let strategy = optimizer.try_optimize_strategy(&statutes).expect("priced");
    assert_eq!(strategy.rules.len(), 1);
    assert_eq!(strategy.rules[0].id, "rule-S");
    assert!((strategy.rules[0].confidence - 0.5).abs() < 1e-12);
    assert!(strategy.rules[0].rule_text.contains("5 of 10"));

    // 1 rule; 2 statutes; 7 failures, 5 of them in the monitored statute.
    let cb = &strategy.cost_benefit;
    assert!((cb.implementation_cost - 1000.0).abs() < 1e-9);
    assert!((cb.annual_compliance_cost - 400.0).abs() < 1e-9);
    assert!((cb.risk_reduction - 0.6 * 5.0 / 7.0).abs() < 1e-12);
    // prevented = 0.6 * 5 = 3 failures = 1500; (1500 - 1000) / 1000 * 100
    assert!((cb.roi_percentage - 50.0).abs() < 1e-9);

    assert_eq!(strategy.risk_mitigation.len(), 2);
    assert!(
        strategy.risk_mitigation[0]
            .risk
            .starts_with("S fails (deadline:")
    );
    assert!(strategy.risk_mitigation[0].mitigation.contains("deadline"));
    assert!((strategy.risk_mitigation[0].effectiveness - 5.0 / 7.0).abs() < 1e-12);

    // Failures at hours 0, 3, 6, 9, 12, 18, 24: gaps 3, 3, 3, 3, 6, 6; the
    // median is 3 h, half of it 1.5 h = 5400 s, rounded up to 2 hours.
    assert_eq!(strategy.monitoring_plan.check_frequency, "every 2 hour(s)");
    assert_eq!(
        strategy.monitoring_plan.automated_checks,
        ["check:deadline", "check:exceptions"]
    );
    assert_eq!(strategy.monitoring_plan.alert_thresholds.len(), 1);
    assert!((strategy.monitoring_plan.alert_thresholds[0].1 - 7.0 / 12.0).abs() < 1e-12);

    // A second call replaces the rule instead of piling up another.
    let again = optimizer.optimize_strategy(&statutes);
    assert_eq!(again.rules.len(), 1);
}

#[test]
fn the_check_interval_is_half_the_median_gap_between_failures() {
    let statutes = vec![failing_statute("S")];
    let mut optimizer = ComplianceOptimizer::new(SelfHealingConfig::default());
    // Failures at 0, 6, 12, 18 and 24 hours: every gap is 6 hours, half is 3.
    events(&mut optimizer, "S", 0, 5, 0, 6);
    let strategy = optimizer.optimize_strategy(&statutes);
    assert_eq!(strategy.monitoring_plan.check_frequency, "every 3 hour(s)");

    let mut sparse = ComplianceOptimizer::new(SelfHealingConfig::default());
    events(&mut sparse, "S", 0, 1, 0, 6);
    assert_eq!(
        sparse
            .optimize_strategy(&statutes)
            .monitoring_plan
            .check_frequency,
        "not scheduled: fewer than two failures recorded"
    );
}

#[test]
fn without_a_cost_model_nothing_is_priced() {
    let statutes = vec![failing_statute("S")];
    let mut optimizer = ComplianceOptimizer::new(SelfHealingConfig::default());
    events(&mut optimizer, "S", 0, 5, 0, 6);
    let strategy = optimizer.optimize_strategy(&statutes);
    assert!(strategy.cost_benefit.implementation_cost.is_nan());
    assert!(strategy.cost_benefit.annual_compliance_cost.is_nan());
    assert!(strategy.cost_benefit.risk_reduction.is_nan());
    assert!(strategy.cost_benefit.roi_percentage.is_nan());
    let error = optimizer
        .try_optimize_strategy(&statutes)
        .expect_err("no model");
    assert!(error.is_not_configured());
}

#[test]
fn a_failing_statute_without_structure_gets_no_invented_cause() {
    let plain = create_test_statute("P", "P", EffectType::Obligation);
    let mut optimizer = ComplianceOptimizer::new(SelfHealingConfig::default());
    events(&mut optimizer, "P", 0, 4, 0, 1);
    events(&mut optimizer, "GONE", 0, 4, 0, 1);
    let patterns = optimizer.analyze_compliance_failures(&[plain]);
    let find = |id: &str| {
        patterns
            .iter()
            .find(|p| p.statute_id == id)
            .expect("pattern")
    };
    assert_eq!(
        find("P").common_causes,
        ["unknown: no structural cause in the statute model"]
    );
    assert_eq!(
        find("GONE").common_causes,
        ["unknown: the statute is not among those examined"]
    );
}

#[test]
fn test_record_compliance_event() {
    let mut optimizer = ComplianceOptimizer::new(SelfHealingConfig::default());
    events(&mut optimizer, "LAW-001", 0, 1, 0, 1);
    assert_eq!(optimizer.compliance_history.len(), 1);
}

// ----------------------------------------------------------- statute optimizer

#[test]
fn test_statute_optimizer_creation() {
    let optimizer = StatuteOptimizer::new(SelfHealingConfig::default());
    assert!(optimizer.config.enable_statute_optimization);
}

#[test]
fn test_optimize_disabled() {
    let config = SelfHealingConfig {
        enable_statute_optimization: false,
        ..Default::default()
    };
    let optimizer = StatuteOptimizer::new(config);
    let statutes = vec![create_test_statute(
        "LAW-001",
        "Test",
        EffectType::Obligation,
    )];
    assert!(optimizer.optimize(&statutes).is_empty());
}

/// 0.1.6 called two statutes redundant when one title contained the other.
#[test]
fn similarity_is_content_not_title_substring() {
    let optimizer = StatuteOptimizer::new(SelfHealingConfig::default());
    let tax = Statute::new(
        "A",
        "Test Regulation",
        Effect::new(EffectType::Obligation, "pay tax"),
    )
    .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let vote = Statute::new(
        "B",
        "Test Regulation Similar",
        Effect::new(EffectType::Grant, "vote"),
    )
    .with_precondition(Condition::income(ComparisonOp::GreaterOrEqual, 5));
    assert!(optimizer.similarity_score(&tax, &vote) < 0.5);
    assert!(
        optimizer
            .detect_redundancy(&tax, &[tax.clone(), vote])
            .is_none()
    );
    // A statute is fully similar to its copy.
    assert!(optimizer.similarity_score(&tax, &tax) > 0.99);
}

#[test]
fn equivalent_statutes_are_merged_with_a_measured_reduction() {
    let optimizer = StatuteOptimizer::new(SelfHealingConfig::default());
    let a = voting(
        "A",
        EffectType::Grant,
        age(ComparisonOp::GreaterOrEqual, 18),
    );
    let mut b = voting(
        "B",
        EffectType::Grant,
        age(ComparisonOp::GreaterOrEqual, 18),
    );
    // Different wording of the same condition: still equivalent.
    b.preconditions = vec![Condition::And(
        Box::new(age(ComparisonOp::GreaterOrEqual, 18)),
        Box::new(age(ComparisonOp::GreaterOrEqual, 16)),
    )];
    let proposal = optimizer
        .detect_redundancy(&a, &[a.clone(), b.clone()])
        .expect("equivalent");
    assert_eq!(
        proposal.optimization_type,
        OptimizationType::RedundancyRemoval
    );
    assert_eq!(proposal.confidence, 1.0);
    // a has 1 node, b has 3: merging a into b removes 1 of 4 nodes.
    assert!((proposal.complexity_reduction - 25.0).abs() < 1e-12);
    assert!(proposal.description.contains('B'));
}

#[test]
fn test_detect_redundancy_of_identical_unconditional_statutes() {
    let optimizer = StatuteOptimizer::new(SelfHealingConfig::default());
    let one = create_test_statute("LAW-001", "Test Regulation", EffectType::Obligation);
    let two = create_test_statute("LAW-002", "Test Regulation Similar", EffectType::Obligation);
    let proposal = optimizer
        .detect_redundancy(&one, &[one.clone(), two])
        .expect("equivalent");
    assert_eq!(proposal.confidence, 1.0);
    assert_eq!(proposal.complexity_reduction, 0.0);
}

fn or(a: Condition, b: Condition) -> Condition {
    Condition::Or(Box::new(a), Box::new(b))
}

fn sensitive_optimizer() -> StatuteOptimizer {
    StatuteOptimizer::new(SelfHealingConfig {
        complexity_threshold: 0.1,
        ..Default::default()
    })
}

/// Complexity is measured on the conditions, not on the title.
#[test]
fn test_calculate_complexity() {
    let optimizer = StatuteOptimizer::new(SelfHealingConfig::default());
    let long_title = create_test_statute("L", &"A ".repeat(100), EffectType::Obligation);
    assert_eq!(optimizer.calculate_complexity(&long_title), 0.0);
    let age = |v| Condition::age(ComparisonOp::GreaterOrEqual, v);
    let one = create_test_statute("O", "O", EffectType::Obligation).with_precondition(age(18));
    let nested = create_test_statute("N", "N", EffectType::Obligation).with_precondition(or(
        age(18),
        or(age(20), Condition::income(ComparisonOp::LessThan, 5)),
    ));
    assert!(optimizer.calculate_complexity(&nested) > optimizer.calculate_complexity(&one));
    let mut excepted = one.clone();
    excepted.exceptions.push(StatuteException::new(
        "e",
        "e",
        nested.preconditions[0].clone(),
    ));
    assert!(optimizer.calculate_complexity(&excepted) > optimizer.calculate_complexity(&one));
}

/// A complex statute that cannot be simplified gets no proposal.
#[test]
fn test_analyze_complexity() {
    let optimizer = sensitive_optimizer();
    let age = |v| Condition::age(ComparisonOp::GreaterOrEqual, v);
    let income = Condition::income(ComparisonOp::LessThan, 5);
    let tight = create_test_statute("T", "T", EffectType::Obligation)
        .with_precondition(or(age(18), income.clone()));
    assert!(optimizer.calculate_complexity(&tight) > 0.1);
    assert!(optimizer.analyze_complexity(&tight).is_none());

    // The second precondition follows from the first, and the exception
    // (age below 10) never meets them: 5 of 6 nodes go.
    let mut loose = tight.clone().with_precondition(or(age(16), income));
    loose.preconditions[0] = age(18);
    loose.exceptions.push(StatuteException::new(
        "e",
        "e",
        Condition::Not(Box::new(age(10))),
    ));
    let simpler = optimizer.simplify(&loose).expect("simpler");
    assert_eq!(simpler.preconditions.len(), 1);
    assert!(simpler.exceptions.is_empty());
    let proposal = optimizer.analyze_complexity(&loose).expect("proposal");
    assert_eq!(proposal.confidence, 1.0);
    assert!((proposal.complexity_reduction - 500.0 / 6.0).abs() < 1e-9);
    // What cannot be decided is left alone.
    let threshold = Condition::Threshold {
        attributes: vec![("x".to_string(), 0.57)],
        operator: ComparisonOp::Equal,
        value: 57.0,
    };
    let opaque = create_test_statute("U", "U", EffectType::Obligation)
        .with_precondition(or(threshold.clone(), Condition::Not(Box::new(threshold))));
    assert!(optimizer.simplify(&opaque).is_none());
}

/// The parts of a split together apply exactly where the statute does.
#[test]
fn test_suggest_refactoring() {
    let optimizer = sensitive_optimizer();
    let titled = create_test_statute("LAW-001", &"A".repeat(160), EffectType::Obligation);
    assert!(optimizer.suggest_refactoring(&titled).is_none());

    let age = |v| Condition::age(ComparisonOp::Equal, v);
    let citizen = Condition::HasAttribute {
        key: "citizen".to_string(),
    };
    let statute = create_test_statute("S", "S", EffectType::Obligation)
        .with_precondition(citizen)
        .with_precondition(or(age(18), or(age(30), age(40))));
    let parts = optimizer.split(&statute).expect("an Or");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[2].id, "S-part-3");
    let applies = |s: &Statute| super::common::applicability(s).expect("conditional");
    let union = or(
        applies(&parts[0]),
        or(applies(&parts[1]), applies(&parts[2])),
    );
    let whole = applies(&statute);
    assert!(crate::checks::logic::entails(&union, &whole).is_yes());
    assert!(crate::checks::logic::entails(&whole, &union).is_yes());
    let proposal = optimizer.suggest_refactoring(&statute).expect("proposal");
    // The largest part has 2 of the 6 condition nodes.
    assert!((proposal.complexity_reduction - 400.0 / 6.0).abs() < 1e-9);
}
