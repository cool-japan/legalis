//! In-memory fake device for tests.
//!
//! It mimics a GPU launch: the tensor is "uploaded" into a separate buffer and
//! every thread of the planned grid computes one entity by raw indexing, just
//! like the CUDA kernels. A tensor that skipped validation, or a grid that does
//! not cover every entity, therefore shows up as a panic or a wrong result in
//! the tests instead of passing silently.

use super::backend::{KernelBackend, LaunchShape};
use super::{EntityTensor, GpuBackend, GpuDevice, GpuKernel, ThresholdOp};
use crate::{SimResult, SimulationError};
use std::sync::{Arc, Mutex};

/// A call the fake device received.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FakeCall {
    Condition {
        entities: usize,
        features: usize,
        threads_per_block: u32,
        grid: u32,
    },
    Threshold {
        op: ThresholdOp,
        threads_per_block: u32,
    },
    Custom {
        name: String,
        entry_point: String,
    },
}

/// How the fake device behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FakeMode {
    /// Compute correct results.
    Ok,
    /// Fail every kernel with an error.
    Fail,
    /// Return one value too few.
    WrongLength,
}

#[derive(Debug)]
pub(crate) struct FakeBackend {
    descriptor: GpuDevice,
    mode: FakeMode,
    calls: Arc<Mutex<Vec<FakeCall>>>,
}

impl FakeBackend {
    pub(crate) fn new(device_id: usize, mode: FakeMode, calls: Arc<Mutex<Vec<FakeCall>>>) -> Self {
        FakeBackend {
            descriptor: GpuDevice {
                name: format!("Fake device {device_id}"),
                id: device_id,
                backend: GpuBackend::Cuda,
                total_memory: 1 << 30,
                available_memory: 1 << 30,
                compute_capability: Some((8, 0)),
                max_work_group_size: 1024,
                max_threads_per_block: 1024,
            },
            mode,
            calls,
        }
    }

    fn record(&self, call: FakeCall) -> SimResult<()> {
        self.calls
            .lock()
            .map_err(|_| SimulationError::ExecutionError("fake call log poisoned".to_string()))?
            .push(call);
        Ok(())
    }

    /// Run `per_entity` for every thread of the grid, as a device would.
    fn launch(
        &self,
        input: &EntityTensor,
        launch: LaunchShape,
        per_entity: impl Fn(&[f32], usize, usize) -> f32,
    ) -> SimResult<Vec<f32>> {
        if self.mode == FakeMode::Fail {
            return Err(SimulationError::ExecutionError(
                "fake device failure".to_string(),
            ));
        }
        let n = input.num_entities();
        let f = input.num_features();
        let device_input: Vec<f32> = input.data.clone();
        let mut device_output = vec![0.0f32; n];
        let tpb = launch.threads_per_block as usize;
        for block in 0..launch.grid as usize {
            for thread in 0..tpb {
                let idx = block * tpb + thread;
                if idx < n {
                    device_output[idx] = per_entity(&device_input, idx, f);
                }
            }
        }
        if self.mode == FakeMode::WrongLength {
            device_output.pop();
        }
        Ok(device_output)
    }
}

impl KernelBackend for FakeBackend {
    fn descriptor(&self) -> &GpuDevice {
        &self.descriptor
    }

    fn condition_eval(
        &self,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.record(FakeCall::Condition {
            entities: input.num_entities(),
            features: input.num_features(),
            threads_per_block: launch.threads_per_block,
            grid: launch.grid,
        })?;
        self.launch(input, launch, |data, idx, f| {
            let mut sum = 0.0f32;
            for i in 0..f {
                sum += data[idx * f + i];
            }
            if sum >= threshold { 1.0 } else { 0.0 }
        })
    }

    fn weighted_threshold(
        &self,
        input: &EntityTensor,
        multipliers: &[f32],
        value: f32,
        op: ThresholdOp,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.record(FakeCall::Threshold {
            op,
            threads_per_block: launch.threads_per_block,
        })?;
        let mult = multipliers.to_vec();
        self.launch(input, launch, |data, idx, f| {
            let mut total = 0.0f32;
            for i in 0..f {
                total += data[idx * f + i] * mult[i];
            }
            if op.apply(total, value) { 1.0 } else { 0.0 }
        })
    }

    fn custom(
        &self,
        kernel: &GpuKernel,
        input: &EntityTensor,
        threshold: f32,
        launch: LaunchShape,
    ) -> SimResult<Vec<f32>> {
        self.record(FakeCall::Custom {
            name: kernel.name.clone(),
            entry_point: kernel.entry_point.clone(),
        })?;
        // The fake cannot compile CUDA C; it answers like the condition kernel.
        self.launch(input, launch, |data, idx, f| {
            let mut sum = 0.0f32;
            for i in 0..f {
                sum += data[idx * f + i];
            }
            if sum >= threshold { 1.0 } else { 0.0 }
        })
    }
}
