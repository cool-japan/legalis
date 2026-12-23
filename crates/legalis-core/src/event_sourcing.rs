//! Event Sourcing for Legal State Changes
//!
//! This module provides event sourcing capabilities for tracking legal state changes
//! as a series of immutable events, enabling full audit trails and state reconstruction.
//!
//! * [`EventStore`] keeps the events and numbers them per entity
//!   (version 0, 1, ...).
//! * [`EventStore::replay`] rebuilds an entity's state as an
//!   [`EntityProjection`] by folding its events in version order, up to a
//!   chosen version; [`EntityProjection::apply`] is the fold step and
//!   refuses events that contradict the state (see [`ReplayError`]).
//! * [`EventStream`] stores published events and calls the subscribers of
//!   the event's entity ([`EventStream::subscribe`]) and the subscribers of
//!   every entity ([`EventStream::subscribe_all`]) with the event as
//!   stored, version included.

use crate::Effect;
use std::collections::HashMap;
use std::fmt;

/// Legal event representing a state change
///
/// # Example
///
/// ```
/// use legalis_core::event_sourcing::{LegalEvent, EventType};
///
/// let event = LegalEvent::new(
///     "event-001",
///     "entity-123",
///     EventType::StatuteApplied { statute_id: "statute-001".to_string() },
/// );
///
/// assert_eq!(event.entity_id, "entity-123");
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LegalEvent {
    /// Event ID
    pub id: String,
    /// Entity ID this event applies to
    pub entity_id: String,
    /// Event type and data
    pub event_type: EventType,
    /// Timestamp when event occurred
    pub timestamp: u64,
    /// Event version for ordering
    pub version: u64,
    /// Metadata
    pub metadata: HashMap<String, String>,
}

impl LegalEvent {
    /// Create a new legal event, timestamped by the system clock (see
    /// [`LegalEvent::new_at`]).
    pub fn new(id: impl Into<String>, entity_id: impl Into<String>, event_type: EventType) -> Self {
        Self::new_at(id, entity_id, event_type, current_timestamp())
    }

    /// Create a new legal event with an explicit timestamp (Unix seconds),
    /// e.g. from an injected [`crate::clock::Clock`].
    pub fn new_at(
        id: impl Into<String>,
        entity_id: impl Into<String>,
        event_type: EventType,
        timestamp: u64,
    ) -> Self {
        Self {
            id: id.into(),
            entity_id: entity_id.into(),
            event_type,
            timestamp,
            version: 0,
            metadata: HashMap::new(),
        }
    }

    /// Set version
    pub fn with_version(mut self, version: u64) -> Self {
        self.version = version;
        self
    }

    /// Set metadata
    pub fn set_metadata(&mut self, key: String, value: String) {
        self.metadata.insert(key, value);
    }

    /// Get metadata
    pub fn get_metadata(&self, key: &str) -> Option<&String> {
        self.metadata.get(key)
    }
}

/// Type of legal event
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EventType {
    /// Statute was applied to entity
    StatuteApplied { statute_id: String },
    /// Attribute changed
    AttributeChanged {
        key: String,
        old_value: Option<String>,
        new_value: String,
    },
    /// Relationship established
    RelationshipEstablished {
        relationship_type: String,
        target_id: String,
    },
    /// Relationship dissolved
    RelationshipDissolved {
        relationship_type: String,
        target_id: String,
    },
    /// Effect granted
    EffectGranted { effect: Effect },
    /// Effect revoked
    EffectRevoked { effect: Effect },
    /// State snapshot taken
    SnapshotCreated { snapshot_id: String },
}

