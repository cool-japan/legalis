//! The domain of `Composite` and `Probabilistic` conditions: what
//! `Condition::evaluate` and `Condition::evaluate_simple` accept, and what
//! both answer.
//!
//! Settled in 0.1.7:
//!
//! - `Composite`: at least one weighted condition; every weight finite and
//!   not negative (zero allowed); the sum of all weights finite; the
//!   threshold finite. Otherwise an error before any operand is evaluated.
//!   The score (the weights of the satisfied conditions, summed in order)
//!   reaches the threshold through the crate's tolerant comparison.
//! - `Probabilistic`: probability and threshold finite and in `[0, 1]`,
//!   otherwise an error. It holds when the probability (if its condition
//!   holds) or 0 (if not) reaches the threshold.
//!
//! In 0.1.6 `evaluate_simple` answered `true` for both variants whatever
//! they said, and `evaluate` compared with a raw `>=` and accepted any
//! parameter.

use legalis_core::formats::{JsonLdConverter, XmlConverter};
use legalis_core::{
    AttributeBasedContext, Condition, Effect, Statute, StatuteBuilder, ValidationError,
};
use std::collections::HashMap;

/// A context in which the attributes `present` exist.
fn ctx(present: &[&str]) -> AttributeBasedContext {
    let attributes: HashMap<String, String> = present
        .iter()
        .map(|k| ((*k).to_string(), "yes".to_string()))
        .collect();
    AttributeBasedContext::new(attributes)
}

fn has(k: &str) -> Box<Condition> {
    Box::new(Condition::HasAttribute { key: k.to_string() })
}

/// `evaluate` and `evaluate_simple` of `c` in `context`: both `Ok(b)`
/// (returned), or both an error (`None`). Panics when they disagree.
fn both(c: &Condition, context: &AttributeBasedContext) -> Option<bool> {
    let full = c.evaluate(context);
    let simple = c.evaluate_simple(context);
    match (full, simple) {
        (Ok(a), Ok(b)) => {
            assert_eq!(a, b, "evaluate and evaluate_simple disagree on {c:?}");
            Some(a)
        }
        (Err(_), Err(_)) => None,
        (full, simple) => panic!("{c:?}: evaluate {full:?}, evaluate_simple {simple:?}"),
    }
}

/// The parameters both evaluators refuse.
fn refused() -> Vec<Condition> {
    vec![
        // Composite
        Condition::composite(vec![], 0.0),
        Condition::composite(vec![], 1.0),
        Condition::composite(vec![(-1.0, has("a")), (1.0, has("b"))], 0.5),
        Condition::composite(vec![(f64::INFINITY, has("a"))], 0.5),
        Condition::composite(vec![(f64::NAN, has("a"))], 0.5),
        Condition::composite(vec![(0.5, has("a"))], f64::NAN),
        Condition::composite(vec![(0.5, has("a"))], f64::NEG_INFINITY),
        Condition::composite(vec![(f64::MAX, has("a")), (f64::MAX, has("b"))], 1.0),
        // Probabilistic
        Condition::probabilistic(has("a"), 5.0, 2.0),
        Condition::probabilistic(has("a"), 0.5, -1.0),
        Condition::probabilistic(has("a"), -0.5, 0.0),
        Condition::probabilistic(has("a"), 0.5, 1.5),
        Condition::probabilistic(has("a"), f64::NAN, 0.5),
        Condition::probabilistic(has("a"), 0.5, f64::INFINITY),
    ]
}

/// `evaluate` and `evaluate_simple` of `c` in `context`, as text.
fn answers(c: &Condition, context: &AttributeBasedContext) -> String {
    format!(
        "evaluate {:?}, evaluate_simple {:?}",
        c.evaluate(context),
        c.evaluate_simple(context)
    )
}

