//! Encrypted storage wrapper that encrypts records before storing them.

use crate::encryption::{EncryptedRecord, EncryptionKey};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Encrypted storage wrapper that encrypts records at rest.
///
/// This wrapper encrypts all audit records before storing them in a
/// legalis-crypto AEAD envelope (XChaCha20-Poly1305) bound to the record id.
/// The record IDs are kept unencrypted for indexing purposes.
pub struct EncryptedStorage {
    /// Encrypted records storage (indexed by record ID), with the ids in
    /// the order the records were stored (the chain order).
    records: Arc<Mutex<Records>>,
    /// Last hash for chain integrity
    last_hash: Arc<Mutex<Option<String>>>,
    /// Encryption key
    key: EncryptionKey,
}

fn already_stored(id: Uuid) -> AuditError {
    AuditError::InvalidRecord(format!("record {id} is stored already"))
}

/// Puts `records` in the order in which each one links to the one before it,
/// the first to `head`. Only the links are read; the hashes are for the
/// caller to verify.
fn in_chain_order(
    records: Vec<AuditRecord>,
    head: Option<String>,
) -> AuditResult<Vec<AuditRecord>> {
    let mut by_previous = HashMap::with_capacity(records.len());
    for record in records {
        let id = record.id;
        if let Some(other) = by_previous.insert(record.previous_hash.clone(), record) {
            return Err(AuditError::TamperDetected(format!(
                "records {id} and {} both follow the same record",
                other.id
            )));
        }
    }
    let mut ordered = Vec::with_capacity(by_previous.len());
    let mut previous = head;
    while let Some(record) = by_previous.remove(&previous) {
        previous = Some(record.record_hash.clone());
        ordered.push(record);
    }
    if let Some(left) = by_previous.values().next() {
        return Err(AuditError::TamperDetected(format!(
            "{} of {} records do not continue the chain, record {} among them",
            by_previous.len(),
            by_previous.len() + ordered.len(),
            left.id
        )));
    }
    Ok(ordered)
}

/// Encrypted records with their storage order.
#[derive(Default)]
struct Records {
    by_id: HashMap<Uuid, EncryptedRecord>,
    order: Vec<Uuid>,
}

impl Records {
    fn check_new(&self, id: Uuid) -> AuditResult<()> {
        if self.by_id.contains_key(&id) {
            return Err(already_stored(id));
        }
        Ok(())
    }

    /// Adds a record; one that is stored already is never replaced.
    fn insert(&mut self, id: Uuid, encrypted: EncryptedRecord) -> AuditResult<()> {
        self.check_new(id)?;
        self.by_id.insert(id, encrypted);
        self.order.push(id);
        Ok(())
    }

    fn in_order(&self) -> impl Iterator<Item = &EncryptedRecord> {
        self.order.iter().filter_map(|id| self.by_id.get(id))
    }
}

impl EncryptedStorage {
    /// Creates a new encrypted storage with the given encryption key.
    ///
    /// # Example
    /// ```
    /// use legalis_audit::storage::encrypted::EncryptedStorage;
    /// use legalis_audit::encryption::EncryptionKey;
    ///
    /// let key = EncryptionKey::try_generate()?;
    /// let storage = EncryptedStorage::new(key);
    /// # Ok::<(), legalis_audit::AuditError>(())
    /// ```
    pub fn new(key: EncryptionKey) -> Self {
        Self {
            records: Arc::new(Mutex::new(Records::default())),
            last_hash: Arc::new(Mutex::new(None)),
            key,
        }
    }

    /// Returns a reference to the encryption key.
    pub fn key(&self) -> &EncryptionKey {
        &self.key
    }

    /// Exports all encrypted records in storage (chain) order (for
    /// backup/migration).
    pub fn export_encrypted(&self) -> AuditResult<Vec<EncryptedRecord>> {
        let records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        Ok(records.in_order().cloned().collect())
    }

