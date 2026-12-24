//! Regressions for the defects of the old integration
//! (`legalis-verifier/src/smt.rs`): each was a wrong "unsat" or a wrong
//! "sat" there. Here the answer is a replayed case, the solver's "no case",
//! or "unknown" - never the old wrong one.
#![cfg(feature = "smt")]

use legalis_core::formal::{Truth, replay};
use legalis_core::{ComparisonOp, Condition, DurationUnit, Effect, EffectType, Statute};
use legalis_formal::smt::{Finding, SmtAnswer, SmtChecker, SmtEngine};

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, id));
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

fn checker(statutes: &[Statute]) -> SmtChecker {
    SmtChecker::new(statutes, SmtEngine::default()).expect("lowers")
}

/// The statute applies in the case found, by the evaluator's word.
fn assert_case(statutes: &[Statute], index: usize, answer: &SmtAnswer) {
    let Finding::Case(w) = answer.finding() else {
        panic!("expected a case, got {:?}", answer.finding());
    };
    assert_eq!(replay(statutes, w.case())[index], Truth::True);
    assert!(answer.is_established());
}

#[test]
fn decimals_are_not_truncated() {
    // The old encoding cast 10.5 and 10.9 to 10 and found "10 <= x < 10"
    // unsatisfiable.
    let s = [statute(
        "hours",
        vec![
            Condition::calculation("hours", ComparisonOp::GreaterOrEqual, 10.5),
            Condition::calculation("hours", ComparisonOp::LessThan, 10.9),
        ],
    )];
    let c = checker(&s);
    assert_case(&s, 0, &c.can_apply(0).expect("asks"));
    // And the narrow cell between the cuts really is the only one.
    let tight = [statute(
        "tight",
        vec![
            Condition::calculation("hours", ComparisonOp::GreaterThan, 10.5),
            Condition::calculation("hours", ComparisonOp::LessThan, 10.5),
        ],
    )];
    assert!(checker(&tight).dead(0).expect("asks").core().is_some());
}

#[test]
fn months_are_not_years() {
    // The old encoding turned both into days (x30, x365) and found
    // "at least 13 months and less than 1 year" unsatisfiable. The
    // evaluator asks the context for each unit separately.
    let s = [statute(
        "units",
        vec![
            Condition::duration(ComparisonOp::GreaterOrEqual, 13, DurationUnit::Months),
            Condition::duration(ComparisonOp::LessThan, 1, DurationUnit::Years),
        ],
    )];
    assert_case(&s, 0, &checker(&s).can_apply(0).expect("asks"));
}

#[test]
fn one_attribute_as_text_and_as_number() {
    // The old encoding used one integer for the hash of the text and for
    // the number, so "x is \"5\" and x >= 5" was unsatisfiable.
    let s = [
        statute(
            "both",
            vec![
                Condition::attribute_equals("x", "5"),
                Condition::threshold(
                    vec![("x".to_string(), 1.0)],
                    ComparisonOp::GreaterOrEqual,
                    5.0,
                ),
            ],
        ),
        statute(
            "never",
            vec![
                Condition::attribute_equals("x", "5"),
                Condition::threshold(vec![("x".to_string(), 1.0)], ComparisonOp::GreaterThan, 5.0),
            ],
        ),
    ];
    let c = checker(&s);
    assert_case(&s, 0, &c.can_apply(0).expect("asks"));
    // "5" is not more than 5: the text decides the number.
    assert!(c.dead(1).expect("asks").core().is_some());
}

#[test]
fn temporal_conditions_are_told_apart_by_every_field() {
    // The old encoding named a Temporal condition by its base value only,
    // so two that differ in the rate were "equivalent".
    let grows = Condition::temporal(100.0, 0, 0.1, ComparisonOp::GreaterOrEqual, 100.0);
    let shrinks = Condition::temporal(100.0, 0, -0.1, ComparisonOp::GreaterOrEqual, 100.0);
    let s = [
        statute("grows", vec![grows]),
        statute("shrinks", vec![shrinks]),
    ];
    let answer = checker(&s).equivalent(0, 1).expect("asks");
    match answer.finding() {
        Finding::NoCase(_) => panic!("two different Temporal conditions were reported equivalent"),
        // A case must really tell them apart when the evaluator runs.
        Finding::Case(w) => {
            let truths = replay(&s, w.case());
            assert_ne!(truths[0], truths[1]);
            assert!(answer.is_established());
        }
        // The abstractions are free in the solver; a model that sets them
        // apart without a case that does is not believed.
        Finding::Unknown(_) => assert!(!answer.is_established()),
        other => panic!("{other:?}"),
    }
    // The two abstractions are listed, the answer is not established.
    assert_eq!(answer.abstractions().len(), 2);
}

