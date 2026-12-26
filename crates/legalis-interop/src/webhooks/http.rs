//! Webhook delivery over HTTP(S), through [`legalis_net`].

use super::{HttpWebhook, WebhookDelivery, WebhookPayload};
use crate::InteropResult;
#[cfg(not(feature = "net"))]
use legalis_core::backend::BackendError;

#[cfg(feature = "net")]
pub use net::HttpDelivery;

impl HttpWebhook {
    /// Posts `payload` to the URL, once, and waits for the answer.
    ///
    /// The request carries an event id that is the same whenever the same
    /// payload is sent (`Legalis-Event-Id` and `Idempotency-Key`), so a
    /// receiver can recognise a repetition. It is not signed: use
    /// `HttpDelivery` with a secret for a receiver that has to know who
    /// sent it. Redirects are not followed.
    ///
    /// Blocks the thread for at most the configured timeout; it can be
    /// called from inside an async runtime.
    ///
    /// # Errors
    ///
    /// * [`crate::InteropError::is_not_configured`] - the URL is empty;
    /// * [`crate::InteropError::is_unsupported_by_build`] - this build has
    ///   no `net` feature;
    /// * [`crate::InteropError::is_outcome_unknown`] - the request was sent
    ///   and no usable answer came, so the event may have been received;
    /// * otherwise the event was not accepted: no connection, a TLS failure,
    ///   or a status other than 2xx.
    pub fn deliver(&self, payload: &WebhookPayload) -> InteropResult<()> {
        #[cfg(feature = "net")]
        {
            HttpDelivery::new(self.clone()).deliver(payload)
        }
        #[cfg(not(feature = "net"))]
        {
            let _ = payload;
            Err(BackendError::unsupported("webhook delivery (cargo feature `net`)").into())
        }
    }
}

impl WebhookDelivery for HttpWebhook {
    /// [`HttpWebhook::deliver`] with the error as text.
    fn send(&self, payload: &WebhookPayload) -> Result<(), String> {
        self.deliver(payload).map_err(|e| e.to_string())
    }

    fn name(&self) -> &str {
        "http"
    }
}

#[cfg(feature = "net")]
mod net {
    use super::*;
    use crate::InteropError;
    use legalis_core::backend::BackendError;
    use legalis_net::http::{Clock, HttpClient, HttpClientOptions, Request, RetryPolicy};
    use legalis_net::webhook::{EVENT_ID_HEADER, WebhookSecret, WebhookSigner};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    /// An [`HttpWebhook`] with a signing secret, retries and connection
    /// settings.
    ///
    /// ```no_run
    /// use legalis_interop::webhooks::{HttpDelivery, HttpWebhook, WebhookManager};
    /// use legalis_net::webhook::WebhookSecret;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let secret = WebhookSecret::new(std::env::var("WEBHOOK_SECRET")?)?;
    /// let webhook = HttpWebhook::new("https://receiver.example/legalis".into());
    /// let mut manager = WebhookManager::new();
    /// manager.register(Box::new(HttpDelivery::new(webhook).with_secret(secret)));
    /// # Ok(())
    /// # }
    /// ```
    #[derive(Debug, Clone)]
    pub struct HttpDelivery {
        webhook: HttpWebhook,
        secret: Option<WebhookSecret>,
        options: Option<HttpClientOptions>,
        retry: RetryPolicy,
        clock: Option<Arc<dyn Clock>>,
    }

    impl HttpDelivery {
        /// Delivery to `webhook`, unsigned and without retries.
        pub fn new(webhook: HttpWebhook) -> Self {
            Self {
                webhook,
                secret: None,
                options: None,
                retry: RetryPolicy::no_retries(),
                clock: None,
            }
        }

        /// Signs every request with `secret`; the receiver checks it with
        /// [`legalis_net::webhook::verify`].
        #[must_use]
        pub fn with_secret(mut self, secret: WebhookSecret) -> Self {
            self.secret = Some(secret);
            self
        }

        /// Repeats a failed request as `retry` says. The timeout of the
        /// [`HttpWebhook`] covers all attempts together.
        #[must_use]
        pub fn with_retries(mut self, retry: RetryPolicy) -> Self {
            self.retry = retry;
            self
        }

        /// Proxies, trusted certificates and other connection settings. Its
        /// limit on redirects is not used: a webhook follows none.
        #[must_use]
        pub fn with_client_options(mut self, options: HttpClientOptions) -> Self {
            self.options = Some(options);
            self
        }

        /// The clock for signature times, deadlines and pauses.
        #[must_use]
        pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
            self.clock = Some(clock);
            self
        }

