//! Parallel and optimized integrity verification.
//!
//! This module provides optimized integrity verification using:
//! - Parallel hash verification
//! - Early termination on errors
//! - Batch verification
//! - Sampling, and re-verification of a trail that has grown

use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use rayon::prelude::*;

/// Number of worker threads available to this process (at least 1).
fn default_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
}

/// Parallel integrity verifier for audit trails.
pub struct ParallelVerifier {
    batch_size: usize,
    max_threads: usize,
}

impl ParallelVerifier {
    /// Creates a new parallel verifier with default settings.
    pub fn new() -> Self {
        Self {
            batch_size: 100,
            max_threads: default_thread_count(),
        }
    }

    /// Creates a new parallel verifier with custom batch size.
    pub fn with_batch_size(batch_size: usize) -> Self {
        Self {
            batch_size,
            max_threads: default_thread_count(),
        }
    }

    /// Creates a new parallel verifier with custom thread count.
    pub fn with_threads(max_threads: usize) -> Self {
        Self {
            batch_size: 100,
            max_threads,
        }
    }

    /// Verifies the integrity of records using parallel verification.
    ///
    /// The record hashes are recomputed on a pool of
    /// [`ParallelVerifier::with_threads`] threads in batches of
    /// [`ParallelVerifier::with_batch_size`] records; the chain links are then
    /// checked in order. The error names the first failing record.
    pub fn verify(&self, records: &[AuditRecord]) -> AuditResult<bool> {
        if records.is_empty() {
            return Ok(true);
        }
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(self.max_threads.max(1))
            .build()
            .map_err(|e| AuditError::StorageError(format!("cannot start verifier threads: {e}")))?;
        if let Some(index) = first_failure(&pool, records, self.batch_size, AuditRecord::verify) {
            return Err(AuditError::TamperDetected(format!(
                "Record {} has an invalid hash",
                records[index].id
            )));
        }

        self.verify_chain(records)?;

        Ok(true)
    }

    /// Verifies the hash chain sequentially.
    fn verify_chain(&self, records: &[AuditRecord]) -> AuditResult<()> {
        let mut expected_prev_hash: Option<String> = None;

        for record in records {
            if record.previous_hash != expected_prev_hash {
                return Err(AuditError::TamperDetected(format!(
                    "Record {} has broken chain link",
                    record.id
                )));
            }
            expected_prev_hash = Some(record.record_hash.clone());
        }

        Ok(())
    }

    /// Verifies a subset of records using indices.
    pub fn verify_subset(&self, records: &[AuditRecord], indices: &[usize]) -> AuditResult<bool> {
        for &idx in indices {
            if idx >= records.len() {
                return Err(AuditError::InvalidRecord(format!(
                    "Index {} out of bounds",
                    idx
                )));
            }
            if !records[idx].verify() {
                return Err(AuditError::TamperDetected(format!(
                    "Record at index {} has invalid hash",
                    idx
                )));
            }
        }
        Ok(true)
    }
}

/// The index of the first item for which `check` is false, checking batches
/// of `batch_size` in parallel on `pool`.
fn first_failure<T: Sync>(
    pool: &rayon::ThreadPool,
    items: &[T],
    batch_size: usize,
    check: impl Fn(&T) -> bool + Send + Sync,
) -> Option<usize> {
    let batch = batch_size.max(1);
    pool.install(|| {
        items
            .par_chunks(batch)
            .enumerate()
            .filter_map(|(chunk_index, chunk)| {
                chunk
                    .iter()
                    .position(|item| !check(item))
                    .map(|position| chunk_index * batch + position)
            })
            .min()
    })
}

impl Default for ParallelVerifier {
    fn default() -> Self {
        Self::new()
    }
}

/// Fast integrity checker that uses sampling for large datasets.
pub struct SamplingVerifier {
    sample_rate: f64,
}

