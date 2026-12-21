//! Requests for the resilient client and per-attempt signing.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::headers::{Headers, Method};
use super::retry::RetryPolicy;
use crate::error::NetError;
use crate::redact::redact_url;

/// Header carrying a caller-supplied idempotency key.
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// Adds authentication to a request immediately before every attempt, so
/// that time-dependent signatures (webhook HMACs, AWS SigV4) are fresh on
/// retries.
///
/// Implemented by [`crate::webhook::WebhookSigner`] and
/// [`crate::sigv4::SigV4Signer`].
pub trait RequestSigner: Send + Sync + fmt::Debug {
    /// Add or replace headers of `request`; `now` is the client clock's
    /// wall time.
    ///
    /// # Errors
    ///
    /// Any error aborts the request before it is sent; it is not retried.
    fn sign(&self, request: &mut SigningRequest<'_>, now: SystemTime) -> Result<(), NetError>;
}

/// The parts of an outgoing attempt a [`RequestSigner`] may read, and the
/// headers it may change.
#[derive(Debug)]
pub struct SigningRequest<'a> {
    method: Method,
    url: &'a str,
    headers: &'a mut Headers,
    body: &'a [u8],
    attempt: u32,
}

impl<'a> SigningRequest<'a> {
    /// Assemble a signing view; used by the client and by tests of signers.
    pub fn new(
        method: Method,
        url: &'a str,
        headers: &'a mut Headers,
        body: &'a [u8],
        attempt: u32,
    ) -> Self {
        Self {
            method,
            url,
            headers,
            body,
            attempt,
        }
    }

    /// The request method.
    pub fn method(&self) -> Method {
        self.method
    }

    /// The full request URL (not redacted: signers need it verbatim).
    pub fn url(&self) -> &str {
        self.url
    }

    /// The headers that will be sent.
    pub fn headers(&self) -> &Headers {
        self.headers
    }

    /// Mutable access to the headers that will be sent.
    pub fn headers_mut(&mut self) -> &mut Headers {
        self.headers
    }

    /// The exact body bytes that will be sent.
    pub fn body(&self) -> &[u8] {
        self.body
    }

    /// The attempt number, starting at 1.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

/// An HTTP request for [`super::HttpClient`].
///
/// The body is held as bytes so that it can be sent again on a retry.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::http::{Method, Request};
///
/// let request = Request::post("https://api.example/v1/items")?
///     .json(&serde_json::json!({ "name": "x" }))?
///     .idempotency_key("create-x-1")?
///     .attempt_timeout(Duration::from_secs(5));
/// assert_eq!(request.method(), Method::Post);
/// assert!(request.is_retry_safe());
/// assert_eq!(request.headers().get("content-type"), Some("application/json"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct Request {
    method: Method,
    url: reqwest::Url,
    headers: Headers,
    body: Vec<u8>,
    idempotent: Option<bool>,
    idempotency_key: bool,
    attempt_timeout: Option<Duration>,
    total_timeout: Option<Duration>,
    max_response_bytes: Option<u64>,
    retry: Option<RetryPolicy>,
    signer: Option<Arc<dyn RequestSigner>>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &redact_url(self.url.as_str()))
            .field("headers", &self.headers)
            .field("body_len", &self.body.len())
            .field("idempotent", &self.idempotent)
            .field("attempt_timeout", &self.attempt_timeout)
            .field("total_timeout", &self.total_timeout)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("retry", &self.retry)
            .field("signer", &self.signer)
            .finish()
    }
}

impl Request {
    /// A request with `method` to `url` (`http` or `https`).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] if `url` does not parse or uses another
    /// scheme.
    pub fn new(method: Method, url: &str) -> Result<Self, NetError> {
        let parsed = reqwest::Url::parse(url).map_err(|e| NetError::InvalidUrl {
            url: redact_url(url),
            reason: e.to_string(),
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(NetError::InvalidUrl {
                url: redact_url(url),
                reason: format!("unsupported scheme {:?}", parsed.scheme()),
            });
        }
        if parsed.host_str().is_none() {
            return Err(NetError::InvalidUrl {
                url: redact_url(url),
                reason: "the URL has no host".to_string(),
            });
        }
        Ok(Self {
            method,
            url: parsed,
            headers: Headers::new(),
            body: Vec::new(),
            idempotent: None,
            idempotency_key: false,
            attempt_timeout: None,
            total_timeout: None,
            max_response_bytes: None,
            retry: None,
            signer: None,
        })
    }

    /// A `GET` request.
    ///
    /// # Errors
    ///
    /// See [`Self::new`].
    pub fn get(url: &str) -> Result<Self, NetError> {
        Self::new(Method::Get, url)
    }

    /// A `POST` request.
    ///
    /// # Errors
    ///
    /// See [`Self::new`].
    pub fn post(url: &str) -> Result<Self, NetError> {
        Self::new(Method::Post, url)
    }

    /// A `PUT` request.
    ///
    /// # Errors
    ///
    /// See [`Self::new`].
    pub fn put(url: &str) -> Result<Self, NetError> {
        Self::new(Method::Put, url)
    }

    /// A `DELETE` request.
    ///
    /// # Errors
    ///
    /// See [`Self::new`].
    pub fn delete(url: &str) -> Result<Self, NetError> {
        Self::new(Method::Delete, url)
    }

    /// Set a header, replacing earlier values of the same name.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`].
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, NetError> {
        self.headers.insert(name, value)?;
        Ok(self)
    }

    /// Replace all headers.
    pub fn headers_from(mut self, headers: Headers) -> Self {
        self.headers = headers;
        self
    }

    /// Set `Authorization: Bearer <token>`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`] if the token contains characters not
    /// allowed in a header value.
    pub fn bearer_auth(self, token: &str) -> Result<Self, NetError> {
        self.header("authorization", &format!("Bearer {token}"))
    }

    /// Set the body and its `Content-Type`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`] if `content_type` is not a valid value.
    pub fn body(mut self, body: impl Into<Vec<u8>>, content_type: &str) -> Result<Self, NetError> {
        self.headers.insert("content-type", content_type)?;
        self.body = body.into();
        Ok(self)
    }

    /// Serialize `value` as the JSON body (`Content-Type:
    /// application/json`).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] if serialization fails.
    pub fn json<T: serde::Serialize + ?Sized>(self, value: &T) -> Result<Self, NetError> {
        let body = serde_json::to_vec(value)
            .map_err(|e| NetError::invalid_request(format!("JSON body: {e}")))?;
        self.body(body, "application/json")
    }

    /// Declare whether repeating this request is safe, overriding the
    /// method's default (see [`Method::is_idempotent`]).
    pub fn idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent = Some(idempotent);
        self
    }

