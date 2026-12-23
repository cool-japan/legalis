//! Streamed HTTP bodies with an idle timeout, a deadline and a size limit,
//! on the crate's TLS-correct reqwest client.

use std::time::Duration;

use tokio::time::Instant;

use crate::error::{NetError, TimeoutScope, TransportKind};
use crate::http::{is_certificate_error, rustls_error_in_chain};
use crate::redact::redact_url;

/// A response body read chunk by chunk.
pub(crate) struct Body {
    response: reqwest::Response,
    buf: Vec<u8>,
    start: usize,
    eof: bool,
    idle: Duration,
    deadline: Instant,
    total: Duration,
    received: u64,
    limit: u64,
    url: String,
    post_quantum_required: bool,
}

pub(crate) struct Timing {
    pub(crate) idle: Duration,
    pub(crate) total: Duration,
    pub(crate) post_quantum_required: bool,
}

impl Timing {
    /// This timing, shortened so that a request and its body end by
    /// `deadline` (the deadline of a whole read).
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] when the deadline has passed.
    pub(crate) fn until(&self, deadline: Instant, target: &str) -> Result<Self, NetError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(deadline_passed(target, self.total));
        }
        Ok(Self {
            idle: self.idle,
            total: self.total.min(remaining),
            post_quantum_required: self.post_quantum_required,
        })
    }
}

/// About thirty years: a deadline this far away never passes (tokio uses
/// the same horizon for "no deadline").
const FAR_FUTURE: Duration = Duration::from_secs(86_400 * 365 * 30);

/// The instant `total` from now; a `total` beyond what [`Instant`] can
/// represent (such as `Duration::MAX`, meaning "no deadline") becomes a
/// deadline [`FAR_FUTURE`] away instead of overflowing.
pub(crate) fn deadline_after(total: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(total)
        .or_else(|| now.checked_add(FAR_FUTURE))
        .unwrap_or(now)
}

/// The error for a read whose deadline (`total` after it started) passed.
pub(crate) fn deadline_passed(target: &str, total: Duration) -> NetError {
    NetError::Timeout {
        target: redact_url(target),
        scope: TimeoutScope::Total,
        after: total,
    }
}

/// Map a reqwest failure to the crate's error, without the URL's secrets.
pub(crate) fn transport_error(
    err: reqwest::Error,
    url: &str,
    post_quantum_required: bool,
) -> NetError {
    let shown = redact_url(url);
    if err.is_timeout() {
        return NetError::Timeout {
            target: shown,
            scope: TimeoutScope::Attempt,
            after: Duration::ZERO,
        };
    }
    let tls = rustls_error_in_chain(&err);
    let kind =
        if tls.is_some_and(|tls| crate::tls::is_key_exchange_refusal(tls, post_quantum_required)) {
            TransportKind::KeyExchange
        } else if is_certificate_error(&err) || tls.is_some() {
            TransportKind::Tls
        } else if err.is_connect() {
            TransportKind::Connect
        } else if err.is_redirect() {
            TransportKind::Redirect
        } else if err.is_body() || err.is_decode() || err.is_request() {
            TransportKind::Io
        } else {
            TransportKind::Other
        };
    NetError::Transport {
        url: shown,
        kind,
        source: Box::new(err.without_url()),
    }
}

/// Send `request` within `timing.total`.
pub(crate) async fn send(
    request: reqwest::RequestBuilder,
    url: &str,
    timing: &Timing,
) -> Result<reqwest::Response, NetError> {
    match tokio::time::timeout(timing.total, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(err)) => Err(transport_error(err, url, timing.post_quantum_required)),
        Err(_) => Err(NetError::Timeout {
            target: redact_url(url),
            scope: TimeoutScope::Total,
            after: timing.total,
        }),
    }
}

impl Body {
    pub(crate) fn new(
        response: reqwest::Response,
        url: &str,
        limit: u64,
        timing: &Timing,
    ) -> Result<Self, NetError> {
        if response.content_length().is_some_and(|len| len > limit) {
            return Err(NetError::TooLarge {
                url: redact_url(url),
                limit,
            });
        }
        Ok(Self {
            response,
            buf: Vec::new(),
            start: 0,
            eof: false,
            idle: timing.idle,
            deadline: deadline_after(timing.total),
            total: timing.total,
            received: 0,
            limit,
            url: url.to_string(),
            post_quantum_required: timing.post_quantum_required,
        })
    }

