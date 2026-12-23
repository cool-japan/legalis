//! Regular-expression `Pattern` conditions and Kleene partial evaluation.

use crate::formal_methods::{FormalExportError, Lean4Exporter, SMTLIBExporter};
use crate::{
    AttributeBasedContext, ComparisonOp, Condition, ConditionError, EvaluationError, PartialBool,
};
use std::collections::HashMap;

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

#[test]
fn pattern_is_a_regular_expression_in_both_engines() {
    // 0.1.6 tested `value.contains(pattern)`: the anchored pattern below
    // never matched anything.
    let postal = Condition::matches_pattern("postcode", r"^\d{3}-\d{4}$");
    let ok = ctx(&[("postcode", "100-0001")]);
    let bad = ctx(&[("postcode", "100-00012")]);
    assert_eq!(postal.evaluate_simple(&ok), Ok(true));
    assert_eq!(postal.evaluate_simple(&bad), Ok(false));
    assert_eq!(postal.evaluate(&ok), Ok(true));
    assert_eq!(postal.evaluate(&bad), Ok(false));
    let not_postal = Condition::not_matches_pattern("postcode", r"^\d{3}-\d{4}$");
    assert_eq!(not_postal.evaluate_simple(&bad), Ok(true));
    // A literal pattern still means substring search.
    let literal = Condition::matches_pattern("city", "kyo");
    assert_eq!(
        literal.evaluate_simple(&ctx(&[("city", "Tokyo")])),
        Ok(true)
    );
}

#[test]
fn an_invalid_pattern_is_an_error_not_a_match() {
    let broken = Condition::matches_pattern("code", "([A-Z]");
    let c = ctx(&[("code", "([A-Z]")]);
    // 0.1.6: true (the text contains the pattern literally).
    assert!(matches!(
        broken.evaluate_simple(&c),
        Err(ConditionError::PatternError { .. })
    ));
    assert!(matches!(
        broken.evaluate(&c),
        Err(EvaluationError::PatternError { .. })
    ));
    // Also under negation.
    let negated = Condition::not_matches_pattern("code", "([A-Z]");
    assert!(negated.evaluate_simple(&c).is_err());
}

#[test]
fn formal_exports_keep_literal_patterns_exact_and_refuse_others() {
    let literal = Condition::matches_pattern("name", "li");
    let regex = Condition::matches_pattern("name", "^li");
    let smt = SMTLIBExporter::new();
    assert!(smt.try_export_condition(&literal).is_ok());
    assert!(matches!(
        smt.try_export_condition(&regex),
        Err(FormalExportError::Unsupported { .. })
    ));
    // Lean: an opaque predicate, never `textContains` with a regex.
    let lean = Lean4Exporter::new().export_condition(&regex);
    assert!(!lean.contains("textContains"), "{lean}");
}

#[test]
fn true_and_unknown_carries_the_unknown_operand() {
    let c = ctx(&[("age", "25")]);
    let age = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let income = Condition::income(ComparisonOp::GreaterOrEqual, 30_000);
    // 0.1.6: Unknown { confidence: 0.5, reason: "AND with unknown operand" }.
    for cond in [
        age.clone().and(income.clone()),
        income.clone().and(age.clone()),
    ] {
        assert_eq!(
            cond.partial_evaluate(&c),
            PartialBool::Unknown {
                confidence: 0.0,
                reason: "income attribute missing".to_string()
            }
        );
    }
    let young = Condition::age(ComparisonOp::LessThan, 18);
    for cond in [
        young.clone().or(income.clone()),
        income.clone().or(young.clone()),
    ] {
        assert_eq!(
            cond.partial_evaluate(&c),
            PartialBool::Unknown {
                confidence: 0.0,
                reason: "income attribute missing".to_string()
            }
        );
    }
    // FALSE AND UNKNOWN is FALSE; TRUE OR UNKNOWN is TRUE.
    assert!(matches!(
        young.clone().and(income.clone()).partial_evaluate(&c),
        PartialBool::False { .. }
    ));
    assert!(matches!(
        age.clone().or(income.clone()).partial_evaluate(&c),
        PartialBool::True { .. }
    ));
    // An evaluation error keeps its message.
    let broken = Condition::matches_pattern("age", "(");
    match broken.partial_evaluate(&c) {
        PartialBool::Unknown { reason, .. } => assert!(reason.contains("Pattern"), "{reason}"),
        other => panic!("expected Unknown, got {other:?}"),
    }
}
