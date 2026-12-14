//! HTTP client construction for every network-backed provider.
//!
//! The workspace builds reqwest without a built-in rustls crypto provider
//! (feature `rustls-no-provider`), so `reqwest::Client::new()` panics. All
//! clients in this crate are therefore built through `legalis-net`, which
//! hands reqwest a preconfigured Pure Rust TLS stack.
//!
//! Provider constructors such as `OpenAiClient::new` cannot return an error
//! without breaking their signature. They store a [`ClientSlot`] instead:
//! if the client could not be built, the slot keeps the
//! [`HttpClientError`] and every request returns it.

use std::sync::{Arc, OnceLock};

use legalis_net::{HttpClientOptions, NetError};

/// `User-Agent` sent by the provider clients: `legalis-llm/<crate version>`.
pub(crate) const LLM_USER_AGENT: &str = concat!("legalis-llm/", env!("CARGO_PKG_VERSION"));

/// The HTTP client of a provider could not be built.
///
/// Returned by the `try_new` constructors and, for providers created with
/// the infallible `new` constructors, by every request. Use
/// `anyhow::Error::downcast_ref::<HttpClientError>()` to detect it.
#[derive(Debug, Clone, thiserror::Error)]
#[error("HTTP client could not be built: {source}")]
pub struct HttpClientError {
    #[source]
    source: Arc<NetError>,
}

impl HttpClientError {
    /// The underlying `legalis-net` error.
    pub fn net_error(&self) -> &NetError {
        &self.source
    }
}

impl From<NetError> for HttpClientError {
    fn from(source: NetError) -> Self {
        Self {
            source: Arc::new(source),
        }
    }
}

/// The client options used by every provider.
///
/// Like the `reqwest::Client::new()` the providers used before, there is no
/// limit on the total request time, so long generations and streaming
/// responses are not cut off. Connecting (TCP and TLS handshake) is limited
/// to [`legalis_net::DEFAULT_CONNECT_TIMEOUT`].
pub(crate) fn llm_http_client_options() -> HttpClientOptions {
    HttpClientOptions::new()
        .user_agent(LLM_USER_AGENT)
        .no_timeout()
}

/// Build a new HTTP client with [`llm_http_client_options`].
///
/// # Errors
///
/// [`HttpClientError`] if the TLS configuration or the client cannot be
/// built.
pub(crate) fn build_llm_http_client() -> Result<reqwest::Client, HttpClientError> {
    Ok(llm_http_client_options().build()?)
}

/// The default client, built once and shared (a `reqwest::Client` is a
/// reference-counted handle, so clones share one connection pool).
fn shared_client() -> Result<reqwest::Client, HttpClientError> {
    static SHARED: OnceLock<Result<reqwest::Client, HttpClientError>> = OnceLock::new();
    SHARED.get_or_init(build_llm_http_client).clone()
}

/// A provider's HTTP client, or the error that prevented building it.
#[derive(Debug, Clone)]
pub(crate) struct ClientSlot {
    inner: Result<reqwest::Client, HttpClientError>,
}

impl ClientSlot {
    /// The shared default client. Never panics: a construction failure is
    /// logged and stored.
    pub(crate) fn new() -> Self {
        let inner = shared_client();
        if let Err(err) = &inner {
            tracing::warn!(error = %err, "HTTP client unavailable; requests will fail");
        }
        Self { inner }
    }

    /// The shared default client, or the construction error.
    pub(crate) fn try_new() -> Result<Self, HttpClientError> {
        shared_client().map(|client| Self { inner: Ok(client) })
    }

    /// Wrap an already built client, or a construction error.
    #[cfg(test)]
    pub(crate) fn from_result(inner: Result<reqwest::Client, HttpClientError>) -> Self {
        Self { inner }
    }

    /// The client, or the stored construction error.
    pub(crate) fn get(&self) -> Result<&reqwest::Client, HttpClientError> {
        self.inner.as_ref().map_err(Clone::clone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_have_no_total_timeout() {
        let options = llm_http_client_options();
        assert_eq!(options.timeout_value(), None);
        assert_eq!(
            options.connect_timeout_value(),
            legalis_net::DEFAULT_CONNECT_TIMEOUT
        );
        assert_eq!(options.user_agent_value(), LLM_USER_AGENT);
    }

    #[test]
    fn slot_builds_a_client() {
        let slot = ClientSlot::new();
        assert!(slot.get().is_ok());
        assert!(ClientSlot::try_new().is_ok());
        assert!(build_llm_http_client().is_ok());
    }

    #[test]
    fn failed_slot_returns_typed_error_on_every_access() {
        let failure = llm_http_client_options().without_public_roots().build();
        let err = match failure {
            Ok(_) => panic!("a client without trust anchors must not build"),
            Err(err) => HttpClientError::from(err),
        };
        let slot = ClientSlot::from_result(Err(err));
        for _ in 0..2 {
            match slot.get() {
                Ok(_) => panic!("expected the stored error"),
                Err(err) => assert!(matches!(err.net_error(), NetError::NoTrustAnchors)),
            }
        }
        let as_anyhow: anyhow::Error = match slot.get() {
            Ok(_) => panic!("expected the stored error"),
            Err(err) => err.into(),
        };
        assert!(as_anyhow.downcast_ref::<HttpClientError>().is_some());
    }
}