#[test]
fn both_evaluators_refuse_parameters_outside_the_domain() {
    // Every case is checked and every one that is not refused by both
    // evaluators is listed.
    let mut accepted = Vec::new();
    for context in [ctx(&[]), ctx(&["a", "b"])] {
        for c in refused() {
            if c.evaluate(&context).is_ok() || c.evaluate_simple(&context).is_ok() {
                accepted.push(format!("{c:?}: {}", answers(&c, &context)));
            }
        }
    }
    assert!(accepted.is_empty(), "accepted:\n{}", accepted.join("\n"));
}

#[test]
fn a_refused_parameter_is_an_error_also_below_a_false_operand() {
    // The refusal does not depend on the operands: an empty Composite is
    // an error even where every operand would be false.
    let c = Condition::Or(
        has("a"),
        Box::new(Condition::probabilistic(has("b"), 5.0, 2.0)),
    );
    assert_eq!(both(&c, &ctx(&[])), None);
    // ... and lazily, like every evaluation error: an operand that is not
    // reached is not evaluated.
    assert_eq!(both(&c, &ctx(&["a"])), Some(true));
}

#[test]
fn composite_answers_agree_and_compare_tolerantly() {
    // 0.7 + 0.1 is 0.7999999999999999 in binary floating point; the
    // threshold 0.8 is reached through the tolerant comparison.
    let c = Condition::composite(vec![(0.7, has("a")), (0.1, has("b"))], 0.8);
    assert_eq!(both(&c, &ctx(&["a", "b"])), Some(true));
    assert_eq!(both(&c, &ctx(&["a"])), Some(false));
    assert_eq!(both(&c, &ctx(&[])), Some(false));

    // Zero weights are allowed and count for nothing.
    let zero = Condition::composite(vec![(0.0, has("a")), (-0.0, has("b"))], 0.5);
    assert_eq!(both(&zero, &ctx(&["a", "b"])), Some(false));

    // A threshold of at most 0 is reached by every score.
    let free = Condition::composite(vec![(0.3, has("a"))], -2.0);
    assert_eq!(both(&free, &ctx(&[])), Some(true));
}

#[test]
fn probabilistic_answers_agree() {
    let c = Condition::probabilistic(has("a"), 0.8, 0.5);
    assert_eq!(both(&c, &ctx(&["a"])), Some(true));
    assert_eq!(both(&c, &ctx(&[])), Some(false));

    let low = Condition::probabilistic(has("a"), 0.2, 0.5);
    assert_eq!(both(&low, &ctx(&["a"])), Some(false));

    // Threshold 0: holds whether or not the condition does.
    let zero = Condition::probabilistic(has("a"), 0.3, 0.0);
    assert_eq!(both(&zero, &ctx(&[])), Some(true));
    assert_eq!(both(&zero, &ctx(&["a"])), Some(true));

    // The bounds are inside the domain.
    let certain = Condition::probabilistic(has("a"), 1.0, 1.0);
    assert_eq!(both(&certain, &ctx(&["a"])), Some(true));
    assert_eq!(both(&certain, &ctx(&[])), Some(false));
}

#[test]
fn the_validator_and_the_builder_report_what_evaluation_refuses() {
    for c in refused() {
        let statute = Statute::new("s", "S", Effect::grant("x")).with_precondition(c.clone());
        let errors = statute.validate();
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ValidationError::InvalidCondition { index: 0, .. })),
            "{c:?}: {errors:?}"
        );
        let built = StatuteBuilder::new()
            .id("s")
            .title("S")
            .effect(Effect::grant("x"))
            .precondition(c.clone())
            .build();
        assert!(built.is_err(), "{c:?}");
    }
    // A refused parameter nested below other conditions is found too.
    let nested = Condition::Not(Box::new(Condition::composite(
        vec![(1.0, Box::new(Condition::probabilistic(has("a"), 2.0, 0.5)))],
        0.5,
    )));
    let statute = Statute::new("s", "S", Effect::grant("x")).with_precondition(nested);
    assert!(!statute.validate().is_empty());

    // What evaluation accepts, the validator accepts.
    let fine = Condition::composite(vec![(0.7, has("a")), (0.1, has("b"))], 0.8);
    let statute = Statute::new("s", "S", Effect::grant("x")).with_precondition(fine);
    assert!(statute.validate().is_empty());
}

