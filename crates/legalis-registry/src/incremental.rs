//! Incremental backups and merging of backups.
//!
//! An [`IncrementalBackup`] holds the difference between a snapshot and the
//! registry, found by comparing contents (not modification times: a
//! registered statute keeps the time of its source). Applied to a registry
//! in the state of the snapshot it reproduces the statutes, the version
//! history, the indexes and the event log (the events since the snapshot are
//! appended to the log: where the log was cleared or dropped old events
//! after the snapshot, the restored log still has those). Archived statutes and retention
//! settings are in neither kind of backup.
//!
//! # Contents
//!
//! `changed_statutes` lists for every changed statute the entry itself and,
//! before it, the version records the snapshot does not have (when they
//! differ from the entry: the history keeps an entry as it was when the
//! version was made, without later tags or status changes). The last entry
//! of an id is therefore always its current state. Increments of 0.1.6 hold
//! only that one and are read the same way; they do not carry the
//! intermediate versions.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::event_sourcing_v2::event_statute_id;
use crate::{
    IncrementalBackup, RegistryBackup, RegistryEvent, RegistryResult, RegistrySnapshot,
    StatuteEntry, StatuteRegistry,
};

/// Whether two values have the same content. Values that cannot be encoded
/// count as different.
pub(crate) fn same<T: serde::Serialize>(a: &T, b: &T) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// How many events at the start of `current` are the end of `base`: the
/// longest end of `base` that `current` starts with (the whole of `base`
/// for a log that only grew, less when a bounded log dropped its oldest
/// events, nothing when the log was cleared). Knuth-Morris-Pratt search.
fn overlap(base: &[Value], current: &[Value]) -> usize {
    if current.is_empty() {
        return 0;
    }
    // border[i]: length of the longest proper prefix of current[..=i] that
    // is also its end.
    let mut border = vec![0usize; current.len()];
    let mut length = 0;
    for i in 1..current.len() {
        while length > 0 && current[i] != current[length] {
            length = border[length - 1];
        }
        if current[i] == current[length] {
            length += 1;
        }
        border[i] = length;
    }
    let mut matched = 0;
    for event in base {
        while matched > 0 && (matched == current.len() || *event != current[matched]) {
            matched = border[matched - 1];
        }
        if *event == current[matched] {
            matched += 1;
        }
    }
    matched
}

fn encoded<'a>(events: impl IntoIterator<Item = &'a RegistryEvent>) -> Vec<Value> {
    // An event that cannot be encoded equals no other (each gets its
    // number).
    events
        .into_iter()
        .enumerate()
        .map(|(i, event)| serde_json::to_value(event).unwrap_or(Value::from(i)))
        .collect()
}

impl StatuteRegistry {
    /// Creates a point-in-time snapshot of the registry, dated by the
    /// registry's clock.
    pub fn create_snapshot(&self, description: Option<String>) -> RegistrySnapshot {
        let backup = self.create_backup(description.clone());
        let created_at = backup.metadata.created_at;
        let mut snapshot = RegistrySnapshot::new(backup, description);
        snapshot.created_at = created_at;
        snapshot
    }

    /// Creates an incremental backup based on a previous snapshot.
    ///
    /// It holds everything in which the registry now differs from the
    /// contents of `base_snapshot`: changed statutes with the version
    /// records the snapshot lacks (the entries of one statute in version
    /// order, its current state last), deleted statutes, and the events
    /// since. A statute that was deleted and registered again is listed as
    /// deleted and as changed.
    pub fn create_incremental_backup(&self, base_snapshot: &RegistrySnapshot) -> IncrementalBackup {
        let base = &base_snapshot.backup;
        let mut incremental = IncrementalBackup::new(base_snapshot.snapshot_id);
        incremental.created_at = self.now();

        let kept = overlap(&encoded(&base.events), &encoded(&self.event_store.events));
        incremental.delta_events = self.event_store.events.iter().skip(kept).cloned().collect();

        let base_statutes: HashMap<&str, &StatuteEntry> = base
            .statutes
            .iter()
            .map(|entry| (entry.statute.id.as_str(), entry))
            .collect();
        let no_versions = HashMap::new();
        let deleted_since: HashSet<&str> = incremental
            .delta_events
            .iter()
            .filter_map(|event| match event {
                RegistryEvent::StatuteDeleted { statute_id, .. } => Some(statute_id.as_str()),
                _ => None,
            })
            .collect();
        // The history of a statute only grows while it stays registered: an
        // event of deletion, or a record that is gone or another one, means
        // a new history.
        let restarted: HashSet<&str> = self
            .statutes
            .keys()
            .map(String::as_str)
            .filter(|id| {
                let now = self.versions.get(*id).unwrap_or(&no_versions);
                deleted_since.contains(id)
                    || base.versions.get(*id).is_some_and(|old| {
                        old.iter().any(|(version, record)| {
                            now.get(version).is_none_or(|new| !same(record, new))
                        })
                    })
            })
            .collect();

        let mut changed = Vec::new();
        for (id, entry) in &self.statutes {
            let fresh = restarted.contains(id.as_str());
            let old_versions = if fresh {
                &no_versions
            } else {
                base.versions.get(id).unwrap_or(&no_versions)
            };
            let mut records: Vec<(&u32, &StatuteEntry)> = self
                .versions
                .get(id)
                .into_iter()
                .flatten()
                .filter(|(version, _)| !old_versions.contains_key(*version))
                .collect();
            let unchanged = !fresh
                && records.is_empty()
                && base_statutes
                    .get(id.as_str())
                    .is_some_and(|old| same(*old, entry));
            if unchanged {
                continue;
            }
            records.sort_by_key(|(version, _)| **version);
            // The current entry stands for its own version record when both
            // are the same.
            changed.extend(
                records
                    .into_iter()
                    .filter(|(_, record)| !same(*record, entry))
                    .map(|(_, record)| record.clone()),
            );
            changed.push(entry.clone());
        }
        incremental.changed_statutes = changed;

        let mut deleted: Vec<String> = base
            .statutes
            .iter()
            .map(|entry| &entry.statute.id)
            .filter(|id| !self.statutes.contains_key(*id) || restarted.contains(id.as_str()))
            .cloned()
            .collect();
        deleted.sort();
        deleted.dedup();
        incremental.deleted_statute_ids = deleted;
        incremental
    }

