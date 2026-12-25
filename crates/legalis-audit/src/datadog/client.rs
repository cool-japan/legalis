//! Sending logs and metrics to Datadog over legalis-net's HTTP client.

use super::{
    DatadogExporter, DatadogMetric, MAX_LOG_BYTES, MAX_LOG_PAYLOAD_BYTES, MAX_LOGS_PER_BATCH,
    MAX_METRICS_PAYLOAD_BYTES,
};
use crate::net_export::{self, batches};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, RetryPolicy};
use std::sync::Mutex;
use std::time::Duration;

/// Connection settings of a [`DatadogExporter`].
///
/// The HTTP options live in a mutex so that the exporter keeps the unwind
/// safety it had in 0.1.6 (a TLS client identity is not unwind safe).
#[derive(Debug)]
pub(super) struct Transport {
    http_options: Mutex<HttpClientOptions>,
    metrics_endpoint: Option<String>,
    attempt_timeout: Duration,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            http_options: Mutex::new(HttpClientOptions::new()),
            metrics_endpoint: None,
            attempt_timeout: net_export::DEFAULT_ATTEMPT_TIMEOUT,
        }
    }
}

/// What a send delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DatadogDelivery {
    /// Log entries or metric series that Datadog accepted.
    pub entries: usize,
    /// Requests sent (one per batch).
    pub requests: usize,
}

const LOGS_PATH: &str = "/api/v2/logs";
const SERIES_PATH: &str = "/api/v1/series";

impl DatadogExporter {
    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(self, options: HttpClientOptions) -> Self {
        if let Ok(mut current) = self.transport.http_options.lock() {
            *current = options;
        }
        self
    }

