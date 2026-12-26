//! Performance optimizations for diff operations.
//!
//! This module provides caching, memoization, and incremental diff support
//! to improve performance when working with multiple diffs.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::optimization::{DiffCache, IncrementalDiffer};
//!
//! // Using cache for repeated diffs
//! let mut cache = DiffCache::new(100);
//! let old = Statute::new("law", "V1", Effect::new(EffectType::Grant, "Benefit"));
//! let new = Statute::new("law", "V2", Effect::new(EffectType::Grant, "Benefit"));
//!
//! let result = cache.get_or_compute(&old, &new, legalis_diff::diff).unwrap();
//! assert_eq!(cache.stats().misses, 1);
//!
//! // Using incremental differ for version tracking
//! let mut differ = IncrementalDiffer::new();
//! let _ = differ.add_version(old);
//! let diff = differ.add_version(new).unwrap();
//! assert!(diff.is_some());
//! ```

use crate::digests::pair_digest;
use crate::hashing::sha256_words;
use crate::{DiffResult, StatuteDiff};
use legalis_core::digest::{condition_digest, effect_digest};
use legalis_core::{Condition, Effect, Statute, StatuteException};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// A cache for diff results, keyed by the whole content of both statutes
/// ([`crate::digests::pair_digest`]). The oldest entry is evicted first; a
/// pair without a canonical form (a NaN in it) is computed every time.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::optimization::DiffCache;
///
/// let mut cache = DiffCache::new(10);
/// let old = Statute::new("test", "Old", Effect::new(EffectType::Grant, "Test"));
/// let new = Statute::new("test", "New", Effect::new(EffectType::Grant, "Test"));
///
/// let result = cache.get_or_compute(&old, &new, legalis_diff::diff).unwrap();
/// assert_eq!(result.statute_id, "test");
///
/// let stats = cache.stats();
/// assert_eq!(stats.misses, 1);
/// ```
pub struct DiffCache {
    cache: HashMap<String, StatuteDiff>,
    /// The keys of `cache` in the order they were added.
    order: VecDeque<String>,
    max_size: usize,
    hits: usize,
    misses: usize,
}

impl DiffCache {
    /// Creates a new diff cache with the specified maximum size.
    pub fn new(max_size: usize) -> Self {
        Self {
            cache: HashMap::new(),
            order: VecDeque::new(),
            max_size,
            hits: 0,
            misses: 0,
        }
    }

    /// Gets a cached diff result or computes it.
    pub fn get_or_compute<F>(
        &mut self,
        old: &Statute,
        new: &Statute,
        compute: F,
    ) -> DiffResult<StatuteDiff>
    where
        F: FnOnce(&Statute, &Statute) -> DiffResult<StatuteDiff>,
    {
        let key = pair_digest(old, new).ok();

        if let Some(cached) = key.as_ref().and_then(|key| self.cache.get(key)) {
            self.hits += 1;
            return Ok(cached.clone());
        }

        self.misses += 1;
        let result = compute(old, new)?;

        if let Some(key) = key
            && self.max_size > 0
        {
            while self.cache.len() >= self.max_size {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.cache.remove(&oldest);
            }
            self.order.push_back(key.clone());
            self.cache.insert(key, result.clone());
        }
        Ok(result)
    }

    /// Returns cache statistics.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            size: self.cache.len(),
            max_size: self.max_size,
            hits: self.hits,
            misses: self.misses,
            hit_rate: if self.hits + self.misses == 0 {
                0.0
            } else {
                self.hits as f64 / (self.hits + self.misses) as f64
            },
        }
    }

    /// Clears the cache.
    pub fn clear(&mut self) {
        self.cache.clear();
        self.order.clear();
        self.hits = 0;
        self.misses = 0;
    }
}

/// Cache statistics.
#[derive(Debug, Clone)]
pub struct CacheStats {
    /// Current cache size.
    pub size: usize,
    /// Maximum cache size.
    pub max_size: usize,
    /// Number of cache hits.
    pub hits: usize,
    /// Number of cache misses.
    pub misses: usize,
    /// Hit rate (0.0 to 1.0).
    pub hit_rate: f64,
}

