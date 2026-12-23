//! Real-Time Statute Synchronization
//!
//! In-process replication of statutes between nodes with deterministic
//! conflict handling. Nothing here touches the network: a
//! [`SyncCoordinator`] moves updates between the [`RealtimeSync`] nodes it
//! owns; carrying them between processes is the job of the
//! [`transport`](crate::transport) module (not wired in here).
//!
//! # Model
//!
//! * Every node keeps an append-only **log** of the updates it published or
//!   accepted from others. The coordinator keeps one **cursor** per
//!   `(source, target)` pair, so each target receives each logged update
//!   exactly once and a slow target does not hold up the others. Accepted
//!   foreign updates are logged too, so updates travel across chains of
//!   nodes (A to B to C). [`RealtimeSync::poll_update`] reads a separate
//!   outbox of the local publishes, for callers that move updates
//!   themselves.
//! * Every statute carries a **stamp** (timestamp, source node, version) of
//!   the update that produced its present state, deleted statutes included
//!   (a tombstone), so that a late upsert cannot resurrect a deletion.
//! * An incoming update that is newer than the local state from the same
//!   source, or that dominates it (not older, not a lower version), simply
//!   replaces it. Two updates from **different** nodes of which neither
//!   dominates the other are **concurrent**: they conflict and the
//!   [`ConflictResolution`] strategy decides.
//!   [`LastWriteWins`](ConflictResolution::LastWriteWins) picks the larger
//!   `(timestamp, source node, version)`;
//!   [`HigherVersionWins`](ConflictResolution::HigherVersionWins) the larger
//!   `(version, timestamp, source node)`; both are total orders, so every
//!   node ends in the same state whatever the arrival order.
//!   [`Manual`](ConflictResolution::Manual) keeps the local state and queues
//!   the incoming update ([`RealtimeSync::pending_conflicts`]) until
//!   [`RealtimeSync::resolve_conflict`] decides.
//! * Timestamps come from an injectable [`Clock`](crate::clock::Clock)
//!   (whole seconds); the default is the system clock.

use crate::Statute;
use crate::clock::{Clock, SystemClock};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;

/// The identity of the update that produced a statute's present state.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    timestamp: u64,
    source: String,
    version: u32,
    deleted: bool,
}

impl Stamp {
    fn of(update: &StatuteUpdate) -> Self {
        Self {
            timestamp: update.timestamp,
            source: update.source_node.clone(),
            version: update.statute.version,
            deleted: update.update_type == UpdateType::Delete,
        }
    }

    /// `self` is at least as new as `other` in both timestamp and version.
    fn dominates(&self, other: &Stamp) -> bool {
        self.timestamp >= other.timestamp && self.version >= other.version
    }

    /// The total order of last-write-wins.
    fn last_write_key(&self) -> (u64, &str, u32, bool) {
        (
            self.timestamp,
            self.source.as_str(),
            self.version,
            self.deleted,
        )
    }

    /// The total order of higher-version-wins.
    fn version_key(&self) -> (u32, u64, &str, bool) {
        (
            self.version,
            self.timestamp,
            self.source.as_str(),
            self.deleted,
        )
    }
}

/// What [`RealtimeSync::merge_update`] did with an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The update replaced the local state (no conflict).
    Applied,
    /// The same update had already been applied.
    Replayed,
    /// The local state is newer (same source, or the local stamp dominates):
    /// the update was ignored.
    Stale,
    /// A concurrent conflict was resolved in favour of the incoming update.
    IncomingWon,
    /// A concurrent conflict was resolved in favour of the local state.
    LocalWon,
    /// A concurrent conflict under [`ConflictResolution::Manual`]: the local
    /// state is kept and the update waits in
    /// [`RealtimeSync::pending_conflicts`].
    QueuedForManual,
}

/// The decision of [`RealtimeSync::resolve_conflict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    /// Keep the local state; discard the queued update.
    KeepLocal,
    /// Replace the local state by the queued update.
    TakeIncoming,
}

/// A concurrent update waiting for a manual decision.
#[derive(Debug, Clone)]
pub struct PendingConflict {
    /// The statute in conflict.
    pub statute_id: String,
    /// Source node of the local state.
    pub local_source: String,
    /// Timestamp of the local state.
    pub local_timestamp: u64,
    /// Version of the local state.
    pub local_version: u32,
    /// The update that conflicts with it.
    pub incoming: StatuteUpdate,
}

/// Real-time statute synchronization manager
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::realtime_sync::RealtimeSync;
///
/// let mut sync = RealtimeSync::new("node-1");
///
/// let statute = Statute::new("statute-001", "Test Statute", Effect::new(EffectType::Grant, "Test"));
/// sync.publish_update(statute);
///
/// assert_eq!(sync.pending_updates(), 1);
/// ```
pub struct RealtimeSync {
    /// Node identifier
    node_id: String,
    /// Local statute cache
    local_cache: HashMap<String, Statute>,
    /// Outbox of local publishes, read by `poll_update`
    update_queue: VecDeque<StatuteUpdate>,
    /// Subscribers
    subscribers: Vec<String>,
    /// Sync statistics
    stats: SyncStats,
    /// Source of timestamps
    clock: Arc<dyn Clock>,
    /// How concurrent updates are resolved
    strategy: ConflictResolution,
    /// The stamp of the update behind each statute (deleted ones included)
    stamps: HashMap<String, Stamp>,
    /// Append-only log of published and accepted updates
    log: Vec<StatuteUpdate>,
    /// Absolute offset of `log[0]` (the log is trimmed by `compact_log`)
    log_base: usize,
    /// Concurrent updates waiting for a manual decision
    conflicts: Vec<PendingConflict>,
}

