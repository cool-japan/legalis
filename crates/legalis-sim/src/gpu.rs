//! GPU Acceleration for Simulations
//!
//! This module provides GPU acceleration for large-scale simulations.
//!
//! The CUDA backend (optional `cuda` feature) runs on the Pure-Rust OxiCUDA
//! crates: `oxicuda-driver`, `oxicuda-nvrtc`, `oxicuda-memory` and
//! `oxicuda-launch`. They load the CUDA driver and NVRTC at run time, so
//! building needs no CUDA SDK and hosts without a GPU get a typed error, never
//! a crash. Kernels are compiled with `--fmad=false`, so the device rounds like
//! the CPU implementation.
//!
//! OpenCL and WebGPU are configuration options only: computations configured
//! for them run on the CPU. Every CPU fallback (backend not implemented, no
//! `cuda` feature, no driver or device, device failure) is logged through
//! `tracing` and reported by [`GpuExecutor::fallback_reason`] and by the
//! [`GpuExecution`] that the `*_reported` methods return.
//!
//! legalis does not use the SciRS2 stack, so the GPU path binds OxiCUDA
//! directly instead of going through `scirs2-core::gpu`.

use crate::{SimResult, SimulationError};
use legalis_core::LegalEntity;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod backend;
mod cpu;
mod dispatch;
mod kernels_src;
mod report;
mod validate;

#[cfg(test)]
mod fake;
#[cfg(feature = "cuda")]
mod oxicuda_backend;

pub use cpu::{cpu_condition_eval, cpu_evaluate_threshold};
pub use report::{ComputePath, GpuExecution};

/// GPU backend type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GpuBackend {
    /// CUDA backend (NVIDIA GPUs)
    Cuda,
    /// OpenCL backend (cross-platform)
    OpenCL,
    /// WebGPU backend (browser/cross-platform)
    WebGPU,
    /// CPU fallback (no GPU)
    #[default]
    CpuFallback,
}

/// GPU device information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuDevice {
    /// Device name
    pub name: String,
    /// Device ID
    pub id: usize,
    /// Backend type
    pub backend: GpuBackend,
    /// Total memory in bytes
    pub total_memory: u64,
    /// Available memory in bytes
    pub available_memory: u64,
    /// Compute capability (for CUDA)
    pub compute_capability: Option<(u32, u32)>,
    /// Maximum work group size
    pub max_work_group_size: usize,
    /// Maximum threads per block
    pub max_threads_per_block: usize,
}

impl GpuDevice {
    /// Create a CPU fallback device
    pub fn cpu_fallback() -> Self {
        GpuDevice {
            name: "CPU".to_string(),
            id: 0,
            backend: GpuBackend::CpuFallback,
            total_memory: 0,
            available_memory: 0,
            compute_capability: None,
            max_work_group_size: 1,
            max_threads_per_block: 1,
        }
    }

    /// Check if this is a GPU device
    pub fn is_gpu(&self) -> bool {
        self.backend != GpuBackend::CpuFallback
    }

    /// Get memory utilization percentage
    pub fn memory_utilization(&self) -> f64 {
        if self.total_memory == 0 {
            0.0
        } else {
            ((self.total_memory - self.available_memory) as f64 / self.total_memory as f64) * 100.0
        }
    }
}

/// GPU configuration for simulations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuConfig {
    /// Preferred backend
    pub backend: GpuBackend,
    /// Device ID to use (None = auto-select)
    pub device_id: Option<usize>,
    /// Batch size for GPU processing
    pub batch_size: usize,
    /// Number of threads per block (CUDA/OpenCL)
    pub threads_per_block: usize,
    /// Enable tensor optimization
    pub use_tensor_ops: bool,
    /// Enable memory pooling
    pub use_memory_pool: bool,
    /// Maximum memory usage in bytes (None = unlimited)
    pub max_memory_bytes: Option<u64>,
}

impl Default for GpuConfig {
    fn default() -> Self {
        GpuConfig {
            backend: GpuBackend::CpuFallback,
            device_id: None,
            batch_size: 1024,
            threads_per_block: 256,
            use_tensor_ops: true,
            use_memory_pool: true,
            max_memory_bytes: None,
        }
    }
}

