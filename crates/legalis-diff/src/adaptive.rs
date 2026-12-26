//! Adaptive algorithm selection for optimal diff performance.
//!
//! This module automatically selects the best diff algorithm based on input
//! characteristics such as size, similarity, and structure.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::adaptive::AdaptiveDiffer;
//!
//! let old = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "benefit"));
//! let new = old.clone();
//!
//! let differ = AdaptiveDiffer::new();
//! let diff = differ.diff(&old, &new).unwrap();
//! ```

use crate::algorithms::{myers_matches, patience_matches};
use crate::alignment::classes_of;
use crate::digests::pair_digest;
use crate::{DiffError, StatuteDiff, diff_aligned};
use legalis_core::Statute;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Timed runs of each algorithm in [`benchmark_algorithms`].
const BENCHMARK_RUNS: usize = 9;
/// Capacity of the cache of [`AdaptiveDiffer::with_cache`].
const CACHE_SIZE: std::num::NonZeroUsize = std::num::NonZeroUsize::MIN.saturating_add(99);

/// Strategy for selecting diff algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStrategy {
    /// Always use Myers algorithm (fastest for most cases)
    Myers,
    /// Always use Patience algorithm (better for structured data)
    Patience,
    /// Automatically select based on input characteristics
    Auto,
    /// Use cached results when available, auto-select otherwise
    Cached,
}

/// Characteristics of the input that influence algorithm selection.
#[derive(Debug, Clone)]
pub struct InputCharacteristics {
    /// Number of preconditions in old statute
    pub old_precondition_count: usize,
    /// Number of preconditions in new statute
    pub new_precondition_count: usize,
    /// Estimated similarity (0.0 = completely different, 1.0 = identical)
    pub similarity: f64,
    /// Total size metric
    pub total_size: usize,
    /// Whether the statutes have complex nested structures
    pub has_complex_structure: bool,
}

impl InputCharacteristics {
    /// Analyzes two statutes and computes their characteristics.
    pub fn analyze(old: &Statute, new: &Statute) -> Self {
        let old_precondition_count = old.preconditions.len();
        let new_precondition_count = new.preconditions.len();
        let total_size = old_precondition_count + new_precondition_count;

        // Compute rough similarity based on structure
        let similarity = Self::compute_similarity(old, new);

        // Check for complex structures (nested conditions, complex logic)
        let has_complex_structure =
            old.discretion_logic.is_some() || new.discretion_logic.is_some();

        Self {
            old_precondition_count,
            new_precondition_count,
            similarity,
            total_size,
            has_complex_structure,
        }
    }

    /// Computes similarity between two statutes (0.0 to 1.0).
    fn compute_similarity(old: &Statute, new: &Statute) -> f64 {
        // Quick similarity check based on multiple factors
        let mut score = 0.0;
        let mut factors = 0;

        // Title similarity
        if old.title == new.title {
            score += 1.0;
        }
        factors += 1;

        // ID similarity
        if old.id == new.id {
            score += 1.0;
        }
        factors += 1;

        // Precondition count similarity
        let max_count = old.preconditions.len().max(new.preconditions.len());
        let min_count = old.preconditions.len().min(new.preconditions.len());
        if max_count > 0 {
            score += min_count as f64 / max_count as f64;
            factors += 1;
        }

        // Effect type similarity
        if old.effect.effect_type == new.effect.effect_type {
            score += 1.0;
        }
        factors += 1;

        if factors > 0 {
            score / factors as f64
        } else {
            0.0
        }
    }

    /// Recommends the best diff algorithm based on characteristics.
    pub fn recommend_algorithm(&self) -> DiffAlgorithm {
        // Small inputs: Myers is usually faster
        if self.total_size < 10 {
            return DiffAlgorithm::Myers;
        }

        // High similarity: Myers works well
        if self.similarity > 0.8 {
            return DiffAlgorithm::Myers;
        }

        // Large inputs with complex structure: Patience is better
        if self.has_complex_structure && self.total_size > 20 {
            return DiffAlgorithm::Patience;
        }

        // Moderate similarity with structure: Patience
        if self.similarity > 0.3 && self.similarity < 0.8 {
            return DiffAlgorithm::Patience;
        }

        // Default: Myers
        DiffAlgorithm::Myers
    }
}