    /// Imports encrypted records (for restore/migration). They are appended
    /// in chain order, whatever their order in `encrypted_records`: 0.1.6
    /// exported them in an arbitrary one.
    ///
    /// Every record is decrypted, the imported ones are put in order by
    /// following their links from the current chain head, and the whole chain
    /// (the records already here, then the imported ones) is verified; then
    /// the chain head moves to the last imported record. A backup made by
    /// 0.1.6 is accepted with its 0.1.6 hashes
    /// ([`crate::chain::verify_chain_legacy_v016`]), which
    /// [`crate::AuditTrail::verify_integrity`] keeps reporting as such.
    ///
    /// # Errors
    ///
    /// Nothing is imported when an error is returned:
    /// [`AuditError::StorageError`] for an invalid record id,
    /// [`AuditError::InvalidRecord`] for an id that is stored already, the
    /// decryption error for a record this key does not open, and
    /// [`AuditError::TamperDetected`] when the records do not continue the
    /// chain as one chain: one is missing or edited, two follow the same
    /// record, or the log has a second beginning (0.1.6 began a new chain
    /// when it recorded into a storage just restored from a backup).
    pub fn import_encrypted(&mut self, encrypted_records: Vec<EncryptedRecord>) -> AuditResult<()> {
        if encrypted_records.is_empty() {
            return Ok(());
        }
        let mut records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        let mut last_hash = self
            .last_hash
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;

        let mut chain = records
            .in_order()
            .map(|encrypted| self.key.decrypt(encrypted))
            .collect::<AuditResult<Vec<_>>>()?;
        if chain.last().map(|r| &r.record_hash) != last_hash.as_ref() {
            return Err(AuditError::TamperDetected(
                "the chain head of this storage is not its last record".to_string(),
            ));
        }
        let mut new = Vec::with_capacity(encrypted_records.len());
        let mut imported = Vec::with_capacity(encrypted_records.len());
        let mut ids = std::collections::HashSet::new();
        for encrypted in encrypted_records {
            let id = Uuid::parse_str(&encrypted.record_id)
                .map_err(|e| AuditError::StorageError(format!("Invalid record ID: {}", e)))?;
            records.check_new(id)?;
            if !ids.insert(id) {
                return Err(already_stored(id));
            }
            let record = self.key.decrypt(&encrypted)?;
            if record.id != id {
                return Err(AuditError::TamperDetected(format!(
                    "encrypted record {id} holds record {}",
                    record.id
                )));
            }
            imported.push(record);
            new.push((id, encrypted));
        }
        chain.extend(in_chain_order(imported, last_hash.clone())?);
        let head = crate::chain::verify_chain_legacy_v016(&chain)?.head;

        let mut new: HashMap<Uuid, EncryptedRecord> = new.into_iter().collect();
        for record in &chain {
            if let Some(encrypted) = new.remove(&record.id) {
                records.insert(record.id, encrypted)?;
            }
        }
        *last_hash = head;
        Ok(())
    }
}

impl super::AuditStorage for EncryptedStorage {
    /// Stores `record` as it is, without moving the chain head.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when a record with this id is stored
    /// already (it is not replaced).
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        let encrypted = self.key.encrypt(&record)?;
        let id = record.id;

        let mut records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;

        records.insert(id, encrypted)
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        let records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;

        let encrypted = records
            .by_id
            .get(&id)
            .ok_or(AuditError::RecordNotFound(id))?;

        self.key.decrypt(encrypted)
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        let records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;