        /// Posts `payload` and waits for the answer.
        ///
        /// # Errors
        ///
        /// As [`HttpWebhook::deliver`].
        pub fn deliver(&self, payload: &WebhookPayload) -> InteropResult<()> {
            if self.webhook.url.trim().is_empty() {
                return Err(BackendError::not_configured("webhook URL").into());
            }
            let body = body(payload)?;
            // A thread of its own, so that the caller may be inside a runtime.
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()?
                            .block_on(self.post(body))
                    })
                    .join()
                    .unwrap_or_else(|_| {
                        Err(std::io::Error::other("the webhook delivery thread panicked").into())
                    })
            })
        }

        async fn post(&self, body: Vec<u8>) -> InteropResult<()> {
            let timeout = Duration::from_millis(self.webhook.timeout_ms.max(1));
            let options = match &self.options {
                Some(options) => options.clone(),
                // A proxy cannot reach this machine's own loopback address.
                None if is_loopback(&self.webhook.url) => HttpClientOptions::new().no_proxy(),
                None => HttpClientOptions::new(),
            };
            let mut client = HttpClient::builder(options.max_redirects(0))
                .retry_policy(self.retry.clone())
                .attempt_timeout(timeout)
                .total_timeout(timeout);
            if let Some(clock) = &self.clock {
                client = client.clock(clock.clone());
            }
            let client = client.build()?;

            let event_id = format!("evt_{}", legalis_crypto::hash::sha256(&body).to_hex());
            let mut request = Request::post(&self.webhook.url)?;
            let headers: BTreeMap<_, _> = self.webhook.headers.iter().collect();
            for (name, value) in headers {
                request = request.header(name, value)?;
            }
            request = request
                .body(body, "application/json")?
                .header(EVENT_ID_HEADER, &event_id)?
                .idempotency_key(&event_id)?;
            if let Some(secret) = &self.secret {
                request = request.signer(Arc::new(WebhookSigner::new(secret.clone())));
            }
            client.send(request).await?;
            Ok(())
        }
    }

    impl WebhookDelivery for HttpDelivery {
        fn send(&self, payload: &WebhookPayload) -> Result<(), String> {
            self.deliver(payload).map_err(|e| e.to_string())
        }

        fn name(&self) -> &str {
            "http"
        }
    }

    /// The JSON of `payload` with the metadata in the order of their names,
    /// so that equal payloads have equal bodies and with them equal event
    /// ids.
    fn body(payload: &WebhookPayload) -> InteropResult<Vec<u8>> {
        #[derive(serde::Serialize)]
        struct Ordered<'a> {
            event: super::super::WebhookEvent,
            conversion_id: &'a str,
            timestamp: u64,
            source_format: Option<crate::LegalFormat>,
            target_format: Option<crate::LegalFormat>,
            report: Option<&'a crate::ConversionReport>,
            error: Option<&'a str>,
            metadata: BTreeMap<&'a String, &'a String>,
        }
        serde_json::to_vec(&Ordered {
            event: payload.event,
            conversion_id: &payload.conversion_id,
            timestamp: payload.timestamp,
            source_format: payload.source_format,
            target_format: payload.target_format,
            report: payload.report.as_ref(),
            error: payload.error.as_deref(),
            metadata: payload.metadata.iter().collect(),
        })
        .map_err(|e| InteropError::SerializationError(e.to_string()))
    }

    /// Whether the host of `url` is a loopback address or `localhost`.
    fn is_loopback(url: &str) -> bool {
        let after = url.split_once("://").map_or(url, |(_, rest)| rest);
        let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        };
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::LegalFormat;
        use legalis_net::test_util::{MockHttpServer, MockResponse};
        use legalis_net::webhook::{SIGNATURE_HEADER, SignatureHeader, verify};
        use std::time::UNIX_EPOCH;

        type TestResult = Result<(), Box<dyn std::error::Error>>;

        fn payload() -> WebhookPayload {
            WebhookPayload::conversion_started("c1".into(), LegalFormat::L4, LegalFormat::Catala)
                .with_metadata("user".into(), "u1".into())
                .with_metadata("case".into(), "42".into())
        }

        fn delivery(server: &MockHttpServer) -> HttpDelivery {
            let webhook =
                HttpWebhook::new(server.url("/hook")).with_header("X-Tenant".into(), "t1".into());
            HttpDelivery::new(webhook).with_client_options(server.client_options())
        }

        #[test]
        fn a_signed_event_arrives_and_verifies() -> TestResult {
            let server = MockHttpServer::start_tls()?;
            server
                .on("POST", "/hook")
                .respond_sequence([MockResponse::text(503, "busy"), MockResponse::ok()]);
            let secret = WebhookSecret::new("0123456789abcdef")?;
            let payload = payload();
            delivery(&server)
                .with_secret(secret.clone())
                .with_retries(RetryPolicy::new().initial_backoff(Duration::from_millis(1)))
                .deliver(&payload)?;
            let requests = server.requests();
            assert_eq!(requests.len(), 2);
            let mut ids = Vec::new();
            for request in &requests {
                assert_eq!(request.header("x-tenant"), Some("t1"));
                let received: WebhookPayload = request.json()?;
                assert_eq!(received.metadata, payload.metadata);
                assert_eq!(received.timestamp, payload.timestamp);
                let id = request.header(EVENT_ID_HEADER).ok_or("event id")?;
                assert_eq!(request.header("idempotency-key"), Some(id));
                let signature = request.header(SIGNATURE_HEADER).ok_or("signature")?;
                let signed_at = SignatureHeader::parse(signature)?.timestamp();
                verify(
                    signature,
                    id,
                    request.body(),
                    &secret,
                    Duration::from_secs(300),
                    UNIX_EPOCH + Duration::from_secs(signed_at),
                )?;
                ids.push(id.to_string());
            }
            assert_eq!(ids[0], ids[1]);
            Ok(())
        }

        #[test]
        fn what_is_not_a_delivery_is_an_error_of_its_kind() -> TestResult {
            let server = MockHttpServer::start()?;
            let route = server.on("POST", "/hook");
            route.respond_sequence([
                MockResponse::text(410, "gone"),
                MockResponse::new(302).header("location", "/other"),
                MockResponse::reset(),
            ]);
            let delivery = delivery(&server);
            for _ in 0..2 {
                let error = delivery.deliver(&payload()).expect_err("refused");
                assert!(
                    !error.is_outcome_unknown() && !error.is_not_configured(),
                    "{error}"
                );
            }
            let error = delivery.deliver(&payload()).expect_err("no answer");
            assert!(error.is_outcome_unknown(), "{error}");
            assert_eq!(server.request_count(), 3, "no retry and no redirect");

            let empty = HttpWebhook::new(String::new());
            let error = empty.deliver(&payload()).expect_err("no URL");
            assert!(error.is_not_configured());
            assert!(empty.send(&payload()).is_err());
            Ok(())
        }

        /// A receiver that fails, and one that does not answer in time.
        #[test]
        fn an_error_status_and_a_timeout_are_errors() -> TestResult {
            let server = MockHttpServer::start()?;
            server.on("POST", "/hook").respond_sequence([
                MockResponse::text(500, "broken"),
                MockResponse::ok().delay(Duration::from_secs(20)),
            ]);
            let webhook = HttpWebhook::new(server.url("/hook"));
            let error = webhook.send(&payload()).expect_err("status 500");
            assert!(error.contains("500"), "{error}");
            // The answer would be 200, but only after the timeout.
            let impatient = webhook.with_timeout(2000);
            let error = impatient.deliver(&payload()).expect_err("timeout");
            assert!(error.is_outcome_unknown(), "{error}");
            assert_eq!(server.request_count(), 2, "sent once each");
            Ok(())
        }

        #[tokio::test]
        async fn it_can_be_called_inside_a_runtime() -> TestResult {
            let server = MockHttpServer::start()?;
            server.on("POST", "/hook").respond(MockResponse::ok());
            delivery(&server).deliver(&payload())?;
            assert_eq!(server.request_count(), 1);
            Ok(())
        }

        #[test]
        fn loopback_addresses_are_recognised() {
            for url in [
                "http://127.0.0.1:80/x",
                "http://[::1]:1/",
                "http://LOCALHOST",
            ] {
                assert!(is_loopback(url), "{url}");
            }
            for url in ["http://127.0.0.1.example/", "https://example/127.0.0.1", ""] {
                assert!(!is_loopback(url), "{url}");
            }
        }

        #[test]
        fn secrets_are_not_in_the_debug_output() {
            let webhook = HttpWebhook::new("https://u:hunter2@h.example/?token=hunter2".into())
                .with_header("Authorization".into(), "Bearer hunter2".into())
                .with_header("X-Api-Key".into(), "hunter2".into());
            let shown = format!("{:?}", HttpDelivery::new(webhook));
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(shown.contains("h.example") && shown.contains("Authorization"));
        }
    }
}