impl fmt::Display for EventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EventType::StatuteApplied { statute_id } => {
                write!(f, "StatuteApplied({})", statute_id)
            }
            EventType::AttributeChanged { key, .. } => write!(f, "AttributeChanged({})", key),
            EventType::RelationshipEstablished {
                relationship_type, ..
            } => write!(f, "RelationshipEstablished({})", relationship_type),
            EventType::RelationshipDissolved {
                relationship_type, ..
            } => write!(f, "RelationshipDissolved({})", relationship_type),
            EventType::EffectGranted { .. } => write!(f, "EffectGranted"),
            EventType::EffectRevoked { .. } => write!(f, "EffectRevoked"),
            EventType::SnapshotCreated { snapshot_id } => {
                write!(f, "SnapshotCreated({})", snapshot_id)
            }
        }
    }
}

/// Event store for persisting and retrieving events
///
/// # Example
///
/// ```
/// use legalis_core::event_sourcing::{EventStore, LegalEvent, EventType};
///
/// let mut store = EventStore::new();
///
/// let event = LegalEvent::new(
///     "event-001",
///     "entity-123",
///     EventType::AttributeChanged {
///         key: "age".to_string(),
///         old_value: Some("25".to_string()),
///         new_value: "26".to_string(),
///     },
/// );
///
/// store.append(event);
///
/// assert_eq!(store.event_count(), 1);
/// assert_eq!(store.entity_event_count("entity-123"), 1);
/// ```
pub struct EventStore {
    events: Vec<LegalEvent>,
    entity_index: HashMap<String, Vec<usize>>,
    next_version: HashMap<String, u64>,
}

