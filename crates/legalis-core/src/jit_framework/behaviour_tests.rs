use super::*;
use crate::{AttributeBasedContext, ComparisonOp, DurationUnit, RegionType};
use chrono::NaiveDate;
use proptest::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
}

#[test]
fn distinct_conditions_of_any_variant_have_distinct_counts() {
    // 0.1.6 hashed every variant but Age/Income/And/Or/Not to "other".
    let a = Condition::DateRange {
        start: Some(date(2020, 1, 1)),
        end: None,
    };
    let b = Condition::DateRange {
        start: Some(date(2021, 1, 1)),
        end: None,
    };
    let c = Condition::has_attribute("x");
    let d = Condition::has_attribute("y");
    let mut t = HotPathTracker::new(2);
    for _ in 0..3 {
        t.record_evaluation(&a);
    }
    t.record_evaluation(&b);
    t.record_evaluation(&c);
    assert_eq!(t.eval_count(&a), 3);
    assert_eq!(t.eval_count(&b), 1);
    assert_eq!(t.eval_count(&c), 1);
    assert_eq!(t.eval_count(&d), 0);
    assert!(t.is_hot(&a) && !t.is_hot(&b) && !t.is_hot(&c));
    assert_eq!(t.hot_paths().len(), 1);
    // Equal conditions share a counter.
    t.record_evaluation(&a.clone());
    assert_eq!(t.eval_count(&a), 4);
}

#[test]
fn compiled_tape_is_executable_and_has_the_expected_shape() {
    let cond = Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Box::new(Condition::Not(Box::new(Condition::has_attribute("banned")))),
    );
    let tape = CompiledCondition::compile(&cond).unwrap();
    assert_eq!(
        tape.instructions(),
        &[
            Instruction::Age(ComparisonOp::GreaterOrEqual, 18),
            Instruction::JumpIfFalse(4),
            Instruction::Leaf(0),
            Instruction::Not,
        ]
    );
    assert_eq!(tape.evaluate(&ctx(&[("age", "20")])), Ok(true));
    assert_eq!(
        tape.evaluate(&ctx(&[("age", "20"), ("banned", "1")])),
        Ok(false)
    );
    assert_eq!(tape.evaluate(&ctx(&[("age", "10")])), Ok(false));
    assert!(tape.evaluate(&ctx(&[])).is_err());
}

#[test]
fn short_circuit_matches_evaluate_on_errors() {
    // Or(true, error) is true; And(false, error) is false; the reverse order errors.
    let or = Condition::Or(
        Box::new(Condition::has_attribute("x")),
        Box::new(Condition::age(ComparisonOp::GreaterThan, 1)),
    );
    let facts = ctx(&[("x", "1")]);
    assert_eq!(
        CompiledCondition::compile(&or).unwrap().evaluate(&facts),
        or.evaluate(&facts)
    );
    assert_eq!(or.evaluate(&facts), Ok(true));
    let rev = Condition::Or(
        Box::new(Condition::age(ComparisonOp::GreaterThan, 1)),
        Box::new(Condition::has_attribute("x")),
    );
    assert!(
        CompiledCondition::compile(&rev)
            .unwrap()
            .evaluate(&facts)
            .is_err()
    );
}

#[test]
fn too_deep_conditions_are_not_compiled_and_still_report_the_depth_error() {
    let mut c = Condition::has_attribute("x");
    for _ in 0..150 {
        c = Condition::Not(Box::new(c));
    }
    assert!(matches!(
        CompiledCondition::compile(&c),
        Err(JitError::TooDeep { .. })
    ));
    let mut jit = JitCompiler::new(HotPathTracker::new(1));
    let facts = ctx(&[("x", "1")]);
    for _ in 0..3 {
        assert_eq!(jit.evaluate(&c, &facts), c.evaluate(&facts));
    }
    assert!(!jit.is_compiled(&c));
    assert_eq!(jit.compilation_count(), 0);
}

#[test]
fn hot_conditions_are_compiled_and_hits_are_counted() {
    // 0.1.6: an empty placeholder was cached and cache_hits stayed 0.
    let cond = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let facts = ctx(&[("age", "30")]);
    let mut jit = JitCompiler::new(HotPathTracker::new(3));
    for _ in 0..2 {
        assert_eq!(jit.evaluate(&cond, &facts), Ok(true));
    }
    assert!(!jit.is_compiled(&cond));
    assert_eq!(jit.evaluate(&cond, &facts), Ok(true)); // third call makes it hot
    assert!(jit.is_compiled(&cond));
    assert_eq!(jit.cache_hits(), 0);
    for _ in 0..5 {
        assert_eq!(jit.evaluate(&cond, &facts), Ok(true));
    }
    let stats = jit.stats();
    assert_eq!(stats.cache_hits, 5);
    assert_eq!(stats.cache_misses, 3);
    assert_eq!(stats.compilations, 1);
    assert!((stats.hit_rate() - 0.625).abs() < 1e-12);
    jit.clear_cache();
    assert!(!jit.is_compiled(&cond));
}

