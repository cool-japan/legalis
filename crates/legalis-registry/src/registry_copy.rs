//! Copies of a registry's state: detached copies (for read access, for
//! trying operations before they touch the real registry) and checkpoints
//! (to put a registry back where it was).
//!
//! Used by [`crate::transaction::Transaction::commit`] (operations are tried
//! on a detached copy first, so the real registry and its webhook
//! subscribers never see a transaction that fails),
//! [`crate::multi_tenant::MultiTenantRegistry`] (tenant snapshots, quota
//! roll-back) and [`crate::government_import::BulkImporter`] (atomic
//! batches).

use std::io::Write;

use lru::LruCache;

use crate::types::CachedAnalytics;
use crate::{
    DataLineage, EventStore, RetentionPolicy, StatuteArchive, StatuteRegistry, WebhookManager,
};

/// The state of a registry that operations change, taken by
/// [`StatuteRegistry::checkpoint`].
#[derive(Clone)]
pub(crate) struct RegistryCheckpoint {
    statutes: indexmap::IndexMap<String, crate::StatuteEntry>,
    versions:
        std::collections::HashMap<String, std::collections::HashMap<u32, crate::StatuteEntry>>,
    tag_index: std::collections::HashMap<String, std::collections::HashSet<String>>,
    jurisdiction_index: std::collections::HashMap<String, std::collections::HashSet<String>>,
    event_store: EventStore,
    archive: StatuteArchive,
    retention_policy: RetentionPolicy,
    lineage: DataLineage,
}

/// A writer that only counts bytes.
struct CountingWriter(usize);

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_size<T: serde::Serialize + ?Sized>(value: &T) -> serde_json::Result<usize> {
    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

impl StatuteRegistry {
    /// An independent copy of this registry: statutes, version history,
    /// indexes, events, archive, retention policy, provenance records and
    /// the clock.
    ///
    /// The copy has **no webhook subscriptions** (callbacks belong to the
    /// original) and starts with an empty read cache, an empty analytics
    /// cache and zeroed operation counters. Changes to the copy never reach
    /// the original, and the other way round.
    #[must_use]
    pub fn detached_copy(&self) -> StatuteRegistry {
        let mut copy = StatuteRegistry::new().with_clock(std::sync::Arc::clone(&self.clock));
        copy.restore_checkpoint(self.checkpoint());
        copy.cache = LruCache::new(self.cache.cap());
        copy.analytics_cache = CachedAnalytics::new(self.analytics_cache.cache_duration_secs);
        copy.webhook_manager = WebhookManager::new();
        copy
    }

    /// The state operations change (see [`RegistryCheckpoint`]).
    pub(crate) fn checkpoint(&self) -> RegistryCheckpoint {
        RegistryCheckpoint {
            statutes: self.statutes.clone(),
            versions: self.versions.clone(),
            tag_index: self.tag_index.clone(),
            jurisdiction_index: self.jurisdiction_index.clone(),
            event_store: self.event_store.clone(),
            archive: self.archive.clone(),
            retention_policy: self.retention_policy.clone(),
            lineage: self.lineage.clone(),
        }
    }

    /// Puts the registry back to `checkpoint`, dropping the read and
    /// analytics caches (they may hold state that no longer exists).
    /// Webhook subscriptions, the clock and the operation counters are kept.
    pub(crate) fn restore_checkpoint(&mut self, checkpoint: RegistryCheckpoint) {
        self.statutes = checkpoint.statutes;
        self.versions = checkpoint.versions;
        self.tag_index = checkpoint.tag_index;
        self.jurisdiction_index = checkpoint.jurisdiction_index;
        self.event_store = checkpoint.event_store;
        self.archive = checkpoint.archive;
        self.retention_policy = checkpoint.retention_policy;
        self.lineage = checkpoint.lineage;
        self.cache.clear();
        self.analytics_cache = CachedAnalytics::new(self.analytics_cache.cache_duration_secs);
    }

    /// The number of stored versions over all statutes.
    pub(crate) fn stored_version_count(&self) -> usize {
        self.versions.values().map(|v| v.len()).sum()
    }

    /// The most versions stored for one statute.
    pub(crate) fn max_versions_of_one_statute(&self) -> usize {
        self.versions.values().map(|v| v.len()).max().unwrap_or(0)
    }

    /// The JSON-serialized size of the statutes, versions, events and
    /// archive: the measure `health_check` reports as
    /// `memory_estimate_bytes`, counted without building the JSON text.
    pub(crate) fn serialized_size(&self) -> serde_json::Result<usize> {
        let mut total = json_size(&self.statutes)?;
        total = total.saturating_add(json_size(&self.versions)?);
        total = total.saturating_add(json_size(&self.event_store.events)?);
        total = total.saturating_add(json_size(&self.archive)?);
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StatuteEntry;
    use legalis_core::{Effect, EffectType, Statute};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn entry(id: &str) -> StatuteEntry {
        StatuteEntry::new(
            Statute::new(id, "T", Effect::new(EffectType::Grant, "g")),
            "JP",
        )
        .with_tag("tax")
    }

    #[test]
    fn a_detached_copy_is_independent_and_has_no_webhooks() {
        let mut registry = StatuteRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        registry.subscribe_webhook(None, None, move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        registry.register(entry("S1")).expect("register");
        registry.archive_statute("S1", "old".into()).ok();
        registry.register(entry("S2")).expect("register");
        assert_eq!(calls.load(Ordering::SeqCst), registry.event_count());

        let mut copy = registry.detached_copy();
        assert_eq!(copy.count(), registry.count());
        assert_eq!(copy.event_count(), registry.event_count());
        assert_eq!(copy.archived_count(), registry.archived_count());
        assert_eq!(
            copy.query_by_tag("tax").len(),
            registry.query_by_tag("tax").len()
        );
        assert_eq!(copy.webhook_count(), 0);

        let before = calls.load(Ordering::SeqCst);
        copy.register(entry("S3")).expect("register in copy");
        assert_eq!(calls.load(Ordering::SeqCst), before, "copy fired a webhook");
        assert!(!registry.contains("S3"));
        assert_eq!(
            copy.serialized_size().ok(),
            Some(copy.health_check().memory_estimate_bytes)
        );
    }

    #[test]
    fn a_checkpoint_restores_statutes_indexes_and_events() {
        let mut registry = StatuteRegistry::new();
        registry.register(entry("S1")).expect("register");
        let checkpoint = registry.checkpoint();
        let events = registry.event_count();
        registry.add_tag("S1", "new").expect("tag");
        registry.register(entry("S2")).expect("register");
        registry.restore_checkpoint(checkpoint);
        assert_eq!(registry.count(), 1);
        assert_eq!(registry.event_count(), events);
        assert!(registry.query_by_tag("new").is_empty());
        assert!(registry.get("S2").is_none());
        assert!(matches!(
            registry.health_check().status,
            crate::HealthStatus::Healthy | crate::HealthStatus::Degraded { .. }
        ));
    }
}
