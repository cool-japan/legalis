use super::*;
use crate::AttributeBasedContext;

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    )
}

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

fn income(op: ComparisonOp, v: u64) -> Condition {
    Condition::income(op, v)
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn outcome(e: &Explanation) -> &str {
    e.metadata.get("outcome").map(String::as_str).unwrap_or("")
}

#[test]
fn and_names_only_the_failing_branch() {
    // 0.1.6: canned "left may have failed / right may have failed" for any And.
    let c = and(
        age(ComparisonOp::GreaterOrEqual, 65),
        income(ComparisonOp::LessThan, 30000),
    );
    let e = CounterfactualExplainer::new()
        .explain_failure_in(&c, &ctx(&[("age", "70"), ("income", "40000")]));
    assert_eq!(outcome(&e), "violated");
    assert_eq!(e.details.len(), 1);
    assert!(e.details[0].contains("income"), "{:?}", e.details);
    // 40000 -> 29999 is a decrease of 10001
    assert!(
        e.details[0].contains("decrease by at least 10001 (to 29999)"),
        "{:?}",
        e.details
    );
    assert!((e.confidence - 1.0).abs() < 1e-12);
}

#[test]
fn threshold_arithmetic_per_operator() {
    let ex = CounterfactualExplainer::new();
    let detail = |c: Condition, a: &str| {
        ex.explain_failure_in(&c, &ctx(&[("age", a)]))
            .details
            .join("|")
    };
    assert!(
        detail(age(ComparisonOp::GreaterOrEqual, 65), "60")
            .contains("increase by at least 5 (to 65)")
    );
    assert!(
        detail(age(ComparisonOp::GreaterThan, 65), "60").contains("increase by at least 6 (to 66)")
    );
    assert!(
        detail(age(ComparisonOp::LessThan, 18), "30").contains("decrease by at least 13 (to 17)")
    );
    assert!(
        detail(age(ComparisonOp::LessOrEqual, 18), "30")
            .contains("decrease by at least 12 (to 18)")
    );
    assert!(detail(age(ComparisonOp::LessThan, 0), "30").contains("cannot be met"));
    assert!(detail(age(ComparisonOp::NotEqual, 30), "30").contains("any other value"));
}

#[test]
fn both_branches_failing_are_both_listed_and_capped() {
    let c = and(
        age(ComparisonOp::GreaterOrEqual, 65),
        income(ComparisonOp::LessThan, 30000),
    );
    let facts = ctx(&[("age", "60"), ("income", "40000")]);
    let e = CounterfactualExplainer::new().explain_failure_in(&c, &facts);
    assert_eq!(e.details.len(), 2);
    let capped = CounterfactualExplainer::new()
        .with_max_suggestions(1)
        .explain_failure_in(&c, &facts);
    assert_eq!(capped.details.len(), 2);
    assert!(capped.details[1].contains("1 more"));
}

#[test]
fn or_lists_alternatives_and_not_names_the_inner_condition() {
    let c = Condition::Or(
        Box::new(age(ComparisonOp::GreaterOrEqual, 65)),
        Box::new(Condition::has_attribute("veteran")),
    );
    let e = CounterfactualExplainer::new().explain_failure_in(&c, &ctx(&[("age", "40")]));
    assert_eq!(e.details.len(), 1);
    assert!(e.details[0].contains("(1)") && e.details[0].contains("(2)"));
    assert!(e.details[0].contains("veteran"));
    let n = Condition::Not(Box::new(Condition::has_attribute("student")));
    let e = CounterfactualExplainer::new().explain_failure_in(&n, &ctx(&[("student", "yes")]));
    assert_eq!(outcome(&e), "violated");
    assert!(e.details[0].contains("must not hold") && e.details[0].contains("student"));
}

#[test]
fn satisfied_and_undetermined_are_not_reported_as_failures() {
    let ex = CounterfactualExplainer::new();
    let c = age(ComparisonOp::GreaterOrEqual, 65);
    let ok = ex.explain_failure_in(&c, &ctx(&[("age", "70")]));
    assert_eq!(outcome(&ok), "satisfied");
    assert!(!ok.text.contains("not met"));
    let unknown = ex.explain_failure_in(&c, &ctx(&[]));
    assert_eq!(outcome(&unknown), "undetermined");
    assert_eq!(unknown.confidence, 0.0);
    assert!(!unknown.details.is_empty());
    // One leaf decided out of two.
    let half = ex.explain_failure_in(&and(c, Condition::has_attribute("x")), &ctx(&[("x", "1")]));
    assert_eq!(outcome(&half), "undetermined");
    assert!((half.confidence - 0.5).abs() < 1e-12);
}

#[test]
fn single_attribute_entry_point_evaluates() {
    let ex = CounterfactualExplainer::new();
    let c = age(ComparisonOp::GreaterOrEqual, 65);
    assert!(ex.explain_failure(&c, "age", "60").text.contains("not met"));
    // 0.1.6 claimed failure here although the condition holds.
    let ok = ex.explain_failure(&c, "age", "70");
    assert_eq!(outcome(&ok), "satisfied");
    assert!(!ok.text.contains("not met"));
}

#[test]
fn trace_agrees_with_evaluate() {
    let conds = [
        age(ComparisonOp::GreaterOrEqual, 18),
        and(
            age(ComparisonOp::GreaterOrEqual, 18),
            Condition::has_attribute("x"),
        ),
        Condition::Or(
            Box::new(age(ComparisonOp::LessThan, 18)),
            Box::new(Condition::has_attribute("x")),
        ),
        Condition::Not(Box::new(Condition::has_attribute("y"))),
    ];
    for facts in [
        ctx(&[("age", "30")]),
        ctx(&[("age", "10"), ("x", "1")]),
        ctx(&[("y", "1")]),
    ] {
        for c in &conds {
            let t = EvaluationTrace::of(c, &facts);
            match c.evaluate(&facts) {
                Ok(true) => assert_eq!(t.verdict, Verdict::Satisfied, "{c}"),
                Ok(false) => assert_eq!(t.verdict, Verdict::Violated, "{c}"),
                Err(_) => {
                    // evaluate short-circuits; the trace may still decide
                    // (Kleene), but never contradicts a decided value.
                }
            }
        }
    }
}

fn senior() -> Statute {
    Statute::new("senior", "Senior Discount", Effect::grant("discount"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 65))
}

fn poor() -> Statute {
    Statute::new("poor", "Low Income", Effect::grant("aid"))
        .with_precondition(age(ComparisonOp::GreaterOrEqual, 18))
        .with_precondition(income(ComparisonOp::LessThan, 30000))
}

#[test]
fn application_difference_is_derived_from_the_facts() {
    let facts = ctx(&[("age", "70"), ("income", "40000")]);
    let e = ContrastiveExplainer::new()
        .explain_application_difference_in(&senior(), &poor(), &facts)
        .unwrap();
    assert_eq!(e.confidence, 1.0);
    let all = e.details.join("\n");
    assert!(
        all.contains("'poor' does not apply: precondition 1 is false"),
        "{all}"
    );
    assert!(all.contains("decrease by at least 10001"), "{all}");
    assert!(all.contains("'senior' precondition 0 holds"), "{all}");
}

#[test]
fn swapped_arguments_are_a_false_premise() {
    // 0.1.6 produced fluent text for any pair.
    let facts = ctx(&[("age", "70"), ("income", "40000")]);
    let r =
        ContrastiveExplainer::new().explain_application_difference_in(&poor(), &senior(), &facts);
    assert!(
        matches!(r, Err(ExplanationError::PremiseFalse { ref statute_id, .. }) if statute_id == "poor")
    );
}

#[test]
fn undecided_facts_are_reported() {
    let r = ContrastiveExplainer::new().explain_application_difference_in(
        &senior(),
        &poor(),
        &ctx(&[("income", "40000")]),
    );
    assert!(matches!(r, Err(ExplanationError::Undetermined { .. })));
}

#[test]
#[allow(deprecated)]
fn factless_contrast_does_not_assert() {
    let e = ContrastiveExplainer::new().explain_application_difference(&senior(), &poor());
    assert_eq!(e.confidence, 0.0);
    assert_eq!(outcome(&e), "unevaluated");
    assert!(e.text.contains("not established"));
}
