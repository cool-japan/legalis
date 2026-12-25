//! Batch synchronisation of a peer's audit trail into a replica.
//!
//! [`SyncManager`] produces and consumes [`SyncMessage`] values; carrying
//! them between nodes is the caller's part. One exchange:
//!
//! 1. The replica's side calls [`SyncManager::create_sync_request`].
//! 2. The origin answers with [`SyncManager::process_sync_request`]: a
//!    contiguous piece of its chain, beginning with the first record at or
//!    after the requested time.
//! 3. The replica's side calls [`SyncManager::process_sync_response`]. Every
//!    record must have an intact hash and continue the replica's chain; then
//!    the records are stored in the store given to
//!    [`SyncManager::with_replica`]. The acknowledgement it returns lists
//!    records that are stored, and nothing else.
//! 4. While [`SyncManager::needs_sync`] is true, start again at 1.
//!
//! Requests are positioned by time. A response repeats the records with
//! exactly the requested time, without counting them against the batch size,
//! so that records sharing a timestamp are not lost. When a clock ran
//! backwards at the origin, a request can still return only records the
//! replica holds already; that is reported as
//! [`DistributedError::SyncFailed`]. [`super::replication`] continues by
//! chain hash instead, does not have this limit, and brings its own
//! transport.
//!
//! `from_node` is what the sender claims. Compare it with the identity the
//! transport authenticated before passing a message on.

use super::{DistributedError, DistributedRecord, NodeId, VectorClock};
use crate::AuditRecord;
use crate::async_batch::SharedAuditStorage;
use crate::storage::AuditStorage;
use chrono::{DateTime, Duration, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Synchronization strategy for audit records
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStrategy {
    /// Push records to other nodes immediately
    Push,
    /// Pull records from other nodes on demand
    Pull,
    /// Hybrid push-pull strategy
    Hybrid,
}

/// Synchronization configuration.
///
/// [`SyncManager`] uses `sync_interval_secs` and `batch_size`. The other
/// fields are for the code that exchanges the messages: the manager neither
/// sends nor encodes them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    pub strategy: SyncStrategy,
    pub sync_interval_secs: u64,
    pub batch_size: usize,
    pub max_retries: usize,
    pub enable_compression: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            strategy: SyncStrategy::Hybrid,
            sync_interval_secs: 60,
            batch_size: 100,
            max_retries: 3,
            enable_compression: false,
        }
    }
}

/// Synchronization message between nodes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SyncMessage {
    /// Request synchronization from a specific timestamp
    SyncRequest {
        from_node: NodeId,
        since: DateTime<Utc>,
        vector_clock: VectorClock,
    },
    /// Response with records to synchronize
    SyncResponse {
        from_node: NodeId,
        records: Vec<DistributedRecord>,
        vector_clock: VectorClock,
        has_more: bool,
    },
    /// Acknowledge receipt of records
    SyncAck {
        from_node: NodeId,
        record_ids: Vec<uuid::Uuid>,
        vector_clock: VectorClock,
    },
    /// Heartbeat to indicate node is alive
    Heartbeat {
        from_node: NodeId,
        vector_clock: VectorClock,
        record_count: usize,
        last_hash: Option<String>,
    },
}

/// Synchronization state for tracking progress
#[derive(Debug, Clone)]
pub struct SyncState {
    pub last_sync: DateTime<Utc>,
    pub synced_records: HashSet<uuid::Uuid>,
    pub pending_records: Vec<DistributedRecord>,
    pub failed_attempts: usize,
}

impl SyncState {
    pub fn new() -> Self {
        Self {
            last_sync: Utc::now(),
            synced_records: HashSet::new(),
            pending_records: Vec::new(),
            failed_attempts: 0,
        }
    }

    pub fn mark_synced(&mut self, record_id: uuid::Uuid) {
        self.synced_records.insert(record_id);
    }

    pub fn is_synced(&self, record_id: &uuid::Uuid) -> bool {
        self.synced_records.contains(record_id)
    }

