//! The contract of `legalis_core::formal`: the exact reading of a statute
//! says what the evaluator says, on every case, for every `Condition`
//! variant - true where the evaluator answers `Ok(true)`, false where it
//! answers `Ok(false)`, undetermined where it reports an error.

mod formal_common;

use formal_common::{FreeContext, case, statute};
use legalis_core::applicability::{Applicability, EntityContext, assess};
use legalis_core::formal::{self, AbstractionKind, FormalError, Truth};
use legalis_core::{
    AttributeBasedContext, BasicEntity, ComparisonOp, Condition, Effect, EffectType,
    EvaluationContext, LegalEntity, Statute,
};
use proptest::prelude::*;
use std::collections::HashMap;

fn truth_of(result: &Applicability) -> Option<bool> {
    match result {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    }
}

/// The whole contract on one set of statutes and one context.
fn check<C: EvaluationContext>(statutes: &[Statute], ctx: &C) -> Result<(), TestCaseError> {
    let lowered = formal::lower(statutes).map_err(|e| TestCaseError::fail(e.to_string()))?;
    let spec = lowered.spec();
    // Every abstraction is announced by a diagnostic naming its construct.
    for a in spec.abstractions() {
        prop_assert!(
            lowered
                .diagnostics()
                .iter()
                .any(|d| d.construct() == a.construct()),
            "abstraction {} has no diagnostic",
            a.id()
        );
    }
    let assignment = match formal::from_context(spec, ctx) {
        Ok(a) => a,
        // Outside the domain on which the reading is exact: said, never guessed.
        Err(FormalError::OutOfDomain { .. }) => return Ok(()),
        Err(e) => return Err(TestCaseError::fail(e.to_string())),
    };
    let ev = formal::eval(spec, &assignment).map_err(|e| TestCaseError::fail(e.to_string()))?;
    prop_assert!(ev.domain_holds(), "a real case violates a domain formula");
    for (i, statute) in statutes.iter().enumerate() {
        let st = &spec.statutes()[i];
        let expected = truth_of(&assess(statute, ctx));
        prop_assert_eq!(
            ev.statute(i).and_then(Truth::decided),
            expected,
            "statute {}",
            i
        );
        prop_assert_eq!(ev.formula(st.applies()), Some(expected == Some(true)));
        prop_assert_eq!(
            ev.formula(st.does_not_apply()),
            Some(expected == Some(false))
        );
        let conditions = statute
            .preconditions
            .iter()
            .zip(st.preconditions().iter().copied())
            .chain(
                statute
                    .exceptions
                    .iter()
                    .map(|e| &e.condition)
                    .zip(st.exceptions().iter().map(|e| e.reading())),
            );
        for (condition, reading) in conditions {
            let engine = condition.evaluate(ctx).ok();
            prop_assert_eq!(
                ev.reading(reading).and_then(Truth::decided),
                engine,
                "condition {}",
                condition
            );
            // The two classical formulas say the same as the three-valued reading.
            let pair = spec.pair(reading).unwrap_or_default();
            prop_assert_eq!(ev.formula(pair.holds), Some(engine == Some(true)));
            prop_assert_eq!(ev.formula(pair.fails), Some(engine == Some(false)));
        }
    }
    // Back through a case context: the evaluator itself is the arbiter.
    match formal::to_context(spec, &assignment) {
        Ok(case) => {
            let again = formal::from_context(spec, &case)
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            let free_of_abstractions = spec.abstractions().is_empty();
            if free_of_abstractions {
                prop_assert_eq!(&again, &assignment, "the case context is another case");
                let replayed = formal::replay(statutes, &case);
                for (i, r) in replayed.iter().enumerate() {
                    prop_assert_eq!(r.decided(), ev.statute(i).and_then(Truth::decided));
                }
            }
        }
        Err(FormalError::Unrealizable { .. }) => {}
        Err(e) => return Err(TestCaseError::fail(e.to_string())),
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn exact_reading_agrees_with_the_evaluator_on_attribute_cases(
        statutes in proptest::collection::vec(statute(), 1..3),
        attributes in case(),
    ) {
        check(&statutes, &AttributeBasedContext::new(attributes))?;
    }

    #[test]
    fn exact_reading_agrees_with_the_evaluator_on_independent_accessors(
        statutes in proptest::collection::vec(statute(), 1..3),
        attributes in case(),
        seed in any::<u64>(),
    ) {
        check(&statutes, &FreeContext { seed, attributes })?;
    }

    /// An entity is a case like any other: its attributes are read under
    /// the conventions of the evaluator.
    #[test]
    fn exact_reading_agrees_with_the_evaluator_on_entities(
        statutes in proptest::collection::vec(statute(), 1..3),
        attributes in case(),
    ) {
        let mut entity = BasicEntity::with_id(uuid::Uuid::nil());
        for (key, value) in attributes {
            entity.set_attribute(&key, value);
        }
        check(&statutes, &EntityContext::new(&entity))?;
    }
}

fn single(condition: Condition) -> Vec<Statute> {
    vec![Statute::new("s", "t", Effect::new(EffectType::Grant, "g")).with_precondition(condition)]
}

#[test]
fn inexpressible_constructs_are_abstractions_with_a_diagnostic() {
    let cases: Vec<(Condition, &str, AbstractionKind)> = vec![
        (
            Condition::Custom {
                description: "good cause".to_string(),
            },
            "Custom",
            AbstractionKind::Discretionary,
        ),
        (
            Condition::Temporal {
                base_value: 100.0,
                reference_time: 0,
                rate: 0.05,
                operator: ComparisonOp::GreaterThan,
                target_value: 150.0,
            },
            "Temporal",
            AbstractionKind::Inexpressible,
        ),
        (
            Condition::Threshold {
                attributes: vec![("a".to_string(), 0.3), ("b".to_string(), 0.7)],
                operator: ComparisonOp::GreaterOrEqual,
                value: 1.0,
            },
            "Threshold",
            AbstractionKind::Inexpressible,
        ),
        (
            Condition::Composite {
                conditions: (0..13)
                    .map(|i| {
                        (
                            1.0,
                            Box::new(Condition::HasAttribute {
                                key: format!("k{i}"),
                            }),
                        )
                    })
                    .collect(),
                threshold: 5.0,
            },
            "Composite",
            AbstractionKind::Inexpressible,
        ),
        (
            Condition::Calculation {
                formula: "a".to_string(),
                operator: ComparisonOp::GreaterThan,
                value: 9.1e15,
            },
            "Calculation",
            AbstractionKind::Inexpressible,
        ),
    ];
    for (condition, construct, kind) in cases {
        let lowered = formal::lower(&single(condition)).expect("lowering is total");
        let abstractions = lowered.spec().abstractions();
        assert_eq!(abstractions.len(), 1, "{construct}");
        assert_eq!(abstractions[0].construct(), construct);
        assert_eq!(abstractions[0].kind(), kind);
        assert!(
            lowered
                .diagnostics()
                .iter()
                .any(|d| d.construct() == construct)
        );
    }
}

#[test]
fn expressible_constructs_need_no_abstraction() {
    use ComparisonOp::*;
    let exact = vec![
        Condition::age(GreaterOrEqual, 18),
        Condition::income(LessThan, 5000),
        Condition::has_attribute("status"),
        Condition::attribute_equals("status", "yes"),
        Condition::calculation("income * 0.2", GreaterThan, 5000.0),
        Condition::Threshold {
            attributes: vec![("a".to_string(), 0.5), ("b".to_string(), 2.0)],
            operator: GreaterOrEqual,
            value: 37.5,
        },
        Condition::Fuzzy {
            attribute: "score".to_string(),
            membership_points: vec![(0.0, 0.0), (50.0, 0.5), (100.0, 1.0)],
            min_membership: 0.7,
        },
        Condition::Temporal {
            base_value: 10.0,
            reference_time: 5,
            rate: 0.0,
            operator: LessThan,
            target_value: 11.0,
        },
        Condition::Pattern {
            attribute: "status".to_string(),
            pattern: "^y".to_string(),
            negated: true,
        },
        Condition::Composite {
            conditions: vec![
                (0.3, Box::new(Condition::age(GreaterOrEqual, 18))),
                (0.7, Box::new(Condition::has_attribute("status"))),
            ],
            threshold: 0.5,
        },
        Condition::Probabilistic {
            condition: Box::new(Condition::age(GreaterOrEqual, 18)),
            probability: 0.9,
            threshold: 0.5,
        },
    ];
    for condition in exact {
        let text = condition.to_string();
        let lowered = formal::lower(&single(condition)).expect("lowering is total");
        assert!(lowered.spec().abstractions().is_empty(), "{text}");
    }
}

#[test]
fn different_conditions_never_share_an_abstraction_and_equal_ones_always_do() {
    let custom = |d: &str| Condition::Custom {
        description: d.to_string(),
    };
    let s = |id: &str, c: Condition| {
        Statute::new(id, "t", Effect::new(EffectType::Grant, "g")).with_precondition(c)
    };
    let lowered = formal::lower(&[
        s("a", custom("good cause")),
        s("b", custom("good cause")),
        s("c", custom("good cause ")),
    ])
    .expect("lowering is total");
    let ids: Vec<&str> = lowered
        .spec()
        .abstractions()
        .iter()
        .map(|a| a.id())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

/// A chain `Not(Not(...Not(leaf)))` of the given number of negations.
fn chain(levels: usize, leaf: Condition) -> Condition {
    let mut c = leaf;
    for _ in 0..levels {
        c = Condition::Not(Box::new(c));
    }
    c
}

#[test]
fn nodes_beyond_the_nesting_limit_are_undetermined_only_when_reached() {
    let ctx = AttributeBasedContext::new(HashMap::from([("age".to_string(), "30".to_string())]));
    for levels in [99usize, 100, 101, 102, 150, 5000] {
        let deep = chain(levels, Condition::age(ComparisonOp::GreaterOrEqual, 18));
        // Reached: the deep operand decides the conjunction.
        let reached = Condition::And(Box::new(Condition::has_attribute("age")), Box::new(deep));
        // Short-circuited: the evaluator never measures the deep operand.
        let skipped = Condition::And(
            Box::new(Condition::has_attribute("missing")),
            Box::new(chain(
                levels,
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
            )),
        );
        for condition in [reached, skipped] {
            let engine = condition.evaluate(&ctx).ok();
            let statutes = single(condition);
            let lowered = formal::lower(&statutes).expect("lowering is total at any depth");
            let a = formal::from_context(lowered.spec(), &ctx).expect("in the domain");
            let ev = formal::eval(lowered.spec(), &a).expect("complete assignment");
            assert_eq!(ev.statute(0).and_then(Truth::decided), engine, "{levels}");
            for mut s in statutes {
                for c in s.preconditions.drain(..) {
                    c.drop_deep();
                }
            }
        }
    }
}

#[test]
fn abstractions_near_the_nesting_limit_are_read_as_the_evaluator_reads_them() {
    // Thirteen operands: more than the specification enumerates, so the
    // whole Composite is an abstraction, operands included.
    let wide = || Condition::Composite {
        conditions: (0..13)
            .map(|i| {
                let leaf = Condition::age(ComparisonOp::GreaterOrEqual, 10 + i);
                (1.0, Box::new(chain(2, leaf)))
            })
            .collect(),
        threshold: 7.0,
    };
    let growing = || Condition::Temporal {
        base_value: 100.0,
        reference_time: 0,
        rate: 0.05,
        operator: ComparisonOp::GreaterOrEqual,
        target_value: 100.0,
    };
    let mut seen = std::collections::BTreeSet::new();
    for age in ["12", "17", "30"] {
        let ctx = AttributeBasedContext::new(HashMap::from([
            ("age".to_string(), age.to_string()),
            ("current_timestamp".to_string(), "86400".to_string()),
        ]));
        for levels in 94usize..=103 {
            for condition in [chain(levels, wide()), chain(levels, growing())] {
                let engine = condition.evaluate(&ctx).ok();
                seen.insert(engine);
                let statutes = single(condition);
                let lowered = formal::lower(&statutes).expect("lowering is total at any depth");
                let a = formal::from_context(lowered.spec(), &ctx).expect("in the domain");
                let ev = formal::eval(lowered.spec(), &a).expect("complete assignment");
                assert_eq!(
                    ev.statute(0).and_then(Truth::decided),
                    engine,
                    "{levels} {age}"
                );
            }
        }
    }
    // Yes, no and "no answer" all occurred.
    assert_eq!(seen.len(), 3, "{seen:?}");
}

#[test]
fn integer_sums_say_when_a_case_is_outside_their_exact_domain() {
    let statutes = single(Condition::Threshold {
        attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 2.0)],
        operator: ComparisonOp::GreaterOrEqual,
        value: 10.0,
    });
    let lowered = formal::lower(&statutes).expect("lowering is total");
    assert!(!lowered.spec().assumptions().is_empty());
    let ctx = |a: &str, b: &str| {
        AttributeBasedContext::new(HashMap::from([
            ("a".to_string(), a.to_string()),
            ("b".to_string(), b.to_string()),
        ]))
    };
    let exact = formal::from_context(lowered.spec(), &ctx("4", "3")).expect("integers");
    let ev = formal::eval(lowered.spec(), &exact).expect("complete");
    assert_eq!(ev.statute(0), Some(&Truth::True));
    assert!(matches!(
        formal::from_context(lowered.spec(), &ctx("4.5", "3")),
        Err(FormalError::OutOfDomain { .. })
    ));
}
