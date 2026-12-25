//! Datadog integration for audit trail export.
//!
//! [`DatadogExporter`] turns audit records into Datadog log entries and
//! metric series and, with the `net` feature (on by default), sends them:
//!
//! * logs: `POST <api_endpoint>/api/v2/logs` (the Logs HTTP intake), JSON
//!   arrays gzip-compressed, header `DD-API-KEY`; batches follow Datadog's
//!   documented limits ([`MAX_LOGS_PER_BATCH`] entries,
//!   [`MAX_LOG_PAYLOAD_BYTES`] uncompressed per request, [`MAX_LOG_BYTES`]
//!   per entry; a larger entry is refused before anything is sent instead
//!   of being truncated by the intake);
//! * metrics: `POST <metrics endpoint>/api/v1/series` with the series
//!   format of [`DatadogMetric`]. The metrics endpoint is the API host of
//!   the same Datadog site (`https://http-intake.logs.<site>` gives
//!   `https://api.<site>`), or the one set with
//!   [`DatadogExporter::with_metrics_endpoint`].
//!
//! A send is reported as delivered only after Datadog answered `202
//! Accepted`. Requests are not repeated automatically (a repeated log batch
//! would be ingested twice): `408`, `429` and `503` answers mean "not
//! accepted, try later"; a broken connection, a timeout or a `500` / `502`
//! / `504` answer is reported as an unknown outcome
//! ([`AuditError::is_outcome_unknown`]). When a later batch fails, the
//! error says how many entries earlier batches delivered. An empty API key
//! is a not-configured error.

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[cfg(feature = "net")]
mod client;
#[cfg(feature = "net")]
pub use client::DatadogDelivery;

/// Most log entries in one intake request (Datadog limit).
pub const MAX_LOGS_PER_BATCH: usize = 1000;

/// Largest uncompressed payload of one log intake request (Datadog limit:
/// 5 MB).
pub const MAX_LOG_PAYLOAD_BYTES: usize = 5_000_000;

/// Largest single log entry (Datadog limit: 1 MB).
pub const MAX_LOG_BYTES: usize = 1_000_000;

/// Largest uncompressed payload of one metrics request sent by this crate
/// (Datadog accepts 3.2 MB compressed; this crate sends uncompressed
/// series and stays below that).
pub const MAX_METRICS_PAYLOAD_BYTES: usize = 3_000_000;

/// Configuration for Datadog API.
#[derive(Clone)]
pub struct DatadogConfig {
    /// Datadog API endpoint (e.g., "<https://http-intake.logs.datadoghq.com>")
    pub api_endpoint: String,
    /// Datadog API key
    pub api_key: String,
    /// Service name for logs
    pub service: String,
    /// Environment (e.g., "production", "staging")
    pub environment: String,
    /// Hostname
    pub hostname: String,
    /// Additional tags
    pub tags: Vec<String>,
}

impl std::fmt::Debug for DatadogConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatadogConfig")
            .field("api_endpoint", &self.api_endpoint)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    "REDACTED"
                },
            )
            .field("service", &self.service)
            .field("environment", &self.environment)
            .field("hostname", &self.hostname)
            .field("tags", &self.tags)
            .finish()
    }
}

impl Default for DatadogConfig {
    fn default() -> Self {
        let hostname = hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_else(|| "unknown".to_string());

        Self {
            api_endpoint: "https://http-intake.logs.datadoghq.com".to_string(),
            api_key: String::new(),
            service: "legalis-audit".to_string(),
            environment: "production".to_string(),
            hostname,
            tags: vec!["source:legalis".to_string()],
        }
    }
}

impl DatadogConfig {
    /// Creates a new Datadog configuration.
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            ..Default::default()
        }
    }

    /// Sets the service name.
    pub fn with_service(mut self, service: String) -> Self {
        self.service = service;
        self
    }

    /// Sets the environment.
    pub fn with_environment(mut self, environment: String) -> Self {
        self.environment = environment;
        self
    }

    /// Sets the hostname.
    pub fn with_hostname(mut self, hostname: String) -> Self {
        self.hostname = hostname;
        self
    }

    /// Adds tags.
    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    /// Adds a single tag.
    pub fn add_tag(mut self, tag: String) -> Self {
        self.tags.push(tag);
        self
    }

    /// The metrics API host of the Datadog site of `api_endpoint`
    /// (`https://http-intake.logs.<site>` gives `https://api.<site>`).
    pub fn metrics_endpoint(&self) -> Option<String> {
        let rest = self
            .api_endpoint
            .trim()
            .trim_end_matches('/')
            .strip_prefix("https://http-intake.logs.")?;
        (!rest.is_empty() && !rest.contains('/')).then(|| format!("https://api.{rest}"))
    }
}

/// Datadog log entry format.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DatadogLog {
    /// Source
    #[serde(rename = "ddsource")]
    dd_source: String,
    /// Tags
    #[serde(rename = "ddtags")]
    dd_tags: String,
    /// Hostname
    hostname: String,
    /// Message
    message: String,
    /// Service
    service: String,
    /// Status (info, warning, error)
    status: String,
    /// Timestamp (milliseconds since the Unix epoch)
    timestamp: i64,
    /// Additional attributes
    #[serde(flatten)]
    attributes: HashMap<String, serde_json::Value>,
}

/// A Datadog metric series (the format of `/api/v1/series`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatadogMetric {
    /// Metric name
    metric: String,
    /// Metric type (gauge, count, rate)
    #[serde(rename = "type")]
    metric_type: String,
    /// Points (timestamp in seconds, value)
    points: Vec<(i64, f64)>,
    /// Tags
    tags: Vec<String>,
    /// Host
    host: String,
}

