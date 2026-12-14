//! CUDA device backend on the Pure-Rust OxiCUDA crates (`cuda` feature).
//!
//! OxiCUDA loads `libcuda` and `libnvrtc` at run time, so this compiles on any
//! host and returns an error (never panics) where no driver is installed.
//!
//! Unlike cudarc, OxiCUDA does not bind the context to the calling thread on
//! its own. Every operation here runs inside `Context::scoped`, which makes
//! the backend's context current for the operation and afterwards restores
//! whatever context was current on the calling thread before (none, or one
//! belonging to another CUDA user on that thread). The backend can therefore
//! be used from any thread (tokio workers, rayon, `std::thread`) without
//! disturbing other CUDA code. The context itself is created on a short-lived
//! helper thread, so the implicit push of `cuCtxCreate` never lands on the
//! caller's context stack, and `Drop` frees modules and the stream inside a
//! scope of their own context.
//!
//! All transfers and launches of one operation are queued on the backend's
//! stream. The operation waits for the stream before it returns, on success
//! and on every error path after the first transfer was queued, so every
//! device buffer and host slice outlives the work that uses it.

use super::backend::{KernelBackend, LaunchShape};
use super::kernels_src::{
    CONDITION_ENTRY, CUDA_CONDITION_SRC, CUDA_THRESHOLD_SRC, ConditionArgs, NVRTC_OPTIONS,
    THRESHOLD_ENTRY, ThresholdArgs,
};
use super::validate::select_ordinal;
use super::{EntityTensor, GpuBackend, GpuDevice, GpuKernel, ThresholdOp};
use crate::{SimResult, SimulationError};
use oxicuda_driver::{Context, Device, Module, Stream};
use oxicuda_launch::{Kernel, LaunchParams};
use oxicuda_memory::DeviceBuffer;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn cuda_err(what: &str, e: impl std::fmt::Display) -> SimulationError {
    SimulationError::ExecutionError(format!("CUDA {what}: {e}"))
}

fn to_u64(n: usize) -> SimResult<u64> {
    u64::try_from(n).map_err(|_| cuda_err("size", format!("{n} does not fit in u64")))
}

/// Compile CUDA C `source` with NVRTC and load `entry` from it. Must be called
/// with the backend's context current.
fn compile_kernel(source: &str, entry: &str) -> Result<Kernel, String> {
    let ptx = oxicuda_nvrtc::compile_to_ptx(source, &format!("{entry}.cu"), NVRTC_OPTIONS)
        .map_err(|e| format!("NVRTC failed to compile '{entry}': {e}"))?;
    let module = Module::from_ptx(ptx.as_str())
        .map_err(|e| format!("failed to load the PTX of '{entry}': {e}"))?;
    Kernel::from_module(Arc::new(module), entry)
        .map_err(|e| format!("kernel '{entry}' not found in its module: {e}"))
}

/// Device descriptor from driver queries that need no context.
fn describe(device: &Device, ordinal: usize) -> GpuDevice {
    let max_threads = device
        .max_threads_per_block()
        .ok()
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(super::validate::MAX_THREADS_PER_BLOCK);
    let total_memory = device
        .total_memory()
        .ok()
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);
    GpuDevice {
        name: device
            .name()
            .unwrap_or_else(|_| format!("CUDA device {ordinal}")),
        id: ordinal,
        backend: GpuBackend::Cuda,
        total_memory,
        available_memory: total_memory,
        compute_capability: device.compute_capability().ok().and_then(|(major, minor)| {
            Some((u32::try_from(major).ok()?, u32::try_from(minor).ok()?))
        }),
        max_work_group_size: max_threads,
        max_threads_per_block: max_threads,
    }
}

/// Initialise the driver and count devices.
fn device_count() -> Result<usize, String> {
    oxicuda_driver::init().map_err(|e| format!("CUDA driver not available: {e}"))?;
    let count = Device::count().map_err(|e| format!("cannot count CUDA devices: {e}"))?;
    Ok(usize::try_from(count).unwrap_or(0))
}

/// Enumerate the CUDA devices without creating contexts. Empty when there is
/// no driver.
pub(crate) fn list_cuda_devices() -> Vec<GpuDevice> {
    let Ok(count) = device_count() else {
        return Vec::new();
    };
    (0..count)
        .filter_map(|ordinal| {
            let device = Device::get(i32::try_from(ordinal).ok()?).ok()?;
            Some(describe(&device, ordinal))
        })
        .collect()
}

