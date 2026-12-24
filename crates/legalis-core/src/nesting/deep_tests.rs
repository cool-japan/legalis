//! Deeply nested conditions through every helper that walks a condition
//! tree, on a thread with a 512 KiB stack.
//!
//! Each test builds a tree of [`crate::MAX_CONDITION_DEPTH`] (the limit),
//! 1,000, 10,000 or 100,000 levels without recursion, passes it through one helper and takes it apart again
//! without recursion ([`dismantle`]), so that an overflow names the helper
//! and not the drop. The `natural_drop` tests drop the trees the ordinary
//! way (within the depth the drop glue manages on this stack); the
//! `drop_deep` tests drop the deep ones with [`Condition::drop_deep`]. A stack overflow aborts the test process; nextest runs each test in
//! its own process, so every abort is reported against its test.

use crate::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
use std::collections::HashMap;

/// The stack of the thread every test runs on.
const SMALL_STACK: usize = 512 * 1024;

/// The shape of a generated tree.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Shape {
    /// `NOT NOT ... leaf`.
    Not,
    /// `((leaf AND leaf) AND leaf) AND ...`: the deep operand on the left.
    AndLeft,
    /// `leaf AND (leaf AND (... AND leaf))`: the deep operand on the right.
    AndRight,
    /// Or, Composite, Probabilistic and Not in turn.
    Mixed,
}

fn leaf() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

/// A tree of `levels` compound levels over one leaf, built without
/// recursion.
pub(crate) fn build(shape: Shape, levels: usize) -> Condition {
    let mut c = leaf();
    for i in 0..levels {
        c = match shape {
            Shape::Not => Condition::Not(Box::new(c)),
            Shape::AndLeft => Condition::And(Box::new(c), Box::new(leaf())),
            Shape::AndRight => Condition::And(Box::new(leaf()), Box::new(c)),
            Shape::Mixed => match i % 4 {
                0 => Condition::Or(Box::new(leaf().not()), Box::new(c)),
                1 => Condition::Composite {
                    conditions: vec![(1.0, Box::new(c)), (0.5, Box::new(leaf()))],
                    threshold: 0.5,
                },
                2 => Condition::Probabilistic {
                    condition: Box::new(c),
                    probability: 0.9,
                    threshold: 0.5,
                },
                _ => Condition::Not(Box::new(c)),
            },
        };
    }
    c
}

/// Takes a tree apart without recursion: every node is dropped after its
/// operands have been replaced by leaves.
pub(crate) fn dismantle(root: Condition) {
    let mut stack = vec![root];
    while let Some(mut node) = stack.pop() {
        match &mut node {
            Condition::And(a, b) | Condition::Or(a, b) => {
                stack.push(std::mem::replace(&mut **a, leaf()));
                stack.push(std::mem::replace(&mut **b, leaf()));
            }
            Condition::Not(a) => stack.push(std::mem::replace(&mut **a, leaf())),
            Condition::Probabilistic { condition, .. } => {
                stack.push(std::mem::replace(&mut **condition, leaf()));
            }
            Condition::Composite { conditions, .. } => {
                for (_, c) in conditions.iter_mut() {
                    stack.push(std::mem::replace(&mut **c, leaf()));
                }
            }
            _ => {}
        }
    }
}

/// Runs `body` on a tree of the given shape and size on a small stack and
/// dismantles every tree `body` hands back.
pub(crate) fn run(shape: Shape, levels: usize, body: fn(Condition) -> Vec<Condition>) {
    let worker = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let tree = build(shape, levels);
            for t in body(tree) {
                dismantle(t);
            }
        });
    let handle = match worker {
        Ok(h) => h,
        Err(e) => panic!("cannot start the test thread: {e}"),
    };
    if let Err(panic) = handle.join() {
        std::panic::resume_unwind(panic);
    }
}

/// A context in which the leaves are true.
pub(crate) fn context() -> AttributeBasedContext {
    AttributeBasedContext::new(HashMap::from([
        ("age".to_string(), "30".to_string()),
        ("income".to_string(), "40000".to_string()),
    ]))
}

/// A statute whose only precondition is `c`.
pub(crate) fn statute(c: Condition) -> Statute {
    Statute::new("deep", "Deep", Effect::new(EffectType::Grant, "Deep grant")).with_precondition(c)
}

