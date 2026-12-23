//! Digital Twin Modeling for Legal Entities
//!
//! This module provides digital twin functionality for modeling legal entities
//! and their evolution over time, enabling real-time synchronization and scenario simulation.

pub mod effects;

use crate::Effect;
pub use effects::{EffectApplyError, apply_effect_to_state, revert_effect_on_state};
use std::collections::HashMap;

/// Digital twin representing a legal entity
///
/// # State history
///
/// Every state has a validity interval: it is in force from the time it was
/// set until the next state replaces it, and the current state is in force
/// from `current_since` on. [`LegalDigitalTwin::get_state_at`] answers with
/// the state in force at a time, which is the current state for any time at
/// or after the last change. Times before the twin's first recorded state
/// have no state.
///
/// # Example
///
/// ```
/// use legalis_core::digital_twin::{LegalDigitalTwin, EntityState};
///
/// let mut twin = LegalDigitalTwin::new("entity-001", "Individual");
///
/// let mut state = EntityState::new();
/// state.set_attribute("age".to_string(), "30".to_string());
/// state.set_attribute("income".to_string(), "45000".to_string());
///
/// twin.update_state(state);
///
/// assert_eq!(twin.get_current_state().get_attribute("age"), Some(&"30".to_string()));
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "TwinRepr"))]
pub struct LegalDigitalTwin {
    /// Unique identifier for the digital twin
    pub id: String,
    /// Type of entity (Individual, Corporation, Government, etc.)
    pub entity_type: String,
    /// Current state of the entity
    current_state: EntityState,
    /// Past states as (valid_from, state), oldest first; the state at index
    /// `i` was in force until the `valid_from` of index `i + 1`, the last
    /// one until `current_since`.
    state_history: Vec<(u64, EntityState)>,
    /// When the current state came into force.
    current_since: u64,
    /// 2: `state_history` holds (valid_from, state). 1 (0.1.6, read only):
    /// it held (time of replacement, replaced state).
    history_version: u32,
    /// Applied effects history
    effect_history: Vec<AppliedEffect>,
    /// Metadata
    metadata: HashMap<String, String>,
}

/// Serialized form of a twin; reads both history versions.
#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
struct TwinRepr {
    id: String,
    entity_type: String,
    current_state: EntityState,
    state_history: Vec<(u64, EntityState)>,
    #[serde(default)]
    current_since: Option<u64>,
    #[serde(default = "legacy_history_version")]
    history_version: u32,
    effect_history: Vec<AppliedEffect>,
    metadata: HashMap<String, String>,
}

#[cfg(feature = "serde")]
fn legacy_history_version() -> u32 {
    1
}

#[cfg(feature = "serde")]
impl From<TwinRepr> for LegalDigitalTwin {
    fn from(repr: TwinRepr) -> Self {
        let TwinRepr {
            id,
            entity_type,
            current_state,
            mut state_history,
            current_since,
            history_version,
            effect_history,
            metadata,
        } = repr;
        let current_since = if history_version >= HISTORY_VERSION {
            current_since.unwrap_or(current_state.timestamp)
        } else {
            // 0.1.6 stored (time of replacement, replaced state): each state
            // was in force from the previous replacement until its own.
            let mut previous: Option<u64> = None;
            let mut converted = Vec::with_capacity(state_history.len());
            for (replaced_at, state) in state_history.drain(..) {
                let valid_from = previous.unwrap_or_else(|| state.timestamp.min(replaced_at));
                converted.push((valid_from, state));
                previous = Some(replaced_at);
            }
            state_history = converted;
            previous.unwrap_or(current_state.timestamp)
        };
        Self {
            id,
            entity_type,
            current_state,
            state_history,
            current_since,
            history_version: HISTORY_VERSION,
            effect_history,
            metadata,
        }
    }
}

const HISTORY_VERSION: u32 = 2;

