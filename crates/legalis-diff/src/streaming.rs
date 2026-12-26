//! Streaming diff for large statutes and performance optimizations.
//!
//! This module provides:
//! - Streaming diff for large statutes
//! - Memory-efficient diff algorithms
//! - Incremental diff updates

use crate::{Change, DiffError, DiffResult, ImpactAssessment, StatuteDiff, VersionInfo};
use legalis_core::Statute;
use std::ops::ControlFlow;

mod incremental;

pub use incremental::IncrementalUpdater;

/// What [`StreamingDiffer::stream_changes`] delivered.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StreamSummary {
    /// The statute.
    pub statute_id: String,
    /// The version numbers, when they differ.
    pub version_info: Option<VersionInfo>,
    /// The number of changes delivered.
    pub changes: usize,
    /// The assessment of the delivered changes.
    pub impact: ImpactAssessment,
    /// Whether the consumer asked to stop before the end.
    pub stopped: bool,
}

const MEMORY_PREFIX: &str = "memory limit exceeded: ";

impl DiffError {
    /// Whether [`MemoryEfficientDiffer::diff`] stopped because the changes
    /// would take more memory than it was allowed.
    #[must_use]
    pub fn is_memory_limit(&self) -> bool {
        matches!(self, Self::UnsupportedOperation(text) if text.starts_with(MEMORY_PREFIX))
    }
}

fn same_id(old: &Statute, new: &Statute) -> DiffResult<()> {
    if old.id != new.id {
        return Err(DiffError::IdMismatch(old.id.clone(), new.id.clone()));
    }
    Ok(())
}

/// Calls `sink` with each change as it is found, rating it on the way. Later
/// fields are not compared after `sink` breaks.
fn visit(
    old: &Statute,
    new: &Statute,
    impact: &mut ImpactAssessment,
    sink: &mut dyn FnMut(Change) -> ControlFlow<()>,
) -> ControlFlow<()> {
    crate::fields::visit_changes(old, new, None, &mut |change| {
        crate::fields::rate_change(&change, impact);
        sink(change)
    })
}

/// The bytes that a change occupies, apart from the allocator's overhead.
fn footprint(change: &Change) -> usize {
    let key = match &change.target {
        crate::ChangeTarget::Metadata { key } => key.len(),
        _ => 0,
    };
    std::mem::size_of::<Change>()
        + key
        + change.description.len()
        + change.old_value.as_ref().map_or(0, String::len)
        + change.new_value.as_ref().map_or(0, String::len)
}

/// Streaming differ that processes changes incrementally.
pub struct StreamingDiffer {
    /// Most changes held by [`StreamingDiffer::stream_changes`] at a time
    buffer_size: usize,
}

impl Default for StreamingDiffer {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingDiffer {
    /// Creates a new streaming differ with default settings.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::streaming::StreamingDiffer;
    ///
    /// let differ = StreamingDiffer::new();
    /// assert!(differ.buffer_size() > 0);
    /// ```
    pub fn new() -> Self {
        Self { buffer_size: 1024 }
    }

    /// Sets the most changes that [`StreamingDiffer::stream_changes`] hands
    /// over at once (at least one).
    pub fn with_buffer_size(mut self, size: usize) -> Self {
        self.buffer_size = size;
        self
    }

    /// Has no effect: every method builds one change at a time, and
    /// [`StreamingDiffer::stream_changes`] is bounded by the buffer size.
    pub fn with_memory_efficient(self, _enabled: bool) -> Self {
        self
    }

    /// Gets the current buffer size.
    pub fn buffer_size(&self) -> usize {
        self.buffer_size
    }

    /// The diff of two statutes, all changes collected into the result. To
    /// receive them piece by piece use [`StreamingDiffer::stream_changes`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    /// use legalis_diff::streaming::StreamingDiffer;
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let differ = StreamingDiffer::new();
    /// let diff = differ.stream_diff(&old, &new).unwrap();
    /// assert_eq!(diff.statute_id, "law");
    /// ```
    pub fn stream_diff(&self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        same_id(old, new)?;
        Ok(crate::diff_with(old, new, None))
    }

