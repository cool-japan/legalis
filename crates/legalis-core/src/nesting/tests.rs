//! The iterative walks against the recursive meaning they replace, and the
//! limit at its boundary.

use super::deep_tests::{Shape, build, dismantle};
use crate::{
    AttributeBasedContext, ComparisonOp, Condition, ConditionError, DurationUnit, EvaluationError,
    MAX_CONDITION_DEPTH, RegionType, RelationshipType,
};
use chrono::NaiveDate;
use proptest::prelude::*;
use std::collections::HashMap;

/// The variants of [`Condition`] with `#[derive(Debug)]`: the reference for
/// the `Debug` text.
#[derive(Debug)]
#[allow(dead_code)] // the fields are read only by the derived Debug
enum Mirror {
    Age {
        operator: ComparisonOp,
        value: u32,
    },
    Income {
        operator: ComparisonOp,
        value: u64,
    },
    HasAttribute {
        key: String,
    },
    AttributeEquals {
        key: String,
        value: String,
    },
    DateRange {
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    },
    Geographic {
        region_type: RegionType,
        region_id: String,
    },
    EntityRelationship {
        relationship_type: RelationshipType,
        target_entity_id: Option<String>,
    },
    ResidencyDuration {
        operator: ComparisonOp,
        months: u32,
    },
    Duration {
        operator: ComparisonOp,
        value: u32,
        unit: DurationUnit,
    },
    Percentage {
        operator: ComparisonOp,
        value: u32,
        context: String,
    },
    SetMembership {
        attribute: String,
        values: Vec<String>,
        negated: bool,
    },
    Pattern {
        attribute: String,
        pattern: String,
        negated: bool,
    },
    Calculation {
        formula: String,
        operator: ComparisonOp,
        value: f64,
    },
    Composite {
        conditions: Vec<(f64, Box<Mirror>)>,
        threshold: f64,
    },
    Threshold {
        attributes: Vec<(String, f64)>,
        operator: ComparisonOp,
        value: f64,
    },
    Fuzzy {
        attribute: String,
        membership_points: Vec<(f64, f64)>,
        min_membership: f64,
    },
    Probabilistic {
        condition: Box<Mirror>,
        probability: f64,
        threshold: f64,
    },
    Temporal {
        base_value: f64,
        reference_time: i64,
        rate: f64,
        operator: ComparisonOp,
        target_value: f64,
    },
    And(Box<Mirror>, Box<Mirror>),
    Or(Box<Mirror>, Box<Mirror>),
    Not(Box<Mirror>),
    Custom {
        description: String,
    },
}

/// The mirror of `c` (recursive: for trees of moderate depth).
fn mirror(c: &Condition) -> Mirror {
    use Condition as C;
    let b = |c: &Condition| Box::new(mirror(c));
    match c {
        C::Age { operator, value } => Mirror::Age {
            operator: *operator,
            value: *value,
        },
        C::Income { operator, value } => Mirror::Income {
            operator: *operator,
            value: *value,
        },
        C::HasAttribute { key } => Mirror::HasAttribute { key: key.clone() },
        C::AttributeEquals { key, value } => Mirror::AttributeEquals {
            key: key.clone(),
            value: value.clone(),
        },
        C::DateRange { start, end } => Mirror::DateRange {
            start: *start,
            end: *end,
        },
        C::Geographic {
            region_type,
            region_id,
        } => Mirror::Geographic {
            region_type: *region_type,
            region_id: region_id.clone(),
        },
        C::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => Mirror::EntityRelationship {
            relationship_type: *relationship_type,
            target_entity_id: target_entity_id.clone(),
        },
        C::ResidencyDuration { operator, months } => Mirror::ResidencyDuration {
            operator: *operator,
            months: *months,
        },
        C::Duration {
            operator,
            value,
            unit,
        } => Mirror::Duration {
            operator: *operator,
            value: *value,
            unit: *unit,
        },
        C::Percentage {
            operator,
            value,
            context,
        } => Mirror::Percentage {
            operator: *operator,
            value: *value,
            context: context.clone(),
        },
        C::SetMembership {
            attribute,
            values,
            negated,
        } => Mirror::SetMembership {
            attribute: attribute.clone(),
            values: values.clone(),
            negated: *negated,
        },
        C::Pattern {
            attribute,
            pattern,
            negated,
        } => Mirror::Pattern {
            attribute: attribute.clone(),
            pattern: pattern.clone(),
            negated: *negated,
        },
        C::Calculation {
            formula,
            operator,
            value,
        } => Mirror::Calculation {
            formula: formula.clone(),
            operator: *operator,
            value: *value,
        },
        C::Threshold {
            attributes,
            operator,
            value,
        } => Mirror::Threshold {
            attributes: attributes.clone(),
            operator: *operator,
            value: *value,
        },
        C::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => Mirror::Fuzzy {
            attribute: attribute.clone(),
            membership_points: membership_points.clone(),
            min_membership: *min_membership,
        },
        C::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => Mirror::Temporal {
            base_value: *base_value,
            reference_time: *reference_time,
            rate: *rate,
            operator: *operator,
            target_value: *target_value,
        },
        C::Custom { description } => Mirror::Custom {
            description: description.clone(),
        },
        C::Composite {
            conditions,
            threshold,
        } => Mirror::Composite {
            conditions: conditions.iter().map(|(w, x)| (*w, b(x))).collect(),
            threshold: *threshold,
        },
        C::Probabilistic {
            condition,
            probability,
            threshold,
        } => Mirror::Probabilistic {
            condition: b(condition),
            probability: *probability,
            threshold: *threshold,
        },
        C::And(x, y) => Mirror::And(b(x), b(y)),
        C::Or(x, y) => Mirror::Or(b(x), b(y)),
        C::Not(x) => Mirror::Not(b(x)),
    }
}