/// Resources that live in the backend's context and must be released with
/// that context current.
struct DeviceState {
    condition: Kernel,
    threshold: Kernel,
    /// Custom kernels compiled on first use, keyed by name, entry point and
    /// source.
    custom: Mutex<HashMap<(String, String, String), Arc<Kernel>>>,
    stream: Stream,
}

/// A CUDA context on one device with the built-in kernels compiled.
pub(crate) struct OxiCudaBackend {
    /// Always `Some` until `Drop` releases it inside the context's scope.
    state: Option<DeviceState>,
    descriptor: GpuDevice,
    ctx: Arc<Context>,
}

impl std::fmt::Debug for OxiCudaBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OxiCudaBackend")
            .field("device", &self.descriptor.name)
            .field("device_id", &self.descriptor.id)
            .finish_non_exhaustive()
    }
}

impl OxiCudaBackend {
    /// Open the configured device (`None` = device 0), create a context and
    /// compile the built-in kernels. The error explains why CUDA cannot be
    /// used.
    pub(crate) fn open(device_id: Option<usize>) -> Result<Self, String> {
        let ordinal = select_ordinal(device_id, device_count()?)?;
        let raw_ordinal = i32::try_from(ordinal)
            .map_err(|_| format!("device_id {ordinal} does not fit in i32"))?;
        let device = Device::get(raw_ordinal)
            .map_err(|e| format!("cannot open CUDA device {ordinal}: {e}"))?;
        // `cuCtxCreate` pushes the new context onto the creating thread's
        // context stack. Create it on a helper thread whose stack dies with
        // it, so the caller's current context is left untouched.
        let ctx = std::thread::scope(|scope| {
            scope
                .spawn(|| Context::new(&device))
                .join()
                .map_err(|_| "the CUDA context creation thread panicked".to_string())
        })?
        .map(Arc::new)
        .map_err(|e| format!("cannot create a context on CUDA device {ordinal}: {e}"))?;
        let mut descriptor = describe(&device, ordinal);
        let state = ctx
            .scoped(|| {
                Ok((|| -> Result<DeviceState, String> {
                    let stream = Stream::new(&ctx)
                        .map_err(|e| format!("cannot create a CUDA stream: {e}"))?;
                    let condition = compile_kernel(CUDA_CONDITION_SRC, CONDITION_ENTRY)?;
                    let threshold = compile_kernel(CUDA_THRESHOLD_SRC, THRESHOLD_ENTRY)?;
                    if let Ok(info) = oxicuda_memory::memory_info() {
                        descriptor.available_memory = u64::try_from(info.free).unwrap_or(0);
                    }
                    Ok(DeviceState {
                        condition,
                        threshold,
                        custom: Mutex::new(HashMap::new()),
                        stream,
                    })
                })())
            })
            .map_err(|e| format!("cannot bind the CUDA context: {e}"))??;
        Ok(OxiCudaBackend {
            state: Some(state),
            descriptor,
            ctx,
        })
    }

    /// Run `f` with the backend's context current on the calling thread, then
    /// restore the context that was current before.
    fn in_context<R>(&self, f: impl FnOnce(&DeviceState) -> SimResult<R>) -> SimResult<R> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| cuda_err("backend", "already released"))?;
        self.ctx
            .scoped(|| Ok(f(state)))
            .map_err(|e| cuda_err("context bind", e))?
    }
}

impl DeviceState {
    /// Wait for everything queued on the stream. Used on error paths so that
    /// no queued copy outlives the buffers it reads or writes; the error that
    /// led here is the one reported.
    fn drain(&self) {
        if let Err(e) = self.stream.synchronize() {
            tracing::warn!(error = %e, "CUDA stream synchronize failed on an error path");
        }
    }

    /// `result`, after draining the stream if it is an error. Call this while
    /// every buffer of the operation is still alive.
    fn drained<R>(&self, result: SimResult<R>) -> SimResult<R> {
        if result.is_err() {
            self.drain();
        }
        result
    }

    /// Copy `host` to a new device buffer, queued on the backend's stream.
    /// An empty slice becomes a one-element buffer (CUDA cannot allocate zero
    /// bytes); kernels never read it because their loops run zero times.
    fn upload(&self, host: &[f32]) -> SimResult<DeviceBuffer<f32>> {
        const PLACEHOLDER: [f32; 1] = [0.0];
        let host = if host.is_empty() {
            &PLACEHOLDER[..]
        } else {
            host
        };
        let mut buffer =
            DeviceBuffer::<f32>::alloc(host.len()).map_err(|e| cuda_err("alloc", e))?;
        buffer
            .copy_from_host_async(host, &self.stream)
            .map_err(|e| cuda_err("host-to-device copy", e))?;
        Ok(buffer)
    }

