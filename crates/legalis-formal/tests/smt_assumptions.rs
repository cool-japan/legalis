//! A solver's "no case" that holds only because of an assumption of the
//! reading (an attribute in a sum of several attributes is read as an
//! integer) carries that assumption, also when the reading of the question
//! folds to a constant and no fact of the attribute is left to declare.

#![cfg(feature = "smt")]

use legalis_core::formal::Trust;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_formal::smt::{Finding, SmtAnswer, SmtChecker, SmtEngine};

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, id));
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

fn threshold(terms: &[(&str, f64)], operator: ComparisonOp, value: f64) -> Condition {
    Condition::Threshold {
        attributes: terms.iter().map(|(k, m)| ((*k).to_string(), *m)).collect(),
        operator,
        value,
    }
}

/// `a == 10.5`, read as a number of its own.
fn exactly_ten_and_a_half() -> Statute {
    statute(
        "s1",
        vec![threshold(&[("a", 1.0)], ComparisonOp::Equal, 10.5)],
    )
}

/// `a + b >= 0`: makes `a` an integer attribute of the reading.
fn a_sum() -> Statute {
    statute(
        "s2",
        vec![threshold(
            &[("a", 1.0), ("b", 1.0)],
            ComparisonOp::GreaterOrEqual,
            0.0,
        )],
    )
}

fn assert_conditional_no_case(answer: &SmtAnswer, attribute: &str) {
    assert!(
        matches!(answer.finding(), Finding::NoCase(_)),
        "{:?}",
        answer.finding()
    );
    assert!(
        answer
            .assumptions()
            .iter()
            .any(|a| a.contains(&format!("{attribute:?}"))),
        "the answer does not list the assumption about {attribute}: {:?}",
        answer.assumptions()
    );
    let certificate = answer.certificate().expect("a statement exists");
    assert!(
        certificate
            .assumptions()
            .iter()
            .any(|a| a.contains(&format!("{attribute:?}"))),
        "{:?}",
        certificate.assumptions()
    );
    assert_eq!(certificate.trust(), Trust::ModuloAbstractions);
    assert!(!answer.is_established());
}

#[test]
fn alone_the_statute_has_a_case() {
    let s = [exactly_ten_and_a_half()];
    let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = checker.can_apply(0).expect("asks");
    assert!(
        matches!(answer.finding(), Finding::Case(_)),
        "{:?}",
        answer.finding()
    );
    assert!(answer.is_established());
}

#[test]
fn next_to_a_sum_its_no_case_is_conditional() {
    // With the sum present, `a` is read as an integer, so `a == 10.5`
    // folds to "false" and no fact of `a` reaches the solver. The answer
    // "no case" holds only on the integer domain, and must say so.
    let s = [exactly_ten_and_a_half(), a_sum()];
    let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    assert_conditional_no_case(&checker.can_apply(0).expect("asks"), "a");
    assert_conditional_no_case(&checker.dead(0).expect("asks"), "a");
}

#[test]
fn a_sum_that_no_integer_reaches_is_dead_only_on_the_integer_domain() {
    // 0.1 + 0.2 == 0.3 holds for the evaluator (its tolerant comparison),
    // but no pair of integers sums to 0.3.
    let s = [statute(
        "sum",
        vec![threshold(
            &[("a", 1.0), ("b", 1.0)],
            ComparisonOp::Equal,
            0.3,
        )],
    )];
    let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = checker.dead(0).expect("asks");
    assert_conditional_no_case(&answer, "a");
    assert_conditional_no_case(&answer, "b");
}

#[test]
fn a_text_excluded_by_the_integer_domain_is_conditional() {
    // The text "10.5" is no integer, so the reading excludes it by a
    // domain formula about the text alone.
    let s = [
        statute("eq", vec![Condition::attribute_equals("a", "10.5")]),
        a_sum(),
    ];
    let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    assert_conditional_no_case(&checker.can_apply(0).expect("asks"), "a");
}

#[test]
fn an_unrelated_statute_carries_no_assumption() {
    let s = [
        statute(
            "dead",
            vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 65),
                Condition::age(ComparisonOp::LessThan, 18),
            ],
        ),
        a_sum(),
    ];
    let checker = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = checker.dead(0).expect("asks");
    assert!(matches!(answer.finding(), Finding::NoCase(_)));
    assert!(
        answer.assumptions().is_empty(),
        "{:?}",
        answer.assumptions()
    );
    assert_eq!(
        answer.certificate().expect("a statement").trust(),
        Trust::SolverReported
    );
}