/// The `Display` text of 0.1.6, recursive (the leaf forms are unchanged
/// and come from the leaf itself).
fn reference_display(c: &Condition) -> String {
    match c {
        Condition::And(a, b) => format!("({} AND {})", reference_display(a), reference_display(b)),
        Condition::Or(a, b) => format!("({} OR {})", reference_display(a), reference_display(b)),
        Condition::Not(a) => format!("NOT {}", reference_display(a)),
        Condition::Composite {
            conditions,
            threshold,
        } => {
            let parts: Vec<String> = conditions
                .iter()
                .map(|(w, x)| format!("{}*{}", w, reference_display(x)))
                .collect();
            format!("composite[{}] >= {}", parts.join(", "), threshold)
        }
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => format!(
            "prob({}, p={}) >= {}",
            reference_display(condition),
            probability,
            threshold
        ),
        leaf => leaf.to_string(),
    }
}

/// `normalize` of 0.1.6, recursive and by reference.
fn reference_normalize(c: &Condition) -> Condition {
    match c {
        Condition::Not(inner) => match inner.as_ref() {
            Condition::Not(x) => reference_normalize(x),
            Condition::And(l, r) => Condition::Or(
                Box::new(reference_normalize(&Condition::Not(l.clone()))),
                Box::new(reference_normalize(&Condition::Not(r.clone()))),
            ),
            Condition::Or(l, r) => Condition::And(
                Box::new(reference_normalize(&Condition::Not(l.clone()))),
                Box::new(reference_normalize(&Condition::Not(r.clone()))),
            ),
            other => Condition::Not(Box::new(reference_normalize(other))),
        },
        Condition::And(l, r) => Condition::And(
            Box::new(reference_normalize(l)),
            Box::new(reference_normalize(r)),
        ),
        Condition::Or(l, r) => Condition::Or(
            Box::new(reference_normalize(l)),
            Box::new(reference_normalize(r)),
        ),
        other => other.clone(),
    }
}

/// The recursive depth and count of 0.1.6.
fn reference_depth(c: &Condition) -> usize {
    1 + super::children(c).map(reference_depth).max().unwrap_or(0)
}
fn reference_count(c: &Condition) -> usize {
    1 + super::children(c).map(reference_count).sum::<usize>()
}

fn op() -> impl Strategy<Value = ComparisonOp> {
    prop_oneof![
        Just(ComparisonOp::Equal),
        Just(ComparisonOp::NotEqual),
        Just(ComparisonOp::GreaterThan),
        Just(ComparisonOp::GreaterOrEqual),
        Just(ComparisonOp::LessThan),
        Just(ComparisonOp::LessOrEqual),
    ]
}

fn number() -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(0.0),
        Just(-0.0),
        Just(0.5),
        Just(1.0),
        Just(1e300),
        Just(f64::NAN),
        Just(f64::INFINITY),
        -1e6..1e6f64,
    ]
}

