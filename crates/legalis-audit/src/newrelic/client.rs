//! Sending events and logs to New Relic.

use super::NewRelicExporter;
use crate::net_export::{self, Batch};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, Response};
use std::sync::Arc;
use std::time::Duration;

/// Largest payload of one request (both APIs: 10^6 bytes; checked before
/// compression, which is the stricter reading).
pub const MAX_PAYLOAD_BYTES: usize = 1_000_000;

/// Longest attribute value of an event, in characters.
pub const MAX_EVENT_ATTRIBUTE_CHARS: usize = 4096;

/// Default for the oldest event that is sent (New Relic documents 24 hours
/// for event timestamps).
pub const MAX_EVENT_AGE: Duration = Duration::from_secs(24 * 3600);

/// Default for the oldest log entry that is sent ("payloads with timestamps
/// older than 48 hours may be dropped").
pub const MAX_LOG_AGE: Duration = Duration::from_secs(48 * 3600);

/// The room for `[{"logs":` and `}]` around a batch.
const LOG_WRAPPER_BYTES: usize = 16;

#[derive(Debug)]
pub(super) struct Settings {
    events_endpoint: Option<String>,
    logs_endpoint: Option<String>,
    max_event_age: Duration,
    max_log_age: Duration,
    clock: Arc<dyn Clock>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            events_endpoint: None,
            logs_endpoint: None,
            max_event_age: MAX_EVENT_AGE,
            max_log_age: MAX_LOG_AGE,
            clock: Arc::new(SystemClock),
        }
    }
}

/// What a send delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewRelicDelivery {
    /// Events or log entries in the accepted requests.
    pub entries: usize,
    /// Requests sent (one per batch).
    pub requests: usize,
}

impl NewRelicExporter {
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

    /// Sends events below `base` (`<base>/<account id>/events`) instead of
    /// the region's Event API.
    #[must_use]
    pub fn with_events_endpoint(mut self, base: impl Into<String>) -> Self {
        self.settings.events_endpoint = Some(base.into());
        self
    }

    /// Sends logs to `url` instead of the region's Log API.
    #[must_use]
    pub fn with_logs_endpoint(mut self, url: impl Into<String>) -> Self {
        self.settings.logs_endpoint = Some(url.into());
        self
    }

    /// The oldest events and log entries that are sent (defaults
    /// [`MAX_EVENT_AGE`] and [`MAX_LOG_AGE`]). Older records are refused,
    /// because New Relic would accept the request and drop them.
    #[must_use]
    pub fn with_max_ages(mut self, events: Duration, logs: Duration) -> Self {
        self.settings.max_event_age = events;
        self.settings.max_log_age = logs;
        self
    }

