//! Usage metering and quota enforcement of [`MultiTenantRegistry`].

use chrono::{DateTime, NaiveDate, Utc};

use super::{MultiTenantRegistry, TenantError, TenantId, TenantQuotas, TenantResult};
use super::{TenantUsageMetrics, write};
use crate::{OperationMetrics, StatuteRegistry};

/// What one call measured on the tenant's registry.
#[derive(Debug, Clone, Default)]
pub(super) struct Measured {
    statute_count: usize,
    version_count: usize,
    /// `None` when the size could not be measured (no storage quota set).
    storage_bytes: Option<usize>,
    reads: usize,
    writes: usize,
    searches: usize,
}

/// Why a call was undone.
pub(super) enum Refusal {
    /// The named quota was exceeded.
    Quota(String),
    /// A storage quota is set but the size cannot be measured.
    Unmeasurable(String),
}

fn writes_of(m: &OperationMetrics) -> u64 {
    m.registrations
        .saturating_add(m.updates)
        .saturating_add(m.deletes)
        .saturating_add(m.status_changes)
        .saturating_add(m.tag_operations)
        .saturating_add(m.metadata_operations)
}

fn delta(after: u64, before: u64) -> usize {
    usize::try_from(after.saturating_sub(before)).unwrap_or(usize::MAX)
}

fn measure(registry: &StatuteRegistry, before: &OperationMetrics) -> Measured {
    let after = registry.metrics();
    Measured {
        statute_count: registry.count(),
        version_count: registry.stored_version_count(),
        storage_bytes: registry.serialized_size().ok(),
        reads: delta(after.reads, before.reads),
        writes: delta(writes_of(&after), writes_of(before)),
        searches: delta(after.searches, before.searches),
    }
}

/// The first quota `measured` exceeds.
fn exceeded(
    registry: &StatuteRegistry,
    quotas: &TenantQuotas,
    measured: &Measured,
) -> Option<Refusal> {
    if let Some(max) = quotas.max_statutes
        && measured.statute_count > max
    {
        return Some(Refusal::Quota("max_statutes".into()));
    }
    if let Some(max) = quotas.max_versions_per_statute
        && registry.max_versions_of_one_statute() > max
    {
        return Some(Refusal::Quota("max_versions_per_statute".into()));
    }
    if let Some(max) = quotas.max_storage_bytes {
        match measured.storage_bytes {
            Some(bytes) if bytes > max => {
                return Some(Refusal::Quota("max_storage_bytes".into()));
            }
            Some(_) => {}
            None => {
                return Some(Refusal::Unmeasurable(
                    "the tenant's storage size cannot be measured, so max_storage_bytes \
                     cannot be enforced"
                        .into(),
                ));
            }
        }
    }
    None
}

/// Runs `f` on `registry`; undoes it when it breaks a quota.
pub(super) fn run_metered<F, R>(
    registry: &mut StatuteRegistry,
    quotas: &TenantQuotas,
    f: F,
) -> Result<(R, Measured), (Measured, Refusal)>
where
    F: FnOnce(&mut StatuteRegistry) -> R,
{
    let guarded = quotas.max_statutes.is_some()
        || quotas.max_storage_bytes.is_some()
        || quotas.max_versions_per_statute.is_some();
    let checkpoint = guarded.then(|| registry.checkpoint());
    let before = registry.metrics();
    let result = f(registry);
    let measured = measure(registry, &before);
    match exceeded(registry, quotas, &measured) {
        None => Ok((result, measured)),
        Some(refusal) => {
            if let Some(checkpoint) = checkpoint {
                registry.restore_checkpoint(checkpoint);
            }
            // The operations ran and are counted; the sizes are those after
            // the undo.
            let undone = Measured {
                statute_count: registry.count(),
                version_count: registry.stored_version_count(),
                storage_bytes: registry.serialized_size().ok(),
                ..measured
            };
            Err((undone, refusal))
        }
    }
}