    /// Hands the changes to `consume` in batches of at most the buffer size,
    /// each as soon as it is full, so that no more changes than that are held.
    /// Returning [`ControlFlow::Break`] ends the comparison.
    ///
    /// ```
    /// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    /// use legalis_diff::streaming::StreamingDiffer;
    /// use std::ops::ControlFlow;
    ///
    /// let old = Statute::new("law", "Law", Effect::new(EffectType::Grant, "x"));
    /// let mut new = old.clone();
    /// for value in 0..5 {
    ///     new.preconditions.push(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value });
    /// }
    /// let mut batches = Vec::new();
    /// let summary = StreamingDiffer::new()
    ///     .with_buffer_size(2)
    ///     .stream_changes(&old, &new, |batch| {
    ///         batches.push(batch.len());
    ///         ControlFlow::Continue(())
    ///     })?;
    /// assert_eq!(batches, [2, 2, 1]);
    /// assert_eq!(summary.changes, 5);
    /// # Ok::<(), legalis_diff::DiffError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`] for statutes with different ids.
    pub fn stream_changes(
        &self,
        old: &Statute,
        new: &Statute,
        mut consume: impl FnMut(&[Change]) -> ControlFlow<()>,
    ) -> DiffResult<StreamSummary> {
        same_id(old, new)?;
        let size = self.buffer_size.max(1);
        let mut batch = Vec::new();
        let mut delivered = 0;
        let mut impact = ImpactAssessment::default();
        let mut flow = visit(old, new, &mut impact, &mut |change| {
            batch.push(change);
            if batch.len() < size {
                return ControlFlow::Continue(());
            }
            delivered += batch.len();
            let flow = consume(&batch);
            batch.clear();
            flow
        });
        if flow.is_continue() && !batch.is_empty() {
            delivered += batch.len();
            flow = consume(&batch);
        }
        Ok(StreamSummary {
            statute_id: old.id.clone(),
            version_info: crate::version_info(old, new),
            changes: delivered,
            impact,
            stopped: flow.is_break(),
        })
    }
}

/// A differ that refuses to build more changes than a memory budget allows.
pub struct MemoryEfficientDiffer {
    /// Most bytes that the changes of one diff may take
    max_memory: usize,
}

impl Default for MemoryEfficientDiffer {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryEfficientDiffer {
    /// Creates a new memory-efficient differ.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::streaming::MemoryEfficientDiffer;
    ///
    /// let differ = MemoryEfficientDiffer::new();
    /// ```
    pub fn new() -> Self {
        Self {
            max_memory: 10 * 1024 * 1024, // 10 MB default
        }
    }

    /// Sets the most bytes that the changes of one diff may take (their
    /// structures and texts; the input and the working memory of the
    /// alignment of the preconditions are not counted). 10 MB by default.
    pub fn with_max_memory(mut self, bytes: usize) -> Self {
        self.max_memory = bytes;
        self
    }