fn leaf() -> impl Strategy<Value = Condition> {
    prop_oneof![
        (op(), 0u32..200).prop_map(|(operator, value)| Condition::Age { operator, value }),
        (op(), any::<u64>()).prop_map(|(operator, value)| Condition::Income { operator, value }),
        "[a-z\"\\\\ ]{0,6}".prop_map(|key| Condition::HasAttribute { key }),
        ("[a-z]{1,4}", "[a-z\n]{0,4}")
            .prop_map(|(key, value)| Condition::AttributeEquals { key, value }),
        (
            proptest::option::of(0i32..20000),
            proptest::option::of(0i32..20000)
        )
            .prop_map(|(s, e)| Condition::DateRange {
                start: s.and_then(|d| NaiveDate::from_num_days_from_ce_opt(d + 700_000)),
                end: e.and_then(|d| NaiveDate::from_num_days_from_ce_opt(d + 700_000)),
            }),
        (
            "[a-z]{0,4}",
            proptest::collection::vec("[a-z]{0,3}", 0..3),
            any::<bool>()
        )
            .prop_map(|(attribute, values, negated)| Condition::SetMembership {
                attribute,
                values,
                negated,
            }),
        ("[a-z]{1,4}", op(), number()).prop_map(|(formula, operator, value)| {
            Condition::Calculation {
                formula,
                operator,
                value,
            }
        }),
        (
            "[a-z]{1,3}",
            proptest::collection::vec((number(), number()), 0..3),
            number()
        )
            .prop_map(|(attribute, membership_points, min_membership)| {
                Condition::Fuzzy {
                    attribute,
                    membership_points,
                    min_membership,
                }
            }),
        (number(), any::<i64>(), number(), op(), number()).prop_map(
            |(base_value, reference_time, rate, operator, target_value)| {
                Condition::Temporal {
                    base_value,
                    reference_time,
                    rate,
                    operator,
                    target_value,
                }
            }
        ),
        "[a-z ]{0,5}".prop_map(|description| Condition::Custom { description }),
    ]
}

