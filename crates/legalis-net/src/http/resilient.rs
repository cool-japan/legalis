//! The resilient HTTP client: retries, timeouts, size limit, typed status
//! errors and redacted diagnostics over a TLS-correct reqwest client.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::clock::{Clock, OsRandom, RandomSource, SystemClock};
use super::headers::{Headers, Method};
use super::options::HttpClientOptions;
use super::request::{Request, SigningRequest};
use super::response::Response;
use super::retry::RetryPolicy;
use super::{is_certificate_error, rustls_error_in_chain};
use crate::error::{NetError, TimeoutScope, TransportKind};
use crate::redact::redact_url;

/// Default largest response body accepted: 16 MiB.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// Default limit for a whole operation (every attempt and pause): 5 min.
pub const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);

/// An HTTP client that retries transient failures of idempotent requests,
/// enforces per-attempt and total timeouts and a response-size limit, turns
/// non-2xx answers into [`NetError::Status`], and never puts credentials
/// into errors or logs.
///
/// Cloning is cheap; clones share the connection pool.
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::HttpClientOptions;
/// use legalis_net::http::{HttpClient, Request};
///
/// let client = HttpClient::new(&HttpClientOptions::new())?;
/// #[derive(serde::Deserialize)]
/// struct Health { status: String }
/// let health: Health = client.get_json("https://api.example/health").await?;
/// let created = client
///     .send(Request::post("https://api.example/items")?
///         .json(&serde_json::json!({ "name": "x" }))?
///         .idempotency_key("items-x-1")?)
///     .await?;
/// # drop((health.status, created));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    retry: RetryPolicy,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
    connect_timeout: Duration,
    attempt_timeout: Option<Duration>,
    total_timeout: Option<Duration>,
    max_response_bytes: u64,
    max_redirects: usize,
    post_quantum_required: bool,
    /// The options the client was built from, kept to derive variants
    /// ([`HttpClient::without_redirects`]).
    options: HttpClientOptions,
}

/// Builder for [`HttpClient`].
///
/// ```
/// use std::time::Duration;
/// use legalis_net::HttpClientOptions;
/// use legalis_net::http::{HttpClient, RetryPolicy};
///
/// let client = HttpClient::builder(HttpClientOptions::new())
///     .retry_policy(RetryPolicy::new().max_attempts(5))
///     .attempt_timeout(Duration::from_secs(10))
///     .total_timeout(Duration::from_secs(60))
///     .max_response_bytes(1024 * 1024)
///     .build()?;
/// assert_eq!(client.retry_policy().max_attempts_value(), 5);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug)]
pub struct HttpClientBuilder {
    options: HttpClientOptions,
    retry: RetryPolicy,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
    attempt_timeout: Option<Duration>,
    total_timeout: Option<Duration>,
    max_response_bytes: u64,
}