        records
            .in_order()
            .map(|encrypted| self.key.decrypt(encrypted))
            .collect()
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        let mut records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        let mut last_hash = self
            .last_hash
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        let mut record = record;
        record.try_relink(last_hash.clone())?;
        let encrypted = self.key.encrypt(&record)?;
        records.insert(record.id, encrypted)?;
        *last_hash = Some(record.record_hash.clone());
        Ok(record)
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let all_records = self.get_all()?;
        Ok(all_records
            .into_iter()
            .filter(|r| r.statute_id == statute_id)
            .collect())
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        let all_records = self.get_all()?;
        Ok(all_records
            .into_iter()
            .filter(|r| r.subject_id == subject_id)
            .collect())
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        let all_records = self.get_all()?;
        Ok(all_records
            .into_iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        let records = self
            .records
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        Ok(records.order.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        let last_hash = self
            .last_hash
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        Ok(last_hash.clone())
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        let mut last_hash = self
            .last_hash
            .lock()
            .map_err(|e| AuditError::StorageError(format!("Failed to lock storage: {}", e)))?;
        *last_hash = hash;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuditTrail;

    #[test]
    fn unlinked_records_are_not_imported_as_a_chain() {
        let key = EncryptionKey::try_generate().expect("key");
        let exported: Vec<_> = (0..2)
            .map(|i| key.encrypt(&create_test_record(&format!("s{i}"))))
            .collect::<AuditResult<_>>()
            .expect("encrypt");
        let mut storage = EncryptedStorage::new(key);
        assert!(matches!(
            storage.import_encrypted(exported),
            Err(AuditError::TamperDetected(_))
        ));
        assert_eq!(storage.count().expect("count"), 0);
    }

    #[test]
    fn records_come_back_in_chain_order() {
        // A HashMap returned them in random order, which made
        // verify_integrity report a broken chain.
        let key = EncryptionKey::try_generate().expect("key");
        let mut trail = AuditTrail::with_encrypted_memory(key);
        for i in 0..20 {
            trail
                .record(create_test_record(&format!("s{i}")))
                .expect("record");
        }
        assert!(trail.verify_integrity().expect("chain order"));
    }
    use crate::storage::AuditStorage;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn create_test_record(statute_id: &str) -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute_id.to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_encrypted_storage() {
        let key = EncryptionKey::try_generate().expect("key");
        let mut storage = EncryptedStorage::new(key);

        let record = create_test_record("statute-1");
        let id = record.id;

        storage.store(record).unwrap();
        assert_eq!(storage.count().unwrap(), 1);

        let retrieved = storage.get(id).unwrap();
        assert_eq!(retrieved.id, id);
        assert_eq!(retrieved.statute_id, "statute-1");
    }

    #[test]
    fn test_encrypted_query_by_statute() {
        let key = EncryptionKey::try_generate().expect("key");
        let mut storage = EncryptedStorage::new(key);

        for i in 0..3 {
            let record = create_test_record(&format!("statute-{}", i));
            storage.store(record).unwrap();
        }

        let results = storage.get_by_statute("statute-1").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].statute_id, "statute-1");
    }

    #[test]
    fn test_encrypted_export_import() {
        let key = EncryptionKey::try_generate().expect("key");
        let mut storage = EncryptedStorage::new(key);

        for i in 0..5 {
            storage
                .append_linked(create_test_record(&format!("statute-{}", i)))
                .unwrap();
        }

        // Export encrypted records
        let exported = storage.export_encrypted().unwrap();
        assert_eq!(exported.len(), 5);

        // Create new storage with same key
        let key2_str = storage.key().to_base64();
        let key2 = EncryptionKey::from_base64(&key2_str).unwrap();
        let mut storage2 = EncryptedStorage::new(key2);

        // Import
        storage2.import_encrypted(exported).unwrap();
        assert_eq!(storage2.count().unwrap(), 5);

        // Verify all records can be decrypted
        let all_records = storage2.get_all().unwrap();
        assert_eq!(all_records.len(), 5);
    }

    #[test]
    fn test_encrypted_last_hash() {
        let key = EncryptionKey::try_generate().expect("key");
        let mut storage = EncryptedStorage::new(key);

        assert_eq!(storage.get_last_hash().unwrap(), None);

        storage
            .set_last_hash(Some("test-hash".to_string()))
            .unwrap();
        assert_eq!(
            storage.get_last_hash().unwrap(),
            Some("test-hash".to_string())
        );

        storage.set_last_hash(None).unwrap();
        assert_eq!(storage.get_last_hash().unwrap(), None);
    }

    #[derive(serde::Deserialize)]
    struct BackupV016 {
        key: String,
        chain_order: Vec<Uuid>,
        records: Vec<EncryptedRecord>,
    }

    fn backup_v016() -> BackupV016 {
        serde_json::from_str(include_str!("testdata/encrypted_v016.json")).expect("fixture")
    }