    /// Applies an incremental backup to the current registry state (that of
    /// the snapshot it is based on).
    ///
    /// Statutes are put in place as they were backed up, with their version
    /// records, tags, status, dates and ETag, and the events of the backup
    /// are appended to the event log. This restores recorded changes and is
    /// not itself a change: it records no event of its own, calls no webhook
    /// and counts no operation.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn apply_incremental_backup(
        &mut self,
        incremental: IncrementalBackup,
    ) -> RegistryResult<()> {
        for statute_id in &incremental.deleted_statute_ids {
            self.take_out(statute_id);
            self.versions.remove(statute_id);
        }
        let mut by_id: indexmap::IndexMap<String, Vec<StatuteEntry>> = indexmap::IndexMap::new();
        for entry in incremental.changed_statutes {
            by_id
                .entry(entry.statute.id.clone())
                .or_default()
                .push(entry);
        }
        for (statute_id, mut entries) in by_id {
            let Some(current) = entries.pop() else {
                continue;
            };
            let versions = self.versions.entry(statute_id).or_default();
            for record in entries {
                versions.insert(record.version, record);
            }
            versions
                .entry(current.version)
                .or_insert_with(|| current.clone());
            self.put_in(current);
        }
        for event in incremental.delta_events {
            self.event_store.record(event);
        }
        self.analytics_cache.clear();
        Ok(())
    }

    /// Merges a backup into the current registry and returns the ids added.
    ///
    /// Unlike restore, this doesn't clear existing data: statutes of the
    /// backup that this registry does not have are added with their version
    /// history and events. A statute that is already here stays exactly as it
    /// is, its history and events included; to compare the two, use
    /// [`StatuteRegistry::compare_with`].
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn merge_backup(&mut self, backup: RegistryBackup) -> RegistryResult<Vec<String>> {
        let mut merged_ids = Vec::new();
        for entry in backup.statutes {
            let statute_id = entry.statute.id.clone();
            if self.statutes.contains_key(&statute_id) {
                continue;
            }
            self.versions.remove(&statute_id);
            self.put_in(entry);
            merged_ids.push(statute_id);
        }
        let merged: HashSet<&str> = merged_ids.iter().map(String::as_str).collect();
        for (statute_id, versions) in backup.versions {
            if merged.contains(statute_id.as_str()) {
                self.versions.insert(statute_id, versions);
            }
        }
        for event in backup.events {
            if merged.contains(event_statute_id(&event)) {
                self.event_store.record(event);
            }
        }
        self.analytics_cache.clear();
        Ok(merged_ids)
    }

    /// Removes a statute from the registry and its indexes (not its version
    /// history) without recording an event.
    fn take_out(&mut self, statute_id: &str) {
        self.cache.pop(statute_id);
        if let Some(entry) = self.statutes.shift_remove(statute_id) {
            self.unindex(&entry);
        }
    }

    /// Removes `entry` from the tag and jurisdiction indexes.
    fn unindex(&mut self, entry: &StatuteEntry) {
        let statute_id = entry.statute.id.as_str();
        for tag in &entry.tags {
            if let Some(ids) = self.tag_index.get_mut(tag) {
                ids.remove(statute_id);
                if ids.is_empty() {
                    self.tag_index.remove(tag);
                }
            }
        }
        if let Some(ids) = self.jurisdiction_index.get_mut(&entry.jurisdiction) {
            ids.remove(statute_id);
            if ids.is_empty() {
                self.jurisdiction_index.remove(&entry.jurisdiction);
            }
        }
    }

    /// Puts `entry` in place as the current state of its statute, replacing
    /// an earlier one (in its position), without recording an event.
    fn put_in(&mut self, entry: StatuteEntry) {
        let statute_id = entry.statute.id.clone();
        self.cache.pop(&statute_id);
        if let Some(old) = self.statutes.get(&statute_id).cloned() {
            self.unindex(&old);
        }
        for tag in &entry.tags {
            self.tag_index
                .entry(tag.clone())
                .or_default()
                .insert(statute_id.clone());
        }
        self.jurisdiction_index
            .entry(entry.jurisdiction.clone())
            .or_default()
            .insert(statute_id.clone());
        self.statutes.insert(statute_id, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(text: &str) -> Vec<Value> {
        text.chars().map(|c| Value::from(c.to_string())).collect()
    }

    #[test]
    fn the_overlap_is_the_longest_end_that_the_new_log_starts_with() {
        for (base, current, expected) in [
            ("", "", 0),
            ("", "ab", 0),
            ("ab", "", 0),
            ("ab", "abcd", 2),
            ("ab", "ab", 2),
            // The oldest event was dropped.
            ("abc", "bcd", 2),
            // Cleared since.
            ("abc", "de", 0),
            // Repeated events.
            ("aab", "aabaab", 3),
            ("xaab", "aabx", 3),
            ("aaa", "aa", 2),
            ("abab", "abc", 2),
            ("aba", "ab", 1),
        ] {
            assert_eq!(
                overlap(&values(base), &values(current)),
                expected,
                "{base} {current}"
            );
        }
    }
}
