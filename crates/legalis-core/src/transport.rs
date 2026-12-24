//! Framed message transport between named peers.
//!
//! The modules of this crate that coordinate several nodes (distributed
//! evaluation, real-time synchronisation, the decentralised registry) send
//! messages through the [`Transport`] trait. Two implementations ship:
//!
//! * [`hub::InProcessHub`]: endpoints connected through bounded in-memory
//!   channels. Deterministic (messages from one sender arrive in the order
//!   sent), with no I/O; for tests and single-process deployments.
//! * [`tcp::TcpTransport`]: TCP with length-prefixed frames, a size limit
//!   checked before any allocation, connect / I/O / acknowledgement / idle
//!   timeouts, a deadline on every handshake and a bound on concurrent
//!   connections, and a peer-authentication mode chosen when it is bound
//!   ([`PeerAuthentication`]). With the cargo feature `transport-tls` (off
//!   by default) the connections run over TLS configured through
//!   legalis-net (Pure Rust rustls provider, hybrid post-quantum key
//!   exchange preferred).
//!
//! # Delivery semantics
//!
//! [`Transport::send`] returns `Ok(())` only after the recipient's
//! transport has accepted the message into its inbox (the hub: the channel
//! accepted it; TCP: the peer acknowledged it, in signed mode with a
//! signature of the authenticated recipient). Every error says whether
//! the message was delivered:
//!
//! * not delivered: [`TransportError::UnknownPeer`],
//!   [`TransportError::PayloadTooLarge`], [`TransportError::InboxFull`],
//!   [`TransportError::Rejected`], [`TransportError::Unreachable`],
//!   [`TransportError::Authentication`];
//! * unknown: [`TransportError::OutcomeUnknown`] (the connection failed
//!   after the message was handed to the network and before a valid
//!   acknowledgement arrived, or the acknowledgement was not signed by the
//!   recipient). The transport never retries such a send; whether a retry
//!   is safe depends on the message, so the caller decides.
//!
//! # Authenticity
//!
//! Every [`Envelope`] says whether its sender name was authenticated
//! ([`SenderAuthentication`]); [`Envelope::authenticated_sender`] gives the
//! name only when it was, and [`Transport::authenticates_peers`] tells
//! whether a transport authenticates at all. The consumers in this crate
//! (`distributed`, `decentralized_registry::kademlia`) drop envelopes whose
//! sender is not authenticated unless they were built with an explicit,
//! risk-naming opt-in.
//!
//! What each transport and mode guarantees:
//!
//! * **In-process hub**: authenticated by construction. Names are given
//!   out by [`hub::InProcessHub::join`], unique while the endpoint lives,
//!   and an endpoint can only send under its own name. A name freed by a
//!   dropped endpoint can be joined again by new code in the same process.
//! * **TCP, [`PeerAuthentication::Signed`]** (plain TCP or TLS): each node
//!   holds a signing key ([`legalis_crypto::sign::Signer`], so a key store
//!   or HSM can hold it) and knows the public key of every peer. The
//!   handshake binds the protocol version, the mode, both names and two
//!   fresh 32-byte nonces into a transcript that both sides sign under
//!   their own context; every DATA frame is signed by its sender and every
//!   ACK / NACK by its recipient over the transcript digest, the sequence
//!   number and the payload or outcome (see [`tcp`] for the protocol).
//!   Guaranteed: the sender name is the holder of the registered key; a
//!   frame cannot be forged or altered on the path, replayed on another
//!   connection or twice on one, reordered, or acknowledged by anyone but
//!   the authenticated recipient; a node in this mode neither accepts nor
//!   opens a connection in another mode (the mode is in the signed
//!   transcript). With the default hybrid Ed25519 + ML-DSA-65 key both a
//!   classical and a post-quantum signature must verify. **Not**
//!   guaranteed: confidentiality (over plain TCP everything, payloads
//!   included, is readable on the path; run it over TLS to hide it);
//!   availability (anyone on the path can drop or delay packets or reset
//!   connections, which ends in an error, never in a wrong delivery);
//!   anything about a peer whose key leaked. Keys are trusted as
//!   registered: there is no revocation besides removing or replacing a
//!   peer.
//! * **TCP over TLS, [`PeerAuthentication::TlsClientCertificates`]**
//!   (feature `transport-tls`): the server's rustls configuration must
//!   demand a client certificate (a connection without one is refused),
//!   chain validation is the configured verifier's, and the end-entity
//!   certificate must be valid for the TLS name registered for the
//!   announced peer (the name this node uses to reach that peer). Guaranteed:
//!   the sender name, and TLS's confidentiality and integrity; the
//!   authentication is classical (the certificate signatures), the key
//!   exchange hybrid post-quantum when both sides offer it.
//! * **TCP, [`PeerAuthentication::Unauthenticated`]**, and TLS without
//!   client certificates and without signed mode: nothing about the
//!   sender. Every envelope is [`SenderAuthentication::Claimed`]; TLS then
//!   authenticates only the receiving server to the sender.
//!
//! Authentication covers the transport sender only. Data inside a message
//! that names a node (the `modified_by` of a statute version, a contact
//! list in a Kademlia answer) stays that sender's claim.
//!
//! ```
//! use std::time::Duration;
//! use legalis_core::transport::{hub::{HubLimits, InProcessHub}, PeerId, Transport};
//!
//! let hub = InProcessHub::new(HubLimits::default());
//! let alice = hub.join(PeerId::new("alice")?)?;
//! let bob = hub.join(PeerId::new("bob")?)?;
//! alice.send(bob.local_peer(), b"statute 42 amended")?;
//! let envelope = bob.recv_timeout(Duration::from_millis(100))?;
//! assert_eq!(envelope.authenticated_sender().map(PeerId::as_str), Some("alice"));
//! assert_eq!(envelope.payload(), b"statute 42 amended");
//! # Ok::<(), legalis_core::transport::TransportError>(())
//! ```
//!
//! Two signed nodes on loopback:
//!
//! ```
//! use std::net::SocketAddr;
//! use std::sync::Arc;
//! use std::time::Duration;
//! use legalis_core::transport::tcp::{PeerAddress, TcpConfig, TcpTransport};
//! use legalis_core::transport::{PeerAuthentication, PeerId, Transport};
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Each node has its own key (hybrid Ed25519 + ML-DSA-65).
//! let alice_key = SigningKey::generate(SignatureAlgorithm::default())?;
//! let bob_key = SigningKey::generate(SignatureAlgorithm::default())?;
//! let alice_public = alice_key.public_key().clone();
//! let bob_public = bob_key.public_key().clone();
//!
//! let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
//! let alice = TcpTransport::bind(
//!     PeerId::new("alice")?, loopback, TcpConfig::default(),
//!     PeerAuthentication::signed(Arc::new(alice_key)),
//! )?;
//! let bob = TcpTransport::bind(
//!     PeerId::new("bob")?, loopback, TcpConfig::default(),
//!     PeerAuthentication::signed(Arc::new(bob_key)),
//! )?;
//! // Each knows the other's address and public key.
//! alice.add_signed_peer(PeerId::new("bob")?, PeerAddress::plain(bob.local_addr()), bob_public)?;
//! bob.add_signed_peer(PeerId::new("alice")?, PeerAddress::plain(alice.local_addr()), alice_public)?;
//!
//! alice.send(&PeerId::new("bob")?, b"statute 42 amended")?;
//! let envelope = bob.recv_timeout(Duration::from_secs(5))?;
//! assert_eq!(envelope.authenticated_sender().map(PeerId::as_str), Some("alice"));
//! assert_eq!(envelope.payload(), b"statute 42 amended");
//! # Ok(())
//! # }
//! ```

