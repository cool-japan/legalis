//! Cross-datacenter anti-entropy of the CRDT entries of a
//! [`DistributedRegistry`].
//!
//! One exchange is one HTTPS request: datacenter A posts to
//! `{endpoint}`[`DC_SYNC_PATH`] its vector clock and the CRDT entries B may
//! lack (those whose clock is not dominated by the clock B reported at the
//! last exchange, and any entry without a clock; all of them with
//! [`DcSyncClient::sync_full_with`]); B
//! merges them ([`DistributedRegistry::merge_crdt_entry`]) and answers with
//! its own clock and the entries whose clock is not dominated by A's; A
//! merges those. Because [`super::CrdtStatuteEntry::merge`] is a join,
//! both sides then hold the same entries, whatever happened concurrently,
//! and repeating an exchange changes nothing.
//!
//! [`DcSyncClient`] runs A's side; B's side is [`DcSyncServer::handle`], a
//! function from request bytes to response bytes that the operator mounts
//! on an HTTPS server at [`DC_SYNC_PATH`] (this crate has no HTTP server).
//!
//! # Trust
//!
//! Every message is signed with the sending datacenter's
//! [`legalis_crypto::sign::Signer`] (hybrid Ed25519 + ML-DSA by default)
//! under a context of its own ([`crate::crypto_contexts::DC_SYNC_REQUEST`],
//! [`crate::crypto_contexts::DC_SYNC_RESPONSE`]) and verified against the
//! public key configured for that datacenter ([`DcSyncConfig::with_peer`]);
//! a datacenter without a configured key is refused. A request names both
//! datacenters, a fresh 32-byte nonce and its time; the server refuses it
//! outside [`DcSyncConfig::with_max_clock_skew`] or when the nonce was seen
//! before, and when it already remembers [`MAX_REMEMBERED_NONCES`] nonces
//! that are still valid (none of them is forgotten early). A response repeats the nonce and the SHA-256 of the request it
//! answers, so it cannot be replayed to another request. The endpoint must
//! be `https://` (verified TLS through legalis-net) unless the client was
//! built with [`DcSyncClient::allow_plain_http`]. The signed content is
//! what the peer datacenter states: a peer whose key is configured is
//! trusted to send faithful CRDT entries.
//!
//! # Limits
//!
//! At most [`MAX_SYNC_ENTRIES`] entries and [`MAX_SYNC_BYTES`] per message;
//! an exchange that would need more is refused as a whole, never sent in
//! part (a partial delta would advance the recorded clock past entries not
//! yet sent).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use legalis_crypto::sign::{PublicKey, Signature, Signer};
use legalis_net::http::{HttpClient, HttpClientOptions, Request};
use serde::{Deserialize, Serialize};

use super::{CrdtStatuteEntry, DatacenterId, DcConnectionStatus, DistributedRegistry, VectorClock};
use crate::crypto_contexts::{DC_SYNC_REQUEST, DC_SYNC_RESPONSE};
use crate::error::{ServiceError, ServiceResult};
use crate::nonce_cache::{NonceCache, within_skew};
use crate::sync_util::lock;

/// Path of the exchange below a datacenter's endpoint.
pub const DC_SYNC_PATH: &str = "/legalis/registry/dc-sync/v1";
/// Version of the message format.
pub const DC_SYNC_FORMAT_VERSION: u32 = 1;
/// Largest number of entries in one message.
pub const MAX_SYNC_ENTRIES: usize = 100_000;
/// Largest message, in bytes.
pub const MAX_SYNC_BYTES: usize = 64 * 1024 * 1024;
/// Default tolerance between the datacenters' clocks.
pub const DEFAULT_MAX_CLOCK_SKEW: Duration = Duration::from_secs(300);
/// Nonces a server remembers. A nonce is remembered while its request is
/// within the clock tolerance; a server that holds this many refuses
/// further requests until the oldest expire.
pub const MAX_REMEMBERED_NONCES: usize = 100_000;
/// Largest component accepted in a peer's vector clocks. No counter gets
/// near it by counting; one at its end could no longer say that something
/// changed, so a message carrying more is refused.
pub const MAX_CLOCK_COMPONENT: u64 = u64::MAX / 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MessageKind {
    Request,
    Response,
}