fn tree() -> impl Strategy<Value = Condition> {
    leaf().prop_recursive(6, 48, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.and(b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.or(b)),
            inner.clone().prop_map(Condition::not),
            (
                proptest::collection::vec((number(), inner.clone()), 0..3),
                number()
            )
                .prop_map(|(parts, threshold)| Condition::Composite {
                    conditions: parts.into_iter().map(|(w, c)| (w, Box::new(c))).collect(),
                    threshold,
                }),
            (inner, number(), number()).prop_map(|(c, probability, threshold)| {
                Condition::Probabilistic {
                    condition: Box::new(c),
                    probability,
                    threshold,
                }
            }),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn debug_is_the_derived_text(c in tree()) {
        let m = mirror(&c);
        prop_assert_eq!(format!("{c:?}"), format!("{m:?}"));
        prop_assert_eq!(format!("{c:#?}"), format!("{m:#?}"));
        prop_assert_eq!(format!("{c:.2?}"), format!("{m:.2?}"));
        prop_assert_eq!(format!("{c:>9?}"), format!("{m:>9?}"));
    }

    #[test]
    fn compact_debug_beyond_the_limit_is_the_derived_text(c in tree()) {
        // Wrap the tree so that it is nested deeper than the limit.
        let mut deep = c;
        for _ in 0..=MAX_CONDITION_DEPTH {
            deep = deep.not();
        }
        prop_assert!(deep.exceeds_nesting(MAX_CONDITION_DEPTH));
        let m = mirror(&deep);
        prop_assert_eq!(format!("{deep:?}"), format!("{m:?}"));
        prop_assert_eq!(format!("{deep:.1?}"), format!("{m:.1?}"));
        // The alternate form of a deeper tree is its compact form.
        prop_assert_eq!(format!("{deep:#?}"), format!("{m:?}"));
    }

    #[test]
    fn display_is_the_text_of_0_1_6(c in tree()) {
        prop_assert_eq!(c.to_string(), reference_display(&c));
    }

    #[test]
    fn clone_and_eq_agree_with_the_structure(c in tree(), d in tree()) {
        let copy = c.clone();
        let text_c = format!("{c:?}");
        let text_d = format!("{d:?}");
        prop_assert_eq!(format!("{copy:?}"), text_c.clone());
        prop_assert_eq!(copy.to_string(), c.to_string());
        // Equality as the derived one: field by field, NaN unequal to
        // itself, -0.0 equal to 0.0.
        prop_assert_eq!(c == copy, !text_c.contains("NaN"));
        if text_c == text_d && !text_c.contains("NaN") {
            prop_assert!(c == d);
        }
        if c == d {
            prop_assert_eq!(text_c.replace("-0.0", "0.0"), text_d.replace("-0.0", "0.0"));
        }
    }

    #[test]
    fn normalize_is_the_normalize_of_0_1_6(c in tree()) {
        let expected = reference_normalize(&c);
        let got = c.clone().normalize();
        prop_assert_eq!(format!("{got:?}"), format!("{expected:?}"));
        prop_assert!(got.is_normalized());
    }

    #[test]
    fn measures_are_those_of_0_1_6(c in tree()) {
        prop_assert_eq!(c.depth(), reference_depth(&c));
        prop_assert_eq!(c.count_conditions(), reference_count(&c));
        prop_assert_eq!(c.nesting_depth() + 1, c.depth());
        for limit in 0..8 {
            prop_assert_eq!(c.exceeds_nesting(limit), c.nesting_depth() > limit);
        }
    }

    #[test]
    fn serde_round_trip_within_the_limit(c in tree()) {
        // JSON writes a NaN or an infinity as `null`, which does not read
        // back as a number: only trees of finite numbers round-trip.
        prop_assume!(!format!("{c:?}").contains("NaN") && !format!("{c:?}").contains("inf"));
        let text = serde_json::to_string(&c);
        prop_assert!(text.is_ok());
        if let Ok(text) = text {
            let back: Result<Condition, _> = serde_json::from_str(&text);
            prop_assert!(back.is_ok());
            if let Ok(back) = back {
                prop_assert_eq!(format!("{back:?}"), format!("{c:?}"));
            }
        }
    }
}

#[test]
fn equality_details() {
    let nan = Condition::calculation("x", ComparisonOp::Equal, f64::NAN);
    assert_ne!(nan, nan.clone());
    let a = Condition::Composite {
        conditions: vec![(1.0, Box::new(Condition::has_attribute("a")))],
        threshold: 1.0,
    };
    let b = Condition::Composite {
        conditions: Vec::new(),
        threshold: 1.0,
    };
    assert_ne!(a, b);
    assert_ne!(
        Condition::has_attribute("a").not(),
        Condition::has_attribute("a")
    );
    assert_eq!(
        Condition::has_attribute("a").and(Condition::has_attribute("b")),
        Condition::has_attribute("a").and(Condition::has_attribute("b"))
    );
    assert_ne!(
        Condition::has_attribute("a").and(Condition::has_attribute("b")),
        Condition::has_attribute("a").or(Condition::has_attribute("b"))
    );
}

fn adult_context() -> AttributeBasedContext {
    AttributeBasedContext::new(HashMap::from([("age".to_string(), "30".to_string())]))
}

fn nested_not(levels: usize) -> Condition {
    build(Shape::Not, levels)
}

#[test]
fn evaluators_at_the_limit_and_one_beyond() {
    let ctx = adult_context();
    let at = nested_not(MAX_CONDITION_DEPTH);
    let beyond = nested_not(MAX_CONDITION_DEPTH + 1);
    assert_eq!(at.nesting_depth(), MAX_CONDITION_DEPTH);
    // 100 NOTs over a true leaf: true.
    assert_eq!(at.evaluate(&ctx), Ok(true));
    assert_eq!(at.evaluate_simple(&ctx), Ok(true));
    assert!(matches!(at.evaluate_with_explanation(&ctx), Ok((true, _))));
    assert!(matches!(
        at.partial_evaluate(&ctx),
        crate::PartialBool::True { .. }
    ));
    assert!(at.check_nesting().is_ok());
    assert_eq!(
        beyond.evaluate(&ctx),
        Err(EvaluationError::MaxDepthExceeded {
            max_depth: MAX_CONDITION_DEPTH
        })
    );
    assert_eq!(
        beyond.evaluate_simple(&ctx),
        Err(ConditionError::MaxDepthExceeded {
            max_depth: MAX_CONDITION_DEPTH
        })
    );
    assert_eq!(
        beyond.evaluate_with_explanation(&ctx).map(|r| r.0),
        Err(EvaluationError::MaxDepthExceeded {
            max_depth: MAX_CONDITION_DEPTH
        })
    );
    assert!(matches!(
        beyond.partial_evaluate(&ctx),
        crate::PartialBool::Unknown { .. }
    ));
    assert_eq!(
        beyond.check_nesting(),
        Err(ConditionError::MaxDepthExceeded {
            max_depth: MAX_CONDITION_DEPTH
        })
    );
    dismantle(at);
    dismantle(beyond);
}

#[test]
fn the_depth_error_is_lazy() {
    // `false AND <deep>`: the deep operand is never reached.
    let ctx = adult_context();
    let minor = Condition::age(ComparisonOp::LessThan, 18);
    let c = minor.and(nested_not(2 * MAX_CONDITION_DEPTH));
    assert_eq!(c.evaluate(&ctx), Ok(false));
    assert_eq!(c.evaluate_simple(&ctx), Ok(false));
    assert!(c.exceeds_nesting(MAX_CONDITION_DEPTH));
}

#[test]
fn a_larger_context_limit_evaluates_deeper_trees() {
    let mut ctx = adult_context();
    ctx.max_depth = usize::MAX;
    let c = nested_not(100_001);
    // An odd number of NOTs over a true leaf.
    assert_eq!(c.evaluate_simple(&ctx), Ok(false));
    c.drop_deep();
}

#[test]
fn serde_at_the_limit_and_one_beyond() {
    let at = nested_not(MAX_CONDITION_DEPTH);
    let text = serde_json::to_string(&at);
    assert!(text.is_ok());
    let beyond = nested_not(MAX_CONDITION_DEPTH + 1);
    let refused = serde_json::to_string(&beyond);
    assert!(refused.is_err());
    if let Err(e) = refused {
        assert!(e.to_string().contains("deeper than 100 levels"), "{e}");
    }
    // A document nested one level deeper than the limit (written by hand:
    // serialization refuses it) is refused when read, below serde_json's
    // own recursion limit.
    let mut doc = r#"{"HasAttribute":{"key":"a"}}"#.to_string();
    for _ in 0..=MAX_CONDITION_DEPTH {
        doc = format!(r#"{{"Not":{doc}}}"#);
    }
    let mut de = serde_json::Deserializer::from_str(&doc);
    de.disable_recursion_limit();
    let read: Result<Condition, _> = serde::Deserialize::deserialize(&mut de);
    assert!(read.is_err());
    if let Ok(text) = text {
        let back: Result<Condition, _> = serde_json::from_str(&text);
        assert_eq!(
            back.as_ref().map(Condition::nesting_depth).ok(),
            Some(MAX_CONDITION_DEPTH)
        );
        if let Ok(back) = back {
            dismantle(back);
        }
    }
    dismantle(at);
    dismantle(beyond);
}

#[test]
fn a_failed_serialization_leaves_the_level_count_balanced() {
    // After an error deep inside, a shallow condition still serializes and
    // a tree at the limit still does.
    let beyond = nested_not(MAX_CONDITION_DEPTH + 5);
    assert!(serde_json::to_string(&beyond).is_err());
    let at = nested_not(MAX_CONDITION_DEPTH);
    assert!(serde_json::to_string(&at).is_ok());
    dismantle(beyond);
    dismantle(at);
}

#[test]
fn exact_answers_for_a_tree_of_100_000_levels() {
    let worker = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let levels = 100_000;
            let c = nested_not(levels);
            assert_eq!(c.depth(), levels + 1);
            assert_eq!(c.nesting_depth(), levels);
            assert_eq!(c.count_conditions(), levels + 1);
            let copy = c.clone();
            assert!(copy == c);
            let text = c.to_string();
            assert_eq!(text.len(), "NOT ".len() * levels + "age >= 18".len());
            let debug = format!("{c:?}");
            let leaf = "Age { operator: GreaterOrEqual, value: 18 }";
            assert!(debug.starts_with("Not(Not("));
            assert_eq!(debug.len(), "Not()".len() * levels + leaf.len());
            assert_eq!(debug.find("Age"), Some("Not(".len() * levels));
            // An even number of NOTs cancels out.
            assert_eq!(
                c.clone().normalize(),
                Condition::age(ComparisonOp::GreaterOrEqual, 18)
            );
            assert!(!c.is_normalized());
            copy.drop_deep();
            c.drop_deep();
        });
    match worker {
        Ok(handle) => {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(e) => panic!("cannot start the test thread: {e}"),
    }
}

#[test]
fn truncated_debug_leaves_out_what_is_beyond_the_limit() {
    use crate::nesting::debug::{BEYOND_THE_LIMIT, truncated_debug};
    let c = nested_not(3);
    // Within the cut it is the derived text.
    assert_eq!(truncated_debug(&c, 3), format!("{c:?}"));
    assert_eq!(truncated_debug(&c, 10), format!("{c:?}"));
    // Nodes more than `max_nesting` levels below the root are left out.
    assert_eq!(
        truncated_debug(&c, 1),
        format!("Not(Not({BEYOND_THE_LIMIT}))")
    );
    let pair = Condition::And(
        Box::new(nested_not(2)),
        Box::new(Condition::composite(
            vec![(0.5, Box::new(nested_not(1)))],
            0.5,
        )),
    );
    assert_eq!(
        truncated_debug(&pair, 1),
        format!(
            "And(Not({BEYOND_THE_LIMIT}), Composite {{ conditions: [(0.5, {BEYOND_THE_LIMIT})], threshold: 0.5 }})"
        )
    );
    // The marker cannot be the derived text of any condition: the derived
    // format writes `<` only inside quoted strings.
    let tricky = Condition::has_attribute(BEYOND_THE_LIMIT);
    assert!(!format!("{tricky:?}").contains(&format!("({BEYOND_THE_LIMIT})")));
}

#[test]
fn formal_exports_of_a_deep_tree_stay_small() {
    // Every opaque fact above the limit names its condition only down to
    // the limit, so the export does not repeat the deep tree once per
    // level.
    let worker = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let deep = build(Shape::Mixed, 10_000);
            let shallow_text = format!("{:?}", build(Shape::Mixed, MAX_CONDITION_DEPTH)).len();
            let statute = crate::Statute::new(
                "deep",
                "Deep",
                crate::Effect::new(crate::EffectType::Grant, "Deep grant"),
            )
            .with_precondition(deep);
            let smt = crate::formal_methods::SMTLIBExporter::new().try_export_statute(&statute);
            match &smt {
                Ok(text) => assert!(text.len() < 400 * shallow_text, "{}", text.len()),
                Err(e) => assert!(e.to_string().len() < 4 * shallow_text),
            }
            let mut statute = statute;
            for c in std::mem::take(&mut statute.preconditions) {
                dismantle(c);
            }
        });
    match worker {
        Ok(handle) => {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(e) => panic!("cannot start the test thread: {e}"),
    }
}