/// Why a twin could not be updated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TwinError {
    /// An effect could not be applied.
    #[error("effect not applied: {0}")]
    Effect(#[from] EffectApplyError),
    /// The update is dated before the current state came into force.
    #[error("update at {given} is before the current state, in force since {current_since}")]
    TimeRegression {
        /// When the current state came into force.
        current_since: u64,
        /// The time given.
        given: u64,
    },
}

impl LegalDigitalTwin {
    /// Create a new digital twin (its empty state is in force from now)
    pub fn new(id: impl Into<String>, entity_type: impl Into<String>) -> Self {
        Self::new_at(id, entity_type, current_timestamp())
    }

    /// Creates a twin whose empty state is in force from `timestamp`
    /// (seconds since the Unix epoch).
    pub fn new_at(id: impl Into<String>, entity_type: impl Into<String>, timestamp: u64) -> Self {
        let mut current_state = EntityState::new();
        current_state.timestamp = timestamp;
        Self {
            id: id.into(),
            entity_type: entity_type.into(),
            current_state,
            state_history: Vec::new(),
            current_since: timestamp,
            history_version: HISTORY_VERSION,
            effect_history: Vec::new(),
            metadata: HashMap::new(),
        }
    }

    /// Update the current state; it is in force from now (or from the time
    /// the previous state came into force, if the wall clock is behind it).
    pub fn update_state(&mut self, state: EntityState) {
        let timestamp = current_timestamp().max(self.current_since);
        // `timestamp >= current_since`, so this cannot fail.
        let _ = self.update_state_at(state, timestamp);
    }

    /// Replaces the current state by `state`, in force from `timestamp`.
    ///
    /// # Errors
    ///
    /// [`TwinError::TimeRegression`] when `timestamp` is before the time the
    /// current state came into force; nothing changes.
    pub fn update_state_at(&mut self, state: EntityState, timestamp: u64) -> Result<(), TwinError> {
        if timestamp < self.current_since {
            return Err(TwinError::TimeRegression {
                current_since: self.current_since,
                given: timestamp,
            });
        }
        let previous = std::mem::replace(&mut self.current_state, state);
        self.state_history.push((self.current_since, previous));
        self.current_since = timestamp;
        Ok(())
    }

    /// Get the current state
    pub fn get_current_state(&self) -> &EntityState {
        &self.current_state
    }

    /// When the current state came into force.
    pub fn current_since(&self) -> u64 {
        self.current_since
    }

    /// The state in force at `timestamp`: the current state from
    /// [`Self::current_since`] on, otherwise the state whose validity
    /// interval contains the time. `None` before the oldest state kept
    /// (history can be pruned).
    pub fn get_state_at(&self, timestamp: u64) -> Option<&EntityState> {
        if timestamp >= self.current_since {
            return Some(&self.current_state);
        }
        // Entries are sorted by valid_from; the last one at or before the
        // time is in force (it ends at the next entry or at current_since).
        let index = self
            .state_history
            .partition_point(|(valid_from, _)| *valid_from <= timestamp);
        index
            .checked_sub(1)
            .and_then(|i| self.state_history.get(i))
            .map(|(_, state)| state)
    }

    /// Applies an effect to the current state (see [`effects`] for what each
    /// effect type does) and records it. The effect is in force from now.
    ///
    /// # Errors
    ///
    /// [`TwinError::Effect`] when the effect cannot be applied; the twin is
    /// unchanged.
    pub fn try_apply_effect(
        &mut self,
        statute_id: String,
        effect: Effect,
    ) -> Result<(), TwinError> {
        let timestamp = current_timestamp().max(self.current_since);
        self.try_apply_effect_at(statute_id, effect, timestamp)
    }

