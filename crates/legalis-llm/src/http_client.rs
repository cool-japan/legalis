//! HTTP client construction for every network-backed provider.
//!
//! The workspace builds reqwest without a built-in rustls crypto provider
//! (feature `rustls-no-provider`), so `reqwest::Client::new()` panics. All
//! clients in this crate are therefore built through `legalis-net`, which
//! hands reqwest a preconfigured Pure Rust TLS stack.
//!
//! Provider constructors such as `OpenAiClient::new` cannot return an error
//! without breaking their signature. They store a [`ClientSlot`] instead:
//! if the client could not be built, the request that needed it returns the
//! [`HttpClientError`].
//!
//! Only a successfully built client is cached (process-wide, and in each
//! slot). A construction failure is never cached: the next request tries
//! again. Building fails only when the TLS stack or the client cannot be
//! set up, which can be transient (for example a resource limit at start-up);
//! caching the error would turn such a hiccup into a permanent outage for
//! the rest of the process. While the failure persists every request pays
//! for one construction attempt and gets the typed error back.

use std::sync::{Arc, OnceLock};

use legalis_net::{HttpClientOptions, NetError};

/// `User-Agent` sent by the provider clients: `legalis-llm/<crate version>`.
pub(crate) const LLM_USER_AGENT: &str = concat!("legalis-llm/", env!("CARGO_PKG_VERSION"));

/// The HTTP client of a provider could not be built.
///
/// Returned by the `try_new` constructors and, for providers created with
/// the infallible `new` constructors, by each request while construction
/// keeps failing (the client is rebuilt on every attempt until it succeeds). Use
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

/// Return the client cached in `cell`, or build one with `build` and cache
/// it. A build error is returned and not cached, so the next call builds
/// again.
fn cached_or_build<F>(
    cell: &OnceLock<reqwest::Client>,
    build: F,
) -> Result<reqwest::Client, HttpClientError>
where
    F: FnOnce() -> Result<reqwest::Client, HttpClientError>,
{
    if let Some(client) = cell.get() {
        return Ok(client.clone());
    }
    let built = build()?;
    // If another thread won the race, its client is kept and ours dropped.
    Ok(cell.get_or_init(|| built).clone())
}

/// The default client, built on first success and shared (a
/// `reqwest::Client` is a reference-counted handle, so clones share one
/// connection pool).
fn shared_client() -> Result<reqwest::Client, HttpClientError> {
    static SHARED: OnceLock<reqwest::Client> = OnceLock::new();
    cached_or_build(&SHARED, build_llm_http_client)
}

type ClientBuilder = Arc<dyn Fn() -> Result<reqwest::Client, HttpClientError> + Send + Sync>;

/// A provider's HTTP client, built on first successful use.
///
/// A failed construction is retried by the next [`ClientSlot::get`].
#[derive(Clone)]
pub(crate) struct ClientSlot {
    client: OnceLock<reqwest::Client>,
    build: ClientBuilder,
}

impl std::fmt::Debug for ClientSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientSlot")
            .field("built", &self.client.get().is_some())
            .finish_non_exhaustive()
    }
}

impl ClientSlot {
    /// A slot that builds its client with `build` on first use.
    pub(crate) fn with_builder<F>(build: F) -> Self
    where
        F: Fn() -> Result<reqwest::Client, HttpClientError> + Send + Sync + 'static,
    {
        Self {
            client: OnceLock::new(),
            build: Arc::new(build),
        }
    }

    /// The shared default client. Never panics: a construction failure is
    /// logged here and retried by the next request.
    pub(crate) fn new() -> Self {
        let slot = Self::with_builder(shared_client);
        if let Err(err) = slot.get() {
            tracing::warn!(
                error = %err,
                "HTTP client unavailable; requests will retry building it"
            );
        }
        slot
    }

    /// The shared default client, or the construction error.
    pub(crate) fn try_new() -> Result<Self, HttpClientError> {
        let slot = Self::with_builder(shared_client);
        slot.get()?;
        Ok(slot)
    }

    /// Wrap an already built client, or a construction error that every
    /// later attempt reproduces.
    #[cfg(test)]
    pub(crate) fn from_result(inner: Result<reqwest::Client, HttpClientError>) -> Self {
        match inner {
            Ok(client) => {
                let slot = Self::with_builder(build_llm_http_client);
                let _ = slot.client.set(client);
                slot
            }
            Err(err) => Self::with_builder(move || Err(err.clone())),
        }
    }

    /// The client, building it first if no earlier attempt succeeded.
    pub(crate) fn get(&self) -> Result<&reqwest::Client, HttpClientError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let built = (self.build)()?;
        Ok(self.client.get_or_init(|| built))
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

    fn no_trust_anchor_error() -> HttpClientError {
        match llm_http_client_options().without_public_roots().build() {
            Ok(_) => panic!("a client without trust anchors must not build"),
            Err(err) => HttpClientError::from(err),
        }
    }

    #[test]
    fn shared_cell_caches_only_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cell = OnceLock::new();
        let calls = AtomicUsize::new(0);
        let failing = || {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(no_trust_anchor_error())
        };
        assert!(cached_or_build(&cell, failing).is_err());
        assert!(cell.get().is_none(), "a failure must not be cached");
        let succeeding = || {
            calls.fetch_add(1, Ordering::SeqCst);
            build_llm_http_client()
        };
        assert!(cached_or_build(&cell, succeeding).is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let unused = || {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(no_trust_anchor_error())
        };
        assert!(cached_or_build(&cell, unused).is_ok(), "success is cached");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "builder not called again");
    }

    #[test]
    fn slot_retries_a_failed_construction_on_the_next_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let slot = ClientSlot::with_builder(move || {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(no_trust_anchor_error())
            } else {
                build_llm_http_client()
            }
        });
        match slot.get() {
            Ok(_) => panic!("first build must fail"),
            Err(err) => assert!(matches!(err.net_error(), NetError::NoTrustAnchors)),
        }
        assert!(slot.get().is_ok(), "second request retries and succeeds");
        assert!(slot.get().is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2, "success is kept");
        // Clones share nothing mutable but keep the built client.
        let clone = slot.clone();
        assert!(clone.get().is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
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