/// Incremental diff support.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_diff::optimization::IncrementalDiffer;
///
/// let mut differ = IncrementalDiffer::new();
///
/// let v1 = Statute::new("law", "V1", Effect::new(EffectType::Grant, "Benefit"));
/// let result1 = differ.add_version(v1).unwrap();
/// assert!(result1.is_none()); // First version has no diff
///
/// let v2 = Statute::new("law", "V2", Effect::new(EffectType::Grant, "Benefit"));
/// let result2 = differ.add_version(v2).unwrap();
/// assert!(result2.is_some()); // Second version has a diff
/// ```
pub struct IncrementalDiffer {
    /// Previous statute state.
    previous: Option<Statute>,
    /// Accumulated diffs.
    diffs: Vec<StatuteDiff>,
}

impl IncrementalDiffer {
    /// Creates a new incremental differ.
    pub fn new() -> Self {
        Self {
            previous: None,
            diffs: Vec::new(),
        }
    }

    /// Adds a new statute version and computes the incremental diff.
    pub fn add_version(&mut self, statute: Statute) -> DiffResult<Option<StatuteDiff>> {
        if let Some(prev) = &self.previous {
            let diff = crate::diff(prev, &statute)?;
            self.diffs.push(diff.clone());
            self.previous = Some(statute);
            Ok(Some(diff))
        } else {
            self.previous = Some(statute);
            Ok(None)
        }
    }

    /// Returns all accumulated diffs.
    pub fn get_diffs(&self) -> &[StatuteDiff] {
        &self.diffs
    }

    /// Resets the incremental differ.
    pub fn reset(&mut self) {
        self.previous = None;
        self.diffs.clear();
    }
}

impl Default for IncrementalDiffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Batch diff computation with optimizations.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::optimization::BatchDiffer;
///
/// let mut batch = BatchDiffer::new(100);
/// let pairs = vec![
///     (
///         Statute::new("law1", "Old", Effect::new(EffectType::Grant, "Benefit")),
///         Statute::new("law1", "New", Effect::new(EffectType::Grant, "Benefit")),
///     ),
/// ];
///
/// let diffs = batch.compute_batch(&pairs).unwrap();
/// assert_eq!(diffs.len(), 1);
/// ```
pub struct BatchDiffer {
    cache: DiffCache,
}

impl BatchDiffer {
    /// Creates a new batch differ with the specified cache size.
    pub fn new(cache_size: usize) -> Self {
        Self {
            cache: DiffCache::new(cache_size),
        }
    }

    /// Computes diffs for multiple statute pairs with caching.
    pub fn compute_batch(&mut self, pairs: &[(Statute, Statute)]) -> DiffResult<Vec<StatuteDiff>> {
        pairs
            .iter()
            .map(|(old, new)| self.cache.get_or_compute(old, new, crate::diff))
            .collect()
    }

    /// Returns cache statistics.
    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    /// Clears the cache.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }
}

impl Default for BatchDiffer {
    fn default() -> Self {
        Self::new(100)
    }
}

/// Precompiled diff metadata for fast incremental updates.
///
/// The hashes are the first eight bytes of content digests of the title, each
/// precondition, each exception, the effect, and the remaining fields of the
/// statute together (dates, jurisdiction, entity types, derivation, discretion,
/// version). [`crate::diff`] tells which of those changed.
#[derive(Debug, Clone)]
pub struct PrecompiledDiffMetadata {
    /// Statute ID
    pub statute_id: String,
    /// Precomputed hashes of the preconditions, followed by those of the
    /// exceptions and by one of all remaining fields
    pub precondition_hashes: Vec<u64>,
    /// Precomputed effect hash
    pub effect_hash: u64,
    /// Precomputed title hash
    pub title_hash: u64,
    /// Timestamp of compilation
    pub compiled_at: std::time::Instant,
}

/// The first eight bytes of a digest.
fn leading_word(digest: &[u8]) -> u64 {
    digest
        .iter()
        .take(8)
        .fold(0, |word, byte| (word << 8) | u64::from(*byte))
}

fn condition_hash(condition: &Condition) -> u64 {
    match condition_digest(condition) {
        Ok(digest) => leading_word(digest.as_ref()),
        // No canonical form (a NaN): the Debug text of a condition is
        // determined by its content.
        Err(_) => sha256_words(&[b"condition", format!("{condition:?}").as_bytes()])[0],
    }
}

