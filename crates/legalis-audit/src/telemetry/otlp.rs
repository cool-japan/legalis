//! OTLP/HTTP export with the JSON encoding.

use super::{AuditMetrics, AuditSpan, TraceContext, is_trace_id};
use crate::contexts::TELEMETRY_ID_DOMAIN;
use crate::integrity::record_set::record_leaf;
use crate::net_export;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::encoding::hex_encode;
use legalis_net::http::Request;
use legalis_net::{HttpClientOptions, NetError};
use serde_json::{Value, json};
use std::time::Duration;

/// Most spans in one request.
const MAX_BATCH_SPANS: usize = 512;
/// Largest JSON of the spans of one request, before compression.
const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;

/// What an export delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OtlpDelivery {
    /// Spans or data points the collector accepted.
    pub items: usize,
    /// Batches sent.
    pub requests: usize,
}

/// Sends audit records as spans, and [`AuditMetrics`] as metrics, to an
/// OpenTelemetry collector over OTLP/HTTP (JSON encoding, gzip).
///
/// A record becomes a span of zero length at the record's time, with the
/// attributes of [`AuditSpan`]. Its ids are derived from the record's id, so
/// exporting a record again gives the same span.
///
/// The answers 429, 502, 503 and 504, which OTLP declares retryable, are
/// retried ([`OtlpExporter::with_retry`]); nothing else is.
pub struct OtlpExporter {
    endpoint: String,
    allow_http: bool,
    service_name: String,
    headers: Vec<(String, String)>,
    attempts: u32,
    retry_delay: Duration,
    http: net_export::HttpSettings,
}

impl std::fmt::Debug for OtlpExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("OtlpExporter")
            .field("endpoint", &legalis_net::redact::redact_url(&self.endpoint))
            .field("service_name", &self.service_name)
            .field("headers", &headers)
            .finish_non_exhaustive()
    }
}