impl DatadogMetric {
    /// The metric name.
    pub fn name(&self) -> &str {
        &self.metric
    }

    /// The metric type (`count` or `gauge`).
    pub fn metric_type(&self) -> &str {
        &self.metric_type
    }

    /// The points (seconds since the Unix epoch, value).
    pub fn points(&self) -> &[(i64, f64)] {
        &self.points
    }

    /// The tags.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }
}

/// Datadog exporter for audit records.
pub struct DatadogExporter {
    config: DatadogConfig,
    #[cfg(feature = "net")]
    transport: client::Transport,
}

impl std::fmt::Debug for DatadogExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatadogExporter")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl DatadogExporter {
    /// Creates a new Datadog exporter.
    pub fn new(config: DatadogConfig) -> Self {
        Self {
            config,
            #[cfg(feature = "net")]
            transport: client::Transport::default(),
        }
    }

    /// The configuration.
    pub fn config(&self) -> &DatadogConfig {
        &self.config
    }

    /// Converts an audit record to Datadog log format.
    fn to_datadog_log(&self, record: &AuditRecord) -> AuditResult<DatadogLog> {
        let tags = std::iter::once(format!("env:{}", self.config.environment))
            .chain(self.config.tags.iter().cloned())
            .collect::<Vec<_>>()
            .join(",");

        let message = format!(
            "Audit event: {} for statute {} by {:?}",
            match record.event_type {
                crate::EventType::AutomaticDecision => "AutomaticDecision",
                crate::EventType::DiscretionaryReview => "DiscretionaryReview",
                crate::EventType::HumanOverride => "HumanOverride",
                crate::EventType::Appeal => "Appeal",
                crate::EventType::StatuteModified => "StatuteModified",
                crate::EventType::SimulationRun => "SimulationRun",
            },
            record.statute_id,
            record.actor
        );

        let value = |v: serde_json::Result<serde_json::Value>| {
            v.map_err(|e| AuditError::ExportError(format!("Datadog log attribute: {e}")))
        };
        let mut attributes = HashMap::new();
        attributes.insert("audit_id".to_string(), serde_json::json!(record.id));
        attributes.insert(
            "event_type".to_string(),
            value(serde_json::to_value(&record.event_type))?,
        );
        attributes.insert(
            "actor".to_string(),
            value(serde_json::to_value(&record.actor))?,
        );
        attributes.insert(
            "statute_id".to_string(),
            serde_json::json!(&record.statute_id),
        );
        attributes.insert(
            "subject_id".to_string(),
            serde_json::json!(record.subject_id),
        );
        attributes.insert(
            "context".to_string(),
            value(serde_json::to_value(&record.context))?,
        );
        attributes.insert(
            "result".to_string(),
            value(serde_json::to_value(&record.result))?,
        );
        attributes.insert(
            "record_hash".to_string(),
            serde_json::json!(&record.record_hash),
        );
        if let Some(prev_hash) = &record.previous_hash {
            attributes.insert("previous_hash".to_string(), serde_json::json!(prev_hash));
        }

        Ok(DatadogLog {
            dd_source: "legalis".to_string(),
            dd_tags: tags,
            hostname: self.config.hostname.clone(),
            message,
            service: self.config.service.clone(),
            status: "info".to_string(),
            timestamp: record.timestamp.timestamp_millis(),
            attributes,
        })
    }

    /// Exports a single audit record to Datadog log JSON format.
    pub fn export_log(&self, record: &AuditRecord) -> AuditResult<String> {
        let log = self.to_datadog_log(record)?;
        serde_json::to_string(&log).map_err(|e| AuditError::ExportError(e.to_string()))
    }

    /// Exports multiple audit records to Datadog log JSON format.
    pub fn export_logs(&self, records: &[AuditRecord]) -> AuditResult<Vec<String>> {
        records
            .iter()
            .map(|record| self.export_log(record))
            .collect()
    }

    /// Creates a count metric (for example the number of audit events of
    /// one kind in an interval) for this exporter's host.
    pub fn create_count_metric(
        &self,
        metric_name: &str,
        count: f64,
        timestamp: DateTime<Utc>,
        tags: Vec<String>,
    ) -> DatadogMetric {
        self.metric("count", metric_name, count, timestamp, tags)
    }

    /// Creates a gauge metric for this exporter's host.
    pub fn create_gauge_metric(
        &self,
        metric_name: &str,
        value: f64,
        timestamp: DateTime<Utc>,
        tags: Vec<String>,
    ) -> DatadogMetric {
        self.metric("gauge", metric_name, value, timestamp, tags)
    }

    fn metric(
        &self,
        kind: &str,
        metric_name: &str,
        value: f64,
        timestamp: DateTime<Utc>,
        tags: Vec<String>,
    ) -> DatadogMetric {
        DatadogMetric {
            metric: metric_name.to_string(),
            metric_type: kind.to_string(),
            points: vec![(timestamp.timestamp(), value)],
            tags,
            host: self.config.hostname.clone(),
        }
    }

    /// Exports a metric to JSON format.
    pub fn export_metric(&self, metric: &DatadogMetric) -> AuditResult<String> {
        serde_json::to_string(metric).map_err(|e| AuditError::ExportError(e.to_string()))
    }

    /// Exports multiple metrics to the JSON body of `/api/v1/series`.
    pub fn export_metrics(&self, metrics: &[DatadogMetric]) -> AuditResult<String> {
        let payload = serde_json::json!({
            "series": metrics
        });
        serde_json::to_string(&payload).map_err(|e| AuditError::ExportError(e.to_string()))
    }
}

#[cfg(test)]
#[path = "datadog_tests.rs"]
mod tests;
