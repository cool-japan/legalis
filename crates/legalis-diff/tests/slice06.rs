//! Cross-jurisdiction comparison, legal-domain analysis, model training and
//! A/B tests, streaming diffs and seasonality. Expected numbers were computed
//! by hand or with Python.

use chrono::{TimeZone, Utc};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use legalis_diff::cross_jurisdiction::{
    AlignmentOptions, Jurisdiction, JurisdictionalStatute, LegalSystem, NormalizationStrategy,
    align_multilingual_statute, align_translations, compare_treaty_coverage, normalize_with_report,
};
use legalis_diff::diff;
use legalis_diff::legal_domain::{
    CrossReferenceTarget, analyze_defined_terms_in, citations_in, find_cross_references,
};
use legalis_diff::ml::{DiffMLModel, LabeledDiff};
use legalis_diff::ml_advanced::{ABArm, ABTestManager, ModelConfig, ModelTrainer};
use legalis_diff::streaming::{IncrementalUpdater, StreamingDiffer};
use legalis_diff::timeseries::{TimestampedDiff, analyze_seasonality, analyze_time_series};
use proptest::prelude::*;
use std::collections::HashMap;
use std::ops::ControlFlow;

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn age(value: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    }
}

#[test]
fn normalization_reports_what_it_replaced_and_leaves_other_languages() {
    let mut source = statute("law", "Tort of a PLAINTIFF").with_precondition(Condition::Not(
        Box::new(Condition::HasAttribute {
            key: "tort_claim".into(),
        }),
    ));
    source.discretion_logic = Some("retort and tortious".into());
    let us = Jurisdiction::new("US", LegalSystem::CommonLaw);
    let english = JurisdictionalStatute::new(source.clone(), us.clone(), "en-US");
    let (normalized, report) = normalize_with_report(&english, NormalizationStrategy::CivilLaw);
    assert_eq!(normalized.statute.title, "Delict of a CLAIMANT");
    assert_eq!(
        normalized.statute.preconditions[0],
        Condition::Not(Box::new(Condition::HasAttribute {
            key: "delict_claim".into()
        }))
    );
    assert_eq!(
        normalized.statute.discretion_logic.as_deref(),
        Some("retort and tortious")
    );
    assert_eq!(report.mappings.len(), 3, "{report:?}");

    let japanese = JurisdictionalStatute::new(source, us, "ja");
    let (same, report) = normalize_with_report(&japanese, NormalizationStrategy::CivilLaw);
    assert_eq!(same.statute.title, japanese.statute.title);
    assert_eq!(report.unsupported_language.as_deref(), Some("ja"));
}

#[test]
fn treaty_coverage_is_counted_against_the_articles() {
    let ids = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
    let us = Jurisdiction::new("US", LegalSystem::CommonLaw);
    let fr = Jurisdiction::new("FR", LegalSystem::CivilLaw);
    let articles = ids(&["1", "2", "3", "4"]);
    let result = compare_treaty_coverage(
        "t",
        &articles,
        &[(us.clone(), ids(&["1", "2", "4"])), (fr, ids(&[]))],
    )
    .expect("comparable");
    assert_eq!(result.coverage["US"], 0.75);
    assert_eq!(result.coverage["FR"], 0.0);
    assert_eq!(result.comparison.compliance_level, 0.375);
    for bad in [
        compare_treaty_coverage("t", &articles, &[]),
        compare_treaty_coverage("t", &[], &[(us.clone(), vec![])]),
        compare_treaty_coverage("t", &articles, &[(us.clone(), ids(&["9"]))]),
        compare_treaty_coverage("t", &articles, &[(us.clone(), vec![]), (us, vec![])]),
    ] {
        assert!(bad.is_err());
    }
}

