//! In-process storage that classifies records into hot, warm and cold tiers.
//!
//! [`TieredStorage`] keeps every record in memory, in the order they were
//! stored. [`TieredStorage::run_migration`] assigns each record a tier from
//! its age and the number of times it was read ([`TierMigrationPolicy`]):
//!
//! - **Hot** and **warm** records are kept as they are; the tier is a
//!   classification that [`TieredStorage::get_by_tier`] and the statistics
//!   report.
//! - **Cold** records are gzip-compressed one by one when
//!   [`TierMigrationPolicy::compress_cold`] is set, and decompressed when
//!   they are read.
//!
//! To keep the tiers in different places (memory, disk, object storage) use
//! [`crate::scale::MultiTierStore`], which moves records between separate
//! back ends.

use crate::storage::AuditStorage;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Storage tier classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageTier {
    /// Hot tier - recent and frequently accessed data
    Hot,
    /// Warm tier - moderately old data with occasional access
    Warm,
    /// Cold tier - archived data rarely accessed
    Cold,
}

/// Configuration for tier migration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierMigrationPolicy {
    /// Age threshold for Hot → Warm migration (in days)
    pub hot_to_warm_days: i64,
    /// Age threshold for Warm → Cold migration (in days)
    pub warm_to_cold_days: i64,
    /// Whether to compress records in cold tier
    pub compress_cold: bool,
    /// Records read more often than this stay (or become) hot at any age;
    /// reads are counted over the lifetime of the storage
    pub cold_max_access_count: usize,
}

impl Default for TierMigrationPolicy {
    fn default() -> Self {
        Self {
            hot_to_warm_days: 30,   // 30 days
            warm_to_cold_days: 180, // 6 months
            compress_cold: true,
            cold_max_access_count: 10,
        }
    }
}

impl TierMigrationPolicy {
    /// Creates a new tier migration policy.
    pub fn new(hot_to_warm_days: i64, warm_to_cold_days: i64) -> Self {
        Self {
            hot_to_warm_days,
            warm_to_cold_days,
            compress_cold: true,
            cold_max_access_count: 10,
        }
    }

    /// Creates a policy optimized for cost (aggressive archiving).
    pub fn cost_optimized() -> Self {
        Self {
            hot_to_warm_days: 7,   // 1 week
            warm_to_cold_days: 30, // 1 month
            compress_cold: true,
            cold_max_access_count: 5,
        }
    }

    /// Creates a policy optimized for performance (keep data hot longer).
    pub fn performance_optimized() -> Self {
        Self {
            hot_to_warm_days: 90,   // 3 months
            warm_to_cold_days: 365, // 1 year
            compress_cold: false,
            cold_max_access_count: 50,
        }
    }

    /// Determines the appropriate tier for a record.
    pub fn determine_tier(&self, record: &TieredRecord, now: DateTime<Utc>) -> StorageTier {
        self.tier_for(record.record.timestamp, record.access_count, now)
    }

    fn tier_for(
        &self,
        timestamp: DateTime<Utc>,
        access_count: usize,
        now: DateTime<Utc>,
    ) -> StorageTier {
        let age = now.signed_duration_since(timestamp).num_days();
        if access_count > self.cold_max_access_count {
            // Frequently read records stay hot.
            StorageTier::Hot
        } else if age >= self.warm_to_cold_days {
            StorageTier::Cold
        } else if age >= self.hot_to_warm_days {
            StorageTier::Warm
        } else {
            StorageTier::Hot
        }
    }
}

/// A record with its tier metadata ([`TieredStorage::tiered_record`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TieredRecord {
    /// The audit record
    pub record: AuditRecord,
    /// Current storage tier
    pub tier: StorageTier,
    /// Number of times this record was read by id, statute or subject
    pub access_count: usize,
    /// Time of the last such read (of storing, before the first one), to the
    /// microsecond
    pub last_accessed: DateTime<Utc>,
    /// When this record was last migrated
    pub last_migration: Option<DateTime<Utc>>,
}

/// How a record is held.
enum Body {
    Plain(Box<AuditRecord>),
    Gzip {
        bytes: Vec<u8>,
        /// Decompressed for [`TieredStorage::get_by_tier`], which returns
        /// references; dropped by the next migration run.
        decoded: OnceLock<Box<AuditRecord>>,
    },
}