    /// Uses `clock` for the age checks.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.settings.clock = clock;
        self
    }

    fn check_ages(&self, records: &[AuditRecord], limit: Duration) -> AuditResult<()> {
        let now = self.settings.clock.now();
        for record in records {
            let age = now.signed_duration_since(record.timestamp);
            if age.to_std().is_ok_and(|age| age > limit) {
                return Err(AuditError::ExportError(format!(
                    "New Relic drops entries older than {} hours; record {} is {} hours old, \
                     nothing was sent",
                    limit.as_secs() / 3600,
                    record.id,
                    age.num_hours()
                )));
            }
        }
        Ok(())
    }

    /// Sends `records` as `LegalisAuditEvent` events, blocking the calling
    /// thread (also inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`NewRelicExporter::send_events_async`].
    pub fn send_events(&self, records: &[AuditRecord]) -> AuditResult<NewRelicDelivery> {
        net_export::block_on(|| self.send_events_async(records))
    }

    /// Sends `records` as `LegalisAuditEvent` events to the Event API, with
    /// the insert key (`X-Insert-Key`) or, without one, the license key
    /// (`Api-Key`).
    ///
    /// # Errors
    ///
    /// A not-configured error without an account id or key;
    /// [`AuditError::ExportError`] for records that New Relic would drop
    /// (too old, an attribute that is too long; nothing is sent then), a
    /// refused request and an answer without `success: true`; an
    /// outcome-unknown error when a batch may or may not have been
    /// accepted.
    pub async fn send_events_async(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<NewRelicDelivery> {
        let (name, key) = match (
            self.config.insert_key.trim(),
            self.config.license_key.trim(),
        ) {
            ("", "") => return Err(AuditError::not_configured("New Relic insert key")),
            ("", license) => ("Api-Key", license),
            (insert, _) => ("X-Insert-Key", insert),
        };
        let account = self.config.account_id.trim();
        if account.is_empty() {
            return Err(AuditError::not_configured("New Relic account id"));
        }
        if !account.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AuditError::ExportError(
                "New Relic: the account id must be a number".into(),
            ));
        }
        let base = self
            .settings
            .events_endpoint
            .as_deref()
            .unwrap_or(self.config.region.events_endpoint());
        let url = format!(
            "{}/{account}/events",
            net_export::endpoint(base, false, "New Relic events")?
        );
        self.check_ages(records, self.settings.max_event_age)?;
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            let event = self.to_newrelic_event(record);
            let too_long = event.attributes.iter().find(|(_, value)| {
                value
                    .as_str()
                    .is_some_and(|v| v.chars().count() > MAX_EVENT_ATTRIBUTE_CHARS)
            });
            if let Some((name, _)) = too_long {
                return Err(AuditError::ExportError(format!(
                    "New Relic: {name} of record {} is longer than {MAX_EVENT_ATTRIBUTE_CHARS} \
                     characters, nothing was sent",
                    record.id
                )));
            }
            entries.push(self.export_event(record)?);
        }
        let batches = batches(&entries, records, MAX_PAYLOAD_BYTES)?;
        self.post(
            &url,
            (name, key),
            batches,
            |b| b,
            |response| {
                #[derive(serde::Deserialize)]
                struct Answer {
                    success: bool,
                }
                match response.json::<Answer>() {
                    Ok(Answer { success: true }) => Ok(()),
                    Ok(_) => Err(AuditError::ExportError(
                        "New Relic events: the answer says success: false".into(),
                    )),
                    Err(_) => Err(AuditError::outcome_unknown(
                        "New Relic events: the answer is not an Event API answer",
                    )),
                }
            },
        )
        .await
    }

    /// Sends `records` as log entries, blocking the calling thread (also
    /// inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`NewRelicExporter::send_logs_async`].
    pub fn send_logs(&self, records: &[AuditRecord]) -> AuditResult<NewRelicDelivery> {
        net_export::block_on(|| self.send_logs_async(records))
    }

    /// Sends `records` as log entries to the Log API with the license key
    /// (`Api-Key`).
    ///
    /// # Errors
    ///
    /// As [`NewRelicExporter::send_events_async`].
    pub async fn send_logs_async(&self, records: &[AuditRecord]) -> AuditResult<NewRelicDelivery> {
        let key = self.config.license_key.trim();
        if key.is_empty() {
            return Err(AuditError::not_configured("New Relic license key"));
        }
        let url = net_export::endpoint(
            self.settings
                .logs_endpoint
                .as_deref()
                .unwrap_or(self.config.region.logs_endpoint()),
            false,
            "New Relic logs",
        )?;
        self.check_ages(records, self.settings.max_log_age)?;
        let entries = records
            .iter()
            .map(|r| self.export_log(r))
            .collect::<AuditResult<Vec<_>>>()?;
        let batches = batches(&entries, records, MAX_PAYLOAD_BYTES - LOG_WRAPPER_BYTES)?;
        self.post(
            &url,
            ("Api-Key", key),
            batches,
            |logs| format!("[{{\"logs\":{logs}}}]"),
            |response| match response.status() {
                200 | 202 => Ok(()),
                other => Err(AuditError::outcome_unknown(format!(
                    "New Relic logs: unexpected status {other}"
                ))),
            },
        )
        .await
    }

    async fn post(
        &self,
        url: &str,
        key: (&str, &str),
        batches: Vec<Batch>,
        wrap: impl Fn(String) -> String,
        accepted: impl Fn(&Response) -> AuditResult<()>,
    ) -> AuditResult<NewRelicDelivery> {
        let client = self.http.client()?;
        let mut delivered = NewRelicDelivery {
            entries: 0,
            requests: 0,
        };
        for batch in batches {
            let body = oxiarc_deflate::gzip_compress(wrap(batch.payload).as_bytes(), 6)
                .map_err(|e| AuditError::ExportError(format!("New Relic: gzip: {e}")))?;
            let request = Request::post(url)?
                .header(key.0, key.1)?
                .header("Content-Encoding", "gzip")?
                .body(body, "application/json")?;
            let outcome = client
                .send(request)
                .await
                .map_err(|e| net_export::classify(e, false, "New Relic"))
                .and_then(|response| accepted(&response));
            if let Err(e) = outcome {
                return Err(net_export::after_delivering(
                    e,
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

fn batches(entries: &[String], records: &[AuditRecord], max: usize) -> AuditResult<Vec<Batch>> {
    if let Some((entry, record)) = entries
        .iter()
        .zip(records)
        .find(|(entry, _)| entry.len() + 2 > max)
    {
        return Err(AuditError::ExportError(format!(
            "New Relic: record {} is {} bytes, more than a request may hold; nothing was sent",
            record.id,
            entry.len()
        )));
    }
    Ok(net_export::batches(entries, usize::MAX, max))
}

#[cfg(test)]
mod tests {
    use super::super::NewRelicConfig;
    use super::*;
    use crate::chain::tests::sample;
    use legalis_core::clock::FixedClock;
    use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer, config: NewRelicConfig) -> NewRelicExporter {
        NewRelicExporter::new(config)
            .with_http_options(server.client_options())
            .with_events_endpoint(server.url("/v1/accounts"))
            .with_logs_endpoint(server.url("/log/v1"))
            .with_attempt_timeout(Duration::from_secs(5))
            .with_clock(Arc::new(FixedClock::new(sample(1).timestamp)))
    }

    fn config() -> NewRelicConfig {
        NewRelicConfig::new("123".into(), "ins-1".into(), "lic-1".into())
    }

    fn body(request: &RecordedRequest) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        assert_eq!(request.header("content-encoding"), Some("gzip"));
        let plain = oxiarc_deflate::gzip_decompress(request.body())?;
        Ok(serde_json::from_slice(&plain)?)
    }

    #[test]
    fn events_are_posted_compressed_with_the_insert_key() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/v1/accounts/123/events")
            .respond(MockResponse::text(200, r#"{"success":true,"uuid":"u"}"#));
        let record = sample(1);
        let sent = exporter(&server, config()).send_events(std::slice::from_ref(&record))?;
        assert_eq!((sent.entries, sent.requests), (1, 1));
        let request = &server.requests()[0];
        assert_eq!(request.header("x-insert-key"), Some("ins-1"));
        let body = body(request)?;
        assert_eq!(body[0]["eventType"], "LegalisAuditEvent");
        assert_eq!(body[0]["auditId"], record.id.to_string());

        let license_only = NewRelicConfig::new("123".into(), String::new(), "lic-1".into());
        exporter(&server, license_only).send_events(&[record])?;
        assert_eq!(server.requests()[1].header("api-key"), Some("lic-1"));
        Ok(())
    }

    #[test]
    fn logs_are_posted_in_the_detailed_format() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/log/v1")
            .respond(MockResponse::text(202, r#"{"requestId":"r"}"#));
        let record = sample(1);
        exporter(&server, config()).send_logs(std::slice::from_ref(&record))?;
        let request = &server.requests()[0];
        assert_eq!(request.header("api-key"), Some("lic-1"));
        let body = body(request)?;
        let log = &body[0]["logs"][0];
        assert_eq!(log["timestamp"], record.timestamp.timestamp_millis());
        assert_eq!(log["attributes"]["auditId"], record.id.to_string());
        Ok(())
    }

    #[test]
    fn failures_are_not_successes() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/v1/accounts/123/events")
            .respond_sequence([
                MockResponse::text(200, r#"{"success":false}"#),
                MockResponse::text(403, "{}"),
                MockResponse::text(502, ""),
            ]);
        let e = exporter(&server, config());
        for unknown in [false, false, true] {
            let err = e.send_events(&[sample(1)]).err().ok_or("accepted")?;
            assert_eq!(err.is_outcome_unknown(), unknown, "{err}");
        }
        Ok(())
    }

    #[test]
    fn what_new_relic_would_drop_is_refused_before_sending() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let now = sample(1).timestamp;
        let e = exporter(&server, config())
            .with_clock(Arc::new(FixedClock::new(now + chrono::Duration::hours(30))));
        assert!(e.send_events(&[sample(1)]).is_err());
        let e = e.with_clock(Arc::new(FixedClock::new(now + chrono::Duration::hours(49))));
        assert!(e.send_logs(&[sample(1)]).is_err());
        let mut long = sample(1);
        long.statute_id = "s".repeat(5000);
        assert!(exporter(&server, config()).send_events(&[long]).is_err());
        assert_eq!(server.request_count(), 0);
        Ok(())
    }

    #[test]
    fn missing_settings_are_not_configured() {
        let records = [sample(1)];
        for config in [
            NewRelicConfig::new(String::new(), "i".into(), "l".into()),
            NewRelicConfig::new("1".into(), String::new(), String::new()),
        ] {
            assert!(
                NewRelicExporter::new(config)
                    .send_events(&records)
                    .is_err_and(|e| e.is_not_configured())
            );
        }
        let no_license = NewRelicConfig::new("1".into(), "i".into(), String::new());
        assert!(
            NewRelicExporter::new(no_license)
                .send_logs(&records)
                .is_err_and(|e| e.is_not_configured())
        );
        let path = NewRelicConfig::new("1/../2".into(), "i".into(), "l".into());
        assert!(NewRelicExporter::new(path).send_events(&records).is_err());
    }
}