impl GpuConfig {
    /// Create a CUDA configuration
    pub fn cuda() -> Self {
        GpuConfig {
            backend: GpuBackend::Cuda,
            ..Default::default()
        }
    }

    /// Create an OpenCL configuration
    pub fn opencl() -> Self {
        GpuConfig {
            backend: GpuBackend::OpenCL,
            ..Default::default()
        }
    }

    /// Create a WebGPU configuration
    pub fn webgpu() -> Self {
        GpuConfig {
            backend: GpuBackend::WebGPU,
            batch_size: 512, // Smaller batches for web
            ..Default::default()
        }
    }

    /// Set device ID
    pub fn with_device(mut self, device_id: usize) -> Self {
        self.device_id = Some(device_id);
        self
    }

    /// Set batch size
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Set threads per block
    pub fn with_threads_per_block(mut self, threads: usize) -> Self {
        self.threads_per_block = threads;
        self
    }
}

/// Tensor representation of entity data for GPU processing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityTensor {
    /// Shape of the tensor [num_entities, num_features]
    pub shape: (usize, usize),
    /// Flattened data in row-major order
    pub data: Vec<f32>,
    /// Feature names
    pub feature_names: Vec<String>,
    /// Entity IDs (for mapping back to entities)
    pub entity_ids: Vec<String>,
}

impl EntityTensor {
    /// Create a new entity tensor
    pub fn new(num_entities: usize, num_features: usize) -> Self {
        EntityTensor {
            shape: (num_entities, num_features),
            data: vec![0.0; num_entities * num_features],
            feature_names: Vec::new(),
            entity_ids: Vec::new(),
        }
    }

    /// Create from entities
    pub fn from_entities<E: LegalEntity>(
        entities: &[E],
        feature_names: &[&str],
    ) -> SimResult<Self> {
        if entities.is_empty() {
            return Err(SimulationError::InvalidPopulation(
                "Cannot create tensor from empty entity list".to_string(),
            ));
        }

        let num_entities = entities.len();
        let num_features = feature_names.len();
        let mut data = Vec::with_capacity(num_entities * num_features);
        let mut entity_ids = Vec::with_capacity(num_entities);

        for entity in entities {
            entity_ids.push(entity.id().to_string());
            for feature_name in feature_names {
                let value = entity
                    .get_attribute(feature_name)
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(0.0) as f32;
                data.push(value);
            }
        }

        Ok(EntityTensor {
            shape: (num_entities, num_features),
            data,
            feature_names: feature_names.iter().map(|s| s.to_string()).collect(),
            entity_ids,
        })
    }

    /// Check that `data` holds exactly `shape.0 * shape.1` values.
    ///
    /// `shape` and `data` are public (and deserialisable), so they can
    /// disagree. Every [`GpuExecutor`] computation calls this before any value
    /// is read or copied to a device.
    ///
    /// # Errors
    ///
    /// [`SimulationError::InvalidParameter`] when the shape overflows `usize`
    /// or does not match the data length.
    pub fn validate(&self) -> SimResult<()> {
        let (entities, features) = self.shape;
        let expected = entities.checked_mul(features).ok_or_else(|| {
            SimulationError::InvalidParameter(format!(
                "tensor shape {entities}x{features} overflows usize"
            ))
        })?;
        if expected != self.data.len() {
            return Err(SimulationError::InvalidParameter(format!(
                "tensor shape {entities}x{features} needs {expected} values, data has {}",
                self.data.len()
            )));
        }
        Ok(())
    }

    /// Flat index of a position, or `None` outside the shape.
    fn index(&self, entity_idx: usize, feature_idx: usize) -> Option<usize> {
        if entity_idx >= self.shape.0 || feature_idx >= self.shape.1 {
            return None;
        }
        entity_idx
            .checked_mul(self.shape.1)?
            .checked_add(feature_idx)
    }

    /// Get value at position (`None` outside the shape or past the data).
    pub fn get(&self, entity_idx: usize, feature_idx: usize) -> Option<f32> {
        self.data.get(self.index(entity_idx, feature_idx)?).copied()
    }

    /// Set value at position
    pub fn set(&mut self, entity_idx: usize, feature_idx: usize, value: f32) -> SimResult<()> {
        let slot = self
            .index(entity_idx, feature_idx)
            .and_then(|i| self.data.get_mut(i))
            .ok_or_else(|| {
                SimulationError::InvalidParameter("Tensor index out of bounds".to_string())
            })?;
        *slot = value;
        Ok(())
    }