impl HttpClientBuilder {
    /// Default retry policy for requests that do not set their own.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Clock used for deadlines, pauses and signature timestamps.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Random source for backoff jitter.
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// Limit for each attempt. Defaults to the options' total timeout
    /// ([`HttpClientOptions::timeout`]).
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = Some(timeout);
        self
    }

    /// No per-attempt limit (the total timeout still applies).
    pub fn no_attempt_timeout(mut self) -> Self {
        self.attempt_timeout = None;
        self
    }

    /// Limit for every attempt and pause together. Defaults to
    /// [`DEFAULT_TOTAL_TIMEOUT`].
    pub fn total_timeout(mut self, timeout: Duration) -> Self {
        self.total_timeout = Some(timeout);
        self
    }

    /// No overall limit (each attempt is still limited).
    pub fn no_total_timeout(mut self) -> Self {
        self.total_timeout = None;
        self
    }

    /// Largest accepted response body. Defaults to
    /// [`DEFAULT_MAX_RESPONSE_BYTES`].
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// Everything [`HttpClientOptions::build`] reports.
    pub fn build(self) -> Result<HttpClient, NetError> {
        // Timeouts are enforced here, per attempt and in total; the
        // underlying client keeps only its connect timeout.
        let inner = self.options.clone().no_timeout().build()?;
        Ok(HttpClient {
            inner,
            retry: self.retry,
            clock: self.clock,
            random: self.random,
            connect_timeout: self.options.connect_timeout_value(),
            max_redirects: self.options.max_redirects_value(),
            post_quantum_required: self
                .options
                .tls_options_value()
                .key_exchange_policy()
                .requires_post_quantum(),
            attempt_timeout: self.attempt_timeout,
            total_timeout: self.total_timeout,
            max_response_bytes: self.max_response_bytes,
            options: self.options,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusMode {
    /// Non-2xx final responses become [`NetError::Status`].
    Strict,
    /// The final response is returned whatever its status.
    AnyStatus,
}

enum Outcome {
    Done(Response),
    RetryableResponse(Response),
    Failed { error: NetError, transient: bool },
}

impl HttpClient {
    /// A client with these options and the defaults of
    /// [`HttpClientBuilder`].
    ///
    /// # Errors
    ///
    /// Everything [`HttpClientOptions::build`] reports.
    pub fn new(options: &HttpClientOptions) -> Result<Self, NetError> {
        Self::builder(options.clone()).build()
    }

    /// A builder starting from `options`.
    pub fn builder(options: HttpClientOptions) -> HttpClientBuilder {
        let attempt_timeout = options.timeout_value();
        HttpClientBuilder {
            options,
            retry: RetryPolicy::new(),
            clock: Arc::new(SystemClock),
            random: Arc::new(OsRandom),
            attempt_timeout,
            total_timeout: Some(DEFAULT_TOTAL_TIMEOUT),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    /// The default retry policy.
    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry
    }

    /// The clock used for deadlines, pauses and signature timestamps.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// The default response-size limit.
    pub fn max_response_bytes(&self) -> u64 {
        self.max_response_bytes
    }

    /// How many redirects the client follows (0: none; a `3xx` answer is
    /// then returned as it is).
    pub fn max_redirects(&self) -> usize {
        self.max_redirects
    }

    /// A client like this one that never follows redirects: a `3xx`
    /// answer is returned as it is (and is an error for [`Self::send`]).
    /// Clients of this crate that carry credentials or signed payloads use
    /// it unless the caller opts in to redirects, so a redirect cannot hand
    /// them to another origin. Returns a clone when redirects are already
    /// off; otherwise a new connection pool with the same options, retry
    /// policy, clock, random source, timeouts and size limit.
    ///
    /// # Errors
    ///
    /// Everything [`HttpClientOptions::build`] reports.
    pub fn without_redirects(&self) -> Result<Self, NetError> {
        if self.max_redirects == 0 {
            return Ok(self.clone());
        }
        let options = self.options.clone().max_redirects(0);
        Ok(Self {
            inner: options.clone().no_timeout().build()?,
            max_redirects: 0,
            options,
            ..self.clone()
        })
    }

    /// Send `request`, retrying as its policy allows; a final non-2xx
    /// answer is an error.
    ///
    /// # Errors
    ///
    /// [`NetError::Status`] for a non-2xx answer (wrapped in
    /// [`NetError::RetryExhausted`] when retries were made),
    /// [`NetError::Transport`], [`NetError::Timeout`], [`NetError::TooLarge`],
    /// or whatever the request's signer reports.
    pub async fn send(&self, request: Request) -> Result<Response, NetError> {
        self.execute(request, StatusMode::Strict).await
    }

    /// Like [`Self::send`], but the final response is returned whatever its
    /// status (retryable statuses are still retried first).
    ///
    /// # Errors
    ///
    /// As [`Self::send`], except [`NetError::Status`].
    pub async fn send_any_status(&self, request: Request) -> Result<Response, NetError> {
        self.execute(request, StatusMode::AnyStatus).await
    }

    /// `GET url` and parse the 2xx JSON answer into `T`.
    ///
    /// # Errors
    ///
    /// As [`Self::send`], and [`NetError::Decode`].
    pub async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, NetError> {
        let request = Request::get(url)?.header("accept", "application/json")?;
        self.send(request).await?.json()
    }

    /// `POST url` with `body` as JSON and parse the 2xx JSON answer into
    /// `T`. A `POST` is not retried unless it is made through
    /// [`Self::send`] with an idempotency key or marked idempotent.
    ///
    /// # Errors
    ///
    /// As [`Self::send`], [`NetError::InvalidRequest`] if `body` does not
    /// serialize, and [`NetError::Decode`].
    pub async fn post_json<B, T>(&self, url: &str, body: &B) -> Result<T, NetError>
    where
        B: serde::Serialize + ?Sized,
        T: serde::de::DeserializeOwned,
    {
        let request = Request::post(url)?
            .header("accept", "application/json")?
            .json(body)?;
        self.send(request).await?.json()
    }

    async fn execute(&self, request: Request, mode: StatusMode) -> Result<Response, NetError> {
        let policy = request.retry_override().unwrap_or(&self.retry).clone();
        let max_attempts = if request.is_retry_safe() {
            policy.max_attempts_value()
        } else {
            1
        };
        let attempt_timeout = request.attempt_timeout_override().or(self.attempt_timeout);
        let total_timeout = request.total_timeout_override().or(self.total_timeout);
        let limit = request
            .max_response_bytes_override()
            .unwrap_or(self.max_response_bytes);
        let shown_url = redact_url(request.url());
        let start = self.clock.now();
        let deadline = total_timeout.and_then(|t| start.checked_add(t));

        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let outcome = self
                .timed_attempt(
                    &request,
                    attempt,
                    limit,
                    &shown_url,
                    attempt_timeout,
                    total_timeout,
                    deadline,
                )
                .await;
            let pending = match outcome {
                Outcome::Done(response) => return finish(response, mode),
                Outcome::Failed {
                    error,
                    transient: false,
                } => return Err(error),
                other => other,
            };

            let retry_after = match &pending {
                Outcome::RetryableResponse(response) if policy.honors_retry_after() => response
                    .header("retry-after")
                    .and_then(|v| super::retry::parse_retry_after(v, self.clock.wall_time())),
                _ => None,
            };
            let delay = match retry_after {
                Some(wait) => wait,
                None => policy.backoff_delay(attempt, self.random.as_ref()),
            };
            let now = self.clock.now();
            let stop_reason = if attempt >= max_attempts {
                Some(if max_attempts == 1 && !request.is_retry_safe() {
                    "the request is not idempotent"
                } else {
                    "attempt limit reached"
                })
            } else if retry_after.is_some_and(|w| w > policy.max_retry_after_value()) {
                Some("Retry-After exceeds the configured maximum")
            } else if policy
                .max_elapsed_value()
                .is_some_and(|m| now.saturating_duration_since(start).saturating_add(delay) > m)
            {
                Some("the elapsed-time budget would be exceeded")
            } else if deadline.is_some_and(|d| now.checked_add(delay).is_none_or(|t| t >= d)) {
                Some("the total timeout would pass during the pause")
            } else {
                None
            };

            if let Some(reason) = stop_reason {
                tracing::debug!(url = %shown_url, attempt, reason, "not retrying");
                return give_up(pending, attempt, mode);
            }
            tracing::warn!(
                url = %shown_url,
                attempt,
                delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                failure = %describe(&pending),
                "retrying request"
            );
            self.clock.sleep(delay).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn timed_attempt(
        &self,
        request: &Request,
        attempt: u32,
        limit: u64,
        shown_url: &str,
        attempt_timeout: Option<Duration>,
        total_timeout: Option<Duration>,
        deadline: Option<Instant>,
    ) -> Outcome {
        let now = self.clock.now();
        let remaining = deadline.map(|d| d.saturating_duration_since(now));
        let (budget, scope, configured) = match (attempt_timeout, remaining) {
            (Some(a), Some(r)) if r < a => (Some(r), TimeoutScope::Total, total_timeout),
            (Some(a), _) => (Some(a), TimeoutScope::Attempt, Some(a)),
            (None, Some(r)) => (Some(r), TimeoutScope::Total, total_timeout),
            (None, None) => (None, TimeoutScope::Attempt, None),
        };
        let timeout_error = || NetError::Timeout {
            target: shown_url.to_string(),
            scope,
            after: configured.unwrap_or_default(),
        };
        let result = match budget {
            Some(budget) if budget.is_zero() => Err(timeout_error()),
            Some(budget) => {
                match tokio::time::timeout(budget, self.attempt(request, attempt, limit, shown_url))
                    .await
                {
                    Ok(result) => result,
                    Err(_elapsed) => Err(timeout_error()),
                }
            }
            None => self.attempt(request, attempt, limit, shown_url).await,
        };
        match result {
            Ok(response) => {
                let policy = request.retry_override().unwrap_or(&self.retry);
                if policy.is_retryable_status(response.status()) {
                    Outcome::RetryableResponse(response)
                } else {
                    Outcome::Done(response)
                }
            }
            Err(error) => {
                let transient = match &error {
                    NetError::Transport { kind, .. } => kind.is_transient(),
                    NetError::Timeout { scope, .. } => *scope == TimeoutScope::Attempt,
                    _ => false,
                };
                Outcome::Failed { error, transient }
            }
        }
    }

    async fn attempt(
        &self,
        request: &Request,
        attempt: u32,
        limit: u64,
        shown_url: &str,
    ) -> Result<Response, NetError> {
        let mut headers = request.headers().clone();
        if let Some(signer) = request.signer_ref() {
            let mut view = SigningRequest::new(
                request.method(),
                request.url(),
                &mut headers,
                request.body_bytes(),
                attempt,
            );
            signer.sign(&mut view, self.clock.wall_time())?;
        }
        let mut builder = self
            .inner
            .request(request.method().to_reqwest(), request.parsed_url().clone())
            .headers(headers.to_reqwest()?);
        if !request.body_bytes().is_empty() {
            builder = builder.body(request.body_bytes().to_vec());
        }
        tracing::debug!(method = %request.method(), url = %shown_url, attempt, "sending request");
        let mut response = builder
            .send()
            .await
            .map_err(|e| self.transport_error(e, shown_url))?;
        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let response_headers = Headers::from_reqwest(response.headers());
        let too_large = || NetError::TooLarge {
            url: redact_url(&final_url),
            limit,
        };
        if request.method() != Method::Head
            && response.content_length().is_some_and(|len| len > limit)
        {
            return Err(too_large());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| self.transport_error(e, shown_url))?
        {
            let new_len = u64::try_from(body.len() + chunk.len()).unwrap_or(u64::MAX);
            if new_len > limit {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        tracing::debug!(url = %shown_url, attempt, status, bytes = body.len(), "response received");
        Ok(Response::new(
            status,
            response_headers,
            body,
            &final_url,
            attempt,
        ))
    }

    fn transport_error(&self, err: reqwest::Error, shown_url: &str) -> NetError {
        if err.is_timeout() {
            // The underlying client has no total timeout, so this is the
            // connect timeout.
            return NetError::Timeout {
                target: shown_url.to_string(),
                scope: TimeoutScope::Attempt,
                after: self.connect_timeout,
            };
        }
        let tls = rustls_error_in_chain(&err);
        let kind = if tls
            .is_some_and(|tls| crate::tls::is_key_exchange_refusal(tls, self.post_quantum_required))
        {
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
            url: shown_url.to_string(),
            kind,
            source: Box::new(err.without_url()),
        }
    }
}

fn finish(response: Response, mode: StatusMode) -> Result<Response, NetError> {
    match mode {
        StatusMode::Strict => response.error_for_status(),
        StatusMode::AnyStatus => Ok(response),
    }
}

fn give_up(pending: Outcome, attempts: u32, mode: StatusMode) -> Result<Response, NetError> {
    let error = match pending {
        Outcome::Done(response) => return finish(response, mode),
        Outcome::RetryableResponse(response) => match mode {
            StatusMode::AnyStatus => return Ok(response),
            StatusMode::Strict => response.status_error(),
        },
        Outcome::Failed { error, .. } => error,
    };
    if attempts <= 1 {
        Err(error)
    } else {
        Err(NetError::RetryExhausted {
            attempts,
            last: Box::new(error),
        })
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Done(r) | Outcome::RetryableResponse(r) => format!("HTTP {}", r.status()),
        Outcome::Failed { error, .. } => error.to_string(),
    }
}
