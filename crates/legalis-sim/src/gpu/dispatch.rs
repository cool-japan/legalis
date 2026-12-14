//! Kernel dispatch, GPU-to-CPU fallback and its reporting for [`GpuExecutor`].

use super::backend::{BackendOpener, KernelBackend, LaunchShape};
use super::cpu::{cpu_condition_eval, cpu_evaluate_threshold};
use super::kernels_src::{CONDITION_ENTRY, has_condition_abi, is_builtin_condition_source};
use super::report::GpuExecution;
use super::validate::plan_launch;
use super::{
    EntityTensor, GpuBackend, GpuConfig, GpuDevice, GpuExecutor, GpuKernel, GpuMemoryPool,
    ThresholdOp,
};
use crate::{SimResult, SimulationError};
use std::collections::HashMap;

/// What a registered kernel computes, decided by its entry point and source.
enum KernelOp {
    /// The built-in sum-threshold kernel: entry point `eval_condition` and the
    /// built-in source for the kernel's backend. It has a CPU implementation
    /// and runs on the crate's own validated device kernel.
    Condition,
    /// Anything else, including user source whose entry point happens to be
    /// `eval_condition`: the kernel's own source, run on a CUDA device.
    Custom,
}

impl KernelOp {
    fn of(kernel: &GpuKernel) -> Self {
        if kernel.entry_point == CONDITION_ENTRY
            && is_builtin_condition_source(kernel.backend, &kernel.source)
        {
            KernelOp::Condition
        } else {
            KernelOp::Custom
        }
    }
}

/// Open the device for `config`, or explain why the executor runs on the CPU.
fn open_backend(
    config: &GpuConfig,
    opener: BackendOpener<'_>,
) -> (Option<Box<dyn KernelBackend>>, Option<String>) {
    match config.backend {
        GpuBackend::CpuFallback => (None, None),
        GpuBackend::Cuda => match opener(config.device_id) {
            Ok(backend) => {
                tracing::debug!(
                    device = %backend.descriptor().name,
                    device_id = backend.descriptor().id,
                    "legalis-sim GPU executor using CUDA device"
                );
                (Some(backend), None)
            }
            Err(reason) => {
                let reason = format!("CUDA backend unavailable: {reason}");
                tracing::warn!(%reason, "legalis-sim GPU executor falls back to the CPU");
                (None, Some(reason))
            }
        },
        GpuBackend::OpenCL | GpuBackend::WebGPU => {
            let reason = format!(
                "the {:?} backend is not implemented; computations run on the CPU",
                config.backend
            );
            tracing::warn!(%reason, "legalis-sim GPU executor falls back to the CPU");
            (None, Some(reason))
        }
    }
}

/// The production device opener: OxiCUDA when the `cuda` feature is enabled.
pub(super) fn default_opener(device_id: Option<usize>) -> Result<Box<dyn KernelBackend>, String> {
    #[cfg(feature = "cuda")]
    {
        let backend = super::oxicuda_backend::OxiCudaBackend::open(device_id)?;
        Ok(Box::new(backend))
    }
    #[cfg(not(feature = "cuda"))]
    {
        let _ = device_id;
        Err("legalis-sim was built without the `cuda` feature".to_string())
    }
}

/// Check that a device returned one value per entity.
fn check_len(values: Vec<f32>, expected: usize) -> SimResult<Vec<f32>> {
    if values.len() == expected {
        Ok(values)
    } else {
        Err(SimulationError::ExecutionError(format!(
            "device returned {} values for {expected} entities",
            values.len()
        )))
    }
}

fn result_tensor(input: &EntityTensor, values: Vec<f32>) -> EntityTensor {
    EntityTensor {
        shape: (input.num_entities(), 1),
        data: values,
        feature_names: vec!["result".to_string()],
        entity_ids: input.entity_ids.clone(),
    }
}