struct Entry {
    id: Uuid,
    timestamp: DateTime<Utc>,
    tier: StorageTier,
    body: Body,
    /// Length of the record as JSON.
    plain_len: usize,
    access_count: AtomicUsize,
    /// Microseconds since the epoch.
    last_accessed: AtomicI64,
    last_migration: Option<DateTime<Utc>>,
}

fn unreadable(id: Uuid, why: impl std::fmt::Display) -> AuditError {
    AuditError::StorageError(format!("cold record {id} cannot be decompressed: {why}"))
}

impl Entry {
    fn decompress(&self, bytes: &[u8]) -> AuditResult<AuditRecord> {
        let json = oxiarc_deflate::gzip_decompress(bytes).map_err(|e| unreadable(self.id, e))?;
        serde_json::from_slice(&json).map_err(|e| unreadable(self.id, e))
    }

    fn record(&self) -> AuditResult<AuditRecord> {
        match &self.body {
            Body::Plain(record) => Ok(record.as_ref().clone()),
            Body::Gzip { bytes, .. } => self.decompress(bytes),
        }
    }

    fn record_ref(&self) -> AuditResult<&AuditRecord> {
        match &self.body {
            Body::Plain(record) => Ok(record),
            Body::Gzip { bytes, decoded } => match decoded.get() {
                Some(record) => Ok(record),
                None => {
                    let record = Box::new(self.decompress(bytes)?);
                    Ok(decoded.get_or_init(|| record))
                }
            },
        }
    }

    fn stored_len(&self) -> usize {
        match &self.body {
            Body::Plain(_) => self.plain_len,
            Body::Gzip { bytes, .. } => bytes.len(),
        }
    }

    fn touch(&self, now: DateTime<Utc>) {
        self.access_count.fetch_add(1, Ordering::Relaxed);
        self.last_accessed
            .store(now.timestamp_micros(), Ordering::Relaxed);
    }

    /// Moves the record to `tier` and compresses or decompresses it.
    fn migrate_to(
        &mut self,
        tier: StorageTier,
        compress_cold: bool,
        now: DateTime<Utc>,
    ) -> AuditResult<()> {
        let compress = tier == StorageTier::Cold && compress_cold;
        let changed = match (&self.body, compress) {
            (Body::Plain(record), true) => {
                let json = serde_json::to_vec(record.as_ref())?;
                let bytes = oxiarc_deflate::gzip_compress(&json, 6).map_err(|e| {
                    AuditError::StorageError(format!("record {}: gzip: {e}", self.id))
                })?;
                Some(Body::Gzip {
                    bytes,
                    decoded: OnceLock::new(),
                })
            }
            (Body::Gzip { bytes, .. }, false) => {
                Some(Body::Plain(Box::new(self.decompress(bytes)?)))
            }
            _ => None,
        };
        if let Some(body) = changed {
            self.body = body;
        }
        if self.tier != tier {
            self.tier = tier;
            self.last_migration = Some(now);
        }
        Ok(())
    }
}

/// Statistics about tier usage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierStatistics {
    /// Number of records in hot tier
    pub hot_count: usize,
    /// Number of records in warm tier
    pub warm_count: usize,
    /// Number of records in cold tier
    pub cold_count: usize,
    /// Bytes of record data held: JSON length, or compressed length for
    /// compressed records (without indexes and other overhead)
    pub total_size_estimate: usize,
    /// Last migration run timestamp
    pub last_migration_run: Option<DateTime<Utc>>,
}

/// Storage with hot, warm and cold tiers (see the module documentation).
///
/// Migration runs when [`TieredStorage::run_migration`] is called; nothing
/// runs in the background.
pub struct TieredStorage {
    policy: TierMigrationPolicy,
    entries: Vec<Entry>,
    by_id: HashMap<Uuid, usize>,
    by_statute: HashMap<String, Vec<usize>>,
    by_subject: HashMap<Uuid, Vec<usize>>,
    last_hash: Option<String>,
    last_migration_run: Option<DateTime<Utc>>,
    clock: Arc<dyn Clock>,
}

