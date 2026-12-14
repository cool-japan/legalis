//! Dispatch, validation and fallback tests.
//!
//! The device side is an in-memory fake ([`super::fake::FakeBackend`]), so the
//! executor's logic is exercised on every host, with or without the `cuda`
//! feature and with or without a CUDA driver.

use super::backend::KernelBackend;
use super::fake::{FakeBackend, FakeCall, FakeMode};
use super::kernels_src::{
    CONDITION_ABI, CUDA_CONDITION_SRC, CUDA_THRESHOLD_SRC, THRESHOLD_ABI, kernel_param_types,
};
use super::validate::{launch_grid, select_ordinal};
use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const ALL_OPS: [ThresholdOp; 6] = [
    ThresholdOp::Equal,
    ThresholdOp::NotEqual,
    ThresholdOp::GreaterThan,
    ThresholdOp::GreaterOrEqual,
    ThresholdOp::LessThan,
    ThresholdOp::LessOrEqual,
];

fn tensor(rows: &[&[f32]]) -> EntityTensor {
    let features = rows.first().map_or(0, |r| r.len());
    let mut t = EntityTensor::new(rows.len(), features);
    t.entity_ids = (0..rows.len()).map(|i| format!("e{i}")).collect();
    for (i, row) in rows.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            t.set(i, j, *v).unwrap();
        }
    }
    t
}

/// Rows whose unweighted sums are 6, 0, 6, 1.
fn condition_tensor() -> EntityTensor {
    tensor(&[
        &[1.0, 2.0, 3.0],
        &[0.0, 0.0, 0.0],
        &[2.0, 2.0, 2.0],
        &[1.0, 0.0, 0.0],
    ])
}

/// Rows whose totals under multipliers `[1, 2]` are 5, 3, 1.5, 30, 0.
fn threshold_tensor() -> EntityTensor {
    tensor(&[
        &[1.0, 2.0],
        &[3.0, 0.0],
        &[0.5, 0.5],
        &[10.0, 10.0],
        &[0.0, 0.0],
    ])
}

type Calls = Arc<Mutex<Vec<FakeCall>>>;

/// A custom kernel with the condition parameter list (pointer stars spaced the
/// other way round, which must not matter).
const CUSTOM_OK_SRC: &str = r#"
extern "C" __global__ void my_entry(const float *input, float *output,
    unsigned long long num_entities, unsigned long long num_features, float threshold)
{ }
"#;

/// Build an executor whose device opener hands out a fake device; returns the
/// executor, the fake's call log and the `device_id` the opener was given.
fn fake_executor(
    config: GpuConfig,
    mode: FakeMode,
) -> (GpuExecutor, Calls, Arc<Mutex<Vec<Option<usize>>>>) {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let requested = Arc::new(Mutex::new(Vec::new()));
    let calls_for_opener = Arc::clone(&calls);
    let requested_for_opener = Arc::clone(&requested);
    let executor = GpuExecutor::with_backend_opener(config, move |device_id| {
        requested_for_opener.lock().unwrap().push(device_id);
        let backend: Box<dyn KernelBackend> = Box::new(FakeBackend::new(
            device_id.unwrap_or(0),
            mode,
            calls_for_opener,
        ));
        Ok(backend)
    });
    (executor, calls, requested)
}

fn threshold_params(value: f32) -> HashMap<String, f32> {
    let mut params = HashMap::new();
    params.insert("threshold".to_string(), value);
    params
}

// ---- CPU kernels against hand-computed values ----