#[test]
fn sentences_are_aligned_and_a_missing_english_text_gives_no_score() {
    let texts = HashMap::from([
        (
            "en".to_string(),
            "The applicant must be an adult. The benefit is paid monthly.".to_string(),
        ),
        (
            "de".to_string(),
            "Der Antragsteller muss volljährig sein. Die Leistung wird monatlich bezahlt."
                .to_string(),
        ),
    ]);
    let aligned = align_translations("en", &texts, &AlignmentOptions::default()).expect("aligned");
    let german = &aligned["de"];
    assert_eq!(german.pairs.len(), 2);
    assert!(german.confidence > 0.3, "{german:?}");

    let without = HashMap::from([("de".to_string(), "Ein Satz.".to_string())]);
    assert!(align_translations("en", &without, &AlignmentOptions::default()).is_err());
    assert!(
        align_multilingual_statute("law", without)
            .confidence_scores
            .is_empty()
    );
    let bad = AlignmentOptions::default().with_length_ratio(0.0);
    assert!(align_translations("en", &texts, &bad).is_err());
}

#[test]
fn a_changed_term_used_in_two_clauses_has_two_references() {
    let version = |definition: &str| {
        let mut law = statute("law", &format!("\"Resident\" means {definition}."));
        law.discretion_logic = Some("Weigh the Resident status".into());
        law.effect = Effect::new(EffectType::Grant, "Paid to each resident");
        law
    };
    let analysis = analyze_defined_terms_in(&version("a person"), &version("a citizen"));
    assert_eq!(analysis.affected_terms.len(), 1);
    assert_eq!(
        analysis.affected_terms[0].references,
        ["effect", "discretion logic"]
    );
}

#[test]
fn references_to_a_section_are_found_in_every_part_of_a_statute() {
    let mut citing = statute("b", "Other");
    citing.exceptions.push(StatuteException::new(
        "e",
        "Cases under 26 U.S.C. § 501(c)",
        age(1),
    ));
    let mut derived = statute("c", "Other");
    derived.derives_from.push("law-a".into());
    let unrelated = statute("d", "26 U.S.C. § 5011 and law-a2");
    let target = CrossReferenceTarget {
        statute_id: "law-a".into(),
        sections: vec!["26 U.S.C. § 501".into()],
    };
    let found = find_cross_references(&target, &[citing, derived, unrelated]);
    let ids: Vec<_> = found.iter().map(|r| r.statute_id.as_str()).collect();
    assert_eq!(ids, ["b", "c"]);
    assert_eq!(found[0].references, ["26 U.S.C. § 501(c)"]);
}

fn labeled(count: usize) -> Vec<LabeledDiff> {
    (0..count)
        .map(|i| {
            let breaking = i % 2 == 0;
            let old = statute("law", "Old");
            let mut new = statute("law", "New");
            if breaking {
                new.effect = Effect::new(EffectType::Revoke, "Gone");
            } else if i % 4 == 1 {
                new.preconditions.push(age(18));
            }
            LabeledDiff {
                diff: diff(&old, &new).expect("same id"),
                is_breaking: breaking,
                is_major: i % 4 == 1,
            }
        })
        .collect()
}

fn config() -> ModelConfig {
    ModelConfig {
        epochs: 60,
        learning_rate: 0.2,
        batch_size: 8,
        ..ModelConfig::default()
    }
}