impl TieredStorage {
    /// Creates a new tiered storage backend.
    pub fn new(policy: TierMigrationPolicy) -> Self {
        Self {
            policy,
            entries: Vec::new(),
            by_id: HashMap::new(),
            by_statute: HashMap::new(),
            by_subject: HashMap::new(),
            last_hash: None,
            last_migration_run: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Creates a tiered storage with default policy.
    pub fn with_default_policy() -> Self {
        Self::new(TierMigrationPolicy::default())
    }

    /// Uses `clock` for ages and access times.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    fn entry(&self, id: Uuid) -> AuditResult<&Entry> {
        self.by_id
            .get(&id)
            .and_then(|&n| self.entries.get(n))
            .ok_or(AuditError::RecordNotFound(id))
    }

    /// The records at `positions`, counted as read.
    fn read(&self, positions: Option<&Vec<usize>>) -> AuditResult<Vec<AuditRecord>> {
        let now = self.clock.now();
        positions
            .into_iter()
            .flatten()
            .filter_map(|&n| self.entries.get(n))
            .map(|entry| {
                entry.touch(now);
                entry.record()
            })
            .collect()
    }

    /// Assigns every record the tier the policy asks for, compressing and
    /// decompressing records as needed.
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when a record cannot be compressed or
    /// decompressed; the records before it have been migrated.
    pub fn run_migration(&mut self) -> AuditResult<TierMigrationResult> {
        let now = self.clock.now();
        let mut promoted = 0;
        let mut demoted = 0;
        let rank = |tier| match tier {
            StorageTier::Hot => 0,
            StorageTier::Warm => 1,
            StorageTier::Cold => 2,
        };
        for entry in &mut self.entries {
            let from = entry.tier;
            let count = entry.access_count.load(Ordering::Relaxed);
            let to = self.policy.tier_for(entry.timestamp, count, now);
            entry.migrate_to(to, self.policy.compress_cold, now)?;
            if let Body::Gzip { decoded, .. } = &mut entry.body {
                decoded.take();
            }
            match rank(to).cmp(&rank(from)) {
                std::cmp::Ordering::Less => promoted += 1,
                std::cmp::Ordering::Greater => demoted += 1,
                std::cmp::Ordering::Equal => {}
            }
        }
        self.last_migration_run = Some(now);
        Ok(TierMigrationResult {
            promoted,
            demoted,
            timestamp: now,
        })
    }

    /// Gets statistics about tier distribution.
    pub fn get_statistics(&self) -> TierStatistics {
        let count = |tier| self.entries.iter().filter(|e| e.tier == tier).count();
        TierStatistics {
            hot_count: count(StorageTier::Hot),
            warm_count: count(StorageTier::Warm),
            cold_count: count(StorageTier::Cold),
            total_size_estimate: self.entries.iter().map(Entry::stored_len).sum(),
            last_migration_run: self.last_migration_run,
        }
    }

    /// Gets all records in a specific tier, in chain order. Compressed
    /// records are decompressed and stay so until the next migration run; a
    /// record that cannot be decompressed is logged and left out.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot report an unreadable record and keeps cold records decompressed; use try_get_by_tier"
    )]
    pub fn get_by_tier(&self, tier: StorageTier) -> Vec<&AuditRecord> {
        self.entries
            .iter()
            .filter(|e| e.tier == tier)
            .filter_map(|e| {
                e.record_ref()
                    .inspect_err(|error| tracing::error!(%error, "record left out"))
                    .ok()
            })
            .collect()
    }

    /// The records in `tier`, in chain order (not counted as reads).
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when a record cannot be decompressed.
    pub fn try_get_by_tier(&self, tier: StorageTier) -> AuditResult<Vec<AuditRecord>> {
        self.entries
            .iter()
            .filter(|e| e.tier == tier)
            .map(Entry::record)
            .collect()
    }

    /// A record with its tier metadata (not counted as a read).
    ///
    /// # Errors
    ///
    /// [`AuditError::RecordNotFound`]; [`AuditError::StorageError`] when the
    /// record cannot be decompressed.
    pub fn tiered_record(&self, record_id: Uuid) -> AuditResult<TieredRecord> {
        let entry = self.entry(record_id)?;
        Ok(TieredRecord {
            record: entry.record()?,
            tier: entry.tier,
            access_count: entry.access_count.load(Ordering::Relaxed),
            last_accessed: DateTime::from_timestamp_micros(
                entry.last_accessed.load(Ordering::Relaxed),
            )
            .unwrap_or(entry.timestamp),
            last_migration: entry.last_migration,
        })
    }

    /// Manually sets the tier for a specific record. The next migration run
    /// applies the policy again.
    pub fn set_tier(&mut self, record_id: Uuid, tier: StorageTier) -> AuditResult<()> {
        let now = self.clock.now();
        let compress_cold = self.policy.compress_cold;
        self.by_id
            .get(&record_id)
            .and_then(|&n| self.entries.get_mut(n))
            .ok_or(AuditError::RecordNotFound(record_id))?
            .migrate_to(tier, compress_cold, now)
    }

    /// Gets the tier of a specific record.
    pub fn get_tier(&self, record_id: Uuid) -> Option<StorageTier> {
        self.entry(record_id).ok().map(|e| e.tier)
    }
}