fn exception_hash(exception: &StatuteException) -> u64 {
    sha256_words(&[
        b"exception",
        exception.id.as_bytes(),
        exception.description.as_bytes(),
        &condition_hash(&exception.condition).to_be_bytes(),
    ])[0]
}

fn effect_hash(effect: &Effect) -> u64 {
    match effect_digest(effect) {
        Ok(digest) => leading_word(digest.as_ref()),
        Err(_) => {
            let parameters: BTreeMap<_, _> = effect.parameters.iter().collect();
            let text = format!(
                "{:?} {:?} {parameters:?}",
                effect.effect_type, effect.description
            );
            sha256_words(&[b"effect", text.as_bytes()])[0]
        }
    }
}

/// A hash of the fields that have none of their own.
fn remaining_hash(statute: &Statute) -> u64 {
    // Without `..`: a field added to `Statute` must be hashed somewhere.
    let Statute {
        id: _,
        title: _,
        preconditions: _,
        effect: _,
        discretion_logic,
        temporal_validity,
        version,
        jurisdiction,
        derives_from,
        applies_to,
        exceptions: _,
    } = statute;
    let text = format!(
        "{discretion_logic:?} {temporal_validity:?} {version:?} {jurisdiction:?} \
         {derives_from:?} {applies_to:?}"
    );
    sha256_words(&[b"remaining", text.as_bytes()])[0]
}

impl PrecompiledDiffMetadata {
    /// Compiles metadata for a statute.
    pub fn compile(statute: &Statute) -> Self {
        Self {
            statute_id: statute.id.clone(),
            precondition_hashes: statute
                .preconditions
                .iter()
                .map(condition_hash)
                .chain(statute.exceptions.iter().map(exception_hash))
                .chain([remaining_hash(statute)])
                .collect(),
            effect_hash: effect_hash(&statute.effect),
            title_hash: sha256_words(&[b"title", statute.title.as_bytes()])[0],
            compiled_at: std::time::Instant::now(),
        }
    }

    /// Whether the statute has the id and the content that were compiled: all
    /// its fields are hashed again.
    pub fn is_valid_for(&self, statute: &Statute) -> bool {
        let current = Self::compile(statute);
        self.statute_id == current.statute_id
            && self.title_hash == current.title_hash
            && self.effect_hash == current.effect_hash
            && self.precondition_hashes == current.precondition_hashes
    }

    /// Computes a quick diff against another precompiled metadata.
    pub fn quick_diff(&self, other: &Self) -> QuickDiffResult {
        let mut changed_preconditions = Vec::new();
        let split = |hashes: &[u64]| match hashes.split_last() {
            Some((remaining, items)) => (Some(*remaining), items.to_vec()),
            None => (None, Vec::new()),
        };
        let (old_remaining, old_items) = split(&self.precondition_hashes);
        let (new_remaining, new_items) = split(&other.precondition_hashes);
        let max_len = old_items.len().max(new_items.len());

        for i in 0..max_len {
            if old_items.get(i) != new_items.get(i) {
                changed_preconditions.push(i);
            }
        }
        if old_remaining != new_remaining {
            changed_preconditions.push(max_len);
        }

        QuickDiffResult {
            title_changed: self.title_hash != other.title_hash,
            effect_changed: self.effect_hash != other.effect_hash,
            changed_precondition_indices: changed_preconditions,
        }
    }
}

/// Result of a quick diff between precompiled metadata.
#[derive(Debug, Clone)]
pub struct QuickDiffResult {
    /// Whether the title changed
    pub title_changed: bool,
    /// Whether the effect changed
    pub effect_changed: bool,
    /// Indices of preconditions that changed. An index at or past the number of
    /// preconditions is that of an exception, and the one past all of those in
    /// both versions stands for the remaining fields of the statute
    pub changed_precondition_indices: Vec<usize>,
}

impl QuickDiffResult {
    /// Returns true if there are any changes.
    pub fn has_changes(&self) -> bool {
        self.title_changed || self.effect_changed || !self.changed_precondition_indices.is_empty()
    }
}

/// Incremental compilation cache for diff metadata.
pub struct IncrementalCompilationCache {
    /// Cached precompiled metadata
    cache: HashMap<String, PrecompiledDiffMetadata>,
    /// Maximum cache size
    max_size: usize,
}

