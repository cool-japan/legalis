//! HTTP clients with a Pure Rust TLS stack, and a resilient request layer.
//!
//! Every client built here carries its own preconfigured
//! [`rustls::ClientConfig`], built by [`crate::TlsOptions`]: the Pure Rust
//! crypto provider from [`crate::crypto_provider`], safe default protocol
//! versions (TLS 1.2 and 1.3), the Mozilla root certificates from
//! `webpki-roots` plus any private roots you add, and ALPN matching what the
//! enabled reqwest features can speak. Building a client never consults or
//! modifies the process-wide rustls provider.
//!
//! Two levels are offered:
//!
//! - [`HttpClientOptions`] / [`client`] build a plain [`reqwest::Client`].
//! - [`HttpClient`] wraps one with retries ([`RetryPolicy`]: exponential
//!   backoff with full jitter, `Retry-After`, idempotency rules), per-attempt
//!   and total timeouts, a response-size limit, typed status errors with a
//!   bounded body excerpt, per-attempt request signing ([`RequestSigner`]),
//!   JSON helpers, and redaction of credentials in every error and log line
//!   (see [`crate::redact`]). Time and randomness are injected ([`Clock`],
//!   [`RandomSource`]) so tests run instantly and deterministically.
//!
//! ```
//! use legalis_net::http::{HttpClient, Request, RetryPolicy};
//!
//! let client = HttpClient::builder(legalis_net::HttpClientOptions::new())
//!     .retry_policy(RetryPolicy::new().max_attempts(4))
//!     .build()?;
//! let request = Request::get("https://api.example/v1/status")?;
//! assert!(request.is_retry_safe());
//! # drop(client);
//! # Ok::<(), legalis_net::NetError>(())
//! ```

mod cert_error;
mod clock;
mod headers;
mod options;
mod request;
mod resilient;
mod response;
mod retry;

pub use cert_error::{is_certificate_error, rustls_error_in_chain};
pub use clock::{Clock, OsRandom, RandomSource, SleepFuture, SystemClock};
pub use headers::{Headers, Method};
pub use options::HttpClientOptions;
pub use request::{IDEMPOTENCY_KEY_HEADER, Request, RequestSigner, SigningRequest};
pub use resilient::{
    DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_TOTAL_TIMEOUT, HttpClient, HttpClientBuilder,
};
pub use response::{BODY_EXCERPT_LIMIT, Response};
pub use retry::{
    DEFAULT_INITIAL_BACKOFF, DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_BACKOFF, DEFAULT_MAX_ELAPSED,
    DEFAULT_MAX_RETRY_AFTER, DEFAULT_RETRYABLE_STATUSES, RetryPolicy, parse_retry_after,
};

use std::time::Duration;

use crate::error::NetError;

/// User agent sent by default: `legalis-net/<crate version>`.
pub const USER_AGENT: &str = concat!("legalis-net/", env!("CARGO_PKG_VERSION"));

/// Default limit for establishing a TCP (and TLS) connection.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Default limit for a whole request, from connecting until the response
/// body has been read.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Default number of redirects followed before a request fails.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;

/// ALPN protocols offered by default: `h2` only when this crate's `http2`
/// feature (which enables reqwest's HTTP/2 support) is on, then `http/1.1`.
pub fn alpn_protocols() -> Vec<Vec<u8>> {
    let mut protocols = Vec::with_capacity(2);
    if cfg!(feature = "http2") {
        protocols.push(b"h2".to_vec());
    }
    protocols.push(b"http/1.1".to_vec());
    protocols
}

/// The default rustls client configuration for HTTP (Pure Rust provider,
/// Mozilla roots, HTTP ALPN from [`alpn_protocols`]). Equivalent to
/// `HttpClientOptions::new().rustls_config()`. Non-HTTP clients use
/// [`crate::TlsOptions::client_config`] instead, which does not advertise
/// HTTP protocol identifiers.
///
/// # Errors
///
/// [`NetError::Tls`] if the provider rejects the protocol versions.
pub fn rustls_client_config() -> Result<rustls::ClientConfig, NetError> {
    HttpClientOptions::new().rustls_config()
}

/// A [`reqwest::ClientBuilder`] with the default options (see
/// [`HttpClientOptions`]) already applied.
///
/// The TLS configuration is handed to reqwest preconfigured, so reqwest's
/// own TLS settings on the returned builder (`add_root_certificate`,
/// `tls_certs_*`, `tls_version_min/max`, ...) have **no effect**. Add
/// private roots through [`HttpClientOptions`] instead. Calling
/// `tls_backend_rustls()` or `tls_backend_native()` on the builder discards
/// the configuration and brings back reqwest's provider lookup.
///
/// # Errors
///
/// See [`HttpClientOptions::client_builder`].
pub fn client_builder() -> Result<reqwest::ClientBuilder, NetError> {
    HttpClientOptions::new().client_builder()
}

/// A [`reqwest::Client`] with the default options.
///
/// # Errors
///
/// See [`HttpClientOptions::build`].
pub fn client() -> Result<reqwest::Client, NetError> {
    HttpClientOptions::new().build()
}