impl RealtimeSync {
    /// Create a new real-time sync manager (system clock, last write wins)
    pub fn new(node_id: impl Into<String>) -> Self {
        Self::with_clock(node_id, Arc::new(SystemClock))
    }

    /// A manager whose timestamps come from `clock`.
    pub fn with_clock(node_id: impl Into<String>, clock: Arc<dyn Clock>) -> Self {
        Self {
            node_id: node_id.into(),
            local_cache: HashMap::new(),
            update_queue: VecDeque::new(),
            subscribers: Vec::new(),
            stats: SyncStats::new(),
            clock,
            strategy: ConflictResolution::LastWriteWins,
            stamps: HashMap::new(),
            log: Vec::new(),
            log_base: 0,
            conflicts: Vec::new(),
        }
    }

    /// Sets how concurrent updates are resolved on this node.
    pub fn set_resolution_strategy(&mut self, strategy: ConflictResolution) {
        self.strategy = strategy;
    }

    /// The strategy of this node.
    pub fn resolution_strategy(&self) -> ConflictResolution {
        self.strategy
    }

    fn now(&self) -> u64 {
        u64::try_from(self.clock.unix_seconds()).unwrap_or(0)
    }

    /// Publish a statute update: it is applied to this node's own cache,
    /// logged and put in the outbox.
    pub fn publish_update(&mut self, statute: Statute) {
        let update = StatuteUpdate {
            statute_id: statute.id.clone(),
            statute,
            timestamp: self.now(),
            source_node: self.node_id.clone(),
            update_type: UpdateType::Upsert,
        };
        self.publish(update);
    }

    /// Publish a statute deletion. The deletion carries a version one above
    /// the cached statute's (or 1), so that it outranks that statute under
    /// [`ConflictResolution::HigherVersionWins`].
    pub fn publish_deletion(&mut self, statute_id: String) {
        let version = self
            .local_cache
            .get(&statute_id)
            .map(|s| s.version.saturating_add(1))
            .or_else(|| {
                self.stamps
                    .get(&statute_id)
                    .map(|s| s.version.saturating_add(1))
            })
            .unwrap_or(1);
        let mut tombstone = Statute::new(
            &statute_id,
            "Deleted",
            crate::Effect::new(crate::EffectType::Custom, "Deleted"),
        );
        tombstone.version = version;
        let update = StatuteUpdate {
            statute_id,
            statute: tombstone,
            timestamp: self.now(),
            source_node: self.node_id.clone(),
            update_type: UpdateType::Delete,
        };
        self.publish(update);
    }

    fn publish(&mut self, update: StatuteUpdate) {
        self.stats.updates_published += 1;
        self.update_queue.push_back(update.clone());
        // The publisher's own cache reflects what it published (and a
        // conflicting concurrent update it already holds is resolved as for
        // any other update).
        self.merge_update(update);
    }

    /// Get next update from the outbox
    pub fn poll_update(&mut self) -> Option<StatuteUpdate> {
        self.update_queue.pop_front()
    }

    /// Apply an update to the local cache, resolving conflicts with this
    /// node's strategy. See [`RealtimeSync::merge_update`] for what
    /// happened to it.
    pub fn apply_update(&mut self, update: StatuteUpdate) {
        self.merge_update(update);
    }

    /// Merges an update into the local state and says what was done (see
    /// the module documentation for the rules).
    pub fn merge_update(&mut self, update: StatuteUpdate) -> ApplyOutcome {
        let incoming = Stamp::of(&update);
        let outcome = match self.stamps.get(&update.statute_id) {
            None => ApplyOutcome::Applied,
            Some(local) if *local == incoming => return ApplyOutcome::Replayed,
            Some(local) => {
                let concurrent = local.source != incoming.source
                    && !incoming.dominates(local)
                    && !local.dominates(&incoming);
                let incoming_wins = match self.strategy {
                    ConflictResolution::HigherVersionWins => {
                        incoming.version_key() > local.version_key()
                    }
                    _ => incoming.last_write_key() > local.last_write_key(),
                };
                if concurrent && self.strategy == ConflictResolution::Manual {
                    let already = self.conflicts.iter().any(|c| {
                        c.statute_id == update.statute_id && Stamp::of(&c.incoming) == incoming
                    });
                    if already {
                        return ApplyOutcome::Replayed;
                    }
                    self.conflicts.push(PendingConflict {
                        statute_id: update.statute_id.clone(),
                        local_source: local.source.clone(),
                        local_timestamp: local.timestamp,
                        local_version: local.version,
                        incoming: update,
                    });
                    return ApplyOutcome::QueuedForManual;
                }
                match (concurrent, incoming_wins) {
                    (true, true) => {
                        self.stats.conflicts_resolved += 1;
                        ApplyOutcome::IncomingWon
                    }
                    (true, false) => {
                        self.stats.conflicts_resolved += 1;
                        return ApplyOutcome::LocalWon;
                    }
                    (false, true) => ApplyOutcome::Applied,
                    (false, false) => return ApplyOutcome::Stale,
                }
            }
        };
        self.install(update);
        outcome
    }