/// The signed content of a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncBody {
    version: u32,
    kind: MessageKind,
    from_dc: String,
    to_dc: String,
    nonce: String,
    issued_at: i64,
    clock: VectorClock,
    entries: Vec<CrdtStatuteEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_digest: Option<String>,
}

/// A message on the wire: the body as a JSON string and its signature.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SignedMessage {
    body: String,
    signature: String,
}

/// The keys and clock of one datacenter's side of the exchange.
#[derive(Clone)]
pub struct DcSyncConfig {
    local_dc: DatacenterId,
    signer: Arc<dyn Signer>,
    peers: HashMap<DatacenterId, PublicKey>,
    clock: Arc<dyn Clock>,
    max_clock_skew: Duration,
}

impl std::fmt::Debug for DcSyncConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut peers: Vec<&String> = self.peers.keys().collect();
        peers.sort();
        f.debug_struct("DcSyncConfig")
            .field("local_dc", &self.local_dc)
            .field("signer_key", &self.signer.key_id())
            .field("peers", &peers)
            .field("max_clock_skew", &self.max_clock_skew)
            .finish_non_exhaustive()
    }
}

impl DcSyncConfig {
    /// The side of `local_dc`, signing with `signer`.
    pub fn new(local_dc: impl Into<DatacenterId>, signer: Arc<dyn Signer>) -> Self {
        Self {
            local_dc: local_dc.into(),
            signer,
            peers: HashMap::new(),
            clock: Arc::new(SystemClock),
            max_clock_skew: DEFAULT_MAX_CLOCK_SKEW,
        }
    }