fn distance(a: &DiffMLModel, b: &DiffMLModel) -> f64 {
    a.feature_weights
        .iter()
        .filter(|(name, _)| name.starts_with('@'))
        .map(|(name, w)| (w - b.feature_weights.get(name).copied().unwrap_or(0.0)).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[test]
fn a_fitted_model_classifies_what_it_learned_and_is_reproducible() {
    let data = labeled(80);
    let trainer = ModelTrainer::new(config()).with_seed(3);
    let (model, history) = trainer.try_train_from_scratch("1", &data).expect("fitted");
    for example in &data {
        let classified = model.classify(&example.diff);
        let breaking = matches!(
            classified.category,
            legalis_diff::ml::ChangeCategory::Breaking
        );
        assert_eq!(breaking, example.is_breaking);
        let major = matches!(classified.category, legalis_diff::ml::ChangeCategory::Major);
        assert_eq!(major, example.is_major);
        assert!(classified.confidence > 0.5);
    }
    assert!(history[history.len() - 1].train_loss < history[0].train_loss);
    let (again, _) = trainer.try_train_from_scratch("1", &data).expect("fitted");
    assert_eq!(again.feature_weights, model.feature_weights);
}

#[test]
fn transfer_learning_starts_at_the_base_and_is_held_there_by_the_prior() {
    let (base, _) = ModelTrainer::new(config())
        .try_train_from_scratch("1", &labeled(80))
        .expect("base");
    // The same diffs with the labels turned round pull the other way.
    let turned: Vec<LabeledDiff> = labeled(80)
        .into_iter()
        .map(|mut e| {
            e.is_breaking = !e.is_breaking;
            e.is_major = false;
            e
        })
        .collect();
    let tuned = |strength: f64| {
        ModelTrainer::new(config())
            .with_transfer_strength(strength)
            .try_transfer_learn(&base, &turned)
            .expect("tuned")
            .0
    };
    let (held, free) = (tuned(10.0), tuned(0.0));
    assert!(
        distance(&held, &base) * 3.0 < distance(&free, &base),
        "{} {}",
        distance(&held, &base),
        distance(&free, &base)
    );

    // A model that could fit no classifier (one class only) keeps just the
    // means of the features and cannot be a base.
    let mut averaged = DiffMLModel::new("old");
    let one_class: Vec<LabeledDiff> = labeled(4)
        .into_iter()
        .filter(|e| !e.is_breaking && !e.is_major)
        .collect();
    averaged.train(&one_class);
    let trainer = ModelTrainer::new(config());
    assert!(trainer.try_transfer_learn(&averaged, &turned).is_err());
    let (unchanged, history) = trainer.transfer_learn(&averaged, &turned);
    assert_eq!(unchanged.feature_weights, averaged.feature_weights);
    assert!(history.is_empty());
    assert!(trainer.try_train_from_scratch("x", &labeled(1)).is_err());
}

#[test]
fn an_ab_test_compares_the_recorded_outcomes() {
    let manager = ABTestManager::new();
    manager.try_start_test("t", "a", "b", 0.5).expect("started");
    assert!(manager.try_start_test("t", "a", "b", 0.5).is_err());
    assert!(manager.try_start_test("u", "a", "b", 1.5).is_err());
    assert!(manager.try_end_test("t").is_err(), "no outcomes yet");

    // 200 outcomes per arm, 150 right in A and 172 right in B.
    let mut counts = [0usize; 2];
    let mut request = 0;
    while counts != [200, 200] {
        request += 1;
        let id = format!("request-{request}");
        let arm = manager.assign("t", &id).expect("active");
        assert_eq!(manager.assign("t", &id).expect("active"), arm);
        let index = usize::from(arm == ABArm::B);
        if counts[index] == 200 {
            continue;
        }
        let right = counts[index] < [150, 172][index];
        let actual = counts[index] % 2 == 0;
        let score = if actual == right { 0.9 } else { 0.1 };
        assert_eq!(
            manager
                .record_outcome("t", &id, score, actual)
                .expect("new"),
            arm
        );
        assert!(manager.record_outcome("t", &id, score, actual).is_err());
        counts[index] += 1;
    }
    let results = manager.try_end_test("t").expect("comparable");
    assert_eq!(
        (results.model_a_samples, results.model_b_samples),
        (200, 200)
    );
    assert_eq!(results.model_a_metrics.accuracy, 0.75);
    assert_eq!(results.model_b_metrics.accuracy, 0.86);
    // z = 2.7763706; Python: math.erfc(z / math.sqrt(2)).
    assert!((results.p_value - 0.005_496_950_875_499_8).abs() < 1e-12);
    assert_eq!(results.winner.as_deref(), Some("B"));
    assert!(manager.assign("t", "late").is_err(), "the test is over");
}

#[test]
fn batches_are_bounded_and_the_consumer_can_stop() {
    let old = statute("law", "Old");
    let mut new = statute("law", "New");
    new.preconditions.extend((0..50).map(age));
    let differ = StreamingDiffer::new().with_buffer_size(8);
    let mut seen = Vec::new();
    let summary = differ
        .stream_changes(&old, &new, |batch| {
            seen.push(batch.len());
            ControlFlow::Break(())
        })
        .expect("streamed");
    assert_eq!((seen, summary.changes, summary.stopped), (vec![8], 8, true));

    let mut all = Vec::new();
    let summary = differ
        .stream_changes(&old, &new, |batch| {
            assert!(batch.len() <= 8);
            all.extend_from_slice(batch);
            ControlFlow::Continue(())
        })
        .expect("streamed");
    let full = diff(&old, &new).expect("same id");
    assert_eq!(json(&all), json(&full.changes));
    assert_eq!(json(&summary.impact), json(&full.impact));
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("serializable")
}

#[test]
fn only_changed_fields_are_compared_again() {
    let old = statute("law", "Old").with_precondition(age(18));
    let mut new = old.clone();
    new.title = "New".into();
    let mut updater = IncrementalUpdater::new();
    updater.update(&old, &new).expect("diff");
    assert_eq!(updater.fields_compared(), 10);
    assert_eq!(updater.take_queued_changes().len(), 1);
    new.jurisdiction = Some("US".into());
    let second = updater.update(&old, &new).expect("diff");
    assert_eq!(updater.fields_compared(), 11);
    assert_eq!(updater.queued_changes(), 1);
    assert_eq!(json(&second), json(&diff(&old, &new).expect("same id")));
}

fn arbitrary_statute() -> impl Strategy<Value = Statute> {
    (
        "[ab]{0,2}",
        prop::collection::vec(0u32..4, 0..4),
        prop::option::of("[xy]"),
        1u32..3,
        prop::option::of("[UD]"),
        prop::collection::vec("[pq]", 0..3),
        prop::collection::vec(0u32..3, 0..3),
    )
        .prop_map(
            |(title, ages, logic, version, jurisdiction, applies_to, exceptions)| {
                let mut law = statute("law", &title);
                law.preconditions = ages.into_iter().map(age).collect();
                law.discretion_logic = logic;
                law.version = version;
                law.jurisdiction = jurisdiction;
                law.applies_to = applies_to;
                law.exceptions = exceptions
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| StatuteException::new(i.to_string(), "e", age(v)))
                    .collect();
                law
            },
        )
}

proptest! {
    #[test]
    fn an_update_equals_a_full_diff(
        versions in prop::collection::vec(arbitrary_statute(), 2..6),
    ) {
        let mut updater = IncrementalUpdater::new();
        for pair in versions.windows(2) {
            let updated = updater.update(&pair[0], &pair[1]).expect("diff");
            prop_assert_eq!(json(&updated), json(&diff(&pair[0], &pair[1]).expect("diff")));
        }
    }

    #[test]
    fn no_text_makes_the_analysis_panic(text in "(\\PC|§|第|条|\"|“|U\\.S\\.C\\.| |\\.){0,60}") {
        let _ = citations_in(&text);
        let old = statute("law", "x");
        let new = statute("law", &text);
        let _ = analyze_defined_terms_in(&old, &new);
        let source = JurisdictionalStatute::new(
            new,
            Jurisdiction::new("US", LegalSystem::CommonLaw),
            "en",
        );
        let _ = normalize_with_report(&source, NormalizationStrategy::International);
        let texts = HashMap::from([("en".to_string(), text.clone()), ("x".to_string(), text)]);
        let _ = align_translations("en", &texts, &AlignmentOptions::default());
    }
}

fn event(year: i32, month: u32, day: u32) -> TimestampedDiff {
    let change = diff(&statute("law", "a"), &statute("law", "b")).expect("same id");
    let at = Utc
        .with_ymd_and_hms(year, month, day, 0, 0, 0)
        .single()
        .expect("date");
    TimestampedDiff::with_timestamp(change, at)
}

#[test]
fn a_yearly_peak_is_found() {
    let history: Vec<_> = (2020..2023).map(|y| event(y, 1, 10)).collect();
    let report = analyze_seasonality(&history).expect("long enough");
    assert_eq!((report.months, report.events), (25, 3));
    assert_eq!(report.period_months, Some(12));
    // January is covered 3 times in 25 months: (3 - 0.36)^2 / 0.36 + 11 * 0.24.
    assert!((report.chi_square - 22.0).abs() < 1e-9);
    assert!(report.p_value < 0.05 && !report.expected_counts_sufficient);

    let even: Vec<_> = (0..48)
        .map(|i| event(2020 + i / 12, 1 + (i % 12) as u32, 1))
        .collect();
    let report = analyze_seasonality(&even).expect("long enough");
    assert_eq!(report.chi_square, 0.0);
    assert_eq!(report.p_value, 1.0);
    assert_eq!(report.period_months, None);
    assert!(analyze_seasonality(&history[..2]).is_err());
    assert!(analyze_seasonality(&[]).is_err());
}

#[test]
fn the_trend_is_the_least_squares_slope() {
    // Daily counts 1, 0, 0, 3: slope (-1.5 + 1.5 * 3) / 5.
    let history = [
        event(2026, 1, 1),
        event(2026, 1, 4),
        event(2026, 1, 4),
        event(2026, 1, 4),
    ];
    let stats = analyze_time_series(&history);
    assert!(
        (stats.trend_slope - 0.6).abs() < 1e-12,
        "{}",
        stats.trend_slope
    );
    let falling = [event(2026, 1, 1), event(2026, 1, 1), event(2026, 1, 4)];
    assert!(analyze_time_series(&falling).trend_slope < 0.0);
}

#[test]
fn values_that_are_not_a_number_survive_json() {
    use legalis_diff::cross_jurisdiction::TreatyComparison;
    use legalis_diff::ml_advanced::{ABTestResults, PerformanceMetrics, TrainingHistory};

    let comparison = TreatyComparison {
        treaty_id: "t".into(),
        jurisdictions: Vec::new(),
        variations: HashMap::new(),
        compliance_level: f64::NAN,
    };
    let back: TreatyComparison = round_trip(&comparison);
    assert!(back.compliance_level.is_nan());
    let old = r#"{"treaty_id":"t","jurisdictions":[],"variations":{},"compliance_level":0.5}"#;
    let old: TreatyComparison = serde_json::from_str(old).expect("0.1.6 form");
    assert_eq!(old.compliance_level, 0.5);

    let without_validation = ModelTrainer::new(ModelConfig {
        validation_split: 0.0,
        ..config()
    });
    let (_, history) = without_validation
        .try_train_from_scratch("1", &labeled(8))
        .expect("fitted");
    let back: TrainingHistory = round_trip(&history[0]);
    assert!(back.val_loss.is_nan() && back.val_accuracy.is_nan());

    let manager = ABTestManager::new();
    manager.try_start_test("t", "a", "b", 1.0).expect("started");
    manager.record_outcome("t", "r", 0.9, true).expect("new");
    let results: ABTestResults = round_trip(&manager.end_test("t"));
    assert!(results.model_a_metrics.auc_roc.is_nan());
    let old = r#"{"accuracy":1.0,"precision":1.0,"recall":1.0,"f1_score":1.0,"auc_roc":0.5}"#;
    let old: PerformanceMetrics = serde_json::from_str(old).expect("0.1.6 form");
    assert_eq!(old.auc_roc, 0.5);
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    let text = serde_json::to_string(value).expect("serializable");
    serde_json::from_str(&text).expect("readable")
}

#[test]
fn citations_of_another_kind_or_of_the_own_statute_are_no_references() {
    let target = CrossReferenceTarget {
        statute_id: "law-a".into(),
        sections: vec!["§ 5".into(), "第1条".into()],
    };
    let found = find_cross_references(
        &target,
        &[
            statute("b", "Article 5 of law-a"),
            statute("c", "As § 5 says"),
            statute("d", "law-a, Sec. 5"),
        ],
    );
    let by_id: Vec<_> = found
        .iter()
        .map(|r| (r.statute_id.as_str(), r.references.len()))
        .collect();
    assert_eq!(by_id, [("b", 1), ("d", 2)], "{found:?}");
    let japanese = find_cross_references(
        &target,
        &[
            statute("e", "law-a 第1条第3項"),
            statute("f", "law-a 第1条の2"),
        ],
    );
    assert_eq!(japanese[0].references, ["law-a", "第1条第3項"]);
    assert_eq!(japanese[1].references, ["law-a"]);
}

#[test]
fn names_of_variants_are_not_uses_of_a_term() {
    let old = statute("law", "\"Grant\" means a gift. \"State\" means a Land.");
    let mut new = statute("law", "\"Grant\" means a loan. \"State\" means a region.");
    new.effect = Effect::new(EffectType::Grant, "Money");
    let mut old_effect = old.clone();
    old_effect.effect = Effect::new(EffectType::Obligation, "Money");
    new.preconditions.push(Condition::Geographic {
        region_type: legalis_core::RegionType::State,
        region_id: "BY".into(),
    });
    let analysis =
        legalis_diff::legal_domain::analyze_defined_terms(&diff(&old_effect, &new).expect("id"));
    assert_eq!(analysis.modified_terms.len(), 2);
    assert!(analysis.affected_terms.is_empty(), "{analysis:?}");
    let whole = analyze_defined_terms_in(&old_effect, &new);
    assert!(whole.affected_terms.is_empty(), "{whole:?}");
}

#[test]
fn phrases_that_only_look_like_terms_stay() {
    let text = "The Attorney General holds a power of attorney and a security deposit; \
                a benefits claimant is free of involuntary servitude.";
    let source = JurisdictionalStatute::new(
        statute("law", text),
        Jurisdiction::new("US", LegalSystem::CommonLaw),
        "en",
    );
    for strategy in [
        NormalizationStrategy::CommonLaw,
        NormalizationStrategy::International,
    ] {
        let (normalized, _) = normalize_with_report(&source, strategy);
        assert_eq!(normalized.statute.title, text, "{strategy:?}");
    }
}

#[test]
fn an_auto_merge_reports_differing_effects_and_a_session_combines_preconditions() {
    use legalis_diff::merge::{
        ConflictResolution, ConflictType, MergeStrategy, auto_merge, interactive_merge_start,
    };
    let ours = statute("law", "T");
    let mut theirs = ours.clone();
    theirs.effect = Effect::new(EffectType::Revoke, "Gone");
    let merged = auto_merge(&ours, &theirs, MergeStrategy::Strict).expect("merged");
    assert!(matches!(
        merged.conflicts[0].conflict_type,
        ConflictType::EffectConflict
    ));

    let base = statute("law", "T").with_precondition(age(18));
    let (mut ours, mut theirs) = (base.clone(), base.clone());
    ours.preconditions[0] = age(20);
    theirs.preconditions[0] = age(21);
    let mut session = interactive_merge_start(&base, &ours, &theirs).expect("start");
    session.resolve_current(ConflictResolution::Combined);
    let merged = session.finalize().expect("complete");
    assert_eq!(merged.statute.preconditions, vec![age(20), age(21)]);
}