impl GpuExecutor {
    /// Build an executor whose CUDA device comes from `opener`.
    pub(crate) fn with_backend_opener<F>(config: GpuConfig, opener: F) -> Self
    where
        F: FnOnce(Option<usize>) -> Result<Box<dyn KernelBackend>, String>,
    {
        let (backend, init_fallback) = open_backend(&config, Box::new(opener));
        let device = backend
            .as_ref()
            .map_or_else(GpuDevice::cpu_fallback, |b| b.descriptor().clone());
        let memory_pool = GpuMemoryPool::new(config.backend);
        GpuExecutor {
            config,
            device,
            memory_pool,
            kernels: HashMap::new(),
            backend,
            init_fallback,
        }
    }

    /// Why this executor runs on the CPU although its configuration asked for
    /// a GPU backend: no `cuda` feature, no driver or device, an out-of-range
    /// `device_id`, or a backend (OpenCL, WebGPU) that is not implemented.
    /// `None` when a GPU is active or `GpuBackend::CpuFallback` was configured.
    pub fn fallback_reason(&self) -> Option<&str> {
        self.init_fallback.as_deref()
    }

    /// Plan a launch on the active device, or say why the GPU is not used.
    fn gpu_plan(&self, input: &EntityTensor) -> Result<(&dyn KernelBackend, LaunchShape), String> {
        let backend = self.backend.as_deref().ok_or_else(|| {
            self.init_fallback
                .clone()
                .unwrap_or_else(|| "no GPU backend is active".to_string())
        })?;
        let shape = plan_launch(input, &self.config, backend.descriptor())?;
        Ok((backend, shape))
    }

    /// The reason a CPU run is reported with, or `None` when the CPU was
    /// what the configuration asked for.
    fn cpu_reason(&self, reason: String) -> Option<String> {
        if self.config.backend == GpuBackend::CpuFallback && self.backend.is_none() {
            None
        } else {
            Some(reason)
        }
    }

