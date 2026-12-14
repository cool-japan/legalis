//! CPU implementations of the built-in kernels.
//!
//! They accumulate in `f32`, feature by feature in row order, exactly as the
//! CUDA kernels do (which are compiled with `--fmad=false`), so the two paths
//! round identically.

use super::{EntityTensor, ThresholdOp};

/// CPU implementation of the uniform sum-threshold kernel: `1.0` for each
/// entity whose feature sum is at least `threshold`, `0.0` otherwise.
///
/// Missing values (a tensor whose `data` is shorter than its shape) count as
/// `0.0`; the executor rejects such tensors before calling this.
pub fn cpu_condition_eval(input: &EntityTensor, threshold: f32) -> Vec<f32> {
    (0..input.num_entities())
        .map(|entity_idx| {
            let mut sum = 0.0f32;
            for feature_idx in 0..input.num_features() {
                sum += input.get(entity_idx, feature_idx).unwrap_or(0.0);
            }
            if sum >= threshold { 1.0 } else { 0.0 }
        })
        .collect()
}

/// CPU reference implementation of the weighted-sum threshold evaluation.
///
/// Used whenever the GPU backend is unavailable, and as the oracle the GPU path
/// is validated against in tests.
pub fn cpu_evaluate_threshold(
    input: &EntityTensor,
    multipliers: &[f32],
    value: f32,
    op: ThresholdOp,
) -> Vec<bool> {
    (0..input.num_entities())
        .map(|entity_idx| {
            let mut total = 0.0f32;
            for feature_idx in 0..input.num_features() {
                let attr = input.get(entity_idx, feature_idx).unwrap_or(0.0);
                let mult = multipliers.get(feature_idx).copied().unwrap_or(1.0);
                total += attr * mult;
            }
            op.apply(total, value)
        })
        .collect()
}