    /// Makes `update` the state of its statute.
    fn install(&mut self, update: StatuteUpdate) {
        self.stamps
            .insert(update.statute_id.clone(), Stamp::of(&update));
        match update.update_type {
            UpdateType::Upsert => {
                self.local_cache
                    .insert(update.statute_id.clone(), update.statute.clone());
                self.stats.updates_applied += 1;
            }
            UpdateType::Delete => {
                self.local_cache.remove(&update.statute_id);
                self.stats.deletes_applied += 1;
            }
        }
        // Own publishes and accepted foreign updates are both logged, so
        // that foreign updates travel on to further nodes.
        self.log.push(update);
    }

    /// The updates waiting for [`RealtimeSync::resolve_conflict`].
    pub fn pending_conflicts(&self) -> &[PendingConflict] {
        &self.conflicts
    }

    /// Decides the oldest queued conflict of `statute_id`.
    ///
    /// # Errors
    ///
    /// [`SyncError::Conflict`] when no conflict of that statute is queued.
    pub fn resolve_conflict(
        &mut self,
        statute_id: &str,
        choice: ConflictChoice,
    ) -> Result<(), SyncError> {
        let at = self
            .conflicts
            .iter()
            .position(|c| c.statute_id == statute_id)
            .ok_or_else(|| {
                SyncError::Conflict(format!("no queued conflict for statute {statute_id}"))
            })?;
        let conflict = self.conflicts.remove(at);
        self.stats.conflicts_resolved += 1;
        if choice == ConflictChoice::TakeIncoming {
            self.install(conflict.incoming);
        }
        Ok(())
    }

    /// Get statute from local cache
    pub fn get_statute(&self, statute_id: &str) -> Option<&Statute> {
        self.local_cache.get(statute_id)
    }

    /// Add a subscriber
    pub fn subscribe(&mut self, node_id: String) {
        if !self.subscribers.contains(&node_id) {
            self.subscribers.push(node_id);
        }
    }

    /// Remove a subscriber
    pub fn unsubscribe(&mut self, node_id: &str) {
        self.subscribers.retain(|id| id != node_id);
    }

    /// Get list of subscribers
    pub fn get_subscribers(&self) -> &[String] {
        &self.subscribers
    }

    /// Get number of updates in the outbox
    pub fn pending_updates(&self) -> usize {
        self.update_queue.len()
    }

    /// Get sync statistics
    pub fn get_stats(&self) -> &SyncStats {
        &self.stats
    }

    /// Clear the outbox (the log, from which the coordinator delivers, is
    /// kept)
    pub fn clear_queue(&mut self) {
        self.update_queue.clear();
    }

    /// Get node ID
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// The absolute offset one past the last logged update.
    pub fn log_end(&self) -> usize {
        self.log_base + self.log.len()
    }

    /// The logged updates from absolute offset `from` on (offsets before
    /// the start of the trimmed log are served from its start).
    pub fn log_since(&self, from: usize) -> &[StatuteUpdate] {
        let start = from.saturating_sub(self.log_base).min(self.log.len());
        &self.log[start..]
    }

    /// Drops the logged updates before absolute offset `before`; returns how
    /// many were dropped. A node that has not yet received them can no
    /// longer get them from this log.
    pub fn compact_log(&mut self, before: usize) -> usize {
        let cut = before.saturating_sub(self.log_base).min(self.log.len());
        self.log.drain(..cut);
        self.log_base += cut;
        cut
    }
}

/// Statute update event
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StatuteUpdate {
    /// Statute ID
    pub statute_id: String,
    /// Updated statute
    pub statute: Statute,
    /// Timestamp of update
    pub timestamp: u64,
    /// Source node that created the update
    pub source_node: String,
    /// Type of update
    pub update_type: UpdateType,
}

/// Type of update
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UpdateType {
    /// Insert or update
    Upsert,
    /// Delete
    Delete,
}

impl fmt::Display for UpdateType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateType::Upsert => write!(f, "Upsert"),
            UpdateType::Delete => write!(f, "Delete"),
        }
    }
}

/// Synchronization statistics
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SyncStats {
    /// Number of updates published
    pub updates_published: u64,
    /// Number of updates applied
    pub updates_applied: u64,
    /// Number of deletes applied
    pub deletes_applied: u64,
    /// Number of conflicts resolved
    pub conflicts_resolved: u64,
}

impl SyncStats {
    fn new() -> Self {
        Self {
            updates_published: 0,
            updates_applied: 0,
            deletes_applied: 0,
            conflicts_resolved: 0,
        }
    }
}

/// Conflict resolution strategy for synchronization
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ConflictResolution {
    /// Last write wins (based on timestamp)
    LastWriteWins,
    /// Higher version wins
    HigherVersionWins,
    /// Manual resolution required
    Manual,
}