impl OtlpExporter {
    /// An exporter to the collector at `endpoint`, the base URL below which
    /// `/v1/traces` and `/v1/metrics` lie. It must be `https`.
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            allow_http: false,
            service_name: "legalis-audit".into(),
            headers: Vec::new(),
            attempts: 3,
            retry_delay: Duration::from_secs(1),
            http: net_export::HttpSettings::default(),
        }
    }

    /// An exporter that also accepts an `http` endpoint, for a collector on
    /// the same host: records and headers travel unencrypted.
    pub fn plain_http(endpoint: impl Into<String>) -> Self {
        Self {
            allow_http: true,
            ..Self::new(endpoint)
        }
    }

    /// Adds a header to every request, for example `Authorization`.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The `service.name` of the resource (default `legalis-audit`).
    #[must_use]
    pub fn with_service_name(mut self, name: impl Into<String>) -> Self {
        self.service_name = name.into();
        self
    }

    /// The number of attempts per request (default 3, at least 1) and the
    /// pause after the first, doubled each time (default 1 s).
    #[must_use]
    pub fn with_retry(mut self, attempts: u32, delay: Duration) -> Self {
        self.attempts = attempts.max(1);
        self.retry_delay = delay;
        self
    }

    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// The limit of one request (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.http.attempt_timeout = timeout;
        self
    }

    /// Exports `records` as spans, blocking the calling thread (also inside
    /// a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`OtlpExporter::export_records_async`].
    pub fn export_records(
        &self,
        records: &[AuditRecord],
        parent: Option<&TraceContext>,
    ) -> AuditResult<OtlpDelivery> {
        net_export::block_on(|| self.export_records_async(records, parent))
    }

    /// Exports `records` as spans, children of `parent` when there is one
    /// and the roots of their own traces otherwise.
    ///
    /// # Errors
    ///
    /// A not-configured error without an endpoint;
    /// [`AuditError::InvalidRecord`] for an invalid parent;
    /// [`AuditError::ExportError`] when the collector refused the request or
    /// rejected some of the spans (`partialSuccess`); an outcome-unknown
    /// error when it may or may not have accepted them.
    pub async fn export_records_async(
        &self,
        records: &[AuditRecord],
        parent: Option<&TraceContext>,
    ) -> AuditResult<OtlpDelivery> {
        if parent.is_some_and(|p| !p.is_valid()) {
            return Err(AuditError::InvalidRecord(
                "the parent is not a valid trace context".into(),
            ));
        }
        let spans = records
            .iter()
            .map(|r| span(r, parent).map(|s| s.to_string()))
            .collect::<AuditResult<Vec<_>>>()?;
        let url = self.url("traces")?;
        let mut delivered = OtlpDelivery {
            items: 0,
            requests: 0,
        };
        for batch in net_export::batches(&spans, MAX_BATCH_SPANS, MAX_BATCH_BYTES) {
            let body = format!(
                r#"{{"resourceSpans":[{{"resource":{},"scopeSpans":[{{"scope":{},"spans":{}}}]}}]}}"#,
                self.resource(),
                scope(),
                batch.payload
            );
            self.post(&url, &body, "rejectedSpans").await.map_err(|e| {
                net_export::after_delivering(e, delivered.items, delivered.requests)
            })?;
            delivered.items += batch.count;
            delivered.requests += 1;
        }
        Ok(delivered)
    }

    /// Exports the counters, blocking the calling thread (also inside a
    /// Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`OtlpExporter::export_metrics_async`].
    pub fn export_metrics(
        &self,
        metrics: &AuditMetrics,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> AuditResult<OtlpDelivery> {
        net_export::block_on(|| self.export_metrics_async(metrics, since, now))
    }

    /// Exports the counters as cumulative sums that were counted from
    /// `since` to `now`.
    ///
    /// # Errors
    ///
    /// As [`OtlpExporter::export_records_async`].
    pub async fn export_metrics_async(
        &self,
        metrics: &AuditMetrics,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> AuditResult<OtlpDelivery> {
        let (since, now) = (nanos(since)?, nanos(now)?);
        let sums: Vec<Value> = metrics
            .to_otel_metrics()
            .into_iter()
            .map(|(name, value)| {
                json!({
                    "name": name,
                    "unit": "1",
                    "sum": {
                        // AGGREGATION_TEMPORALITY_CUMULATIVE
                        "aggregationTemporality": 2,
                        "isMonotonic": true,
                        "dataPoints": [{
                            "startTimeUnixNano": since,
                            "timeUnixNano": now,
                            "asInt": value.to_string(),
                        }]
                    }
                })
            })
            .collect();
        let items = sums.len();
        let body = json!({
            "resourceMetrics": [{
                "resource": self.resource(),
                "scopeMetrics": [{ "scope": scope(), "metrics": sums }]
            }]
        });
        self.post(
            &self.url("metrics")?,
            &body.to_string(),
            "rejectedDataPoints",
        )
        .await?;
        Ok(OtlpDelivery { items, requests: 1 })
    }

    fn url(&self, signal: &str) -> AuditResult<String> {
        let base = net_export::endpoint(&self.endpoint, self.allow_http, "OTLP collector")?;
        Ok(format!("{base}/v1/{signal}"))
    }

    fn resource(&self) -> Value {
        json!({ "attributes": [attribute("service.name", &self.service_name)] })
    }

    async fn post(&self, url: &str, body: &str, rejected: &str) -> AuditResult<()> {
        let body = oxiarc_deflate::gzip_compress(body.as_bytes(), 6)
            .map_err(|e| AuditError::ExportError(format!("OTLP: gzip: {e}")))?;
        let client = self.http.client()?;
        let mut attempt = 1;
        let mut delay = self.retry_delay;
        let response = loop {
            let mut request = Request::post(url)?
                .header("Content-Encoding", "gzip")?
                .body(body.clone(), "application/json")?;
            for (name, value) in &self.headers {
                request = request.header(name, value)?;
            }
            match client.send(request).await {
                Ok(response) => break response,
                Err(NetError::Status {
                    status: 429 | 502 | 503 | 504,
                    ..
                }) if attempt < self.attempts => {
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2);
                    attempt += 1;
                }
                Err(e) => return Err(net_export::classify(e, false, "OTLP collector")),
            }
        };
        check_answer(response.body(), rejected)
    }
}