    /// Trusts `key` as the signing key of datacenter `dc`.
    #[must_use]
    pub fn with_peer(mut self, dc: impl Into<DatacenterId>, key: PublicKey) -> Self {
        self.peers.insert(dc.into(), key);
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

    /// The local datacenter.
    #[must_use]
    pub fn local_dc(&self) -> &str {
        &self.local_dc
    }

    fn peer_key(&self, dc: &str) -> ServiceResult<&PublicKey> {
        self.peers
            .get(dc)
            .ok_or_else(|| ServiceError::not_configured(format!("signing key of datacenter {dc}")))
    }

    fn sign(&self, context: &str, body: &SyncBody) -> ServiceResult<Vec<u8>> {
        let body = serde_json::to_string(body)
            .map_err(|e| ServiceError::Internal(format!("encoding a sync message: {e}")))?;
        let signature = self.signer.sign(context, body.as_bytes())?;
        let message = SignedMessage {
            body,
            signature: legalis_crypto::encoding::base64_encode(&signature.to_bytes()),
        };
        let bytes = serde_json::to_vec(&message)
            .map_err(|e| ServiceError::Internal(format!("encoding a sync message: {e}")))?;
        if bytes.len() > MAX_SYNC_BYTES {
            return Err(ServiceError::invalid(format!(
                "sync message of {} bytes exceeds {MAX_SYNC_BYTES}",
                bytes.len()
            )));
        }
        Ok(bytes)
    }
}

/// Parses a signed message and verifies it against the key of the
/// datacenter its body names; returns the body and its digest.
fn open(
    config: &DcSyncConfig,
    bytes: &[u8],
    context: &str,
    kind: MessageKind,
) -> ServiceResult<(SyncBody, String)> {
    if bytes.len() > MAX_SYNC_BYTES {
        return Err(ServiceError::invalid(format!(
            "sync message of {} bytes exceeds {MAX_SYNC_BYTES}",
            bytes.len()
        )));
    }
    let message: SignedMessage = serde_json::from_slice(bytes)
        .map_err(|e| ServiceError::invalid(format!("malformed sync message: {e}")))?;
    let body: SyncBody = serde_json::from_str(&message.body)
        .map_err(|e| ServiceError::invalid(format!("malformed sync body: {e}")))?;
    if body.version != DC_SYNC_FORMAT_VERSION {
        return Err(ServiceError::invalid(format!(
            "unsupported sync format version {}",
            body.version
        )));
    }
    if body.kind != kind {
        return Err(ServiceError::invalid("unexpected sync message kind"));
    }
    let key = config
        .peers
        .get(&body.from_dc)
        .ok_or_else(|| ServiceError::Refused(format!("unknown datacenter {}", body.from_dc)))?;
    let signature_bytes = legalis_crypto::encoding::base64_decode(&message.signature)
        .map_err(|_| ServiceError::Refused("malformed signature".into()))?;
    let signature = Signature::from_bytes(&signature_bytes)
        .map_err(|_| ServiceError::Refused("malformed signature".into()))?;
    key.verify(context, message.body.as_bytes(), &signature)
        .map_err(|_| {
            ServiceError::Refused(format!(
                "signature of datacenter {} does not verify",
                body.from_dc
            ))
        })?;
    if body.to_dc != config.local_dc {
        return Err(ServiceError::Refused(format!(
            "message addressed to datacenter {}",
            body.to_dc
        )));
    }
    if body.entries.len() > MAX_SYNC_ENTRIES {
        return Err(ServiceError::invalid(format!(
            "{} entries exceed {MAX_SYNC_ENTRIES}",
            body.entries.len()
        )));
    }
    if body.entries.iter().any(|e| e.statute_id.is_empty()) {
        return Err(ServiceError::invalid("entry without statute id"));
    }
    if std::iter::once(&body.clock)
        .chain(body.entries.iter().map(|e| &e.vector_clock))
        .flat_map(|clock| clock.clocks.values())
        .any(|component| *component > MAX_CLOCK_COMPONENT)
    {
        return Err(ServiceError::invalid(format!(
            "a vector clock component exceeds {MAX_CLOCK_COMPONENT}"
        )));
    }
    let digest = legalis_crypto::hash::sha256(message.body.as_bytes()).to_hex();
    Ok((body, digest))
}

/// Whether `clock` dominates (happened after or equals) `entry_clock`.
fn dominated(entry_clock: &VectorClock, clock: &VectorClock) -> bool {
    entry_clock
        .clocks
        .iter()
        .all(|(node, &time)| clock.get(node) >= time)
}

/// The entries of `registry` that a datacenter at `known` may lack, sorted
/// by statute id: all of them for an empty `known` (nothing was exchanged
/// yet, or a full exchange); otherwise those whose clock `known` does not
/// dominate, and those without a clock (nothing says the datacenter has
/// them).
fn delta(
    registry: &DistributedRegistry,
    known: &VectorClock,
) -> ServiceResult<Vec<CrdtStatuteEntry>> {
    let mut entries: Vec<CrdtStatuteEntry> = registry
        .crdt_entries
        .values()
        .filter(|entry| {
            known.clocks.is_empty()
                || entry.vector_clock.clocks.is_empty()
                || !dominated(&entry.vector_clock, known)
        })
        .cloned()
        .collect();
    if entries.len() > MAX_SYNC_ENTRIES {
        return Err(ServiceError::invalid(format!(
            "{} entries to send exceed {MAX_SYNC_ENTRIES}",
            entries.len()
        )));
    }
    entries.sort_by(|a, b| a.statute_id.cmp(&b.statute_id));
    Ok(entries)
}

/// What one exchange did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// The remote datacenter.
    pub remote_dc: DatacenterId,
    /// Entries sent.
    pub sent: usize,
    /// Entries received and merged.
    pub received: usize,
    /// The remote clock after the exchange.
    pub remote_clock: VectorClock,
}

/// The serving side of the exchange (see the module documentation).
#[derive(Debug)]
pub struct DcSyncServer {
    config: DcSyncConfig,
    nonces: Mutex<NonceCache>,
}

impl DcSyncServer {
    /// A server with `config`.
    #[must_use]
    pub fn new(config: DcSyncConfig) -> Self {
        Self {
            config,
            nonces: Mutex::new(NonceCache::with_capacity(MAX_REMEMBERED_NONCES)),
        }
    }