#[test]
fn cpu_condition_eval_hand_values() {
    let input = condition_tensor();
    assert_eq!(cpu_condition_eval(&input, 5.0), vec![1.0, 0.0, 1.0, 0.0]);
    // `>=` is inclusive: a sum of exactly 6 passes a threshold of 6.
    assert_eq!(cpu_condition_eval(&input, 6.0), vec![1.0, 0.0, 1.0, 0.0]);
    assert_eq!(cpu_condition_eval(&input, 0.0), vec![1.0, 1.0, 1.0, 1.0]);
    assert_eq!(cpu_condition_eval(&input, 6.5), vec![0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn cpu_threshold_hand_values_all_ops() {
    let input = threshold_tensor();
    let m = [1.0f32, 2.0];
    let t = true;
    let f = false;
    let expected = [
        (ThresholdOp::Equal, vec![t, f, f, f, f]),
        (ThresholdOp::NotEqual, vec![f, t, t, t, t]),
        (ThresholdOp::GreaterThan, vec![f, f, f, t, f]),
        (ThresholdOp::GreaterOrEqual, vec![t, f, f, t, f]),
        (ThresholdOp::LessThan, vec![f, t, t, f, t]),
        (ThresholdOp::LessOrEqual, vec![t, t, t, f, t]),
    ];
    for (op, want) in expected {
        assert_eq!(cpu_evaluate_threshold(&input, &m, 5.0, op), want, "{op:?}");
    }
}

#[test]
fn cpu_threshold_equal_tolerance_boundary() {
    // 5.0000005 is within 1e-6 of 5 (f32 difference ~4.8e-7): Equal holds.
    let near = tensor(&[&[5.000_000_5]]);
    assert_eq!(
        cpu_evaluate_threshold(&near, &[1.0], 5.0, ThresholdOp::Equal),
        vec![true]
    );
    // A difference of exactly 1e-6 is outside the strict `< 1e-6` tolerance.
    let edge = tensor(&[&[1e-6]]);
    assert_eq!(
        cpu_evaluate_threshold(&edge, &[1.0], 0.0, ThresholdOp::Equal),
        vec![false]
    );
    assert_eq!(
        cpu_evaluate_threshold(&edge, &[1.0], 0.0, ThresholdOp::NotEqual),
        vec![true]
    );
}

// ---- Fake device against the CPU path ----

#[test]
fn fake_device_condition_matches_cpu() {
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    assert!(executor.is_gpu_active());
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    let input = condition_tensor();
    for threshold in [0.0f32, 1.0, 5.0, 6.0, 6.5] {
        let run = executor
            .execute_reported("condition_eval", &input, &threshold_params(threshold))
            .unwrap();
        assert_eq!(run.path, ComputePath::Gpu);
        assert_eq!(run.fallback_reason, None);
        let got: Vec<f32> = (0..4).map(|i| run.output.get(i, 0).unwrap()).collect();
        assert_eq!(
            got,
            cpu_condition_eval(&input, threshold),
            "threshold {threshold}"
        );
        assert_eq!(run.output.entity_ids, input.entity_ids);
        assert_eq!(run.output.feature_names, vec!["result".to_string()]);
    }
    assert_eq!(calls.lock().unwrap().len(), 5);
}

#[test]
fn fake_device_threshold_matches_cpu_all_ops() {
    let (executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    let input = threshold_tensor();
    for op in ALL_OPS {
        for value in [0.0f32, 1.5, 5.0, 30.0] {
            let run = executor
                .evaluate_population_threshold_reported(&input, &[1.0, 2.0], value, op)
                .unwrap();
            assert_eq!(run.path, ComputePath::Gpu);
            assert_eq!(
                run.output,
                cpu_evaluate_threshold(&input, &[1.0, 2.0], value, op),
                "{op:?} {value}"
            );
        }
    }
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 24);
    assert!(log.iter().all(|c| matches!(c, FakeCall::Threshold { .. })));
}

#[test]
fn execute_runs_the_requested_kernel() {
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    executor
        .add_kernel(GpuKernel::new(
            "custom".to_string(),
            CUSTOM_OK_SRC.to_string(),
            "my_entry".to_string(),
            GpuBackend::Cuda,
        ))
        .unwrap();
    let input = condition_tensor();
    executor
        .execute("custom", &input, &threshold_params(1.0))
        .unwrap();
    executor
        .execute("condition_eval", &input, &threshold_params(1.0))
        .unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(
        log[0],
        FakeCall::Custom {
            name: "custom".to_string(),
            entry_point: "my_entry".to_string()
        }
    );
    assert!(matches!(log[1], FakeCall::Condition { .. }));
}

#[test]
fn custom_kernel_without_device_is_an_error() {
    let mut executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    executor
        .add_kernel(GpuKernel::new(
            "test".to_string(),
            "code".to_string(),
            "main".to_string(),
            GpuBackend::CpuFallback,
        ))
        .unwrap();
    let err = executor
        .execute("test", &condition_tensor(), &threshold_params(5.0))
        .unwrap_err();
    assert!(err.to_string().contains("main"), "{err}");
}

#[test]
fn custom_kernel_failure_on_device_is_an_error_not_a_fallback() {
    let (mut executor, _, _) = fake_executor(GpuConfig::cuda(), FakeMode::Fail);
    executor
        .add_kernel(GpuKernel::new(
            "custom".to_string(),
            CUSTOM_OK_SRC.to_string(),
            "my_entry".to_string(),
            GpuBackend::Cuda,
        ))
        .unwrap();
    assert!(
        executor
            .execute("custom", &condition_tensor(), &threshold_params(1.0))
            .is_err()
    );
}

#[test]
fn unknown_kernel_name_is_an_error() {
    let mut executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    assert!(
        executor
            .execute("missing", &condition_tensor(), &HashMap::new())
            .is_err()
    );
}

// ---- Shape validation happens before any device copy ----

fn malformed_tensor() -> EntityTensor {
    EntityTensor {
        shape: (3, 2),
        data: vec![1.0; 5],
        feature_names: Vec::new(),
        entity_ids: Vec::new(),
    }
}

#[test]
fn entity_tensor_validate() {
    assert!(EntityTensor::new(3, 2).validate().is_ok());
    assert!(EntityTensor::new(0, 4).validate().is_ok());
    assert!(malformed_tensor().validate().is_err());
    let overflowing = EntityTensor {
        shape: (usize::MAX, 2),
        data: Vec::new(),
        feature_names: Vec::new(),
        entity_ids: Vec::new(),
    };
    assert!(overflowing.validate().is_err());
}

#[test]
fn malformed_tensor_accessors_do_not_panic() {
    let mut t = malformed_tensor();
    assert_eq!(t.get(2, 1), None);
    assert_eq!(t.get(2, 0), Some(1.0));
    assert_eq!(t.get_row(2), None);
    assert_eq!(t.get_column(1), None);
    assert!(t.set(2, 1, 0.0).is_err());
    let huge = EntityTensor {
        shape: (usize::MAX, usize::MAX),
        data: Vec::new(),
        feature_names: Vec::new(),
        entity_ids: Vec::new(),
    };
    assert_eq!(huge.get(usize::MAX - 1, 3), None);
    assert_eq!(huge.get_row(usize::MAX - 1), None);
}

#[test]
fn malformed_tensor_is_rejected_before_the_device_is_touched() {
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    let bad = malformed_tensor();
    assert!(
        executor
            .execute("condition_eval", &bad, &threshold_params(0.0))
            .is_err()
    );
    assert!(
        executor
            .evaluate_population_threshold(&bad, &[1.0, 1.0], 0.0, ThresholdOp::Equal)
            .is_err()
    );
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn malformed_tensor_is_rejected_on_the_cpu_path_too() {
    let mut executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    executor
        .add_kernel(GpuKernel::new(
            "condition_eval".to_string(),
            String::new(),
            "eval_condition".to_string(),
            GpuBackend::CpuFallback,
        ))
        .unwrap();
    let bad = malformed_tensor();
    assert!(
        executor
            .execute("condition_eval", &bad, &threshold_params(0.0))
            .is_err()
    );
    assert!(
        executor
            .evaluate_population_threshold(&bad, &[1.0, 1.0], 0.0, ThresholdOp::Equal)
            .is_err()
    );
}

// ---- Fallback is reported, never silent ----

#[test]
fn device_failure_falls_back_to_cpu_and_reports_it() {
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Fail);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    let input = condition_tensor();
    let run = executor
        .execute_reported("condition_eval", &input, &threshold_params(5.0))
        .unwrap();
    assert_eq!(run.path, ComputePath::Cpu);
    assert!(run.is_fallback());
    assert!(
        run.fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("fake device failure")),
        "{:?}",
        run.fallback_reason
    );
    let got: Vec<f32> = (0..4).map(|i| run.output.get(i, 0).unwrap()).collect();
    assert_eq!(got, cpu_condition_eval(&input, 5.0));

    let thr = executor
        .evaluate_population_threshold_reported(
            &input,
            &[1.0, 1.0, 1.0],
            5.0,
            ThresholdOp::LessThan,
        )
        .unwrap();
    assert_eq!(thr.path, ComputePath::Cpu);
    assert!(thr.is_fallback());
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn wrong_length_device_result_is_treated_as_failure() {
    let (executor, _, _) = fake_executor(GpuConfig::cuda(), FakeMode::WrongLength);
    let input = threshold_tensor();
    let run = executor
        .evaluate_population_threshold_reported(&input, &[1.0, 2.0], 5.0, ThresholdOp::Equal)
        .unwrap();
    assert_eq!(run.path, ComputePath::Cpu);
    assert_eq!(
        run.output,
        cpu_evaluate_threshold(&input, &[1.0, 2.0], 5.0, ThresholdOp::Equal)
    );
}

#[test]
fn device_open_failure_is_reported() {
    let executor = GpuExecutor::with_backend_opener(GpuConfig::cuda().with_device(7), |_| {
        Err("no driver here".to_string())
    });
    assert!(!executor.is_gpu_active());
    assert_eq!(executor.device().backend, GpuBackend::CpuFallback);
    assert!(
        executor
            .fallback_reason()
            .is_some_and(|r| r.contains("no driver here"))
    );
    let run = executor
        .evaluate_population_threshold_reported(
            &threshold_tensor(),
            &[1.0, 2.0],
            5.0,
            ThresholdOp::GreaterOrEqual,
        )
        .unwrap();
    assert_eq!(run.path, ComputePath::Cpu);
    assert!(
        run.fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("no driver here"))
    );
}

#[test]
fn unimplemented_backends_report_their_fallback() {
    for config in [GpuConfig::opencl(), GpuConfig::webgpu()] {
        let backend = config.backend;
        let executor = GpuExecutor::new(config).unwrap();
        assert!(!executor.is_gpu_active());
        let reason = executor.fallback_reason().unwrap_or_default().to_string();
        assert!(reason.contains(&format!("{backend:?}")), "{reason}");
        let run = executor
            .evaluate_population_threshold_reported(
                &threshold_tensor(),
                &[1.0, 2.0],
                5.0,
                ThresholdOp::Equal,
            )
            .unwrap();
        assert_eq!(run.path, ComputePath::Cpu);
        assert!(run.is_fallback());
    }
}

#[test]
fn cpu_backend_requested_is_not_a_fallback() {
    let executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    assert_eq!(executor.fallback_reason(), None);
    let run = executor
        .evaluate_population_threshold_reported(
            &threshold_tensor(),
            &[1.0, 2.0],
            5.0,
            ThresholdOp::Equal,
        )
        .unwrap();
    assert_eq!(run.path, ComputePath::Cpu);
    assert!(!run.is_fallback());
    assert_eq!(run.device_id, None);
}

#[cfg(not(feature = "cuda"))]
#[test]
fn cuda_without_feature_reports_why() {
    let executor = GpuExecutor::new(GpuConfig::cuda()).unwrap();
    assert!(!executor.is_gpu_active());
    assert!(
        executor
            .fallback_reason()
            .is_some_and(|r| r.contains("cuda"))
    );
}

// ---- Configuration is honoured ----

#[test]
fn configured_device_id_reaches_the_device() {
    let (executor, _, requested) = fake_executor(GpuConfig::cuda().with_device(3), FakeMode::Ok);
    assert_eq!(*requested.lock().unwrap(), vec![Some(3)]);
    assert_eq!(executor.device().id, 3);
    let run = executor
        .evaluate_population_threshold_reported(
            &threshold_tensor(),
            &[1.0, 2.0],
            5.0,
            ThresholdOp::Equal,
        )
        .unwrap();
    assert_eq!(run.device_id, Some(3));

    let (_, _, auto) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    assert_eq!(*auto.lock().unwrap(), vec![None]);
}

#[test]
fn threads_per_block_is_passed_to_the_device() {
    let (mut executor, calls, _) =
        fake_executor(GpuConfig::cuda().with_threads_per_block(128), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    executor
        .execute(
            "condition_eval",
            &condition_tensor(),
            &threshold_params(1.0),
        )
        .unwrap();
    assert_eq!(
        calls.lock().unwrap()[0],
        FakeCall::Condition {
            entities: 4,
            features: 3,
            threads_per_block: 128,
            grid: 1,
        }
    );
}

#[test]
fn invalid_threads_per_block_falls_back_without_touching_the_device() {
    for tpb in [0usize, 2048] {
        let (executor, calls, _) =
            fake_executor(GpuConfig::cuda().with_threads_per_block(tpb), FakeMode::Ok);
        let run = executor
            .evaluate_population_threshold_reported(
                &threshold_tensor(),
                &[1.0, 2.0],
                5.0,
                ThresholdOp::Equal,
            )
            .unwrap();
        assert_eq!(run.path, ComputePath::Cpu);
        assert!(
            run.fallback_reason
                .as_deref()
                .is_some_and(|r| r.contains("threads_per_block")),
            "{:?}",
            run.fallback_reason
        );
        assert!(calls.lock().unwrap().is_empty());
    }
}

#[test]
fn zero_feature_and_zero_entity_tensors() {
    let (mut executor, _, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();

    let no_features = EntityTensor::new(3, 0);
    let run = executor
        .execute_reported("condition_eval", &no_features, &threshold_params(0.0))
        .unwrap();
    assert_eq!(run.path, ComputePath::Gpu);
    let got: Vec<f32> = (0..3).map(|i| run.output.get(i, 0).unwrap()).collect();
    assert_eq!(got, vec![1.0, 1.0, 1.0]);
    assert_eq!(cpu_condition_eval(&no_features, 0.0), vec![1.0, 1.0, 1.0]);
    let thr = executor
        .evaluate_population_threshold_reported(&no_features, &[], 0.0, ThresholdOp::Equal)
        .unwrap();
    assert_eq!(thr.output, vec![true, true, true]);

    let empty = EntityTensor::new(0, 2);
    let run = executor
        .evaluate_population_threshold_reported(&empty, &[1.0, 1.0], 0.0, ThresholdOp::Equal)
        .unwrap();
    assert!(run.output.is_empty());
}

// ---- Pure helpers ----

#[test]
fn ordinal_selection() {
    assert_eq!(select_ordinal(None, 2), Ok(0));
    assert_eq!(select_ordinal(Some(1), 2), Ok(1));
    assert!(select_ordinal(Some(2), 2).is_err());
    assert!(select_ordinal(None, 0).is_err());
    assert!(select_ordinal(Some(0), 0).is_err());
}

#[test]
fn launch_grid_sizes() {
    assert_eq!(launch_grid(1000, 256), Some(4));
    assert_eq!(launch_grid(256, 256), Some(1));
    assert_eq!(launch_grid(257, 256), Some(2));
    assert_eq!(launch_grid(0, 256), Some(0));
    assert_eq!(launch_grid(1, 0), None);
    // CUDA caps gridDim.x at 2^31 - 1 blocks.
    assert_eq!(launch_grid((i32::MAX as usize) * 2, 1), None);
    assert_eq!(launch_grid(i32::MAX as usize, 1), Some(i32::MAX as u32));
}

#[test]
fn kernel_sources_match_the_launch_abi() {
    assert_eq!(
        kernel_param_types(CUDA_CONDITION_SRC, "eval_condition"),
        Some(CONDITION_ABI.iter().map(|(c, _)| c.to_string()).collect())
    );
    assert_eq!(
        kernel_param_types(CUDA_THRESHOLD_SRC, "eval_threshold"),
        Some(THRESHOLD_ABI.iter().map(|(c, _)| c.to_string()).collect())
    );
    // Every C parameter has the byte size of the Rust value passed for it.
    for (c_type, rust_size) in CONDITION_ABI.iter().chain(THRESHOLD_ABI.iter()) {
        let c_size = match *c_type {
            "const float*" | "float*" | "unsigned long long" => 8,
            "float" | "int" => 4,
            other => panic!("unexpected C type {other}"),
        };
        assert_eq!(c_size, *rust_size, "{c_type}");
    }
    // The public kernel constructor hands out the same 64-bit-indexed source.
    assert_eq!(GpuKernel::condition_eval_cuda().source, CUDA_CONDITION_SRC);
    assert!(CUDA_CONDITION_SRC.contains("size_t idx"));
    assert!(CUDA_THRESHOLD_SRC.contains("size_t idx"));
}

#[test]
fn gpu_available_is_stable() {
    assert_eq!(gpu_available(), gpu_available());
}

#[test]
fn custom_kernel_with_a_different_abi_is_rejected_before_launch() {
    // The 0.1.6 condition kernel took `int` sizes; launching it with 64-bit
    // arguments would misread them on the device.
    let old_abi = r#"
extern "C" __global__ void legacy(const float* input, float* output,
    int num_entities, int num_features, float threshold) { }
"#;
    for (source, entry) in [
        (old_abi, "legacy"),
        ("no kernel here", "missing"),
        ("extern \"C\" __global__ void bare() {}", "bare"),
    ] {
        let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
        executor
            .add_kernel(GpuKernel::new(
                "custom".to_string(),
                source.to_string(),
                entry.to_string(),
                GpuBackend::Cuda,
            ))
            .unwrap();
        let err = executor
            .execute("custom", &condition_tensor(), &threshold_params(1.0))
            .unwrap_err();
        assert!(err.to_string().contains("parameter"), "{err}");
        assert!(calls.lock().unwrap().is_empty(), "{entry}");
    }
}

#[test]
fn executor_keeps_its_auto_traits() {
    fn assert_traits<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    assert_traits::<GpuExecutor>();
    assert_traits::<GpuExecution<EntityTensor>>();
}

/// Collects formatted tracing output.
#[derive(Clone, Default)]
struct LogSink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn warnings_during(f: impl FnOnce()) -> String {
    let sink = LogSink::default();
    let writer = sink.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let bytes = sink.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn fallback_is_logged_through_tracing() {
    let log = warnings_during(|| {
        let _ = GpuExecutor::new(GpuConfig::opencl()).unwrap();
    });
    assert!(log.contains("WARN") && log.contains("OpenCL"), "{log}");

    let log = warnings_during(|| {
        let (executor, _, _) = fake_executor(GpuConfig::cuda(), FakeMode::Fail);
        let run = executor
            .evaluate_population_threshold(
                &threshold_tensor(),
                &[1.0, 2.0],
                5.0,
                ThresholdOp::Equal,
            )
            .unwrap();
        assert_eq!(run.len(), 5);
    });
    assert!(
        log.contains("WARN") && log.contains("fake device failure"),
        "{log}"
    );

    let log = warnings_during(|| {
        let executor = GpuExecutor::with_backend_opener(GpuConfig::cuda(), |_| {
            Err("no driver here".to_string())
        });
        assert!(!executor.is_gpu_active());
    });
    assert!(
        log.contains("WARN") && log.contains("no driver here"),
        "{log}"
    );

    // A CPU executor that was asked for the CPU logs nothing.
    let log = warnings_during(|| {
        let _ = GpuExecutor::new(GpuConfig::default()).unwrap();
    });
    assert!(log.is_empty(), "{log}");
}

// ---- Built-in kernel recognition ----

/// A user kernel that reuses the built-in entry-point name but computes
/// something else (the first feature against the threshold).
const USER_EVAL_CONDITION_SRC: &str = r#"
extern "C" __global__ void eval_condition(const float* input, float* output,
    unsigned long long num_entities, unsigned long long num_features, float threshold)
{
    size_t idx = (size_t)blockIdx.x * (size_t)blockDim.x + (size_t)threadIdx.x;
    if (idx < num_entities) { output[idx] = input[idx * num_features] >= threshold; }
}
"#;

#[test]
fn user_source_with_the_builtin_entry_name_runs_as_custom() {
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::new(
            "mine".to_string(),
            USER_EVAL_CONDITION_SRC.to_string(),
            "eval_condition".to_string(),
            GpuBackend::Cuda,
        ))
        .unwrap();
    let run = executor
        .execute_reported("mine", &condition_tensor(), &threshold_params(1.0))
        .unwrap();
    assert_eq!(run.path, ComputePath::Gpu);
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        &[FakeCall::Custom {
            name: "mine".to_string(),
            entry_point: "eval_condition".to_string()
        }]
    );
}

#[test]
fn user_source_with_the_builtin_entry_name_has_no_cpu_path() {
    let mut executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    executor
        .add_kernel(GpuKernel::new(
            "mine".to_string(),
            USER_EVAL_CONDITION_SRC.to_string(),
            "eval_condition".to_string(),
            GpuBackend::CpuFallback,
        ))
        .unwrap();
    let err = executor
        .execute("mine", &condition_tensor(), &threshold_params(1.0))
        .unwrap_err();
    assert!(err.to_string().contains("no CPU implementation"), "{err}");
}

#[test]
fn builtin_condition_kernels_are_recognised_for_every_backend() {
    // CUDA: the executor's own validated kernel on the device.
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    executor
        .execute(
            "condition_eval",
            &condition_tensor(),
            &threshold_params(5.0),
        )
        .unwrap();
    assert!(matches!(
        calls.lock().unwrap().as_slice(),
        [FakeCall::Condition { .. }]
    ));

    // OpenCL and WebGPU executors run their built-in kernel on the CPU.
    let input = condition_tensor();
    let want = cpu_condition_eval(&input, 5.0);
    for (config, kernel) in [
        (GpuConfig::opencl(), GpuKernel::condition_eval_opencl()),
        (GpuConfig::webgpu(), GpuKernel::condition_eval_webgpu()),
        (GpuConfig::default(), GpuKernel::condition_eval_cpu()),
    ] {
        let mut executor = GpuExecutor::new(config).unwrap();
        executor.add_kernel(kernel).unwrap();
        let run = executor
            .execute_reported("condition_eval", &input, &threshold_params(5.0))
            .unwrap();
        assert_eq!(run.path, ComputePath::Cpu);
        let got: Vec<f32> = (0..4).map(|i| run.output.get(i, 0).unwrap()).collect();
        assert_eq!(got, want);
    }
}

#[test]
fn builtin_source_for_another_backend_is_not_the_builtin_kernel() {
    // The OpenCL source registered as a CUDA kernel is not the CUDA built-in;
    // it is treated as user source and its OpenCL signature is rejected.
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::new(
            "cl".to_string(),
            GpuKernel::condition_eval_opencl().source,
            "eval_condition".to_string(),
            GpuBackend::Cuda,
        ))
        .unwrap();
    assert!(
        executor
            .execute("cl", &condition_tensor(), &threshold_params(1.0))
            .is_err()
    );
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn builtin_source_survives_reindentation() {
    // A built-in kernel whose source was re-indented (for example by a
    // serialisation round trip) is still the built-in kernel.
    let mut kernel = GpuKernel::condition_eval_cuda();
    kernel.source = kernel
        .source
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n");
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor.add_kernel(kernel).unwrap();
    executor
        .execute(
            "condition_eval",
            &condition_tensor(),
            &threshold_params(5.0),
        )
        .unwrap();
    assert!(matches!(
        calls.lock().unwrap().as_slice(),
        [FakeCall::Condition { .. }]
    ));
}

// ---- Signature parsing ----

fn condition_types() -> Option<Vec<String>> {
    Some(CONDITION_ABI.iter().map(|(c, _)| c.to_string()).collect())
}

#[test]
fn signature_parsing_accepts_common_spellings() {
    let spellings = [
        // Whitespace before the parenthesis.
        "extern \"C\" __global__ void k (const float* input, float* output, \
         unsigned long long n, unsigned long long f, float t) {}",
        // `__restrict__` / `restrict` qualifiers.
        "extern \"C\" __global__ void k(const float* __restrict__ input, \
         float* __restrict__ output, unsigned long long n, unsigned long long f, float t) {}",
        "extern \"C\" __global__ void k(const float* restrict input, float* restrict output, \
         unsigned long long n, unsigned long long f, float t) {}",
        // Top-level `const` after the star.
        "extern \"C\" __global__ void k(const float *const input, float *const output, \
         const unsigned long long n, unsigned long long f, const float t) {}",
        // Comments inside the parameter list, including ones with `(`, `)` and `,`.
        "extern \"C\" __global__ void k(\n  const float* input, // rows (entity-major), packed\n  \
         float* output, /* one flag (0 or 1) per entity */\n  unsigned long long n,\n  \
         unsigned long long f,\n  float t\n) {}",
        // Newline between the name and the parenthesis.
        "extern \"C\" __global__ void\nk\n(const float* input, float* output, \
         unsigned long long n, unsigned long long f, float t) {}",
    ];
    for source in spellings {
        assert_eq!(
            kernel_param_types(source, "k"),
            condition_types(),
            "{source}"
        );
    }
}

#[test]
fn signature_parsing_matches_whole_names_and_skips_comments() {
    // `k2` and a commented-out `k` are not the entry point `k`.
    let source = "// void k(int x) {}\n\
                  /* void k(int y) {} */\n\
                  extern \"C\" __global__ void k2(int z) {}\n\
                  extern \"C\" __global__ void k(const float* input, float* output, \
                  unsigned long long n, unsigned long long f, float t) {}";
    assert_eq!(kernel_param_types(source, "k"), condition_types());
    assert_eq!(
        kernel_param_types(source, "k2"),
        Some(vec!["int".to_string()])
    );
    assert_eq!(kernel_param_types("void kk(int a) {}", "k"), None);
}

#[test]
fn custom_kernel_with_qualified_parameters_runs() {
    let source = "extern \"C\" __global__ void my_entry (const float* __restrict__ input, \
                  float* __restrict__ output, unsigned long long n, unsigned long long f, \
                  float t) {}";
    let (mut executor, calls, _) = fake_executor(GpuConfig::cuda(), FakeMode::Ok);
    executor
        .add_kernel(GpuKernel::new(
            "custom".to_string(),
            source.to_string(),
            "my_entry".to_string(),
            GpuBackend::Cuda,
        ))
        .unwrap();
    executor
        .execute("custom", &condition_tensor(), &threshold_params(1.0))
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
}
