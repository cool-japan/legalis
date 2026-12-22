//! The request loop shared by the key-management clients: one attempt is
//! classified by the provider's code, and the loop retries what is safe to
//! retry under the client's [`RetryPolicy`].

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::error::{KmsError, KmsProvider};
use crate::error::{NetError, TimeoutScope, TransportKind};
use crate::http::{HttpClient, RandomSource, Request, Response, RetryPolicy, parse_retry_after};

/// How one attempt ended.
pub(crate) enum Attempt {
    /// A 2xx answer.
    Done(Response),
    /// Refused for throttling: nothing was done; may be retried.
    Throttled {
        code: String,
        retry_after: Option<Duration>,
    },
    /// An internal error of the service (5xx): retried only when the
    /// operation is idempotent.
    Internal(KmsError),
    /// 401: the token may have expired; the caller refreshes it once.
    #[cfg_attr(not(feature = "kms-azure"), allow(dead_code))]
    Unauthorized(KmsError),
    /// Not sent at all (connection or TLS failure): may be retried.
    NotSent(NetError),
    /// Lost after sending: retried only when the operation is idempotent.
    Lost(NetError),
    /// Final.
    Fatal(NetError),
}

/// Sends `request` once (no retries inside) and classifies transport
/// failures; `classify` judges the answer.
pub(crate) async fn send_once(
    http: &HttpClient,
    request: Request,
    max_response_bytes: u64,
    classify: impl FnOnce(Response) -> Attempt,
) -> Attempt {
    let request = request
        .retry_policy(RetryPolicy::no_retries())
        .max_response_bytes(max_response_bytes);
    match http.send_any_status(request).await {
        Ok(response) => classify(response),
        Err(error) => match &error {
            NetError::Transport {
                kind: TransportKind::Connect | TransportKind::Tls | TransportKind::KeyExchange,
                ..
            } => Attempt::NotSent(error),
            NetError::Transport { .. }
            | NetError::Timeout {
                scope: TimeoutScope::Attempt | TimeoutScope::Total,
                ..
            } => Attempt::Lost(error),
            _ => Attempt::Fatal(error),
        },
    }
}

/// The `Retry-After` delay of a response, if it carries one.
pub(crate) fn retry_after(response: &Response, http: &HttpClient) -> Option<Duration> {
    response
        .header("retry-after")
        .and_then(|v| parse_retry_after(v, http.clock().wall_time()))
}

/// The retry loop.
#[derive(Clone)]
pub(crate) struct Caller {
    pub(crate) http: HttpClient,
    pub(crate) retry: RetryPolicy,
    pub(crate) random: Arc<dyn RandomSource>,
    pub(crate) provider: KmsProvider,
}

impl std::fmt::Debug for Caller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Caller")
            .field("provider", &self.provider)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl Caller {
    fn may_retry(&self, attempt: u32, started: Instant) -> bool {
        if attempt >= self.retry.max_attempts_value() {
            return false;
        }
        self.retry
            .max_elapsed_value()
            .is_none_or(|limit| self.http.clock().now().saturating_duration_since(started) < limit)
    }

    async fn pause(&self, attempt: u32, retry_after: Option<Duration>) {
        let mut delay = self.retry.backoff_delay(attempt, self.random.as_ref());
        if let Some(after) = retry_after
            && self.retry.honors_retry_after()
        {
            delay = delay.max(after.min(self.retry.max_retry_after_value()));
        }
        self.http.clock().sleep(delay).await;
    }

    /// Runs `attempt` until it succeeds, fails finally, or the retry policy
    /// is exhausted. `idempotent` operations are also retried after
    /// internal errors and lost connections; others report
    /// [`KmsError::OutcomeUnknown`]. A 401 is retried once (after the
    /// attempt function has refreshed its token).
    pub(crate) async fn run<F, Fut>(
        &self,
        operation: &str,
        idempotent: bool,
        mut attempt: F,
    ) -> Result<Response, NetError>
    where
        F: FnMut(u32) -> Fut,
        Fut: Future<Output = Attempt>,
    {
        let started = self.http.clock().now();
        let mut number = 0_u32;
        let mut unauthorized_seen = false;
        loop {
            number += 1;
            let (last, retry_after): (NetError, Option<Duration>) = match attempt(number).await {
                Attempt::Done(response) => return Ok(response),
                Attempt::Fatal(error) => return Err(error),
                Attempt::Unauthorized(error) => {
                    if unauthorized_seen {
                        return Err(error.into());
                    }
                    unauthorized_seen = true;
                    // Retry at once with a fresh token; does not count
                    // against the policy's pauses.
                    continue;
                }
                Attempt::Throttled { code, retry_after } => (
                    KmsError::Throttled {
                        provider: self.provider,
                        code,
                        attempts: number,
                    }
                    .into(),
                    retry_after,
                ),
                Attempt::NotSent(error) => (error, None),
                Attempt::Internal(error) if idempotent => (error.into(), None),
                Attempt::Lost(error) if idempotent => (error, None),
                Attempt::Internal(error) => {
                    return Err(KmsError::OutcomeUnknown {
                        provider: self.provider,
                        operation: operation.to_string(),
                        reason: error.to_string(),
                    }
                    .into());
                }
                Attempt::Lost(error) => {
                    return Err(KmsError::OutcomeUnknown {
                        provider: self.provider,
                        operation: operation.to_string(),
                        reason: error.to_string(),
                    }
                    .into());
                }
            };
            if !self.may_retry(number, started) {
                return Err(last);
            }
            tracing::debug!(
                provider = %self.provider,
                operation,
                attempt = number,
                "retrying key-management request"
            );
            self.pause(number, retry_after).await;
        }
    }
}
