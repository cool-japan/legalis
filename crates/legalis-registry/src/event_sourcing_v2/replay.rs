//! Reconstructing registry state at a point in time.
//!
//! Registry events name what changed but do not carry the statute text, so
//! a replay needs the content of every version it reaches: a
//! [`StatuteSnapshots`] store (the registry's version history, the version
//! histories of archived statutes, archived and current entries). The rules
//! of [`EventReplayEngine::replay`](super::EventReplayEngine::replay):
//!
//! * events are taken in the order they were recorded; events stamped after
//!   the target time are skipped;
//! * `StatuteRegistered` restores the statute: the entry the replay last
//!   removed with that registry id (an archived statute registered again),
//!   otherwise the snapshot with that registry id and the lowest version;
//! * `StatuteUpdated` replaces the statute with the snapshot of
//!   `new_version` (which must carry the statute's registry id);
//! * `StatusChanged`, `TagAdded` / `TagRemoved`, `ReferenceAdded` /
//!   `ReferenceRemoved` and `MetadataUpdated` change that field and, as the
//!   registry's mutators do, set `modified_at` to the event time and
//!   recompute the ETag;
//! * `StatuteDeleted` and `StatuteArchived` remove the statute.
//!
//! A replay that reaches a version without content, or an event about a
//! statute that is not registered at that point, fails naming the statute
//! and the event: the engine never invents content. With an event-type
//! filter ([`TimeTravelQuery::with_event_types`]) events of other types are
//! not applied, and events about statutes whose registration was filtered
//! out are skipped rather than refused.

use std::collections::{BTreeMap, HashMap};

use super::{
    DateTime, EventStore, Mutex, RegistryEvent, ReplayResult, StatuteEntry, StatuteRegistry,
    TimeTravelQuery, Utc, Uuid, event_statute_id, event_timestamp, event_type_name,
};
use crate::error::{ServiceError, ServiceResult};
use std::sync::Arc;

/// Statute content by statute id and version, for replays.
///
/// Reconstructing registry state at a point in time.
///
/// Registry events name what changed but do not carry the statute text, so
/// a replay needs the content of every version it reaches: a
/// [`StatuteSnapshots`] store (the registry's version history, the version
/// histories of archived statutes, archived and current entries). The rules
/// of [`EventReplayEngine::replay`](super::EventReplayEngine::replay):
///
/// * events are taken in the order they were recorded; events stamped after
///   the target time are skipped;
/// * `StatuteRegistered` restores the statute: the entry the replay last
///   removed with that registry id (an archived statute registered again),
///   otherwise the snapshot with that registry id and the lowest version;
/// * `StatuteUpdated` replaces the statute with the snapshot of
///   `new_version` (which must carry the statute's registry id);
/// * `StatusChanged`, `TagAdded` / `TagRemoved`, `ReferenceAdded` /
///   `ReferenceRemoved` and `MetadataUpdated` change that field and, as the
///   registry's mutators do, set `modified_at` to the event time and
///   recompute the ETag;
/// * `StatuteDeleted` and `StatuteArchived` remove the statute.
///
/// A replay that reaches a version without content, or an event about a
/// statute that is not registered at that point, fails naming the statute
/// and the event: the engine never invents content. With an event-type
/// filter ([`TimeTravelQuery::with_event_types`]) events of other types are
/// not applied, and events about statutes whose registration was filtered
/// out are skipped rather than refused.
#[derive(Debug, Clone, Default)]
pub struct StatuteSnapshots {
    by_statute: HashMap<String, BTreeMap<u32, StatuteEntry>>,
}

impl StatuteSnapshots {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every version the registry still knows: its version history, the
    /// histories and entries of archived statutes and the current entries
    /// (a deleted statute's versions are gone and cannot be replayed).
    pub fn from_registry(registry: &StatuteRegistry) -> Self {
        let mut snapshots = Self::new();
        for versions in registry.versions.values() {
            for entry in versions.values() {
                snapshots.insert(entry.clone());
            }
        }
        for (_, versions) in registry.archive.history.iter() {
            for entry in versions.values() {
                snapshots.insert(entry.clone());
            }
        }
        for archived in registry.archive.archived.values() {
            snapshots.insert(archived.entry.clone());
        }
        for entry in registry.statutes.values() {
            snapshots.insert(entry.clone());
        }
        snapshots
    }

    /// Adds (or keeps, when a snapshot of that version is already present)
    /// the snapshot of `entry.statute.id` at `entry.version`.
    pub fn insert(&mut self, entry: StatuteEntry) {
        self.by_statute
            .entry(entry.statute.id.clone())
            .or_default()
            .entry(entry.version)
            .or_insert(entry);
    }

    /// The snapshot of `statute_id` at `version`.
    pub fn get(&self, statute_id: &str, version: u32) -> Option<&StatuteEntry> {
        self.by_statute.get(statute_id)?.get(&version)
    }

    /// The number of snapshots.
    pub fn len(&self) -> usize {
        self.by_statute.values().map(BTreeMap::len).sum()
    }

