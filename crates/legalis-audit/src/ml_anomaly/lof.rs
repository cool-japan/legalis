//! Local Outlier Factor (M. M. Breunig, H.-P. Kriegel, R. T. Ng, J. Sander,
//! "LOF: Identifying Density-Based Local Outliers", SIGMOD 2000,
//! definitions 3-7).
//!
//! For a reference set fitted with [`LocalOutlierFactor::fit`]:
//!
//! * the `k` nearest neighbours `N_k(p)` of a point (Euclidean distance);
//! * `k-distance(o)`: the distance from `o` to its `k`-th nearest
//!   neighbour;
//! * `reach-dist_k(p, o) = max(k-distance(o), d(p, o))`;
//! * `lrd_k(p) = 1 / mean_{o ∈ N_k(p)} reach-dist_k(p, o)`;
//! * `LOF_k(p) = mean_{o ∈ N_k(p)} lrd_k(o) / lrd_k(p)`.
//!
//! Values near 1 mean a density like the neighbours'; larger values mean an
//! outlier. Two conventions follow scikit-learn's `LocalOutlierFactor`,
//! because the paper leaves them open and audit features repeat a lot:
//! `N_k(p)` holds exactly `k` points (ties at the `k`-th distance are broken
//! by the order of the reference set, where the paper would include all
//! tied points), and `lrd` adds `1e-10` to the mean reachability distance so
//! that duplicated points give a large finite density instead of a division
//! by zero. A reference point's own neighbourhood excludes the point itself
//! (by position, not by value); a new point
//! ([`LocalOutlierFactor::score`], the "novelty" mode) takes its neighbours
//! from the whole reference set.
//!
//! Fitting costs `O(n² d)` time for `n` reference points; callers bound `n`
//! (the detector samples at most
//! [`super::MLModelOptions::max_reference_points`]).

use super::data::{check_matrix, check_point, distance};
use crate::{AuditError, AuditResult};

/// The term scikit-learn adds to the mean reachability distance.
const LRD_EPSILON: f64 = 1e-10;

/// A fitted Local Outlier Factor reference set.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalOutlierFactor {
    points: Vec<Vec<f64>>,
    k: usize,
    k_distance: Vec<f64>,
    lrd: Vec<f64>,
    neighbours: Vec<Vec<usize>>,
}

impl LocalOutlierFactor {
    /// Fits the reference set. `k` is capped at `n - 1`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for `k = 0`, fewer than two points,
    /// ragged data or non-finite values.
    pub fn fit(data: &[Vec<f64>], k: usize) -> AuditResult<Self> {
        check_matrix(data, "local outlier factor")?;
        if data.len() < 2 {
            return Err(AuditError::InvalidRecord(
                "local outlier factor: at least two reference points are needed".into(),
            ));
        }
        if k == 0 {
            return Err(AuditError::InvalidRecord(
                "local outlier factor: k must be positive".into(),
            ));
        }
        let k = k.min(data.len() - 1);
        let mut neighbours = Vec::with_capacity(data.len());
        let mut k_distance = Vec::with_capacity(data.len());
        for (i, p) in data.iter().enumerate() {
            let nn = nearest(data, p, k, Some(i));
            k_distance.push(nn.last().map_or(0.0, |&(_, d)| d));
            neighbours.push(nn.into_iter().map(|(j, _)| j).collect::<Vec<_>>());
        }
        let lrd = data
            .iter()
            .zip(&neighbours)
            .map(|(p, nn)| {
                let total: f64 = nn
                    .iter()
                    .map(|&o| k_distance[o].max(distance(p, &data[o])))
                    .sum();
                1.0 / (total / k as f64 + LRD_EPSILON)
            })
            .collect();
        Ok(Self {
            points: data.to_vec(),
            k,
            k_distance,
            lrd,
            neighbours,
        })
    }

    /// The number of neighbours actually used.
    #[must_use]
    pub fn k(&self) -> usize {
        self.k
    }

    /// The LOF of every reference point, in the order of the reference set
    /// (the outlier factor of the paper; scikit-learn reports its negation
    /// as `negative_outlier_factor_`).
    #[must_use]
    pub fn reference_factors(&self) -> Vec<f64> {
        self.neighbours
            .iter()
            .zip(&self.lrd)
            .map(|(nn, own)| {
                let mean: f64 = nn.iter().map(|&o| self.lrd[o]).sum::<f64>() / self.k as f64;
                mean / own
            })
            .collect()
    }

    /// The LOF of a new point with respect to the reference set.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a point of the wrong dimension or
    /// with a non-finite value.
    pub fn score(&self, point: &[f64]) -> AuditResult<f64> {
        let dims = self.points.first().map_or(0, Vec::len);
        check_point(point, dims, "local outlier factor")?;
        let nn = nearest(&self.points, point, self.k, None);
        let reach: f64 = nn.iter().map(|&(o, d)| self.k_distance[o].max(d)).sum();
        let own = 1.0 / (reach / self.k as f64 + LRD_EPSILON);
        let mean: f64 = nn.iter().map(|&(o, _)| self.lrd[o]).sum::<f64>() / self.k as f64;
        Ok(mean / own)
    }
}

/// The `k` nearest points of `data` to `point` as (index, distance), nearest
/// first, ties broken by index; `skip` excludes one index.
fn nearest(data: &[Vec<f64>], point: &[f64], k: usize, skip: Option<usize>) -> Vec<(usize, f64)> {
    let mut all: Vec<(usize, f64)> = data
        .iter()
        .enumerate()
        .filter(|(j, _)| Some(*j) != skip)
        .map(|(j, q)| (j, distance(point, q)))
        .collect();
    all.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    all.truncate(k);
    all
}