/// Takes the precondition back out of a statute made by [`statute`].
pub(crate) fn take(mut s: Statute) -> Vec<Condition> {
    std::mem::take(&mut s.preconditions)
}

/// Takes the conditions out of an amendment (its edits hold copies).
pub(crate) fn take_amendment(amendment: crate::amendment::StatuteAmendment) -> Vec<Condition> {
    use crate::amendment::{AmendmentChange, ListEdit};
    let mut out = Vec::new();
    for change in amendment.changes {
        match change {
            AmendmentChange::Precondition(ListEdit::Added { item, .. })
            | AmendmentChange::Precondition(ListEdit::Removed { item, .. }) => out.push(item),
            AmendmentChange::Precondition(ListEdit::Modified { old, new, .. }) => {
                out.push(old);
                out.push(new);
            }
            _ => {}
        }
    }
    out
}

/// One module per helper, one test per shape and size.
macro_rules! deep_tests {
    ($($name:ident => $body:expr;)*) => {
        $(
            mod $name {
                use super::*;
                const BODY: fn(Condition) -> Vec<Condition> = $body;
                #[test] fn not_at_limit() { run(Shape::Not, crate::MAX_CONDITION_DEPTH, BODY) }
                #[test] fn and_left_at_limit() { run(Shape::AndLeft, crate::MAX_CONDITION_DEPTH, BODY) }
                #[test] fn and_right_at_limit() { run(Shape::AndRight, crate::MAX_CONDITION_DEPTH, BODY) }
                #[test] fn mixed_at_limit() { run(Shape::Mixed, crate::MAX_CONDITION_DEPTH, BODY) }
                #[test] fn not_1k() { run(Shape::Not, 1_000, BODY) }
                #[test] fn not_10k() { run(Shape::Not, 10_000, BODY) }
                #[test] fn not_100k() { run(Shape::Not, 100_000, BODY) }
                #[test] fn and_left_1k() { run(Shape::AndLeft, 1_000, BODY) }
                #[test] fn and_left_10k() { run(Shape::AndLeft, 10_000, BODY) }
                #[test] fn and_left_100k() { run(Shape::AndLeft, 100_000, BODY) }
                #[test] fn and_right_1k() { run(Shape::AndRight, 1_000, BODY) }
                #[test] fn and_right_10k() { run(Shape::AndRight, 10_000, BODY) }
                #[test] fn and_right_100k() { run(Shape::AndRight, 100_000, BODY) }
                #[test] fn mixed_1k() { run(Shape::Mixed, 1_000, BODY) }
                #[test] fn mixed_10k() { run(Shape::Mixed, 10_000, BODY) }
                #[test] fn mixed_100k() { run(Shape::Mixed, 100_000, BODY) }
            }
        )*
    };
}

