//! GPU offloading seam for batch evaluation.
//!
//! This module defines [`GpuBackend`], the trait through which an
//! application can run batch condition evaluation on a GPU, and
//! [`GpuBatchEvaluator`], which uses such a back end when one is attached
//! and evaluates on the CPU otherwise.
//!
//! **No GPU back end exists in this crate.** Driving a GPU needs native
//! drivers (CUDA, OpenCL, Vulkan, Metal, or WebGPU through them), which a
//! Pure Rust crate cannot link. An application that has one implements
//! [`GpuBackend`] (for example on wgpu, in its own crate) and attaches it
//! with [`GpuBatchEvaluator::with_backend`].
//!
//! * [`GpuBatchEvaluator::evaluate_batch`] evaluates every entity of a
//!   [`GpuBatchData`]: on the attached back end when it reports a device,
//!   otherwise on the CPU with [`Condition::evaluate`], and counts each
//!   path in [`GpuStats`].
//! * [`GpuBatchEvaluator::evaluate_batch_on_gpu`] never takes the CPU path:
//!   without a usable back end it returns
//!   [`crate::backend::BackendError::Unsupported`].
//! * A back end whose result has another length than the batch is
//!   rejected ([`GpuEvalError::ResultLength`]).
//!
//! A batch carries ages and incomes; its `attributes` are a flat list of
//! numbers without names, so only conditions over age and income (`Age`,
//! `Income`, `And`, `Or`, `Not`) are decided on the CPU path.
//!
//! ## Example
//!
//! ```
//! use legalis_core::gpu_offload::{GpuBatchData, GpuBatchEvaluator};
//! use legalis_core::{ComparisonOp, Condition};
//!
//! let mut evaluator = GpuBatchEvaluator::new();
//! assert!(!evaluator.is_gpu_available()); // no back end attached
//!
//! let data = GpuBatchData::try_new(vec![17, 30, 70], vec![10_000, 40_000, 90_000])?;
//! let adult_low_income = Condition::age(ComparisonOp::GreaterOrEqual, 18)
//!     .and(Condition::income(ComparisonOp::LessThan, 50_000));
//! assert_eq!(evaluator.evaluate_batch(&adult_low_income, &data)?, vec![false, true, false]);
//! assert_eq!(evaluator.stats().cpu_fallbacks, 1);
//!
//! // Asking for the GPU explicitly is a typed error without a back end.
//! assert!(evaluator.evaluate_batch_on_gpu(&adult_low_income, &data).is_err());
//! # Ok::<(), legalis_core::gpu_offload::GpuEvalError>(())
//! ```

use crate::Condition;
use std::sync::Arc;

mod evaluate;
#[cfg(test)]
mod tests_evaluate;

pub use evaluate::{GpuEvalError, MonotonicStopwatch, Stopwatch};

/// GPU compute backend trait.
///
/// The seam for an application-supplied GPU implementation (CUDA, OpenCL,
/// Vulkan Compute, WebGPU, ...); this crate ships none. `evaluate_batch_gpu`
/// must return exactly one result per entity of the batch.
pub trait GpuBackend: Send + Sync {
    /// Returns the name of the GPU backend.
    fn backend_name(&self) -> &str;

    /// Checks if GPU is available and initialized.
    fn is_available(&self) -> bool;

    /// Returns GPU device information.
    fn device_info(&self) -> GpuDeviceInfo;

    /// Evaluates a condition across a batch of entities on the GPU.
    ///
    /// Returns a vector of boolean results, one per entity.
    fn evaluate_batch_gpu(
        &mut self,
        condition: &Condition,
        entity_data: &GpuBatchData,
    ) -> Result<Vec<bool>, GpuError>;

    /// Returns the optimal batch size for this GPU.
    fn optimal_batch_size(&self) -> usize;
}

/// GPU device information.
#[derive(Debug, Clone)]
pub struct GpuDeviceInfo {
    /// Device name (e.g., "NVIDIA GeForce RTX 3080")
    pub device_name: String,
    /// Total device memory in bytes
    pub total_memory: u64,
    /// Available device memory in bytes
    pub available_memory: u64,
    /// Number of compute units
    pub compute_units: u32,
    /// Maximum work group size
    pub max_work_group_size: usize,
}

impl Default for GpuDeviceInfo {
    fn default() -> Self {
        Self {
            device_name: "CPU Fallback".to_string(),
            total_memory: 0,
            available_memory: 0,
            compute_units: 1,
            max_work_group_size: 1,
        }
    }
}