    /// Answers one request: verifies it, merges its entries into
    /// `registry`, records the requester's clock, and returns the signed
    /// response (status 200, `application/json`).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a malformed or oversized request;
    /// [`ServiceError::Refused`] for an unknown datacenter, a bad signature,
    /// a request for another datacenter, outside the clock tolerance or
    /// replayed. Nothing is merged then. Answer such requests with an error
    /// status.
    pub fn handle(
        &self,
        registry: &mut DistributedRegistry,
        request: &[u8],
    ) -> ServiceResult<Vec<u8>> {
        let (body, digest) = open(&self.config, request, DC_SYNC_REQUEST, MessageKind::Request)?;
        let now = self.config.clock.now();
        let skew = self.config.max_clock_skew.as_secs();
        if !within_skew(now.timestamp(), body.issued_at, skew) {
            return Err(ServiceError::Refused(format!(
                "request time {} is outside the tolerance of {skew} s",
                body.issued_at
            )));
        }
        lock(&self.nonces).accept(
            &body.from_dc,
            &body.nonce,
            body.issued_at,
            now.timestamp().saturating_sub_unsigned(skew),
        )?;
        for entry in body.entries {
            registry.merge_crdt_entry(entry);
        }
        let entries = delta(registry, &body.clock)?;
        let response = SyncBody {
            version: DC_SYNC_FORMAT_VERSION,
            kind: MessageKind::Response,
            from_dc: self.config.local_dc.clone(),
            to_dc: body.from_dc.clone(),
            nonce: body.nonce,
            issued_at: now.timestamp(),
            clock: registry.local_clock.clone(),
            entries,
            request_digest: Some(digest),
        };
        let bytes = self.config.sign(DC_SYNC_RESPONSE, &response)?;
        if registry
            .cross_dc_sync
            .remote_dcs
            .contains_key(&body.from_dc)
        {
            registry
                .cross_dc_sync
                .record_sync_at(&body.from_dc, body.clock, now);
        }
        Ok(bytes)
    }
}

/// The requesting side of the exchange (see the module documentation).
pub struct DcSyncClient {
    config: DcSyncConfig,
    http: HttpClient,
    rng: Mutex<Box<dyn SecureRandom>>,
    allow_plain_http: bool,
}

impl std::fmt::Debug for DcSyncClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DcSyncClient")
            .field("config", &self.config)
            .field("allow_plain_http", &self.allow_plain_http)
            .finish_non_exhaustive()
    }
}

impl DcSyncClient {
    /// A client with `config`, sending through an HTTP client built from
    /// `options`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the HTTP client cannot be built.
    pub fn new(config: DcSyncConfig, options: &HttpClientOptions) -> ServiceResult<Self> {
        Ok(Self {
            config,
            http: HttpClient::new(options)?,
            rng: Mutex::new(Box::new(SystemRandom)),
            allow_plain_http: false,
        })
    }

    /// Draws nonces from `rng`.
    #[must_use]
    pub fn with_rng(self, rng: Box<dyn SecureRandom>) -> Self {
        *lock(&self.rng) = rng;
        self
    }