#[derive(Default)]
struct Mock {
    compiled: Arc<AtomicUsize>,
    executed: Arc<AtomicUsize>,
    answer: Option<bool>,
}

impl JitBackend for Mock {
    fn compile_condition(&mut self, condition: &Condition) -> Option<CompiledCode> {
        self.compiled.fetch_add(1, Ordering::SeqCst);
        Some(CompiledCode::new(7, condition.to_string().len() as u64))
    }
    fn backend_name(&self) -> &str {
        "mock"
    }
    fn supports_condition(&self, condition: &Condition) -> bool {
        matches!(condition, Condition::Age { .. })
    }
    fn execute(
        &self,
        _code: &CompiledCode,
        _context: &dyn EvaluationContext,
    ) -> Option<Result<bool, EvaluationError>> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        self.answer.map(Ok)
    }
}

#[test]
fn backend_compiles_supported_conditions_and_executes_when_it_can() {
    let compiled = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(AtomicUsize::new(0));
    let mock = Mock {
        compiled: compiled.clone(),
        executed: executed.clone(),
        answer: Some(false),
    };
    let age = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let other = Condition::has_attribute("x");
    let facts = ctx(&[("age", "30"), ("x", "1")]);
    let mut jit = JitCompiler::new(HotPathTracker::new(1)).with_backend(Box::new(mock));
    // First call compiles; the backend's answer is used from then on.
    assert_eq!(jit.evaluate(&age, &facts), Ok(false));
    assert_eq!(compiled.load(Ordering::SeqCst), 1);
    assert_eq!(executed.load(Ordering::SeqCst), 1);
    assert_eq!(jit.native_code(&age).map(CompiledCode::id), Some(7));
    // A condition the backend does not support runs the tape.
    assert_eq!(jit.evaluate(&other, &facts), Ok(true));
    assert!(jit.native_code(&other).is_none());
    assert_eq!(compiled.load(Ordering::SeqCst), 1);

    // A backend that cannot execute falls back to the tape.
    let silent = Mock {
        answer: None,
        ..Mock::default()
    };
    let mut jit = JitCompiler::new(HotPathTracker::new(1)).with_backend(Box::new(silent));
    assert_eq!(jit.evaluate(&age, &facts), Ok(true));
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

fn condition() -> impl Strategy<Value = Condition> {
    let leaf = prop_oneof![
        (op(), 0u32..100).prop_map(|(o, v)| Condition::age(o, v)),
        (op(), 0u64..100).prop_map(|(o, v)| Condition::income(o, v)),
        "[ab]".prop_map(Condition::has_attribute),
        ("[ab]", "[xy]").prop_map(|(k, v)| Condition::AttributeEquals { key: k, value: v }),
        (op(), 0u32..24).prop_map(|(o, v)| Condition::Duration {
            operator: o,
            value: v,
            unit: DurationUnit::Months,
        }),
        Just(Condition::Geographic {
            region_type: RegionType::State,
            region_id: "CA".into(),
        }),
        Just(Condition::Custom {
            description: "c".into()
        }),
    ];
    leaf.prop_recursive(6, 48, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Condition::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Condition::Or(Box::new(a), Box::new(b))),
            inner.prop_map(|a| Condition::Not(Box::new(a))),
        ]
    })
}

fn facts() -> impl Strategy<Value = AttributeBasedContext> {
    (
        proptest::option::of(0u32..100),
        proptest::option::of(0u64..100),
        proptest::option::of("[xy]"),
        proptest::option::of("[xy]"),
        proptest::option::of(0u32..24),
        proptest::option::of(Just("CA".to_string())),
    )
        .prop_map(|(age, income, a, b, dur, region)| {
            let mut m = HashMap::new();
            if let Some(v) = age {
                m.insert("age".to_string(), v.to_string());
            }
            if let Some(v) = income {
                m.insert("income".to_string(), v.to_string());
            }
            if let Some(v) = a {
                m.insert("a".to_string(), v);
            }
            if let Some(v) = b {
                m.insert("b".to_string(), v);
            }
            if let Some(v) = dur {
                m.insert("duration_months".to_string(), v.to_string());
            }
            if let Some(v) = region {
                m.insert("region.state".to_string(), v);
            }
            AttributeBasedContext::new(m)
        })
}

proptest! {
    #[test]
    fn compiled_tape_equals_evaluate(c in condition(), f in facts()) {
        let tape = CompiledCondition::compile(&c).unwrap();
        prop_assert_eq!(tape.evaluate(&f), c.evaluate(&f));
    }

    #[test]
    fn jit_evaluate_equals_evaluate_before_and_after_compilation(c in condition(), f in facts()) {
        let mut jit = JitCompiler::new(HotPathTracker::new(2));
        for _ in 0..4 {
            prop_assert_eq!(jit.evaluate(&c, &f), c.evaluate(&f));
        }
        prop_assert!(jit.is_compiled(&c));
    }
}