/// Entity data of a batch, as parallel arrays (one entry per entity).
#[derive(Debug, Clone)]
pub struct GpuBatchData {
    /// Ages (aligned for GPU)
    pub ages: Vec<u32>,
    /// Incomes (aligned for GPU)
    pub incomes: Vec<u64>,
    /// Custom attributes (flattened for GPU)
    pub attributes: Vec<f32>,
    /// Number of entities in the batch
    pub count: usize,
}

impl GpuBatchData {
    /// Creates a batch, or an error when the arrays have different lengths.
    ///
    /// # Errors
    ///
    /// [`GpuEvalError::InvalidBatch`].
    pub fn try_new(ages: Vec<u32>, incomes: Vec<u64>) -> Result<Self, GpuEvalError> {
        if ages.len() != incomes.len() {
            return Err(GpuEvalError::InvalidBatch(format!(
                "{} ages and {} incomes",
                ages.len(),
                incomes.len()
            )));
        }
        let count = ages.len();
        Ok(Self {
            ages,
            incomes,
            attributes: Vec::new(),
            count,
        })
    }

    /// Creates a new GPU batch from entity data.
    ///
    /// # Panics
    ///
    /// When `ages` and `incomes` have different lengths; use
    /// [`GpuBatchData::try_new`] to get an error instead.
    pub fn new(ages: Vec<u32>, incomes: Vec<u64>) -> Self {
        let count = ages.len();
        assert_eq!(
            ages.len(),
            incomes.len(),
            "Ages and incomes must have same length"
        );

        Self {
            ages,
            incomes,
            attributes: Vec::new(),
            count,
        }
    }

    /// Returns the number of entities in the batch.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Returns true if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Estimates the memory size in bytes.
    pub fn memory_size(&self) -> usize {
        (self.ages.len() * std::mem::size_of::<u32>())
            + (self.incomes.len() * std::mem::size_of::<u64>())
            + (self.attributes.len() * std::mem::size_of::<f32>())
    }
}

/// GPU error types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuError {
    /// GPU device not available
    DeviceNotAvailable,
    /// Out of GPU memory
    OutOfMemory,
    /// Kernel compilation failed
    KernelCompilationFailed(String),
    /// Data transfer error
    TransferError(String),
    /// Kernel execution error
    ExecutionError(String),
    /// Unsupported operation
    UnsupportedOperation(String),
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuError::DeviceNotAvailable => write!(f, "GPU device not available"),
            GpuError::OutOfMemory => write!(f, "Out of GPU memory"),
            GpuError::KernelCompilationFailed(msg) => {
                write!(f, "Kernel compilation failed: {}", msg)
            }
            GpuError::TransferError(msg) => write!(f, "Data transfer error: {}", msg),
            GpuError::ExecutionError(msg) => write!(f, "Kernel execution error: {}", msg),
            GpuError::UnsupportedOperation(msg) => write!(f, "Unsupported operation: {}", msg),
        }
    }
}

impl std::error::Error for GpuError {}

/// Recommended batch size for GPU processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchSize {
    /// Small batch (< 1K entities)
    Small,
    /// Medium batch (1K-10K entities)
    Medium,
    /// Large batch (10K-100K entities)
    Large,
    /// Very large batch (> 100K entities)
    VeryLarge,
}

impl BatchSize {
    /// Returns the recommended number of entities for this batch size.
    pub fn entity_count(&self) -> usize {
        match self {
            BatchSize::Small => 512,
            BatchSize::Medium => 4096,
            BatchSize::Large => 32768,
            BatchSize::VeryLarge => 262144,
        }
    }
}

/// Batch evaluator: an attached [`GpuBackend`], or the CPU (see the
/// [module documentation](self)).
///
/// # Example
///
/// ```
/// use legalis_core::gpu_offload::GpuBatchEvaluator;
///
/// let mut evaluator = GpuBatchEvaluator::new();
///
/// // Statistics
/// let stats = evaluator.stats();
/// assert_eq!(stats.total_evaluations, 0);
/// ```
pub struct GpuBatchEvaluator {
    /// Optional GPU backend
    backend: Option<Box<dyn GpuBackend>>,
    /// Statistics
    stats: GpuStats,
    /// Time source of the statistics.
    stopwatch: Arc<dyn Stopwatch>,
}

impl GpuBatchEvaluator {
    /// Creates a new GPU batch evaluator.
    pub fn new() -> Self {
        Self {
            backend: None,
            stats: GpuStats::new(),
            stopwatch: Arc::new(MonotonicStopwatch::new()),
        }
    }

    /// Measures the times in [`GpuStats`] with `stopwatch`.
    pub fn with_stopwatch(mut self, stopwatch: Arc<dyn Stopwatch>) -> Self {
        self.stopwatch = stopwatch;
        self
    }

