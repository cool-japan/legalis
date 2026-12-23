//! Statute stores that transactions are applied to, and the undo log that
//! makes a commit atomic.

use super::Operation;
use crate::{Statute, StatuteRegistry};
use std::collections::{BTreeMap, HashMap};

/// Why a store refused an operation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// No statute with this id.
    #[error("no statute with id {0}")]
    NotFound(String),
    /// A statute with this id is already stored.
    #[error("a statute with id {0} already exists")]
    AlreadyExists(String),
    /// The stored statute is not the one the operation expected.
    #[error("conflict on statute {id}: {reason}")]
    Conflict {
        /// The statute id.
        id: String,
        /// What did not match.
        reason: String,
    },
    /// The store itself failed (I/O, a remote back end).
    #[error("store failure: {0}")]
    Backend(String),
}

/// Whether two statutes are equal in every field. (`Statute` has no
/// `PartialEq`; the destructuring makes a new field a compile error here.)
pub(crate) fn same_statute(a: &Statute, b: &Statute) -> bool {
    let Statute {
        id,
        title,
        preconditions,
        effect,
        discretion_logic,
        temporal_validity,
        version,
        jurisdiction,
        derives_from,
        applies_to,
        exceptions,
    } = a;
    *id == b.id
        && *title == b.title
        && *preconditions == b.preconditions
        && *effect == b.effect
        && *discretion_logic == b.discretion_logic
        && *temporal_validity == b.temporal_validity
        && *version == b.version
        && *jurisdiction == b.jurisdiction
        && *derives_from == b.derives_from
        && *applies_to == b.applies_to
        && *exceptions == b.exceptions
}

/// A statute taken out of a store, with what is needed to put it back
/// exactly where it was.
#[derive(Debug, Clone)]
pub struct RemovedStatute {
    /// The statute.
    pub statute: Statute,
    /// Its position, for stores that keep an order (`None` otherwise).
    pub position: Option<usize>,
}

/// A store of statutes keyed by id, which [`super::Transaction::commit_to`]
/// changes atomically.
///
/// Implementations must make each method all-or-nothing: on `Err` the store
/// is unchanged.
pub trait StatuteStore {
    /// The statute with this id.
    fn get_statute(&self, id: &str) -> Option<Statute>;

    /// Adds a statute whose id is not stored yet.
    ///
    /// # Errors
    ///
    /// [`StoreError::AlreadyExists`] if the id is taken.
    fn insert_statute(&mut self, statute: Statute) -> Result<(), StoreError>;

    /// Replaces the stored statute with the same id and returns it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the id is not stored.
    fn replace_statute(&mut self, statute: Statute) -> Result<Statute, StoreError>;

    /// Removes the statute with this id.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the id is not stored.
    fn remove_statute(&mut self, id: &str) -> Result<RemovedStatute, StoreError>;

    /// Puts back a statute returned by [`StatuteStore::remove_statute`], at
    /// its old position where the store keeps an order.
    ///
    /// # Errors
    ///
    /// [`StoreError::AlreadyExists`] if the id was taken in the meantime.
    fn restore_statute(&mut self, removed: RemovedStatute) -> Result<(), StoreError>;
}

impl StatuteStore for StatuteRegistry {
    fn get_statute(&self, id: &str) -> Option<Statute> {
        self.get(id).cloned()
    }

    fn insert_statute(&mut self, statute: Statute) -> Result<(), StoreError> {
        if self.get(&statute.id).is_some() {
            return Err(StoreError::AlreadyExists(statute.id));
        }
        self.add(statute);
        Ok(())
    }

    fn replace_statute(&mut self, statute: Statute) -> Result<Statute, StoreError> {
        match self.get_mut(&statute.id) {
            Some(slot) => Ok(std::mem::replace(slot, statute)),
            None => Err(StoreError::NotFound(statute.id)),
        }
    }

    fn remove_statute(&mut self, id: &str) -> Result<RemovedStatute, StoreError> {
        let position = self
            .statutes
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        let statute = self.statutes.remove(position);
        Ok(RemovedStatute {
            statute,
            position: Some(position),
        })
    }

    fn restore_statute(&mut self, removed: RemovedStatute) -> Result<(), StoreError> {
        if self.get(&removed.statute.id).is_some() {
            return Err(StoreError::AlreadyExists(removed.statute.id));
        }
        let at = removed
            .position
            .map_or(self.statutes.len(), |p| p.min(self.statutes.len()));
        self.statutes.insert(at, removed.statute);
        Ok(())
    }
}

