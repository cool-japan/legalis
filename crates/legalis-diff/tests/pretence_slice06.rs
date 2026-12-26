//! Entry points of 0.1.6 that answered with something they had not computed.
//! Every test here uses only the 0.1.6 API and failed on the code before the
//! fix.

#![allow(deprecated)]

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_diff::analysis::{ChangeCompatibility, analyze_changes};
use legalis_diff::cross_jurisdiction::{
    Jurisdiction, JurisdictionalStatute, LegalSystem, NormalizationStrategy,
    align_multilingual_statute, compare_across_jurisdictions, compare_treaty_implementations,
    normalize_for_comparison,
};
use legalis_diff::diff;
use legalis_diff::legal_domain::{
    analyze_citation_impact, analyze_cross_reference_impact, analyze_defined_terms,
};
use legalis_diff::ml::LabeledDiff;
use legalis_diff::ml_advanced::{ABTestManager, ModelConfig, ModelTrainer, RetrainingPipeline};
use legalis_diff::streaming::{MemoryEfficientDiffer, MemoryPool, PooledStreamingDiffer};
use std::collections::HashMap;
use std::sync::Arc;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn age(operator: ComparisonOp, value: u32) -> Condition {
    Condition::Age { operator, value }
}

#[test]
fn a_greater_or_equal_that_becomes_greater_is_tightened() {
    let old = statute("law", "T").with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
    let new = statute("law", "T").with_precondition(age(ComparisonOp::GreaterThan, 18));
    let analyses = analyze_changes(&diff(&old, &new).expect("same id"));
    assert!(analyses[0].tightens_conditions, "{analyses:?}");
    assert_eq!(
        analyses[0].compatibility,
        ChangeCompatibility::ForwardCompatible
    );
}

#[test]
fn terminology_of_the_target_system_is_applied() {
    let source = JurisdictionalStatute::new(
        statute("law", "Liability in tort"),
        Jurisdiction::new("US", LegalSystem::CommonLaw),
        "en",
    );
    let normalized = normalize_for_comparison(&source, NormalizationStrategy::CivilLaw);
    assert_eq!(normalized.statute.title, "Liability in delict");
}

#[test]
fn statutes_with_different_ids_can_be_compared_across_jurisdictions() {
    let from = JurisdictionalStatute::new(
        statute("US-123", "Credit"),
        Jurisdiction::new("US", LegalSystem::CommonLaw),
        "en",
    );
    let to = JurisdictionalStatute::new(
        statute("CA-456", "Credit"),
        Jurisdiction::new("CA", LegalSystem::CommonLaw),
        "en",
    );
    let compared = compare_across_jurisdictions(&from, &to).expect("comparable");
    assert!(compared.diff.changes.is_empty(), "{:?}", compared.diff);
    assert_eq!(compared.similarity_score, 1.0);
}

#[test]
fn a_count_of_free_texts_is_not_a_compliance_level() {
    let implementations = HashMap::from([("US".to_string(), vec!["Article 1".to_string()])]);
    let comparison = compare_treaty_implementations("treaty", implementations);
    // Without the articles of the treaty there is nothing to measure against.
    assert!(comparison.compliance_level.is_nan(), "{comparison:?}");
}

#[test]
fn a_translation_that_matches_no_sentence_structure_scores_low() {
    let translations = HashMap::from([
        (
            "en".to_string(),
            "The applicant must be an adult. The applicant must reside here. \
             The benefit is paid monthly. An appeal lies to the tribunal."
                .to_string(),
        ),
        // The length of the whole text is about the same, its sentences are not.
        (
            "xx".to_string(),
            "Aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa."
                .to_string(),
        ),
    ]);
    let alignment = align_multilingual_statute("law", translations);
    assert!(alignment.confidence_scores["xx"] < 0.5, "{alignment:?}");
}

#[test]
fn every_definition_is_found_and_usages_are_reported() {
    let old = statute(
        "law",
        "\"Resident\" means a person. \"Income\" means salary.",
    );
    let new = statute(
        "law",
        "\"Resident\" means a citizen. \"Income\" means salary.",
    );
    let mut new = new;
    new.discretion_logic = Some("The office weighs the Resident status of the applicant".into());
    let analysis = analyze_defined_terms(&diff(&old, &new).expect("same id"));
    assert_eq!(analysis.modified_terms.len(), 1);
    assert!(
        analysis.affected_terms.iter().any(|t| t.term == "Resident"),
        "{analysis:?}"
    );
}