impl SamplingVerifier {
    /// Creates a new sampling verifier.
    ///
    /// `sample_rate` should be between 0.0 and 1.0, where 1.0 means verify all records.
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sample_rate: sample_rate.clamp(0.0, 1.0),
        }
    }

    /// Verifies a random sample of records.
    ///
    /// `ceil(rate * n)` (at least one) distinct positions are drawn from the
    /// operating system's CSPRNG, so nobody can tell in advance which records
    /// will be looked at. For each, the record's own hash and its link to the
    /// record before it are checked. A damaged record that is not drawn goes
    /// unnoticed: for full verification, use `ParallelVerifier`.
    pub fn verify_sample(&self, records: &[AuditRecord]) -> AuditResult<bool> {
        self.verify_sample_with(records, &mut SystemRandom)
    }

    /// [`SamplingVerifier::verify_sample`] with the given random source.
    pub fn verify_sample_with(
        &self,
        records: &[AuditRecord],
        rng: &mut dyn SecureRandom,
    ) -> AuditResult<bool> {
        if records.is_empty() {
            return Ok(true);
        }

        let sample_size = ((records.len() as f64) * self.sample_rate).ceil() as usize;
        let sample_size = sample_size.clamp(1, records.len());

        for index in sample_indices(records.len(), sample_size, rng)? {
            let record = &records[index];
            let linked = match index.checked_sub(1) {
                Some(before) => {
                    record.previous_hash.as_deref() == Some(records[before].record_hash.as_str())
                }
                None => record.previous_hash.is_none(),
            };
            if !record.verify() || !linked {
                return Err(AuditError::TamperDetected(format!(
                    "Sampled record {} failed verification",
                    record.id
                )));
            }
        }

        Ok(true)
    }
}

/// A uniform number in `0..bound` (`bound > 0`) by rejection sampling.
fn uniform_below(bound: u64, rng: &mut dyn SecureRandom) -> AuditResult<u64> {
    // Values of the last, incomplete block of size `bound` are refused.
    let limit = u64::MAX - u64::MAX % bound;
    loop {
        let mut bytes = [0u8; 8];
        rng.fill_bytes(&mut bytes)?;
        let value = u64::from_le_bytes(bytes);
        if value < limit {
            return Ok(value % bound);
        }
    }
}

/// `count <= n` distinct indices below `n`, uniformly (Floyd's algorithm).
fn sample_indices(
    n: usize,
    count: usize,
    rng: &mut dyn SecureRandom,
) -> AuditResult<std::collections::BTreeSet<usize>> {
    let mut chosen = std::collections::BTreeSet::new();
    for j in n - count..n {
        let t = uniform_below(j as u64 + 1, rng)? as usize;
        if !chosen.insert(t) {
            chosen.insert(j);
        }
    }
    Ok(chosen)
}

/// Verifier of a growing trail that remembers how far it got, so that it
/// notices when records it has verified are replaced or removed. That is more
/// than one verification can show: a shortened or wholly rewritten trail is a
/// valid chain of its own.
pub struct CachedVerifier {
    last_verified_count: usize,
    last_root_hash: Option<String>,
}

impl CachedVerifier {
    /// Creates a new cached verifier.
    pub fn new() -> Self {
        Self {
            last_verified_count: 0,
            last_root_hash: None,
        }
    }

    /// Verifies `records`, which must begin with the records verified by
    /// the last successful call.
    ///
    /// Every record hash is recomputed (in parallel), those verified before
    /// too: whether an old record has been edited cannot be known otherwise.
    /// What is remembered between calls is the number of records and the
    /// hash of the last one. After an error the memory is unchanged; use
    /// [`CachedVerifier::reset`] before verifying another trail.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for fewer records than before, for
    /// another record in the last verified position, and for a changed
    /// record or a broken link anywhere.
    pub fn verify_incremental(&mut self, records: &[AuditRecord]) -> AuditResult<bool> {
        if let Some(position) = self.last_verified_count.checked_sub(1) {
            let Some(base) = records.get(position) else {
                return Err(AuditError::TamperDetected(format!(
                    "{} records were verified before, only {} are left",
                    self.last_verified_count,
                    records.len()
                )));
            };
            if self.last_root_hash.as_deref() != Some(base.record_hash.as_str()) {
                return Err(AuditError::TamperDetected(format!(
                    "record {} at position {position} is not the one verified before",
                    base.id
                )));
            }
        }
        ParallelVerifier::new().verify(records)?;
        self.last_verified_count = records.len();
        self.last_root_hash = records.last().map(|r| r.record_hash.clone());
        Ok(true)
    }

    /// Resets the cache, forcing a full verification next time.
    pub fn reset(&mut self) {
        self.last_verified_count = 0;
        self.last_root_hash = None;
    }
}

impl Default for CachedVerifier {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_records(count: usize) -> Vec<AuditRecord> {
        let mut records = Vec::new();
        let mut prev_hash = None;

        for i in 0..count {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                format!("statute-{}", i),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                prev_hash.clone(),
            );
            prev_hash = Some(record.record_hash.clone());
            records.push(record);
        }