macro_rules! map_store {
    ($map:ty) => {
        impl StatuteStore for $map {
            fn get_statute(&self, id: &str) -> Option<Statute> {
                self.get(id).cloned()
            }

            fn insert_statute(&mut self, statute: Statute) -> Result<(), StoreError> {
                if self.contains_key(&statute.id) {
                    return Err(StoreError::AlreadyExists(statute.id));
                }
                self.insert(statute.id.clone(), statute);
                Ok(())
            }

            fn replace_statute(&mut self, statute: Statute) -> Result<Statute, StoreError> {
                match self.get_mut(&statute.id) {
                    Some(slot) => Ok(std::mem::replace(slot, statute)),
                    None => Err(StoreError::NotFound(statute.id)),
                }
            }

            fn remove_statute(&mut self, id: &str) -> Result<RemovedStatute, StoreError> {
                self.remove(id)
                    .map(|statute| RemovedStatute {
                        statute,
                        position: None,
                    })
                    .ok_or_else(|| StoreError::NotFound(id.to_string()))
            }

            fn restore_statute(&mut self, removed: RemovedStatute) -> Result<(), StoreError> {
                self.insert_statute(removed.statute)
            }
        }
    };
}

map_store!(HashMap<String, Statute>);
map_store!(BTreeMap<String, Statute>);

/// How to undo one applied step.
#[derive(Debug, Clone)]
pub(crate) enum Undo {
    /// Remove the statute that was inserted.
    Remove(String),
    /// Put back the statute that was replaced.
    Replace(Statute),
    /// Put back the statute that was removed.
    Restore(RemovedStatute),
}

impl Undo {
    pub(crate) fn apply<S: StatuteStore + ?Sized>(self, store: &mut S) -> Result<(), StoreError> {
        match self {
            Undo::Remove(id) => store.remove_statute(&id).map(|_| ()),
            Undo::Replace(old) => store.replace_statute(old).map(|_| ()),
            Undo::Restore(removed) => store.restore_statute(removed),
        }
    }
}

/// Undoes `log` in reverse order. Returns the first failure, after trying
/// every step.
pub(crate) fn undo_all<S: StatuteStore + ?Sized>(
    store: &mut S,
    log: Vec<Undo>,
) -> Result<(), StoreError> {
    let mut first_error = None;
    for step in log.into_iter().rev() {
        if let Err(e) = step.apply(store) {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Applies one operation, appending its undo steps to `log`. On `Err` the
/// steps of this operation that did succeed are in `log` too.
pub(crate) fn apply_operation<S: StatuteStore + ?Sized>(
    store: &mut S,
    operation: &Operation,
    log: &mut Vec<Undo>,
) -> Result<(), StoreError> {
    match operation {
        Operation::AddStatute(statute) => {
            store.insert_statute(statute.clone())?;
            log.push(Undo::Remove(statute.id.clone()));
        }
        Operation::UpdateStatute { old, new } => {
            let current = store
                .get_statute(&old.id)
                .ok_or_else(|| StoreError::NotFound(old.id.clone()))?;
            if !same_statute(&current, old) {
                return Err(StoreError::Conflict {
                    id: old.id.clone(),
                    reason: "the stored statute differs from the expected old version".to_string(),
                });
            }
            if new.id == old.id {
                let replaced = store.replace_statute(new.clone())?;
                log.push(Undo::Replace(replaced));
            } else {
                if store.get_statute(&new.id).is_some() {
                    return Err(StoreError::AlreadyExists(new.id.clone()));
                }
                let removed = store.remove_statute(&old.id)?;
                log.push(Undo::Restore(removed));
                store.insert_statute(new.clone())?;
                log.push(Undo::Remove(new.id.clone()));
            }
        }
        Operation::RemoveStatute(id) => {
            let removed = store.remove_statute(id)?;
            log.push(Undo::Restore(removed));
        }
        Operation::ModifyEffect {
            statute_id,
            new_effect,
        } => {
            let mut statute = store
                .get_statute(statute_id)
                .ok_or_else(|| StoreError::NotFound(statute_id.clone()))?;
            statute.effect = new_effect.clone();
            let replaced = store.replace_statute(statute)?;
            log.push(Undo::Replace(replaced));
        }
    }
    Ok(())
}