    /// Whether the store is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn first_with_registry_id(&self, statute_id: &str, registry_id: Uuid) -> Option<&StatuteEntry> {
        self.by_statute
            .get(statute_id)?
            .values()
            .find(|e| e.registry_id == registry_id)
    }
}

/// Replays `events` onto an empty state (see the module documentation).
pub(super) fn replay_events(
    events: &[RegistryEvent],
    snapshots: &StatuteSnapshots,
    query: &TimeTravelQuery,
) -> ServiceResult<(HashMap<String, StatuteEntry>, usize)> {
    let mut statutes: HashMap<String, StatuteEntry> = HashMap::new();
    let mut removed: HashMap<Uuid, StatuteEntry> = HashMap::new();
    let filtered = !query.event_types.is_empty();
    let mut applied = 0;
    for (index, event) in events.iter().enumerate() {
        if event_timestamp(event) > query.target_time {
            continue;
        }
        let statute_id = event_statute_id(event);
        if query
            .statute_filter
            .as_deref()
            .is_some_and(|wanted| wanted != statute_id)
        {
            continue;
        }
        let kind = event_type_name(event);
        if filtered && !query.event_types.iter().any(|t| t == kind) {
            continue;
        }
        let refuse = |why: String| {
            ServiceError::Refused(format!(
                "replay of event {index} ({kind}) for statute '{statute_id}': {why}"
            ))
        };
        match event {
            RegistryEvent::StatuteRegistered { registry_id, .. } => {
                let entry = match removed.remove(registry_id) {
                    Some(entry) => entry,
                    None => snapshots
                        .first_with_registry_id(statute_id, *registry_id)
                        .cloned()
                        .ok_or_else(|| {
                            refuse(format!("no snapshot carries registry id {registry_id}"))
                        })?,
                };
                statutes.insert(statute_id.to_string(), entry);
            }
            RegistryEvent::StatuteUpdated { new_version, .. } => {
                let Some(current) = statutes.get(statute_id) else {
                    if filtered {
                        continue;
                    }
                    return Err(refuse("the statute is not registered at that point".into()));
                };
                let snapshot = snapshots
                    .get(statute_id, *new_version)
                    .filter(|s| s.registry_id == current.registry_id)
                    .cloned()
                    .ok_or_else(|| refuse(format!("no snapshot of version {new_version}")))?;
                statutes.insert(statute_id.to_string(), snapshot);
            }
            RegistryEvent::StatuteDeleted { .. } | RegistryEvent::StatuteArchived { .. } => {
                // An archive is recorded after the deletion it implies.
                if let Some(entry) = statutes.remove(statute_id) {
                    removed.insert(entry.registry_id, entry);
                } else if !filtered && matches!(event, RegistryEvent::StatuteDeleted { .. }) {
                    return Err(refuse("the statute is not registered at that point".into()));
                }
            }
            _ => {
                let Some(entry) = statutes.get_mut(statute_id) else {
                    if filtered {
                        continue;
                    }
                    return Err(refuse("the statute is not registered at that point".into()));
                };
                apply_field_event(entry, event);
            }
        }
        applied += 1;
    }
    Ok((statutes, applied))
}

fn apply_field_event(entry: &mut StatuteEntry, event: &RegistryEvent) {
    match event {
        RegistryEvent::StatusChanged { new_status, .. } => entry.status = *new_status,
        RegistryEvent::TagAdded { tag, .. } => {
            if !entry.tags.contains(tag) {
                entry.tags.push(tag.clone());
            }
        }
        RegistryEvent::TagRemoved { tag, .. } => entry.tags.retain(|t| t != tag),
        RegistryEvent::ReferenceAdded { referenced_id, .. } => {
            if !entry.references.contains(referenced_id) {
                entry.references.push(referenced_id.clone());
            }
        }
        RegistryEvent::ReferenceRemoved { referenced_id, .. } => {
            entry.references.retain(|r| r != referenced_id)
        }
        RegistryEvent::MetadataUpdated { key, new_value, .. } => match new_value {
            Some(value) => {
                entry.metadata.insert(key.clone(), value.clone());
            }
            None => {
                entry.metadata.remove(key);
            }
        },
        _ => return,
    }
    entry.modified_at = event_timestamp(event);
    entry.update_etag();
}

/// The engine's snapshot store (behind a mutex so that the engine keeps its
/// auto traits and can be given snapshots after construction).
pub(super) type SnapshotSlot = Mutex<Option<Arc<StatuteSnapshots>>>;

pub(super) fn events_of(store: &Mutex<EventStore>) -> Vec<RegistryEvent> {
    crate::sync_util::lock(store)
        .all_events()
        .into_iter()
        .cloned()
        .collect()
}

pub(super) fn snapshots_of(slot: &SnapshotSlot) -> Option<Arc<StatuteSnapshots>> {
    crate::sync_util::lock(slot).clone()
}

/// Builds a [`ReplayResult`].
pub(super) fn result(
    statutes: HashMap<String, StatuteEntry>,
    events_replayed: usize,
    target_time: DateTime<Utc>,
    replay_duration: std::time::Duration,
) -> ReplayResult {
    ReplayResult {
        statutes,
        events_replayed,
        target_time,
        replay_duration,
    }
}
