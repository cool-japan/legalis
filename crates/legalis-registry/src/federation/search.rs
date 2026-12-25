//! The federated search protocol between registries: a signed request and
//! a signed, ranked answer over HTTPS.
//!
//! The querying registry ([`super::FederatedQueryEngine`] with
//! [`super::FederatedQueryEngine::with_federation`]) posts to
//! `{endpoint}`[`FEDERATED_SEARCH_PATH`] of each peer registry a request
//! naming both registries, the query text, the jurisdictions, the largest
//! number of hits wanted, a fresh 32-byte nonce and its time. The peer
//! answers through [`FederatedSearchServer::handle`] (a function from
//! request bytes to response bytes that the operator mounts on an HTTPS
//! server; this crate has no HTTP server): it ranks its statutes with
//! Okapi BM25 (k1 = 1.2, b = 0.75; `legalis_core::text::ranking`) over the
//! title and text of each statute, keeps those of the requested
//! jurisdictions with a positive score, and returns for each the statute
//! id, title, jurisdiction, BM25 score and modification time.
//!
//! # Trust
//!
//! Both messages are signed with the sending registry's
//! [`legalis_crypto::sign::Signer`] (hybrid Ed25519 + ML-DSA by default)
//! under contexts of their own ([`crate::crypto_contexts::FEDERATION_REQUEST`],
//! [`crate::crypto_contexts::FEDERATION_RESPONSE`]) and verified against the
//! key configured for that registry ([`FederationConfig::with_peer`]); a
//! registry without a configured key is refused. The server refuses a
//! request outside the clock tolerance or with a nonce it has seen; the
//! answer repeats the nonce and the SHA-256 of the request, so it cannot be
//! replayed to another query. Endpoints must be `https://` (verified TLS
//! through legalis-net) unless the engine opted into plain HTTP. A peer
//! whose key is configured is trusted for the scores and dates it reports;
//! BM25 scores of different registries depend on each registry's corpus
//! and are compared only after normalisation (see
//! [`super::FederatedSearchAggregator::aggregate_response`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::text::ranking::Bm25Index;
use legalis_core::text::tokenize::WordTokenizer;
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use legalis_crypto::sign::{PublicKey, Signature, Signer};
use legalis_net::http::{HttpClient, HttpClientOptions, Request};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::StatuteRegistry;
use crate::crypto_contexts::{FEDERATION_REQUEST, FEDERATION_RESPONSE};
use crate::error::{ServiceError, ServiceResult};
use crate::nonce_cache::{NonceCache, within_skew};
use crate::sync_util::lock;

/// Path of the search exchange below a registry's endpoint.
pub const FEDERATED_SEARCH_PATH: &str = "/legalis/registry/federation/search/v1";
/// Version of the message format.
pub const FEDERATED_SEARCH_FORMAT_VERSION: u32 = 1;
/// Largest message, in bytes.
pub const MAX_FEDERATED_SEARCH_BYTES: usize = 8 * 1024 * 1024;
/// Most hits one answer may carry.
pub const MAX_FEDERATED_HITS: usize = 1000;
/// Longest query text, in bytes.
pub const MAX_FEDERATED_QUERY_BYTES: usize = 4096;
/// Default tolerance between the registries' clocks.
pub const DEFAULT_FEDERATION_CLOCK_SKEW: Duration = Duration::from_secs(300);
/// Nonces a server remembers. A nonce is remembered while its request is
/// within the clock tolerance; a server that holds this many refuses
/// further requests until the oldest expire.
pub const MAX_REMEMBERED_SEARCH_NONCES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Request,
    Response,
}

/// One statute a peer registry found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederatedHit {
    /// Statute id in the peer registry.
    pub statute_id: String,
    /// Title of the statute.
    pub title: String,
    /// Jurisdiction of the statute.
    pub jurisdiction: String,
    /// The peer's BM25 score of the statute for the query (positive).
    pub score: f64,
    /// When the peer last modified its entry.
    pub modified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Body {
    version: u32,
    kind: Kind,
    from: Uuid,
    to: Uuid,
    nonce: String,
    issued_at: i64,
    #[serde(default)]
    query: String,
    #[serde(default)]
    jurisdictions: Vec<String>,
    #[serde(default)]
    max_results: usize,
    #[serde(default)]
    hits: Vec<FederatedHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SignedMessage {
    body: String,
    signature: String,
}

/// The identity, keys and clock of one registry's side of federated
/// search.
#[derive(Clone)]
pub struct FederationConfig {
    local_registry: Uuid,
    signer: Arc<dyn Signer>,
    peers: HashMap<Uuid, PublicKey>,
    clock: Arc<dyn Clock>,
    max_clock_skew: Duration,
}

impl std::fmt::Debug for FederationConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut peers: Vec<&Uuid> = self.peers.keys().collect();
        peers.sort();
        f.debug_struct("FederationConfig")
            .field("local_registry", &self.local_registry)
            .field("signer_key", &self.signer.key_id())
            .field("peers", &peers)
            .field("max_clock_skew", &self.max_clock_skew)
            .finish_non_exhaustive()
    }
}

