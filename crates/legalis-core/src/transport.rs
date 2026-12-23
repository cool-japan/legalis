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
//!   timeouts and a bound on concurrent connections. With the cargo
//!   feature `transport-tls` (off by default) the connections run over TLS
//!   configured through legalis-net (Pure Rust rustls provider, hybrid
//!   post-quantum key exchange preferred).
//!
//! # Delivery semantics
//!
//! [`Transport::send`] returns `Ok(())` only after the recipient's
//! transport has accepted the message into its inbox (the hub: the channel
//! accepted it; TCP: the peer acknowledged it). Every error says whether
//! the message was delivered:
//!
//! * not delivered: [`TransportError::UnknownPeer`],
//!   [`TransportError::PayloadTooLarge`], [`TransportError::InboxFull`],
//!   [`TransportError::Rejected`], [`TransportError::Unreachable`];
//! * unknown: [`TransportError::OutcomeUnknown`] (the connection failed
//!   after the message was handed to the network and before the
//!   acknowledgement arrived). The transport never retries such a send;
//!   whether a retry is safe depends on the message, so the caller decides.
//!
//! # Authenticity
//!
//! [`Envelope::from`] is the name the sending peer announced when it
//! connected. Over plain TCP it is a claim, not an authenticated identity;
//! TLS authenticates the receiving server to the sender, not the sender's
//! name. Messages that decide anything should carry a signature from
//! legalis-crypto that the receiver verifies.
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
//! assert_eq!(envelope.from.as_str(), "alice");
//! assert_eq!(envelope.payload, b"statute 42 amended");
//! # Ok::<(), legalis_core::transport::TransportError>(())
//! ```

pub(crate) mod frame;
pub mod hub;
pub mod tcp;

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

/// A received message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// The sender's announced name (see the module documentation on
    /// authenticity).
    pub from: PeerId,
    /// The message bytes.
    pub payload: Vec<u8>,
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