/// A 200 answer can still report rejected items.
fn check_answer(body: &[u8], rejected: &str) -> AuditResult<()> {
    let unknown =
        || AuditError::outcome_unknown("OTLP collector: the answer is not an OTLP answer");
    let answer: Value = serde_json::from_slice(body).map_err(|_| unknown())?;
    let partial = match answer
        .as_object()
        .ok_or_else(unknown)?
        .get("partialSuccess")
    {
        None | Some(Value::Null) => return Ok(()),
        Some(partial) => partial,
    };
    let count = match partial.get(rejected) {
        None | Some(Value::Null) => 0,
        Some(Value::String(n)) => n.parse::<i64>().map_err(|_| unknown())?,
        Some(n) => n.as_i64().ok_or_else(unknown)?,
    };
    let message = net_export::one_line(
        partial
            .get("errorMessage")
            .and_then(Value::as_str)
            .unwrap_or(""),
        500,
    );
    if count != 0 {
        return Err(AuditError::ExportError(format!(
            "the OTLP collector rejected {count} items: {message}"
        )));
    }
    if !message.is_empty() {
        tracing::warn!(%message, "the OTLP collector accepted the data with a warning");
    }
    Ok(())
}

fn scope() -> Value {
    json!({ "name": "legalis-audit", "version": env!("CARGO_PKG_VERSION") })
}

fn attribute(name: &str, value: &str) -> Value {
    json!({ "key": name, "value": { "stringValue": value } })
}

/// Nanoseconds since the epoch, as the JSON encoding writes 64-bit integers.
fn nanos(time: DateTime<Utc>) -> AuditResult<String> {
    time.timestamp_nanos_opt()
        .filter(|n| *n >= 0)
        .map(|n| n.to_string())
        .ok_or_else(|| AuditError::InvalidRecord(format!("OTLP cannot express the time {time}")))
}