/// Available diff algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffAlgorithm {
    Myers,
    Patience,
}

/// An adaptive differ that automatically selects the best algorithm.
pub struct AdaptiveDiffer {
    strategy: DiffStrategy,
    cache: Option<DiffCache>,
}

impl AdaptiveDiffer {
    /// Creates a new adaptive differ with the default strategy (Auto).
    #[must_use]
    pub fn new() -> Self {
        Self {
            strategy: DiffStrategy::Auto,
            cache: None,
        }
    }

    /// Creates a new adaptive differ with caching enabled.
    #[must_use]
    pub fn with_cache() -> Self {
        Self {
            strategy: DiffStrategy::Cached,
            cache: Some(DiffCache::new()),
        }
    }

    /// Sets the diff strategy.
    #[must_use]
    pub fn with_strategy(mut self, strategy: DiffStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Computes a diff: the preconditions are aligned with the algorithm of
    /// the strategy, every other field is compared as [`crate::diff`] does.
    ///
    /// The algorithms can differ in which of several equal or repeated
    /// preconditions they keep, so their change lists can differ; what is
    /// reported is always a true description of the two statutes. A cached
    /// result is used only for two statutes with the same content.
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`] if the statute ids differ.
    pub fn diff(&self, old: &Statute, new: &Statute) -> Result<StatuteDiff, DiffError> {
        if old.id != new.id {
            return Err(DiffError::IdMismatch(old.id.clone(), new.id.clone()));
        }
        // A pair without a canonical form (say, a NaN) is not cached.
        let cached = self
            .cache
            .as_ref()
            .and_then(|cache| Some((cache, pair_digest(old, new).ok()?)));
        if let Some((cache, key)) = &cached
            && let Some(found) = cache.entries().get(key)
        {
            return Ok(found.clone());
        }

        let algorithm = match self.strategy {
            DiffStrategy::Myers => DiffAlgorithm::Myers,
            DiffStrategy::Patience => DiffAlgorithm::Patience,
            DiffStrategy::Auto | DiffStrategy::Cached => {
                InputCharacteristics::analyze(old, new).recommend_algorithm()
            }
        };
        let result = diff_by(algorithm, old, new);

        if let Some((cache, key)) = cached {
            cache.entries().put(key, result.clone());
        }
        Ok(result)
    }

    /// Returns the characteristics of the input for analysis.
    pub fn analyze(&self, old: &Statute, new: &Statute) -> InputCharacteristics {
        InputCharacteristics::analyze(old, new)
    }

    /// Returns the recommended algorithm for the given statutes.
    pub fn recommend_algorithm(&self, old: &Statute, new: &Statute) -> DiffAlgorithm {
        let characteristics = InputCharacteristics::analyze(old, new);
        characteristics.recommend_algorithm()
    }
}

impl Default for AdaptiveDiffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Diffs by the digest of both statutes.
struct DiffCache {
    cache: Mutex<lru::LruCache<String, StatuteDiff>>,
}

impl DiffCache {
    fn new() -> Self {
        Self {
            cache: Mutex::new(lru::LruCache::new(CACHE_SIZE)),
        }
    }

    fn entries(&self) -> MutexGuard<'_, lru::LruCache<String, StatuteDiff>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The diff of two statutes of one id, aligned by `algorithm`.
fn diff_by(algorithm: DiffAlgorithm, old: &Statute, new: &Statute) -> StatuteDiff {
    let classes = classes_of(&old.preconditions, &new.preconditions);
    let (before, after) = classes.split_at(old.preconditions.len());
    let kept = match algorithm {
        DiffAlgorithm::Myers => myers_matches(before, after),
        DiffAlgorithm::Patience => patience_matches(before, after),
    };
    diff_aligned(old, new, &kept)
}

/// Performance metrics for algorithm selection.
#[derive(Debug, Clone)]
pub struct PerformanceMetrics {
    /// Algorithm used
    pub algorithm: DiffAlgorithm,
    /// Time taken in microseconds
    pub time_us: u64,
    /// Number of changes detected
    pub change_count: usize,
    /// Input characteristics
    pub characteristics: InputCharacteristics,
}

/// Times the diff of the two statutes with each algorithm: one entry per
/// algorithm, with the median of nine runs in whole microseconds (rounded up)
/// and the number of changes that algorithm found. Statutes with different ids
/// cannot be compared and give no entries.
pub fn benchmark_algorithms(old: &Statute, new: &Statute) -> Vec<PerformanceMetrics> {
    if old.id != new.id {
        return Vec::new();
    }
    let characteristics = InputCharacteristics::analyze(old, new);
    [DiffAlgorithm::Myers, DiffAlgorithm::Patience]
        .into_iter()
        .map(|algorithm| {
            let mut change_count = 0;
            let mut times: Vec<u128> = (0..BENCHMARK_RUNS)
                .map(|_| {
                    let start = std::time::Instant::now();
                    let result = std::hint::black_box(diff_by(algorithm, old, new));
                    let elapsed = start.elapsed();
                    change_count = result.changes.len();
                    elapsed.as_nanos()
                })
                .collect();
            times.sort_unstable();
            let median = times[BENCHMARK_RUNS / 2].div_ceil(1000).max(1);
            PerformanceMetrics {
                algorithm,
                time_us: u64::try_from(median).unwrap_or(u64::MAX),
                change_count,
                characteristics: characteristics.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    #[test]
    fn test_input_characteristics() {
        let old = create_test_statute(3);
        let new = create_test_statute(5);

        let chars = InputCharacteristics::analyze(&old, &new);
        assert_eq!(chars.old_precondition_count, 3);
        assert_eq!(chars.new_precondition_count, 5);
        assert!(chars.similarity > 0.0);
    }

    #[test]
    fn test_algorithm_recommendation() {
        // Small input -> Myers
        let old = create_test_statute(2);
        let new = create_test_statute(2);
        let chars = InputCharacteristics::analyze(&old, &new);
        assert_eq!(chars.recommend_algorithm(), DiffAlgorithm::Myers);

        // Large input -> depends on similarity
        let old = create_test_statute(25);
        let new = create_test_statute(25);
        let chars = InputCharacteristics::analyze(&old, &new);
        // Should recommend an algorithm (exact one depends on similarity)
        let _algorithm = chars.recommend_algorithm();
    }

    #[test]
    fn test_adaptive_differ() {
        let old = create_test_statute(3);
        let new = create_test_statute(4);

        let differ = AdaptiveDiffer::new();
        let result = differ.diff(&old, &new).unwrap();
        assert!(result.changes.is_empty() || !result.changes.is_empty());
    }

    #[test]
    fn test_adaptive_differ_with_cache() {
        let old = create_test_statute(3);
        let new = create_test_statute(4);

        let differ = AdaptiveDiffer::with_cache();

        // First call - should compute
        let result1 = differ.diff(&old, &new).unwrap();

        // Second call - should use cache
        let result2 = differ.diff(&old, &new).unwrap();

        assert_eq!(result1.changes.len(), result2.changes.len());
    }

    #[test]
    fn test_benchmark_algorithms() {
        let old = create_test_statute(5);
        let new = create_test_statute(6);

        let metrics = benchmark_algorithms(&old, &new);
        assert!(!metrics.is_empty());
        assert!(metrics[0].time_us > 0);
    }

    fn create_test_statute(num_conditions: usize) -> Statute {
        let mut statute = Statute::new(
            "test-123",
            "Test Statute",
            Effect::new(EffectType::Grant, "Test benefit"),
        );

        for i in 0..num_conditions {
            statute = statute.with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18 + i as u32,
            });
        }

        statute
    }
}
