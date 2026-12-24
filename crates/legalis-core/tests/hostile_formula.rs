//! Hostile `Calculation` formulas: nesting that would exhaust the stack and
//! non-finite intermediate values, through every evaluator that runs the
//! formula text of a statute (`evaluate_simple`, `evaluate` and a shard
//! server answering a peer).

use legalis_core::distributed::{
    EntailmentShard, LocalShard, RemoteShard, ShardQuery, ShardServer, ShardServerPolicy,
};
use legalis_core::transport::hub::{HubLimits, InProcessHub};
use legalis_core::transport::{PeerId, Transport};
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, ConditionError, Effect, EvaluationError,
    Statute,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// A stack small enough that unbounded recursion over a few thousand
/// levels overflows it in every build profile.
const SMALL_STACK: usize = 512 * 1024;

fn calculation(formula: String, operator: ComparisonOp, value: f64) -> Condition {
    Condition::Calculation {
        formula,
        operator,
        value,
    }
}

fn nested(depth: usize) -> String {
    "(".repeat(depth) + "1" + &")".repeat(depth)
}

/// Runs `f` on a thread with a small stack and returns its result; a stack
/// overflow aborts the test process, which the harness reports as a
/// failure.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let handle = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(f)
        .expect("spawn test thread");
    handle.join().expect("test thread panicked")
}

fn simple(formula: String) -> Result<bool, ConditionError> {
    calculation(formula, ComparisonOp::GreaterOrEqual, 0.0)
        .evaluate_simple(&AttributeBasedContext::new(HashMap::new()))
}

fn generic(formula: String) -> Result<bool, EvaluationError> {
    calculation(formula, ComparisonOp::GreaterOrEqual, 0.0)
        .evaluate(&AttributeBasedContext::new(HashMap::new()))
}

fn invalid_simple(result: Result<bool, ConditionError>, reason: &str) {
    match result {
        Err(ConditionError::InvalidFormula { error, .. }) => {
            assert!(error.contains(reason), "{error:?} does not say {reason:?}")
        }
        other => panic!("expected InvalidFormula ({reason}), got {other:?}"),
    }
}

fn invalid_generic(result: Result<bool, EvaluationError>, reason: &str) {
    match result {
        Err(EvaluationError::InvalidFormula { reason: r, .. }) => {
            assert!(r.contains(reason), "{r:?} does not say {reason:?}")
        }
        other => panic!("expected InvalidFormula ({reason}), got {other:?}"),
    }
}

#[test]
fn nesting_just_under_the_length_limit_is_refused_by_depth() {
    // 2,000 levels are 4,001 bytes: within the length limit, so only the
    // depth limit stands between this formula and the stack.
    let formula = nested(2_000);
    assert!(formula.len() <= 4096);
    on_small_stack(move || {
        invalid_simple(simple(formula.clone()), "nested deeper than 64");
        invalid_generic(generic(formula), "nested deeper than 64");
    });
}

#[test]
fn nesting_at_the_limit_is_evaluated() {
    on_small_stack(|| {
        assert_eq!(simple(nested(64)), Ok(true));
        assert_eq!(generic(nested(64)), Ok(true));
        invalid_simple(simple(nested(65)), "nested deeper than 64");
    });
}

#[test]
fn hundred_thousand_parentheses_are_refused() {
    on_small_stack(|| {
        invalid_simple(simple(nested(100_000)), "longer than 4096 bytes");
        invalid_generic(generic(nested(100_000)), "longer than 4096 bytes");
        // Unbalanced opening parentheses only.
        invalid_simple(simple("(".repeat(100_000)), "longer than 4096 bytes");
    });
}

#[test]
fn minus_signs_are_counted_without_recursion() {
    on_small_stack(|| {
        // 4,000 signs fit the length limit and are evaluated in a loop.
        let even = "-".repeat(4_000) + "1";
        assert_eq!(
            calculation(even.clone(), ComparisonOp::Equal, 1.0)
                .evaluate_simple(&AttributeBasedContext::new(HashMap::new())),
            Ok(true)
        );
        let odd = "-".repeat(3_999) + "1";
        assert_eq!(
            calculation(odd, ComparisonOp::Equal, -1.0)
                .evaluate(&AttributeBasedContext::new(HashMap::new())),
            Ok(true)
        );
        invalid_simple(simple("-".repeat(100_000) + "1"), "longer than 4096 bytes");
        invalid_generic(generic("-".repeat(100_000) + "1"), "longer than 4096 bytes");
    });
}

