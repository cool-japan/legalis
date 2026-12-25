//! The gRPC interface of the registry.
//!
//! [`GrpcStatuteService`] answers in-process calls with the request and
//! response types of this module. With feature `grpc` it is also a tonic
//! service ([`GrpcStatuteService::into_server`], [`GrpcStatuteService::serve`])
//! for `proto/registry.proto` (package `legalis.registry.v1`), and
//! [`proto`] holds the generated messages and client. Over gRPC the server
//! is read-only unless a [`GrpcAuthenticator`] is configured
//! ([`GrpcStatuteService::with_write_authenticator`]): `RegisterStatute`
//! is refused with `PERMISSION_DENIED`, or `UNAUTHENTICATED` when the
//! authenticator rejects the request.
//!
//! [`GrpcStatuteService::serve_tls`] serves HTTP/2 over TLS with
//! legalis-net's server configuration (post-quantum key exchange offered
//! first, client certificates on demand). [`GrpcStatuteService::serve`]
//! speaks HTTP/2 without TLS; use it only on a loopback or otherwise
//! protected network, or behind a TLS-terminating proxy, because bearer
//! tokens cross it in clear text.

use super::*;
use std::sync::Arc;

use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;

#[cfg(feature = "grpc")]
mod server;
#[cfg(feature = "grpc")]
pub use server::{DEFAULT_GRPC_PAGE_SIZE, MAX_GRPC_MESSAGE_BYTES, MAX_GRPC_PAGE_SIZE, proto};

/// Decides whether a gRPC request may change the registry.
pub trait GrpcAuthenticator: Send + Sync + std::fmt::Debug {
    /// Accepts or rejects a request carrying `authorization` (the value of
    /// its `authorization` metadata, if any).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] (or any other error) to reject it.
    fn authorize(&self, authorization: Option<&str>) -> ServiceResult<()>;
}

/// Accepts `authorization: Bearer <token>` for a fixed set of tokens. Only
/// SHA-256 digests of the tokens are kept, and they are compared in
/// constant time.
#[derive(Clone)]
pub struct BearerTokenAuthenticator {
    digests: Vec<legalis_crypto::hash::Digest<32>>,
}

impl std::fmt::Debug for BearerTokenAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BearerTokenAuthenticator")
            .field("tokens", &self.digests.len())
            .finish()
    }
}

/// Shortest bearer token [`BearerTokenAuthenticator`] accepts.
pub const MIN_BEARER_TOKEN_LEN: usize = 32;

impl BearerTokenAuthenticator {
    /// Accepts any of `tokens`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for no tokens or a token shorter than
    /// [`MIN_BEARER_TOKEN_LEN`].
    pub fn new<I, S>(tokens: I) -> ServiceResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut digests = Vec::new();
        for token in tokens {
            let token = token.as_ref();
            if token.len() < MIN_BEARER_TOKEN_LEN {
                return Err(ServiceError::invalid(format!(
                    "bearer tokens need at least {MIN_BEARER_TOKEN_LEN} characters"
                )));
            }
            digests.push(legalis_crypto::hash::sha256(token.as_bytes()));
        }
        if digests.is_empty() {
            return Err(ServiceError::invalid("no bearer token"));
        }
        Ok(Self { digests })
    }
}

impl GrpcAuthenticator for BearerTokenAuthenticator {
    fn authorize(&self, authorization: Option<&str>) -> ServiceResult<()> {
        let token = authorization
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or_else(|| ServiceError::Refused("a bearer token is required".into()))?;
        let presented = legalis_crypto::hash::sha256(token.as_bytes());
        // Compare against every digest so that timing does not reveal which
        // token matched.
        let matched = self
            .digests
            .iter()
            .fold(false, |found, digest| (*digest == presented) | found);
        if matched {
            Ok(())
        } else {
            Err(ServiceError::Refused("unknown bearer token".into()))
        }
    }
}

/// gRPC request for getting a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetStatuteRequest {
    pub statute_id: String,
}

/// gRPC response for getting a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetStatuteResponse {
    pub statute: Option<StatuteEntry>,
    pub found: bool,
}