    /// Get number of entities
    pub fn num_entities(&self) -> usize {
        self.shape.0
    }

    /// Get number of features
    pub fn num_features(&self) -> usize {
        self.shape.1
    }

    /// Get row (all features for one entity)
    pub fn get_row(&self, entity_idx: usize) -> Option<&[f32]> {
        if entity_idx >= self.shape.0 {
            return None;
        }
        let start = entity_idx.checked_mul(self.shape.1)?;
        let end = start.checked_add(self.shape.1)?;
        self.data.get(start..end)
    }

    /// Get column (one feature for all entities)
    pub fn get_column(&self, feature_idx: usize) -> Option<Vec<f32>> {
        if feature_idx >= self.shape.1 {
            return None;
        }
        (0..self.shape.0)
            .map(|entity_idx| self.get(entity_idx, feature_idx))
            .collect()
    }
}

/// GPU kernel for condition evaluation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuKernel {
    /// Kernel name
    pub name: String,
    /// Kernel source code (backend-specific)
    pub source: String,
    /// Entry point function name
    pub entry_point: String,
    /// Backend this kernel is for
    pub backend: GpuBackend,
}

impl GpuKernel {
    /// Create a new kernel
    pub fn new(name: String, source: String, entry_point: String, backend: GpuBackend) -> Self {
        GpuKernel {
            name,
            source,
            entry_point,
            backend,
        }
    }

    /// Create a condition evaluation kernel for CUDA.
    ///
    /// This is the source the executor's own CUDA path compiles: it indexes
    /// with `size_t` and takes its sizes as `unsigned long long`
    /// (`const float* input, float* output, unsigned long long num_entities,
    /// unsigned long long num_features, float threshold`).
    pub fn condition_eval_cuda() -> Self {
        GpuKernel::new(
            "condition_eval".to_string(),
            kernels_src::CUDA_CONDITION_SRC.to_string(),
            kernels_src::CONDITION_ENTRY.to_string(),
            GpuBackend::Cuda,
        )
    }

    /// Create a condition evaluation kernel for OpenCL
    pub fn condition_eval_opencl() -> Self {
        GpuKernel::new(
            "condition_eval".to_string(),
            kernels_src::OPENCL_CONDITION_SRC.to_string(),
            kernels_src::CONDITION_ENTRY.to_string(),
            GpuBackend::OpenCL,
        )
    }

    /// Create a condition evaluation kernel for WebGPU (WGSL)
    pub fn condition_eval_webgpu() -> Self {
        GpuKernel::new(
            "condition_eval".to_string(),
            kernels_src::WGSL_CONDITION_SRC.to_string(),
            kernels_src::CONDITION_ENTRY.to_string(),
            GpuBackend::WebGPU,
        )
    }

    /// Create the built-in condition evaluation kernel for a CPU executor
    /// ([`GpuBackend::CpuFallback`]).
    ///
    /// It carries the CUDA source of [`GpuKernel::condition_eval_cuda`]; on a
    /// CPU executor [`GpuExecutor::execute`] runs the equivalent CPU
    /// implementation ([`cpu_condition_eval`]).
    pub fn condition_eval_cpu() -> Self {
        GpuKernel::new(
            "condition_eval".to_string(),
            kernels_src::CUDA_CONDITION_SRC.to_string(),
            kernels_src::CONDITION_ENTRY.to_string(),
            GpuBackend::CpuFallback,
        )
    }
}

/// GPU memory pool for efficient allocation
#[derive(Debug)]
pub struct GpuMemoryPool {
    /// Backend type
    #[allow(dead_code)]
    backend: GpuBackend,
    /// Total allocated memory
    total_allocated: u64,
    /// Free blocks by size
    free_blocks: HashMap<usize, Vec<usize>>,
    /// Allocated blocks
    allocated_blocks: HashMap<usize, usize>,
}

impl GpuMemoryPool {
    /// Create a new memory pool
    pub fn new(backend: GpuBackend) -> Self {
        GpuMemoryPool {
            backend,
            total_allocated: 0,
            free_blocks: HashMap::new(),
            allocated_blocks: HashMap::new(),
        }
    }

