//! The HTTP side of webhook delivery.

use super::{Shared, WebhookConfig, WebhookDeliveryResult, WebhookPayload, failed};
use crate::delivery::channels::classify_http;
use crate::delivery::client::Failure;
use crate::net_export;
use legalis_net::NetError;
use legalis_net::http::{HttpClient, Request, Response, RetryPolicy};
use legalis_net::webhook::{EVENT_ID_HEADER, WebhookSecret, WebhookSigner};
use std::sync::Arc;
use std::time::Duration;

/// Longest pause between two attempts.
const MAX_DELAY: Duration = Duration::from_secs(3600);

/// Most of a response body that is kept in a delivery result.
const MAX_KEPT_BODY_CHARS: usize = 4096;

/// Posts one event, signed when there is a secret.
pub(crate) async fn post_event(
    client: &HttpClient,
    url: &str,
    secret: Option<&WebhookSecret>,
    event_id: &str,
    body: Vec<u8>,
) -> Result<Response, NetError> {
    let mut request = Request::post(url)?
        .body(body, "application/json")?
        .header(EVENT_ID_HEADER, event_id)?
        .idempotency_key(event_id)?;
    if let Some(secret) = secret {
        request = request.signer(Arc::new(WebhookSigner::new(secret.clone())));
    }
    client.send(request).await
}

/// The pause before attempt `attempt + 1`.
fn delay(first: u64, attempt: u32) -> Duration {
    let factor = 1u64
        .checked_shl(attempt.saturating_sub(1))
        .unwrap_or(u64::MAX);
    Duration::from_secs(first.saturating_mul(factor)).min(MAX_DELAY)
}

