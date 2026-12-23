use super::*;
use crate::{ComparisonOp, CrossJurisdictionAnalyzer, Effect, EffectType};

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

fn has(k: &str) -> Condition {
    Condition::has_attribute(k)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn statute(id: &str, jurisdiction: &str, effect: Effect, conditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, effect).with_jurisdiction(jurisdiction);
    for c in conditions {
        s = s.with_precondition(c);
    }
    s
}

#[test]
fn different_laws_no_longer_score_one() {
    // 0.1.6 compared effect type, precondition count and applies_to only:
    // these two scored 1.0.
    let a = statute(
        "a",
        "US",
        Effect::grant("Benefit"),
        vec![age(ComparisonOp::GreaterOrEqual, 21)],
    );
    let b = statute("b", "CA", Effect::grant("Benefit"), vec![has("citizen")]);
    let analyzer = CrossJurisdictionAnalyzer::new();
    let score = analyzer.calculate_similarity(&a, &b);
    // 0.3 (same effect) + 0.5 * 0 (conditions) + 0.2 (no entity types on either side)
    assert!(close(score, 0.5), "{score}");
    assert!(score < 0.7);
    assert!(analyzer.find_equivalents(&a, &[b]).is_empty());
}

#[test]
fn equal_content_scores_one_and_close_thresholds_score_high() {
    let a = statute(
        "a",
        "US",
        Effect::grant("Benefit"),
        vec![age(ComparisonOp::GreaterOrEqual, 21)],
    );
    let same = statute(
        "b",
        "CA",
        Effect::grant("Benefit"),
        vec![age(ComparisonOp::GreaterOrEqual, 21)],
    );
    let analyzer = CrossJurisdictionAnalyzer::new();
    assert!(close(analyzer.calculate_similarity(&a, &same), 1.0));
    assert_eq!(
        analyzer
            .find_equivalents(&a, std::slice::from_ref(&same))
            .len(),
        1
    );
    let near = statute(
        "c",
        "UK",
        Effect::grant("Benefit"),
        vec![age(ComparisonOp::GreaterOrEqual, 18)],
    );
    // closeness 1 - 3/21 = 6/7
    assert!(close(
        analyzer.calculate_similarity(&a, &near),
        0.3 + 0.5 * (6.0 / 7.0) + 0.2
    ));
    assert_eq!(analyzer.find_equivalents(&a, &[near]).len(), 1);
    let far = statute(
        "d",
        "FR",
        Effect::grant("Benefit"),
        vec![age(ComparisonOp::GreaterOrEqual, 65)],
    );
    // closeness 1 - 44/65
    assert!(close(
        analyzer.calculate_similarity(&a, &far),
        0.5 + 0.5 * (21.0 / 65.0)
    ));
    assert!(analyzer.find_equivalents(&a, &[far]).is_empty());
}

#[test]
fn effect_type_and_text_matter() {
    let g = statute("a", "US", Effect::grant("Pay tax credit"), vec![]);
    let r = statute(
        "b",
        "CA",
        Effect::new(EffectType::Revoke, "Pay tax credit"),
        vec![],
    );
    // No effect credit (0.3 lost), empty conditions equal (0.5), entities (0.2).
    assert!(close(statute_similarity(&g, &r), 0.7));
    // Same type, partly overlapping text: TF-IDF cosine over the two
    // descriptions, 0.70929... (python reference).
    let partial = statute("c", "CA", Effect::grant("tax credit"), vec![]);
    let reference = 2.0 / (((1.405_465_108_108_164_4_f64.powi(2)) + 2.0).sqrt() * 2.0_f64.sqrt());
    assert!(close(
        statute_similarity(&g, &partial),
        0.7 + 0.3 * reference
    ));
    assert!(close(text_similarity("", ""), 1.0));
    assert!(close(text_similarity("", "x"), 0.0));
    assert!(close(text_similarity("Tax  CREDIT", "tax credit"), 1.0));
}