    /// [`Self::try_apply_effect`] at an explicit time.
    ///
    /// # Errors
    ///
    /// As [`Self::try_apply_effect`], and [`TwinError::TimeRegression`].
    pub fn try_apply_effect_at(
        &mut self,
        statute_id: String,
        effect: Effect,
        timestamp: u64,
    ) -> Result<(), TwinError> {
        if timestamp < self.current_since {
            return Err(TwinError::TimeRegression {
                current_since: self.current_since,
                given: timestamp,
            });
        }
        let mut next = self.current_state.clone();
        apply_effect_to_state(&mut next, &effect)?;
        next.timestamp = timestamp;
        self.update_state_at(next, timestamp)?;
        self.effect_history.push(AppliedEffect {
            timestamp,
            statute_id,
            effect,
        });
        Ok(())
    }

    /// Applies an effect to the digital twin.
    ///
    /// An effect that cannot be applied is dropped without a trace, because
    /// this signature has no way to report it. Use
    /// [`Self::try_apply_effect`].
    #[deprecated(
        since = "0.1.7",
        note = "errors are discarded; use `try_apply_effect`, which reports why an effect was not applied"
    )]
    pub fn apply_effect(&mut self, statute_id: String, effect: Effect) {
        let _ = self.try_apply_effect(statute_id, effect);
    }

    /// Get all applied effects
    pub fn get_effect_history(&self) -> &[AppliedEffect] {
        &self.effect_history
    }

    /// Get effects applied in a time range
    pub fn get_effects_in_range(&self, start: u64, end: u64) -> Vec<&AppliedEffect> {
        self.effect_history
            .iter()
            .filter(|e| e.timestamp >= start && e.timestamp <= end)
            .collect()
    }

    /// Set metadata
    pub fn set_metadata(&mut self, key: String, value: String) {
        self.metadata.insert(key, value);
    }

    /// Get metadata
    pub fn get_metadata(&self, key: &str) -> Option<&String> {
        self.metadata.get(key)
    }

    /// Get state history length
    pub fn history_length(&self) -> usize {
        self.state_history.len()
    }

    /// Clear old history (keep only last N entries)
    pub fn prune_history(&mut self, keep_last: usize) {
        if self.state_history.len() > keep_last {
            let to_remove = self.state_history.len() - keep_last;
            self.state_history.drain(0..to_remove);
        }
    }
}

/// State of a legal entity at a point in time
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EntityState {
    /// Attributes (key -> value)
    attributes: HashMap<String, String>,
    /// Relationships to other entities
    relationships: HashMap<String, Vec<String>>,
    /// Timestamp when state was recorded
    pub timestamp: u64,
}

impl EntityState {
    /// Create a new entity state, timestamped by the system clock (see
    /// [`EntityState::new_at`]).
    pub fn new() -> Self {
        Self::new_at(current_timestamp())
    }

    /// Create a new entity state recorded at `timestamp` (Unix seconds).
    pub fn new_at(timestamp: u64) -> Self {
        Self {
            attributes: HashMap::new(),
            relationships: HashMap::new(),
            timestamp,
        }
    }

    /// Set an attribute
    pub fn set_attribute(&mut self, key: String, value: String) {
        self.attributes.insert(key, value);
    }

    /// Get an attribute
    pub fn get_attribute(&self, key: &str) -> Option<&String> {
        self.attributes.get(key)
    }

    /// Removes an attribute, returning its value.
    pub fn remove_attribute(&mut self, key: &str) -> Option<String> {
        self.attributes.remove(key)
    }

    /// Removes one relationship to `target_id`; true when it existed. A type
    /// without targets left is removed.
    pub fn remove_relationship(&mut self, relationship_type: &str, target_id: &str) -> bool {
        let Some(targets) = self.relationships.get_mut(relationship_type) else {
            return false;
        };
        let Some(position) = targets.iter().position(|t| t == target_id) else {
            return false;
        };
        targets.remove(position);
        if targets.is_empty() {
            self.relationships.remove(relationship_type);
        }
        true
    }

    /// Add a relationship
    pub fn add_relationship(&mut self, relationship_type: String, target_id: String) {
        self.relationships
            .entry(relationship_type)
            .or_default()
            .push(target_id);
    }