pub(super) async fn deliver_one(
    shared: &Shared,
    mut payload: WebhookPayload,
    config: &WebhookConfig,
) -> WebhookDeliveryResult {
    let prepared = config
        .secret
        .as_deref()
        .map(WebhookSecret::new)
        .transpose()
        .map_err(crate::AuditError::from)
        .and_then(|secret| {
            let client = net_export::client(
                shared.http.options(),
                RetryPolicy::no_retries(),
                Duration::from_secs(config.timeout_secs.max(1)),
            )?;
            Ok((secret, client))
        });
    let (secret, client) = match prepared {
        Ok(prepared) => prepared,
        Err(e) => return failed(0, e),
    };
    let event_id = payload.metadata.webhook_id.clone();
    let attempts = config.max_retries.max(1);
    let mut attempt = 1;
    loop {
        payload.metadata.attempt = attempt;
        let body = match serde_json::to_vec(&payload) {
            Ok(body) => body,
            Err(e) => return failed(attempt - 1, format!("Failed to serialize payload: {e}")),
        };
        let error = match post_event(&client, &config.url, secret.as_ref(), &event_id, body).await {
            Ok(response) => {
                let body = String::from_utf8_lossy(response.body());
                return WebhookDeliveryResult {
                    success: true,
                    status_code: Some(response.status()),
                    response_body: Some(body.chars().take(MAX_KEPT_BODY_CHARS).collect()),
                    error: None,
                    attempts: attempt,
                };
            }
            Err(error) => error,
        };
        let (status_code, response_body) = match &error {
            NetError::Status {
                status,
                body_excerpt,
                ..
            } => (Some(*status), Some(body_excerpt.clone())),
            _ => (None, None),
        };
        // The event id makes a repeated request idempotent.
        let (retry, error) = match classify_http(error, true, "webhook") {
            Failure::Retry(e) => (true, e),
            Failure::Stop(e) => (false, e),
        };
        if !retry || attempt >= attempts {
            return WebhookDeliveryResult {
                status_code,
                response_body,
                ..failed(attempt, error)
            };
        }
        tokio::time::sleep(delay(config.retry_delay_secs, attempt)).await;
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::WebhookNotifier;
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    use std::time::SystemTime;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SECRET: &str = "0123456789abcdef0123";

    fn config(server: &MockHttpServer, path: &str) -> WebhookConfig {
        let mut config = WebhookConfig::new(server.url(path)).with_secret(SECRET.into());
        config.retry_delay_secs = 0;
        config
    }

    fn notifier(server: &MockHttpServer, configs: Vec<WebhookConfig>) -> WebhookNotifier {
        WebhookNotifier::with_http_options(configs, server.client_options())
    }

    #[tokio::test]
    async fn the_signature_verifies_and_a_busy_endpoint_is_retried() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/hook").respond_sequence([
            MockResponse::text(503, "busy"),
            MockResponse::text(500, "boom"),
            MockResponse::text(200, "thanks"),
        ]);
        let notifier = notifier(&server, vec![config(&server, "/hook")]);
        let outcomes = notifier.deliver(sample(1)).await;
        let result = &outcomes[0].result;
        assert!(result.success, "{result:?}");
        assert_eq!((result.attempts, result.status_code), (3, Some(200)));
        assert_eq!(result.response_body.as_deref(), Some("thanks"));

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        let secret = WebhookSecret::new(SECRET)?;
        for (n, request) in requests.iter().enumerate() {
            let id = request.header(EVENT_ID_HEADER).ok_or("event id")?;
            assert_eq!(id, outcomes[0].webhook_id);
            assert_eq!(request.header("idempotency-key"), Some(id));
            let signature = request.header("legalis-signature").ok_or("signature")?;
            let signed_at = legalis_net::webhook::SignatureHeader::parse(signature)?.timestamp();
            let check = |body: &[u8], secret: &WebhookSecret| {
                legalis_net::webhook::verify(
                    signature,
                    id,
                    body,
                    secret,
                    Duration::from_secs(300),
                    SystemTime::UNIX_EPOCH + Duration::from_secs(signed_at),
                )
                .is_ok()
            };
            assert!(check(request.body(), &secret));
            assert!(!check(b"{}", &secret));
            assert!(!check(
                request.body(),
                &WebhookSecret::new("another secret 1234")?
            ));
            let payload: WebhookPayload = request.json()?;
            assert_eq!(payload.metadata.attempt as usize, n + 1);
            assert_eq!(payload.record.id, outcomes[0].record_id);
        }
        Ok(())
    }

    #[tokio::test]
    async fn failures_are_reported_per_endpoint() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/ok").respond(MockResponse::ok());
        server
            .on("POST", "/gone")
            .respond(MockResponse::text(410, "gone"));
        server
            .on("POST", "/down")
            .respond(MockResponse::text(503, "down"));
        server
            .on("POST", "/moved")
            .respond(MockResponse::new(302).header("location", "/ok"));
        let weak = config(&server, "/ok").with_secret("short".into());
        let notifier = notifier(
            &server,
            vec![
                config(&server, "/ok"),
                config(&server, "/gone"),
                config(&server, "/down").with_max_retries(2),
                config(&server, "/moved"),
                weak,
            ],
        );
        notifier.notify(sample(1)).await?;
        notifier.flush().await;
        let outcomes = notifier.outcomes();
        let seen: Vec<_> = outcomes
            .iter()
            .map(|o| (o.result.success, o.result.status_code, o.result.attempts))
            .collect();
        assert_eq!(
            seen,
            [
                (true, Some(200), 1),
                (false, Some(410), 1),
                (false, Some(503), 2),
                (false, Some(302), 1),
                (false, None, 0),
            ]
        );
        assert!(outcomes.iter().skip(1).all(|o| o.result.error.is_some()));
        // Nothing was sent for the weak secret: 1 + 1 + 2 + 1 requests.
        assert_eq!(server.request_count(), 5);
        Ok(())
    }

    #[tokio::test]
    async fn the_documented_event_name_matches_every_record() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/hook").respond(MockResponse::ok());
        let notifier = notifier(
            &server,
            vec![
                config(&server, "/hook").with_event_filter("audit.record.created".into()),
                config(&server, "/hook").with_event_filter("Appeal".into()),
            ],
        );
        assert_eq!(notifier.deliver(sample(1)).await.len(), 1);
        Ok(())
    }

    #[test]
    fn delays_double_up_to_an_hour() {
        let seconds: Vec<u64> = (1..=4).map(|n| delay(5, n).as_secs()).collect();
        assert_eq!(seconds, [5, 10, 20, 40]);
        assert_eq!(delay(5, 1000), MAX_DELAY);
        assert_eq!(delay(0, 3), Duration::ZERO);
    }
}
