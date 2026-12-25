//! Shared plumbing of the HTTP exporters that push records to external
//! services (Datadog, Elasticsearch, Splunk, New Relic, Jira, ServiceNow,
//! OpenTelemetry collectors): endpoint checks, the client, the
//! classification of failures and the blocking runner.
//!
//! Classification follows the delivery rules of this crate: a request that
//! was refused is a plain [`AuditError::ExportError`]; a request whose
//! outcome is unknown (a broken connection or timeout after it was sent,
//! a 500 / 502 / 504 answer) is reported with
//! [`AuditError::outcome_unknown`] unless repeating it is harmless
//! (`idempotent`), and is never turned into a success.

use crate::{AuditError, AuditResult};
use legalis_net::http::{HttpClient, RetryPolicy};
use legalis_net::{HttpClientOptions, NetError};
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// The default limit of one request attempt.
pub(crate) const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);

/// Refuses an endpoint that is not an absolute `https` URL (or `http`
/// when `allow_http`), and returns it without a trailing slash.
pub(crate) fn endpoint(url: &str, allow_http: bool, what: &str) -> AuditResult<String> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AuditError::not_configured(format!("{what} endpoint")));
    }
    let parsed = legalis_net::reqwest::Url::parse(trimmed)
        .map_err(|e| AuditError::ExportError(format!("{what} endpoint is not a URL: {e}")))?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_http => {}
        other => {
            return Err(AuditError::ExportError(format!(
                "{what} endpoint must use https (got {other})"
            )));
        }
    }
    if parsed.host_str().is_none_or(str::is_empty)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(AuditError::ExportError(format!(
            "{what} endpoint must be a plain base URL (no credentials, query or fragment)"
        )));
    }
    Ok(trimmed.to_string())
}

/// An HTTP client without redirects, with `retry` and `attempt_timeout`.
pub(crate) fn client(
    options: HttpClientOptions,
    retry: RetryPolicy,
    attempt_timeout: Duration,
) -> AuditResult<HttpClient> {
    Ok(HttpClient::builder(options)
        .retry_policy(retry)
        .attempt_timeout(attempt_timeout)
        .build()
        .and_then(|c| c.without_redirects())?)
}

/// Classifies a failed request to `what`.
pub(crate) fn classify(err: NetError, idempotent: bool, what: &str) -> AuditError {
    let unknown = |err: NetError| {
        if idempotent {
            AuditError::ExportError(format!("{what}: {err}"))
        } else {
            AuditError::outcome_unknown(format!("{what}: {err}"))
        }
    };
    match err {
        NetError::RetryExhausted { last, .. } => classify(*last, idempotent, what),
        err if err.is_outcome_unknown() => unknown(err),
        NetError::Status {
            status,
            body_excerpt,
            ..
        } => AuditError::ExportError(format!(
            "{what}: refused (HTTP {status}): {}",
            body_excerpt.chars().take(256).collect::<String>()
        )),
        other => AuditError::from(other),
    }
}

/// Connection settings of an exporter.
///
/// The HTTP options live in a mutex so that the exporters keep the unwind
/// safety they had in 0.1.6 (a TLS client identity is not unwind safe).
#[derive(Debug)]
pub(crate) struct HttpSettings {
    options: Mutex<HttpClientOptions>,
    pub(crate) attempt_timeout: Duration,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            options: Mutex::new(HttpClientOptions::new()),
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
        }
    }
}

impl HttpSettings {
    pub(crate) fn set_options(&mut self, options: HttpClientOptions) {
        *self
            .options
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = options;
    }

    pub(crate) fn options(&self) -> HttpClientOptions {
        self.options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// A client that sends each request once and follows no redirect.
    pub(crate) fn client(&self) -> AuditResult<HttpClient> {
        client(
            self.options(),
            RetryPolicy::no_retries(),
            self.attempt_timeout,
        )
    }
}

/// The `Authorization` value of HTTP Basic authentication (RFC 7617).
///
/// # Errors
///
/// A not-configured error when the user name or password is empty;
/// [`AuditError::ExportError`] for a user name with a colon, which Basic
/// authentication cannot carry.
pub(crate) fn basic_auth(user: &str, password: &str, what: &str) -> AuditResult<String> {
    if user.trim().is_empty() || password.is_empty() {
        return Err(AuditError::not_configured(format!("{what} credentials")));
    }
    if user.contains(':') {
        return Err(AuditError::ExportError(format!(
            "{what}: the user name must not contain ':'"
        )));
    }
    Ok(format!(
        "Basic {}",
        legalis_crypto::encoding::base64_encode(format!("{user}:{password}").as_bytes())
    ))
}

/// Adds what earlier requests delivered to an error.
pub(crate) fn after_delivering(err: AuditError, entries: usize, requests: usize) -> AuditError {
    if requests == 0 {
        return err;
    }
    let note = format!(" ({entries} entries in {requests} earlier requests were delivered)");
    match err {
        AuditError::ExportError(m) => AuditError::ExportError(m + &note),
        other => other,
    }
}

/// `text` on one line, cut to at most `max` characters (the last one an
/// ellipsis when something was cut).
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if clean.chars().count() <= max {
        return clean;
    }
    let mut cut: String = clean.chars().take(max.saturating_sub(1)).collect();
    cut.push('\u{2026}');
    cut
}