    /// Sends metrics to `endpoint` (the API host, for example
    /// `https://api.datadoghq.eu`) instead of the one derived from
    /// `api_endpoint`.
    #[must_use]
    pub fn with_metrics_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.transport.metrics_endpoint = Some(endpoint.into());
        self
    }

    /// The limit of one request attempt (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.transport.attempt_timeout = timeout;
        self
    }

    fn api_key(&self) -> AuditResult<&str> {
        let key = self.config.api_key.trim();
        if key.is_empty() {
            return Err(AuditError::not_configured("Datadog API key"));
        }
        Ok(key)
    }

    fn options(&self) -> HttpClientOptions {
        self.transport
            .http_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sends `records` as log entries to the Logs intake (see the module
    /// documentation), blocking the calling thread (also inside a Tokio
    /// runtime).
    ///
    /// # Errors
    ///
    /// See [`DatadogExporter::send_logs_async`].
    pub fn send_logs(&self, records: &[AuditRecord]) -> AuditResult<DatadogDelivery> {
        net_export::block_on(|| self.send_logs_async(records))
    }

    /// Sends `records` as log entries to the Logs intake.
    ///
    /// # Errors
    ///
    /// A not-configured error without an API key or endpoint;
    /// [`AuditError::ExportError`] for an entry larger than
    /// [`MAX_LOG_BYTES`] (nothing is sent then), a refused request (`4xx`,
    /// including `408` / `429` "try later") and other failures; an
    /// outcome-unknown error ([`AuditError::is_outcome_unknown`]) when a
    /// batch may or may not have been ingested. When an error follows
    /// accepted batches, its message says how many entries were delivered.
    pub async fn send_logs_async(&self, records: &[AuditRecord]) -> AuditResult<DatadogDelivery> {
        let key = self.api_key()?;
        let base = net_export::endpoint(&self.config.api_endpoint, false, "Datadog logs")?;
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            let entry = self.export_log(record)?;
            if entry.len() > MAX_LOG_BYTES {
                return Err(AuditError::ExportError(format!(
                    "Datadog: the log entry of record {} is {} bytes, more than the intake \
                     accepts ({MAX_LOG_BYTES}); nothing was sent",
                    record.id,
                    entry.len()
                )));
            }
            entries.push(entry);
        }
        let batches = batches(&entries, MAX_LOGS_PER_BATCH, MAX_LOG_PAYLOAD_BYTES);
        let client = net_export::client(
            self.options(),
            RetryPolicy::no_retries(),
            self.transport.attempt_timeout,
        )?;
        let url = format!("{base}{LOGS_PATH}");
        let mut delivered = DatadogDelivery {
            entries: 0,
            requests: 0,
        };
        for batch in batches {
            let body = oxiarc_deflate::gzip_compress(batch.payload.as_bytes(), 6)
                .map_err(|e| AuditError::ExportError(format!("Datadog: gzip: {e}")))?;
            let request = Request::post(&url)?
                .header("DD-API-KEY", key)?
                .header("Accept", "application/json")?
                .header("Content-Encoding", "gzip")?
                .body(body, "application/json")?;
            if let Err(e) = client.send(request).await {
                return Err(net_export::after_delivering(
                    net_export::classify(e, false, "Datadog log intake"),
                    delivered.entries,
                    delivered.requests,
                ));
            }
            delivered.entries += batch.count;
            delivered.requests += 1;
        }
        Ok(delivered)
    }

    /// Sends metric series to `/api/v1/series`, blocking the calling
    /// thread.
    ///
    /// # Errors
    ///
    /// See [`DatadogExporter::send_metrics_async`].
    pub fn send_metrics(&self, metrics: &[DatadogMetric]) -> AuditResult<DatadogDelivery> {
        net_export::block_on(|| self.send_metrics_async(metrics))
    }

    /// Sends metric series to `/api/v1/series`.
    ///
    /// # Errors
    ///
    /// As [`DatadogExporter::send_logs_async`]; a not-configured error when
    /// no metrics endpoint is set and none can be derived;
    /// [`AuditError::ExportError`] for a value that is not finite.
    pub async fn send_metrics_async(
        &self,
        metrics: &[DatadogMetric],
    ) -> AuditResult<DatadogDelivery> {
        let key = self.api_key()?;
        let endpoint = self
            .transport
            .metrics_endpoint
            .clone()
            .or_else(|| self.config.metrics_endpoint())
            .ok_or_else(|| AuditError::not_configured("Datadog metrics endpoint"))?;
        let base = net_export::endpoint(&endpoint, false, "Datadog metrics")?;
        let mut series = Vec::with_capacity(metrics.len());
        for metric in metrics {
            if metric.points.iter().any(|(_, v)| !v.is_finite()) {
                return Err(AuditError::ExportError(format!(
                    "Datadog: metric {:?} has a value that is not finite; nothing was sent",
                    metric.metric
                )));
            }
            let text = serde_json::to_string(metric)
                .map_err(|e| AuditError::ExportError(format!("Datadog metric: {e}")))?;
            if text.len() + 16 > MAX_METRICS_PAYLOAD_BYTES {
                return Err(AuditError::ExportError(format!(
                    "Datadog: metric {:?} is too large; nothing was sent",
                    metric.metric
                )));
            }
            series.push(text);
        }
        let client = net_export::client(
            self.options(),
            RetryPolicy::no_retries(),
            self.transport.attempt_timeout,
        )?;
        let url = format!("{base}{SERIES_PATH}");
        let mut delivered = DatadogDelivery {
            entries: 0,
            requests: 0,
        };
        for batch in batches(&series, usize::MAX, MAX_METRICS_PAYLOAD_BYTES - 16) {
            let body = format!("{{\"series\":{}}}", batch.payload);
            let request = Request::post(&url)?
                .header("DD-API-KEY", key)?
                .header("Accept", "application/json")?
                .body(body.into_bytes(), "application/json")?;
            if let Err(e) = client.send(request).await {
                return Err(net_export::after_delivering(
                    net_export::classify(e, false, "Datadog metrics intake"),
                    delivered.entries,
                    delivered.requests,
                ));
            }
            delivered.entries += batch.count;
            delivered.requests += 1;
        }
        Ok(delivered)
    }
}