deep_tests! {
    baseline => |c| vec![c];
    depth => |c| { let _ = c.depth(); vec![c] };
    nesting_measures => |c| {
        let _ = c.nesting_depth();
        let _ = c.exceeds_nesting(crate::MAX_CONDITION_DEPTH);
        let _ = c.check_nesting();
        vec![c]
    };
    evaluate_simple_unbounded => |c| {
        let mut ctx = context();
        ctx.max_depth = usize::MAX;
        let _ = c.evaluate_simple(&ctx);
        vec![c]
    };
    drill_down_try => |c| {
        let _ = crate::explanation::ExplanationDrillDown::try_new(&c).map(|d| d.render());
        vec![c]
    };
    serde_json_round_trip => |c| {
        if let Ok(text) = ::serde_json::to_string(&c) {
            let back: Result<Condition, _> = ::serde_json::from_str(&text);
            if let Ok(back) = back {
                return vec![c, back];
            }
        }
        vec![c]
    };
    count_conditions => |c| { let _ = c.count_conditions(); vec![c] };
    normalize => |c| vec![c.normalize()];
    is_normalized => |c| { let _ = c.is_normalized(); vec![c] };
    display => |c| { let _ = c.to_string(); vec![c] };
    debug => |c| { let _ = format!("{c:?}"); vec![c] };
    debug_pretty => |c| { let _ = format!("{c:#?}"); vec![c] };
    clone => |c| { let d = c.clone(); vec![c, d] };
    partial_eq => |c| {
        let shape_of_c = build(Shape::Not, 3);
        let _ = c == shape_of_c;
        // Equal trees are compared down to the leaf.
        let copy = c.clone();
        assert!(c == copy);
        vec![c, shape_of_c, copy]
    };
    evaluate => |c| { let _ = c.evaluate(&context()); vec![c] };
    evaluate_simple => |c| { let _ = c.evaluate_simple(&context()); vec![c] };
    evaluate_with_explanation => |c| { let _ = c.evaluate_with_explanation(&context()); vec![c] };
    partial_evaluate => |c| { let _ = c.partial_evaluate(&context()); vec![c] };
    serialize_json => |c| { let _ = ::serde_json::to_string(&c); vec![c] };
    condition_digest => |c| { let _ = crate::digest::condition_digest(&c); vec![c] };
    statute_validate => |c| { let s = statute(c); let _ = s.validate(); take(s) };
    statute_subsumes => |c| {
        let a = statute(c);
        let b = statute(build(Shape::Not, 2));
        let _ = a.subsumes(&b);
        let _ = b.subsumes(&a);
        let _ = crate::SubsumptionAnalyzer::try_subsumes(&a, &b);
        let _ = crate::SubsumptionAnalyzer::try_subsumes(&b, &a);
        let mut out = take(a);
        out.extend(take(b));
        out
    };
    contradiction => |c| {
        let a = statute(c);
        let b = Statute::new("r", "R", Effect::new(EffectType::Revoke, "Deep grant"))
            .with_precondition(leaf());
        let _ = crate::contradiction::joint_applicability(&a, &b);
        let copies = [a.clone(), b.clone()];
        let _ = crate::contradiction::analyze_contradictions(&copies);
        let mut out = take(a);
        out.extend(take(b));
        for copy in copies {
            out.extend(take(copy));
        }
        out
    };
    applicability => |c| {
        let s = statute(c);
        let _ = crate::applicability::assess(&s, &context());
        take(s)
    };
    explain_condition => |c| {
        let _ = crate::explanation::NaturalLanguageExplainer::new().explain_condition(&c);
        vec![c]
    };
    drill_down => |c| {
        let d = crate::explanation::ExplanationDrillDown::new(&c);
        let _ = d.render();
        drop(d);
        vec![c]
    };
    counterfactual => |c| {
        let _ = crate::explanation::CounterfactualExplainer::new().explain_failure(&c, "age", "10");
        vec![c]
    };
    trace => |c| { let _ = crate::explanation::EvaluationTrace::of(&c, &context()); vec![c] };
    forward_chaining => |c| {
        let s = statute(c);
        let engine = crate::ForwardChainingEngine::new(vec![s.clone()]);
        let _ = engine.run(&context(), 3);
        let mut out = take(s);
        for copy in engine.into_statutes() {
            out.extend(take(copy));
        }
        out
    };
    similarity => |c| {
        let d = build(Shape::Not, 5);
        let _ = crate::similarity::condition_similarity(&c, &d);
        let a = statute(c);
        let b = statute(d);
        let _ = crate::similarity::statute_similarity(&a, &b);
        let mut out = take(a);
        out.extend(take(b));
        out
    };
    harmonizer_similarity => |c| {
        let a = statute(c);
        let b = statute(leaf());
        let _ = crate::multi_jurisdictional::StatuteHarmonizer::new().statute_similarity(&a, &b);
        let mut out = take(a);
        out.extend(take(b));
        out
    };
    json_ld => |c| {
        let s = statute(c);
        let _ = crate::formats::JsonLdConverter::to_json_ld(&s);
        take(s)
    };
    xml => |c| {
        let s = statute(c);
        let _ = crate::formats::XmlConverter::to_xml(&s);
        take(s)
    };
    formal_methods => |c| {
        let s = statute(c);
        let _ = crate::formal_methods::Lean4Exporter::new().try_export_statute(&s);
        let _ = crate::formal_methods::CoqExporter::new().try_export_statute(&s);
        let _ = crate::formal_methods::SMTLIBExporter::new().try_export_statute(&s);
        let _ = crate::formal_methods::TLAPlusExporter::new().try_export_module(std::slice::from_ref(&s));
        let _ = crate::formal_methods::AlloyExporter::new().try_export_module(std::slice::from_ref(&s));
        take(s)
    };
    smart_contract => |c| {
        let s = statute(c);
        let _ = crate::smart_contract::SmartContractCompiler::new(
            crate::smart_contract::ContractPlatform::Ethereum,
        )
        .compile(&s);
        take(s)
    };
    zkp => |c| { let _ = crate::zkp::ZkCircuit::try_from_condition(&c); vec![c] };
    jit => |c| {
        let mut jit = crate::jit_framework::JitCompiler::new(
            crate::jit_framework::HotPathTracker::new(1),
        );
        jit.record_evaluation(&c);
        let _ = jit.try_compile(&c);
        vec![c]
    };
    simd => |c| {
        let ctx = crate::simd_eval::BatchEvaluationContext::new(vec![30, 10], vec![1, 2]);
        let _ = crate::simd_eval::SimdEvaluator::new().try_evaluate_batch(&ctx, &c);
        vec![c]
    };
    gpu => |c| {
        let data = crate::gpu_offload::GpuBatchData::new(vec![30, 10], vec![1, 2]);
        let _ = crate::gpu_offload::GpuBatchEvaluator::new().evaluate_batch(&c, &data);
        vec![c]
    };
    shapley => |c| {
        let _ = crate::explainable_ai::shapley::shapley_values(
            &c,
            &context(),
            &crate::explainable_ai::shapley::ShapleyConfig::default(),
        );
        let _ = crate::explainable_ai::shapley::minimal_counterfactual(&c, &context());
        vec![c]
    };
    mutations => |c| {
        let mut out = crate::testing::MutationTester::new().generate_mutations(&c);
        out.push(c);
        out
    };
    amendment => |c| {
        let a = statute(c);
        let b = statute(leaf());
        let mut out = take_amendment(crate::amendment::diff_statutes(&a, &b));
        out.extend(take_amendment(crate::amendment::diff_statutes(&b, &a)));
        out.extend(take(a));
        out.extend(take(b));
        out
    };
    legacy_identities => |c| {
        let s = statute(c);
        let _ = crate::decentralized_registry::cid::ContentId::legacy_v016_string(&s);
        take(s)
    };
}