    /// Computes the diff, stopping as soon as the changes exceed the limit.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::streaming::MemoryEfficientDiffer;
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let differ = MemoryEfficientDiffer::new();
    /// let diff = differ.diff(&old, &new).unwrap();
    /// assert_eq!(diff.statute_id, "law");
    ///
    /// let tiny = MemoryEfficientDiffer::new().with_max_memory(8);
    /// assert!(tiny.diff(&old, &new).is_err_and(|e| e.is_memory_limit()));
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`], and an error for which
    /// [`DiffError::is_memory_limit`] holds when the limit is exceeded; no
    /// partial result is returned.
    pub fn diff(&self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        same_id(old, new)?;
        let mut changes = Vec::new();
        let mut impact = ImpactAssessment::default();
        let mut used = 0usize;
        let flow = visit(old, new, &mut impact, &mut |change| {
            used = used.saturating_add(footprint(&change));
            if used > self.max_memory {
                return ControlFlow::Break(());
            }
            changes.push(change);
            ControlFlow::Continue(())
        });
        if flow.is_break() {
            return Err(DiffError::UnsupportedOperation(format!(
                "{MEMORY_PREFIX}the changes of {:?} need more than {} bytes",
                old.id, self.max_memory
            )));
        }
        Ok(StatuteDiff {
            statute_id: old.id.clone(),
            version_info: crate::version_info(old, new),
            changes,
            impact,
        })
    }
}

/// Memory pool for reusing allocations across multiple diff operations.
pub struct MemoryPool {
    /// Reusable change vectors
    change_buffers: std::sync::Mutex<Vec<Vec<Change>>>,
    /// Maximum number of buffers to pool
    max_pooled_buffers: usize,
}

impl MemoryPool {
    /// Creates a new memory pool.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(10)
    }

    /// Creates a memory pool with specified capacity.
    #[must_use]
    pub fn with_capacity(max_buffers: usize) -> Self {
        Self {
            change_buffers: std::sync::Mutex::new(Vec::new()),
            max_pooled_buffers: max_buffers,
        }
    }

    /// Acquires a change buffer from the pool or creates a new one.
    pub fn acquire_buffer(&self) -> Vec<Change> {
        self.change_buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or_default()
    }

    /// Returns a buffer to the pool for reuse.
    pub fn release_buffer(&self, mut buffer: Vec<Change>) {
        buffer.clear();
        let mut pool = self
            .change_buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pool.len() < self.max_pooled_buffers {
            pool.push(buffer);
        }
    }

    /// Returns the number of buffers currently in the pool.
    pub fn pool_size(&self) -> usize {
        self.change_buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

impl Default for MemoryPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Optimized streaming differ with memory pooling.
pub struct PooledStreamingDiffer {
    pool: std::sync::Arc<MemoryPool>,
    buffer_size: usize,
}

impl PooledStreamingDiffer {
    /// Creates a new pooled streaming differ.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pool: std::sync::Arc::new(MemoryPool::new()),
            buffer_size: 1024,
        }
    }

    /// Creates a pooled differ with a shared memory pool.
    #[must_use]
    pub fn with_pool(pool: std::sync::Arc<MemoryPool>) -> Self {
        Self {
            pool,
            buffer_size: 1024,
        }
    }

    /// Sets the room for changes that a buffer is given before a diff.
    #[must_use]
    pub fn with_buffer_size(mut self, size: usize) -> Self {
        self.buffer_size = size;
        self
    }

    /// Computes the diff, collecting the changes in a buffer of the pool that
    /// is returned to it afterwards, so that its room is reused.
    pub fn diff(&self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        same_id(old, new)?;
        let mut pooled = Pooled {
            pool: &self.pool,
            buffer: self.pool.acquire_buffer(),
        };
        pooled.buffer.reserve(self.buffer_size.min(MAX_RESERVE));
        let mut impact = ImpactAssessment::default();
        let _ = visit(old, new, &mut impact, &mut |change| {
            pooled.buffer.push(change);
            ControlFlow::Continue(())
        });
        Ok(StatuteDiff {
            statute_id: old.id.clone(),
            version_info: crate::version_info(old, new),
            changes: pooled.buffer.drain(..).collect(),
            impact,
        })
    }
}

/// Largest room reserved ahead of a diff.
const MAX_RESERVE: usize = 4096;

/// A buffer of a pool that goes back when dropped.
struct Pooled<'a> {
    pool: &'a MemoryPool,
    buffer: Vec<Change>,
}

impl Drop for Pooled<'_> {
    fn drop(&mut self) {
        self.pool.release_buffer(std::mem::take(&mut self.buffer));
    }
}

impl Default for PooledStreamingDiffer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChangeTarget, Severity};
    use legalis_core::Condition;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    fn test_statute() -> Statute {
        Statute::new(
            "test-law",
            "Test Law",
            Effect::new(EffectType::Grant, "Test benefit"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
    }

    #[test]
    fn test_streaming_differ_basic() {
        let old = test_statute();
        let new = old.clone();

        let differ = StreamingDiffer::new();
        let diff = differ.stream_diff(&old, &new).unwrap();

        assert!(diff.changes.is_empty());
        assert_eq!(diff.impact.severity, Severity::None);
    }

    #[test]
    fn test_streaming_differ_with_changes() {
        let old = test_statute();
        let mut new = old.clone();
        new.title = "Updated Law".to_string();

        let differ = StreamingDiffer::new();
        let diff = differ.stream_diff(&old, &new).unwrap();

        assert!(!diff.changes.is_empty());
        assert!(
            diff.changes
                .iter()
                .any(|c| matches!(c.target, ChangeTarget::Title))
        );
    }

    #[test]
    fn test_streaming_differ_memory_efficient() {
        let old = test_statute();
        let mut new = old.clone();
        new.preconditions.push(Condition::Income {
            operator: ComparisonOp::LessOrEqual,
            value: 50000,
        });

        let differ = StreamingDiffer::new().with_memory_efficient(true);
        let diff = differ.stream_diff(&old, &new).unwrap();

        assert!(diff.impact.affects_eligibility);
    }

    #[test]
    fn test_incremental_updater() {
        let v1 = test_statute();
        let mut v2 = v1.clone();
        v2.title = "Version 2".to_string();

        let mut updater = IncrementalUpdater::new();
        assert!(!updater.has_previous_diff());

        let diff = updater.update(&v1, &v2).unwrap();
        assert!(updater.has_previous_diff());
        assert!(!diff.changes.is_empty());
    }

    #[test]
    fn test_incremental_updater_clear() {
        let v1 = test_statute();
        let v2 = test_statute();

        let mut updater = IncrementalUpdater::new();
        updater.update(&v1, &v2).unwrap();

        assert!(updater.has_previous_diff());
        updater.clear();
        assert!(!updater.has_previous_diff());
    }

    #[test]
    fn test_memory_efficient_differ() {
        let old = test_statute();
        let new = test_statute();

        let differ = MemoryEfficientDiffer::new().with_max_memory(5 * 1024 * 1024); // 5 MB

        let diff = differ.diff(&old, &new).unwrap();
        assert_eq!(diff.statute_id, "test-law");
    }

    #[test]
    fn test_buffer_size_configuration() {
        let differ = StreamingDiffer::new().with_buffer_size(512);
        assert_eq!(differ.buffer_size(), 512);
    }

    #[test]
    fn test_streaming_large_preconditions() {
        let old = test_statute();
        let mut new = old.clone();

        // Add many preconditions
        for i in 0..100 {
            new.preconditions.push(Condition::Income {
                operator: ComparisonOp::GreaterOrEqual,
                value: i * 1000,
            });
        }

        let differ = StreamingDiffer::new()
            .with_buffer_size(10)
            .with_memory_efficient(true);

        let diff = differ.stream_diff(&old, &new).unwrap();
        assert!(diff.impact.affects_eligibility);
        assert_eq!(diff.changes.len(), 100); // 100 new preconditions
    }

    #[test]
    fn test_memory_pool_basic() {
        let pool = MemoryPool::new();
        assert_eq!(pool.pool_size(), 0);

        let buffer = pool.acquire_buffer();
        assert!(buffer.is_empty());

        pool.release_buffer(buffer);
        assert_eq!(pool.pool_size(), 1);
    }

    #[test]
    fn test_memory_pool_reuse() {
        let pool = MemoryPool::new();

        // Acquire and release a buffer
        let buffer = pool.acquire_buffer();
        pool.release_buffer(buffer);

        // Acquire again - should get the same buffer
        let buffer2 = pool.acquire_buffer();
        assert!(buffer2.is_empty());
        assert_eq!(pool.pool_size(), 0);
    }

    #[test]
    fn test_memory_pool_capacity() {
        let pool = MemoryPool::with_capacity(2);

        // Release 3 buffers, but only 2 should be kept
        pool.release_buffer(Vec::new());
        pool.release_buffer(Vec::new());
        pool.release_buffer(Vec::new());

        assert_eq!(pool.pool_size(), 2);
    }

    #[test]
    fn test_pooled_streaming_differ() {
        let old = test_statute();
        let new = test_statute();

        let differ = PooledStreamingDiffer::new();
        let diff = differ.diff(&old, &new).unwrap();

        assert_eq!(diff.statute_id, "test-law");
    }

    #[test]
    fn test_pooled_differ_with_shared_pool() {
        let pool = std::sync::Arc::new(MemoryPool::with_capacity(5));

        let differ1 = PooledStreamingDiffer::with_pool(pool.clone());
        let differ2 = PooledStreamingDiffer::with_pool(pool.clone());

        let old = test_statute();
        let new = test_statute();

        let _diff1 = differ1.diff(&old, &new).unwrap();
        let _diff2 = differ2.diff(&old, &new).unwrap();

        // Both differs share the same pool
    }
}
