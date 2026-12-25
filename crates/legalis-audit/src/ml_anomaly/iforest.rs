//! Isolation Forest (F. T. Liu, K. M. Ting, Z.-H. Zhou, "Isolation Forest",
//! ICDM 2008, Algorithms 1-3 and equations 1-2).
//!
//! An ensemble of `t` isolation trees, each grown on a subsample of `ψ`
//! points drawn without replacement, with a height limit of
//! `ceil(log2 ψ)`. A node splits on a feature chosen uniformly among the
//! features that are not constant in the node, at a threshold drawn
//! uniformly between the node's minimum and maximum of that feature
//! (points with a value below the threshold go left). The path length
//! `h(x)` counts the edges from the root to the external node reached, plus
//! `c(size)` for the points the external node still holds (equation 1).
//! The anomaly score is `s(x) = 2^(-E[h(x)] / c(ψ))` (equation 2): close to
//! 1 for points that are isolated quickly, at or below 0.5 for ordinary
//! points.
//!
//! The paper chooses the split attribute among all features; choosing among
//! the features that vary in the node (as scikit-learn's
//! `IsolationForest` does) avoids splits that separate nothing, and a node
//! whose points are all equal becomes an external node. `c(n)` follows the
//! paper for `n > 2` and scikit-learn's convention below (`c(2) = 1`,
//! `c(1) = c(0) = 0`). Randomness comes from a seeded
//! [`SimRng`], so the same seed and data give the same forest.

use super::data::{check_matrix, check_point, sample_without_replacement};
use crate::{AuditError, AuditResult};
use legalis_core::sim_rng::SimRng;

/// The Euler-Mascheroni constant used by the harmonic-number estimate
/// `H(i) ≈ ln(i) + γ` of the paper.
const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

/// The average path length `c(n)` of an unsuccessful search in a binary
/// search tree of `n` points (Liu et al. 2008, section 2):
/// `2 H(n - 1) - 2 (n - 1) / n` for `n > 2`, 1 for `n = 2`, 0 below.
#[must_use]
pub fn average_path_length(n: usize) -> f64 {
    match n {
        0 | 1 => 0.0,
        2 => 1.0,
        _ => {
            let m = (n - 1) as f64;
            2.0 * (m.ln() + EULER_GAMMA) - 2.0 * m / n as f64
        }
    }
}

/// Parameters of an [`IsolationForest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IsolationForestParams {
    /// Number of trees `t` (the paper's default is 100).
    pub trees: usize,
    /// Subsample size `ψ` per tree (the paper's default is 256; capped at
    /// the number of training points).
    pub sample_size: usize,
}

impl Default for IsolationForestParams {
    fn default() -> Self {
        Self {
            trees: 100,
            sample_size: 256,
        }
    }
}

impl IsolationForestParams {
    /// Sets the number of trees.
    #[must_use]
    pub fn with_trees(mut self, trees: usize) -> Self {
        self.trees = trees;
        self
    }