/// What one delivery between two nodes did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    /// Logged updates handed to the target.
    pub delivered: usize,
    /// Of those, applied (new, or the winner of a resolved conflict).
    pub applied: usize,
    /// Of those, already applied before.
    pub replayed: usize,
    /// Of those, ignored because the target's state was newer or won.
    pub kept_local: usize,
    /// Of those, queued for manual resolution on the target.
    pub queued_for_manual: usize,
}

impl DeliveryReport {
    fn record(&mut self, outcome: ApplyOutcome) {
        self.delivered += 1;
        match outcome {
            ApplyOutcome::Applied | ApplyOutcome::IncomingWon => self.applied += 1,
            ApplyOutcome::Replayed => self.replayed += 1,
            ApplyOutcome::Stale | ApplyOutcome::LocalWon => self.kept_local += 1,
            ApplyOutcome::QueuedForManual => self.queued_for_manual += 1,
        }
    }

    fn add(&mut self, other: &DeliveryReport) {
        self.delivered += other.delivered;
        self.applied += other.applied;
        self.replayed += other.replayed;
        self.kept_local += other.kept_local;
        self.queued_for_manual += other.queued_for_manual;
    }
}

/// Multi-node synchronization coordinator
///
/// # Example
///
/// ```
/// use legalis_core::realtime_sync::SyncCoordinator;
///
/// let mut coordinator = SyncCoordinator::new();
/// coordinator.add_node("node-1");
/// coordinator.add_node("node-2");
///
/// assert_eq!(coordinator.node_count(), 2);
/// ```
pub struct SyncCoordinator {
    nodes: HashMap<String, RealtimeSync>,
    resolution_strategy: ConflictResolution,
    clock: Arc<dyn Clock>,
    /// Next absolute log offset to deliver, per `(source, target)`
    cursors: HashMap<(String, String), usize>,
}

impl SyncCoordinator {
    /// Create a new synchronization coordinator (system clock)
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// A coordinator whose nodes take their timestamps from `clock`.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            nodes: HashMap::new(),
            resolution_strategy: ConflictResolution::LastWriteWins,
            clock,
            cursors: HashMap::new(),
        }
    }

    /// Set conflict resolution strategy (for every node, present and
    /// future)
    pub fn with_resolution_strategy(mut self, strategy: ConflictResolution) -> Self {
        self.resolution_strategy = strategy;
        for node in self.nodes.values_mut() {
            node.set_resolution_strategy(strategy);
        }
        self
    }

    /// Add a node (replacing a node of the same id and the cursors that
    /// involve it)
    pub fn add_node(&mut self, node_id: impl Into<String>) {
        let node_id = node_id.into();
        self.cursors
            .retain(|(source, target), _| *source != node_id && *target != node_id);
        let mut node = RealtimeSync::with_clock(node_id.clone(), Arc::clone(&self.clock));
        node.set_resolution_strategy(self.resolution_strategy);
        self.nodes.insert(node_id, node);
    }

    /// Get a node
    pub fn get_node(&self, node_id: &str) -> Option<&RealtimeSync> {
        self.nodes.get(node_id)
    }

    /// Get a mutable node
    pub fn get_node_mut(&mut self, node_id: &str) -> Option<&mut RealtimeSync> {
        self.nodes.get_mut(node_id)
    }

    /// Delivers to `target_id` the updates of `source_id`'s log it has not
    /// received yet, and says what happened to each.
    ///
    /// # Errors
    ///
    /// [`SyncError::NodeNotFound`] for an unknown node,
    /// [`SyncError::UpdateFailed`] when both are the same node.
    pub fn sync_nodes_detailed(
        &mut self,
        source_id: &str,
        target_id: &str,
    ) -> Result<DeliveryReport, SyncError> {
        if !self.nodes.contains_key(target_id) {
            return Err(SyncError::NodeNotFound(target_id.to_string()));
        }
        if source_id == target_id {
            return Err(SyncError::UpdateFailed(format!(
                "cannot synchronise node {source_id} with itself"
            )));
        }
        let key = (source_id.to_string(), target_id.to_string());
        let (updates, end) = {
            let source = self
                .nodes
                .get(source_id)
                .ok_or_else(|| SyncError::NodeNotFound(source_id.to_string()))?;
            let cursor = self.cursors.get(&key).copied().unwrap_or(0);
            (source.log_since(cursor).to_vec(), source.log_end())
        };
        let target = self
            .nodes
            .get_mut(target_id)
            .ok_or_else(|| SyncError::NodeNotFound(target_id.to_string()))?;
        let mut report = DeliveryReport::default();
        for update in updates {
            report.record(target.merge_update(update));
        }
        self.cursors.insert(key, end);
        Ok(report)
    }

    /// Synchronize updates from one node to another: the number of logged
    /// updates delivered.
    ///
    /// Each call delivers only what the target has not received from this
    /// source before (a per-pair cursor), and leaves the source's log, and
    /// so its deliveries to other targets, alone.
    ///
    /// # Errors
    ///
    /// As [`SyncCoordinator::sync_nodes_detailed`], and
    /// [`SyncError::Conflict`] when updates were queued for manual
    /// resolution on the target (everything else was delivered and the
    /// cursor has advanced; resolve with
    /// [`RealtimeSync::resolve_conflict`]).
    pub fn sync_nodes(&mut self, source_id: &str, target_id: &str) -> Result<usize, SyncError> {
        let report = self.sync_nodes_detailed(source_id, target_id)?;
        if report.queued_for_manual > 0 {
            return Err(SyncError::Conflict(format!(
                "{} update(s) from {source_id} need manual resolution on {target_id}",
                report.queued_for_manual
            )));
        }
        Ok(report.delivered)
    }

    /// Broadcast updates from one node to all others (in order of node id):
    /// the total number of deliveries.
    ///
    /// # Errors
    ///
    /// [`SyncError::NodeNotFound`], and [`SyncError::Conflict`] when updates
    /// were queued for manual resolution on some target (all targets are
    /// still served).
    pub fn broadcast_updates(&mut self, source_id: &str) -> Result<usize, SyncError> {
        if !self.nodes.contains_key(source_id) {
            return Err(SyncError::NodeNotFound(source_id.to_string()));
        }
        let mut targets: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| *id != source_id)
            .cloned()
            .collect();
        targets.sort();
        let mut total = DeliveryReport::default();
        for target in &targets {
            let report = self.sync_nodes_detailed(source_id, target)?;
            total.add(&report);
        }
        if total.queued_for_manual > 0 {
            return Err(SyncError::Conflict(format!(
                "{} update(s) from {source_id} need manual resolution",
                total.queued_for_manual
            )));
        }
        Ok(total.delivered)
    }

    /// Trims every node's log up to what all other nodes have received
    /// from it; returns the number of dropped entries. A node added later
    /// does not receive the dropped history.
    pub fn compact_logs(&mut self) -> usize {
        let ids: Vec<String> = self.nodes.keys().cloned().collect();
        let mut dropped = 0;
        for source in &ids {
            let others: Vec<&String> = ids.iter().filter(|id| *id != source).collect();
            if others.is_empty() {
                continue;
            }
            let low = others
                .iter()
                .map(|target| {
                    self.cursors
                        .get(&(source.clone(), (*target).clone()))
                        .copied()
                        .unwrap_or(0)
                })
                .min()
                .unwrap_or(0);
            if let Some(node) = self.nodes.get_mut(source) {
                dropped += node.compact_log(low);
            }
        }
        dropped
    }

    /// Get number of nodes
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Get all node IDs
    pub fn list_nodes(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.nodes.keys().map(|s| s.as_str()).collect();
        ids.sort_unstable();
        ids
    }

    /// Get conflict resolution strategy
    pub fn get_resolution_strategy(&self) -> ConflictResolution {
        self.resolution_strategy
    }
}