impl FederationConfig {
    /// The side of registry `local_registry`, signing with `signer`.
    pub fn new(local_registry: Uuid, signer: Arc<dyn Signer>) -> Self {
        Self {
            local_registry,
            signer,
            peers: HashMap::new(),
            clock: Arc::new(SystemClock),
            max_clock_skew: DEFAULT_FEDERATION_CLOCK_SKEW,
        }
    }

    /// Trusts `key` as the signing key of registry `registry`.
    #[must_use]
    pub fn with_peer(mut self, registry: Uuid, key: PublicKey) -> Self {
        self.peers.insert(registry, key);
        self
    }

    /// Takes time from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Accepts requests at most `skew` away from this side's time.
    #[must_use]
    pub fn with_max_clock_skew(mut self, skew: Duration) -> Self {
        self.max_clock_skew = skew;
        self
    }

    /// This registry's id.
    #[must_use]
    pub fn local_registry(&self) -> Uuid {
        self.local_registry
    }

    fn sign(&self, context: &str, body: &Body) -> ServiceResult<Vec<u8>> {
        let body = serde_json::to_string(body)
            .map_err(|e| ServiceError::Internal(format!("encoding a search message: {e}")))?;
        let signature = self.signer.sign(context, body.as_bytes())?;
        let bytes = serde_json::to_vec(&SignedMessage {
            body,
            signature: legalis_crypto::encoding::base64_encode(&signature.to_bytes()),
        })
        .map_err(|e| ServiceError::Internal(format!("encoding a search message: {e}")))?;
        if bytes.len() > MAX_FEDERATED_SEARCH_BYTES {
            return Err(ServiceError::invalid(format!(
                "search message of {} bytes exceeds {MAX_FEDERATED_SEARCH_BYTES}",
                bytes.len()
            )));
        }
        Ok(bytes)
    }

    /// Parses and verifies a message; returns the body and the SHA-256 of
    /// its signed text.
    fn open(&self, bytes: &[u8], context: &str, kind: Kind) -> ServiceResult<(Body, String)> {
        if bytes.len() > MAX_FEDERATED_SEARCH_BYTES {
            return Err(ServiceError::invalid(format!(
                "search message of {} bytes exceeds {MAX_FEDERATED_SEARCH_BYTES}",
                bytes.len()
            )));
        }
        let message: SignedMessage = serde_json::from_slice(bytes)
            .map_err(|e| ServiceError::invalid(format!("malformed search message: {e}")))?;
        let body: Body = serde_json::from_str(&message.body)
            .map_err(|e| ServiceError::invalid(format!("malformed search body: {e}")))?;
        if body.version != FEDERATED_SEARCH_FORMAT_VERSION {
            return Err(ServiceError::invalid(format!(
                "unsupported search format version {}",
                body.version
            )));
        }
        if body.kind != kind {
            return Err(ServiceError::invalid("unexpected search message kind"));
        }
        let key = self
            .peers
            .get(&body.from)
            .ok_or_else(|| ServiceError::Refused(format!("unknown registry {}", body.from)))?;
        let signature = legalis_crypto::encoding::base64_decode(&message.signature)
            .ok()
            .and_then(|raw| Signature::from_bytes(&raw).ok())
            .ok_or_else(|| ServiceError::Refused("malformed signature".into()))?;
        key.verify(context, message.body.as_bytes(), &signature)
            .map_err(|_| {
                ServiceError::Refused(format!(
                    "signature of registry {} does not verify",
                    body.from
                ))
            })?;
        if body.to != self.local_registry {
            return Err(ServiceError::Refused(format!(
                "message addressed to registry {}",
                body.to
            )));
        }
        if body.hits.len() > MAX_FEDERATED_HITS {
            return Err(ServiceError::invalid(format!(
                "{} hits exceed {MAX_FEDERATED_HITS}",
                body.hits.len()
            )));
        }
        if body
            .hits
            .iter()
            .any(|h| !(h.score.is_finite() && h.score > 0.0))
        {
            return Err(ServiceError::invalid(
                "a hit without a positive finite score",
            ));
        }
        let digest = legalis_crypto::hash::sha256(message.body.as_bytes()).to_hex();
        Ok((body, digest))
    }
}