pub mod auth;
pub(crate) mod frame;
pub mod hub;
pub mod tcp;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(feature = "transport-tls")]
mod tls_identity;

pub use auth::{AuthenticationMode, PeerAuthentication};

use std::fmt;
use std::time::Duration;

/// Longest peer name, in bytes.
pub const MAX_PEER_ID_LEN: usize = 255;

/// The name of a peer: 1 to [`MAX_PEER_ID_LEN`] bytes of UTF-8 without
/// control characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PeerId(String);

impl PeerId {
    /// A peer name.
    ///
    /// # Errors
    ///
    /// [`TransportError::InvalidPeerId`] for an empty or too long name or
    /// one with control characters.
    pub fn new(name: impl Into<String>) -> Result<Self, TransportError> {
        let name = name.into();
        if name.is_empty() || name.len() > MAX_PEER_ID_LEN || name.chars().any(char::is_control) {
            return Err(TransportError::InvalidPeerId(
                name.chars().take(64).collect(),
            ));
        }
        Ok(Self(name))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for PeerId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::new(name).map_err(serde::de::Error::custom)
    }
}

/// Whether the sender name of an [`Envelope`] was authenticated by the
/// transport that delivered it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SenderAuthentication {
    /// The transport verified that the message comes from the named peer
    /// (see the module documentation for what each transport checks).
    Authenticated,
    /// The name is what the sending side announced; anyone who can reach
    /// the transport can announce any name.
    Claimed,
}

/// A received message.
///
/// The sender name is reachable only together with its authentication
/// status: [`Envelope::authenticated_sender`] gives it when the transport
/// authenticated it, [`Envelope::claimed_sender`] always (for logs and
/// for consumers that were explicitly configured to trust claims).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Envelope {
    from: PeerId,
    authentication: SenderAuthentication,
    payload: Vec<u8>,
}

impl Envelope {
    /// A message whose sender name the delivering transport authenticated.
    /// For [`Transport`] implementations that verify their peers.
    #[must_use]
    pub fn authenticated(from: PeerId, payload: Vec<u8>) -> Self {
        Self {
            from,
            authentication: SenderAuthentication::Authenticated,
            payload,
        }
    }