    /// Allocate memory
    pub fn allocate(&mut self, size: usize) -> SimResult<usize> {
        // Check if we have a free block of this size
        if let Some(blocks) = self.free_blocks.get_mut(&size)
            && let Some(block_id) = blocks.pop()
        {
            self.allocated_blocks.insert(block_id, size);
            return Ok(block_id);
        }

        // Allocate new block
        let block_id = self.allocated_blocks.len();
        self.allocated_blocks.insert(block_id, size);
        self.total_allocated += size as u64;
        Ok(block_id)
    }

    /// Free memory
    pub fn free(&mut self, block_id: usize) -> SimResult<()> {
        if let Some(size) = self.allocated_blocks.remove(&block_id) {
            self.free_blocks.entry(size).or_default().push(block_id);
            Ok(())
        } else {
            Err(SimulationError::InvalidParameter(
                "Invalid block ID".to_string(),
            ))
        }
    }

    /// Get total allocated memory
    pub fn total_allocated(&self) -> u64 {
        self.total_allocated
    }

    /// Get number of free blocks
    pub fn num_free_blocks(&self) -> usize {
        self.free_blocks.values().map(|v| v.len()).sum()
    }

    /// Get number of allocated blocks
    pub fn num_allocated_blocks(&self) -> usize {
        self.allocated_blocks.len()
    }

    /// Reset the pool
    pub fn reset(&mut self) {
        self.free_blocks.clear();
        self.allocated_blocks.clear();
        self.total_allocated = 0;
    }
}

/// GPU executor for running simulations on GPU
#[derive(Debug)]
pub struct GpuExecutor {
    /// Configuration
    config: GpuConfig,
    /// Selected device
    device: GpuDevice,
    /// Memory pool
    memory_pool: GpuMemoryPool,
    /// Compiled kernels
    kernels: HashMap<String, GpuKernel>,
    /// Active device backend; `None` means every computation runs on the CPU.
    backend: Option<Box<dyn backend::KernelBackend>>,
    /// Why a configured GPU backend is not active (see
    /// [`GpuExecutor::fallback_reason`]).
    init_fallback: Option<String>,
}

impl GpuExecutor {
    /// Create a new GPU executor.
    ///
    /// With the `cuda` feature enabled and `config.backend == GpuBackend::Cuda`,
    /// this opens the CUDA device `config.device_id` (device 0 when `None`),
    /// creates a context and NVRTC-compiles the built-in kernels. If that is
    /// not possible (feature disabled, no driver, no such device), and for the
    /// OpenCL and WebGPU backends, which are not implemented, the executor runs
    /// on the CPU. It does not fail for lack of a GPU: the reason is logged
    /// through `tracing` and returned by [`GpuExecutor::fallback_reason`].
    pub fn new(config: GpuConfig) -> SimResult<Self> {
        Ok(Self::with_backend_opener(config, dispatch::default_opener))
    }

    /// Get available devices.
    ///
    /// With the `cuda` feature and a working driver this enumerates the real CUDA
    /// devices; otherwise it returns the single CPU fallback device.
    pub fn list_devices() -> Vec<GpuDevice> {
        #[cfg(feature = "cuda")]
        {
            let devices = oxicuda_backend::list_cuda_devices();
            if !devices.is_empty() {
                return devices;
            }
        }
        vec![GpuDevice::cpu_fallback()]
    }

    /// Add a kernel
    pub fn add_kernel(&mut self, kernel: GpuKernel) -> SimResult<()> {
        if kernel.backend != self.config.backend {
            return Err(SimulationError::InvalidParameter(format!(
                "Kernel backend {:?} does not match executor backend {:?}",
                kernel.backend, self.config.backend
            )));
        }
        self.kernels.insert(kernel.name.clone(), kernel);
        Ok(())
    }

    /// Execute a kernel on tensor data.
    ///
    /// Same as [`GpuExecutor::execute_reported`] without the report: the
    /// kernel's entry point and source select the computation, and a CPU fallback is
    /// logged through `tracing`. Use `execute_reported` to see where the
    /// computation ran.
    ///
    /// # Errors
    ///
    /// Unknown kernel name, a tensor whose data does not match its shape, or a
    /// kernel without a CPU implementation when no CUDA device is active.
    pub fn execute(
        &mut self,
        kernel_name: &str,
        input: &EntityTensor,
        params: &HashMap<String, f32>,
    ) -> SimResult<EntityTensor> {
        self.execute_reported(kernel_name, input, params)
            .map(GpuExecution::into_output)
    }