    /// Sets the GPU backend.
    pub fn with_backend(mut self, backend: Box<dyn GpuBackend>) -> Self {
        self.backend = Some(backend);
        self
    }

    /// Checks if GPU is available.
    pub fn is_gpu_available(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.is_available())
    }

    /// Returns the optimal batch size.
    pub fn optimal_batch_size(&self) -> usize {
        self.backend
            .as_ref()
            .map_or(BatchSize::Small.entity_count(), |b| b.optimal_batch_size())
    }

    /// Returns GPU statistics.
    pub fn stats(&self) -> &GpuStats {
        &self.stats
    }

    /// Resets statistics.
    pub fn reset_stats(&mut self) {
        self.stats = GpuStats::new();
    }
}

impl Default for GpuBatchEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics of [`GpuBatchEvaluator::evaluate_batch`] (counted per batch).
#[derive(Debug, Clone, Default)]
pub struct GpuStats {
    /// Batches evaluated successfully (GPU or CPU)
    pub total_evaluations: u64,
    /// Number of GPU kernel launches
    pub kernel_launches: u64,
    /// Batches evaluated on the CPU path
    pub cpu_fallbacks: u64,
    /// Total GPU execution time in nanoseconds
    pub gpu_time_ns: u64,
    /// Total CPU fallback time in nanoseconds
    pub cpu_time_ns: u64,
    /// Total bytes transferred to GPU
    pub bytes_to_gpu: u64,
    /// Total bytes transferred from GPU
    pub bytes_from_gpu: u64,
}

impl GpuStats {
    /// Creates new GPU statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the average GPU execution time per kernel launch.
    pub fn avg_gpu_time_ns(&self) -> f64 {
        if self.kernel_launches == 0 {
            0.0
        } else {
            self.gpu_time_ns as f64 / self.kernel_launches as f64
        }
    }

    /// Returns the GPU utilization rate (0.0 to 1.0).
    pub fn gpu_utilization(&self) -> f64 {
        let total = self.total_evaluations;
        if total == 0 {
            0.0
        } else {
            let gpu_evals = total.saturating_sub(self.cpu_fallbacks);
            gpu_evals as f64 / total as f64
        }
    }

    /// Returns the total data transfer volume in bytes.
    pub fn total_transfer_bytes(&self) -> u64 {
        self.bytes_to_gpu + self.bytes_from_gpu
    }

    /// Returns the transfer volume divided by the GPU time, in GB/s.
    pub fn avg_bandwidth_gbps(&self) -> f64 {
        if self.gpu_time_ns == 0 {
            0.0
        } else {
            let total_bytes = self.total_transfer_bytes();
            let time_seconds = self.gpu_time_ns as f64 / 1_000_000_000.0;
            let bandwidth_bps = total_bytes as f64 / time_seconds;
            bandwidth_bps / 1_000_000_000.0 // Convert to GB/s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gpu_batch_data() {
        let data = GpuBatchData::new(vec![18, 25, 30], vec![40000, 50000, 60000]);
        assert_eq!(data.len(), 3);
        assert!(!data.is_empty());
        assert!(data.memory_size() > 0);
    }

    #[test]
    fn test_batch_size() {
        assert_eq!(BatchSize::Small.entity_count(), 512);
        assert_eq!(BatchSize::Medium.entity_count(), 4096);
        assert_eq!(BatchSize::Large.entity_count(), 32768);
        assert_eq!(BatchSize::VeryLarge.entity_count(), 262144);
    }

    #[test]
    fn test_gpu_evaluator() {
        let evaluator = GpuBatchEvaluator::new();
        assert!(!evaluator.is_gpu_available());
        assert_eq!(
            evaluator.optimal_batch_size(),
            BatchSize::Small.entity_count()
        );
    }

    #[test]
    fn test_gpu_stats() {
        let mut stats = GpuStats::new();
        stats.total_evaluations = 100;
        stats.kernel_launches = 10;
        stats.gpu_time_ns = 1_000_000;

        assert_eq!(stats.avg_gpu_time_ns(), 100_000.0);
        assert_eq!(stats.gpu_utilization(), 1.0);
    }

    #[test]
    fn test_gpu_device_info_default() {
        let info = GpuDeviceInfo::default();
        assert_eq!(info.device_name, "CPU Fallback");
        assert_eq!(info.compute_units, 1);
    }

    #[test]
    fn test_gpu_error_display() {
        let err = GpuError::DeviceNotAvailable;
        assert_eq!(format!("{}", err), "GPU device not available");

        let err = GpuError::OutOfMemory;
        assert_eq!(format!("{}", err), "Out of GPU memory");
    }
}
