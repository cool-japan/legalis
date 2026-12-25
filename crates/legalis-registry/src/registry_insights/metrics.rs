//! Operation counters of a [`crate::StatuteRegistry`].

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{OperationMetrics, RegistryError};

/// A counted kind of operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Registration,
    Update,
    Read,
    Search,
    Delete,
    StatusChange,
    Tag,
    Metadata,
}

/// Atomic operation counters (relaxed: each counter is exact, a snapshot
/// of several is not one instant).
#[derive(Debug, Default)]
pub(crate) struct OperationRecorder {
    registrations: AtomicU64,
    updates: AtomicU64,
    reads: AtomicU64,
    searches: AtomicU64,
    deletes: AtomicU64,
    status_changes: AtomicU64,
    tag_operations: AtomicU64,
    metadata_operations: AtomicU64,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    webhook_triggers: AtomicU64,
    validation_failures: AtomicU64,
    failed_operations: AtomicU64,
}

fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

impl OperationRecorder {
    /// Counts a successful operation.
    pub(crate) fn succeeded(&self, op: Op) {
        bump(match op {
            Op::Registration => &self.registrations,
            Op::Update => &self.updates,
            Op::Read => &self.reads,
            Op::Search => &self.searches,
            Op::Delete => &self.deletes,
            Op::StatusChange => &self.status_changes,
            Op::Tag => &self.tag_operations,
            Op::Metadata => &self.metadata_operations,
        });
    }

    /// Counts the outcome of an operation: a success by kind; a failure as
    /// failed, and additionally as a validation failure when the input was
    /// refused (a duplicate id, an invalid operation, an ETag mismatch).
    pub(crate) fn outcome<T>(&self, op: Op, result: &Result<T, RegistryError>) {
        match result {
            Ok(_) => self.succeeded(op),
            Err(err) => {
                bump(&self.failed_operations);
                if matches!(
                    err,
                    RegistryError::DuplicateId(_)
                        | RegistryError::InvalidOperation(_)
                        | RegistryError::ConcurrentModification { .. }
                ) {
                    bump(&self.validation_failures);
                }
            }
        }
    }

    pub(crate) fn cache_hit(&self) {
        bump(&self.cache_hits);
    }

    pub(crate) fn cache_miss(&self) {
        bump(&self.cache_misses);
    }

    pub(crate) fn webhook_trigger(&self) {
        bump(&self.webhook_triggers);
    }

    /// Operations that returned an error.
    pub(crate) fn failed(&self) -> u64 {
        self.failed_operations.load(Ordering::Relaxed)
    }

    pub(crate) fn snapshot(&self) -> OperationMetrics {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        OperationMetrics {
            registrations: get(&self.registrations),
            updates: get(&self.updates),
            reads: get(&self.reads),
            searches: get(&self.searches),
            deletes: get(&self.deletes),
            status_changes: get(&self.status_changes),
            tag_operations: get(&self.tag_operations),
            metadata_operations: get(&self.metadata_operations),
            cache_hits: get(&self.cache_hits),
            cache_misses: get(&self.cache_misses),
            webhook_triggers: get(&self.webhook_triggers),
            validation_failures: get(&self.validation_failures),
        }
    }

    pub(crate) fn reset(&self) {
        for c in [
            &self.registrations,
            &self.updates,
            &self.reads,
            &self.searches,
            &self.deletes,
            &self.status_changes,
            &self.tag_operations,
            &self.metadata_operations,
            &self.cache_hits,
            &self.cache_misses,
            &self.webhook_triggers,
            &self.validation_failures,
            &self.failed_operations,
        ] {
            c.store(0, Ordering::Relaxed);
        }
    }
}
