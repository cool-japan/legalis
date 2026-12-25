//! In-memory storage backend.

use crate::storage::{AuditStorage, ChainScope};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// In-memory audit storage.
#[derive(Clone)]
pub struct MemoryStorage {
    records: Arc<RwLock<Vec<AuditRecord>>>,
    last_hash: Arc<RwLock<Option<String>>>,
}

impl MemoryStorage {
    /// Creates a new in-memory storage.
    pub fn new() -> Self {
        Self {
            records: Arc::new(RwLock::new(Vec::new())),
            last_hash: Arc::new(RwLock::new(None)),
        }
    }
}

impl Default for MemoryStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditStorage for MemoryStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        let mut records = self.records.write().map_err(|e| {
            AuditError::StorageError(format!("Failed to acquire write lock: {}", e))
        })?;
        records.push(record);
        Ok(())
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        records
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or(AuditError::RecordNotFound(id))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        Ok(records.clone())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        Ok(records
            .iter()
            .filter(|r| r.statute_id == statute_id)
            .cloned()
            .collect())
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        Ok(records
            .iter()
            .filter(|r| r.subject_id == subject_id)
            .cloned()
            .collect())
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        Ok(records
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        let records = self
            .records
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire read lock: {}", e)))?;
        Ok(records.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        let hash = self
            .last_hash
            .read()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire hash lock: {}", e)))?;
        Ok(hash.clone())
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        let mut last_hash = self
            .last_hash
            .write()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire hash lock: {}", e)))?;
        *last_hash = hash;
        Ok(())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        // Both locks are held for the whole step (records first, as in
        // every other method that takes both), so two clones of this
        // storage appending at once cannot link onto the same head.
        let mut records = self.records.write().map_err(|e| {
            AuditError::StorageError(format!("Failed to acquire write lock: {}", e))
        })?;
        let mut last_hash = self
            .last_hash
            .write()
            .map_err(|e| AuditError::StorageError(format!("Failed to acquire hash lock: {}", e)))?;
        let mut record = record;
        record.try_relink(last_hash.clone())?;
        *last_hash = Some(record.record_hash.clone());
        records.push(record.clone());
        Ok(record)
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        let mut records = self.records.write().map_err(|e| {
            AuditError::StorageError(format!("Failed to acquire write lock: {}", e))
        })?;
        let mut record = record;
        record.try_relink(scope.head(records.iter().rev())?)?;
        records.push(record.clone());
        Ok(record)
    }

    fn remove(&mut self, id: Uuid) -> AuditResult<bool> {
        let mut records = self.records.write().map_err(|e| {
            AuditError::StorageError(format!("Failed to acquire write lock: {}", e))
        })?;
        let before = records.len();
        records.retain(|r| r.id != id);
        Ok(records.len() != before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn record(n: usize) -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".into(),
            },
            format!("statute-{n}"),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "ok".into(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn concurrent_appends_through_clones_form_one_chain() {
        let storage = MemoryStorage::new();
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let mut s = storage.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        s.append_linked(record(t * 100 + i)).expect("append");
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().expect("join");
        }
        let all = storage.get_all().expect("all");
        assert_eq!(all.len(), 200);
        let report = crate::chain::verify_chain(&all).expect("one chain");
        assert_eq!(
            report.head,
            storage.get_last_hash().expect("head"),
            "head is the last record"
        );
    }
}
