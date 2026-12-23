//! Delivery of signed webhooks through the retry layer.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::{
    EVENT_ID_HEADER, INVALID_EVENT_ID, SIGNATURE_HEADER, WebhookSecret, is_valid_event_id, sign,
    unix_seconds,
};
use crate::error::NetError;
use crate::http::{HttpClient, Request, RequestSigner, SigningRequest};

/// A fresh event id: `evt_` followed by 32 lower-case hex digits from the
/// operating system's CSPRNG.
///
/// # Errors
///
/// [`NetError::Crypto`] if the random source fails.
pub fn generate_event_id() -> Result<String, NetError> {
    let bytes = legalis_crypto::rand::random_bytes(16).map_err(|e| NetError::Crypto {
        reason: format!("random source: {e}"),
    })?;
    Ok(format!("evt_{}", hex::encode(bytes)))
}

/// An event to deliver: id, body bytes and content type.
///
/// ```
/// use legalis_net::webhook::WebhookEvent;
///
/// let event = WebhookEvent::json(&serde_json::json!({ "type": "statute.updated" }))?;
/// assert!(event.id().starts_with("evt_"));
/// assert_eq!(event.content_type(), "application/json");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookEvent {
    id: String,
    body: Vec<u8>,
    content_type: String,
}

impl WebhookEvent {
    /// An event with a caller-chosen id (reuse the id when re-sending the
    /// same event so that receivers can de-duplicate).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] unless
    /// [`is_valid_event_id`](super::is_valid_event_id): empty, longer than
    /// 200 bytes, or not printable ASCII without spaces and `.`.
    pub fn new(
        id: impl Into<String>,
        body: impl Into<Vec<u8>>,
        content_type: impl Into<String>,
    ) -> Result<Self, NetError> {
        let id = id.into();
        if !is_valid_event_id(&id) {
            return Err(NetError::invalid_request(INVALID_EVENT_ID));
        }
        Ok(Self {
            id,
            body: body.into(),
            content_type: content_type.into(),
        })
    }

    /// An event with a generated id and `value` serialized as JSON.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] if `value` does not serialize,
    /// [`NetError::Crypto`] if no id can be generated.
    pub fn json<T: serde::Serialize + ?Sized>(value: &T) -> Result<Self, NetError> {
        let body = serde_json::to_vec(value)
            .map_err(|e| NetError::invalid_request(format!("webhook JSON body: {e}")))?;
        Self::new(generate_event_id()?, body, "application/json")
    }

    /// The event id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The body bytes, exactly as they are sent and signed.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The content type.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }
}

/// A [`RequestSigner`] that sets the `Legalis-Signature` header over the
/// request's `Legalis-Event-Id` header and the exact body of each attempt,
/// timestamped with the client clock. A request without that header is
/// refused.
#[derive(Debug, Clone)]
pub struct WebhookSigner {
    secret: WebhookSecret,
}

impl WebhookSigner {
    /// A signer using `secret`.
    pub fn new(secret: WebhookSecret) -> Self {
        Self { secret }
    }
}

impl RequestSigner for WebhookSigner {
    fn sign(&self, request: &mut SigningRequest<'_>, now: SystemTime) -> Result<(), NetError> {
        let timestamp = unix_seconds(now)
            .ok_or_else(|| NetError::invalid_request("the clock is before 1970"))?;
        let event_id = request
            .headers()
            .get(EVENT_ID_HEADER)
            .ok_or_else(|| {
                NetError::invalid_request("a webhook request needs a Legalis-Event-Id header")
            })?
            .to_string();
        let value = sign(&self.secret, timestamp, &event_id, request.body())?;
        request.headers_mut().insert(SIGNATURE_HEADER, &value)
    }
}

/// The outcome of a successful delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeliveryReport {
    event_id: String,
    attempts: u32,
    status: u16,
    elapsed: Duration,
}