#[test]
fn the_readers_keep_reading_what_evaluation_refuses() {
    let c = Condition::probabilistic(has("a"), 5.0, 2.0);
    let statute = Statute::new("s", "S", Effect::grant("x")).with_precondition(c);
    let json = JsonLdConverter::to_json_ld(&statute);
    assert!(json.is_ok(), "{json:?}");
    let back = json.and_then(|j| JsonLdConverter::from_json_ld(&j));
    assert_eq!(
        back.as_ref().ok().map(|s| &s.preconditions),
        Some(&statute.preconditions)
    );
    let xml = XmlConverter::to_xml(&statute);
    assert!(xml.is_ok(), "{xml:?}");
    let back_xml = xml.and_then(|x| XmlConverter::from_xml(&x));
    assert_eq!(
        back_xml.as_ref().ok().map(|s| &s.preconditions),
        Some(&statute.preconditions)
    );
    for read in [back, back_xml].into_iter().flatten() {
        assert_eq!(both(&read.preconditions[0], &ctx(&["a"])), None);
    }

    let empty = Condition::composite(vec![], 0.0);
    let statute = Statute::new("s", "S", Effect::grant("x")).with_precondition(empty);
    let back =
        JsonLdConverter::to_json_ld(&statute).and_then(|j| JsonLdConverter::from_json_ld(&j));
    assert_eq!(
        back.as_ref().ok().map(|s| &s.preconditions),
        Some(&statute.preconditions)
    );
    let back_xml = XmlConverter::to_xml(&statute).and_then(|x| XmlConverter::from_xml(&x));
    assert_eq!(
        back_xml.as_ref().ok().map(|s| &s.preconditions),
        Some(&statute.preconditions)
    );
    for read in [back, back_xml].into_iter().flatten() {
        assert_eq!(both(&read.preconditions[0], &ctx(&["a"])), None);
    }
}

// BEGIN 0.1.7 CONSTRUCTORS
#[test]
fn the_checked_constructors_refuse_what_evaluation_refuses() {
    for c in refused() {
        let made = match &c {
            Condition::Composite {
                conditions,
                threshold,
            } => Condition::try_composite(conditions.clone(), *threshold).map(|_| ()),
            Condition::Probabilistic {
                condition,
                probability,
                threshold,
            } => Condition::try_probabilistic(condition.clone(), *probability, *threshold)
                .map(|_| ()),
            other => panic!("not a refused parameter: {other:?}"),
        };
        assert!(made.is_err(), "{c:?}");
    }
    assert!(Condition::try_composite(vec![(0.7, has("a")), (0.1, has("b"))], 0.8).is_ok());
    assert!(Condition::try_composite(vec![(0.0, has("a"))], -1.0).is_ok());
    assert!(Condition::try_probabilistic(has("a"), 1.0, 0.0).is_ok());
}
// END 0.1.7 CONSTRUCTORS

#[cfg(feature = "parallel")]
#[test]
fn the_parallel_evaluator_agrees() {
    let contexts = [ctx(&[]), ctx(&["a"]), ctx(&["a", "b"])];
    for context in &contexts {
        for c in refused() {
            assert!(c.evaluate_parallel(context).is_err(), "{c:?}");
        }
        for c in [
            Condition::composite(vec![(0.7, has("a")), (0.1, has("b"))], 0.8),
            Condition::probabilistic(has("a"), 0.3, 0.0),
            Condition::probabilistic(has("a"), 0.8, 0.5),
        ] {
            assert_eq!(
                c.evaluate_parallel(context).ok(),
                both(&c, context),
                "{c:?}"
            );
        }
    }
}
