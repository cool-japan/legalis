//! Properties of the SMT back end on generated statutes and cases:
//! a case the evaluator accepts is never answered "no case", and every
//! case the back end returns replays.
#![cfg(feature = "smt")]

use std::collections::HashMap;

use legalis_core::formal::{Truth, replay};
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException,
};
use legalis_formal::smt::{Finding, SmtAnswer, SmtChecker, SmtEngine};
use proptest::prelude::*;

fn op() -> impl Strategy<Value = ComparisonOp> {
    prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
    ]
}

fn leaf() -> impl Strategy<Value = Condition> {
    prop_oneof![
        (op(), 0u32..40).prop_map(|(o, v)| Condition::age(o, v)),
        (op(), 0u64..40).prop_map(|(o, v)| Condition::income(o, v)),
        prop_oneof![Just("a"), Just("b"), Just("c")]
            .prop_map(|v| Condition::attribute_equals("status", v)),
        Just(Condition::has_attribute("flag")),
        (op(), -5.0f64..25.0).prop_map(|(o, v)| Condition::calculation(
            "hours",
            o,
            (v * 4.0).round() / 4.0
        )),
        (
            op(),
            -5.0f64..25.0,
            prop_oneof![Just(1.0), Just(0.5), Just(-2.0)]
        )
            .prop_map(|(o, v, m)| Condition::threshold(
                vec![("hours".to_string(), m)],
                o,
                v.round()
            )),
        (
            any::<bool>(),
            proptest::collection::vec(prop_oneof![Just("a"), Just("b"), Just("z")], 1..3)
        )
            .prop_map(|(negated, values)| Condition::SetMembership {
                attribute: "status".to_string(),
                values: values.into_iter().map(str::to_string).collect(),
                negated,
            }),
    ]
}

fn condition() -> impl Strategy<Value = Condition> {
    leaf().prop_recursive(2, 8, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.and(b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.or(b)),
            inner.prop_map(Condition::not),
        ]
    })
}

fn statute() -> impl Strategy<Value = Statute> {
    (
        proptest::collection::vec(condition(), 1..4),
        proptest::option::of(condition()),
    )
        .prop_map(|(preconditions, exception)| {
            let mut s = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"));
            for p in preconditions {
                s = s.with_precondition(p);
            }
            if let Some(e) = exception {
                s = s.with_exception(StatuteException::new("e", "e", e));
            }
            s
        })
}

fn context() -> impl Strategy<Value = AttributeBasedContext> {
    let text = |choices: Vec<&'static str>| {
        proptest::option::of(proptest::sample::select(choices).prop_map(str::to_string))
    };
    (
        proptest::option::of(0u32..40),
        proptest::option::of(0u64..40),
        text(vec!["a", "b", "c", "z", "10"]),
        text(vec!["", "yes"]),
        text(vec!["10.5", "10.25", "-3", "0", "7", "19.75", "x"]),
    )
        .prop_map(|(age, income, status, flag, hours)| {
            let mut a = HashMap::new();
            let mut put = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    a.insert(k.to_string(), v);
                }
            };
            put("age", age.map(|v| v.to_string()));
            put("income", income.map(|v| v.to_string()));
            put("status", status);
            put("flag", flag);
            put("hours", hours);
            AttributeBasedContext::new(a)
        })
}

/// Every case found replays to `want` for the statute.
fn check_case(s: &Statute, answer: &SmtAnswer, want: Truth) -> Result<(), TestCaseError> {
    if let Finding::Case(w) = answer.finding() {
        prop_assert_eq!(replay(std::slice::from_ref(s), w.case())[0], want);
        prop_assert!(answer.is_established());
        let certificate = answer.certificate().expect("a statement exists");
        prop_assert!(
            certificate
                .check_witness(std::slice::from_ref(s))
                .expect("binds")
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(160))]

    #[test]
    fn an_accepted_case_is_never_answered_no_case(s in statute(), ctx in context()) {
        let checker = SmtChecker::new(std::slice::from_ref(&s), SmtEngine::default())
            .expect("lowers");
        let truth = replay(std::slice::from_ref(&s), &ctx)[0];
        let can_apply = checker.can_apply(0).expect("asks");
        let can_fail = checker.can_fail_to_apply(0).expect("asks");
        let dead = checker.dead(0).expect("asks");
        check_case(&s, &can_apply, Truth::True)?;
        check_case(&s, &can_fail, Truth::False)?;
        match truth {
            Truth::True => {
                prop_assert!(matches!(can_apply.finding(), Finding::Case(_)), "{:?}", can_apply.finding());
                prop_assert!(!matches!(dead.finding(), Finding::NoCase(_)));
            }
            Truth::False => {
                prop_assert!(matches!(can_fail.finding(), Finding::Case(_)), "{:?}", can_fail.finding());
            }
            _ => {}
        }
        // "Dead" and "can apply" never contradict each other.
        prop_assert_eq!(
            matches!(dead.finding(), Finding::NoCase(_)),
            matches!(can_apply.finding(), Finding::NoCase(_))
        );
    }
}
