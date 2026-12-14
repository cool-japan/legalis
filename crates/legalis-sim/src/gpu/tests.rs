//! Unit tests for the public GPU-module types and the CPU model.

use super::*;

#[test]
fn test_gpu_device_creation() {
    let device = GpuDevice::cpu_fallback();
    assert_eq!(device.backend, GpuBackend::CpuFallback);
    assert!(!device.is_gpu());
}

#[test]
fn test_gpu_config_cuda() {
    let config = GpuConfig::cuda();
    assert_eq!(config.backend, GpuBackend::Cuda);
    assert_eq!(config.batch_size, 1024);
}

#[test]
fn test_gpu_config_opencl() {
    let config = GpuConfig::opencl();
    assert_eq!(config.backend, GpuBackend::OpenCL);
}

#[test]
fn test_gpu_config_webgpu() {
    let config = GpuConfig::webgpu();
    assert_eq!(config.backend, GpuBackend::WebGPU);
    assert_eq!(config.batch_size, 512);
}

#[test]
fn test_gpu_config_builder() {
    let config = GpuConfig::cuda()
        .with_device(1)
        .with_batch_size(2048)
        .with_threads_per_block(512);
    assert_eq!(config.device_id, Some(1));
    assert_eq!(config.batch_size, 2048);
    assert_eq!(config.threads_per_block, 512);
}

#[test]
fn test_entity_tensor_creation() {
    let tensor = EntityTensor::new(100, 10);
    assert_eq!(tensor.shape, (100, 10));
    assert_eq!(tensor.data.len(), 1000);
    assert_eq!(tensor.num_entities(), 100);
    assert_eq!(tensor.num_features(), 10);
}

#[test]
fn test_entity_tensor_get_set() {
    let mut tensor = EntityTensor::new(10, 5);
    tensor.set(3, 2, 42.5).unwrap();
    assert_eq!(tensor.get(3, 2), Some(42.5));
}

#[test]
fn test_entity_tensor_bounds() {
    let mut tensor = EntityTensor::new(10, 5);
    assert!(tensor.set(10, 0, 1.0).is_err());
    assert!(tensor.set(0, 5, 1.0).is_err());
    assert_eq!(tensor.get(10, 0), None);
    assert_eq!(tensor.get(0, 5), None);
}

