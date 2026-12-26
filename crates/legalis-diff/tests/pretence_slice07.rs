//! Behaviour that 0.1.6 only pretended to have (slice 07 of the 0.1.7
//! hardening). Every test here uses the API of 0.1.6; the ones that are not
//! guards of what earlier work already made real failed on the code before.
#![allow(deprecated)]

use chrono::{TimeZone, Utc};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_diff::adaptive::{AdaptiveDiffer, DiffStrategy, benchmark_algorithms};
use legalis_diff::algorithms::{myers_diff, patience_diff};
use legalis_diff::compliance::{BreakingChangeType, analyze_regulatory_impact};
use legalis_diff::dsl::{self, Action, Operator, RuleBuilder, RuleEngine};
use legalis_diff::legislative_history::{
    Bill, Chamber, Debate, LegislativeHistory, Position, Statement, analyze_intent,
};
use legalis_diff::machine_readable::{to_json_merge_patch, to_json_patch};
use legalis_diff::ml::{DiffMLModel, LabeledDiff};
use legalis_diff::optimization::{DiffCache, PrecompiledDiffMetadata};
use legalis_diff::patterns::analyze_patterns;
use legalis_diff::scripting::ScriptEngine;
use legalis_diff::{ChangeType, detailed_summary, diff};

fn age(value: u32) -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, value)
}

fn statute(conditions: &[Condition]) -> Statute {
    conditions.iter().fold(
        Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit")),
        |statute, condition| statute.with_precondition(condition.clone()),
    )
}

#[test]
fn myers_accepts_two_empty_lists() {
    let result = myers_diff::<u8>(&[], &[]);
    assert!(result.ops.is_empty());
    assert_eq!(result.edit_distance, 0);
}

#[test]
fn patience_anchors_only_on_unique_elements() {
    // "a" is the only element unique in both, so it is the only anchor and the
    // braces around it cannot all be kept.
    let old = ["a", "{", "{", "{"];
    let new = ["{", "{", "{", "a"];
    assert_eq!(patience_diff(&old, &new).edit_distance, 6);
    assert_eq!(myers_diff(&old, &new).edit_distance, 2);
}

#[test]
fn an_insertion_at_the_front_is_one_addition() {
    let old = statute(&[age(18), age(70)]);
    let new = statute(&[
        Condition::income(ComparisonOp::LessThan, 5),
        age(18),
        age(70),
    ]);
    let result = AdaptiveDiffer::new().diff(&old, &new).expect("same id");
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].change_type, ChangeType::Added);
}

#[test]
fn the_strategy_decides_the_alignment() {
    let x = Condition::income(ComparisonOp::LessThan, 5);
    let old = statute(&[age(18), x.clone(), x.clone(), x.clone()]);
    let new = statute(&[x.clone(), x.clone(), x, age(18)]);
    let reordered = |strategy| {
        AdaptiveDiffer::new()
            .with_strategy(strategy)
            .diff(&old, &new)
            .expect("same id")
            .changes
            .len()
    };
    // Myers keeps the three equal conditions, Patience the unique one.
    assert_eq!(reordered(DiffStrategy::Myers), 1);
    assert_eq!(reordered(DiffStrategy::Patience), 3);
}

#[test]
fn a_cached_differ_sees_an_edited_version() {
    let differ = AdaptiveDiffer::with_cache();
    let old = statute(&[age(18)]);
    let first = differ.diff(&old, &statute(&[age(18)])).expect("same id");
    assert!(first.changes.is_empty());
    let second = differ.diff(&old, &statute(&[age(21)])).expect("same id");
    assert_eq!(second.changes.len(), 1);
}

#[test]
fn both_algorithms_are_measured() {
    let metrics = benchmark_algorithms(&statute(&[age(18)]), &statute(&[age(21)]));
    assert_eq!(metrics.len(), 2);
    assert!(metrics.iter().all(|m| m.change_count == 1 && m.time_us > 0));
}