    /// Accepts `http://` endpoints. Insecure: the exchange is then readable
    /// on the path (the signatures still protect its integrity). Only for a
    /// closed network or a test.
    #[must_use]
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_plain_http = allow;
        self
    }

    /// Exchanges the entries that changed since the last exchange with
    /// datacenter `dc` (registered with
    /// [`DistributedRegistry::add_remote_datacenter`]); see
    /// [`DcSyncClient::sync_with_async`].
    ///
    /// # Errors
    ///
    /// As for [`DcSyncClient::sync_with_async`].
    pub fn sync_with(
        &self,
        registry: &mut DistributedRegistry,
        dc: &str,
    ) -> ServiceResult<SyncReport> {
        crate::runtime::block_on_scoped(self.exchange(registry, dc, false))?
    }

    /// Exchanges all entries with datacenter `dc`, whatever the clocks say
    /// (repair after a datacenter lost data).
    ///
    /// # Errors
    ///
    /// As for [`DcSyncClient::sync_with_async`].
    pub fn sync_full_with(
        &self,
        registry: &mut DistributedRegistry,
        dc: &str,
    ) -> ServiceResult<SyncReport> {
        crate::runtime::block_on_scoped(self.exchange(registry, dc, true))?
    }

    /// One exchange with datacenter `dc`. On success the remote clock and
    /// the time are recorded and the datacenter is marked connected with
    /// the measured round trip; a network failure marks it disconnected, a
    /// response that fails verification degraded.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for a datacenter without endpoint or
    /// configured key; [`ServiceError::InvalidInput`] for a plain `http://`
    /// endpoint without [`DcSyncClient::allow_plain_http`] or too many
    /// entries; [`ServiceError::Network`] for transport and HTTP errors;
    /// [`ServiceError::Refused`] / [`ServiceError::Integrity`] for a
    /// response that does not verify or does not answer this request.
    pub async fn sync_with_async(
        &self,
        registry: &mut DistributedRegistry,
        dc: &str,
    ) -> ServiceResult<SyncReport> {
        self.exchange(registry, dc, false).await
    }

    async fn exchange(
        &self,
        registry: &mut DistributedRegistry,
        dc: &str,
        full: bool,
    ) -> ServiceResult<SyncReport> {
        let remote =
            registry.cross_dc_sync.remote_dcs.get(dc).ok_or_else(|| {
                ServiceError::not_configured(format!("endpoint of datacenter {dc}"))
            })?;
        self.config.peer_key(dc)?;
        let endpoint = remote.endpoint.trim_end_matches('/').to_string();
        if !(endpoint.starts_with("https://")
            || (self.allow_plain_http && endpoint.starts_with("http://")))
        {
            return Err(ServiceError::invalid(format!(
                "endpoint of datacenter {dc} must be https:// (got {})",
                legalis_net::redact::redact_url(&endpoint)
            )));
        }
        let known = if full {
            VectorClock::new()
        } else {
            remote.vector_clock.clone()
        };
        let entries = delta(registry, &known)?;
        let mut nonce = [0u8; 32];
        lock(&self.rng).fill_bytes(&mut nonce)?;
        let nonce = legalis_crypto::encoding::hex_encode(&nonce);
        let now = self.config.clock.now();
        let body = SyncBody {
            version: DC_SYNC_FORMAT_VERSION,
            kind: MessageKind::Request,
            from_dc: self.config.local_dc.clone(),
            to_dc: dc.to_string(),
            nonce: nonce.clone(),
            issued_at: now.timestamp(),
            // In a full exchange the remote sends everything.
            clock: if full {
                VectorClock::new()
            } else {
                registry.local_clock.clone()
            },
            entries,
            request_digest: None,
        };
        let sent = body.entries.len();
        let bytes = self.config.sign(DC_SYNC_REQUEST, &body)?;
        let request_message: SignedMessage =
            serde_json::from_slice(&bytes).map_err(|e| ServiceError::Internal(e.to_string()))?;
        let request_digest = legalis_crypto::hash::sha256(request_message.body.as_bytes()).to_hex();

        let started = Instant::now();
        let request = Request::post(&format!("{endpoint}{DC_SYNC_PATH}"))?
            .body(bytes, "application/json")?
            .max_response_bytes(MAX_SYNC_BYTES as u64)
            .idempotent(false);
        let response = match self.http.send(request).await {
            Ok(response) => response,
            Err(err) => {
                registry.cross_dc_sync.update_status(
                    &dc.to_string(),
                    DcConnectionStatus::Disconnected,
                    None,
                );
                return Err(err.into());
            }
        };
        let latency = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let verified = open(
            &self.config,
            response.body(),
            DC_SYNC_RESPONSE,
            MessageKind::Response,
        )
        .and_then(|(answer, _)| {
            if answer.from_dc != dc {
                return Err(ServiceError::Refused(format!(
                    "response from datacenter {} instead of {dc}",
                    answer.from_dc
                )));
            }
            if answer.nonce != nonce || answer.request_digest.as_deref() != Some(&request_digest) {
                return Err(ServiceError::Integrity(
                    "response does not answer this request".into(),
                ));
            }
            Ok(answer)
        });
        let answer = match verified {
            Ok(answer) => answer,
            Err(err) => {
                registry.cross_dc_sync.update_status(
                    &dc.to_string(),
                    DcConnectionStatus::Degraded,
                    Some(latency),
                );
                return Err(err);
            }
        };
        let received = answer.entries.len();
        for entry in answer.entries {
            registry.merge_crdt_entry(entry);
        }
        let now: DateTime<Utc> = self.config.clock.now();
        registry
            .cross_dc_sync
            .record_sync_at(&dc.to_string(), answer.clock.clone(), now);
        registry.cross_dc_sync.update_status(
            &dc.to_string(),
            DcConnectionStatus::Connected,
            Some(latency),
        );
        Ok(SyncReport {
            remote_dc: dc.to_string(),
            sent,
            received,
            remote_clock: answer.clock,
        })
    }
}

#[cfg(test)]
#[path = "dc_sync_tests.rs"]
mod tests;