    pub fn add_pending(&mut self, record: DistributedRecord) {
        if !self.is_synced(&record.record.id) {
            self.pending_records.push(record);
        }
    }

    pub fn clear_pending(&mut self) {
        self.pending_records.clear();
    }
}

impl Default for SyncState {
    fn default() -> Self {
        Self::new()
    }
}

fn storage_error(e: impl std::fmt::Display) -> DistributedError {
    DistributedError::StorageError(e.to_string())
}

/// Checks that `record` (from `from`) is intact and continues `head`.
pub(super) fn check_next(
    record: &AuditRecord,
    head: Option<&str>,
    from: &NodeId,
) -> Result<(), String> {
    crate::chain::verify_record(record)
        .map_err(|e| format!("record {} from {}: {e}", record.id, from.0))?;
    if record.previous_hash.as_deref() != head {
        return Err(format!(
            "record {} from {} does not continue the replica's chain",
            record.id, from.0
        ));
    }
    Ok(())
}

/// Appends a checked record to a replica, which must store it unchanged.
pub(super) fn append_checked(
    store: &mut dyn AuditStorage,
    record: AuditRecord,
    from: &NodeId,
) -> Result<(), String> {
    let expected = record.record_hash.clone();
    match store.append_linked(record) {
        Ok(stored) if stored.record_hash == expected => Ok(()),
        Ok(_) => Err(format!(
            "the replica store re-linked a record from {}",
            from.0
        )),
        Err(e) => Err(format!("replica store: {e}")),
    }
}

/// Synchronization manager for coordinating record replication (see the
/// module documentation)
pub struct SyncManager {
    node_id: NodeId,
    config: SyncConfig,
    storage: Arc<dyn AuditStorage>,
    sync_states: HashMap<NodeId, SyncState>,
    replicas: HashMap<NodeId, SharedAuditStorage>,
    /// Origins whose replica is known to be behind: more records were
    /// announced than sent, or the last response was refused.
    incomplete: HashSet<NodeId>,
    clock: Arc<dyn Clock>,
}