/// The answering side of federated search (see the module documentation).
#[derive(Debug)]
pub struct FederatedSearchServer {
    config: FederationConfig,
    nonces: Mutex<NonceCache>,
}

impl FederatedSearchServer {
    /// A server with `config`.
    #[must_use]
    pub fn new(config: FederationConfig) -> Self {
        Self {
            config,
            nonces: Mutex::new(NonceCache::with_capacity(MAX_REMEMBERED_SEARCH_NONCES)),
        }
    }

    /// Answers one request from the statutes of `registry` (status 200,
    /// `application/json`).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a malformed or oversized request;
    /// [`ServiceError::Refused`] for an unknown registry, a bad signature,
    /// a request for another registry, outside the clock tolerance or
    /// replayed. Answer those with an error status.
    pub fn handle(&self, registry: &StatuteRegistry, request: &[u8]) -> ServiceResult<Vec<u8>> {
        let (body, digest) = self
            .config
            .open(request, FEDERATION_REQUEST, Kind::Request)?;
        let now = self.config.clock.now();
        let skew = self.config.max_clock_skew.as_secs();
        if !within_skew(now.timestamp(), body.issued_at, skew) {
            return Err(ServiceError::Refused(format!(
                "request time {} is outside the tolerance of {skew} s",
                body.issued_at
            )));
        }
        if body.query.len() > MAX_FEDERATED_QUERY_BYTES {
            return Err(ServiceError::invalid(format!(
                "query exceeds {MAX_FEDERATED_QUERY_BYTES} bytes"
            )));
        }
        lock(&self.nonces).accept(
            &body.from.to_string(),
            &body.nonce,
            body.issued_at,
            now.timestamp().saturating_sub_unsigned(skew),
        )?;
        let hits = rank(registry, &body.query, &body.jurisdictions, body.max_results);
        let answer = Body {
            version: FEDERATED_SEARCH_FORMAT_VERSION,
            kind: Kind::Response,
            from: self.config.local_registry,
            to: body.from,
            nonce: body.nonce,
            issued_at: now.timestamp(),
            query: String::new(),
            jurisdictions: Vec::new(),
            max_results: 0,
            hits,
            request_digest: Some(digest),
        };
        self.config.sign(FEDERATION_RESPONSE, &answer)
    }
}

/// BM25 ranking of the statutes of `registry` for `query`.
fn rank(
    registry: &StatuteRegistry,
    query: &str,
    jurisdictions: &[String],
    max_results: usize,
) -> Vec<FederatedHit> {
    let limit = max_results.clamp(1, MAX_FEDERATED_HITS);
    let entries: Vec<&crate::StatuteEntry> = registry
        .list()
        .into_iter()
        .filter(|e| jurisdictions.is_empty() || jurisdictions.contains(&e.jurisdiction))
        .collect();
    let mut index = Bm25Index::new(WordTokenizer::default());
    let by_id: HashMap<&str, &crate::StatuteEntry> = entries
        .iter()
        .map(|e| (e.statute.id.as_str(), *e))
        .collect();
    for entry in &entries {
        let text = format!(
            "{}\n{}",
            entry.statute.title,
            crate::ai_features::statute_text::full_text(entry)
        );
        index.add_document(entry.statute.id.clone(), &text);
    }
    index
        .search(query, limit)
        .into_iter()
        .filter(|ranked| ranked.score.is_finite() && ranked.score > 0.0)
        .filter_map(|ranked| {
            by_id.get(ranked.id.as_str()).map(|entry| FederatedHit {
                statute_id: entry.statute.id.clone(),
                title: entry.statute.title.clone(),
                jurisdiction: entry.jurisdiction.clone(),
                score: ranked.score,
                modified_at: entry.modified_at,
            })
        })
        .collect()
}

/// The querying side: one HTTP client and the signing configuration.
pub(super) struct FederationClient {
    config: FederationConfig,
    http: HttpClient,
    rng: Mutex<Box<dyn SecureRandom>>,
    allow_plain_http: AtomicBool,
}

impl std::fmt::Debug for FederationClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FederationClient")
            .field("config", &self.config)
            .field("allow_plain_http", &self.allow_plain_http)
            .finish_non_exhaustive()
    }
}

/// One request to send.
pub(super) struct Outgoing {
    pub(super) registry: Uuid,
    pub(super) endpoint: String,
    pub(super) query: String,
    pub(super) jurisdictions: Vec<String>,
    pub(super) max_results: usize,
    pub(super) timeout: Duration,
}

impl FederationClient {
    pub(super) fn new(
        config: FederationConfig,
        options: &HttpClientOptions,
    ) -> ServiceResult<Self> {
        Ok(Self {
            config,
            http: HttpClient::new(options)?,
            rng: Mutex::new(Box::new(SystemRandom)),
            allow_plain_http: AtomicBool::new(false),
        })
    }