/// One request's JSON array and its number of entries.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) payload: String,
    pub(crate) count: usize,
}

/// Splits JSON texts into arrays of at most `max_count` entries and
/// `max_bytes` bytes (every entry fits on its own: checked by the callers).
pub(crate) fn batches(entries: &[String], max_count: usize, max_bytes: usize) -> Vec<Batch> {
    let mut out = Vec::new();
    let mut current = String::from("[");
    let mut count = 0usize;
    for entry in entries {
        let extra = entry.len() + usize::from(count > 0);
        if count > 0 && (count >= max_count || current.len() + extra + 1 > max_bytes) {
            current.push(']');
            out.push(Batch {
                payload: std::mem::replace(&mut current, String::from("[")),
                count,
            });
            count = 0;
        }
        if count > 0 {
            current.push(',');
        }
        current.push_str(entry);
        count += 1;
    }
    if count > 0 {
        current.push(']');
        out.push(Batch {
            payload: current,
            count,
        });
    }
    out
}

/// Runs `make()` to completion on a new thread with its own current-thread
/// runtime, so that it works from plain threads and from inside any Tokio
/// runtime alike.
pub(crate) fn block_on<T, F, M>(make: M) -> AuditResult<T>
where
    M: FnOnce() -> F + Send,
    F: Future<Output = AuditResult<T>>,
    T: Send,
{
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| {
                        AuditError::ExportError(format!("cannot start the export runtime: {e}"))
                    })?;
                runtime.block_on(make())
            })
            .join()
            .map_err(|_| AuditError::ExportError("the export thread panicked".to_string()))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_checked() {
        assert!(
            endpoint("", false, "x")
                .expect_err("empty")
                .is_not_configured()
        );
        assert_eq!(
            endpoint("https://es.example:9200/", false, "x").expect("ok"),
            "https://es.example:9200"
        );
        assert!(endpoint("http://es.example", false, "x").is_err());
        assert!(endpoint("http://es.example", true, "x").is_ok());
        assert!(endpoint("https://user:pw@es.example", false, "x").is_err());
        assert!(endpoint("https://es.example/?a=b", false, "x").is_err());
        assert!(endpoint("ftp://es.example", true, "x").is_err());
        assert!(endpoint("not a url", false, "x").is_err());
    }

    #[test]
    fn batches_respect_count_and_size() {
        let entries: Vec<String> = (0..5).map(|i| format!("{{\"n\":{i}}}")).collect();
        let by_count = batches(&entries, 2, usize::MAX);
        assert_eq!(
            by_count.iter().map(|b| b.count).collect::<Vec<_>>(),
            [2, 2, 1]
        );
        assert_eq!(by_count[0].payload, "[{\"n\":0},{\"n\":1}]");
        // Each entry is 7 bytes: "[" + 7 + "," + 7 + "]" = 17 bytes for two.
        let by_size = batches(&entries, usize::MAX, 17);
        assert_eq!(
            by_size.iter().map(|b| b.count).collect::<Vec<_>>(),
            [2, 2, 1]
        );
        assert!(by_size.iter().all(|b| b.payload.len() <= 17));
        let one = batches(&entries, usize::MAX, 16);
        assert!(one.iter().all(|b| b.count == 1));
        assert!(batches(&[], 10, 10).is_empty());
        for b in &by_count {
            let parsed: Vec<serde_json::Value> =
                serde_json::from_str(&b.payload).unwrap_or_default();
            assert_eq!(parsed.len(), b.count);
        }
    }

    #[test]
    fn basic_auth_follows_rfc_7617() {
        // The example of RFC 7617 section 2.
        assert_eq!(
            basic_auth("Aladdin", "open sesame", "x").expect("auth"),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert!(basic_auth("a:b", "c", "x").is_err());
        assert!(
            basic_auth("a", "", "x")
                .expect_err("empty")
                .is_not_configured()
        );
    }

    #[test]
    fn one_line_cuts_by_characters() {
        assert_eq!(one_line("a\nb", 10), "a b");
        assert_eq!(one_line("条文条文", 3), "条文\u{2026}");
    }
}