    /// Send `key` in the `Idempotency-Key` header; the server de-duplicates
    /// on it, so the request is retried even if its method is not
    /// idempotent.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`] if `key` is not a valid header value.
    pub fn idempotency_key(mut self, key: &str) -> Result<Self, NetError> {
        self.headers.insert(IDEMPOTENCY_KEY_HEADER, key)?;
        self.idempotency_key = true;
        Ok(self)
    }

    /// Limit for each attempt, overriding the client default.
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = Some(timeout);
        self
    }

    /// Limit for all attempts and pauses together, overriding the client
    /// default.
    pub fn total_timeout(mut self, timeout: Duration) -> Self {
        self.total_timeout = Some(timeout);
        self
    }

    /// Largest accepted response body, overriding the client default.
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = Some(limit);
        self
    }

    /// Retry policy for this request, overriding the client default.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = Some(policy);
        self
    }

    /// Sign every attempt with `signer`.
    pub fn signer(mut self, signer: Arc<dyn RequestSigner>) -> Self {
        self.signer = Some(signer);
        self
    }

    /// The method.
    pub fn method(&self) -> Method {
        self.method
    }

    /// The URL (not redacted).
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// The headers set so far (signers add theirs per attempt).
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// The body bytes.
    pub fn body_bytes(&self) -> &[u8] {
        &self.body
    }

    /// Whether the request may be retried: its method is idempotent, it is
    /// marked idempotent, or it carries an idempotency key. An explicit
    /// `idempotent(false)` wins over the method default but not over an
    /// idempotency key.
    pub fn is_retry_safe(&self) -> bool {
        self.idempotency_key || self.idempotent.unwrap_or(self.method.is_idempotent())
    }

    pub(crate) fn parsed_url(&self) -> &reqwest::Url {
        &self.url
    }

    pub(crate) fn attempt_timeout_override(&self) -> Option<Duration> {
        self.attempt_timeout
    }

    pub(crate) fn total_timeout_override(&self) -> Option<Duration> {
        self.total_timeout
    }

    pub(crate) fn max_response_bytes_override(&self) -> Option<u64> {
        self.max_response_bytes
    }

    pub(crate) fn retry_override(&self) -> Option<&RetryPolicy> {
        self.retry.as_ref()
    }

    pub(crate) fn signer_ref(&self) -> Option<&Arc<dyn RequestSigner>> {
        self.signer.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_urls_are_typed_and_redacted() {
        let err = Request::get("ftp://user:pw@h.example/");
        assert!(matches!(err, Err(NetError::InvalidUrl { ref url, .. }) if !url.contains("pw")));
        assert!(matches!(
            Request::get("not a url"),
            Err(NetError::InvalidUrl { .. })
        ));
    }

    #[test]
    fn retry_safety_rules() -> Result<(), NetError> {
        assert!(Request::get("http://h.example/")?.is_retry_safe());
        assert!(!Request::post("http://h.example/")?.is_retry_safe());
        assert!(
            Request::post("http://h.example/")?
                .idempotent(true)
                .is_retry_safe()
        );
        assert!(
            !Request::get("http://h.example/")?
                .idempotent(false)
                .is_retry_safe()
        );
        assert!(
            Request::post("http://h.example/")?
                .idempotency_key("k")?
                .is_retry_safe()
        );
        Ok(())
    }

    #[test]
    fn debug_output_hides_credentials() -> Result<(), NetError> {
        let r = Request::get("https://u:p4ss@h.example/?token=t0k")?.bearer_auth("b3arer")?;
        let shown = format!("{r:?}");
        for secret in ["p4ss", "t0k", "b3arer"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        Ok(())
    }
}