    /// Get relationships of a type
    pub fn get_relationships(&self, relationship_type: &str) -> Option<&Vec<String>> {
        self.relationships.get(relationship_type)
    }

    /// Get all attributes
    pub fn all_attributes(&self) -> &HashMap<String, String> {
        &self.attributes
    }

    /// Get all relationships
    pub fn all_relationships(&self) -> &HashMap<String, Vec<String>> {
        &self.relationships
    }
}

impl Default for EntityState {
    fn default() -> Self {
        Self::new()
    }
}

/// An effect that has been applied to a digital twin
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AppliedEffect {
    /// Timestamp when effect was applied
    pub timestamp: u64,
    /// ID of the statute that caused this effect
    pub statute_id: String,
    /// The effect that was applied
    pub effect: Effect,
}

/// Registry for managing multiple digital twins
///
/// # Example
///
/// ```
/// use legalis_core::digital_twin::{DigitalTwinRegistry, LegalDigitalTwin};
///
/// let mut registry = DigitalTwinRegistry::new();
///
/// let twin1 = LegalDigitalTwin::new("entity-001", "Individual");
/// let twin2 = LegalDigitalTwin::new("entity-002", "Corporation");
///
/// registry.register(twin1);
/// registry.register(twin2);
///
/// assert_eq!(registry.len(), 2);
/// assert!(registry.get("entity-001").is_some());
/// ```
pub struct DigitalTwinRegistry {
    twins: HashMap<String, LegalDigitalTwin>,
}

impl DigitalTwinRegistry {
    /// Create a new registry
    pub fn new() -> Self {
        Self {
            twins: HashMap::new(),
        }
    }

    /// Register a digital twin
    pub fn register(&mut self, twin: LegalDigitalTwin) -> Result<(), RegistryError> {
        if self.twins.contains_key(&twin.id) {
            return Err(RegistryError::DuplicateId(twin.id.clone()));
        }
        self.twins.insert(twin.id.clone(), twin);
        Ok(())
    }

    /// Get a digital twin by ID
    pub fn get(&self, id: &str) -> Option<&LegalDigitalTwin> {
        self.twins.get(id)
    }

    /// Get a mutable reference to a digital twin
    pub fn get_mut(&mut self, id: &str) -> Option<&mut LegalDigitalTwin> {
        self.twins.get_mut(id)
    }

    /// Remove a digital twin
    pub fn unregister(&mut self, id: &str) -> Option<LegalDigitalTwin> {
        self.twins.remove(id)
    }

    /// Get all twin IDs
    pub fn list_ids(&self) -> Vec<&str> {
        self.twins.keys().map(|s| s.as_str()).collect()
    }

    /// Get number of registered twins
    pub fn len(&self) -> usize {
        self.twins.len()
    }

    /// Check if registry is empty
    pub fn is_empty(&self) -> bool {
        self.twins.is_empty()
    }

    /// Find twins by entity type
    pub fn find_by_type(&self, entity_type: &str) -> Vec<&LegalDigitalTwin> {
        self.twins
            .values()
            .filter(|twin| twin.entity_type == entity_type)
            .collect()
    }

    /// Synchronize state from one twin to another
    pub fn sync_state(&mut self, source_id: &str, target_id: &str) -> Result<(), RegistryError> {
        let source_state = self
            .get(source_id)
            .ok_or_else(|| RegistryError::TwinNotFound(source_id.to_string()))?
            .get_current_state()
            .clone();

        let target = self
            .get_mut(target_id)
            .ok_or_else(|| RegistryError::TwinNotFound(target_id.to_string()))?;

        target.update_state(source_state);
        Ok(())
    }
}

impl Default for DigitalTwinRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Twin synchronization event
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SyncEvent {
    /// Source twin ID
    pub source_id: String,
    /// Target twin ID
    pub target_id: String,
    /// Fields that were synchronized
    pub synced_fields: Vec<String>,
    /// Timestamp of sync
    pub timestamp: u64,
}