/// `NOT^60 (wrapper of NOT^60 (age >= 18))`: 121 levels in all, the wrapper
/// a `Composite` or a `Probabilistic` at level 60.
fn deep_below_a_wrapper(composite: bool) -> Condition {
    let inner = Box::new(nested_not(60));
    let mut c = if composite {
        Condition::composite(vec![(1.0, inner)], 0.5)
    } else {
        Condition::probabilistic(inner, 1.0, 0.5)
    };
    for _ in 0..60 {
        c = c.not();
    }
    c
}

#[test]
fn a_wrapper_below_other_conditions_counts_its_depth_from_the_root() {
    // Every helper that hands a Composite / Probabilistic node to the
    // evaluator, or keeps it as an atom, measures the depth from the root,
    // as `Condition::evaluate` does: none decides what the evaluator
    // refuses.
    let ctx = adult_context();
    for composite in [true, false] {
        let c = deep_below_a_wrapper(composite);
        assert!(
            matches!(
                c.evaluate(&ctx),
                Err(EvaluationError::MaxDepthExceeded { .. })
            ),
            "{composite}"
        );
        assert!(
            matches!(
                c.evaluate_simple(&ctx),
                Err(ConditionError::MaxDepthExceeded { .. })
            ),
            "{composite}"
        );
        assert!(c.evaluate_with_explanation(&ctx).is_err(), "{composite}");
        assert!(
            matches!(c.partial_evaluate(&ctx), crate::PartialBool::Unknown { .. }),
            "{composite}: {:?}",
            c.partial_evaluate(&ctx)
        );
        let trace = crate::explanation::EvaluationTrace::of(&c, &ctx);
        assert!(
            matches!(trace.verdict, crate::explanation::Verdict::Undetermined(_)),
            "{composite}: {:?}",
            trace.verdict
        );
        drop(trace);
        assert!(
            crate::jit_framework::CompiledCondition::compile(&c).is_err(),
            "{composite}"
        );
        assert!(
            crate::explainable_ai::shapley::shapley_values(
                &c,
                &ctx,
                &crate::explainable_ai::shapley::ShapleyConfig::default(),
            )
            .is_err(),
            "{composite}"
        );
        assert!(
            matches!(
                crate::quantum::CompiledOracle::compile(&c),
                Err(crate::quantum::QuantumError::TooDeep { .. })
            ),
            "{composite}"
        );
    }
}