#[test]
fn applies_to_is_a_caseless_jaccard() {
    let mut a = statute("a", "US", Effect::grant("g"), vec![]);
    let mut b = statute("b", "CA", Effect::grant("g"), vec![]);
    a.applies_to = vec!["Citizen".into(), "Resident".into()];
    b.applies_to = vec!["citizen".into(), "Visitor".into()];
    // intersection 1 / union 3
    assert!(close(statute_similarity(&a, &b), 0.3 + 0.5 + 0.2 / 3.0));
    b.applies_to.clear();
    assert!(close(statute_similarity(&a, &b), 0.8));
}

#[test]
fn condition_trees_are_compared_structurally() {
    let x = Condition::And(
        Box::new(age(ComparisonOp::GreaterOrEqual, 21)),
        Box::new(has("x")),
    );
    let swapped = Condition::And(
        Box::new(has("x")),
        Box::new(age(ComparisonOp::GreaterOrEqual, 21)),
    );
    assert!(close(condition_similarity(&x, &swapped), 1.0));
    // A composite compared with one of its operands: half.
    assert!(close(
        condition_similarity(&x, &age(ComparisonOp::GreaterOrEqual, 21)),
        0.5
    ));
    assert!(close(
        condition_similarity(&age(ComparisonOp::GreaterOrEqual, 21), &x),
        0.5
    ));
    // And vs Or, and different kinds: 0.
    let or = Condition::Or(
        Box::new(age(ComparisonOp::GreaterOrEqual, 21)),
        Box::new(has("x")),
    );
    assert!(close(condition_similarity(&x, &or), 0.0));
    assert!(close(
        condition_similarity(&age(ComparisonOp::GreaterOrEqual, 21), &has("age")),
        0.0
    ));
    // Same quantity, other operator: half the closeness.
    assert!(close(
        condition_similarity(
            &age(ComparisonOp::GreaterOrEqual, 20),
            &age(ComparisonOp::LessThan, 10)
        ),
        0.5 * 0.5
    ));
    // Not looks through.
    let n = Condition::Not(Box::new(has("a")));
    assert!(close(
        condition_similarity(&n, &Condition::Not(Box::new(has("a")))),
        1.0
    ));
    assert!(close(
        condition_similarity(&n, &Condition::Not(Box::new(has("b")))),
        0.0
    ));
    // Attribute keys: partial credit by key similarity ("student" vs "student_id").
    let s = condition_similarity(&has("student"), &has("student_id"));
    assert!(s > 0.0 && s < 0.5, "{s}");
    let eq1 = Condition::AttributeEquals {
        key: "k".into(),
        value: "v".into(),
    };
    let eq2 = Condition::AttributeEquals {
        key: "k".into(),
        value: "w".into(),
    };
    assert!(close(condition_similarity(&eq1, &eq2), 0.5 * 0.3));
}

#[test]
fn precondition_lists_are_matched_one_to_one() {
    let a = vec![age(ComparisonOp::GreaterOrEqual, 21), has("a")];
    assert!(close(precondition_similarity(&a, &a), 1.0));
    assert!(close(precondition_similarity(&a, &a[..1]), 0.5));
    assert!(close(precondition_similarity(&[], &[]), 1.0));
    assert!(close(precondition_similarity(&a, &[]), 0.0));
    // One condition cannot match two.
    let dup = vec![
        age(ComparisonOp::GreaterOrEqual, 21),
        age(ComparisonOp::GreaterOrEqual, 21),
    ];
    assert!(close(precondition_similarity(&dup, &a[..1]), 0.5));
}

#[test]
fn deep_trees_do_not_overflow() {
    let mut a = has("x");
    let mut b = has("y");
    for _ in 0..500 {
        a = Condition::Not(Box::new(a));
        b = Condition::Not(Box::new(b));
    }
    assert_eq!(condition_similarity(&a, &b), 0.0);
    assert_eq!(condition_similarity(&a, &a.clone()), 1.0);
}
