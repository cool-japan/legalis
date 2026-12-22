//! State the service provider keeps between redirecting the user and
//! receiving the response: pending requests (for `InResponseTo` and
//! `RelayState`) and consumed assertion identifiers (replay refusal).

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::SystemTime;

use crate::NetError;
use crate::saml::error::SamlError;

/// A request sent to an identity provider and not yet answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRequest {
    id: String,
    identity_provider: String,
    relay_state: Option<String>,
    issued_at: SystemTime,
    expires_at: SystemTime,
}

impl PendingRequest {
    /// A pending request. Stores reconstruct requests with this.
    pub fn new(
        id: impl Into<String>,
        identity_provider: impl Into<String>,
        relay_state: Option<String>,
        issued_at: SystemTime,
        expires_at: SystemTime,
    ) -> Self {
        Self {
            id: id.into(),
            identity_provider: identity_provider.into(),
            relay_state,
            issued_at,
            expires_at,
        }
    }

    /// The request's `ID`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The entity id of the identity provider it was sent to.
    pub fn identity_provider(&self) -> &str {
        &self.identity_provider
    }

    /// The `RelayState` sent with it.
    pub fn relay_state(&self) -> Option<&str> {
        self.relay_state.as_deref()
    }

    /// When it was issued.
    pub fn issued_at(&self) -> SystemTime {
        self.issued_at
    }

    /// After this time a response to it is refused.
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }
}

/// Storage for pending requests and consumed assertions.
///
/// Implementations must make [`SamlStateStore::take_request`] and
/// [`SamlStateStore::record_assertion`] atomic: a request is handed out
/// once, and an assertion identifier is recorded once. A store shared by
/// several service-provider instances (a database, a cache cluster) gives
/// replay protection across them; [`InMemorySamlStore`] protects one
/// process only. The methods are synchronous; a store backed by a remote
/// service blocks for the duration of the call.
pub trait SamlStateStore: Send + Sync + fmt::Debug {
    /// Remember a request until it expires.
    ///
    /// # Errors
    ///
    /// [`SamlError::StoreFull`] (or a backend error) when it cannot be
    /// remembered; the request must then not be sent.
    fn save_request(&self, request: PendingRequest, now: SystemTime) -> Result<(), NetError>;

    /// Remove and return the pending request `id`, if it is known and has
    /// not expired at `now`.
    ///
    /// # Errors
    ///
    /// Backend failures.
    fn take_request(&self, id: &str, now: SystemTime) -> Result<Option<PendingRequest>, NetError>;

    /// Record that the assertion `assertion_id` issued by `issuer` was
    /// consumed, keeping the record until `keep_until`. Returns `false` if
    /// it was already recorded (a replay).
    ///
    /// # Errors
    ///
    /// [`SamlError::StoreFull`] when the record cannot be kept; the
    /// assertion must then be refused.
    fn record_assertion(
        &self,
        issuer: &str,
        assertion_id: &str,
        keep_until: SystemTime,
        now: SystemTime,
    ) -> Result<bool, NetError>;
}

/// Default capacity of [`InMemorySamlStore`].
pub const DEFAULT_STORE_CAPACITY: usize = 100_000;

#[derive(Debug, Default)]
struct Inner {
    requests: HashMap<String, PendingRequest>,
    assertions: HashMap<(String, String), SystemTime>,
}

/// An in-process [`SamlStateStore`] with a fixed capacity per kind of
/// entry. Expired entries are dropped when space is needed; an unexpired
/// entry is never evicted (that would reopen replay), so a full store
/// refuses with [`SamlError::StoreFull`].
///
/// ```
/// use std::time::{Duration, SystemTime};
/// use legalis_net::saml::{InMemorySamlStore, SamlStateStore};
///
/// let store = InMemorySamlStore::new(10);
/// let now = SystemTime::now();
/// let until = now + Duration::from_secs(300);
/// assert!(store.record_assertion("https://idp.example/", "_a1", until, now)?);
/// assert!(!store.record_assertion("https://idp.example/", "_a1", until, now)?);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug)]
pub struct InMemorySamlStore {
    capacity: usize,
    inner: Mutex<Inner>,
}

impl Default for InMemorySamlStore {
    fn default() -> Self {
        Self::new(DEFAULT_STORE_CAPACITY)
    }
}

impl InMemorySamlStore {
    /// A store holding at most `capacity` pending requests and `capacity`
    /// assertion records.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, NetError> {
        self.inner
            .lock()
            .map_err(|_| NetError::not_configured("SAML state store (lock poisoned)"))
    }

    /// Pending requests currently held (expired ones included until
    /// purged).
    pub fn pending_requests(&self) -> usize {
        self.lock().map(|inner| inner.requests.len()).unwrap_or(0)
    }

    /// Assertion records currently held.
    pub fn recorded_assertions(&self) -> usize {
        self.lock().map(|inner| inner.assertions.len()).unwrap_or(0)
    }
}

impl SamlStateStore for InMemorySamlStore {
    fn save_request(&self, request: PendingRequest, now: SystemTime) -> Result<(), NetError> {
        let mut inner = self.lock()?;
        if inner.requests.len() >= self.capacity {
            inner.requests.retain(|_, pending| pending.expires_at > now);
        }
        if inner.requests.len() >= self.capacity {
            return Err(SamlError::StoreFull {
                capacity: self.capacity,
            }
            .into());
        }
        if inner.requests.contains_key(&request.id) {
            return Err(SamlError::structure("a request ID was generated twice").into());
        }
        inner.requests.insert(request.id.clone(), request);
        Ok(())
    }

    fn take_request(&self, id: &str, now: SystemTime) -> Result<Option<PendingRequest>, NetError> {
        let mut inner = self.lock()?;
        Ok(inner
            .requests
            .remove(id)
            .filter(|pending| pending.expires_at > now))
    }

    fn record_assertion(
        &self,
        issuer: &str,
        assertion_id: &str,
        keep_until: SystemTime,
        now: SystemTime,
    ) -> Result<bool, NetError> {
        let mut inner = self.lock()?;
        let key = (issuer.to_string(), assertion_id.to_string());
        if inner.assertions.contains_key(&key) {
            return Ok(false);
        }
        if inner.assertions.len() >= self.capacity {
            inner.assertions.retain(|_, until| *until > now);
        }
        if inner.assertions.len() >= self.capacity {
            return Err(SamlError::StoreFull {
                capacity: self.capacity,
            }
            .into());
        }
        inner.assertions.insert(key, keep_until);
        Ok(true)
    }
}