impl SyncManager {
    /// A manager for the trail of `node_id` in `storage`, which it serves to
    /// others. To receive records, add [`SyncManager::with_replica`].
    pub fn new(node_id: NodeId, config: SyncConfig, storage: Arc<dyn AuditStorage>) -> Self {
        Self {
            node_id,
            config,
            storage,
            sync_states: HashMap::new(),
            replicas: HashMap::new(),
            incomplete: HashSet::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Stores what `origin` sends in `store`, which must hold nothing but
    /// records of that origin (it is a copy of the origin's chain).
    #[must_use]
    pub fn with_replica(mut self, origin: NodeId, store: SharedAuditStorage) -> Self {
        self.replicas.insert(origin, store);
        self
    }

    /// Uses `clock` for the times of the sync states.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The time of the last record in the replica of `origin`, or the year 1
    /// for an empty (or unreadable) one.
    fn replica_time(&self, replica: &SharedAuditStorage, origin: &NodeId) -> DateTime<Utc> {
        let last = replica
            .lock()
            .map_err(|_| "poisoned lock".to_string())
            .and_then(|store| store.get_all().map_err(|e| e.to_string()));
        match last {
            Ok(records) => records.last().map(|r| r.timestamp),
            Err(error) => {
                tracing::error!(origin = %origin.0, %error, "replica cannot be read; asking for everything");
                None
            }
        }
        .or_else(|| DateTime::from_timestamp(-62_135_596_800, 0))
        .unwrap_or(DateTime::UNIX_EPOCH)
    }

    /// Create a sync request for a specific node: from the replica's last
    /// record on, or, without a replica, from the last synchronisation
    pub fn create_sync_request(
        &self,
        target_node: &NodeId,
        vector_clock: VectorClock,
    ) -> SyncMessage {
        let since = match self.replicas.get(target_node) {
            Some(replica) => self.replica_time(replica, target_node),
            None => self
                .sync_states
                .get(target_node)
                .map(|s| s.last_sync)
                .unwrap_or_else(|| self.clock.now() - Duration::days(1)),
        };

        SyncMessage::SyncRequest {
            from_node: self.node_id.clone(),
            since,
            vector_clock,
        }
    }

    /// Process an incoming sync request
    pub fn process_sync_request(
        &mut self,
        request: SyncMessage,
    ) -> Result<SyncMessage, DistributedError> {
        match request {
            SyncMessage::SyncRequest {
                from_node: _,
                since,
                vector_clock,
            } => {
                // Get records since the requested timestamp
                let (records, has_more) = self.get_records_since(since)?;

                let response = SyncMessage::SyncResponse {
                    from_node: self.node_id.clone(),
                    records,
                    vector_clock,
                    has_more,
                };

                Ok(response)
            }
            _ => Err(DistributedError::InvalidState(
                "Expected SyncRequest".to_string(),
            )),
        }
    }

    /// Process an incoming sync response: verifies the records, stores them
    /// in the sender's replica and returns the acknowledgement.
    ///
    /// The whole response is verified before the first record is stored.
    /// Records at its beginning that the replica holds already are skipped
    /// (and acknowledged, as they are stored).
    ///
    /// # Errors
    ///
    /// A not-configured error when there is no replica for the sender
    /// ([`SyncManager::with_replica`]); [`DistributedError::SyncFailed`] when
    /// a record is altered, does not continue the replica's chain or belongs
    /// to another node, and when the response brings no progress although the
    /// sender has more records; [`DistributedError::StorageError`] when the
    /// replica fails (records stored before stay stored). Nothing is
    /// acknowledged then and `failed_attempts` grows.
    pub fn process_sync_response(
        &mut self,
        response: SyncMessage,
    ) -> Result<SyncMessage, DistributedError> {
        let SyncMessage::SyncResponse {
            from_node,
            records,
            vector_clock,
            has_more,
        } = response
        else {
            return Err(DistributedError::InvalidState(
                "Expected SyncResponse".to_string(),
            ));
        };
        let result = self.apply(&from_node, records, has_more);
        let now = self.clock.now();
        let state = self.state(&from_node);
        match result {
            Ok(record_ids) => {
                for id in &record_ids {
                    state.mark_synced(*id);
                }
                state.last_sync = now;
                state.failed_attempts = 0;
                if has_more {
                    self.incomplete.insert(from_node);
                } else {
                    self.incomplete.remove(&from_node);
                }
                Ok(SyncMessage::SyncAck {
                    from_node: self.node_id.clone(),
                    record_ids,
                    vector_clock,
                })
            }
            Err(e) => {
                state.failed_attempts += 1;
                self.incomplete.insert(from_node);
                Err(e)
            }
        }
    }

    /// The state of `node`, begun now by the manager's clock.
    fn state(&mut self, node: &NodeId) -> &mut SyncState {
        let now = self.clock.now();
        self.sync_states
            .entry(node.clone())
            .or_insert_with(|| SyncState {
                last_sync: now,
                ..SyncState::new()
            })
    }

    fn apply(
        &self,
        from: &NodeId,
        records: Vec<DistributedRecord>,
        has_more: bool,
    ) -> Result<Vec<uuid::Uuid>, DistributedError> {
        let failed = DistributedError::SyncFailed;
        let replica = self.replicas.get(from).ok_or_else(|| {
            DistributedError::not_configured(format!(
                "replica store for {} (SyncManager::with_replica)",
                from.0
            ))
        })?;
        let mut store = replica
            .lock()
            .map_err(|_| storage_error("the replica's lock is poisoned"))?;
        let mut head = store.get_last_hash().map_err(storage_error)?;
        let held: HashMap<uuid::Uuid, String> = if head.is_none() {
            HashMap::new()
        } else {
            store
                .get_all()
                .map_err(storage_error)?
                .into_iter()
                .map(|r| (r.id, r.record_hash))
                .collect()
        };
        let ids: Vec<uuid::Uuid> = records.iter().map(|r| r.record.id).collect();
        let mut new: Vec<AuditRecord> = Vec::new();
        let mut seen: HashSet<uuid::Uuid> = HashSet::new();
        for DistributedRecord {
            record,
            origin_node,
            ..
        } in records
        {
            if origin_node != *from {
                return Err(failed(format!(
                    "{} sent record {} of {}",
                    from.0, record.id, origin_node.0
                )));
            }
            if let Some(hash) = held.get(&record.id) {
                let intact = *hash == record.record_hash
                    && crate::chain::verify_record(&record).is_ok()
                    && new.is_empty();
                if !intact {
                    return Err(failed(format!(
                        "record {} from {} is not the one the replica holds",
                        record.id, from.0
                    )));
                }
                continue;
            }
            check_next(&record, head.as_deref(), from).map_err(failed)?;
            if !seen.insert(record.id) {
                return Err(failed(format!(
                    "{} sent record {} twice",
                    from.0, record.id
                )));
            }
            head = Some(record.record_hash.clone());
            new.push(record);
        }
        if new.is_empty() && has_more {
            return Err(failed(format!(
                "{} has more records but a request by time does not reach them; \
                 use distributed::replication",
                from.0
            )));
        }
        for record in new {
            append_checked(store.as_mut(), record, from).map_err(storage_error)?;
        }
        Ok(ids)
    }

    /// Process an acknowledgment message. The records are marked as synced
    /// because the peer says so; the acknowledgement is no proof
    pub fn process_sync_ack(&mut self, ack: SyncMessage) -> Result<(), DistributedError> {
        match ack {
            SyncMessage::SyncAck {
                from_node,
                record_ids,
                vector_clock: _,
            } => {
                let now = self.clock.now();
                let state = self.state(&from_node);

                for record_id in record_ids {
                    state.mark_synced(record_id);
                }

                state.last_sync = now;
                state.failed_attempts = 0;
                Ok(())
            }
            _ => Err(DistributedError::InvalidState(
                "Expected SyncAck".to_string(),
            )),
        }
    }

    /// Create a heartbeat message
    pub fn create_heartbeat(
        &self,
        vector_clock: VectorClock,
    ) -> Result<SyncMessage, DistributedError> {
        let record_count = self
            .storage
            .count()
            .map_err(|e| DistributedError::StorageError(e.to_string()))?;

        let last_hash = self
            .storage
            .get_last_hash()
            .map_err(|e| DistributedError::StorageError(e.to_string()))?;

        Ok(SyncMessage::Heartbeat {
            from_node: self.node_id.clone(),
            vector_clock,
            record_count,
            last_hash,
        })
    }

    /// Process a heartbeat message. Returns a sync request when the
    /// sender's chain is ahead of its replica here (without a replica: when
    /// it has more records than the local trail)
    pub fn process_heartbeat(
        &mut self,
        heartbeat: SyncMessage,
    ) -> Result<Option<SyncMessage>, DistributedError> {
        match heartbeat {
            SyncMessage::Heartbeat {
                from_node,
                vector_clock,
                record_count,
                last_hash,
            } => {
                self.state(&from_node);
                let behind = match self.replicas.get(&from_node) {
                    Some(replica) => {
                        let store = replica
                            .lock()
                            .map_err(|_| storage_error("the replica's lock is poisoned"))?;
                        let count = store.count().map_err(storage_error)?;
                        if count > record_count {
                            tracing::warn!(
                                origin = %from_node.0,
                                "a heartbeat names fewer records than the replica holds"
                            );
                        }
                        count <= record_count
                            && store.get_last_hash().map_err(storage_error)? != last_hash
                    }
                    None => record_count > self.storage.count().map_err(storage_error)?,
                };
                if behind {
                    self.incomplete.insert(from_node.clone());
                    Ok(Some(self.create_sync_request(&from_node, vector_clock)))
                } else {
                    Ok(None)
                }
            }
            _ => Err(DistributedError::InvalidState(
                "Expected Heartbeat".to_string(),
            )),
        }
    }

    /// Get sync state for a specific node
    pub fn get_sync_state(&self, node_id: &NodeId) -> Option<&SyncState> {
        self.sync_states.get(node_id)
    }

    /// Get all sync states
    pub fn get_all_sync_states(&self) -> &HashMap<NodeId, SyncState> {
        &self.sync_states
    }

    /// Check if synchronization is needed with a node: it was never synced,
    /// the interval has passed, or its replica is known to be behind (more
    /// records were announced than sent, or the last response was refused)
    pub fn needs_sync(&self, node_id: &NodeId) -> bool {
        if let Some(state) = self.sync_states.get(node_id) {
            let elapsed = self.clock.now().signed_duration_since(state.last_sync);
            elapsed.num_seconds() > self.config.sync_interval_secs as i64
                || !state.pending_records.is_empty()
                || self.incomplete.contains(node_id)
        } else {
            true
        }
    }

    /// A contiguous piece of the chain, from the first record at or after
    /// `since`, and whether the chain goes on behind it
    fn get_records_since(
        &self,
        since: DateTime<Utc>,
    ) -> Result<(Vec<DistributedRecord>, bool), DistributedError> {
        let all_records = self.storage.get_all().map_err(storage_error)?;
        let mut clock = VectorClock::new();
        clock.increment(&self.node_id);
        let from_since: Vec<AuditRecord> = all_records
            .into_iter()
            .skip_while(|r| r.timestamp < since)
            .collect();
        // The requester may hold the records with this very time already.
        let repeated = from_since
            .iter()
            .take_while(|r| r.timestamp == since)
            .count();
        let take = repeated.saturating_add(self.config.batch_size.max(1));
        let has_more = from_since.len() > take;
        let records = from_since
            .into_iter()
            .take(take)
            .map(|r| DistributedRecord::new(r, self.node_id.clone(), clock.clone()))
            .collect();
        Ok((records, has_more))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::tests::sample;
    use crate::{Actor, EventType, storage::memory::MemoryStorage};
    use std::sync::Mutex;

    #[test]
    fn test_sync_config_default() {
        let config = SyncConfig::default();
        assert_eq!(config.strategy, SyncStrategy::Hybrid);
        assert_eq!(config.sync_interval_secs, 60);
        assert_eq!(config.batch_size, 100);
        assert_eq!(config.max_retries, 3);
        assert!(!config.enable_compression);
    }

    #[test]
    fn test_sync_state() {
        let mut state = SyncState::new();
        let record_id = uuid::Uuid::new_v4();

        assert!(!state.is_synced(&record_id));

        state.mark_synced(record_id);
        assert!(state.is_synced(&record_id));
    }

    #[test]
    fn test_sync_manager_creation() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let manager = SyncManager::new(node_id, config, storage);

        assert_eq!(manager.sync_states.len(), 0);
    }

    #[test]
    fn test_create_sync_request() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let manager = SyncManager::new(node_id.clone(), config, storage);

        let target = NodeId::new("node-2");
        let clock = VectorClock::new();
        let request = manager.create_sync_request(&target, clock.clone());

        match request {
            SyncMessage::SyncRequest {
                from_node,
                since: _,
                vector_clock,
            } => {
                assert_eq!(from_node, node_id);
                assert_eq!(vector_clock, clock);
            }
            _ => panic!("Expected SyncRequest"),
        }
    }

    #[test]
    fn test_process_sync_request() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let mut manager = SyncManager::new(node_id, config, storage);

        let request = SyncMessage::SyncRequest {
            from_node: NodeId::new("node-2"),
            since: Utc::now() - Duration::hours(1),
            vector_clock: VectorClock::new(),
        };

        let response = manager.process_sync_request(request).unwrap();

        match response {
            SyncMessage::SyncResponse {
                from_node: _,
                records,
                vector_clock: _,
                has_more,
            } => {
                assert_eq!(records.len(), 0);
                assert!(!has_more);
            }
            _ => panic!("Expected SyncResponse"),
        }
    }