/// Digital twin synchronizer for real-time updates
///
/// # Example
///
/// ```
/// use legalis_core::digital_twin::{TwinSynchronizer, LegalDigitalTwin, EntityState};
///
/// let mut synchronizer = TwinSynchronizer::new();
///
/// let mut twin1 = LegalDigitalTwin::new("source", "Individual");
/// let mut twin2 = LegalDigitalTwin::new("target", "Individual");
///
/// let mut state = EntityState::new();
/// state.set_attribute("status".to_string(), "active".to_string());
/// twin1.update_state(state);
///
/// synchronizer.add_twin(twin1);
/// synchronizer.add_twin(twin2);
/// synchronizer.link("source", "target");
///
/// assert!(synchronizer.are_linked("source", "target"));
/// ```
pub struct TwinSynchronizer {
    twins: HashMap<String, LegalDigitalTwin>,
    links: HashMap<String, Vec<String>>,
    sync_history: Vec<SyncEvent>,
}

impl TwinSynchronizer {
    /// Create a new synchronizer
    pub fn new() -> Self {
        Self {
            twins: HashMap::new(),
            links: HashMap::new(),
            sync_history: Vec::new(),
        }
    }

    /// Add a twin to the synchronizer
    pub fn add_twin(&mut self, twin: LegalDigitalTwin) {
        self.twins.insert(twin.id.clone(), twin);
    }

    /// Link two twins for synchronization
    pub fn link(&mut self, source_id: &str, target_id: &str) {
        self.links
            .entry(source_id.to_string())
            .or_default()
            .push(target_id.to_string());
    }

    /// Unlink two twins
    pub fn unlink(&mut self, source_id: &str, target_id: &str) {
        if let Some(targets) = self.links.get_mut(source_id) {
            targets.retain(|id| id != target_id);
        }
    }

    /// Check if two twins are linked
    pub fn are_linked(&self, source_id: &str, target_id: &str) -> bool {
        self.links
            .get(source_id)
            .map(|targets| targets.contains(&target_id.to_string()))
            .unwrap_or(false)
    }

    /// Synchronize state from source to all linked targets, at the system
    /// clock's time (see [`TwinSynchronizer::sync_at`]).
    pub fn sync(&mut self, source_id: &str) -> Result<usize, RegistryError> {
        self.sync_at(source_id, current_timestamp())
    }

    /// Synchronize state from source to all linked targets at `timestamp`
    /// (Unix seconds): each target's new state is in force from
    /// `timestamp`, or from the time its current state came into force if
    /// that is later.
    pub fn sync_at(&mut self, source_id: &str, timestamp: u64) -> Result<usize, RegistryError> {
        let source_state = self
            .twins
            .get(source_id)
            .ok_or_else(|| RegistryError::TwinNotFound(source_id.to_string()))?
            .get_current_state()
            .clone();

        let targets = self.links.get(source_id).cloned().unwrap_or_default();

        let mut synced_count = 0;

        for target_id in &targets {
            if let Some(target) = self.twins.get_mut(target_id) {
                let at = timestamp.max(target.current_since());
                // `at >= current_since`, so this cannot fail.
                let _ = target.update_state_at(source_state.clone(), at);

                let event = SyncEvent {
                    source_id: source_id.to_string(),
                    target_id: target_id.clone(),
                    synced_fields: source_state.all_attributes().keys().cloned().collect(),
                    timestamp: at,
                };
                self.sync_history.push(event);

                synced_count += 1;
            }
        }

        Ok(synced_count)
    }

    /// Get sync history
    pub fn get_sync_history(&self) -> &[SyncEvent] {
        &self.sync_history
    }

    /// Get a twin by ID
    pub fn get_twin(&self, id: &str) -> Option<&LegalDigitalTwin> {
        self.twins.get(id)
    }

    /// Get number of twins
    pub fn twin_count(&self) -> usize {
        self.twins.len()
    }
}

impl Default for TwinSynchronizer {
    fn default() -> Self {
        Self::new()
    }
}