impl IncrementalCompilationCache {
    /// Creates a new incremental compilation cache.
    #[must_use]
    pub fn new(max_size: usize) -> Self {
        Self {
            cache: HashMap::new(),
            max_size,
        }
    }

    /// Gets or compiles metadata for a statute.
    pub fn get_or_compile(&mut self, statute: &Statute) -> &PrecompiledDiffMetadata {
        if !self.cache.contains_key(&statute.id) || !self.cache[&statute.id].is_valid_for(statute) {
            if self.cache.len() >= self.max_size {
                // Which entry goes is not specified.
                if let Some(key) = self.cache.keys().next().cloned() {
                    self.cache.remove(&key);
                }
            }

            let metadata = PrecompiledDiffMetadata::compile(statute);
            self.cache.insert(statute.id.clone(), metadata);
        }

        self.cache
            .entry(statute.id.clone())
            .or_insert_with(|| PrecompiledDiffMetadata::compile(statute))
    }

    /// Performs a quick diff using precompiled metadata.
    pub fn quick_diff(&mut self, old: &Statute, new: &Statute) -> QuickDiffResult {
        let old_metadata = self.get_or_compile(old).clone();
        let new_metadata = self.get_or_compile(new).clone();
        old_metadata.quick_diff(&new_metadata)
    }