#[test]
fn an_effect_edit_is_not_served_from_the_cache() {
    let mut cache = DiffCache::new(8);
    let old = statute(&[]);
    cache.get_or_compute(&old, &old, diff).expect("same id");
    let mut new = old.clone();
    new.effect = Effect::new(EffectType::Revoke, "Revoked");
    let second = cache.get_or_compute(&old, &new, diff).expect("same id");
    assert_eq!(second.changes.len(), 1);
    assert_eq!(cache.stats().misses, 2);
}

#[test]
fn edited_content_invalidates_precompiled_metadata() {
    let old = statute(&[age(18)]);
    let metadata = PrecompiledDiffMetadata::compile(&old);
    assert!(metadata.is_valid_for(&old));
    assert!(!metadata.is_valid_for(&statute(&[age(21)])));
}

fn labeled(new: &Statute, is_breaking: bool) -> LabeledDiff {
    LabeledDiff {
        diff: diff(&statute(&[age(18)]), new).expect("same id"),
        is_breaking,
        is_major: is_breaking,
    }
}

fn training_data(flip: bool) -> Vec<LabeledDiff> {
    let mut data = Vec::new();
    for i in 0..10 {
        let mut retitled = statute(&[age(18)]);
        retitled.title = format!("Title {i}");
        data.push(labeled(&retitled, flip));
        let mut revoked = statute(&[age(18)]);
        revoked.effect = Effect::new(EffectType::Revoke, format!("Revoked {i}"));
        data.push(labeled(&revoked, !flip));
    }
    data
}

#[test]
fn training_reads_the_labels_and_measures_the_accuracy() {
    let mut model = DiffMLModel::new("1");
    model.train(&training_data(false));
    let mut flipped = DiffMLModel::new("1");
    flipped.train(&training_data(true));
    assert_ne!(model.feature_weights, flipped.feature_weights);
    assert!((model.metadata.accuracy - 1.0).abs() < f64::EPSILON);
}

#[test]
fn patches_carry_typed_values_at_real_pointers() {
    let old = statute(&[age(18)]);
    let mut new = statute(&[age(21)]);
    new.version = 2;
    let result = diff(&old, &new).expect("same id");
    let patch = to_json_patch(&result);
    let condition = patch
        .iter()
        .find(|op| op.path == "/preconditions/0")
        .and_then(|op| op.value.clone())
        .expect("a precondition operation");
    assert_eq!(
        condition,
        serde_json::to_value(age(21)).expect("serializes")
    );
    assert!(patch.iter().any(|op| op.path == "/version"));
    let merge = to_json_merge_patch(&result);
    assert!(!merge.contains_key("precondition_0"));
    assert_eq!(merge.get("version"), Some(&serde_json::json!(2)));
}

#[test]
fn matches_is_a_regular_expression() {
    let mut engine = RuleEngine::new();
    let rule = |id: &str, pattern: &str| {
        RuleBuilder::new(id)
            .when(dsl::Condition::CustomPredicate {
                field: "statute_id".into(),
                operator: Operator::Matches,
                value: pattern.into(),
            })
            .then(Action::Flag {
                severity: "low".into(),
                message: id.into(),
            })
            .build()
    };
    engine.add_rule(rule("anchored", "^la.$"));
    let results = engine.evaluate(&diff(&statute(&[]), &statute(&[])).expect("same id"));
    assert_eq!(results.len(), 1);
}

#[test]
fn a_formula_is_computed() {
    let mut engine = RuleEngine::new();
    engine.add_rule(
        RuleBuilder::new("metric")
            .then(Action::ComputeMetric {
                name: "score".into(),
                formula: "added_count * 2 + 1".into(),
            })
            .build(),
    );
    let result = diff(&statute(&[]), &statute(&[age(18)])).expect("same id");
    assert_eq!(engine.evaluate(&result)[0].metadata["score"], "3");
}

