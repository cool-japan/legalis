//! Internal device abstraction behind [`super::GpuExecutor`].
//!
//! The executor validates every input and plans the launch before it calls a
//! backend, then checks the length of what comes back. Backends therefore
//! receive only tensors whose `data.len() == shape.0 * shape.1` and a launch
//! shape that covers every entity. The real implementation is
//! `oxicuda_backend::OxiCudaBackend` (`cuda` feature); tests use an in-memory
//! fake.

use super::{EntityTensor, GpuDevice, GpuKernel, ThresholdOp};
use crate::SimResult;

/// Launch geometry chosen by the executor: a one-dimensional grid of `grid`
/// blocks with `threads_per_block` threads each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaunchShape {
    /// Threads per block (1..=1024 and within the device limit).
    pub(crate) threads_per_block: u32,
    /// Number of blocks; `grid * threads_per_block >= num_entities`.
    pub(crate) grid: u32,
}

/// A device that can run the GPU module's kernels.
///
/// The unwind-safety bounds keep [`super::GpuExecutor`] `UnwindSafe` and
/// `RefUnwindSafe`, as it was before it held a backend.
pub(crate) trait KernelBackend:
    Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + std::fmt::Debug
{
    /// Descriptor of the device this backend drives.
    fn descriptor(&self) -> &GpuDevice;

    /// Uniform sum-threshold kernel: `1.0` per entity whose feature sum is at
    /// least `threshold`, `0.0` otherwise.
    fn condition_eval(
        &self,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>>;

    /// Weighted-sum threshold kernel: `1.0` per entity whose
    /// `Σ feature * multiplier` satisfies `op` against `value`.
    fn weighted_threshold(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>>;

    /// Compile (or reuse) and run a caller-supplied kernel that follows the
    /// condition-kernel parameter list; one output value per entity.
    fn custom(
        &self,
        kernel: &GpuKernel,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>>;
}

/// Opens a backend for the configured `device_id` (`None` = first device).
/// The error is a human-readable reason that ends up in the fallback report.
pub(crate) type BackendOpener<'a> =
    Box<dyn FnOnce(Option<usize>) -> Result<Box<dyn KernelBackend>, String> + 'a>;