fn span(record: &AuditRecord, parent: Option<&TraceContext>) -> AuditResult<Value> {
    let ids = record_leaf(TELEMETRY_ID_DOMAIN, record.id, "");
    let own_trace = hex_encode(&ids[..16]);
    let span_id = hex_encode(&ids[16..24]);
    if !is_trace_id(&own_trace, 32) || !is_trace_id(&span_id, 16) {
        return Err(AuditError::InvalidRecord(format!(
            "record {} has no valid span id",
            record.id
        )));
    }
    let described = AuditSpan::from_record(record);
    let mut attributes: Vec<(&String, &String)> = described.attributes().iter().collect();
    attributes.sort();
    let attributes: Vec<Value> = attributes
        .into_iter()
        .map(|(name, value)| attribute(name, value))
        .collect();
    let time = nanos(record.timestamp)?;
    let mut span = json!({
        "traceId": parent.map_or(own_trace.as_str(), |p| p.trace_id.as_str()),
        "spanId": span_id,
        "name": AuditSpan::span_name(&record.event_type),
        // SPAN_KIND_INTERNAL
        "kind": 1,
        "startTimeUnixNano": time,
        "endTimeUnixNano": time,
        "attributes": attributes,
    });
    if let Some(parent) = parent {
        span["parentSpanId"] = json!(parent.span_id);
    }
    Ok(span)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer) -> OtlpExporter {
        OtlpExporter::new(server.url(""))
            .with_http_options(server.client_options())
            .with_attempt_timeout(Duration::from_secs(5))
            .with_retry(3, Duration::ZERO)
            .with_header("Authorization", "Bearer s3cret")
    }

    fn body(request: &RecordedRequest) -> Result<Value, Box<dyn std::error::Error>> {
        let plain = oxiarc_deflate::gzip_decompress(request.body())?;
        Ok(serde_json::from_slice(&plain)?)
    }

    #[test]
    fn records_become_spans() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/v1/traces")
            .respond(MockResponse::text(200, "{}"));
        let e = exporter(&server);
        assert!(!format!("{e:?}").contains("s3cret"));
        let sent = e.export_records(&[sample(1), sample(2)], None)?;
        assert_eq!((sent.items, sent.requests), (2, 1));
        let parent = TraceContext::try_new("0af7651916cd43dd8448eb211c80319c", "00f067aa0ba902b7")?;
        e.export_records(&[sample(1)], Some(&parent))?;

        let requests = server.requests();
        assert_eq!(requests[0].header("authorization"), Some("Bearer s3cret"));
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        let first = body(&requests[0])?;
        let spans = &first["resourceSpans"][0]["scopeSpans"][0]["spans"];
        let root = &spans[0];
        assert!(is_trace_id(root["traceId"].as_str().ok_or("id")?, 32));
        assert_ne!(root["traceId"], spans[1]["traceId"]);
        assert!(root.get("parentSpanId").is_none());
        assert_eq!(root["name"], "audit.automatic_decision");
        assert_eq!(root["startTimeUnixNano"], nanos(sample(1).timestamp)?);
        let attributes = root["attributes"].as_array().ok_or("attributes")?;
        assert!(attributes.contains(&attribute("audit.record.id", &sample(1).id.to_string())));
        let second = body(&requests[1])?;
        let child = &second["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(child["traceId"], parent.trace_id);
        assert_eq!(child["parentSpanId"], parent.span_id);
        assert_eq!(child["spanId"], root["spanId"], "ids are stable");
        Ok(())
    }

    #[test]
    fn metrics_are_cumulative_sums() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/v1/metrics")
            .respond(MockResponse::text(200, "{}"));
        let mut metrics = AuditMetrics::new();
        metrics.record_event(&crate::EventType::Appeal);
        let now = sample(1).timestamp;
        let since = now - chrono::Duration::hours(1);
        assert_eq!(
            exporter(&server)
                .export_metrics(&metrics, since, now)?
                .items,
            7
        );
        let body = body(&server.requests()[0])?;
        let total = &body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
        assert_eq!(total["name"], "audit.records.total");
        assert_eq!(total["sum"]["dataPoints"][0]["asInt"], "1");
        assert_eq!(total["sum"]["aggregationTemporality"], 2);
        Ok(())
    }

    #[test]
    fn only_retryable_answers_are_retried() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/v1/traces").respond_sequence([
            MockResponse::new(503),
            MockResponse::new(429),
            MockResponse::text(200, "{}"),
            MockResponse::new(500),
            MockResponse::new(400),
        ]);
        let e = exporter(&server);
        e.export_records(&[sample(1)], None)?;
        assert_eq!(server.request_count(), 3);
        assert!(
            e.export_records(&[sample(1)], None)
                .is_err_and(|e| e.is_outcome_unknown())
        );
        assert!(e.export_records(&[sample(1)], None).is_err());
        assert_eq!(server.request_count(), 5);
        Ok(())
    }

    #[test]
    fn rejected_spans_are_not_a_success() {
        let check = |body: &str| check_answer(body.as_bytes(), "rejectedSpans");
        assert!(check("{}").is_ok());
        assert!(check(r#"{"partialSuccess":{}}"#).is_ok());
        assert!(check(r#"{"partialSuccess":{"errorMessage":"slow down"}}"#).is_ok());
        for bad in [
            r#"{"partialSuccess":{"rejectedSpans":"2","errorMessage":"no"}}"#,
            r#"{"partialSuccess":{"rejectedSpans":2}}"#,
            r#"{"partialSuccess":{"rejectedSpans":"x"}}"#,
            "",
            "ok",
            "[]",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn plain_http_has_to_be_asked_for() -> TestResult {
        let records = [sample(1)];
        assert!(
            OtlpExporter::new("")
                .export_records(&records, None)
                .is_err_and(|e| e.is_not_configured())
        );
        let server = MockHttpServer::start()?;
        server
            .on("POST", "/v1/traces")
            .respond(MockResponse::text(200, "{}"));
        let refused = OtlpExporter::new(server.url("")).with_http_options(server.client_options());
        assert!(refused.export_records(&records, None).is_err());
        assert_eq!(server.request_count(), 0);
        OtlpExporter::plain_http(server.url(""))
            .with_http_options(server.client_options())
            .export_records(&records, None)?;
        let invalid = TraceContext::new("x".into(), "y".into());
        assert!(
            OtlpExporter::plain_http(server.url(""))
                .export_records(&records, Some(&invalid))
                .is_err()
        );
        Ok(())
    }

    proptest::proptest! {
        /// Whatever the collector answers: no panic.
        #[test]
        fn mutated_answers_do_not_panic(at in 0usize..100, with in 0u8..=255) {
            let mut bytes =
                br#"{"partialSuccess":{"rejectedSpans":"5","errorMessage":"no"}}"#.to_vec();
            let at = at % bytes.len();
            bytes[at] = with;
            let _ = check_answer(&bytes, "rejectedSpans");
        }
    }
}