#[test]
fn probabilistic_is_not_its_inner_condition() {
    // The old encoding read Probabilistic as its operand. The evaluator
    // compares (operand ? p : 0) with the threshold.
    let adult = || Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let s = [
        statute(
            "below",
            vec![Condition::probabilistic(Box::new(adult()), 0.3, 0.5)],
        ),
        statute(
            "zero",
            vec![
                Condition::probabilistic(Box::new(adult()), 0.3, 0.0),
                Condition::age(ComparisonOp::LessThan, 18),
            ],
        ),
    ];
    let c = checker(&s);
    // p = 0.3 never reaches 0.5: dead, even where the operand holds.
    assert!(c.dead(0).expect("asks").core().is_some());
    // Threshold 0 holds even where the operand is false.
    assert_case(&s, 1, &c.can_apply(1).expect("asks"));
}

#[test]
fn integers_beyond_i64_never_give_a_wrong_answer() {
    let s = [
        statute(
            "at-max",
            vec![Condition::income(ComparisonOp::GreaterOrEqual, u64::MAX)],
        ),
        statute(
            "above",
            vec![Condition::income(ComparisonOp::GreaterThan, u64::MAX)],
        ),
        statute("small", vec![Condition::income(ComparisonOp::LessThan, 10)]),
    ];
    let c = checker(&s);
    let at_max = c.can_apply(0).expect("asks");
    assert!(
        !matches!(at_max.finding(), Finding::NoCase(_)),
        "{:?}",
        at_max.finding()
    );
    if let Finding::Case(_) = at_max.finding() {
        assert_case(&s, 0, &at_max);
    }
    let above = c.can_apply(1).expect("asks");
    assert!(
        !matches!(above.finding(), Finding::Case(_)),
        "{:?}",
        above.finding()
    );
    assert_case(&s, 2, &c.can_apply(2).expect("asks"));
}

fn pattern(attribute: &str, pattern: &str, negated: bool) -> Condition {
    Condition::Pattern {
        attribute: attribute.to_string(),
        pattern: pattern.to_string(),
        negated,
    }
}

#[test]
fn a_text_is_found_for_a_regular_expression() {
    for p in [
        "^yes$",
        "^[0-9]{3}$",
        r"^\d{3}-\d{4}$",
        "^(ja|nein)$",
        r"^[A-Z][a-z]+(?: [A-Z][a-z]+)*$",
        r"^\w+@\w+\.(com|org)$",
        "^a+b?c*$",
        "^(?i)OK$",
        r"^[^0-9]{2,4}$",
    ] {
        let s = [statute("p", vec![pattern("status", p, false)])];
        let answer = checker(&s).can_apply(0).expect("asks");
        assert!(
            matches!(answer.finding(), Finding::Case(_)),
            "{p}: {:?}",
            answer.finding()
        );
        assert_case(&s, 0, &answer);
    }
}

#[test]
fn a_text_is_found_that_matches_one_expression_and_not_another() {
    let s = [statute(
        "p",
        vec![
            pattern("code", "^[0-9]{3}$", false),
            pattern("code", "^0", true),
        ],
    )];
    assert_case(&s, 0, &checker(&s).can_apply(0).expect("asks"));
}

#[test]
fn an_expression_that_matches_every_text_cannot_fail_on_a_present_attribute() {
    // "" matches every text, so "not matches" never holds where the
    // attribute is present (and where it is absent Pattern is an error).
    let s = [statute(
        "never",
        vec![Condition::Not(Box::new(pattern("s", "", false)))],
    )];
    let answer = checker(&s).dead(0).expect("asks");
    assert!(
        matches!(answer.finding(), Finding::NoCase(_)),
        "{:?}",
        answer.finding()
    );
}