    #[test]
    fn test_create_heartbeat() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let manager = SyncManager::new(node_id.clone(), config, storage);

        let clock = VectorClock::new();
        let heartbeat = manager.create_heartbeat(clock).unwrap();

        match heartbeat {
            SyncMessage::Heartbeat {
                from_node,
                vector_clock: _,
                record_count,
                last_hash: _,
            } => {
                assert_eq!(from_node, node_id);
                assert_eq!(record_count, 0);
            }
            _ => panic!("Expected Heartbeat"),
        }
    }

    #[test]
    fn test_process_heartbeat() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let mut manager = SyncManager::new(node_id, config, storage);

        let heartbeat = SyncMessage::Heartbeat {
            from_node: NodeId::new("node-2"),
            vector_clock: VectorClock::new(),
            record_count: 0,
            last_hash: None,
        };

        let result = manager.process_heartbeat(heartbeat).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_needs_sync() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let manager = SyncManager::new(node_id, config, storage);

        let target = NodeId::new("node-2");
        assert!(manager.needs_sync(&target));
    }

    #[test]
    fn test_process_sync_ack() {
        let node_id = NodeId::new("node-1");
        let config = SyncConfig::default();
        let storage = Arc::new(MemoryStorage::new());
        let mut manager = SyncManager::new(node_id, config, storage);

        let record_ids = vec![uuid::Uuid::new_v4()];
        let ack = SyncMessage::SyncAck {
            from_node: NodeId::new("node-2"),
            record_ids: record_ids.clone(),
            vector_clock: VectorClock::new(),
        };

        manager.process_sync_ack(ack).unwrap();

        let state = manager.get_sync_state(&NodeId::new("node-2")).unwrap();
        assert!(state.is_synced(&record_ids[0]));
        assert_eq!(state.failed_attempts, 0);
    }

    #[test]
    fn test_sync_state_pending_records() {
        let mut state = SyncState::new();

        let record = AuditRecord {
            id: uuid::Uuid::new_v4(),
            timestamp: Utc::now(),
            event_type: EventType::AutomaticDecision,
            statute_id: "TEST-1".to_string(),
            subject_id: uuid::Uuid::new_v4(),
            actor: Actor::System {
                component: "test".to_string(),
            },
            context: crate::DecisionContext::default(),
            result: crate::DecisionResult::Deterministic {
                effect_applied: "allowed".to_string(),
                parameters: std::collections::HashMap::new(),
            },
            previous_hash: None,
            record_hash: "hash123".to_string(),
        };

        let dist_record =
            DistributedRecord::new(record.clone(), NodeId::new("node-1"), VectorClock::new());

        state.add_pending(dist_record.clone());
        assert_eq!(state.pending_records.len(), 1);

        state.mark_synced(record.id);
        state.add_pending(dist_record);
        assert_eq!(state.pending_records.len(), 1); // Shouldn't add duplicate
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn origin(n: usize, batch_size: usize) -> Result<SyncManager, crate::AuditError> {
        let mut trail = MemoryStorage::new();
        for i in 0..n {
            trail.append_linked(sample(i))?;
        }
        let config = SyncConfig {
            batch_size,
            ..SyncConfig::default()
        };
        Ok(SyncManager::new(
            NodeId::new("origin"),
            config,
            Arc::new(trail),
        ))
    }

    fn replica() -> (SyncManager, SharedAuditStorage) {
        let store: SharedAuditStorage = Arc::new(Mutex::new(Box::new(MemoryStorage::new())));
        let manager = SyncManager::new(
            NodeId::new("copy"),
            SyncConfig::default(),
            Arc::new(MemoryStorage::new()),
        )
        .with_replica(NodeId::new("origin"), Arc::clone(&store));
        (manager, store)
    }

    fn stored(store: &SharedAuditStorage) -> Result<Vec<AuditRecord>, String> {
        store
            .lock()
            .map_err(|e| e.to_string())?
            .get_all()
            .map_err(|e| e.to_string())
    }

    #[test]
    fn a_trail_is_copied_in_batches() -> TestResult {
        let mut origin = origin(10, 4)?;
        let id = NodeId::new("origin");
        let (mut copy, store) = replica();
        let mut rounds = 0;
        while copy.needs_sync(&id) {
            rounds += 1;
            assert!(rounds < 10);
            let request = copy.create_sync_request(&id, VectorClock::new());
            // The messages survive their JSON form.
            let request: SyncMessage = serde_json::from_str(&serde_json::to_string(&request)?)?;
            let response = origin.process_sync_request(request)?;
            let before = stored(&store)?.len();
            let SyncMessage::SyncAck { record_ids, .. } = copy.process_sync_response(response)?
            else {
                return Err("no ack".into());
            };
            let now = stored(&store)?;
            assert!(now.len() > before);
            assert!(record_ids.iter().all(|id| now.iter().any(|r| r.id == *id)));
        }
        // The samples share one time: four records, then all of that time.
        assert_eq!(rounds, 2);
        let copied = stored(&store)?;
        assert_eq!(copied.len(), 10);
        crate::chain::verify_chain(&copied)?;
        let state = copy.get_sync_state(&id).ok_or("state")?;
        assert_eq!(state.synced_records.len(), 10);

        // The heartbeat of an unchanged origin asks for nothing.
        let heartbeat = origin.create_heartbeat(VectorClock::new())?;
        assert!(copy.process_heartbeat(heartbeat)?.is_none());
        Ok(())
    }

    #[test]
    fn altered_missing_and_foreign_records_are_refused_as_a_whole() -> TestResult {
        let response = origin(4, 100)?.process_sync_request(SyncMessage::SyncRequest {
            from_node: NodeId::new("copy"),
            since: DateTime::UNIX_EPOCH,
            vector_clock: VectorClock::new(),
        })?;
        let refused = |change: &dyn Fn(&mut Vec<DistributedRecord>)| {
            let (mut copy, store) = replica();
            let mut response = response.clone();
            if let SyncMessage::SyncResponse { records, .. } = &mut response {
                change(records);
            }
            assert!(copy.process_sync_response(response).is_err());
            assert_eq!(stored(&store).map(|r| r.len()), Ok(0));
            let state = copy.get_sync_state(&NodeId::new("origin"));
            assert_eq!(state.map(|s| s.failed_attempts), Some(1));
            assert!(state.is_some_and(|s| s.synced_records.is_empty()));
        };
        refused(&|r| r[2].record.statute_id = "forged".into());
        refused(&|r| {
            r.remove(1);
        });
        refused(&|r| r.swap(1, 2));
        refused(&|r| r[3].origin_node = NodeId::new("other"));
        refused(&|r| {
            let again = r[0].clone();
            r.push(again);
        });
        Ok(())
    }

    #[test]
    fn without_a_replica_nothing_is_acknowledged() -> TestResult {
        let mut copy = SyncManager::new(
            NodeId::new("copy"),
            SyncConfig::default(),
            Arc::new(MemoryStorage::new()),
        );
        let request = copy.create_sync_request(&NodeId::new("origin"), VectorClock::new());
        let response = origin(1, 1)?.process_sync_request(request)?;
        let err = copy.process_sync_response(response).err().ok_or("ack")?;
        assert!(err.to_string().contains("not configured"), "{err}");
        Ok(())
    }

    /// Copies a trail with these times (seconds) in batches of `batch_size`
    /// and returns the number of records copied.
    fn copy_all(seconds: &[i64], batch_size: usize) -> Result<usize, Box<dyn std::error::Error>> {
        let mut trail = MemoryStorage::new();
        for (i, seconds) in seconds.iter().enumerate() {
            let mut record = sample(i);
            record.timestamp = sample(0).timestamp + Duration::seconds(*seconds);
            trail.append_linked(record)?;
        }
        let config = SyncConfig {
            batch_size,
            ..SyncConfig::default()
        };
        let id = NodeId::new("origin");
        let mut origin = SyncManager::new(id.clone(), config, Arc::new(trail));
        let (mut copy, store) = replica();
        while copy.needs_sync(&id) {
            let request = copy.create_sync_request(&id, VectorClock::new());
            copy.process_sync_response(origin.process_sync_request(request)?)?;
        }
        Ok(stored(&store)?.len())
    }

    #[test]
    fn small_batches_and_equal_times_make_progress() -> TestResult {
        assert_eq!(copy_all(&[0, 1, 2, 3], 1)?, 4);
        assert_eq!(copy_all(&[0, 0, 0, 0], 1)?, 4);
        assert_eq!(copy_all(&[0, 1, 1, 1, 1, 2, 2], 2)?, 7);
        Ok(())
    }

    #[test]
    fn a_clock_that_ran_backwards_is_an_error_when_nothing_advances() -> TestResult {
        let err = copy_all(&[100, 0, 0], 1).err().ok_or("no error")?;
        assert!(err.to_string().contains("does not reach"), "{err}");
        Ok(())
    }

    #[test]
    fn a_failed_or_lagging_peer_still_needs_a_sync() -> TestResult {
        let id = NodeId::new("origin");
        let clock = Arc::new(legalis_core::clock::FixedClock::new(sample(0).timestamp));
        let mut origin = origin(2, 10)?;

        let (copy, _) = replica();
        let mut copy = copy.with_clock(clock.clone());
        let heartbeat = origin.create_heartbeat(VectorClock::new())?;
        assert!(copy.process_heartbeat(heartbeat)?.is_some());
        assert!(copy.needs_sync(&id), "behind");

        let (copy, _) = replica();
        let mut copy = copy.with_clock(clock);
        let request = copy.create_sync_request(&id, VectorClock::new());
        let good = origin.process_sync_request(request)?;
        let mut bad = good.clone();
        if let SyncMessage::SyncResponse { records, .. } = &mut bad {
            records[0].record.statute_id = "forged".into();
        }
        assert!(copy.process_sync_response(bad).is_err());
        assert!(copy.needs_sync(&id), "refused");
        let state = copy.get_sync_state(&id).ok_or("state")?;
        assert_eq!(state.last_sync, sample(0).timestamp);
        copy.process_sync_response(good)?;
        assert!(!copy.needs_sync(&id));
        Ok(())
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// Whatever a peer changes in a response: no panic, what is
        /// acknowledged is stored, and what is stored is a valid chain of the
        /// origin's records.
        #[test]
        fn a_mutated_response_never_stores_an_unverified_record(
            at in 0usize..20_000,
            with in 0u8..=255,
        ) {
            let response = origin(3, 10)
                .unwrap()
                .process_sync_request(SyncMessage::SyncRequest {
                    from_node: NodeId::new("copy"),
                    since: DateTime::UNIX_EPOCH,
                    vector_clock: VectorClock::new(),
                })
                .unwrap();
            let genuine = origin(3, 10).unwrap().storage.get_all().unwrap();
            let mut bytes = serde_json::to_vec(&response).unwrap();
            let at = at % bytes.len();
            bytes[at] = with;
            if let Ok(mutated) = serde_json::from_slice::<SyncMessage>(&bytes) {
                let (mut copy, store) = replica();
                let ack = copy.process_sync_response(mutated);
                let held = stored(&store).unwrap();
                proptest::prop_assert!(crate::chain::verify_chain(&held).is_ok());
                proptest::prop_assert_eq!(
                    serde_json::to_value(&held).unwrap(),
                    serde_json::to_value(&genuine[..held.len()]).unwrap()
                );
                if let Ok(SyncMessage::SyncAck { record_ids, .. }) = ack {
                    proptest::prop_assert_eq!(record_ids.len(), held.len());
                }
            }
        }
    }
}
