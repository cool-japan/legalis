//! Measurements of a [`StatuteRegistry`]: operation metrics, health,
//! similarity, lineage, audit reports, the compliance dashboard and data
//! sovereignty decisions.
//!
//! # Similarity
//!
//! [`StatuteRegistry::calculate_similarity`] compares two entries on three
//! axes, each in `[0, 1]`:
//!
//! * title: the cosine of the two titles' word sets (the Ochiai
//!   coefficient `|A ∩ B| / sqrt(|A| · |B|)`; words are UAX #29 words after
//!   case folding, legalis-core's tokenizer);
//! * content: the same cosine over the words of the statute body (effect,
//!   parameters, preconditions, discretion, exceptions, source text); when
//!   either entry has references, the mean of that cosine and the Jaccard
//!   index `|A ∩ B| / |A ∪ B|` of the reference sets;
//! * metadata: the Jaccard index of the tag sets.
//!
//! Two empty sets are identical (1); an empty and a non-empty set share
//! nothing (0). The overall score is [`SimilarityScore::new`]'s weighting.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

mod metrics;
pub(crate) mod report;
mod sovereignty;

pub(crate) use metrics::{Op, OperationRecorder};
pub use sovereignty::{RESIDENCY_METADATA_KEY, SovereigntyDecision, region_for_jurisdiction};

use crate::ai_features::statute_text;
use crate::{
    AuditReport, AuditReportConfig, ComplianceDashboard, ComponentHealth, DataLineage,
    DataSovereigntyConfig, HealthCheckResult, HealthStatus, LineageEntry, LineageOperation,
    OperationMetrics, PiiDetector, RegistryEvent, SimilarityScore, StatuteEntry, StatuteRegistry,
};
use report::Row;

/// The number of lineage entries a registry keeps (older ones are dropped
/// first).
pub const DEFAULT_LINEAGE_CAPACITY: usize = 10_000;

fn word_set(text: &str) -> HashSet<String> {
    statute_text::words(text).into_iter().collect()
}

/// `|A ∩ B| / sqrt(|A| · |B|)`; 1 for two empty sets, 0 for one.
pub(crate) fn set_cosine<T: Eq + std::hash::Hash>(a: &HashSet<T>, b: &HashSet<T>) -> f64 {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => 1.0,
        (true, false) | (false, true) => 0.0,
        _ => {
            let common = a.intersection(b).count() as f64;
            common / ((a.len() as f64) * (b.len() as f64)).sqrt()
        }
    }
}

/// `|A ∩ B| / |A ∪ B|`; 1 for two empty sets.
pub(crate) fn jaccard<T: Eq + std::hash::Hash>(a: &HashSet<T>, b: &HashSet<T>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        1.0
    } else {
        a.intersection(b).count() as f64 / union as f64
    }
}