    /// Sets the subsample size.
    #[must_use]
    pub fn with_sample_size(mut self, sample_size: usize) -> Self {
        self.sample_size = sample_size;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Internal {
        feature: usize,
        threshold: f64,
        left: usize,
        right: usize,
    },
    External {
        size: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn grow(data: &[Vec<f64>], sample: Vec<usize>, limit: usize, rng: &mut SimRng) -> Self {
        let mut nodes = vec![Node::External { size: 0 }];
        // (node index, points, depth) still to grow; an explicit stack.
        let mut pending = vec![(0usize, sample, 0usize)];
        while let Some((at, points, depth)) = pending.pop() {
            let split = if depth >= limit || points.len() <= 1 {
                None
            } else {
                choose_split(data, &points, rng)
            };
            let Some((feature, threshold)) = split else {
                nodes[at] = Node::External { size: points.len() };
                continue;
            };
            let (lo, hi): (Vec<usize>, Vec<usize>) = points
                .into_iter()
                .partition(|&i| data[i][feature] < threshold);
            let left = nodes.len();
            nodes.push(Node::External { size: 0 });
            let right = nodes.len();
            nodes.push(Node::External { size: 0 });
            nodes[at] = Node::Internal {
                feature,
                threshold,
                left,
                right,
            };
            pending.push((left, lo, depth + 1));
            pending.push((right, hi, depth + 1));
        }
        Self { nodes }
    }

    fn path_length(&self, point: &[f64]) -> f64 {
        let mut at = 0;
        let mut edges = 0usize;
        loop {
            match self.nodes.get(at) {
                Some(Node::Internal {
                    feature,
                    threshold,
                    left,
                    right,
                }) => {
                    at = if point[*feature] < *threshold {
                        *left
                    } else {
                        *right
                    };
                    edges += 1;
                }
                Some(Node::External { size }) => {
                    return edges as f64 + average_path_length(*size);
                }
                None => return edges as f64,
            }
        }
    }
}

/// A feature that varies among `points` (chosen uniformly among those that
/// do) and a threshold uniform in `[min, max)`; `None` when every feature is
/// constant.
fn choose_split(data: &[Vec<f64>], points: &[usize], rng: &mut SimRng) -> Option<(usize, f64)> {
    let first = data.get(*points.first()?)?;
    let mut varying: Vec<(usize, f64, f64)> = Vec::new();
    for (feature, _) in first.iter().enumerate() {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &i in points {
            let v = data[i][feature];
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if lo < hi {
            varying.push((feature, lo, hi));
        }
    }
    let &(feature, lo, hi) = rng.choose(&varying)?;
    let mut threshold = rng.gen_range_f64(lo, hi)?;
    // A threshold equal to the minimum would send every point right and
    // isolate nothing; move it to the next representable value above.
    if threshold <= lo {
        threshold = next_up(lo);
    }
    Some((feature, threshold))
}

/// `ceil(log2 n)`; 0 for `n <= 1`.
fn height_limit_for(n: usize) -> usize {
    (usize::BITS - n.saturating_sub(1).leading_zeros()) as usize
}

fn next_up(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x == 0.0 {
        return f64::from_bits(1);
    }
    let bits = x.to_bits();
    f64::from_bits(if x > 0.0 { bits + 1 } else { bits - 1 })
}

/// A fitted Isolation Forest.
#[derive(Debug, Clone, PartialEq)]
pub struct IsolationForest {
    trees: Vec<Tree>,
    sample_size: usize,
    dims: usize,
}

impl IsolationForest {
    /// Grows the forest on `data` (rows of equal length, finite values).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for empty or ragged data, non-finite
    /// values, zero trees or a zero subsample size.
    pub fn fit(
        data: &[Vec<f64>],
        params: IsolationForestParams,
        rng: &mut SimRng,
    ) -> AuditResult<Self> {
        let dims = check_matrix(data, "isolation forest")?;
        if params.trees == 0 || params.sample_size == 0 {
            return Err(AuditError::InvalidRecord(
                "isolation forest: trees and sample size must be positive".into(),
            ));
        }
        let sample_size = params.sample_size.min(data.len());
        let limit = height_limit_for(sample_size);
        let trees = (0..params.trees)
            .map(|_| {
                let sample = sample_without_replacement(data.len(), sample_size, rng);
                Tree::grow(data, sample, limit, rng)
            })
            .collect();
        Ok(Self {
            trees,
            sample_size,
            dims,
        })
    }

    /// The subsample size `ψ` actually used.
    #[must_use]
    pub fn sample_size(&self) -> usize {
        self.sample_size
    }

    /// The height limit `ceil(log2 ψ)` of the trees.
    #[must_use]
    pub fn height_limit(&self) -> usize {
        height_limit_for(self.sample_size)
    }

    /// The mean path length `E[h(x)]` over the trees.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a point of the wrong dimension or
    /// with a non-finite value.
    pub fn mean_path_length(&self, point: &[f64]) -> AuditResult<f64> {
        check_point(point, self.dims, "isolation forest")?;
        let total: f64 = self.trees.iter().map(|t| t.path_length(point)).sum();
        Ok(total / self.trees.len() as f64)
    }

    /// The anomaly score `s(x) = 2^(-E[h(x)] / c(ψ))` in `(0, 1]`. A forest
    /// grown on a single point (`c(1) = 0`) gives 1 for every point.
    ///
    /// # Errors
    ///
    /// As [`IsolationForest::mean_path_length`].
    pub fn score(&self, point: &[f64]) -> AuditResult<f64> {
        let h = self.mean_path_length(point)?;
        let c = average_path_length(self.sample_size);
        if c <= 0.0 {
            return Ok(1.0);
        }
        Ok((-h / c).exp2())
    }
}