#[test]
fn test_entity_tensor_row() {
    let mut tensor = EntityTensor::new(3, 4);
    tensor.set(1, 0, 1.0).unwrap();
    tensor.set(1, 1, 2.0).unwrap();
    tensor.set(1, 2, 3.0).unwrap();
    tensor.set(1, 3, 4.0).unwrap();

    let row = tensor.get_row(1).unwrap();
    assert_eq!(row, &[1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn test_entity_tensor_column() {
    let mut tensor = EntityTensor::new(3, 4);
    tensor.set(0, 1, 10.0).unwrap();
    tensor.set(1, 1, 20.0).unwrap();
    tensor.set(2, 1, 30.0).unwrap();

    let col = tensor.get_column(1).unwrap();
    assert_eq!(col, vec![10.0, 20.0, 30.0]);
}

#[test]
fn test_gpu_kernel_cuda() {
    let kernel = GpuKernel::condition_eval_cuda();
    assert_eq!(kernel.backend, GpuBackend::Cuda);
    assert_eq!(kernel.entry_point, "eval_condition");
    assert!(!kernel.source.is_empty());
}

#[test]
fn test_gpu_kernel_opencl() {
    let kernel = GpuKernel::condition_eval_opencl();
    assert_eq!(kernel.backend, GpuBackend::OpenCL);
    assert!(!kernel.source.is_empty());
}

#[test]
fn test_gpu_kernel_webgpu() {
    let kernel = GpuKernel::condition_eval_webgpu();
    assert_eq!(kernel.backend, GpuBackend::WebGPU);
    assert!(!kernel.source.is_empty());
}

#[test]
fn test_memory_pool_allocate() {
    let mut pool = GpuMemoryPool::new(GpuBackend::Cuda);
    let block1 = pool.allocate(1024).unwrap();
    let block2 = pool.allocate(2048).unwrap();
    assert_ne!(block1, block2);
    assert_eq!(pool.num_allocated_blocks(), 2);
    assert_eq!(pool.total_allocated(), 3072);
}

#[test]
fn test_memory_pool_free() {
    let mut pool = GpuMemoryPool::new(GpuBackend::Cuda);
    let block = pool.allocate(1024).unwrap();
    pool.free(block).unwrap();
    assert_eq!(pool.num_allocated_blocks(), 0);
    assert_eq!(pool.num_free_blocks(), 1);
}

#[test]
fn test_memory_pool_reuse() {
    let mut pool = GpuMemoryPool::new(GpuBackend::Cuda);
    let block1 = pool.allocate(1024).unwrap();
    pool.free(block1).unwrap();
    let block2 = pool.allocate(1024).unwrap();
    assert_eq!(block1, block2); // Should reuse the same block
    assert_eq!(pool.total_allocated(), 1024);
}

#[test]
fn test_memory_pool_reset() {
    let mut pool = GpuMemoryPool::new(GpuBackend::Cuda);
    pool.allocate(1024).unwrap();
    pool.allocate(2048).unwrap();
    pool.reset();
    assert_eq!(pool.num_allocated_blocks(), 0);
    assert_eq!(pool.total_allocated(), 0);
}

#[test]
fn test_gpu_executor_creation() {
    let config = GpuConfig::cuda();
    let executor = GpuExecutor::new(config).unwrap();
    // Without the `cuda` feature (or with no GPU at runtime) the executor
    // falls back to the CPU device; with the feature and a real CUDA device
    // present it initialises the GPU backend instead.
    if executor.is_gpu_active() {
        assert_eq!(executor.device().backend, GpuBackend::Cuda);
    } else {
        assert_eq!(executor.device().backend, GpuBackend::CpuFallback);
    }
}

#[test]
fn test_gpu_executor_add_kernel() {
    let config = GpuConfig::default();
    let mut executor = GpuExecutor::new(config).unwrap();
    let kernel = GpuKernel::new(
        "test".to_string(),
        "code".to_string(),
        "main".to_string(),
        GpuBackend::CpuFallback,
    );
    executor.add_kernel(kernel).unwrap();
}

#[test]
fn test_gpu_executor_kernel_mismatch() {
    let config = GpuConfig::default();
    let mut executor = GpuExecutor::new(config).unwrap();
    let kernel = GpuKernel::condition_eval_cuda();
    assert!(executor.add_kernel(kernel).is_err());
}

#[test]
fn test_gpu_executor_execute() {
    let config = GpuConfig::default();
    let mut executor = GpuExecutor::new(config).unwrap();

    // The built-in sum-threshold kernel has a CPU implementation.
    let mut kernel = GpuKernel::condition_eval_cpu();
    kernel.name = "test".to_string();
    executor.add_kernel(kernel).unwrap();

    let mut input = EntityTensor::new(5, 3);
    input.entity_ids = vec![
        "e1".to_string(),
        "e2".to_string(),
        "e3".to_string(),
        "e4".to_string(),
        "e5".to_string(),
    ];
    for i in 0..5 {
        for j in 0..3 {
            input.set(i, j, (i * 3 + j) as f32).unwrap();
        }
    }

    let mut params = HashMap::new();
    params.insert("threshold".to_string(), 5.0);

    let output = executor.execute("test", &input, &params).unwrap();
    assert_eq!(output.num_entities(), 5);
    assert_eq!(output.num_features(), 1);
    // Row sums are 3, 12, 21, 30, 39; only the first is below 5.
    let flags: Vec<f32> = (0..5).map(|i| output.get(i, 0).unwrap()).collect();
    assert_eq!(flags, vec![0.0, 1.0, 1.0, 1.0, 1.0]);
}

#[test]
fn test_gpu_executor_list_devices() {
    let devices = GpuExecutor::list_devices();
    assert!(!devices.is_empty());
    // With the `cuda` feature and a real device the first entry is a GPU;
    // otherwise it is the CPU fallback device.
    if gpu_available() {
        assert!(devices[0].is_gpu());
    } else {
        assert_eq!(devices[0].backend, GpuBackend::CpuFallback);
    }
}

#[test]
fn test_gpu_executor_memory_stats() {
    let config = GpuConfig::cuda();
    let executor = GpuExecutor::new(config).unwrap();
    let (total, allocated, free) = executor.memory_stats();
    assert_eq!(total, 0);
    assert_eq!(allocated, 0);
    assert_eq!(free, 0);
}

#[test]
fn test_device_memory_utilization() {
    let mut device = GpuDevice::cpu_fallback();
    device.total_memory = 1000;
    device.available_memory = 600;
    assert_eq!(device.memory_utilization(), 40.0);
}

#[test]
fn test_device_memory_utilization_zero() {
    let device = GpuDevice::cpu_fallback();
    assert_eq!(device.memory_utilization(), 0.0);
}

// ---- Threshold evaluation (CPU; always compiled) ----

fn small_tensor() -> EntityTensor {
    // 3 entities x 2 features; weighted totals (mult [1, 2]) are 5, 3, 1.5.
    let mut input = EntityTensor::new(3, 2);
    for (i, row) in [[1.0f32, 2.0], [3.0, 0.0], [0.5, 0.5]].iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            input.set(i, j, *v).unwrap();
        }
    }
    input
}

#[test]
fn test_threshold_op_codes_and_apply() {
    assert_eq!(ThresholdOp::Equal.op_code(), 0);
    assert_eq!(ThresholdOp::LessOrEqual.op_code(), 5);
    assert!(ThresholdOp::GreaterOrEqual.apply(5.0, 5.0));
    assert!(!ThresholdOp::GreaterThan.apply(5.0, 5.0));
    assert!(ThresholdOp::LessThan.apply(1.0, 2.0));
    assert!(ThresholdOp::Equal.apply(3.0, 3.0));
    assert!(ThresholdOp::NotEqual.apply(3.0, 4.0));
}

#[test]
fn test_cpu_evaluate_threshold() {
    let input = small_tensor();
    let res = cpu_evaluate_threshold(&input, &[1.0, 2.0], 3.0, ThresholdOp::GreaterOrEqual);
    assert_eq!(res, vec![true, true, false]);
}

#[test]
fn test_evaluate_population_threshold_cpu_path() {
    // Default config uses the CPU fallback backend (even when the `cuda`
    // feature is compiled in), so this exercises the CPU path.
    let executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    let input = small_tensor();
    let res = executor
        .evaluate_population_threshold(&input, &[1.0, 2.0], 3.0, ThresholdOp::GreaterOrEqual)
        .unwrap();
    assert_eq!(res, vec![true, true, false]);
}

#[test]
fn test_evaluate_population_threshold_multiplier_mismatch() {
    let executor = GpuExecutor::new(GpuConfig::default()).unwrap();
    let input = EntityTensor::new(2, 3);
    let result = executor.evaluate_population_threshold(&input, &[1.0], 0.0, ThresholdOp::Equal);
    assert!(result.is_err());
}

#[test]
fn test_gpu_available_does_not_panic() {
    // True only with the `cuda` feature and a real device; must never panic.
    let _ = gpu_available();
}