    /// Get device info
    pub fn device(&self) -> &GpuDevice {
        &self.device
    }

    /// Get configuration
    pub fn config(&self) -> &GpuConfig {
        &self.config
    }

    /// Get memory pool statistics
    pub fn memory_stats(&self) -> (u64, usize, usize) {
        (
            self.memory_pool.total_allocated(),
            self.memory_pool.num_allocated_blocks(),
            self.memory_pool.num_free_blocks(),
        )
    }

    /// Returns `true` when a real GPU backend is active (the `cuda` feature is
    /// enabled and a device was initialised). When `false`, every GPU operation
    /// is served by the CPU model.
    pub fn is_gpu_active(&self) -> bool {
        self.backend.is_some()
    }

    /// Evaluate a weighted-sum threshold condition
    /// (`Σⱼ attrⱼ · multⱼ  <op>  value`) across an entire population.
    ///
    /// This is the GPU-accelerated analogue of the engine's `Condition::Threshold`
    /// evaluation: it runs as an NVRTC-compiled kernel when a CUDA device is
    /// active, and on the CPU otherwise. The kernel is compiled with
    /// `--fmad=false` and accumulates in the same order as the CPU, so both
    /// paths round identically; `Equal`/`NotEqual` use an absolute tolerance
    /// of `1e-6`. The number of `multipliers` must equal the tensor's feature
    /// count. A CPU fallback is logged through `tracing`; use
    /// [`GpuExecutor::evaluate_population_threshold_reported`] to see where the
    /// computation ran.
    pub fn evaluate_population_threshold(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
    ) -> SimResult<Vec<bool>> {
        self.evaluate_population_threshold_reported(input, multipliers, value, op)
            .map(GpuExecution::into_output)
    }
}

// ===================================================================
// Threshold condition evaluation (backend-agnostic + CUDA acceleration)
// ===================================================================

/// Comparison operator for a weighted-sum threshold condition.
///
/// Mirrors `legalis_core::ComparisonOp` and the simulation engine's
/// `Condition::Threshold` semantics, so a population can be evaluated on the GPU
/// and on the CPU with identical results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThresholdOp {
    /// `total == value` (within 1e-6)
    Equal,
    /// `total != value` (outside 1e-6)
    NotEqual,
    /// `total > value`
    GreaterThan,
    /// `total >= value`
    GreaterOrEqual,
    /// `total < value`
    LessThan,
    /// `total <= value`
    LessOrEqual,
}

impl ThresholdOp {
    /// Integer op-code passed to the CUDA kernel (kept in sync with the kernel's
    /// `switch` statement).
    pub fn op_code(self) -> i32 {
        match self {
            ThresholdOp::Equal => 0,
            ThresholdOp::NotEqual => 1,
            ThresholdOp::GreaterThan => 2,
            ThresholdOp::GreaterOrEqual => 3,
            ThresholdOp::LessThan => 4,
            ThresholdOp::LessOrEqual => 5,
        }
    }

    /// Apply the operator on the CPU (reference semantics).
    pub fn apply(self, total: f32, value: f32) -> bool {
        match self {
            ThresholdOp::Equal => (total - value).abs() < 1e-6,
            ThresholdOp::NotEqual => (total - value).abs() >= 1e-6,
            ThresholdOp::GreaterThan => total > value,
            ThresholdOp::GreaterOrEqual => total >= value,
            ThresholdOp::LessThan => total < value,
            ThresholdOp::LessOrEqual => total <= value,
        }
    }
}

/// Returns `true` if a real CUDA device can be initialised.
///
/// Always `false` unless the `cuda` feature is enabled and a working driver and
/// device are present. The probe (driver load, context creation, kernel
/// compilation) runs once per process; later calls return the cached answer.
pub fn gpu_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| dispatch::default_opener(None).is_ok())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_dispatch;
#[cfg(all(test, feature = "cuda"))]
mod tests_oxicuda;