    /// A message whose sender name is only what the sending side announced.
    #[must_use]
    pub fn claimed(from: PeerId, payload: Vec<u8>) -> Self {
        Self {
            from,
            authentication: SenderAuthentication::Claimed,
            payload,
        }
    }

    /// The sender, if the transport authenticated it.
    #[must_use]
    pub fn authenticated_sender(&self) -> Option<&PeerId> {
        match self.authentication {
            SenderAuthentication::Authenticated => Some(&self.from),
            SenderAuthentication::Claimed => None,
        }
    }

    /// The sender name as announced, authenticated or not (see
    /// [`Envelope::authentication`]).
    #[must_use]
    pub fn claimed_sender(&self) -> &PeerId {
        &self.from
    }

    /// Whether the sender name was authenticated.
    #[must_use]
    pub fn authentication(&self) -> SenderAuthentication {
        self.authentication
    }

    /// The message bytes.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The message bytes, by value.
    #[must_use]
    pub fn into_payload(self) -> Vec<u8> {
        self.payload
    }
}

/// Why a transport operation failed (see the module documentation for
/// which errors mean "not delivered").
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// A peer name is not valid.
    #[error("invalid peer name {0:?}")]
    InvalidPeerId(String),
    /// No peer of that name is known. Not delivered.
    #[error("unknown peer {0}")]
    UnknownPeer(String),
    /// A peer of that name is already registered.
    #[error("peer {0} is already registered")]
    DuplicatePeer(String),
    /// The payload exceeds the transport's limit. Not delivered.
    #[error("payload of {size} bytes exceeds the limit of {limit} bytes")]
    PayloadTooLarge {
        /// Payload size.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// The recipient's inbox is full. Not delivered.
    #[error("inbox of {peer} is full")]
    InboxFull {
        /// The recipient.
        peer: String,
    },
    /// The recipient refused the message. Not delivered.
    #[error("{peer} rejected the message: {reason}")]
    Rejected {
        /// The recipient.
        peer: String,
        /// Why.
        reason: String,
    },
    /// No connection to the recipient could be set up. Not delivered.
    #[error("{peer} is unreachable: {reason}")]
    Unreachable {
        /// The recipient.
        peer: String,
        /// Why.
        reason: String,
    },
    /// The connection failed after the message was sent and before it was
    /// acknowledged: it may or may not have been delivered.
    #[error("delivery to {peer} is unknown: {reason}")]
    OutcomeUnknown {
        /// The recipient.
        peer: String,
        /// Why.
        reason: String,
    },
    /// The peer could not be authenticated, refused to authenticate this
    /// node, or uses another authentication mode. Not delivered (the
    /// handshake failed before any message was sent).
    #[error("authentication with {peer} failed: {reason}")]
    Authentication {
        /// The peer.
        peer: String,
        /// Why.
        reason: String,
    },
    /// The peer violated the wire protocol.
    #[error("protocol error with {peer}: {reason}")]
    Protocol {
        /// The peer.
        peer: String,
        /// What went wrong.
        reason: String,
    },
    /// No message arrived within the timeout.
    #[error("timed out")]
    Timeout,
    /// The transport has been shut down.
    #[error("transport closed")]
    Closed,
    /// The configuration is inconsistent (e.g. a TLS peer without a server
    /// name).
    #[error("invalid transport configuration: {0}")]
    Configuration(String),
    /// A local I/O operation failed (binding, spawning a thread).
    #[error("I/O error: {0}")]
    Io(String),
}

/// Sending and receiving framed messages to and from named peers.
pub trait Transport: Send + Sync {
    /// This endpoint's name.
    fn local_peer(&self) -> &PeerId;

    /// The largest payload this transport sends or accepts.
    fn max_payload(&self) -> usize;

    /// Whether the envelopes this transport delivers carry authenticated
    /// sender names ([`SenderAuthentication::Authenticated`]). The
    /// provided implementation says `false`: a transport that does not say
    /// otherwise is treated as unauthenticated.
    fn authenticates_peers(&self) -> bool {
        false
    }

    /// Sends `payload` to `to`; `Ok` once the recipient accepted it.
    ///
    /// # Errors
    ///
    /// See [`TransportError`] and the module documentation.
    fn send(&self, to: &PeerId, payload: &[u8]) -> Result<(), TransportError>;

    /// The next message, waiting at most `timeout`.
    ///
    /// # Errors
    ///
    /// [`TransportError::Timeout`] if none arrived,
    /// [`TransportError::Closed`] if the transport has shut down.
    fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, TransportError>;

    /// The next message if one is waiting.
    ///
    /// # Errors
    ///
    /// [`TransportError::Closed`] if the transport has shut down.
    fn try_recv(&self) -> Result<Option<Envelope>, TransportError>;
}