    /// Download `n` results and wait for every queued operation.
    fn download(&self, output: &DeviceBuffer<f32>, n: usize) -> SimResult<Vec<f32>> {
        let mut host = vec![0.0f32; n];
        output
            .copy_to_host_async(&mut host, &self.stream)
            .map_err(|e| cuda_err("device-to-host copy", e))?;
        self.stream
            .synchronize()
            .map_err(|e| cuda_err("stream synchronize", e))?;
        Ok(host)
    }

    /// Run a kernel with the condition parameter list. Must be called with
    /// the backend's context current.
    fn run_condition_abi(
        &self,
        kernel: &Kernel,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        let n = input.num_entities();
        if n == 0 {
            return Ok(Vec::new());
        }
        let d_input = self.upload(&input.data)?;
        // From here on a transfer is queued: every exit drains the stream
        // while `d_input` and `d_output` are still alive.
        let mut d_output = None;
        let result = (|| {
            let output =
                d_output.insert(DeviceBuffer::<f32>::alloc(n).map_err(|e| cuda_err("alloc", e))?);
            let args: ConditionArgs = (
                d_input.as_device_ptr(),
                output.as_device_ptr(),
                to_u64(n)?,
                to_u64(input.num_features())?,
                threshold,
            );
            let params = LaunchParams::new(launch.grid, launch.threads_per_block);
            kernel
                .launch(&params, &self.stream, &args)
                .map_err(|e| cuda_err("launch", e))?;
            self.download(output, n)
        })();
        self.drained(result)
    }

    /// The weighted-sum threshold kernel. Must be called with the backend's
    /// context current.
    fn run_threshold(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        let n = input.num_entities();
        if n == 0 {
            return Ok(Vec::new());
        }
        let d_input = self.upload(&input.data)?;
        // From here on a transfer is queued: every exit drains the stream
        // while all buffers are still alive.
        let mut d_mult = None;
        let mut d_output = None;
        let result = (|| {
            let mult = d_mult.insert(self.upload(multipliers)?);
            let output =
                d_output.insert(DeviceBuffer::<f32>::alloc(n).map_err(|e| cuda_err("alloc", e))?);
            let args: ThresholdArgs = (
                d_input.as_device_ptr(),
                mult.as_device_ptr(),
                output.as_device_ptr(),
                to_u64(n)?,
                to_u64(input.num_features())?,
                value,
                op.op_code(),
            );
            let params = LaunchParams::new(launch.grid, launch.threads_per_block);
            self.threshold
                .launch(&params, &self.stream, &args)
                .map_err(|e| cuda_err("launch", e))?;
            self.download(output, n)
        })();
        self.drained(result)
    }

    /// Compile `kernel` on first use (cached) and run it with the condition
    /// parameter list. Must be called with the backend's context current.
    fn run_custom(
        &self,
        kernel: &GpuKernel,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        let key = (
            kernel.name.clone(),
            kernel.entry_point.clone(),
            kernel.source.clone(),
        );
        let compiled = {
            let mut cache = self
                .custom
                .lock()
                .map_err(|_| cuda_err("kernel cache", "lock poisoned"))?;
            match cache.get(&key) {
                Some(found) => Arc::clone(found),
                None => {
                    let fresh = Arc::new(
                        compile_kernel(&kernel.source, &kernel.entry_point)
                            .map_err(SimulationError::ExecutionError)?,
                    );
                    cache.insert(key, Arc::clone(&fresh));
                    fresh
                }
            }
        };
        self.run_condition_abi(&compiled, input, threshold, launch)
    }
}

impl Drop for OxiCudaBackend {
    fn drop(&mut self) {
        // Modules and the stream are released inside a scope of their own
        // context (the backend may be dropped on any thread), and the
        // caller's current context is restored afterwards.
        let state = self.state.take();
        if let Err(e) = self.ctx.scoped(|| {
            if let Some(state) = &state {
                state.drain();
            }
            drop(state);
            Ok(())
        }) {
            tracing::warn!(error = %e, "cannot bind CUDA context while dropping the backend");
        }
    }
}

impl KernelBackend for OxiCudaBackend {
    fn descriptor(&self) -> &GpuDevice {
        &self.descriptor
    }

    fn condition_eval(
        &self,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.in_context(|state| state.run_condition_abi(&state.condition, input, threshold, launch))
    }

    fn weighted_threshold(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.in_context(|state| state.run_threshold(input, multipliers, value, op, launch))
    }

    fn custom(
        &self,
        kernel: &GpuKernel,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.in_context(|state| state.run_custom(kernel, input, threshold, launch))
    }
}