impl DeliveryReport {
    /// The delivered event's id.
    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    /// Attempts made, including the successful one.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// The receiver's final HTTP status (2xx).
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Time from the first attempt to the final answer, on the client clock.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

/// Sends signed webhook events through an [`HttpClient`], retrying
/// transient failures (deliveries carry an idempotency key, so `POST` is
/// retried).
///
/// Redirects are not followed, whatever the client was built with: a
/// followed redirect would hand a signed, replayable delivery to another
/// origin and report it as delivered. A `3xx` answer is a failed delivery
/// ([`NetError::Status`]). [`WebhookSender::follow_redirects`] opts in, for
/// subscribers known to redirect within their own control.
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::http::HttpClient;
/// use legalis_net::webhook::{WebhookEvent, WebhookSecret, WebhookSender};
///
/// let client = HttpClient::new(&legalis_net::HttpClientOptions::new())?;
/// let sender = WebhookSender::new(client, WebhookSecret::new(vec![1_u8; 32])?)?;
/// let event = WebhookEvent::json(&serde_json::json!({ "type": "statute.updated" }))?;
/// let report = sender.deliver("https://subscriber.example/hooks", &event).await?;
/// println!("delivered {} after {} attempt(s)", report.event_id(), report.attempts());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct WebhookSender {
    /// The caller's client, used with [`Self::follow_redirects`].
    following: HttpClient,
    /// The same client with redirects off (the default).
    strict: HttpClient,
    follow_redirects: bool,
    signer: Arc<WebhookSigner>,
}

impl WebhookSender {
    /// A sender delivering through `client`, signing with `secret`.
    /// Redirects are not followed even if `client` would follow them.
    ///
    /// # Errors
    ///
    /// The errors of [`HttpClient::without_redirects`].
    pub fn new(client: HttpClient, secret: WebhookSecret) -> Result<Self, NetError> {
        Ok(Self {
            strict: client.without_redirects()?,
            following: client,
            follow_redirects: false,
            signer: Arc::new(WebhookSigner::new(secret)),
        })
    }

    /// Follow redirects as the client given to [`Self::new`] is configured
    /// to (off by default). The signed delivery then goes wherever the
    /// subscriber redirects it, and a redirected delivery counts as
    /// delivered.
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    fn client(&self) -> &HttpClient {
        if self.follow_redirects {
            &self.following
        } else {
            &self.strict
        }
    }

    /// Deliver `event` to `url`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] for a bad URL; otherwise the errors of
    /// [`HttpClient::send`]: a non-2xx final answer (a redirect included)
    /// is [`NetError::Status`],
    /// exhausted retries are [`NetError::RetryExhausted`] (carrying the
    /// number of attempts and the last failure).
    pub async fn deliver(
        &self,
        url: &str,
        event: &WebhookEvent,
    ) -> Result<DeliveryReport, NetError> {
        let request = Request::post(url)?
            .body(event.body().to_vec(), event.content_type())?
            .header(EVENT_ID_HEADER, event.id())?
            .idempotency_key(event.id())?
            .signer(self.signer.clone());
        let started = self.client().clock().now();
        let response = self.client().send(request).await?;
        let elapsed = self
            .client()
            .clock()
            .now()
            .saturating_duration_since(started);
        tracing::debug!(
            event_id = event.id(),
            attempts = response.attempts(),
            status = response.status(),
            "webhook delivered"
        );
        Ok(DeliveryReport {
            event_id: event.id().to_string(),
            attempts: response.attempts(),
            status: response.status(),
            elapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_unique_and_well_formed() -> Result<(), NetError> {
        let a = generate_event_id()?;
        let b = generate_event_id()?;
        assert_ne!(a, b);
        assert_eq!(a.len(), 4 + 32);
        assert!(a[4..].bytes().all(|c| c.is_ascii_hexdigit()));
        Ok(())
    }

    #[test]
    fn event_ids_are_validated() {
        assert!(WebhookEvent::new("", b"x".to_vec(), "text/plain").is_err());
        assert!(WebhookEvent::new("has space", b"x".to_vec(), "text/plain").is_err());
        assert!(WebhookEvent::new("dot.ted", b"x".to_vec(), "text/plain").is_err());
        assert!(WebhookEvent::new("evt_1", b"x".to_vec(), "text/plain").is_ok());
    }
}