    /// Clears the cache.
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Returns the number of cached entries.
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Returns true if the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

impl Default for IncrementalCompilationCache {
    fn default() -> Self {
        Self::new(100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    fn create_test_statute(id: &str, title: &str, age: u32) -> Statute {
        Statute::new(id, title, Effect::new(EffectType::Grant, "Test effect")).with_precondition(
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: age,
            },
        )
    }

    #[test]
    fn test_diff_cache_basic() {
        let mut cache = DiffCache::new(10);
        let old = create_test_statute("test", "Old", 18);
        let new = create_test_statute("test", "New", 21);

        let result1 = cache.get_or_compute(&old, &new, crate::diff).unwrap();
        let result2 = cache.get_or_compute(&old, &new, crate::diff).unwrap();

        assert_eq!(result1.statute_id, result2.statute_id);
        let stats = cache.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
    }

    #[test]
    fn test_cache_eviction() {
        let mut cache = DiffCache::new(2);

        for i in 0..5 {
            let old = create_test_statute("test", "Old", 18);
            let new = create_test_statute("test", &format!("New{}", i), 18 + i);
            let _ = cache.get_or_compute(&old, &new, crate::diff);
        }

        let stats = cache.stats();
        assert!(stats.size <= 2);
    }

    #[test]
    fn test_cache_stats() {
        let cache = DiffCache::new(10);
        let stats = cache.stats();
        assert_eq!(stats.size, 0);
        assert_eq!(stats.hit_rate, 0.0);
    }

    #[test]
    fn test_incremental_differ() {
        let mut differ = IncrementalDiffer::new();

        let v1 = create_test_statute("test", "V1", 18);
        let result1 = differ.add_version(v1).unwrap();
        assert!(result1.is_none()); // First version, no diff

        let v2 = create_test_statute("test", "V2", 21);
        let result2 = differ.add_version(v2).unwrap();
        assert!(result2.is_some()); // Second version, has diff

        assert_eq!(differ.get_diffs().len(), 1);
    }

    #[test]
    fn test_incremental_differ_multiple_versions() {
        let mut differ = IncrementalDiffer::new();

        for i in 0..5 {
            let v = create_test_statute("test", &format!("V{}", i), 18 + i);
            let _ = differ.add_version(v);
        }

        assert_eq!(differ.get_diffs().len(), 4); // 4 diffs for 5 versions
    }

    #[test]
    fn test_incremental_differ_reset() {
        let mut differ = IncrementalDiffer::new();
        let v1 = create_test_statute("test", "V1", 18);
        let v2 = create_test_statute("test", "V2", 21);

        let _ = differ.add_version(v1);
        let _ = differ.add_version(v2);
        assert_eq!(differ.get_diffs().len(), 1);

        differ.reset();
        assert_eq!(differ.get_diffs().len(), 0);
    }

    #[test]
    fn test_batch_differ() {
        let mut batch = BatchDiffer::new(10);
        let pairs = vec![
            (
                create_test_statute("test1", "Old1", 18),
                create_test_statute("test1", "New1", 21),
            ),
            (
                create_test_statute("test2", "Old2", 18),
                create_test_statute("test2", "New2", 21),
            ),
        ];

        let diffs = batch.compute_batch(&pairs).unwrap();
        assert_eq!(diffs.len(), 2);
    }

    #[test]
    fn test_batch_differ_caching() {
        let mut batch = BatchDiffer::new(10);
        let old = create_test_statute("test", "Old", 18);
        let new = create_test_statute("test", "New", 21);

        let pairs = vec![
            (old.clone(), new.clone()),
            (old.clone(), new.clone()), // Same pair should use cache
        ];

        let _ = batch.compute_batch(&pairs).unwrap();
        let stats = batch.cache_stats();
        assert_eq!(stats.hits, 1);
    }

    #[test]
    fn test_cache_clear() {
        let mut cache = DiffCache::new(10);
        let old = create_test_statute("test", "Old", 18);
        let new = create_test_statute("test", "New", 21);

        let _ = cache.get_or_compute(&old, &new, crate::diff);
        assert_eq!(cache.stats().size, 1);

        cache.clear();
        assert_eq!(cache.stats().size, 0);
        assert_eq!(cache.stats().hits, 0);
    }

    #[test]
    fn test_precompiled_metadata_compile() {
        let statute = create_test_statute("test", "Test", 18);
        let metadata = PrecompiledDiffMetadata::compile(&statute);

        assert_eq!(metadata.statute_id, "test");
        // The precondition, and one for the fields without a hash of their own.
        assert_eq!(metadata.precondition_hashes.len(), 2);
        assert!(metadata.effect_hash > 0);
        assert!(metadata.title_hash > 0);
    }

    #[test]
    fn test_precompiled_metadata_validity() {
        let statute = create_test_statute("test", "Test", 18);
        let metadata = PrecompiledDiffMetadata::compile(&statute);

        assert!(metadata.is_valid_for(&statute));

        let different = create_test_statute("other", "Test", 18);
        assert!(!metadata.is_valid_for(&different));
    }

    #[test]
    fn test_quick_diff_no_changes() {
        let statute = create_test_statute("test", "Test", 18);
        let metadata1 = PrecompiledDiffMetadata::compile(&statute);
        let metadata2 = PrecompiledDiffMetadata::compile(&statute);

        let result = metadata1.quick_diff(&metadata2);
        assert!(!result.has_changes());
    }

    #[test]
    fn test_quick_diff_with_changes() {
        let old = create_test_statute("test", "Old", 18);
        let new = create_test_statute("test", "New", 21);

        let old_metadata = PrecompiledDiffMetadata::compile(&old);
        let new_metadata = PrecompiledDiffMetadata::compile(&new);

        let result = old_metadata.quick_diff(&new_metadata);
        assert!(result.has_changes());
        assert!(result.title_changed);
    }

    #[test]
    fn test_incremental_compilation_cache() {
        let mut cache = IncrementalCompilationCache::new(10);
        let statute = create_test_statute("test", "Test", 18);

        let metadata1 = cache.get_or_compile(&statute).clone();
        let metadata2 = cache.get_or_compile(&statute).clone();

        assert_eq!(metadata1.statute_id, metadata2.statute_id);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn test_incremental_cache_quick_diff() {
        let mut cache = IncrementalCompilationCache::new(10);
        let old = create_test_statute("test-v1", "Old", 18);
        let new = create_test_statute("test-v2", "New", 21);

        let result = cache.quick_diff(&old, &new);
        assert!(result.has_changes());
        assert_eq!(cache.len(), 2); // Different IDs, so two entries
    }

    #[test]
    fn test_incremental_cache_eviction() {
        let mut cache = IncrementalCompilationCache::new(2);

        for i in 0..5 {
            let statute = create_test_statute(&format!("test{}", i), "Test", 18);
            cache.get_or_compile(&statute);
        }

        assert!(cache.len() <= 2);
    }

    #[test]
    fn test_incremental_cache_clear() {
        let mut cache = IncrementalCompilationCache::new(10);
        let statute = create_test_statute("test", "Test", 18);

        cache.get_or_compile(&statute);
        assert!(!cache.is_empty());

        cache.clear();
        assert!(cache.is_empty());
    }
}