/// gRPC request for listing statutes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListStatutesRequest {
    pub page: u32,
    pub page_size: u32,
    pub jurisdiction: Option<String>,
    pub tags: Vec<String>,
}

/// gRPC response for listing statutes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListStatutesResponse {
    pub statutes: Vec<StatuteEntry>,
    pub total_count: usize,
    pub has_more: bool,
}

/// gRPC request for registering a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterStatuteRequest {
    pub statute: StatuteEntry,
}

/// gRPC response for registering a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterStatuteResponse {
    pub success: bool,
    pub statute_id: String,
    pub error: Option<String>,
}

/// gRPC service implementation.
#[derive(Clone)]
pub struct GrpcStatuteService {
    registry: Arc<Mutex<StatuteRegistry>>,
    writes: Arc<Mutex<Option<Arc<dyn GrpcAuthenticator>>>>,
}

impl std::fmt::Debug for GrpcStatuteService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrpcStatuteService")
            .field("writes", &lock(&self.writes).is_some())
            .finish_non_exhaustive()
    }
}

impl GrpcStatuteService {
    /// Creates a new gRPC service (read-only over gRPC).
    pub fn new(registry: Arc<Mutex<StatuteRegistry>>) -> Self {
        Self {
            registry,
            writes: Arc::new(Mutex::new(None)),
        }
    }

    /// Lets requests that `authenticator` accepts register statutes over
    /// gRPC.
    #[must_use]
    pub fn with_write_authenticator(self, authenticator: Arc<dyn GrpcAuthenticator>) -> Self {
        *lock(&self.writes) = Some(authenticator);
        self
    }

    /// Accepts a gRPC write carrying `authorization`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a write authenticator (the
    /// server is read-only); the authenticator's error otherwise.
    pub fn authorize_write(&self, authorization: Option<&str>) -> ServiceResult<()> {
        let authenticator = lock(&self.writes).clone().ok_or_else(|| {
            ServiceError::not_configured(
                "gRPC write authenticator (GrpcStatuteService::with_write_authenticator); the server is read-only",
            )
        })?;
        authenticator.authorize(authorization)
    }

    /// Gets a statute.
    pub fn get_statute(&self, request: GetStatuteRequest) -> GetStatuteResponse {
        let mut registry = lock(&self.registry);
        match registry.get(&request.statute_id) {
            Some(statute) => GetStatuteResponse {
                statute: Some(statute),
                found: true,
            },
            None => GetStatuteResponse {
                statute: None,
                found: false,
            },
        }
    }

    /// Lists statutes: page `page` (from 0) of `page_size` entries, in the
    /// registry's order.
    pub fn list_statutes(&self, request: ListStatutesRequest) -> ListStatutesResponse {
        let registry = lock(&self.registry);
        let mut statutes: Vec<_> = registry.list().into_iter().cloned().collect();
        drop(registry);

        // Apply jurisdiction filter
        if let Some(ref jurisdiction) = request.jurisdiction {
            statutes.retain(|s| &s.jurisdiction == jurisdiction);
        }

        // Apply tag filter
        if !request.tags.is_empty() {
            statutes.retain(|s| request.tags.iter().any(|tag| s.tags.contains(tag)));
        }

        let total_count = statutes.len();
        let page_size = request.page_size as usize;
        let start = (request.page as usize).saturating_mul(page_size);
        let end = start.saturating_add(page_size).min(total_count);

        let page_statutes = if start < total_count {
            statutes[start..end].to_vec()
        } else {
            Vec::new()
        };

        ListStatutesResponse {
            statutes: page_statutes,
            total_count,
            has_more: end < total_count,
        }
    }

    /// Registers a statute (an in-process call: no authorization).
    pub fn register_statute(&self, request: RegisterStatuteRequest) -> RegisterStatuteResponse {
        let mut registry = lock(&self.registry);
        match registry.register(request.statute) {
            Ok(statute_id) => RegisterStatuteResponse {
                success: true,
                statute_id: statute_id.to_string(),
                error: None,
            },
            Err(e) => RegisterStatuteResponse {
                success: false,
                statute_id: String::new(),
                error: Some(e.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests;
