//! Every question of the checker, with the answer it must give.
#![cfg(feature = "smt")]

use legalis_core::formal::{Trust, Truth, Verdict, replay};
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity,
};
use legalis_formal::smt::{
    Finding, Recheck, Requirement, SmtAnswer, SmtChecker, SmtEngine, SmtError,
};

fn statute(id: &str, effect: Effect, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, effect);
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

fn grant(what: &str) -> Effect {
    Effect::new(EffectType::Grant, what)
}

fn case_of(answer: &SmtAnswer) -> &legalis_core::formal::CaseContext {
    match answer.finding() {
        Finding::Case(w) => w.case(),
        other => panic!("expected a case, got {other:?}"),
    }
}

#[test]
fn a_precondition_is_needed_unless_another_implies_it() {
    let s = statute(
        "s",
        grant("g"),
        vec![
            Condition::age(ComparisonOp::GreaterOrEqual, 21),
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::has_attribute("resident"),
        ],
    );
    let c = SmtChecker::new(std::slice::from_ref(&s), SmtEngine::default()).expect("lowers");
    // Age >= 21 is needed: some 18..20 year old resident is excluded by it.
    let needed = c.element_necessary(0, 0).expect("asks");
    let case = case_of(&needed);
    assert_eq!(s.preconditions[0].evaluate(case), Ok(false));
    assert!(needed.is_established());
    // Age >= 18 is redundant next to age >= 21.
    let redundant = c.element_necessary(0, 1).expect("asks");
    assert!(redundant.core().is_some(), "{:?}", redundant.finding());
    assert_eq!(
        redundant.certificate().map(|c| c.verdict()),
        Some(Verdict::Refuted)
    );
    assert_eq!(
        c.element_necessary(0, 7).err(),
        Some(SmtError::NoPrecondition {
            statute: 0,
            index: 7
        })
    );
}

#[test]
fn an_exception_defeats_the_rule_only_if_it_can_hold_with_it() {
    let s = statute(
        "s",
        grant("g"),
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
    )
    .with_exception(StatuteException::new(
        "minor",
        "never with the rule",
        Condition::age(ComparisonOp::LessThan, 18),
    ))
    .with_exception(StatuteException::new(
        "veteran",
        "sometimes",
        Condition::has_attribute("veteran"),
    ));
    let c = SmtChecker::new(std::slice::from_ref(&s), SmtEngine::default()).expect("lowers");
    let defeats = c.exception_defeats(0, "veteran").expect("asks");
    assert!(defeats.is_established());
    assert_eq!(
        replay(std::slice::from_ref(&s), case_of(&defeats)),
        [Truth::False]
    );
    let idle = c.exception_defeats(0, "minor").expect("asks");
    let core = idle.core().expect("no case");
    assert_eq!(core.members().len(), 2);
    assert!(c.exception_defeats(0, "nope").is_err());
}

#[test]
fn opposite_effects_conflict_and_other_overlaps_carry_no_certificate() {
    let s = [
        statute(
            "grant",
            grant("permit"),
            vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
        ),
        statute(
            "revoke",
            Effect::new(EffectType::Revoke, "permit"),
            vec![Condition::has_attribute("convicted")],
        ),
        statute(
            "other",
            grant("benefit"),
            vec![Condition::age(ComparisonOp::LessThan, 10)],
        ),
    ];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let conflict = c.conflict(0, 1).expect("asks");
    assert!(conflict.is_established());
    let truths = replay(&s, case_of(&conflict));
    assert_eq!((truths[0], truths[1]), (Truth::True, Truth::True));
    // Facts not shared: two slices, merged into one case.
    assert_eq!(conflict.slices().len(), 2);
    // Not opposite: unsupported as a conflict, a plain overlap question.
    let not_opposite = c.conflict(0, 2).expect("asks");
    assert!(matches!(not_opposite.finding(), Finding::Unsupported(_)));
    assert_eq!(
        not_opposite.certificate().map(|c| c.trust()),
        Some(Trust::Unsupported)
    );
    let overlap = c.overlap(0, 2).expect("asks");
    assert!(overlap.core().is_some());
    assert!(overlap.certificate().is_none());
}

#[test]
fn an_amendment_is_compared_in_both_directions() {
    let before = statute(
        "benefit",
        grant("benefit"),
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 65)],
    );
    let mut after = statute(
        "benefit",
        grant("benefit"),
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 60)],
    );
    after.version = 2;
    let s = [before, after];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let a = c.amendment(0, 1).expect("asks");
    assert!(a.differs().is_established());
    // Widened: someone of 60..64 is covered now.
    let widened = case_of(a.widened());
    assert_eq!(replay(&s, widened), [Truth::False, Truth::True]);
    assert!(a.widened().is_established());
    // Narrowed: nobody lost coverage - the solver's word, no certificate.
    assert!(a.narrowed().core().is_some());
    assert!(a.narrowed().certificate().is_none());
}