    pub(super) fn set_rng(&self, rng: Box<dyn SecureRandom>) {
        *lock(&self.rng) = rng;
    }

    pub(super) fn set_allow_plain_http(&self, allow: bool) {
        self.allow_plain_http.store(allow, Ordering::SeqCst);
    }

    /// The URL of the search exchange of `endpoint`, after checking that
    /// the endpoint is a plain base URL of an allowed scheme.
    fn url(&self, endpoint: &str) -> ServiceResult<String> {
        let endpoint = endpoint.trim().trim_end_matches('/');
        if endpoint.is_empty() {
            return Err(ServiceError::not_configured("endpoint of the registry"));
        }
        if !(endpoint.starts_with("https://")
            || (self.allow_plain_http.load(Ordering::SeqCst) && endpoint.starts_with("http://")))
        {
            return Err(ServiceError::invalid(format!(
                "registry endpoint must be https:// (got {})",
                legalis_net::redact::redact_url(endpoint)
            )));
        }
        if endpoint.contains(['?', '#']) {
            return Err(ServiceError::invalid(
                "registry endpoint must not carry a query or fragment",
            ));
        }
        Ok(format!("{endpoint}{FEDERATED_SEARCH_PATH}"))
    }

    /// Sends one search request and verifies the answer.
    pub(super) async fn search(&self, outgoing: Outgoing) -> ServiceResult<Vec<FederatedHit>> {
        if outgoing.query.len() > MAX_FEDERATED_QUERY_BYTES {
            return Err(ServiceError::invalid(format!(
                "query exceeds {MAX_FEDERATED_QUERY_BYTES} bytes"
            )));
        }
        if !self.config.peers.contains_key(&outgoing.registry) {
            return Err(ServiceError::not_configured(format!(
                "signing key of registry {}",
                outgoing.registry
            )));
        }
        let url = self.url(&outgoing.endpoint)?;
        let mut nonce = [0u8; 32];
        lock(&self.rng).fill_bytes(&mut nonce)?;
        let nonce = legalis_crypto::encoding::hex_encode(&nonce);
        let body = Body {
            version: FEDERATED_SEARCH_FORMAT_VERSION,
            kind: Kind::Request,
            from: self.config.local_registry,
            to: outgoing.registry,
            nonce: nonce.clone(),
            issued_at: self.config.clock.now().timestamp(),
            query: outgoing.query.clone(),
            jurisdictions: outgoing.jurisdictions.clone(),
            max_results: outgoing.max_results.clamp(1, MAX_FEDERATED_HITS),
            hits: Vec::new(),
            request_digest: None,
        };
        let bytes = self.config.sign(FEDERATION_REQUEST, &body)?;
        let sent: SignedMessage =
            serde_json::from_slice(&bytes).map_err(|e| ServiceError::Internal(e.to_string()))?;
        let request_digest = legalis_crypto::hash::sha256(sent.body.as_bytes()).to_hex();
        let mut request = Request::post(&url)?
            .body(bytes, "application/json")?
            .max_response_bytes(MAX_FEDERATED_SEARCH_BYTES as u64)
            // The server refuses a repeated nonce, so a retry could only
            // be refused: send once.
            .idempotent(false);
        if !outgoing.timeout.is_zero() {
            request = request.total_timeout(outgoing.timeout);
        }
        let response = self.http.send(request).await?;
        let (answer, _) = self
            .config
            .open(response.body(), FEDERATION_RESPONSE, Kind::Response)?;
        if answer.from != outgoing.registry {
            return Err(ServiceError::Refused(format!(
                "answer from registry {} instead of {}",
                answer.from, outgoing.registry
            )));
        }
        if answer.nonce != nonce || answer.request_digest.as_deref() != Some(&request_digest) {
            return Err(ServiceError::Integrity(
                "answer does not belong to this request".into(),
            ));
        }
        let mut hits = answer.hits;
        hits.truncate(body.max_results);
        Ok(hits)
    }
}

/// A federated search with the hits behind it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FederatedSearchResponse {
    /// The per-registry outcome in the 0.1.6 shape; `statute_ids` are in
    /// the order of the peer's scores.
    pub result: super::FederatedQueryResult,
    /// The verified hits of each registry that answered.
    pub hits: HashMap<Uuid, Vec<FederatedHit>>,
    /// The configured trust level of each registry queried
    /// ([`super::RegistryMetadata::trust_level`]).
    pub trust_levels: HashMap<Uuid, u8>,
}

#[cfg(test)]
mod tests_wire;