#[cfg(feature = "parallel")]
mod parallel_feature {
    use super::*;
    deep_tests! {
        evaluate_parallel => |c| { let _ = c.evaluate_parallel(&context()); vec![c] };
    }
}

#[cfg(feature = "yaml")]
mod yaml_feature {
    use super::*;
    deep_tests! {
        yaml => |c| {
            let s = statute(c);
            let mut out = Vec::new();
            if let Ok(text) = crate::formats::YamlConverter::to_yaml(&s) {
                // Within the limit it reads back; beyond, writing fails.
                if let Ok(back) = crate::formats::YamlConverter::from_yaml(&text) {
                    out.extend(take(back));
                }
            }
            out.extend(take(s));
            out
        };
    }
}

#[cfg(feature = "toml")]
mod toml_feature {
    use super::*;
    deep_tests! {
        toml => |c| {
            let s = statute(c);
            let mut out = Vec::new();
            if let Ok(text) = crate::formats::TomlConverter::to_toml(&s)
                && let Ok(back) = crate::formats::TomlConverter::from_toml(&text)
            {
                out.extend(take(back));
            }
            out.extend(take(s));
            out
        };
    }
}

/// Trees dropped the ordinary way. The compiler's drop glue recurses once
/// per level: measured on this stack, 1,000 levels drop fine and 10,000
/// levels overflow (see [`Condition::drop_deep`]).
mod natural_drop {
    use super::*;
    fn drop_it(shape: Shape, levels: usize) {
        let worker = std::thread::Builder::new()
            .stack_size(SMALL_STACK)
            .spawn(move || drop(build(shape, levels)));
        let handle = match worker {
            Ok(h) => h,
            Err(e) => panic!("cannot start the test thread: {e}"),
        };
        if let Err(panic) = handle.join() {
            std::panic::resume_unwind(panic);
        }
    }
    #[test]
    fn at_the_limit() {
        for shape in [Shape::Not, Shape::AndLeft, Shape::AndRight, Shape::Mixed] {
            drop_it(shape, crate::MAX_CONDITION_DEPTH);
        }
    }
    #[test]
    fn not_1k() {
        drop_it(Shape::Not, 1_000)
    }
    #[test]
    fn and_left_1k() {
        drop_it(Shape::AndLeft, 1_000)
    }
}

mod drop_deep {
    use super::*;
    deep_tests! {
        drop_deep => |c| { c.drop_deep(); Vec::new() };
    }
}