        records
    }

    #[test]
    fn test_parallel_verifier() {
        let records = create_test_records(100);
        let verifier = ParallelVerifier::new();

        assert!(verifier.verify(&records).is_ok());
    }

    #[test]
    fn test_parallel_verifier_empty() {
        let verifier = ParallelVerifier::new();
        assert!(verifier.verify(&[]).is_ok());
    }

    #[test]
    fn test_parallel_verifier_batch_size() {
        let records = create_test_records(50);
        let verifier = ParallelVerifier::with_batch_size(10);

        assert!(verifier.verify(&records).is_ok());
    }

    #[test]
    fn test_verify_subset() {
        let records = create_test_records(20);
        let verifier = ParallelVerifier::new();

        let indices = vec![0, 5, 10, 15];
        assert!(verifier.verify_subset(&records, &indices).is_ok());
    }

    #[test]
    fn test_sampling_verifier() {
        let records = create_test_records(100);
        let verifier = SamplingVerifier::new(0.1);

        assert!(verifier.verify_sample(&records).is_ok());
    }

    #[test]
    fn test_sampling_verifier_full() {
        let records = create_test_records(50);
        let verifier = SamplingVerifier::new(1.0);

        assert!(verifier.verify_sample(&records).is_ok());
    }

    #[test]
    fn test_cached_verifier() {
        let mut verifier = CachedVerifier::new();
        let mut records = create_test_records(10);

        // First verification
        assert!(verifier.verify_incremental(&records).is_ok());
        assert_eq!(verifier.last_verified_count, 10);

        // Add more records properly linked to existing chain
        let last_hash = records.last().unwrap().record_hash.clone();
        let mut prev_hash = Some(last_hash);

        for i in 10..15 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                format!("statute-{}", i),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                prev_hash.clone(),
            );
            prev_hash = Some(record.record_hash.clone());
            records.push(record);
        }

        // The longer trail continues the one verified before
        assert!(verifier.verify_incremental(&records).is_ok());
        assert_eq!(verifier.last_verified_count, 15);
    }

    #[test]
    fn test_cached_verifier_reset() {
        let mut verifier = CachedVerifier::new();
        let records = create_test_records(10);

        assert!(verifier.verify_incremental(&records).is_ok());
        assert_eq!(verifier.last_verified_count, 10);

        verifier.reset();
        assert_eq!(verifier.last_verified_count, 0);
        assert!(verifier.last_root_hash.is_none());
    }

    #[test]
    fn batches_really_run_in_parallel() {
        // Four batches wait for each other: this only returns when four
        // threads run them at the same time.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("pool");
        let barrier = std::sync::Barrier::new(4);
        let items = [0usize, 1, 2, 3];
        let failed = first_failure(&pool, &items, 1, |_| {
            barrier.wait();
            true
        });
        assert_eq!(failed, None);
    }

    #[test]
    fn the_first_failure_is_reported_for_any_batching() {
        let records = create_test_records(40);
        let mut damaged = records.clone();
        damaged[31].statute_id = "x".to_string();
        damaged[17].statute_id = "x".to_string();
        for (threads, batch) in [(1, 0), (4, 3), (8, 100)] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("pool");
            assert_eq!(
                first_failure(&pool, &damaged, batch, AuditRecord::verify),
                Some(17)
            );
        }
        assert!(
            ParallelVerifier::with_batch_size(0)
                .verify(&records)
                .is_ok()
        );
        assert!(ParallelVerifier::with_threads(0).verify(&damaged).is_err());
    }

    #[test]
    fn sampling_finds_damage_about_as_often_as_the_rate() {
        let records = create_test_records(20);
        let mut damaged = records.clone();
        damaged[7].statute_id = "x".to_string();
        let mut broken_link = records.clone();
        let earlier = broken_link[2].previous_hash.clone();
        broken_link[7].relink(earlier);
        let verifier = SamplingVerifier::new(0.25);
        let mut rng = legalis_crypto::rand::DeterministicRng::from_seed([7; 32]);
        for (records, at_least, at_most) in [(&damaged, 200, 300), (&broken_link, 330, 560)] {
            let caught = (0..1000)
                .filter(|_| verifier.verify_sample_with(records, &mut rng).is_err())
                .count();
            assert!((at_least..=at_most).contains(&caught), "{caught}");
        }
    }

    #[test]
    fn test_tamper_detection() {
        let mut records = create_test_records(10);

        // Tamper with a record
        records[5].record_hash = "tampered".to_string();

        let verifier = ParallelVerifier::new();
        assert!(verifier.verify(&records).is_err());
    }
}