#[test]
fn a_section_of_a_code_is_one_citation() {
    let old = statute("law", "Refers to 26 U.S.C. § 501");
    let new = statute("law", "Refers to 42 U.S.C. § 1983");
    let impact = analyze_citation_impact(&diff(&old, &new).expect("same id"));
    let added: Vec<_> = impact
        .added_citations
        .iter()
        .map(|c| c.full_text.as_str())
        .collect();
    assert_eq!(added, ["42 U.S.C. § 1983"]);
}

#[test]
fn a_statute_that_cites_the_changed_one_is_reported() {
    let changed = diff(&statute("law-1", "Old"), &statute("law-1", "New")).expect("same id");
    let citing = diff(
        &statute("law-2", "Subject to law-1"),
        &statute("law-2", "Subject to law-1, as amended"),
    )
    .expect("same id");
    let impacted = analyze_cross_reference_impact(&changed, &[citing]);
    assert_eq!(impacted, ["law-2"]);
}

fn labeled(count: usize) -> Vec<LabeledDiff> {
    (0..count)
        .map(|i| {
            let breaking = i % 2 == 0;
            let old = statute("law", "Old");
            let mut new = statute("law", "New");
            if breaking {
                new.effect = Effect::new(EffectType::Revoke, "Gone");
            }
            LabeledDiff {
                diff: diff(&old, &new).expect("same id"),
                is_breaking: breaking,
                is_major: breaking,
            }
        })
        .collect()
}

#[test]
fn the_training_history_is_measured() {
    let trainer = ModelTrainer::new(ModelConfig {
        epochs: 40,
        learning_rate: 0.1,
        ..ModelConfig::default()
    });
    let (_, history) = trainer.train_from_scratch("1", &labeled(60));
    assert!(history.len() > 10, "{} epochs", history.len());
    // On separable data the loss goes down to almost nothing.
    let last = history.last().expect("an epoch");
    assert!(
        last.train_loss < 0.2 && last.train_accuracy == 1.0,
        "{last:?}"
    );
}

#[test]
fn retraining_reports_what_was_measured() {
    let pipeline = RetrainingPipeline::new(ModelConfig {
        epochs: 40,
        learning_rate: 0.1,
        ..ModelConfig::default()
    });
    let version = pipeline.retrain("2", &labeled(60));
    assert_eq!(version.metrics.accuracy, 1.0, "{:?}", version.metrics);
    let nothing = pipeline.retrain("3", &[]);
    assert_eq!(nothing.metrics.accuracy, 0.0, "{:?}", nothing.metrics);
}

#[test]
fn an_ab_test_without_outcomes_has_no_winner() {
    let manager = ABTestManager::new();
    manager.start_test("t", "a", "b", 0.5);
    let results = manager.end_test("t");
    assert_eq!(results.model_a_samples, 0);
    assert_eq!(results.winner, None);
    assert_eq!(results.p_value, 1.0);
}

#[test]
fn a_tiny_memory_limit_is_enforced() {
    let old = statute("law", "Old");
    let mut new = statute("law", "New");
    for value in 0..200 {
        new.preconditions
            .push(age(ComparisonOp::GreaterOrEqual, value));
    }
    let result = MemoryEfficientDiffer::new()
        .with_max_memory(64)
        .diff(&old, &new);
    assert!(result.is_err(), "{:?}", result.map(|d| d.changes.len()));
}

#[test]
fn a_pooled_diff_returns_its_buffer() {
    let pool = Arc::new(MemoryPool::new());
    let differ = PooledStreamingDiffer::with_pool(pool.clone());
    differ
        .diff(&statute("law", "Old"), &statute("law", "New"))
        .expect("diff");
    assert_eq!(pool.pool_size(), 1);
    let buffer = pool.acquire_buffer();
    assert!(buffer.is_empty() && buffer.capacity() > 0);
}
