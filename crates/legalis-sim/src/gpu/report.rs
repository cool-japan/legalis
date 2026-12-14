//! Where a GPU-module computation ran, and why it fell back.

use serde::{Deserialize, Serialize};

/// The hardware path a GPU-module computation actually took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ComputePath {
    /// Ran on a GPU device.
    Gpu,
    /// Ran on the CPU implementation.
    Cpu,
}

/// The result of a GPU-module computation together with where it ran.
///
/// Returned by [`super::GpuExecutor::execute_reported`] and
/// [`super::GpuExecutor::evaluate_population_threshold_reported`]. A CPU run
/// that was not what the configuration asked for carries a
/// `fallback_reason`; a CPU run on a `GpuBackend::CpuFallback` executor does
/// not.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GpuExecution<T> {
    /// The computed result.
    pub output: T,
    /// Where the computation ran.
    pub path: ComputePath,
    /// Ordinal of the GPU device used, when `path` is [`ComputePath::Gpu`].
    pub device_id: Option<usize>,
    /// Why the computation ran on the CPU although a GPU backend was
    /// configured, or `None` when it ran where it was asked to.
    pub fallback_reason: Option<String>,
}

impl<T> GpuExecution<T> {
    pub(crate) fn gpu(output: T, device_id: usize) -> Self {
        GpuExecution {
            output,
            path: ComputePath::Gpu,
            device_id: Some(device_id),
            fallback_reason: None,
        }
    }

    pub(crate) fn cpu(output: T, fallback_reason: Option<String>) -> Self {
        GpuExecution {
            output,
            path: ComputePath::Cpu,
            device_id: None,
            fallback_reason,
        }
    }

    /// `true` when the computation fell back to the CPU.
    pub fn is_fallback(&self) -> bool {
        self.fallback_reason.is_some()
    }

    /// Discard the report and keep the result.
    pub fn into_output(self) -> T {
        self.output
    }
}