/// Result of a tier migration run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierMigrationResult {
    /// Number of records promoted to a higher tier
    pub promoted: usize,
    /// Number of records demoted to a lower tier
    pub demoted: usize,
    /// Timestamp of this migration
    pub timestamp: DateTime<Utc>,
}

impl AuditStorage for TieredStorage {
    /// Stores a record in the hot tier.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when a record with this id is stored
    /// already (it is not replaced).
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        let id = record.id;
        if self.by_id.contains_key(&id) {
            return Err(AuditError::InvalidRecord(format!(
                "record {id} is stored already"
            )));
        }
        let plain_len = serde_json::to_vec(&record)?.len();
        let position = self.entries.len();
        self.by_id.insert(id, position);
        self.by_statute
            .entry(record.statute_id.clone())
            .or_default()
            .push(position);
        self.by_subject
            .entry(record.subject_id)
            .or_default()
            .push(position);
        self.last_hash = Some(record.record_hash.clone());
        self.entries.push(Entry {
            id,
            timestamp: record.timestamp,
            tier: StorageTier::Hot,
            body: Body::Plain(Box::new(record)),
            plain_len,
            access_count: AtomicUsize::new(0),
            last_accessed: AtomicI64::new(self.clock.now().timestamp_micros()),
            last_migration: None,
        });
        Ok(())
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        let entry = self.entry(id)?;
        entry.touch(self.clock.now());
        entry.record()
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.entries.iter().map(Entry::record).collect()
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        self.read(self.by_statute.get(statute_id))
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.read(self.by_subject.get(&subject_id))
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.entries
            .iter()
            .filter(|e| e.timestamp >= start && e.timestamp <= end)
            .map(Entry::record)
            .collect()
    }

    fn count(&self) -> AuditResult<usize> {
        Ok(self.entries.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        Ok(self.last_hash.clone())
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        self.last_hash = hash;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use chrono::Duration;
    use std::collections::HashMap as StdHashMap;

    fn create_test_record_with_timestamp(
        statute_id: &str,
        timestamp: DateTime<Utc>,
    ) -> AuditRecord {
        let mut record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute_id.to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: StdHashMap::new(),
            },
            None,
        );
        record.timestamp = timestamp;
        record
    }

    fn hot(record: AuditRecord) -> TieredRecord {
        TieredRecord {
            last_accessed: record.timestamp,
            record,
            tier: StorageTier::Hot,
            access_count: 0,
            last_migration: None,
        }
    }

    #[test]
    fn test_tier_migration_policy_default() {
        let policy = TierMigrationPolicy::default();
        assert_eq!(policy.hot_to_warm_days, 30);
        assert_eq!(policy.warm_to_cold_days, 180);
    }

    #[test]
    fn test_tier_migration_policy_cost_optimized() {
        let policy = TierMigrationPolicy::cost_optimized();
        assert!(policy.hot_to_warm_days < TierMigrationPolicy::default().hot_to_warm_days);
    }

    #[test]
    fn test_tier_determination() {
        let policy = TierMigrationPolicy::default();
        let now = Utc::now();

        // Recent record -> Hot
        let recent_record = create_test_record_with_timestamp("statute-1", now);
        let mut tiered = hot(recent_record);
        assert_eq!(policy.determine_tier(&tiered, now), StorageTier::Hot);

        // 60-day old record -> Warm
        let warm_record = create_test_record_with_timestamp("statute-2", now - Duration::days(60));
        tiered.record = warm_record;
        assert_eq!(policy.determine_tier(&tiered, now), StorageTier::Warm);

        // 200-day old record -> Cold
        let cold_record = create_test_record_with_timestamp("statute-3", now - Duration::days(200));
        tiered.record = cold_record;
        tiered.access_count = 0;
        assert_eq!(policy.determine_tier(&tiered, now), StorageTier::Cold);
    }

    #[test]
    fn test_frequent_access_keeps_hot() {
        let policy = TierMigrationPolicy::default();
        let now = Utc::now();

        // Old record but frequently accessed should stay hot
        let record = create_test_record_with_timestamp("statute-1", now - Duration::days(200));
        let mut tiered = hot(record);
        tiered.access_count = 100; // High access count

        assert_eq!(policy.determine_tier(&tiered, now), StorageTier::Hot);
    }

    #[test]
    fn test_tiered_storage_creation() {
        let storage = TieredStorage::with_default_policy();
        let stats = storage.get_statistics();
        assert_eq!(stats.hot_count, 0);
        assert_eq!(stats.warm_count, 0);
        assert_eq!(stats.cold_count, 0);
    }

    #[test]
    fn test_tiered_storage_store_and_get() {
        let mut storage = TieredStorage::with_default_policy();

        let record = create_test_record_with_timestamp("statute-1", Utc::now());
        let id = record.id;

        storage.store(record).unwrap();
        let retrieved = storage.get(id).unwrap();
        assert_eq!(retrieved.id, id);
    }

    #[test]
    fn test_initial_records_are_hot() {
        let mut storage = TieredStorage::with_default_policy();

        for i in 0..5 {
            let record = create_test_record_with_timestamp(&format!("statute-{}", i), Utc::now());
            storage.store(record).unwrap();
        }

        let stats = storage.get_statistics();
        assert_eq!(stats.hot_count, 5);
        assert_eq!(stats.warm_count, 0);
        assert_eq!(stats.cold_count, 0);
    }

    #[test]
    fn test_migration_moves_old_records() {
        let policy = TierMigrationPolicy::new(7, 14); // Short periods for testing
        let mut storage = TieredStorage::new(policy);

        let now = Utc::now();

        // Add hot record (recent)
        let hot_record = create_test_record_with_timestamp("statute-hot", now);
        storage.store(hot_record).unwrap();

        // Add warm record (8 days old)
        let warm_record =
            create_test_record_with_timestamp("statute-warm", now - Duration::days(8));
        storage.store(warm_record).unwrap();

        // Add cold record (20 days old)
        let cold_record =
            create_test_record_with_timestamp("statute-cold", now - Duration::days(20));
        storage.store(cold_record).unwrap();

        // Run migration
        let result = storage.run_migration().unwrap();
        assert!(result.demoted > 0);

        let stats = storage.get_statistics();
        assert_eq!(stats.hot_count, 1);
        assert_eq!(stats.warm_count, 1);
        assert_eq!(stats.cold_count, 1);
    }

    #[test]
    fn test_get_by_tier() {
        let mut storage = TieredStorage::with_default_policy();

        let record1 = create_test_record_with_timestamp("statute-1", Utc::now());
        let id1 = record1.id;
        storage.store(record1).unwrap();

        let record2 = create_test_record_with_timestamp("statute-2", Utc::now());
        let id2 = record2.id;
        storage.store(record2).unwrap();

        // Manually set one to warm
        storage.set_tier(id2, StorageTier::Warm).unwrap();

        let hot_records = storage.try_get_by_tier(StorageTier::Hot).unwrap();
        assert_eq!(hot_records.len(), 1);
        assert_eq!(hot_records[0].id, id1);

        let warm_records = storage.try_get_by_tier(StorageTier::Warm).unwrap();
        assert_eq!(warm_records.len(), 1);
        assert_eq!(warm_records[0].id, id2);
    }

    #[test]
    fn test_manual_tier_assignment() {
        let mut storage = TieredStorage::with_default_policy();

        let record = create_test_record_with_timestamp("statute-1", Utc::now());
        let id = record.id;
        storage.store(record).unwrap();

        // Initially hot
        assert_eq!(storage.get_tier(id).unwrap(), StorageTier::Hot);

        // Manually set to cold
        storage.set_tier(id, StorageTier::Cold).unwrap();
        assert_eq!(storage.get_tier(id).unwrap(), StorageTier::Cold);
    }

    #[test]
    fn test_statistics_size_estimate() {
        let mut storage = TieredStorage::with_default_policy();

        for i in 0..10 {
            let record = create_test_record_with_timestamp(&format!("statute-{}", i), Utc::now());
            storage.store(record).unwrap();
        }

        let stats = storage.get_statistics();
        assert!(stats.total_size_estimate > 0);
        assert_eq!(stats.hot_count, 10);
    }

    use crate::chain::tests::sample;
    use legalis_core::clock::FixedClock;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `n` chained records, all older than the cold threshold.
    fn old_chain(n: usize) -> Result<TieredStorage, Box<dyn std::error::Error>> {
        let later = sample(0).timestamp + Duration::days(400);
        let mut storage =
            TieredStorage::with_default_policy().with_clock(Arc::new(FixedClock::new(later)));
        for i in 0..n {
            let mut record = sample(i);
            record
                .context
                .attributes
                .insert("note".into(), "text ".repeat(200));
            storage.append_linked(record)?;
        }
        Ok(storage)
    }

    #[test]
    fn cold_records_are_compressed_and_read_back_unchanged() -> TestResult {
        let mut storage = old_chain(5)?;
        let before = storage.get_all()?;
        let plain = storage.get_statistics().total_size_estimate;
        assert_eq!(
            plain,
            before
                .iter()
                .map(|r| serde_json::to_vec(r).map(|v| v.len()))
                .sum::<Result<usize, _>>()?
        );
        assert_eq!(storage.run_migration()?.demoted, 5);
        let stats = storage.get_statistics();
        assert_eq!(stats.cold_count, 5);
        assert!(stats.total_size_estimate < plain / 2);
        assert!(
            storage
                .entries
                .iter()
                .all(|e| matches!(e.body, Body::Gzip { .. }))
        );
        let after = storage.get_all()?;
        crate::chain::verify_chain(&after)?;
        assert_eq!(
            serde_json::to_value(&after)?,
            serde_json::to_value(&before)?
        );
        assert_eq!(storage.try_get_by_tier(StorageTier::Cold)?.len(), 5);
        #[allow(deprecated)]
        let borrowed = storage.get_by_tier(StorageTier::Cold).len();
        assert_eq!(borrowed, 5);

        storage.set_tier(before[0].id, StorageTier::Hot)?;
        assert!(matches!(storage.entries[0].body, Body::Plain(_)));
        Ok(())
    }

    #[test]
    fn reads_are_counted_and_keep_a_record_hot() -> TestResult {
        let mut storage = old_chain(2)?;
        let id = storage.entries[0].id;
        for _ in 0..11 {
            storage.get(id)?;
        }
        let seen = storage.tiered_record(id)?;
        assert_eq!(seen.access_count, 11);
        assert_eq!(
            seen.last_accessed.timestamp_micros(),
            storage.clock.now().timestamp_micros()
        );
        storage.run_migration()?;
        assert_eq!(storage.get_tier(id), Some(StorageTier::Hot));
        assert_eq!(
            storage.get_tier(storage.entries[1].id),
            Some(StorageTier::Cold)
        );
        Ok(())
    }

    #[test]
    fn a_damaged_cold_record_is_an_error() -> TestResult {
        let mut storage = old_chain(1)?;
        storage.run_migration()?;
        if let Body::Gzip { bytes, .. } = &mut storage.entries[0].body {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0xff;
        }
        assert!(storage.get_all().is_err());
        assert!(storage.try_get_by_tier(StorageTier::Cold).is_err());
        assert!(
            storage
                .set_tier(storage.entries[0].id, StorageTier::Hot)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_record_is_never_replaced() -> TestResult {
        let mut storage = TieredStorage::with_default_policy();
        storage.store(sample(1))?;
        let mut forged = sample(1);
        forged.statute_id = "forged".into();
        assert!(storage.store(forged).is_err());
        assert_eq!(storage.count()?, 1);
        Ok(())
    }
}
