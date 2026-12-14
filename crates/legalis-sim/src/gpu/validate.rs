//! Launch planning and device selection: pure functions, unit-tested without a
//! device.

use super::backend::LaunchShape;
use super::{EntityTensor, GpuConfig, GpuDevice};

/// CUDA's hard limit on threads per block.
pub(crate) const MAX_THREADS_PER_BLOCK: usize = 1024;

/// CUDA's limit on `gridDim.x` (2^31 - 1 blocks).
const MAX_GRID_X: usize = i32::MAX as usize;

/// Number of blocks of `threads_per_block` threads needed to cover `n`
/// entities, or `None` when `threads_per_block` is zero or the grid would
/// exceed CUDA's `gridDim.x` limit.
pub(crate) fn launch_grid(n: usize, threads_per_block: u32) -> Option<u32> {
    let tpb = usize::try_from(threads_per_block).ok()?;
    if tpb == 0 {
        return None;
    }
    let blocks = n.div_ceil(tpb);
    if blocks > MAX_GRID_X {
        return None;
    }
    u32::try_from(blocks).ok()
}

/// Plan a one-dimensional launch for `input` under `config` on `device`.
/// The tensor must already have passed [`EntityTensor::validate`]. Returns a
/// reason when the GPU cannot take this launch, so the executor can fall back
/// and report why.
pub(crate) fn plan_launch(
    input: &EntityTensor,
    config: &GpuConfig,
    device: &GpuDevice,
) -> Result<LaunchShape, String> {
    let tpb = config.threads_per_block;
    let device_limit = if device.max_threads_per_block == 0 {
        MAX_THREADS_PER_BLOCK
    } else {
        device.max_threads_per_block.min(MAX_THREADS_PER_BLOCK)
    };
    if tpb == 0 || tpb > device_limit {
        return Err(format!(
            "threads_per_block {tpb} is outside 1..={device_limit} for device {}",
            device.id
        ));
    }
    let threads_per_block =
        u32::try_from(tpb).map_err(|_| format!("threads_per_block {tpb} does not fit in u32"))?;
    let grid = launch_grid(input.num_entities(), threads_per_block).ok_or_else(|| {
        format!(
            "{} entities need more than {MAX_GRID_X} blocks of {threads_per_block} threads",
            input.num_entities()
        )
    })?;
    Ok(LaunchShape {
        threads_per_block,
        grid,
    })
}

/// Pick the device ordinal: the configured `device_id`, or 0 when none is
/// configured. Fails when the host has no device or the id is out of range.
#[cfg_attr(not(any(test, feature = "cuda")), allow(dead_code))]
pub(crate) fn select_ordinal(device_id: Option<usize>, count: usize) -> Result<usize, String> {
    if count == 0 {
        return Err("no CUDA device found".to_string());
    }
    let ordinal = device_id.unwrap_or(0);
    if ordinal >= count {
        return Err(format!(
            "device_id {ordinal} is out of range: {count} CUDA device(s) found"
        ));
    }
    Ok(ordinal)
}