impl EventStore {
    /// Create a new event store
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            entity_index: HashMap::new(),
            next_version: HashMap::new(),
        }
    }

    /// Append an event to the store
    pub fn append(&mut self, event: LegalEvent) {
        self.append_and_get(event);
    }

    /// Appends an event and returns it as stored, with its version.
    pub fn append_and_get(&mut self, mut event: LegalEvent) -> &LegalEvent {
        // Assign version
        let version = self
            .next_version
            .entry(event.entity_id.clone())
            .or_insert(0);
        event.version = *version;
        *version += 1;

        // Update index, then store the event
        let event_index = self.events.len();
        self.entity_index
            .entry(event.entity_id.clone())
            .or_default()
            .push(event_index);
        self.events.push(event);
        &self.events[event_index]
    }

    /// Rebuilds the state of `entity_id` by applying its events in version
    /// order, up to and including `upto_version` (all events when `None`).
    ///
    /// # Errors
    ///
    /// The first [`ReplayError`] of [`EntityProjection::apply`].
    pub fn replay(
        &self,
        entity_id: &str,
        upto_version: Option<u64>,
    ) -> Result<EntityProjection, ReplayError> {
        let mut projection = EntityProjection::new(entity_id);
        for event in self.get_events(entity_id) {
            if upto_version.is_some_and(|v| event.version > v) {
                break;
            }
            projection.apply(event)?;
        }
        Ok(projection)
    }

    /// Get all events for an entity
    pub fn get_events(&self, entity_id: &str) -> Vec<&LegalEvent> {
        self.entity_index
            .get(entity_id)
            .map(|indices| {
                indices
                    .iter()
                    .filter_map(|&idx| self.events.get(idx))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Get events for an entity since a specific version
    pub fn get_events_since(&self, entity_id: &str, since_version: u64) -> Vec<&LegalEvent> {
        self.get_events(entity_id)
            .into_iter()
            .filter(|e| e.version >= since_version)
            .collect()
    }

    /// Get events in a time range
    pub fn get_events_in_range(&self, entity_id: &str, start: u64, end: u64) -> Vec<&LegalEvent> {
        self.get_events(entity_id)
            .into_iter()
            .filter(|e| e.timestamp >= start && e.timestamp <= end)
            .collect()
    }

    /// Get total event count
    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// Get event count for specific entity
    pub fn entity_event_count(&self, entity_id: &str) -> usize {
        self.entity_index
            .get(entity_id)
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// Get all entity IDs
    pub fn list_entities(&self) -> Vec<&str> {
        self.entity_index.keys().map(|s| s.as_str()).collect()
    }

    /// Get latest version for entity
    pub fn get_latest_version(&self, entity_id: &str) -> Option<u64> {
        self.next_version
            .get(entity_id)
            .map(|v| v.saturating_sub(1))
    }

    /// Clear all events (use with caution!)
    pub fn clear(&mut self) {
        self.events.clear();
        self.entity_index.clear();
        self.next_version.clear();
    }
}

impl Default for EventStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Type alias for event subscriber callback
type EventSubscriber = Box<dyn Fn(&LegalEvent)>;

/// Identifies a subscription made with [`EventStream::subscribe`] or
/// [`EventStream::subscribe_all`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

/// Event stream for subscribing to events
///
/// # Example
///
/// ```
/// use legalis_core::event_sourcing::{EventStream, EventType, LegalEvent};
/// use std::cell::RefCell;
/// use std::rc::Rc;
///
/// let mut stream = EventStream::new();
/// let seen = Rc::new(RefCell::new(Vec::new()));
/// let sink = Rc::clone(&seen);
/// stream.subscribe("entity-1", move |e| sink.borrow_mut().push(e.version));
///
/// let change = |v: &str| EventType::AttributeChanged {
///     key: "status".to_string(),
///     old_value: None,
///     new_value: v.to_string(),
/// };
/// stream.publish(LegalEvent::new("e0", "entity-1", change("a")));
/// stream.publish(LegalEvent::new("e1", "entity-2", change("b")));
/// stream.publish(LegalEvent::new("e2", "entity-1", change("c")));
/// assert_eq!(*seen.borrow(), vec![0, 1]);
/// ```
pub struct EventStream {
    store: EventStore,
    subscribers: HashMap<String, Vec<EventSubscriber>>,
    subscription_ids: HashMap<String, Vec<SubscriptionId>>,
    all_subscribers: Vec<(SubscriptionId, EventSubscriber)>,
    next_subscription: u64,
}

impl EventStream {
    /// Create a new event stream
    pub fn new() -> Self {
        Self {
            store: EventStore::new(),
            subscribers: HashMap::new(),
            subscription_ids: HashMap::new(),
            all_subscribers: Vec::new(),
            next_subscription: 0,
        }
    }

    fn next_id(&mut self) -> SubscriptionId {
        let id = SubscriptionId(self.next_subscription);
        self.next_subscription += 1;
        id
    }

    /// Calls `callback` with every event published for `entity_id` from now
    /// on, after the event is stored.
    pub fn subscribe(
        &mut self,
        entity_id: impl Into<String>,
        callback: impl Fn(&LegalEvent) + 'static,
    ) -> SubscriptionId {
        let id = self.next_id();
        let entity_id = entity_id.into();
        self.subscribers
            .entry(entity_id.clone())
            .or_default()
            .push(Box::new(callback));
        self.subscription_ids.entry(entity_id).or_default().push(id);
        id
    }

    /// Calls `callback` with every event published from now on, for any
    /// entity.
    pub fn subscribe_all(&mut self, callback: impl Fn(&LegalEvent) + 'static) -> SubscriptionId {
        let id = self.next_id();
        self.all_subscribers.push((id, Box::new(callback)));
        id
    }

    /// Ends a subscription. Returns `false` when `id` is not (or no longer)
    /// subscribed.
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> bool {
        if let Some(pos) = self.all_subscribers.iter().position(|(s, _)| *s == id) {
            drop(self.all_subscribers.remove(pos));
            return true;
        }
        for (entity, ids) in &mut self.subscription_ids {
            if let Some(pos) = ids.iter().position(|s| *s == id) {
                ids.remove(pos);
                if let Some(callbacks) = self.subscribers.get_mut(entity)
                    && pos < callbacks.len()
                {
                    drop(callbacks.remove(pos));
                }
                return true;
            }
        }
        false
    }

    /// The number of active subscriptions.
    #[must_use]
    pub fn subscription_count(&self) -> usize {
        self.all_subscribers.len() + self.subscription_ids.values().map(Vec::len).sum::<usize>()
    }

    /// Publish an event: store it (which assigns its version), then call
    /// the subscribers of its entity and the subscribers of all entities,
    /// in subscription order, with the stored event.
    pub fn publish(&mut self, event: LegalEvent) {
        let stored = self.store.append_and_get(event).clone();
        if let Some(callbacks) = self.subscribers.get(&stored.entity_id) {
            for callback in callbacks {
                callback(&stored);
            }
        }
        for (_, callback) in &self.all_subscribers {
            callback(&stored);
        }
    }

    /// Get the underlying store
    pub fn store(&self) -> &EventStore {
        &self.store
    }

    /// Get event count
    pub fn event_count(&self) -> usize {
        self.store.event_count()
    }
}

impl Default for EventStream {
    fn default() -> Self {
        Self::new()
    }
}

/// Why an event cannot be applied to a projection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReplayError {
    /// The event belongs to another entity.
    #[error("event {event_id} belongs to entity {event_entity}, not {projection_entity}")]
    WrongEntity {
        /// The event.
        event_id: String,
        /// Its entity.
        event_entity: String,
        /// The projection's entity.
        projection_entity: String,
    },
    /// The event's version is not the next one.
    #[error("event {event_id} has version {found}, expected {expected}")]
    OutOfOrder {
        /// The event.
        event_id: String,
        /// The version expected next.
        expected: u64,
        /// The event's version.
        found: u64,
    },
    /// The event contradicts the state (an old value that is not the
    /// current value, a dissolved relationship that does not exist, a
    /// revoked effect that was not granted).
    #[error("event {event_id} contradicts the state: {reason}")]
    Inconsistent {
        /// The event.
        event_id: String,
        /// What it contradicts.
        reason: String,
    },
}

/// The state of an entity rebuilt from its events.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EntityProjection {
    /// The entity.
    pub entity_id: String,
    /// The version of the last applied event (`None` before any event).
    pub version: Option<u64>,
    /// Attributes after the applied events.
    pub attributes: HashMap<String, String>,
    /// Relationship type -> target entities, in order of establishment.
    pub relationships: HashMap<String, Vec<String>>,
    /// Statutes applied, in order.
    pub applied_statutes: Vec<String>,
    /// Effects granted and not revoked, in order of grant.
    pub active_effects: Vec<Effect>,
}

impl EntityProjection {
    /// The state of `entity_id` before any event.
    pub fn new(entity_id: impl Into<String>) -> Self {
        Self {
            entity_id: entity_id.into(),
            version: None,
            attributes: HashMap::new(),
            relationships: HashMap::new(),
            applied_statutes: Vec::new(),
            active_effects: Vec::new(),
        }
    }

    /// Applies one event:
    ///
    /// * `AttributeChanged` sets the attribute; when it names an
    ///   `old_value`, that must be the current value;
    /// * `RelationshipEstablished` adds the target (once);
    ///   `RelationshipDissolved` removes it and must find it;
    /// * `StatuteApplied` records the statute;
    /// * `EffectGranted` adds the effect; `EffectRevoked` removes one equal
    ///   granted effect and must find it;
    /// * `SnapshotCreated` changes nothing but the version.
    ///
    /// The event must belong to this entity and carry the next version.
    /// On error the projection is unchanged.
    ///
    /// # Errors
    ///
    /// [`ReplayError`] as described.
    pub fn apply(&mut self, event: &LegalEvent) -> Result<(), ReplayError> {
        if event.entity_id != self.entity_id {
            return Err(ReplayError::WrongEntity {
                event_id: event.id.clone(),
                event_entity: event.entity_id.clone(),
                projection_entity: self.entity_id.clone(),
            });
        }
        let expected = self.version.map_or(0, |v| v.saturating_add(1));
        if event.version != expected {
            return Err(ReplayError::OutOfOrder {
                event_id: event.id.clone(),
                expected,
                found: event.version,
            });
        }
        let inconsistent = |reason: String| ReplayError::Inconsistent {
            event_id: event.id.clone(),
            reason,
        };
        match &event.event_type {
            EventType::AttributeChanged {
                key,
                old_value,
                new_value,
            } => {
                if let Some(old) = old_value
                    && self.attributes.get(key) != Some(old)
                {
                    return Err(inconsistent(format!(
                        "attribute {key} is {:?}, the event says it was {old:?}",
                        self.attributes.get(key)
                    )));
                }
                self.attributes.insert(key.clone(), new_value.clone());
            }
            EventType::RelationshipEstablished {
                relationship_type,
                target_id,
            } => {
                let targets = self
                    .relationships
                    .entry(relationship_type.clone())
                    .or_default();
                if !targets.contains(target_id) {
                    targets.push(target_id.clone());
                }
            }
            EventType::RelationshipDissolved {
                relationship_type,
                target_id,
            } => {
                let targets = self.relationships.get_mut(relationship_type);
                let pos = targets
                    .as_ref()
                    .and_then(|t| t.iter().position(|x| x == target_id));
                match (targets, pos) {
                    (Some(t), Some(p)) => {
                        t.remove(p);
                        if t.is_empty() {
                            self.relationships.remove(relationship_type);
                        }
                    }
                    _ => {
                        return Err(inconsistent(format!(
                            "no {relationship_type} relationship to {target_id}"
                        )));
                    }
                }
            }
            EventType::StatuteApplied { statute_id } => {
                self.applied_statutes.push(statute_id.clone());
            }
            EventType::EffectGranted { effect } => self.active_effects.push(effect.clone()),
            EventType::EffectRevoked { effect } => {
                let pos = self.active_effects.iter().position(|e| e == effect);
                match pos {
                    Some(p) => {
                        self.active_effects.remove(p);
                    }
                    None => {
                        return Err(inconsistent(format!("effect {effect:?} was not granted")));
                    }
                }
            }
            EventType::SnapshotCreated { .. } => {}
        }
        self.version = Some(event.version);
        Ok(())
    }
}

/// State snapshot for optimization
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StateSnapshot {
    /// Snapshot ID
    pub id: String,
    /// Entity ID
    pub entity_id: String,
    /// Version of last applied event
    pub version: u64,
    /// Timestamp
    pub timestamp: u64,
    /// Attributes at this point
    pub attributes: HashMap<String, String>,
    /// Relationships at this point
    pub relationships: HashMap<String, Vec<String>>,
}

impl StateSnapshot {
    /// Create a new snapshot, timestamped by the system clock (see
    /// [`StateSnapshot::new_at`]).
    pub fn new(id: impl Into<String>, entity_id: impl Into<String>, version: u64) -> Self {
        Self::new_at(id, entity_id, version, current_timestamp())
    }

    /// Create a new snapshot with an explicit timestamp (Unix seconds).
    pub fn new_at(
        id: impl Into<String>,
        entity_id: impl Into<String>,
        version: u64,
        timestamp: u64,
    ) -> Self {
        Self {
            id: id.into(),
            entity_id: entity_id.into(),
            version,
            timestamp,
            attributes: HashMap::new(),
            relationships: HashMap::new(),
        }
    }

    /// Set an attribute
    pub fn set_attribute(&mut self, key: String, value: String) {
        self.attributes.insert(key, value);
    }

    /// Add a relationship
    pub fn add_relationship(&mut self, relationship_type: String, target_id: String) {
        self.relationships
            .entry(relationship_type)
            .or_default()
            .push(target_id);
    }
}

/// Snapshot store for managing snapshots
pub struct SnapshotStore {
    snapshots: HashMap<String, Vec<StateSnapshot>>,
}

impl SnapshotStore {
    /// Create a new snapshot store
    pub fn new() -> Self {
        Self {
            snapshots: HashMap::new(),
        }
    }

    /// Save a snapshot
    pub fn save(&mut self, snapshot: StateSnapshot) {
        self.snapshots
            .entry(snapshot.entity_id.clone())
            .or_default()
            .push(snapshot);
    }

    /// Get latest snapshot for entity
    pub fn get_latest(&self, entity_id: &str) -> Option<&StateSnapshot> {
        self.snapshots.get(entity_id).and_then(|v| v.last())
    }

    /// Get snapshot at or before version
    pub fn get_at_version(&self, entity_id: &str, version: u64) -> Option<&StateSnapshot> {
        self.snapshots
            .get(entity_id)
            .and_then(|snapshots| snapshots.iter().rev().find(|s| s.version <= version))
    }

    /// The latest snapshot taken at or before `timestamp` that covers no
    /// event past `max_version`.
    pub fn get_at_or_before(
        &self,
        entity_id: &str,
        timestamp: u64,
        max_version: Option<u64>,
    ) -> Option<&StateSnapshot> {
        self.snapshots.get(entity_id).and_then(|snapshots| {
            snapshots
                .iter()
                .rev()
                .find(|s| s.timestamp <= timestamp && max_version.is_some_and(|v| s.version <= v))
        })
    }

    /// Get snapshot count for entity
    pub fn snapshot_count(&self, entity_id: &str) -> usize {
        self.snapshots.get(entity_id).map(|v| v.len()).unwrap_or(0)
    }

    /// Prune old snapshots (keep only last N)
    pub fn prune(&mut self, entity_id: &str, keep_last: usize) {
        if let Some(snapshots) = self.snapshots.get_mut(entity_id)
            && snapshots.len() > keep_last
        {
            let to_remove = snapshots.len() - keep_last;
            snapshots.drain(0..to_remove);
        }
    }
}

impl Default for SnapshotStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Helper function to get current timestamp
fn current_timestamp() -> u64 {
    crate::clock::unix_seconds_u64(&crate::clock::SystemClock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EffectType;

    #[test]
    fn test_legal_event_creation() {
        let event = LegalEvent::new(
            "event-001",
            "entity-123",
            EventType::StatuteApplied {
                statute_id: "statute-001".to_string(),
            },
        );

        assert_eq!(event.id, "event-001");
        assert_eq!(event.entity_id, "entity-123");
    }

    #[test]
    fn test_event_store_append() {
        let mut store = EventStore::new();

        let event = LegalEvent::new(
            "event-001",
            "entity-123",
            EventType::AttributeChanged {
                key: "age".to_string(),
                old_value: None,
                new_value: "25".to_string(),
            },
        );

        store.append(event);

        assert_eq!(store.event_count(), 1);
        assert_eq!(store.entity_event_count("entity-123"), 1);
    }

    #[test]
    fn test_event_versioning() {
        let mut store = EventStore::new();

        let event1 = LegalEvent::new(
            "event-001",
            "entity-123",
            EventType::AttributeChanged {
                key: "age".to_string(),
                old_value: None,
                new_value: "25".to_string(),
            },
        );

        let event2 = LegalEvent::new(
            "event-002",
            "entity-123",
            EventType::AttributeChanged {
                key: "age".to_string(),
                old_value: Some("25".to_string()),
                new_value: "26".to_string(),
            },
        );

        store.append(event1);
        store.append(event2);

        let events = store.get_events("entity-123");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].version, 0);
        assert_eq!(events[1].version, 1);
    }

    #[test]
    fn test_get_events_since() {
        let mut store = EventStore::new();

        for i in 0..5 {
            let event = LegalEvent::new(
                format!("event-{}", i),
                "entity-123",
                EventType::AttributeChanged {
                    key: "counter".to_string(),
                    old_value: None,
                    new_value: i.to_string(),
                },
            );
            store.append(event);
        }

        let recent = store.get_events_since("entity-123", 3);
        assert_eq!(recent.len(), 2); // Versions 3 and 4
    }

    #[test]
    fn test_event_stream() {
        let mut stream = EventStream::new();

        let event = LegalEvent::new(
            "event-001",
            "entity-123",
            EventType::EffectGranted {
                effect: Effect::new(EffectType::Grant, "Tax benefit"),
            },
        );

        stream.publish(event);

        assert_eq!(stream.event_count(), 1);
    }

    #[test]
    fn test_state_snapshot() {
        let mut snapshot = StateSnapshot::new("snap-001", "entity-123", 10);

        snapshot.set_attribute("age".to_string(), "30".to_string());
        snapshot.add_relationship("employee_of".to_string(), "company-001".to_string());

        assert_eq!(snapshot.version, 10);
        assert_eq!(snapshot.attributes.len(), 1);
        assert_eq!(snapshot.relationships.len(), 1);
    }

    #[test]
    fn test_snapshot_store() {
        let mut store = SnapshotStore::new();

        let snapshot1 = StateSnapshot::new("snap-001", "entity-123", 5);
        let snapshot2 = StateSnapshot::new("snap-002", "entity-123", 10);

        store.save(snapshot1);
        store.save(snapshot2);

        assert_eq!(store.snapshot_count("entity-123"), 2);

        let latest = store.get_latest("entity-123").unwrap();
        assert_eq!(latest.version, 10);
    }

    #[test]
    fn test_snapshot_at_version() {
        let mut store = SnapshotStore::new();

        let snapshot1 = StateSnapshot::new("snap-001", "entity-123", 5);
        let snapshot2 = StateSnapshot::new("snap-002", "entity-123", 10);

        store.save(snapshot1);
        store.save(snapshot2);

        let snapshot = store.get_at_version("entity-123", 7).unwrap();
        assert_eq!(snapshot.version, 5);
    }

    #[test]
    fn test_snapshot_pruning() {
        let mut store = SnapshotStore::new();

        for i in 0..10 {
            let snapshot = StateSnapshot::new(format!("snap-{}", i), "entity-123", i);
            store.save(snapshot);
        }

        assert_eq!(store.snapshot_count("entity-123"), 10);

        store.prune("entity-123", 5);
        assert_eq!(store.snapshot_count("entity-123"), 5);
    }

    #[test]
    fn test_event_type_display() {
        let event_type = EventType::StatuteApplied {
            statute_id: "statute-001".to_string(),
        };

        assert_eq!(event_type.to_string(), "StatuteApplied(statute-001)");
    }

    fn changed(key: &str, old: Option<&str>, new: &str) -> EventType {
        EventType::AttributeChanged {
            key: key.to_string(),
            old_value: old.map(str::to_string),
            new_value: new.to_string(),
        }
    }

    #[test]
    fn subscribers_get_each_stored_event_once() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let mut stream = EventStream::new();
        let mine = Rc::new(RefCell::new(Vec::new()));
        let all = Rc::new(RefCell::new(Vec::new()));
        let m = Rc::clone(&mine);
        let a = Rc::clone(&all);
        let id = stream.subscribe("e1", move |e| {
            m.borrow_mut().push((e.id.clone(), e.version))
        });
        stream.subscribe_all(move |e| a.borrow_mut().push(e.entity_id.clone()));
        assert_eq!(stream.subscription_count(), 2);
        stream.publish(LegalEvent::new("a", "e1", changed("k", None, "1")));
        stream.publish(LegalEvent::new("b", "e2", changed("k", None, "1")));
        stream.publish(LegalEvent::new("c", "e1", changed("k", Some("1"), "2")));
        // The stored version (1), not the 0 of the unpublished event.
        assert_eq!(
            *mine.borrow(),
            vec![("a".to_string(), 0), ("c".to_string(), 1)]
        );
        assert_eq!(*all.borrow(), vec!["e1", "e2", "e1"]);
        assert!(stream.unsubscribe(id));
        assert!(!stream.unsubscribe(id));
        stream.publish(LegalEvent::new("d", "e1", changed("k", Some("2"), "3")));
        assert_eq!(mine.borrow().len(), 2);
        assert_eq!(all.borrow().len(), 4);
    }

    #[test]
    fn replay_equals_incrementally_applied_state() {
        let grant = Effect::new(EffectType::Grant, "benefit");
        let events = vec![
            changed("status", None, "single"),
            EventType::RelationshipEstablished {
                relationship_type: "employee_of".to_string(),
                target_id: "acme".to_string(),
            },
            changed("status", Some("single"), "married"),
            EventType::StatuteApplied {
                statute_id: "tax-1".to_string(),
            },
            EventType::EffectGranted {
                effect: grant.clone(),
            },
            EventType::RelationshipDissolved {
                relationship_type: "employee_of".to_string(),
                target_id: "acme".to_string(),
            },
            EventType::EffectRevoked {
                effect: grant.clone(),
            },
        ];
        let mut store = EventStore::new();
        let mut incremental = EntityProjection::new("p");
        for (i, t) in events.into_iter().enumerate() {
            let stored = store
                .append_and_get(LegalEvent::new(format!("ev{i}"), "p", t))
                .clone();
            incremental.apply(&stored).expect("apply");
        }
        let replayed = store.replay("p", None).expect("replay");
        assert_eq!(replayed, incremental);
        assert_eq!(replayed.version, Some(6));
        assert_eq!(
            replayed.attributes.get("status").map(String::as_str),
            Some("married")
        );
        assert!(replayed.relationships.is_empty());
        assert!(replayed.active_effects.is_empty());
        assert_eq!(replayed.applied_statutes, vec!["tax-1".to_string()]);
        // Up to version 4: still employed, benefit granted.
        let mid = store.replay("p", Some(4)).expect("replay");
        assert_eq!(mid.version, Some(4));
        assert_eq!(
            mid.relationships.get("employee_of"),
            Some(&vec!["acme".to_string()])
        );
        assert_eq!(mid.active_effects, vec![grant]);
        assert_eq!(store.replay("nobody", None).expect("replay").version, None);
    }

    #[test]
    fn replay_refuses_contradictions() {
        let mut store = EventStore::new();
        store.append(LegalEvent::new("a", "p", changed("status", None, "single")));
        store.append(LegalEvent::new(
            "b",
            "p",
            changed("status", Some("married"), "divorced"),
        ));
        assert!(matches!(
            store.replay("p", None),
            Err(ReplayError::Inconsistent { .. })
        ));
        assert!(store.replay("p", Some(0)).is_ok());
        let mut proj = EntityProjection::new("p");
        let wrong = LegalEvent::new("x", "q", changed("k", None, "v"));
        assert!(matches!(
            proj.apply(&wrong),
            Err(ReplayError::WrongEntity { .. })
        ));
        let late = LegalEvent::new("y", "p", changed("k", None, "v")).with_version(3);
        assert!(matches!(
            proj.apply(&late),
            Err(ReplayError::OutOfOrder { .. })
        ));
        let revoke = LegalEvent::new(
            "z",
            "p",
            EventType::EffectRevoked {
                effect: Effect::new(EffectType::Grant, "never granted"),
            },
        );
        assert!(matches!(
            proj.apply(&revoke),
            Err(ReplayError::Inconsistent { .. })
        ));
        assert_eq!(proj, EntityProjection::new("p"));
    }

    #[test]
    fn test_list_entities() {
        let mut store = EventStore::new();

        let event1 = LegalEvent::new(
            "e1",
            "entity-001",
            EventType::SnapshotCreated {
                snapshot_id: "s1".to_string(),
            },
        );
        let event2 = LegalEvent::new(
            "e2",
            "entity-002",
            EventType::SnapshotCreated {
                snapshot_id: "s2".to_string(),
            },
        );

        store.append(event1);
        store.append(event2);

        let entities = store.list_entities();
        assert_eq!(entities.len(), 2);
    }
}