#[test]
fn incomes_at_and_beyond_two_to_the_63_are_decided() {
    // OxiZ 0.3.4 answers "unknown" for any integer constant of magnitude
    // 2^63 or more; the back end writes such a fact in two halves of 32
    // bits, so these questions are decided, not unknown.
    let s = [
        statute(
            "at-max",
            vec![Condition::income(ComparisonOp::GreaterOrEqual, u64::MAX)],
        ),
        statute(
            "above-2-63",
            vec![
                Condition::income(ComparisonOp::GreaterThan, 1u64 << 63),
                Condition::income(ComparisonOp::LessThan, (1u64 << 63) + 5),
            ],
        ),
        statute(
            "between",
            vec![
                Condition::income(ComparisonOp::GreaterThan, u64::MAX - 3),
                Condition::income(ComparisonOp::LessThan, u64::MAX - 2),
            ],
        ),
        statute(
            "exactly",
            vec![Condition::income(ComparisonOp::Equal, (1u64 << 63) + 7)],
        ),
    ];
    let c = checker(&s);
    for i in [0, 1, 3] {
        assert_case(&s, i, &c.can_apply(i).expect("asks"));
        assert_case(&s, i, &c.can_apply(i).expect("asks"));
    }
    let between = c.dead(2).expect("asks");
    assert!(
        matches!(between.finding(), Finding::NoCase(_)),
        "{:?}",
        between.finding()
    );
    // "can fail to apply" of the top income needs an income below it.
    let fails = c.can_fail_to_apply(0).expect("asks");
    assert!(
        matches!(fails.finding(), Finding::Case(_)),
        "{:?}",
        fails.finding()
    );
}

/// Two exceptions sharing the id `e` (`Statute::validate` accepts that).
fn twin_exceptions() -> Statute {
    use legalis_core::StatuteException;
    statute("s", vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)])
        .with_exception(StatuteException::new(
            "e",
            "too young",
            Condition::age(ComparisonOp::LessThan, 10),
        ))
        .with_exception(StatuteException::new(
            "e",
            "rich",
            Condition::income(ComparisonOp::GreaterThan, 100),
        ))
}

/// Gatekeeper finding: only the first exception with the id was asked
/// about, and "exception e never defeats s" was reported although the
/// second one does (age 30, income 500). Every exception with the id is
/// asked; a case of any of them is the answer.
#[test]
fn every_exception_sharing_an_id_is_asked() {
    use legalis_core::applicability::{Applicability, assess};
    let s = [twin_exceptions()];
    let answer = checker(&s).exception_defeats(0, "e").expect("asks");
    let Finding::Case(w) = answer.finding() else {
        panic!("expected a case, got {:?}", answer.finding());
    };
    assert!(answer.is_established());
    assert!(matches!(
        assess(&s[0], w.case()),
        Applicability::DoesNotApply(_)
    ));
}

/// When no exception with the id has a case, no single core covers them
/// all: the answer is "unsupported", never the solver's "no case" about
/// only one of them.
#[test]
fn shared_ids_without_a_case_are_not_reported_as_no_case() {
    use legalis_core::StatuteException;
    let s = [
        statute("s", vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)])
            .with_exception(StatuteException::new(
                "e",
                "too young",
                Condition::age(ComparisonOp::LessThan, 10),
            ))
            .with_exception(StatuteException::new(
                "e",
                "also too young",
                Condition::age(ComparisonOp::LessThan, 5),
            )),
    ];
    let answer = checker(&s).exception_defeats(0, "e").expect("asks");
    assert!(
        matches!(answer.finding(), Finding::Unsupported(_)),
        "{:?}",
        answer.finding()
    );
    assert!(!answer.is_established());
}

/// Gatekeeper finding: a 39-byte expression of nested counted repetitions
/// of an empty group kept `can_apply` busy for minutes while the bridge
/// wrote candidate texts. The answer comes in bounded work, and it is never
/// the solver's "no case" about a statute the evaluator applies (status
/// "yes" matches the expression).
#[test]
fn nested_empty_repetitions_do_not_stall_a_question() {
    let s = statute(
        "status",
        vec![Condition::matches_pattern(
            "status",
            "(?:(?:(?:(?:){300}){300}){300}){300}yes",
        )],
    );
    let (send, receive) = std::sync::mpsc::channel();
    let statutes = vec![s];
    std::thread::spawn(move || {
        let answer = checker(&statutes).can_apply(0).map(|a| a.finding().clone());
        let _ = send.send(answer);
    });
    let finding = receive
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("an answer within 60 s")
        .expect("asks");
    assert!(
        !matches!(finding, Finding::NoCase(_)),
        "a wrong no case: {finding:?}"
    );
}