/// Helper function to get current timestamp
fn current_timestamp() -> u64 {
    crate::clock::unix_seconds_u64(&crate::clock::SystemClock)
}

/// Registry errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegistryError {
    #[error("Duplicate twin ID: {0}")]
    DuplicateId(String),

    #[error("Twin not found: {0}")]
    TwinNotFound(String),

    #[error("Synchronization failed: {0}")]
    SyncFailed(String),
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod inline_tests {
    use super::*;

    #[test]
    fn test_digital_twin_creation() {
        let twin = LegalDigitalTwin::new("entity-001", "Individual");
        assert_eq!(twin.id, "entity-001");
        assert_eq!(twin.entity_type, "Individual");
    }

    #[test]
    fn test_state_update() {
        let mut twin = LegalDigitalTwin::new("entity-001", "Individual");

        let mut state = EntityState::new();
        state.set_attribute("age".to_string(), "30".to_string());

        twin.update_state(state);

        assert_eq!(
            twin.get_current_state().get_attribute("age"),
            Some(&"30".to_string())
        );
        assert_eq!(twin.history_length(), 1);
    }

    #[test]
    fn test_effect_application() {
        let mut twin = LegalDigitalTwin::new("entity-001", "Individual");

        let effect = Effect::new(crate::EffectType::Grant, "Tax benefit");
        twin.try_apply_effect("statute-001".to_string(), effect)
            .unwrap();

        assert_eq!(twin.get_effect_history().len(), 1);
        assert_eq!(twin.get_effect_history()[0].statute_id, "statute-001");
    }

    #[test]
    fn test_registry() {
        let mut registry = DigitalTwinRegistry::new();

        let twin1 = LegalDigitalTwin::new("entity-001", "Individual");
        let twin2 = LegalDigitalTwin::new("entity-002", "Corporation");

        assert!(registry.register(twin1).is_ok());
        assert!(registry.register(twin2).is_ok());

        assert_eq!(registry.len(), 2);
        assert!(registry.get("entity-001").is_some());
    }

    #[test]
    fn test_find_by_type() {
        let mut registry = DigitalTwinRegistry::new();

        registry
            .register(LegalDigitalTwin::new("e1", "Individual"))
            .unwrap();
        registry
            .register(LegalDigitalTwin::new("e2", "Individual"))
            .unwrap();
        registry
            .register(LegalDigitalTwin::new("e3", "Corporation"))
            .unwrap();

        let individuals = registry.find_by_type("Individual");
        assert_eq!(individuals.len(), 2);
    }

    #[test]
    fn test_synchronizer() {
        let mut synchronizer = TwinSynchronizer::new();

        let mut twin1 = LegalDigitalTwin::new("source", "Individual");
        let twin2 = LegalDigitalTwin::new("target", "Individual");

        let mut state = EntityState::new();
        state.set_attribute("status".to_string(), "active".to_string());
        twin1.update_state(state);

        synchronizer.add_twin(twin1);
        synchronizer.add_twin(twin2);
        synchronizer.link("source", "target");

        assert!(synchronizer.are_linked("source", "target"));

        let synced = synchronizer.sync("source").unwrap();
        assert_eq!(synced, 1);
    }

    #[test]
    fn test_history_pruning() {
        let mut twin = LegalDigitalTwin::new("entity-001", "Individual");

        for i in 0..10 {
            let mut state = EntityState::new();
            state.set_attribute("counter".to_string(), i.to_string());
            twin.update_state(state);
        }

        assert_eq!(twin.history_length(), 10);

        twin.prune_history(5);
        assert_eq!(twin.history_length(), 5);
    }

    #[test]
    fn test_entity_state_relationships() {
        let mut state = EntityState::new();

        state.add_relationship("employee_of".to_string(), "company-001".to_string());
        state.add_relationship("employee_of".to_string(), "company-002".to_string());

        let relationships = state.get_relationships("employee_of").unwrap();
        assert_eq!(relationships.len(), 2);
    }
}
