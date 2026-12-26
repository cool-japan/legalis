//! Delivery of [`WebhookPayload`]s.

use super::WebhookPayload;
use crate::endpoint::{HttpSetup, checked};
use crate::runtime::block_on_scoped;
use crate::service_error::ServiceResult;
use legalis_net::HttpClientOptions;
use legalis_net::http::RetryPolicy;
use legalis_net::redact::redact_url;
use legalis_net::webhook::{
    DeliveryReport, WebhookEvent as Delivery, WebhookSecret, WebhookSender,
};
use std::fmt;

/// Sends [`WebhookPayload`]s to one receiver, as signed `POST` requests.
///
/// The body is the JSON of the payload. The headers and the signature
/// (HMAC-SHA256 over time, event id and body) are those of
/// [`legalis_net::webhook`], whose `verify` is the check for the receiver. A
/// delivery that failed for a passing reason is repeated with the same event
/// id, by which the receiver recognises it. Redirects are not followed.
///
/// # Examples
///
/// ```
/// use legalis_diff::integration::WebhookClient;
/// use legalis_net::webhook::WebhookSecret;
///
/// let secret = WebhookSecret::generate()?;
/// let client = WebhookClient::new("https://hooks.example/statutes", secret.clone())?;
/// assert_eq!(client.url(), "https://hooks.example/statutes");
/// // Statutes are not sent unencrypted.
/// assert!(WebhookClient::new("http://hooks.example/statutes", secret).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct WebhookClient {
    url: String,
    secret: WebhookSecret,
    http: HttpSetup,
}

impl fmt::Debug for WebhookClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookClient")
            .field("url", &redact_url(&self.url))
            .finish_non_exhaustive()
    }
}

impl WebhookClient {
    /// A client for the receiver at `url`, which shares `secret`.
    ///
    /// # Errors
    ///
    /// [`crate::service_error::ServiceError::InvalidInput`] for an address
    /// that is neither `https` nor on the loopback interface, or that has
    /// credentials in it; an address that is no URL.
    pub fn new(url: &str, secret: WebhookSecret) -> ServiceResult<Self> {
        Ok(Self {
            url: checked("the webhook receiver", url)?,
            secret,
            http: HttpSetup::default(),
        })
    }

    /// HTTP options: private certificate authorities, proxies, time limits.
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// Which failed deliveries are repeated, and how often.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.http.set_retry(policy);
        self
    }

    /// The address of the receiver, in normalized form.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Sends a payload and waits until the receiver has accepted it.
    ///
    /// # Errors
    ///
    /// Network failures, and any answer but a success (2xx).
    /// [`crate::service_error::ServiceError::is_outcome_unknown`] tells
    /// whether the receiver may have it all the same.
    pub fn deliver(&self, payload: &WebhookPayload) -> ServiceResult<DeliveryReport> {
        block_on_scoped(self.deliver_async(payload))?
    }

    /// [`Self::deliver`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::deliver`].
    pub async fn deliver_async(&self, payload: &WebhookPayload) -> ServiceResult<DeliveryReport> {
        let sender = WebhookSender::new(self.http.client()?, self.secret.clone())?;
        let event = Delivery::json(payload)?;
        Ok(sender.deliver(&self.url, &event).await?)
    }
}
