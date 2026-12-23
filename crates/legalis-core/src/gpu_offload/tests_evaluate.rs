#![allow(clippy::unwrap_used)]

use super::*;
use crate::ComparisonOp;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Advances 1000 ns per reading.
struct SteppingStopwatch(AtomicU64);

impl Stopwatch for SteppingStopwatch {
    fn now_ns(&self) -> u64 {
        self.0.fetch_add(1000, Ordering::SeqCst)
    }
}

/// A back end that answers from a fixed script.
struct ScriptedBackend {
    available: bool,
    answer: Mutex<Result<Vec<bool>, GpuError>>,
}

impl GpuBackend for ScriptedBackend {
    fn backend_name(&self) -> &str {
        "scripted"
    }
    fn is_available(&self) -> bool {
        self.available
    }
    fn device_info(&self) -> GpuDeviceInfo {
        GpuDeviceInfo::default()
    }
    fn evaluate_batch_gpu(
        &mut self,
        _condition: &Condition,
        _entity_data: &GpuBatchData,
    ) -> Result<Vec<bool>, GpuError> {
        self.answer.lock().unwrap().clone()
    }
    fn optimal_batch_size(&self) -> usize {
        1024
    }
}

fn backend(available: bool, answer: Result<Vec<bool>, GpuError>) -> Box<dyn GpuBackend> {
    Box::new(ScriptedBackend {
        available,
        answer: Mutex::new(answer),
    })
}

fn data() -> GpuBatchData {
    GpuBatchData::try_new(
        vec![17, 18, 64, 65, 40],
        vec![0, 49_999, 50_000, 10, u64::MAX],
    )
    .unwrap()
}

fn condition() -> Condition {
    // 18 <= age < 65 and income < 50_000, or not(age >= 18)
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
        .and(Condition::age(ComparisonOp::LessThan, 65))
        .and(Condition::income(ComparisonOp::LessThan, 50_000))
        .or(Condition::Not(Box::new(Condition::age(
            ComparisonOp::GreaterOrEqual,
            18,
        ))))
}

#[test]
fn cpu_path_evaluates_every_entity_and_counts_the_fallback() {
    let mut ev =
        GpuBatchEvaluator::new().with_stopwatch(Arc::new(SteppingStopwatch(AtomicU64::new(0))));
    // By hand: 17 -> not adult -> true; 18/49_999 -> true; 64/50_000 -> false;
    // 65/10 -> false; 40/u64::MAX -> false.
    assert_eq!(
        ev.evaluate_batch(&condition(), &data()).unwrap(),
        vec![true, true, false, false, false]
    );
    let stats = ev.stats();
    assert_eq!(stats.total_evaluations, 1);
    assert_eq!(stats.cpu_fallbacks, 1);
    assert_eq!(stats.kernel_launches, 0);
    assert_eq!(stats.cpu_time_ns, 1000);
    assert_eq!(stats.gpu_utilization(), 0.0);
}

#[test]
fn attached_backend_is_used_and_counted() {
    let answer = vec![true, false, true, false, true];
    let mut ev = GpuBatchEvaluator::new()
        .with_stopwatch(Arc::new(SteppingStopwatch(AtomicU64::new(0))))
        .with_backend(backend(true, Ok(answer.clone())));
    assert!(ev.is_gpu_available());
    assert_eq!(ev.optimal_batch_size(), 1024);
    assert_eq!(ev.evaluate_batch(&condition(), &data()).unwrap(), answer);
    let stats = ev.stats();
    assert_eq!(stats.kernel_launches, 1);
    assert_eq!(stats.cpu_fallbacks, 0);
    assert_eq!(stats.gpu_time_ns, 1000);
    // 5 * 4 bytes of ages + 5 * 8 bytes of incomes; 5 one-byte results.
    assert_eq!(stats.bytes_to_gpu, 60);
    assert_eq!(stats.bytes_from_gpu, 5);
    assert_eq!(stats.gpu_utilization(), 1.0);
}

#[test]
fn backend_result_of_the_wrong_length_is_rejected() {
    let mut ev = GpuBatchEvaluator::new().with_backend(backend(true, Ok(vec![true; 3])));
    assert_eq!(
        ev.evaluate_batch(&condition(), &data()),
        Err(GpuEvalError::ResultLength {
            expected: 5,
            got: 3
        })
    );
    assert_eq!(ev.stats().total_evaluations, 0);
}

#[test]
fn unusable_device_falls_back_and_other_failures_are_reported() {
    let mut ev = GpuBatchEvaluator::new().with_backend(backend(true, Err(GpuError::OutOfMemory)));
    assert_eq!(
        ev.evaluate_batch(&condition(), &data()).unwrap(),
        vec![true, true, false, false, false]
    );
    assert_eq!(ev.stats().cpu_fallbacks, 1);

    let mut ev = GpuBatchEvaluator::new().with_backend(backend(
        true,
        Err(GpuError::ExecutionError("kernel fault".into())),
    ));
    assert!(matches!(
        ev.evaluate_batch(&condition(), &data()),
        Err(GpuEvalError::Gpu(GpuError::ExecutionError(_)))
    ));

    let mut ev = GpuBatchEvaluator::new().with_backend(backend(false, Ok(vec![])));
    assert!(ev.evaluate_batch(&condition(), &data()).is_ok());
    assert_eq!(ev.stats().cpu_fallbacks, 1);
}

#[test]
fn gpu_only_evaluation_without_backend_is_unsupported() {
    let mut ev = GpuBatchEvaluator::new();
    match ev.evaluate_batch_on_gpu(&condition(), &data()) {
        Err(GpuEvalError::Backend(e)) => assert!(e.is_unsupported(), "{e}"),
        other => panic!("unexpected {other:?}"),
    }
    let mut ev = GpuBatchEvaluator::new().with_backend(backend(false, Ok(vec![])));
    assert!(matches!(
        ev.evaluate_batch_on_gpu(&condition(), &data()),
        Err(GpuEvalError::Backend(_))
    ));
}

#[test]
fn conditions_beyond_age_and_income_are_refused() {
    let mut ev = GpuBatchEvaluator::new();
    let c = Condition::age(ComparisonOp::GreaterOrEqual, 18).and(Condition::has_attribute("x"));
    assert!(matches!(
        ev.evaluate_batch(&c, &data()),
        Err(GpuEvalError::UnsupportedCondition(_))
    ));
    assert_eq!(ev.stats().total_evaluations, 0);
}

#[test]
fn malformed_batches_are_refused() {
    assert!(GpuBatchData::try_new(vec![1, 2], vec![1]).is_err());
    let mut bad = data();
    bad.incomes.pop();
    let mut ev = GpuBatchEvaluator::new();
    assert!(matches!(
        ev.evaluate_batch(&condition(), &bad),
        Err(GpuEvalError::InvalidBatch(_))
    ));
}
