//! Shared numeric helpers of the anomaly detectors: input validation,
//! feature standardisation, distances and seeded sampling.

use crate::{AuditError, AuditResult};
use legalis_core::sim_rng::SimRng;

/// Checks that `data` is a non-empty matrix of finite values whose rows all
/// have the same, non-zero length; returns that length.
pub(crate) fn check_matrix(data: &[Vec<f64>], what: &str) -> AuditResult<usize> {
    let first = data
        .first()
        .ok_or_else(|| AuditError::InvalidRecord(format!("{what}: no data points")))?;
    let dims = first.len();
    if dims == 0 {
        return Err(AuditError::InvalidRecord(format!(
            "{what}: data points have no features"
        )));
    }
    for (row, point) in data.iter().enumerate() {
        check_point(point, dims, what).map_err(|e| match e {
            AuditError::InvalidRecord(m) => AuditError::InvalidRecord(format!("{m} (row {row})")),
            other => other,
        })?;
    }
    Ok(dims)
}

/// Checks one point against the dimension of a fitted model.
pub(crate) fn check_point(point: &[f64], dims: usize, what: &str) -> AuditResult<()> {
    if point.len() != dims {
        return Err(AuditError::InvalidRecord(format!(
            "{what}: a point has {} features, the model has {dims}",
            point.len()
        )));
    }
    if point.iter().any(|v| !v.is_finite()) {
        return Err(AuditError::InvalidRecord(format!(
            "{what}: a feature value is not finite"
        )));
    }
    Ok(())
}

/// Squared Euclidean distance.
pub(crate) fn squared_distance(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// Euclidean distance.
pub(crate) fn distance(a: &[f64], b: &[f64]) -> f64 {
    squared_distance(a, b).sqrt()
}

/// `m` distinct indices of `0..n` chosen uniformly without replacement
/// (a partial Fisher-Yates shuffle), in the order drawn. `m` is capped at
/// `n`.
pub(crate) fn sample_without_replacement(n: usize, m: usize, rng: &mut SimRng) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..n).collect();
    let m = m.min(n);
    for i in 0..m {
        // `n - i >= 1`, so an index always exists.
        let j = i + rng.gen_index(n - i).unwrap_or(0);
        indices.swap(i, j);
    }
    indices.truncate(m);
    indices
}

/// Per-feature standardisation `(x - mean) / scale` fitted on training
/// data, with the population standard deviation as the scale. A feature
/// that is constant in the training data gets scale 1 (the convention of
/// scikit-learn's `StandardScaler`), so that a value differing from the
/// constant is still a finite distance away instead of an infinite one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Scaler {
    mean: Vec<f64>,
    scale: Vec<f64>,
}

impl Scaler {
    pub(crate) fn fit(data: &[Vec<f64>]) -> AuditResult<Self> {
        let dims = check_matrix(data, "feature scaling")?;
        let n = data.len() as f64;
        let mut mean = vec![0.0; dims];
        for point in data {
            for (m, v) in mean.iter_mut().zip(point) {
                *m += v;
            }
        }
        for m in &mut mean {
            *m /= n;
        }
        let mut var = vec![0.0; dims];
        for point in data {
            for ((s, v), m) in var.iter_mut().zip(point).zip(&mean) {
                *s += (v - m) * (v - m);
            }
        }
        let scale = var
            .into_iter()
            .map(|s| {
                let sd = (s / n).sqrt();
                if sd > 0.0 && sd.is_finite() { sd } else { 1.0 }
            })
            .collect();
        Ok(Self { mean, scale })
    }

    pub(crate) fn dims(&self) -> usize {
        self.mean.len()
    }

    pub(crate) fn transform(&self, point: &[f64]) -> AuditResult<Vec<f64>> {
        check_point(point, self.dims(), "feature scaling")?;
        Ok(point
            .iter()
            .zip(&self.mean)
            .zip(&self.scale)
            .map(|((v, m), s)| (v - m) / s)
            .collect())
    }

    pub(crate) fn transform_all(&self, data: &[Vec<f64>]) -> AuditResult<Vec<Vec<f64>>> {
        data.iter().map(|p| self.transform(p)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_features_get_unit_scale() -> AuditResult<()> {
        let data = vec![vec![1.0, 5.0], vec![3.0, 5.0]];
        let s = Scaler::fit(&data)?;
        // mean (2, 5); population sd (1, 0 -> 1)
        assert_eq!(s.transform(&[3.0, 6.0])?, vec![1.0, 1.0]);
        assert!(Scaler::fit(&[vec![f64::NAN]]).is_err());
        assert!(Scaler::fit(&[]).is_err());
        assert!(s.transform(&[1.0]).is_err());
        Ok(())
    }

    #[test]
    fn sampling_is_distinct_and_seeded() {
        let a = sample_without_replacement(10, 4, &mut SimRng::seed_from_u64(7));
        let b = sample_without_replacement(10, 4, &mut SimRng::seed_from_u64(7));
        assert_eq!(a, b);
        let mut sorted = a.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 4);
        assert_eq!(
            sample_without_replacement(3, 10, &mut SimRng::seed_from_u64(1)).len(),
            3
        );
    }
}
