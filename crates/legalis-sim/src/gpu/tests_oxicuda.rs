//! Tests of the real OxiCUDA device (`cuda` feature).
//!
//! Each test opens the device itself and returns early, with a message on
//! stderr, when no CUDA driver or device is present on the host.

use super::backend::{KernelBackend, LaunchShape};
use super::oxicuda_backend::{OxiCudaBackend, list_cuda_devices};
use super::*;
use std::collections::HashMap;

fn open_or_skip(test: &str, device_id: Option<usize>) -> Option<OxiCudaBackend> {
    match OxiCudaBackend::open(device_id) {
        Ok(backend) => Some(backend),
        Err(reason) => {
            eprintln!("skipping {test}: no usable CUDA device ({reason})");
            None
        }
    }
}

fn sample_tensor(entities: usize, features: usize) -> EntityTensor {
    let mut t = EntityTensor::new(entities, features);
    for i in 0..entities {
        for j in 0..features {
            // Small integers and halves are exact in f32, so sums are exact.
            let v = ((i * 7 + j * 3) % 11) as f32 * 0.5;
            t.set(i, j, v).unwrap();
        }
    }
    t
}

fn shape(entities: usize, tpb: u32) -> LaunchShape {
    LaunchShape {
        threads_per_block: tpb,
        grid: validate::launch_grid(entities, tpb).unwrap(),
    }
}

#[test]
fn oxicuda_open_without_driver_is_an_error_not_a_panic() {
    // On a host without CUDA this must return Err; with CUDA it must succeed.
    match OxiCudaBackend::open(None) {
        Ok(backend) => assert_eq!(backend.descriptor().backend, GpuBackend::Cuda),
        Err(reason) => assert!(!reason.is_empty()),
    }
    // An out-of-range ordinal is always an error.
    assert!(OxiCudaBackend::open(Some(usize::MAX)).is_err());
}

#[test]
fn oxicuda_condition_matches_cpu() {
    let Some(backend) = open_or_skip("oxicuda_condition_matches_cpu", None) else {
        return;
    };
    for (entities, features) in [(1usize, 1usize), (5, 3), (1000, 7), (4097, 2), (3, 0)] {
        let input = sample_tensor(entities, features);
        for threshold in [0.0f32, 2.5, 10.0] {
            let gpu = backend
                .condition_eval(&input, threshold, shape(entities, 256))
                .unwrap();
            assert_eq!(gpu, cpu_condition_eval(&input, threshold));
        }
    }
}

#[test]
fn oxicuda_threshold_matches_cpu_all_ops() {
    let Some(backend) = open_or_skip("oxicuda_threshold_matches_cpu_all_ops", None) else {
        return;
    };
    let input = sample_tensor(2049, 4);
    let multipliers = [1.0f32, 2.0, 0.5, -1.0];
    for op in [
        ThresholdOp::Equal,
        ThresholdOp::NotEqual,
        ThresholdOp::GreaterThan,
        ThresholdOp::GreaterOrEqual,
        ThresholdOp::LessThan,
        ThresholdOp::LessOrEqual,
    ] {
        let raw = backend
            .weighted_threshold(&input, &multipliers, 3.0, op, shape(2049, 128))
            .unwrap();
        let gpu: Vec<bool> = raw.into_iter().map(|v| v != 0.0).collect();
        assert_eq!(
            gpu,
            cpu_evaluate_threshold(&input, &multipliers, 3.0, op),
            "{op:?}"
        );
    }
}

#[test]
fn oxicuda_custom_kernel_runs() {
    let Some(backend) = open_or_skip("oxicuda_custom_kernel_runs", None) else {
        return;
    };
    // Custom kernels share the condition ABI; this one flags rows whose first
    // feature is at least the threshold.
    let kernel = GpuKernel::new(
        "first_feature".to_string(),
        r#"
extern "C" __global__ void first_feature(
    const float* input, float* output,
    unsigned long long num_entities, unsigned long long num_features,
    float threshold)
{
    size_t idx = (size_t)blockIdx.x * (size_t)blockDim.x + (size_t)threadIdx.x;
    if (idx < num_entities) {
        output[idx] = (input[idx * num_features] >= threshold) ? 1.0f : 0.0f;
    }
}
"#
        .to_string(),
        "first_feature".to_string(),
        GpuBackend::Cuda,
    );
    let input = sample_tensor(300, 2);
    let gpu = backend
        .custom(&kernel, &input, 2.0, shape(300, 64))
        .unwrap();
    let want: Vec<f32> = (0..300)
        .map(|i| f32::from(u8::from(input.get(i, 0).unwrap() >= 2.0)))
        .collect();
    assert_eq!(gpu, want);
}

#[test]
fn oxicuda_backend_works_from_other_threads() {
    let Some(backend) = open_or_skip("oxicuda_backend_works_from_other_threads", None) else {
        return;
    };
    let backend = std::sync::Arc::new(backend);
    let input = sample_tensor(512, 3);
    let want = cpu_condition_eval(&input, 4.0);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let backend = std::sync::Arc::clone(&backend);
            let input = input.clone();
            std::thread::spawn(move || backend.condition_eval(&input, 4.0, shape(512, 256)))
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap().unwrap(), want);
    }
}

#[test]
fn oxicuda_executor_end_to_end() {
    if open_or_skip("oxicuda_executor_end_to_end", None).is_none() {
        return;
    }
    let mut executor = GpuExecutor::new(GpuConfig::cuda().with_device(0)).unwrap();
    assert!(executor.is_gpu_active());
    assert_eq!(executor.device().id, 0);
    executor
        .add_kernel(GpuKernel::condition_eval_cuda())
        .unwrap();
    let input = sample_tensor(10, 3);
    let mut params = HashMap::new();
    params.insert("threshold".to_string(), 3.0);
    let run = executor
        .execute_reported("condition_eval", &input, &params)
        .unwrap();
    assert_eq!(run.path, ComputePath::Gpu);
    let got: Vec<f32> = (0..10).map(|i| run.output.get(i, 0).unwrap()).collect();
    assert_eq!(got, cpu_condition_eval(&input, 3.0));
    assert!(GpuExecutor::list_devices().iter().any(|d| d.is_gpu()));
    assert!(!list_cuda_devices().is_empty());
}

#[test]
fn oxicuda_backend_leaves_the_callers_context_alone() {
    use oxicuda_driver::Context;
    // Before any backend exists the thread has no current context.
    let Some(before) = Context::current_raw().ok() else {
        eprintln!("skipping oxicuda_backend_leaves_the_callers_context_alone: no CUDA driver");
        return;
    };
    let Some(backend) = open_or_skip("oxicuda_backend_leaves_the_callers_context_alone", None)
    else {
        return;
    };
    // Opening did not push the new context onto this thread's stack.
    assert_eq!(Context::current_raw().unwrap(), before);
    let input = sample_tensor(10, 3);
    backend.condition_eval(&input, 1.0, shape(10, 64)).unwrap();
    backend
        .weighted_threshold(
            &input,
            &[1.0, 2.0, 3.0],
            4.0,
            ThresholdOp::GreaterThan,
            shape(10, 64),
        )
        .unwrap();
    // Each operation restored whatever was current before it.
    assert_eq!(Context::current_raw().unwrap(), before);
    drop(backend);
    assert_eq!(Context::current_raw().unwrap(), before);
}