/// A peer stores a statute with a deeply nested formula on a shard server
/// and asks for an evaluation: the server answers with the evaluation
/// error and keeps serving.
#[test]
fn shard_server_survives_a_deep_formula_from_a_peer() {
    on_small_stack(|| {
        let hub = InProcessHub::new(HubLimits::default());
        let server_ep = Arc::new(
            hub.join(PeerId::new("server").expect("peer"))
                .expect("join"),
        );
        let client_ep = Arc::new(
            hub.join(PeerId::new("client").expect("peer"))
                .expect("join"),
        );
        let server_peer = server_ep.local_peer().clone();
        let _server = ShardServer::spawn(
            server_ep,
            Arc::new(LocalShard::new()),
            ShardServerPolicy::coordinators([client_ep.local_peer().clone()]),
        )
        .expect("spawn server");
        let remote = RemoteShard::new(client_ep, server_peer, Duration::from_secs(30));
        for (sequence, depth) in [(1, 2_000), (2, 100_000)] {
            let statute = Statute::new(format!("deep-{depth}"), "Deep", Effect::grant("x"))
                .with_precondition(calculation(
                    nested(depth),
                    ComparisonOp::GreaterOrEqual,
                    0.0,
                ));
            remote.store(sequence, statute).expect("store");
        }
        let signs = Statute::new("signs", "Signs", Effect::grant("x")).with_precondition(
            calculation("-".repeat(100_000) + "1", ComparisonOp::GreaterOrEqual, 0.0),
        );
        remote.store(3, signs).expect("store");
        let answer = remote
            .entail(&ShardQuery {
                attributes: HashMap::new(),
                max_depth: 10,
            })
            .expect("the server answers");
        assert_eq!(answer.len(), 3);
        for result in &answer {
            assert!(!result.result.conditions_satisfied);
            let errors = result.result.errors.join("; ");
            assert!(
                errors.contains("nested deeper than 64") || errors.contains("longer than 4096"),
                "{errors}"
            );
        }
        // Still serving.
        let again = remote.entail(&ShardQuery {
            attributes: HashMap::new(),
            max_depth: 10,
        });
        assert!(again.is_ok());
    });
}

fn huge() -> AttributeBasedContext {
    AttributeBasedContext::new(HashMap::from([
        ("x".to_string(), "1e308".to_string()),
        ("y".to_string(), "1e308".to_string()),
    ]))
}

#[test]
fn non_finite_intermediates_are_refused_also_under_comparisons() {
    let ctx = huge();
    for (formula, value) in [
        ("x * 10 - y * 10", 0.0),
        ("(x * 10 - y * 10) == 0", 0.0),
        ("(x * 10 - y * 10) != 0", 1.0),
        ("(x * 10 - y * 10) == 0", 1.0),
        ("x * 10 > 0", 1.0),
    ] {
        let condition = calculation(formula.to_string(), ComparisonOp::Equal, value);
        invalid_simple(
            condition.evaluate_simple(&ctx),
            "non-finite intermediate value",
        );
        invalid_generic(condition.evaluate(&ctx), "non-finite intermediate value");
    }
    // A literal beyond f64 and a NaN attribute are refused too.
    let literal = calculation("1".repeat(400) + " > 0", ComparisonOp::Equal, 1.0);
    invalid_simple(
        literal.evaluate_simple(&ctx),
        "non-finite intermediate value",
    );
    let nan = AttributeBasedContext::new(HashMap::from([("z".to_string(), "NaN".to_string())]));
    let nan_cmp = calculation("z == z".to_string(), ComparisonOp::Equal, 0.0);
    invalid_simple(
        nan_cmp.evaluate_simple(&nan),
        "non-finite intermediate value",
    );
    invalid_generic(nan_cmp.evaluate(&nan), "non-finite intermediate value");
    // Finite values near the limit are still compared.
    let fine = calculation("x - y == 0".to_string(), ComparisonOp::Equal, 1.0);
    assert_eq!(fine.evaluate_simple(&ctx), Ok(true));
    assert_eq!(fine.evaluate(&ctx), Ok(true));
}

#[test]
fn evaluate_reports_the_evaluators_reason() {
    let ctx = AttributeBasedContext::new(HashMap::from([
        ("age".to_string(), "30".to_string()),
        ("score".to_string(), "5".to_string()),
    ]));
    let condition = calculation("age / (score - 5)".to_string(), ComparisonOp::Equal, 0.0);
    invalid_simple(condition.evaluate_simple(&ctx), "division by zero");
    invalid_generic(condition.evaluate(&ctx), "division by zero");
    let unknown = calculation("age + nobody".to_string(), ComparisonOp::Equal, 0.0);
    invalid_generic(unknown.evaluate(&ctx), "unknown variable: nobody");
}