#[test]
fn a_rule_line_that_cannot_be_read_is_an_error() {
    let text = "RULE r\nWHEN Nonsense(1)\nTHEN Flag(severity=\"high\", message=\"m\")";
    assert!(dsl::parse_rule(text).is_err());
}

#[test]
fn a_raised_threshold_is_a_breaking_change() {
    let result = diff(&statute(&[age(18)]), &statute(&[age(21)])).expect("same id");
    let analysis = analyze_regulatory_impact(&result);
    assert!(analysis.has_breaking_changes);
    assert_eq!(
        analysis.breaking_changes[0].change_type,
        BreakingChangeType::EligibilityTightened
    );
    let lowered = diff(&statute(&[age(21)]), &statute(&[age(18)])).expect("same id");
    assert!(!analyze_regulatory_impact(&lowered).has_breaking_changes);
}

#[test]
fn a_restriction_dated_before_its_enactment_is_retroactive() {
    let mut old = statute(&[age(18)]);
    old.temporal_validity.enacted_at = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).single();
    let mut new = statute(&[age(21)]);
    new.temporal_validity.enacted_at = Utc.with_ymd_and_hms(2025, 6, 1, 0, 0, 0).single();
    new.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2025, 1, 1);
    let result = analyze_patterns(&diff(&old, &new).expect("same id"));
    assert!(
        result
            .anti_patterns
            .iter()
            .any(|p| p.id == "retroactive-restriction")
    );
}

#[test]
fn vague_wording_that_appears_is_ambiguous() {
    let old = statute(&[]);
    let new = old
        .clone()
        .with_discretion("Grant where reasonable and appropriate, as deemed fit, and so on");
    let result = analyze_patterns(&diff(&old, &new).expect("same id"));
    assert!(
        result
            .anti_patterns
            .iter()
            .any(|p| p.id == "ambiguous-wording")
    );
}

#[test]
fn the_stated_purpose_is_surfaced() {
    let date = Utc
        .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
        .single()
        .expect("valid");
    let mut history = LegislativeHistory::new("law", Bill::new("HB-1", "A Bill", date));
    history.add_debate(Debate {
        date,
        chamber: Chamber::House,
        statements: vec![Statement {
            speaker: "Member".into(),
            content: "Thank you. The purpose of this bill is to protect tenants from eviction."
                .into(),
            position: Position::For,
        }],
    });
    assert!(analyze_intent(&history).contains("to protect tenants from eviction"));
}

#[test]
fn confidence_follows_what_could_be_read() {
    let result = diff(&statute(&[age(18)]), &statute(&[age(21)])).expect("same id");
    let summary = detailed_summary(&result);
    assert!((summary.change_detection_confidence - 1.0).abs() < f64::EPSILON);
    assert!((summary.impact_assessment_confidence - 1.0).abs() < f64::EPSILON);
    let mut unreadable = result;
    unreadable.changes[0].new_value = Some("something else".into());
    assert!(detailed_summary(&unreadable).impact_assessment_confidence < 0.5);
}

// Guards for items that earlier work had already made real.

#[test]
fn guard_every_field_and_alignment_and_script_confidence() {
    let old = statute(&[age(18), age(70)]);
    let mut new = old.clone();
    new.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2027, 1, 1);
    let result = diff(&old, &new).expect("same id");
    assert_eq!(result.changes.len(), 1);
    assert!(result.impact.severity >= legalis_diff::Severity::Major);
    let prepended = statute(&[
        Condition::income(ComparisonOp::LessThan, 5),
        age(18),
        age(70),
    ]);
    let result = diff(&old, &prepended).expect("same id");
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].change_type, ChangeType::Added);

    let mut engine = ScriptEngine::new();
    engine
        .load_script("s", "fn f(d) { #{ confidence: 0.3 } }")
        .expect("compiles");
    let analysis = engine.execute("s", "f", &result).expect("runs");
    assert!((analysis.confidence - 0.3).abs() < f64::EPSILON);
}