    fn stored_ids(storage: &EncryptedStorage) -> Vec<Uuid> {
        let records = storage.get_all().expect("records");
        records.iter().map(|r| r.id).collect()
    }

    #[test]
    fn a_backup_written_by_0_1_6_is_imported_in_chain_order() {
        // 0.1.6 exported the values of a HashMap, so the file is not in
        // chain order.
        let backup = backup_v016();
        let in_file: Vec<_> = backup.records.iter().map(|r| r.record_id.clone()).collect();
        let in_chain: Vec<_> = backup.chain_order.iter().map(Uuid::to_string).collect();
        assert_ne!(in_file, in_chain);

        let key = EncryptionKey::from_base64(&backup.key).expect("key");
        let mut storage = EncryptedStorage::new(key);
        storage.import_encrypted(backup.records).expect("import");
        assert_eq!(stored_ids(&storage), backup.chain_order);
        let last = storage.get(backup.chain_order[11]).expect("last");
        assert_eq!(
            storage.get_last_hash().expect("head"),
            Some(last.record_hash)
        );

        // The log goes on from there.
        let next = storage
            .append_linked(create_test_record("next"))
            .expect("append");
        assert_eq!(next.previous_hash.as_deref(), Some("87add4ccf412eb99"));
    }

    fn linked(n: usize) -> (EncryptedStorage, Vec<Uuid>) {
        let key = EncryptionKey::try_generate().expect("key");
        let mut storage = EncryptedStorage::new(key);
        let ids = (0..n)
            .map(|i| storage.append_linked(create_test_record(&format!("s{i}"))))
            .map(|r| r.expect("append").id)
            .collect();
        (storage, ids)
    }

    fn empty_with_key_of(other: &EncryptedStorage) -> EncryptedStorage {
        let key = EncryptionKey::from_base64(&other.key().to_base64()).expect("key");
        EncryptedStorage::new(key)
    }

    #[test]
    fn a_batch_in_any_order_continues_the_stored_chain() {
        let (source, ids) = linked(9);
        let exported = source.export_encrypted().expect("export");
        let mut target = empty_with_key_of(&source);
        let (head, tail) = exported.split_at(4);
        target
            .import_encrypted(head.iter().rev().cloned().collect())
            .expect("first part");
        let mut rest = tail.to_vec();
        rest.swap(0, 3);
        rest.swap(1, 4);
        target.import_encrypted(rest).expect("second part");
        assert_eq!(stored_ids(&target), ids);
        assert_eq!(
            target.get_last_hash().expect("head"),
            source.get_last_hash().expect("head")
        );
    }

    #[test]
    fn a_batch_that_is_not_one_chain_is_refused_whole() {
        let (source, _) = linked(5);
        let exported = source.export_encrypted().expect("export");
        let refused = |batch: Vec<EncryptedRecord>, what: &str| {
            let mut target = empty_with_key_of(&source);
            assert!(
                matches!(
                    target.import_encrypted(batch),
                    Err(AuditError::TamperDetected(_))
                ),
                "{what}"
            );
            assert_eq!(target.count().expect("count"), 0, "{what}");
            assert_eq!(target.get_last_hash().expect("head"), None, "{what}");
        };
        let mut gap = exported.clone();
        gap.remove(2);
        refused(gap, "a record in the middle is missing");
        refused(exported[1..].to_vec(), "the first record is missing");

        // Two records that follow the same one.
        let mut fork = create_test_record("fork");
        let third = source.get_all().expect("records")[2].record_hash.clone();
        fork.try_relink(Some(third)).expect("link");
        let mut forked = exported.clone();
        forked.push(source.key().encrypt(&fork).expect("encrypt"));
        refused(forked, "a fork");

        // An edited record that keeps its links.
        let mut edited = source.get_all().expect("records")[2].clone();
        edited.statute_id = "other".to_string();
        let mut batch = exported;
        batch[2] = source.key().encrypt(&edited).expect("encrypt");
        batch.reverse();
        refused(batch, "an edited record");
    }
}