    /// Execute a registered kernel and report where it ran.
    ///
    /// The kernel's entry point and source select the computation:
    ///
    /// * the built-in sum-threshold kernel — entry point `eval_condition` with
    ///   the source from [`GpuKernel::condition_eval_cuda`],
    ///   [`GpuKernel::condition_eval_opencl`], [`GpuKernel::condition_eval_webgpu`]
    ///   or [`GpuKernel::condition_eval_cpu`] (compared up to whitespace)
    ///   — computes `Σ features >= params["threshold"]` (default threshold
    ///   `0.0`). It runs
    ///   on the active CUDA device with the crate's own validated kernel, and on
    ///   the CPU otherwise. A device failure falls back to the CPU; the fallback
    ///   is logged through `tracing` and reported in the result.
    /// * any other kernel, including user source whose entry point is also
    ///   named `eval_condition` — the kernel's own CUDA source, compiled with
    ///   NVRTC and launched with the `eval_condition` parameter list
    ///   (`const float* input, float* output, unsigned long long num_entities,
    ///   unsigned long long num_features, float threshold`). The entry point
    ///   must be declared as `void <entry_point>(...)` with named parameters of
    ///   exactly those types; comments, extra whitespace, `__restrict__` /
    ///   `restrict` and top-level `const` are accepted. A kernel that declares
    ///   any other parameter types is rejected before launch. There is no CPU
    ///   implementation of arbitrary source, so without an active CUDA device,
    ///   or if the device run fails, this returns an error.
    ///
    /// # Errors
    ///
    /// Unknown kernel name, a tensor whose data does not match its shape, or a
    /// custom kernel that cannot run.
    pub fn execute_reported(
        &self,
        kernel_name: &str,
        input: &EntityTensor,
        params: &HashMap<String, f32>,
    ) -> SimResult<GpuExecution<EntityTensor>> {
        let kernel = self.kernels.get(kernel_name).ok_or_else(|| {
            SimulationError::InvalidParameter(format!("Kernel '{kernel_name}' not found"))
        })?;
        input.validate()?;
        let threshold = params.get("threshold").copied().unwrap_or(0.0);
        let n = input.num_entities();

        match KernelOp::of(kernel) {
            KernelOp::Condition => {
                let reason = match self.gpu_plan(input) {
                    Ok((backend, shape)) => {
                        match backend
                            .condition_eval(input, threshold, shape)
                            .and_then(|v| check_len(v, n))
                        {
                            Ok(values) => {
                                return Ok(GpuExecution::gpu(
                                    result_tensor(input, values),
                                    backend.descriptor().id,
                                ));
                            }
                            Err(e) => {
                                let reason = format!("kernel '{kernel_name}' failed on GPU: {e}");
                                tracing::warn!(%reason, "legalis-sim falls back to the CPU");
                                reason
                            }
                        }
                    }
                    Err(reason) => {
                        tracing::debug!(%reason, kernel = kernel_name, "running on the CPU");
                        reason
                    }
                };
                let values = cpu_condition_eval(input, threshold);
                Ok(GpuExecution::cpu(
                    result_tensor(input, values),
                    self.cpu_reason(reason),
                ))
            }
            KernelOp::Custom => {
                if !has_condition_abi(&kernel.source, &kernel.entry_point) {
                    return Err(SimulationError::InvalidParameter(format!(
                        "kernel '{kernel_name}': entry point '{}' must declare the parameter \
                         list (const float* input, float* output, unsigned long long \
                         num_entities, unsigned long long num_features, float threshold)",
                        kernel.entry_point
                    )));
                }
                let (backend, shape) = self.gpu_plan(input).map_err(|reason| {
                    SimulationError::InvalidParameter(format!(
                        "kernel '{kernel_name}' (entry point '{}') has no CPU implementation \
                         and cannot run on a GPU: {reason}",
                        kernel.entry_point
                    ))
                })?;
                let values = backend
                    .custom(kernel, input, threshold, shape)
                    .and_then(|v| check_len(v, n))
                    .map_err(|e| {
                        SimulationError::ExecutionError(format!(
                            "kernel '{kernel_name}' failed on GPU: {e}"
                        ))
                    })?;
                Ok(GpuExecution::gpu(
                    result_tensor(input, values),
                    backend.descriptor().id,
                ))
            }
        }
    }

    /// Evaluate a weighted-sum threshold condition and report where it ran.
    ///
    /// Same computation as
    /// [`evaluate_population_threshold`](GpuExecutor::evaluate_population_threshold).
    /// A device failure falls back to the CPU; the fallback is logged through
    /// `tracing` and reported in the result.
    ///
    /// # Errors
    ///
    /// A multiplier count different from the feature count, or a tensor whose
    /// data does not match its shape.
    pub fn evaluate_population_threshold_reported(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
    ) -> SimResult<GpuExecution<Vec<bool>>> {
        if multipliers.len() != input.num_features() {
            return Err(SimulationError::InvalidParameter(format!(
                "expected {} multipliers (one per feature), got {}",
                input.num_features(),
                multipliers.len()
            )));
        }
        input.validate()?;
        let n = input.num_entities();

        let reason = match self.gpu_plan(input) {
            Ok((backend, shape)) => {
                match backend
                    .weighted_threshold(input, multipliers, value, op, shape)
                    .and_then(|v| check_len(v, n))
                {
                    Ok(values) => {
                        return Ok(GpuExecution::gpu(
                            values.into_iter().map(|v| v != 0.0).collect(),
                            backend.descriptor().id,
                        ));
                    }
                    Err(e) => {
                        let reason = format!("threshold kernel failed on GPU: {e}");
                        tracing::warn!(%reason, "legalis-sim falls back to the CPU");
                        reason
                    }
                }
            }
            Err(reason) => {
                tracing::debug!(%reason, "threshold evaluation running on the CPU");
                reason
            }
        };
        Ok(GpuExecution::cpu(
            cpu_evaluate_threshold(input, multipliers, value, op),
            self.cpu_reason(reason),
        ))
    }
}