/// [`MultiTenantRegistry::check_quotas`] on a usage record.
pub(super) fn check_usage(
    tenant_id: &TenantId,
    quotas: &TenantQuotas,
    usage: &TenantUsageMetrics,
) -> TenantResult<()> {
    let refuse = |quota: &str| {
        Err(TenantError::QuotaExceeded {
            tenant_id: tenant_id.clone(),
            quota_type: quota.to_string(),
        })
    };
    if let Some(max) = quotas.max_statutes
        && usage.statute_count > max
    {
        return refuse("max_statutes");
    }
    if let Some(max) = quotas.max_storage_bytes
        && usage.storage_bytes > max
    {
        return refuse("max_storage_bytes");
    }
    if let Some(max) = quotas.max_api_calls_per_day
        && usage.api_calls >= max
    {
        return refuse("max_api_calls_per_day");
    }
    Ok(())
}

fn midnight(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0)
        .map(|t| t.and_utc())
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

impl MultiTenantRegistry {
    fn now(&self) -> DateTime<Utc> {
        crate::sync_util::lock(&self.clock).now()
    }

    /// Starts a new daily counter when the UTC day changed since the last
    /// counted call.
    pub(super) fn roll_over_day(&self, tenant_id: &TenantId) {
        let now = self.now();
        let today = now.date_naive();
        let mut days = write(&self.api_days);
        let current = days.get(tenant_id).copied();
        if current == Some(today) {
            return;
        }
        let mut metrics = write(&self.usage_metrics);
        if let Some(m) = metrics.get_mut(tenant_id) {
            if current.is_some() {
                m.api_calls = 0;
            }
            m.period_start = midnight(today);
            m.period_end = now;
            days.insert(tenant_id.clone(), today);
        }
    }

    /// Admits and counts one call, in one step, or refuses it when the
    /// tenant's daily calls are used up or its concurrency quota is zero (a
    /// refused call is not counted).
    pub(super) fn admit_call(
        &self,
        tenant_id: &TenantId,
        quotas: &TenantQuotas,
    ) -> TenantResult<()> {
        let refuse = |quota: &str| {
            Err(TenantError::QuotaExceeded {
                tenant_id: tenant_id.clone(),
                quota_type: quota.to_string(),
            })
        };
        if quotas.max_concurrent_operations == Some(0) {
            return refuse("max_concurrent_operations");
        }
        self.roll_over_day(tenant_id);
        let now = self.now();
        let mut metrics = write(&self.usage_metrics);
        let usage = metrics
            .get_mut(tenant_id)
            .ok_or_else(|| TenantError::NotFound(tenant_id.clone()))?;
        if quotas
            .max_api_calls_per_day
            .is_some_and(|max| usage.api_calls >= max)
        {
            return refuse("max_api_calls_per_day");
        }
        usage.api_calls = usage.api_calls.saturating_add(1);
        usage.period_end = now;
        Ok(())
    }

    /// Stores what an admitted call measured.
    pub(super) fn record_measured(&self, tenant_id: &TenantId, measured: &Measured) {
        let mut metrics = write(&self.usage_metrics);
        if let Some(m) = metrics.get_mut(tenant_id) {
            m.statute_count = measured.statute_count;
            m.version_count = measured.version_count;
            if let Some(bytes) = measured.storage_bytes {
                m.storage_bytes = bytes;
            }
            m.reads = m.reads.saturating_add(measured.reads);
            m.writes = m.writes.saturating_add(measured.writes);
            m.searches = m.searches.saturating_add(measured.searches);
        }
    }

    /// A usage record starting now, on the injected clock.
    pub(super) fn new_usage(&self, tenant_id: TenantId) -> TenantUsageMetrics {
        let mut usage = TenantUsageMetrics::new(tenant_id);
        usage.period_start = self.now();
        usage.period_end = usage.period_start;
        usage
    }

    /// Resets the operation counters, on the injected clock.
    pub(super) fn reset_usage(&self, usage: &mut TenantUsageMetrics) {
        usage.reset();
        usage.period_start = self.now();
        usage.period_end = usage.period_start;
    }
}