#[test]
fn equivalence_is_refuted_by_a_case_and_otherwise_only_reported() {
    let s = [
        statute(
            "a",
            grant("g"),
            vec![Condition::age(ComparisonOp::GreaterThan, 17)],
        ),
        statute(
            "b",
            grant("g"),
            vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
        ),
        statute(
            "c",
            grant("g"),
            vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 18)
                    .and(Condition::has_attribute("x").or(Condition::has_attribute("x").not())),
            ],
        ),
    ];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    // a and b: the same in every case, as the solver reports it.
    let same = c.equivalent(0, 1).expect("asks");
    assert!(same.core().is_some());
    let certificate = same.certificate().expect("a statement exists");
    assert_eq!(certificate.verdict(), Verdict::Holds);
    assert_eq!(certificate.trust(), Trust::SolverReported);
    // b and c: c adds "x is present or not", which is never an error and
    // is evaluated only after the age, so both get the same three-valued
    // answer in every case.
    let bc = c.equivalent(1, 2).expect("asks");
    assert!(bc.core().is_some(), "{:?}", bc.finding());
    // The same through the general question.
    let differ = c.ask(&[Requirement::Differs {
        first: 0,
        second: 2,
    }]);
    assert!(differ.expect("asks").core().is_some());
}

#[test]
fn undetermined_counts_as_a_different_answer() {
    let dated =
        statute(
            "dated",
            grant("g"),
            vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
        )
        .with_temporal_validity(TemporalValidity::new().with_effective_date(
            legalis_core::NaiveDate::from_ymd_opt(2020, 1, 1).expect("a date"),
        ));
    let plain = statute(
        "plain",
        grant("g"),
        vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)],
    );
    let s = [dated, plain];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = c.equivalent(0, 1).expect("asks");
    let truths = replay(&s, case_of(&answer));
    assert_ne!(truths[0], truths[1]);
    assert_eq!(
        answer.certificate().map(|c| c.verdict()),
        Some(Verdict::Refuted)
    );
}

#[test]
fn jointly_unsatisfiable_statutes_get_a_core_naming_their_provisions() {
    let s = [
        statute(
            "adult",
            grant("a"),
            vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
                Condition::has_attribute("registered"),
            ],
        ),
        statute(
            "child",
            grant("b"),
            vec![
                Condition::age(ComparisonOp::LessThan, 14),
                Condition::attribute_equals("school", "primary"),
            ],
        ),
        statute(
            "unrelated",
            grant("c"),
            vec![Condition::income(ComparisonOp::LessThan, 100)],
        ),
    ];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = c.jointly_satisfiable(&[0, 1, 2]).expect("asks");
    let core = answer.core().expect("no case");
    let members: Vec<&Requirement> = core.members().iter().map(|m| m.requirement()).collect();
    assert_eq!(
        members,
        [
            &Requirement::Precondition {
                statute: 0,
                index: 0,
                value: true
            },
            &Requirement::Precondition {
                statute: 1,
                index: 0,
                value: true
            },
        ]
    );
    assert_eq!(core.recheck(), &Recheck::Unsat);
    assert!(core.is_minimal());
    // Sliced by shared facts: the age, the registration, the school and
    // the income are four groups.
    assert_eq!(answer.slices().len(), 4);
    assert!(answer.certificate().is_none());
    // Without the child statute all apply together, in one replayed case.
    let together = c.jointly_satisfiable(&[0, 2]).expect("asks");
    let truths = replay(&s, case_of(&together));
    assert_eq!((truths[0], truths[2]), (Truth::True, Truth::True));
}

#[test]
fn a_custom_condition_is_never_read_as_true() {
    let s = [statute(
        "judgment",
        grant("g"),
        vec![
            Condition::custom("is of good character"),
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
        ],
    )];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    // The evaluator never decides Custom, so the statute never applies:
    // reported with the Custom precondition as the whole core, modulo
    // the abstraction it is read as.
    let answer = c.can_apply(0).expect("asks");
    let core = answer.core().expect("no case");
    assert_eq!(
        core.members()
            .iter()
            .map(|m| m.requirement())
            .collect::<Vec<_>>(),
        [&Requirement::Precondition {
            statute: 0,
            index: 0,
            value: true
        }]
    );
    assert_eq!(answer.abstractions().len(), 1);
    assert_eq!(
        answer.certificate().map(|c| c.trust()),
        Some(Trust::ModuloAbstractions)
    );
    assert!(!answer.is_established());
    // "It can fail to apply" needs no judgment: a minor fails the age.
    let fails = c.can_fail_to_apply(0).expect("asks");
    assert!(fails.is_established(), "{:?}", fails.finding());
}

#[test]
fn a_model_that_sets_an_abstraction_against_the_evaluator_is_not_a_case() {
    // A value of 100 that grows by 10% a year from the epoch is never
    // below 50 at any time the evaluator accepts. The solver reads the
    // Temporal condition as a free abstraction and may set it true; only
    // the replay stands between that model and a wrong "a case exists".
    let s = [statute(
        "never",
        grant("g"),
        vec![
            Condition::temporal(100.0, 0, 0.1, ComparisonOp::LessThan, 50.0),
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
        ],
    )];
    let c = SmtChecker::new(&s, SmtEngine::default()).expect("lowers");
    let answer = c.can_apply(0).expect("asks");
    assert!(
        matches!(answer.finding(), Finding::Unknown(_)),
        "{:?}",
        answer.finding()
    );
    assert!(!answer.is_established());
    assert_eq!(
        answer.certificate().map(|c| c.verdict()),
        Some(Verdict::Open)
    );
}