    pub(crate) fn header(&self, name: &str) -> Option<String> {
        self.response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    /// The next chunk from the network, or `None` at the end.
    async fn pull(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        if self.eof {
            return Ok(None);
        }
        let now = Instant::now();
        let remaining = self.deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return Err(NetError::Timeout {
                target: redact_url(&self.url),
                scope: TimeoutScope::Total,
                after: self.total,
            });
        }
        let (wait, scope, after) = if remaining < self.idle {
            (remaining, TimeoutScope::Total, self.total)
        } else {
            (self.idle, TimeoutScope::Operation, self.idle)
        };
        let chunk = match tokio::time::timeout(wait, self.response.chunk()).await {
            Ok(Ok(chunk)) => chunk,
            Ok(Err(err)) => {
                return Err(transport_error(err, &self.url, self.post_quantum_required));
            }
            Err(_) => {
                return Err(NetError::Timeout {
                    target: redact_url(&self.url),
                    scope,
                    after,
                });
            }
        };
        match chunk {
            None => {
                self.eof = true;
                Ok(None)
            }
            Some(bytes) => {
                self.received = self.received.saturating_add(bytes.len() as u64);
                if self.received > self.limit {
                    return Err(NetError::TooLarge {
                        url: redact_url(&self.url),
                        limit: self.limit,
                    });
                }
                Ok(Some(bytes.to_vec()))
            }
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.buf[self.start..]
    }

    fn consume(&mut self, n: usize) {
        self.start += n;
        if self.start >= self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.start > 64 * 1024 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
    }

    /// Whatever is buffered, or the next chunk; `None` at the end.
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        if !self.buffered().is_empty() {
            let out = self.buffered().to_vec();
            self.consume(out.len());
            return Ok(Some(out));
        }
        loop {
            match self.pull().await? {
                Some(chunk) if chunk.is_empty() => continue,
                other => return Ok(other),
            }
        }
    }

    /// Whether the body has ended with nothing buffered.
    pub(crate) async fn at_end(&mut self) -> Result<bool, NetError> {
        while self.buffered().is_empty() {
            match self.pull().await? {
                Some(chunk) => self.buf.extend_from_slice(&chunk),
                None => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Exactly `n` bytes.
    pub(crate) async fn read_exact(&mut self, n: usize, what: &str) -> Result<Vec<u8>, NetError> {
        while self.buffered().len() < n {
            match self.pull().await? {
                Some(chunk) => self.buf.extend_from_slice(&chunk),
                None => {
                    return Err(super::error::malformed(what, "the body ended early"));
                }
            }
        }
        let out = self.buffered()[..n].to_vec();
        self.consume(n);
        Ok(out)
    }

    /// A varint, or `None` at a clean end of the body.
    pub(crate) async fn read_varint(&mut self, what: &str) -> Result<Option<u64>, NetError> {
        loop {
            if self.buffered().is_empty() && self.at_end().await? {
                return Ok(None);
            }
            if let Some((value, used)) = super::car::read_prefix_varint(self.buffered())? {
                self.consume(used);
                return Ok(Some(value));
            }
            match self.pull().await? {
                Some(chunk) => self.buf.extend_from_slice(&chunk),
                None => return Err(super::error::malformed(what, "truncated varint")),
            }
        }
    }

    /// The whole remaining body (bounded by the limit).
    pub(crate) async fn read_all(&mut self) -> Result<Vec<u8>, NetError> {
        let mut out = self.buffered().to_vec();
        self.consume(out.len());
        while let Some(chunk) = self.pull().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

/// Percent-encode a query value (everything but RFC 3986 unreserved
/// characters).
pub(crate) fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `base` with `path` and an encoded query appended.
pub(crate) fn build_url(base: &str, path: &str, query: &[(&str, String)]) -> String {
    let mut url = format!("{base}{path}");
    for (index, (name, value)) in query.iter().enumerate() {
        url.push(if index == 0 { '?' } else { '&' });
        url.push_str(name);
        url.push('=');
        url.push_str(&encode_query_value(value));
    }
    url
}

/// Check and normalize a base URL: `http` or `https`, no query, fragment
/// or credentials, no trailing slash.
pub(crate) fn normalize_base(url: &str) -> Result<String, NetError> {
    let invalid = |reason: &str| NetError::InvalidRequest {
        reason: format!("IPFS base URL: {reason}"),
    };
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| invalid("the scheme must be http or https"))?;
    if url.contains(['?', '#']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("query, fragment or whitespace"));
    }
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return Err(invalid("no host"));
    }
    if authority.contains('@') {
        return Err(invalid("credentials in the URL; use IpfsAuth"));
    }
    Ok(url.trim_end_matches('/').to_string())
}