impl Default for SyncCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

/// Synchronization errors
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("Node not found: {0}")]
    NodeNotFound(String),

    #[error("Synchronization conflict: {0}")]
    Conflict(String),

    #[error("Update failed: {0}")]
    UpdateFailed(String),

    #[error("Network error: {0}")]
    NetworkError(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, EffectType};

    #[test]
    fn test_realtime_sync_creation() {
        let sync = RealtimeSync::new("node-1");
        assert_eq!(sync.node_id(), "node-1");
        assert_eq!(sync.pending_updates(), 0);
    }

    #[test]
    fn test_publish_update() {
        let mut sync = RealtimeSync::new("node-1");

        let statute = Statute::new(
            "statute-001",
            "Test",
            Effect::new(EffectType::Grant, "Test"),
        );
        sync.publish_update(statute);

        assert_eq!(sync.pending_updates(), 1);
        assert_eq!(sync.get_stats().updates_published, 1);
    }

    #[test]
    fn test_apply_update() {
        let mut sync = RealtimeSync::new("node-1");

        let statute = Statute::new(
            "statute-001",
            "Test",
            Effect::new(EffectType::Grant, "Test"),
        );
        let update = StatuteUpdate {
            statute_id: statute.id.clone(),
            statute,
            timestamp: 1_700_000_000,
            source_node: "node-1".to_string(),
            update_type: UpdateType::Upsert,
        };

        sync.apply_update(update);

        assert!(sync.get_statute("statute-001").is_some());
        assert_eq!(sync.get_stats().updates_applied, 1);
    }

    #[test]
    fn test_subscription() {
        let mut sync = RealtimeSync::new("node-1");

        sync.subscribe("subscriber-1".to_string());
        sync.subscribe("subscriber-2".to_string());

        assert_eq!(sync.get_subscribers().len(), 2);

        sync.unsubscribe("subscriber-1");
        assert_eq!(sync.get_subscribers().len(), 1);
    }

    #[test]
    fn test_sync_coordinator() {
        let mut coordinator = SyncCoordinator::new();

        coordinator.add_node("node-1");
        coordinator.add_node("node-2");

        assert_eq!(coordinator.node_count(), 2);
    }

    #[test]
    fn test_node_synchronization() {
        let mut coordinator = SyncCoordinator::new();

        coordinator.add_node("node-1");
        coordinator.add_node("node-2");

        // Publish update on node-1
        let statute = Statute::new(
            "statute-001",
            "Test",
            Effect::new(EffectType::Grant, "Test"),
        );
        coordinator
            .get_node_mut("node-1")
            .unwrap()
            .publish_update(statute);

        // Sync to node-2
        let synced = coordinator.sync_nodes("node-1", "node-2").unwrap();
        assert_eq!(synced, 1);

        // Verify statute is on node-2
        assert!(
            coordinator
                .get_node("node-2")
                .unwrap()
                .get_statute("statute-001")
                .is_some()
        );
    }

    #[test]
    fn test_broadcast() {
        let mut coordinator = SyncCoordinator::new();

        coordinator.add_node("node-1");
        coordinator.add_node("node-2");
        coordinator.add_node("node-3");

        // Publish update on node-1
        let statute = Statute::new(
            "statute-001",
            "Test",
            Effect::new(EffectType::Grant, "Test"),
        );
        coordinator
            .get_node_mut("node-1")
            .unwrap()
            .publish_update(statute);

        // Broadcast to all
        let synced = coordinator.broadcast_updates("node-1").unwrap();
        assert_eq!(synced, 2); // Synced to 2 other nodes

        // Verify all nodes have the statute
        assert!(
            coordinator
                .get_node("node-2")
                .unwrap()
                .get_statute("statute-001")
                .is_some()
        );
        assert!(
            coordinator
                .get_node("node-3")
                .unwrap()
                .get_statute("statute-001")
                .is_some()
        );
    }

    #[test]
    fn test_deletion() {
        let mut sync = RealtimeSync::new("node-1");

        sync.publish_deletion("statute-001".to_string());
        assert_eq!(sync.pending_updates(), 1);

        let update = sync.poll_update().unwrap();
        assert_eq!(update.update_type, UpdateType::Delete);
    }

    #[test]
    fn test_update_type_display() {
        assert_eq!(UpdateType::Upsert.to_string(), "Upsert");
        assert_eq!(UpdateType::Delete.to_string(), "Delete");
    }

    // ---- conflict handling, cursors and relay -------------------------

    use crate::clock::FixedClock;

    fn statute(id: &str, title: &str, version: u32) -> Statute {
        let mut s = Statute::new(id, title, Effect::new(EffectType::Grant, title));
        s.version = version;
        s
    }

    fn fixed(seconds: i64) -> Arc<FixedClock> {
        Arc::new(FixedClock::from_unix_seconds(seconds).expect("representable instant"))
    }

    fn title(c: &SyncCoordinator, node: &str, id: &str) -> Option<String> {
        c.get_node(node)
            .and_then(|n| n.get_statute(id))
            .map(|s| s.title.clone())
    }

    fn two_writers(strategy: ConflictResolution) -> (SyncCoordinator, Arc<FixedClock>) {
        let clock = fixed(1_000);
        let mut c = SyncCoordinator::with_clock(clock.clone()).with_resolution_strategy(strategy);
        for id in ["a", "b", "c"] {
            c.add_node(id);
        }
        (c, clock)
    }

    /// `a` and `b` edit the same statute concurrently: a at t=1000 (v3), b
    /// at t=1005 (v2): neither update is newer in both respects.
    fn concurrent_edit(c: &mut SyncCoordinator, clock: &FixedClock) {
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "from-a", 3));
        }
        clock.advance(chrono::Duration::seconds(5));
        if let Some(b) = c.get_node_mut("b") {
            b.publish_update(statute("s", "from-b", 2));
        }
    }

    #[test]
    fn last_write_wins_converges_in_either_delivery_order() {
        // 0.1.6 overwrote blindly: whoever delivered last won, so the nodes
        // disagreed.
        for first_a_to_b in [true, false] {
            let (mut c, clock) = two_writers(ConflictResolution::LastWriteWins);
            concurrent_edit(&mut c, &clock);
            if first_a_to_b {
                assert_eq!(c.sync_nodes("a", "b"), Ok(1));
                assert_eq!(c.sync_nodes("b", "a"), Ok(1));
            } else {
                assert_eq!(c.sync_nodes("b", "a"), Ok(1));
                assert_eq!(c.sync_nodes("a", "b"), Ok(2));
            }
            assert_eq!(title(&c, "a", "s").as_deref(), Some("from-b"));
            assert_eq!(title(&c, "b", "s").as_deref(), Some("from-b"));
            // One resolved conflict on each side that had to choose.
            let total: u64 = ["a", "b"]
                .iter()
                .filter_map(|n| c.get_node(n))
                .map(|n| n.get_stats().conflicts_resolved)
                .sum();
            assert!(total >= 1);
        }
    }

    #[test]
    fn equal_timestamps_break_ties_by_source_node() {
        let (mut c, _clock) = two_writers(ConflictResolution::LastWriteWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "from-a", 2));
        }
        if let Some(b) = c.get_node_mut("b") {
            b.publish_update(statute("s", "from-b", 2));
        }
        assert!(c.sync_nodes("a", "b").is_ok());
        assert!(c.sync_nodes("b", "a").is_ok());
        // "b" > "a" lexicographically, on both nodes.
        assert_eq!(title(&c, "a", "s").as_deref(), Some("from-b"));
        assert_eq!(title(&c, "b", "s").as_deref(), Some("from-b"));
    }

    #[test]
    fn higher_version_wins_even_when_older() {
        let (mut c, clock) = two_writers(ConflictResolution::HigherVersionWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "from-a", 7));
        }
        clock.advance(chrono::Duration::seconds(60));
        if let Some(b) = c.get_node_mut("b") {
            b.publish_update(statute("s", "from-b", 3));
        }
        assert!(c.sync_nodes("a", "b").is_ok());
        assert!(c.sync_nodes("b", "a").is_ok());
        // b is newer by clock but has the lower version.
        assert_eq!(title(&c, "a", "s").as_deref(), Some("from-a"));
        assert_eq!(title(&c, "b", "s").as_deref(), Some("from-a"));
    }

    #[test]
    fn manual_strategy_queues_concurrent_updates() {
        let (mut c, clock) = two_writers(ConflictResolution::Manual);
        concurrent_edit(&mut c, &clock);
        assert!(
            c.sync_nodes("a", "b")
                .is_err_and(|e| matches!(e, SyncError::Conflict(_)))
        );
        // The local state is untouched and the update waits.
        assert_eq!(title(&c, "b", "s").as_deref(), Some("from-b"));
        let queued = c.get_node("b").map(|n| n.pending_conflicts().len());
        assert_eq!(queued, Some(1));
        // The cursor advanced: a second sync does not queue it again.
        assert_eq!(c.sync_nodes("a", "b"), Ok(0));
        // Deciding.
        let resolved = c
            .get_node_mut("b")
            .map(|n| n.resolve_conflict("s", ConflictChoice::TakeIncoming));
        assert_eq!(resolved, Some(Ok(())));
        assert_eq!(title(&c, "b", "s").as_deref(), Some("from-a"));
        assert_eq!(
            c.get_node("b").map(|n| n.pending_conflicts().len()),
            Some(0)
        );
        // Nothing left to decide.
        let again = c
            .get_node_mut("b")
            .map(|n| n.resolve_conflict("s", ConflictChoice::KeepLocal));
        assert!(matches!(again, Some(Err(SyncError::Conflict(_)))));
    }

    #[test]
    fn manual_keep_local_discards_the_update() {
        let (mut c, clock) = two_writers(ConflictResolution::Manual);
        concurrent_edit(&mut c, &clock);
        let _ = c.sync_nodes("a", "b");
        let kept = c
            .get_node_mut("b")
            .map(|n| n.resolve_conflict("s", ConflictChoice::KeepLocal));
        assert_eq!(kept, Some(Ok(())));
        assert_eq!(title(&c, "b", "s").as_deref(), Some("from-b"));
    }

    #[test]
    fn a_causally_newer_update_from_another_node_is_not_a_conflict() {
        // a publishes v1; b receives it and edits it to v2 later: no
        // conflict, not even under Manual.
        let (mut c, clock) = two_writers(ConflictResolution::Manual);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "v1", 1));
        }
        assert_eq!(c.sync_nodes("a", "b"), Ok(1));
        clock.advance(chrono::Duration::seconds(10));
        if let Some(b) = c.get_node_mut("b") {
            b.publish_update(statute("s", "v2", 2));
        }
        assert_eq!(c.sync_nodes("b", "a"), Ok(2));
        assert_eq!(title(&c, "a", "s").as_deref(), Some("v2"));
        assert_eq!(
            c.get_node("a").map(|n| n.get_stats().conflicts_resolved),
            Some(0)
        );
    }

    #[test]
    fn stale_and_replayed_updates_are_ignored() {
        let clock = fixed(500);
        let mut node = RealtimeSync::with_clock("n", clock.clone());
        let old = StatuteUpdate {
            statute_id: "s".into(),
            statute: statute("s", "old", 1),
            timestamp: 100,
            source_node: "x".into(),
            update_type: UpdateType::Upsert,
        };
        let new = StatuteUpdate {
            timestamp: 200,
            statute: statute("s", "new", 2),
            ..old.clone()
        };
        assert_eq!(node.merge_update(new.clone()), ApplyOutcome::Applied);
        assert_eq!(node.merge_update(old), ApplyOutcome::Stale);
        assert_eq!(node.merge_update(new), ApplyOutcome::Replayed);
        assert_eq!(node.get_statute("s").map(|s| s.title.as_str()), Some("new"));
        assert_eq!(node.get_stats().updates_applied, 1);
    }

    #[test]
    fn a_late_upsert_does_not_resurrect_a_deleted_statute() {
        let clock = fixed(100);
        let mut node = RealtimeSync::with_clock("n", clock.clone());
        let upsert = StatuteUpdate {
            statute_id: "s".into(),
            statute: statute("s", "alive", 1),
            timestamp: 100,
            source_node: "x".into(),
            update_type: UpdateType::Upsert,
        };
        let mut tombstone = statute("s", "Deleted", 2);
        tombstone.version = 2;
        let delete = StatuteUpdate {
            statute: tombstone,
            timestamp: 150,
            update_type: UpdateType::Delete,
            ..upsert.clone()
        };
        node.apply_update(delete);
        assert_eq!(node.merge_update(upsert), ApplyOutcome::Stale);
        assert!(node.get_statute("s").is_none());
        assert_eq!(node.get_stats().deletes_applied, 1);
    }

    #[test]
    fn deletion_outranks_the_statute_it_deletes() {
        let (mut c, clock) = two_writers(ConflictResolution::HigherVersionWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "v3", 3));
        }
        assert_eq!(c.broadcast_updates("a"), Ok(2));
        clock.advance(chrono::Duration::seconds(1));
        if let Some(b) = c.get_node_mut("b") {
            b.publish_deletion("s".to_string());
        }
        assert!(c.broadcast_updates("b").is_ok());
        assert!(title(&c, "a", "s").is_none());
        assert!(title(&c, "c", "s").is_none());
    }

    #[test]
    fn every_target_receives_every_update_once() {
        // 0.1.6 drained the source queue into one target, so the second
        // target saw nothing.
        let (mut c, _clock) = two_writers(ConflictResolution::LastWriteWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s1", "one", 1));
            a.publish_update(statute("s2", "two", 1));
        }
        assert_eq!(c.sync_nodes("a", "b"), Ok(2));
        assert_eq!(c.sync_nodes("a", "c"), Ok(2));
        assert_eq!(c.sync_nodes("a", "b"), Ok(0));
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s3", "three", 1));
        }
        assert_eq!(c.sync_nodes("a", "b"), Ok(1));
        assert_eq!(c.sync_nodes("a", "c"), Ok(1));
        for node in ["b", "c"] {
            for id in ["s1", "s2", "s3"] {
                assert!(title(&c, node, id).is_some(), "{node} lacks {id}");
            }
        }
    }

    #[test]
    fn updates_travel_across_a_chain_of_nodes() {
        let (mut c, _clock) = two_writers(ConflictResolution::LastWriteWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s", "relayed", 1));
        }
        assert_eq!(c.sync_nodes("a", "b"), Ok(1));
        assert_eq!(c.sync_nodes("b", "c"), Ok(1));
        assert_eq!(title(&c, "c", "s").as_deref(), Some("relayed"));
        // c echoing back to a is a replay, not a loop.
        assert_eq!(c.sync_nodes("c", "a"), Ok(1));
        assert_eq!(
            c.get_node("a").map(|n| n.get_stats().updates_applied),
            Some(1)
        );
        let report = c.sync_nodes_detailed("b", "a");
        assert_eq!(report.map(|r| r.replayed), Ok(1));
    }

    #[test]
    fn unknown_and_identical_nodes_are_errors() {
        let (mut c, _clock) = two_writers(ConflictResolution::LastWriteWins);
        assert_eq!(
            c.sync_nodes("a", "ghost"),
            Err(SyncError::NodeNotFound("ghost".into()))
        );
        assert_eq!(
            c.sync_nodes("ghost", "a"),
            Err(SyncError::NodeNotFound("ghost".into()))
        );
        assert!(matches!(
            c.sync_nodes("a", "a"),
            Err(SyncError::UpdateFailed(_))
        ));
        assert_eq!(
            c.broadcast_updates("ghost"),
            Err(SyncError::NodeNotFound("ghost".into()))
        );
    }

    #[test]
    fn compaction_keeps_what_someone_still_needs() {
        let (mut c, _clock) = two_writers(ConflictResolution::LastWriteWins);
        if let Some(a) = c.get_node_mut("a") {
            a.publish_update(statute("s1", "one", 1));
            a.publish_update(statute("s2", "two", 1));
        }
        assert_eq!(c.sync_nodes("a", "b"), Ok(2));
        // c has not received anything yet: nothing may be dropped.
        assert_eq!(c.compact_logs(), 0);
        assert_eq!(c.sync_nodes("a", "c"), Ok(2));
        assert_eq!(c.compact_logs(), 2);
        assert_eq!(c.get_node("a").map(|n| n.log_end()), Some(2));
        assert_eq!(c.sync_nodes("a", "b"), Ok(0));
    }

    #[test]
    fn timestamps_come_from_the_injected_clock() {
        let clock = fixed(1_234_567);
        let mut node = RealtimeSync::with_clock("n", clock.clone());
        node.publish_update(statute("s", "t", 1));
        assert_eq!(node.poll_update().map(|u| u.timestamp), Some(1_234_567));
        clock.advance(chrono::Duration::seconds(9));
        node.publish_deletion("s".into());
        let del = node.poll_update();
        assert_eq!(del.as_ref().map(|u| u.timestamp), Some(1_234_576));
        // The deletion outranks the cached version 1.
        assert_eq!(del.map(|u| u.statute.version), Some(2));
        // Publishing applied locally.
        assert!(node.get_statute("s").is_none());
    }

    #[test]
    fn strategy_set_on_the_coordinator_reaches_every_node() {
        let mut c = SyncCoordinator::new();
        c.add_node("early");
        let c = c.with_resolution_strategy(ConflictResolution::Manual);
        assert_eq!(
            c.get_node("early").map(|n| n.resolution_strategy()),
            Some(ConflictResolution::Manual)
        );
        assert_eq!(c.get_resolution_strategy(), ConflictResolution::Manual);
    }
}