fn body_text(entry: &StatuteEntry) -> String {
    statute_text::body_units(entry)
        .into_iter()
        .map(|u| u.text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text a PII scan reads: every text unit and every metadata value,
/// one per line.
pub(crate) fn pii_text(entry: &StatuteEntry) -> String {
    let mut text = statute_text::full_text(entry);
    text.push('\n');
    let mut keys: Vec<&String> = entry.metadata.keys().collect();
    keys.sort();
    for key in keys {
        if let Some(value) = entry.metadata.get(key) {
            text.push_str(value);
            text.push('\n');
        }
    }
    text
}

fn event_time(event: &RegistryEvent) -> DateTime<Utc> {
    crate::event_sourcing_v2::event_timestamp(event)
}

impl StatuteRegistry {
    /// The operation counters since the registry was created (or
    /// [`StatuteRegistry::reset_metrics`]).
    ///
    /// Successful calls count by kind: `register`, `update`, `delete`
    /// (also through `archive_statute`), `set_status`, `add_tag` /
    /// `remove_tag`, `add_metadata` / `remove_metadata`; reads are `get`
    /// (with a cache hit or miss) and `get_uncached`; searches are `search`,
    /// `full_text_search`, `fuzzy_search`, `query_by_tag` and
    /// `query_by_jurisdiction`; a webhook trigger is an event recorded while
    /// at least one webhook is subscribed. `validation_failures` counts
    /// counted operations refused for their input (a duplicate id, an
    /// invalid operation, an ETag mismatch); every failed counted operation
    /// is in [`StatuteRegistry::failed_operation_count`].
    pub(crate) fn metrics_snapshot(&self) -> OperationMetrics {
        self.op_metrics.snapshot()
    }

    /// Sets every operation counter to zero.
    pub fn reset_metrics(&self) {
        self.op_metrics.reset();
    }

    /// The number of counted operations (see [`StatuteRegistry::metrics`])
    /// that returned an error.
    pub fn failed_operation_count(&self) -> u64 {
        self.op_metrics.failed()
    }

    /// The health check (see [`StatuteRegistry::health_check`]).
    pub(crate) fn health_check_impl(&self) -> HealthCheckResult {
        let start = std::time::Instant::now();
        let metrics = self.op_metrics.snapshot();
        let mut errors = Vec::new();
        let mut issues = Vec::new();
        let mut component_checks = HashMap::new();

        // Cache: every cached entry must be the current entry.
        let mut stale = 0usize;
        for (id, cached) in self.cache.iter() {
            match self.statutes.get(id) {
                Some(current) if current.etag == cached.etag => {}
                _ => stale += 1,
            }
        }
        let cache = if stale == 0 {
            ComponentHealth::healthy("cache".to_string())
        } else {
            errors.push(format!("{stale} cache entries differ from the registry"));
            ComponentHealth::unhealthy("cache".to_string(), format!("{stale} stale entries"))
        };
        component_checks.insert(
            "cache".to_string(),
            cache
                .with_metric("capacity".to_string(), self.cache.cap().get() as f64)
                .with_metric("current_size".to_string(), self.cache.len() as f64)
                .with_metric("hit_rate".to_string(), metrics.cache_hit_rate())
                .with_metric("stale_entries".to_string(), stale as f64),
        );

        // Indexes: both directions.
        let mut index_errors = Vec::new();
        for (tag, ids) in &self.tag_index {
            for id in ids {
                if !self.statutes.get(id).is_some_and(|e| e.tags.contains(tag)) {
                    index_errors.push(format!("tag index lists '{id}' under '{tag}'"));
                }
            }
        }
        for (jurisdiction, ids) in &self.jurisdiction_index {
            for id in ids {
                if self
                    .statutes
                    .get(id)
                    .is_none_or(|e| &e.jurisdiction != jurisdiction)
                {
                    index_errors.push(format!(
                        "jurisdiction index lists '{id}' under '{jurisdiction}'"
                    ));
                }
            }
        }
        for (id, entry) in &self.statutes {
            for tag in &entry.tags {
                if !self.tag_index.get(tag).is_some_and(|ids| ids.contains(id)) {
                    index_errors.push(format!(
                        "'{id}' is missing from the tag index under '{tag}'"
                    ));
                }
            }
            if !self
                .jurisdiction_index
                .get(&entry.jurisdiction)
                .is_some_and(|ids| ids.contains(id))
            {
                index_errors.push(format!("'{id}' is missing from the jurisdiction index"));
            }
        }
        let index_error_count = index_errors.len();
        let indexes = if index_errors.is_empty() {
            ComponentHealth::healthy("indexes".to_string())
        } else {
            let first = index_errors.first().cloned().unwrap_or_default();
            errors.extend(index_errors);
            ComponentHealth::unhealthy("indexes".to_string(), first)
        };
        component_checks.insert(
            "indexes".to_string(),
            indexes
                .with_metric("tags".to_string(), self.tag_index.len() as f64)
                .with_metric(
                    "jurisdictions".to_string(),
                    self.jurisdiction_index.len() as f64,
                )
                .with_metric("inconsistencies".to_string(), index_error_count as f64),
        );

        // Storage: the current version of every statute is in its history.
        let statute_count = self.statutes.len();
        let version_count: usize = self.versions.values().map(|v| v.len()).sum();
        let missing_versions = self
            .statutes
            .iter()
            .filter(|(id, e)| {
                !self
                    .versions
                    .get(*id)
                    .is_some_and(|v| v.contains_key(&e.version))
            })
            .count();
        if missing_versions > 0 {
            issues.push(format!(
                "{missing_versions} statutes lack their current version in the history"
            ));
        }
        component_checks.insert(
            "storage".to_string(),
            ComponentHealth::healthy("storage".to_string())
                .with_metric("statutes".to_string(), statute_count as f64)
                .with_metric("versions".to_string(), version_count as f64)
                .with_metric(
                    "missing_current_versions".to_string(),
                    missing_versions as f64,
                ),
        );
        let event_count = self.event_store.events.len();
        component_checks.insert(
            "event_store".to_string(),
            ComponentHealth::healthy("event_store".to_string())
                .with_metric("events".to_string(), event_count as f64),
        );

        // Size: the JSON-serialized size of what the registry holds.
        let mut memory_estimate = 0usize;
        let mut measure = |what: &str, bytes: serde_json::Result<Vec<u8>>| match bytes {
            Ok(bytes) => memory_estimate = memory_estimate.saturating_add(bytes.len()),
            Err(e) => issues.push(format!("{what} cannot be measured: {e}")),
        };
        measure("statutes", serde_json::to_vec(&self.statutes));
        measure("versions", serde_json::to_vec(&self.versions));
        measure("events", serde_json::to_vec(&self.event_store.events));
        measure("archive", serde_json::to_vec(&self.archive));

        if statute_count == 0 {
            issues.push("Registry is empty".to_string());
        }
        if statute_count > 100_000 {
            issues.push("Registry has very large number of statutes (>100k)".to_string());
        }
        if event_count > 1_000_000 {
            issues.push("Event store has very large number of events (>1M)".to_string());
        }
        let status = if !errors.is_empty() {
            HealthStatus::Unhealthy { errors }
        } else if !issues.is_empty() {
            HealthStatus::Degraded { issues }
        } else {
            HealthStatus::Healthy
        };
        HealthCheckResult {
            status,
            timestamp: self.clock.now(),
            statute_count,
            version_count,
            event_count,
            cache_hit_rate: metrics.cache_hit_rate(),
            archived_count: self.archive.count(),
            memory_estimate_bytes: memory_estimate,
            check_duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
            component_checks,
        }
    }

    /// The similarity of two entries (see the [module documentation](self)).
    pub(crate) fn similarity_impl(entry1: &StatuteEntry, entry2: &StatuteEntry) -> SimilarityScore {
        let title = set_cosine(
            &word_set(&entry1.statute.title),
            &word_set(&entry2.statute.title),
        );
        let body = set_cosine(&word_set(&body_text(entry1)), &word_set(&body_text(entry2)));
        let refs1: HashSet<&String> = entry1.references.iter().collect();
        let refs2: HashSet<&String> = entry2.references.iter().collect();
        let content = if refs1.is_empty() && refs2.is_empty() {
            body
        } else {
            (body + jaccard(&refs1, &refs2)) / 2.0
        };
        let tags1: HashSet<&String> = entry1.tags.iter().collect();
        let tags2: HashSet<&String> = entry2.tags.iter().collect();
        SimilarityScore::new(title, content, jaccard(&tags1, &tags2))
    }

    /// Records a provenance entry (the registry keeps the latest
    /// [`DEFAULT_LINEAGE_CAPACITY`]).
    pub(crate) fn record_lineage_impl(&mut self, entry: LineageEntry) {
        self.lineage.record(entry);
    }

    /// Records that `actor` performed `operation` on `statute_id`, stamped
    /// with the registry's clock.
    pub fn record_lineage_operation(
        &mut self,
        statute_id: impl Into<String>,
        operation: LineageOperation,
        actor: impl Into<String>,
    ) {
        let mut entry = LineageEntry::new(statute_id.into(), operation, actor.into());
        entry.timestamp = self.clock.now();
        self.lineage.record(entry);
    }

    /// The recorded provenance of `statute_id`, oldest first.
    pub fn lineage_of(&self, statute_id: &str) -> Vec<&LineageEntry> {
        self.lineage.get_lineage(statute_id)
    }

    /// The recorded provenance entries of one operation kind (`"Created"`,
    /// `"Imported"`, `"Derived"`, `"Merged"`, `"Enriched"`, `"Validated"`,
    /// `"Transformed"`), oldest first.
    pub fn lineage_by_operation(&self, operation_type: &str) -> Vec<&LineageEntry> {
        self.lineage.get_by_operation(operation_type)
    }

    /// The whole provenance store.
    pub fn lineage(&self) -> &DataLineage {
        &self.lineage
    }

    /// PII detections per statute with at least one, by `detector`.
    fn pii_findings(&self, detector: &PiiDetector) -> Vec<(String, usize)> {
        self.statutes
            .iter()
            .map(|(id, entry)| (id.clone(), detector.scan(id, &pii_text(entry)).pii_count))
            .filter(|(_, count)| *count > 0)
            .collect()
    }

    fn average_quality(&self) -> f64 {
        if self.statutes.is_empty() {
            return 0.0;
        }
        let total: f64 = self
            .statutes
            .values()
            .map(|e| self.calculate_quality_score(e).overall)
            .sum();
        total / self.statutes.len() as f64
    }

    /// The audit report (see [`StatuteRegistry::generate_audit_report`]).
    pub(crate) fn audit_report_impl(&self, config: &AuditReportConfig) -> AuditReport {
        let now = self.clock.now();
        let metrics = self.op_metrics.snapshot();
        let pii = self.pii_findings(&PiiDetector::new());
        let pii_detections: usize = pii.iter().map(|(_, n)| n).sum();
        let avg_quality = self.average_quality();
        let in_period = |t: DateTime<Utc>| {
            config.start_date.is_none_or(|start| t >= start)
                && config.end_date.is_none_or(|end| t <= end)
        };
        let events: Vec<&RegistryEvent> = self
            .event_store
            .events
            .iter()
            .filter(|e| in_period(event_time(e)))
            .collect();
        let total_operations = usize::try_from(metrics.total_operations()).unwrap_or(usize::MAX);

        let opt_time = |t: Option<DateTime<Utc>>| t.map(|t| t.to_rfc3339()).unwrap_or_default();
        let mut rows = vec![
            Row::new("summary", "generated_at", now.to_rfc3339()),
            Row::new("summary", "period_start", opt_time(config.start_date)),
            Row::new("summary", "period_end", opt_time(config.end_date)),
            Row::new("summary", "total_statutes", self.statutes.len()),
            Row::new("summary", "total_events", self.event_store.events.len()),
            Row::new("summary", "events_in_period", events.len()),
            Row::new("summary", "total_operations", total_operations),
            Row::new("summary", "pii_detections", pii_detections),
            Row::new("summary", "avg_quality_score", format!("{avg_quality:.4}")),
        ];
        if config.include_operations {
            for (key, value) in [
                ("registrations", metrics.registrations),
                ("updates", metrics.updates),
                ("reads", metrics.reads),
                ("searches", metrics.searches),
                ("deletes", metrics.deletes),
                ("status_changes", metrics.status_changes),
                ("tag_operations", metrics.tag_operations),
                ("metadata_operations", metrics.metadata_operations),
                ("cache_hits", metrics.cache_hits),
                ("cache_misses", metrics.cache_misses),
                ("webhook_triggers", metrics.webhook_triggers),
                ("validation_failures", metrics.validation_failures),
                ("failed_operations", self.op_metrics.failed()),
            ] {
                rows.push(Row::new("operations", key, value));
            }
        }
        if config.include_events {
            for event in &events {
                rows.push(
                    Row::new(
                        "events",
                        crate::event_sourcing_v2::event_type_name(event),
                        crate::event_sourcing_v2::event_statute_id(event),
                    )
                    .at(event_time(event)),
                );
            }
        }
        if config.include_quality {
            let mut ids: Vec<&String> = self.statutes.keys().collect();
            ids.sort();
            for id in ids {
                if let Some(entry) = self.statutes.get(id) {
                    let score = self.calculate_quality_score(entry).overall;
                    rows.push(Row::new("quality", id.as_str(), format!("{score:.4}")));
                }
            }
        }
        if config.include_pii_scans {
            let mut pii = pii.clone();
            pii.sort();
            for (id, count) in pii {
                rows.push(Row::new("pii", id, count));
            }
        }
        let content = report::render(&config.title, &rows, config.format);
        let mut report = AuditReport::new(
            config.title.clone(),
            (config.start_date, config.end_date),
            self.statutes.len(),
            self.event_store.events.len(),
            total_operations,
            pii_detections,
            avg_quality,
            content,
            config.format,
        );
        report.generated_at = now;
        report
    }

    /// The dashboard (see
    /// [`StatuteRegistry::generate_compliance_dashboard_with`]).
    pub(crate) fn dashboard_impl(
        &self,
        quality_threshold: f64,
        sovereignty: Option<&DataSovereigntyConfig>,
    ) -> ComplianceDashboard {
        let now = self.clock.now();
        let assessments = self.assess_all_quality();
        let low_quality = assessments
            .iter()
            .filter(|a| !a.score.meets_threshold(quality_threshold))
            .count();
        let avg_quality = if assessments.is_empty() {
            0.0
        } else {
            assessments.iter().map(|a| a.score.overall).sum::<f64>() / assessments.len() as f64
        };
        let with_pii = self.pii_findings(&PiiDetector::new()).len();
        let pending_retention = self.due_for_archiving(now).len();
        let violations = sovereignty.map_or(0, |config| {
            self.statutes
                .keys()
                .filter(|id| !self.residency_permitted(id, config))
                .count()
        });
        let mut dashboard = ComplianceDashboard::new(
            self.statutes.len(),
            with_pii,
            pending_retention,
            avg_quality,
            low_quality,
            self.event_store.events.len(),
            usize::try_from(self.op_metrics.failed()).unwrap_or(usize::MAX),
            violations,
        );
        dashboard.generated_at = now;
        dashboard
    }

    /// The compliance dashboard with data-sovereignty violations counted
    /// against `sovereignty`: statutes whose residency is unknown or a
    /// region the deployment may not hold
    /// ([`DataSovereigntyConfig::is_region_allowed`]).
    ///
    /// `statutes_with_pii` counts statutes in which
    /// [`PiiDetector::new`] finds PII in the text or metadata;
    /// `statutes_pending_retention` counts the statutes the registry's
    /// retention policy would archive now (a dry run of
    /// [`StatuteRegistry::apply_retention_policy`]); `failed_operations` is
    /// [`StatuteRegistry::failed_operation_count`].
    pub fn generate_compliance_dashboard_with(
        &self,
        quality_threshold: f64,
        sovereignty: &DataSovereigntyConfig,
    ) -> ComplianceDashboard {
        self.dashboard_impl(quality_threshold, Some(sovereignty))
    }
}

#[cfg(test)]
mod tests;
