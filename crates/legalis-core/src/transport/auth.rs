//! Peer authentication of [`super::tcp::TcpTransport`]: the modes, the
//! signed transcripts and the handshake as functions from frames to
//! verdicts (no I/O here; the TCP code moves the frames).
//!
//! # Signed mode
//!
//! With `F` the length-prefixed fields of a legalis-crypto
//! [`legalis_crypto::hash::Transcript`] (SHA-256), the session digest of a
//! connection is
//!
//! ```text
//! H = Transcript("legalis-core/transport/v2/handshake")
//!       version (u64 = 2), mode (1 byte), client name, server name,
//!       client nonce (32 bytes), server nonce (32 bytes)
//! ```
//!
//! and the four signatures, each under its own mandatory context, are:
//!
//! | frame | signer | context | message |
//! |---|---|---|---|
//! | HELLO_ACK | server | [`CONTEXT_SERVER_HELLO`] | `H` |
//! | CLIENT_AUTH | client | [`CONTEXT_CLIENT_AUTH`] | `H` |
//! | DATA | client (the sender) | [`CONTEXT_DATA`] | `Transcript("legalis-core/transport/v2/data-frame")` over `H`, sequence (u64), payload |
//! | ACK / NACK | server (the recipient) | [`CONTEXT_ACK`] | `Transcript("legalis-core/transport/v2/ack-frame")` over `H`, sequence (u64), outcome (1 byte: 0 accepted, 1 inbox full, 2 too large, 3 closing) |
//!
//! Signatures are legalis-crypto [`Signature`] encodings; they carry the
//! algorithm and key id and bind both into what the algorithm signs.

use std::fmt;
use std::sync::Arc;

use legalis_crypto::CryptoError;
use legalis_crypto::hash::Transcript;
use legalis_crypto::sign::{PublicKey, Signature, SignatureAlgorithm, Signer};

use super::PeerId;
use super::SenderAuthentication;
use super::frame::{Frame, NackReason, RefuseReason};

/// Context of the server's signature in HELLO_ACK.
pub const CONTEXT_SERVER_HELLO: &str = "legalis-core/transport/v2/server-hello";
/// Context of the client's signature in CLIENT_AUTH.
pub const CONTEXT_CLIENT_AUTH: &str = "legalis-core/transport/v2/client-auth";
/// Context of the sender's signature in every DATA frame.
pub const CONTEXT_DATA: &str = "legalis-core/transport/v2/data";
/// Context of the recipient's signature in every ACK and NACK.
pub const CONTEXT_ACK: &str = "legalis-core/transport/v2/ack";

const DOMAIN_HANDSHAKE: &str = "legalis-core/transport/v2/handshake";
const DOMAIN_DATA: &str = "legalis-core/transport/v2/data-frame";
const DOMAIN_ACK: &str = "legalis-core/transport/v2/ack-frame";

/// Length of the client and server nonces.
pub const NONCE_LEN: usize = 32;

/// Bytes of an encoded signature besides its material: magic (4), format
/// version (1), algorithm id (1), key id (32).
const SIGNATURE_HEADER_LEN: usize = 38;

const fn max_signature_material() -> usize {
    let all = SignatureAlgorithm::ALL;
    let mut longest = 0;
    let mut i = 0;
    while i < all.len() {
        let length = all[i].signature_len();
        if length > longest {
            longest = length;
        }
        i += 1;
    }
    longest
}

/// The longest encoded signature of any algorithm legalis-crypto supports
/// (SLH-DSA-SHA2-256f / SHAKE-256f: 49,856 bytes of material). Longer
/// signature fields are refused before they are copied.
pub const MAX_SIGNATURE_LEN: usize = SIGNATURE_HEADER_LEN + max_signature_material();

/// How a [`super::tcp::TcpTransport`] authenticates the names of its
/// peers. There is no default: the mode is chosen when the transport is
/// bound.
#[derive(Clone)]
#[non_exhaustive]
pub enum PeerAuthentication {
    /// Every node signs the handshake and every frame with its own key
    /// (held by the [`Signer`], so a key store or an HSM can hold it) and
    /// knows the public key of each peer
    /// ([`super::tcp::TcpTransport::add_signed_peer`]). Works over plain
    /// TCP and over TLS; post-quantum with the default hybrid algorithm.
    Signed(Arc<dyn Signer>),
    /// TLS client certificates (feature `transport-tls`, with
    /// [`super::tcp::TcpTransport::bind_tls`]): the server's TLS
    /// configuration must demand a client certificate, which must be valid
    /// for the TLS name registered for the announced peer.
    TlsClientCertificates,
    /// No authentication: every received name is a claim
    /// ([`SenderAuthentication::Claimed`]). For closed networks whose
    /// members are trusted.
    Unauthenticated,
}

impl PeerAuthentication {
    /// Signed mode with `signer` as this node's key.
    #[must_use]
    pub fn signed(signer: Arc<dyn Signer>) -> Self {
        Self::Signed(signer)
    }

    /// The mode without its key.
    #[must_use]
    pub fn mode(&self) -> AuthenticationMode {
        match self {
            Self::Signed(_) => AuthenticationMode::Signed,
            Self::TlsClientCertificates => AuthenticationMode::TlsClientCertificates,
            Self::Unauthenticated => AuthenticationMode::Unauthenticated,
        }
    }
}

impl fmt::Debug for PeerAuthentication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signed(signer) => f
                .debug_struct("Signed")
                .field("algorithm", &signer.algorithm())
                .field("key_id", &signer.key_id())
                .finish(),
            Self::TlsClientCertificates => f.write_str("TlsClientCertificates"),
            Self::Unauthenticated => f.write_str("Unauthenticated"),
        }
    }
}

/// The authentication mode of a transport, without keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AuthenticationMode {
    /// See [`PeerAuthentication::Signed`].
    Signed,
    /// See [`PeerAuthentication::TlsClientCertificates`].
    TlsClientCertificates,
    /// See [`PeerAuthentication::Unauthenticated`].
    Unauthenticated,
}

impl AuthenticationMode {
    /// The byte that names the mode on the wire.
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Signed => 1,
            Self::TlsClientCertificates => 2,
            Self::Unauthenticated => 3,
        }
    }

    /// Whether envelopes received in this mode carry authenticated names.
    #[must_use]
    pub fn authenticates(self) -> bool {
        !matches!(self, Self::Unauthenticated)
    }

    pub(crate) fn sender_authentication(self) -> SenderAuthentication {
        if self.authenticates() {
            SenderAuthentication::Authenticated
        } else {
            SenderAuthentication::Claimed
        }
    }
}

/// The session digest `H` of one connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionDigest(pub(crate) [u8; 32]);

impl fmt::Debug for SessionDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionDigest(..)")
    }
}

pub(crate) fn handshake_digest(
    mode: AuthenticationMode,
    client: &PeerId,
    server: &PeerId,
    client_nonce: &[u8; NONCE_LEN],
    server_nonce: &[u8; NONCE_LEN],
) -> Result<SessionDigest, CryptoError> {
    let mut transcript = Transcript::new(DOMAIN_HANDSHAKE)?;
    transcript
        .append_u64("version", u64::from(super::frame::VERSION))
        .append("mode", &[mode.code()])
        .append("client", client.as_str().as_bytes())
        .append("server", server.as_str().as_bytes())
        .append("client-nonce", client_nonce)
        .append("server-nonce", server_nonce);
    Ok(SessionDigest(transcript.finalize_sha256()?.into_bytes()))
}

pub(crate) fn data_digest(
    session: &SessionDigest,
    seq: u64,
    payload: &[u8],
) -> Result<[u8; 32], CryptoError> {
    let mut transcript = Transcript::new(DOMAIN_DATA)?;
    transcript
        .append("handshake", &session.0)
        .append_u64("seq", seq)
        .append("payload", payload);
    Ok(transcript.finalize_sha256()?.into_bytes())
}

/// The outcome byte of an ACK (0) or NACK (its reason code).
fn outcome_code(outcome: Option<NackReason>) -> u8 {
    outcome.map_or(0, NackReason::code)
}

pub(crate) fn reply_digest(
    session: &SessionDigest,
    seq: u64,
    outcome: Option<NackReason>,
) -> Result<[u8; 32], CryptoError> {
    let mut transcript = Transcript::new(DOMAIN_ACK)?;
    transcript
        .append("handshake", &session.0)
        .append_u64("seq", seq)
        .append("outcome", &[outcome_code(outcome)]);
    Ok(transcript.finalize_sha256()?.into_bytes())
}

pub(crate) fn sign(
    signer: &dyn Signer,
    context: &str,
    message: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    Ok(signer.sign(context, message)?.to_bytes())
}

fn verify(
    key: &PublicKey,
    context: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), CryptoError> {
    let signature = Signature::from_bytes(signature)?;
    key.verify(context, message, &signature)
}

/// Why a handshake failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HandshakeFailure {
    /// The other side sent REFUSE.
    Refused(RefuseReason),
    /// The other side answered under another name.
    WrongPeer(PeerId),
    /// The other side uses another mode.
    ModeMismatch,
    /// A signature did not verify, or a signature was missing or present
    /// where the mode has none.
    Authentication(String),
    /// A frame of the wrong kind arrived.
    Unexpected(&'static str),
    /// This node could not sign or draw a nonce.
    Local(String),
}

impl fmt::Display for HandshakeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) => write!(f, "refused: {}", reason.describe()),
            Self::WrongPeer(peer) => write!(f, "the peer answers as {peer}"),
            Self::ModeMismatch => f.write_str("the peer uses another authentication mode"),
            Self::Authentication(reason) => write!(f, "authentication failed: {reason}"),
            Self::Unexpected(frame) => write!(f, "unexpected {frame} during the handshake"),
            Self::Local(reason) => write!(f, "{reason}"),
        }
    }
}

/// The credentials of the dialing side for one connection.
#[derive(Clone)]
pub(crate) enum ClientCredentials {
    /// Signed mode: this node's signer and the key registered for the
    /// peer it means to reach.
    Signed {
        signer: Arc<dyn Signer>,
        server_key: PublicKey,
    },
    /// TLS client certificates or no authentication: nothing is signed.
    Unsigned,
}

/// The dialing side between HELLO and HELLO_ACK.
pub(crate) struct ClientHello {
    mode: AuthenticationMode,
    local: PeerId,
    expected: PeerId,
    nonce: [u8; NONCE_LEN],
}

impl ClientHello {
    /// A HELLO with a fresh nonce from legalis-crypto's CSPRNG.
    pub(crate) fn new(
        mode: AuthenticationMode,
        local: PeerId,
        expected: PeerId,
    ) -> Result<Self, HandshakeFailure> {
        let nonce = legalis_crypto::rand::random_array::<NONCE_LEN>()
            .map_err(|e| HandshakeFailure::Local(format!("no nonce: {e}")))?;
        Ok(Self {
            mode,
            local,
            expected,
            nonce,
        })
    }

    /// A HELLO with a given nonce (tests replay exact handshakes).
    #[cfg(test)]
    pub(crate) fn with_nonce(
        mode: AuthenticationMode,
        local: PeerId,
        expected: PeerId,
        nonce: [u8; NONCE_LEN],
    ) -> Self {
        Self {
            mode,
            local,
            expected,
            nonce,
        }
    }

    pub(crate) fn frame(&self) -> Frame {
        Frame::Hello {
            mode: self.mode.code(),
            peer: self.local.clone(),
            nonce: self.nonce,
        }
    }

    /// Checks the answer to HELLO. Returns the session and, in signed
    /// mode, the CLIENT_AUTH frame to send (after which AUTH_OK must
    /// arrive before DATA may be sent).
    pub(crate) fn on_hello_ack(
        self,
        answer: Frame,
        credentials: &ClientCredentials,
    ) -> Result<(ClientSession, Option<Frame>), HandshakeFailure> {
        let (peer, mode, nonce, signature) = match answer {
            Frame::HelloAck {
                peer,
                mode,
                nonce,
                signature,
            } => (peer, mode, nonce, signature),
            Frame::Refuse { reason } => return Err(HandshakeFailure::Refused(reason)),
            other => return Err(HandshakeFailure::Unexpected(other.name())),
        };
        if mode != self.mode.code() {
            return Err(HandshakeFailure::ModeMismatch);
        }
        if peer != self.expected {
            return Err(HandshakeFailure::WrongPeer(peer));
        }
        let digest = handshake_digest(self.mode, &self.local, &self.expected, &self.nonce, &nonce)
            .map_err(|e| HandshakeFailure::Local(e.to_string()))?;
        match (credentials, self.mode) {
            (ClientCredentials::Signed { signer, server_key }, AuthenticationMode::Signed) => {
                verify(server_key, CONTEXT_SERVER_HELLO, &digest.0, &signature).map_err(|e| {
                    HandshakeFailure::Authentication(format!("server signature: {e}"))
                })?;
                let own = sign(&**signer, CONTEXT_CLIENT_AUTH, &digest.0)
                    .map_err(|e| HandshakeFailure::Local(format!("signing failed: {e}")))?;
                let session = ClientSession {
                    digest,
                    next_seq: 1,
                    signed: Some((Arc::clone(signer), server_key.clone())),
                };
                Ok((session, Some(Frame::ClientAuth { signature: own })))
            }
            (ClientCredentials::Unsigned, mode) if mode != AuthenticationMode::Signed => {
                if !signature.is_empty() {
                    return Err(HandshakeFailure::Authentication(
                        "a signature in a mode without signatures".to_string(),
                    ));
                }
                Ok((
                    ClientSession {
                        digest,
                        next_seq: 1,
                        signed: None,
                    },
                    None,
                ))
            }
            _ => Err(HandshakeFailure::Local(
                "credentials do not match the mode".to_string(),
            )),
        }
    }
}

/// Checks the answer to CLIENT_AUTH.
pub(crate) fn on_auth_answer(answer: Frame) -> Result<(), HandshakeFailure> {
    match answer {
        Frame::AuthOk => Ok(()),
        Frame::Refuse { reason } => Err(HandshakeFailure::Refused(reason)),
        other => Err(HandshakeFailure::Unexpected(other.name())),
    }
}

/// What an acknowledgement says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplyVerdict {
    /// The authenticated recipient accepted the message.
    Delivered,
    /// The authenticated recipient refused it.
    Refused(NackReason),
    /// The reply is not a valid answer to this frame: whether the message
    /// was delivered is unknown.
    Invalid(String),
}

/// The dialing side of an established connection.
#[derive(Clone)]
pub(crate) struct ClientSession {
    digest: SessionDigest,
    next_seq: u64,
    signed: Option<(Arc<dyn Signer>, PublicKey)>,
}

impl ClientSession {
    /// The sequence number and signature of the next DATA frame. The
    /// sequence advances whatever the outcome, in step with the receiver.
    pub(crate) fn seal(&mut self, payload: &[u8]) -> Result<(u64, Vec<u8>), String> {
        let seq = self.next_seq;
        self.next_seq = seq
            .checked_add(1)
            .ok_or_else(|| "sequence numbers exhausted".to_string())?;
        let signature = match &self.signed {
            Some((signer, _)) => {
                let digest = data_digest(&self.digest, seq, payload).map_err(|e| e.to_string())?;
                sign(&**signer, CONTEXT_DATA, &digest).map_err(|e| e.to_string())?
            }
            None => Vec::new(),
        };
        Ok((seq, signature))
    }

    /// Checks the reply to DATA frame `seq`.
    pub(crate) fn check_reply(&self, seq: u64, reply: &Frame) -> ReplyVerdict {
        let (answered, outcome, signature) = match reply {
            Frame::Ack {
                seq: answered,
                signature,
            } => (*answered, None, signature),
            Frame::Nack {
                seq: answered,
                reason,
                signature,
            } => (*answered, Some(*reason), signature),
            other => return ReplyVerdict::Invalid(format!("unexpected answer {}", other.name())),
        };
        if answered != seq {
            return ReplyVerdict::Invalid(format!("answer for frame {answered}, expected {seq}"));
        }
        match &self.signed {
            Some((_, key)) => {
                let digest = match reply_digest(&self.digest, seq, outcome) {
                    Ok(digest) => digest,
                    Err(e) => return ReplyVerdict::Invalid(e.to_string()),
                };
                if let Err(e) = verify(key, CONTEXT_ACK, &digest, signature) {
                    return ReplyVerdict::Invalid(format!(
                        "the acknowledgement is not signed by the recipient: {e}"
                    ));
                }
            }
            None => {
                if !signature.is_empty() {
                    return ReplyVerdict::Invalid(
                        "a signature in a mode without signatures".to_string(),
                    );
                }
            }
        }
        match outcome {
            None => ReplyVerdict::Delivered,
            Some(reason) => ReplyVerdict::Refused(reason),
        }
    }
}

/// What the accepting side knows about the peer a HELLO names.
pub(crate) enum ServerCredentials {
    /// Signed mode: this node's signer and the key registered for the
    /// announced name.
    Signed {
        signer: Arc<dyn Signer>,
        client_key: PublicKey,
    },
    /// TLS client certificates (already checked) or no authentication.
    Unsigned,
}

/// The accepting side after HELLO.
#[derive(Clone)]
pub(crate) struct ServerPending {
    session: ServerSession,
    awaits_client_auth: bool,
}

/// Answers a HELLO. `lookup` is asked for the credentials of the announced
/// name, or why it is refused. A refusal signs nothing.
pub(crate) fn on_hello(
    hello: Frame,
    mode: AuthenticationMode,
    local: &PeerId,
    lookup: impl FnOnce(&PeerId) -> Result<ServerCredentials, RefuseReason>,
) -> Result<(ServerPending, Frame), (RefuseReason, Option<PeerId>)> {
    let Frame::Hello {
        mode: announced,
        peer,
        nonce: client_nonce,
    } = hello
    else {
        return Err((RefuseReason::AuthenticationFailed, None));
    };
    if announced != mode.code() {
        return Err((RefuseReason::ModeMismatch, Some(peer)));
    }
    let credentials = match lookup(&peer) {
        Ok(credentials) => credentials,
        Err(reason) => return Err((reason, Some(peer))),
    };
    let server_nonce = legalis_crypto::rand::random_array::<NONCE_LEN>()
        .map_err(|_| (RefuseReason::AuthenticationFailed, Some(peer.clone())))?;
    let digest = handshake_digest(mode, &peer, local, &client_nonce, &server_nonce)
        .map_err(|_| (RefuseReason::AuthenticationFailed, Some(peer.clone())))?;
    let (signature, signed, awaits_client_auth) = match (credentials, mode) {
        (ServerCredentials::Signed { signer, client_key }, AuthenticationMode::Signed) => {
            let signature = sign(&*signer, CONTEXT_SERVER_HELLO, &digest.0)
                .map_err(|_| (RefuseReason::AuthenticationFailed, Some(peer.clone())))?;
            (signature, Some((signer, client_key)), true)
        }
        (ServerCredentials::Unsigned, mode) if mode != AuthenticationMode::Signed => {
            (Vec::new(), None, false)
        }
        _ => return Err((RefuseReason::AuthenticationFailed, Some(peer))),
    };
    let answer = Frame::HelloAck {
        peer: local.clone(),
        mode: mode.code(),
        nonce: server_nonce,
        signature,
    };
    Ok((
        ServerPending {
            session: ServerSession {
                peer,
                authentication: mode.sender_authentication(),
                digest,
                expected_seq: 1,
                signed,
            },
            awaits_client_auth,
        },
        answer,
    ))
}

impl ServerPending {
    /// Whether CLIENT_AUTH must follow.
    pub(crate) fn awaits_client_auth(&self) -> bool {
        self.awaits_client_auth
    }

    /// The session when no CLIENT_AUTH is expected.
    pub(crate) fn established(self) -> Result<ServerSession, HandshakeFailure> {
        if self.awaits_client_auth {
            Err(HandshakeFailure::Unexpected("DATA"))
        } else {
            Ok(self.session)
        }
    }

    /// Checks CLIENT_AUTH (signed mode).
    pub(crate) fn on_client_auth(self, frame: Frame) -> Result<ServerSession, HandshakeFailure> {
        let Frame::ClientAuth { signature } = frame else {
            return Err(HandshakeFailure::Unexpected(frame.name()));
        };
        let Some((_, key)) = &self.session.signed else {
            return Err(HandshakeFailure::Unexpected("CLIENT_AUTH"));
        };
        verify(key, CONTEXT_CLIENT_AUTH, &self.session.digest.0, &signature)
            .map_err(|e| HandshakeFailure::Authentication(format!("client signature: {e}")))?;
        Ok(self.session)
    }
}

/// The accepting side of an established connection.
#[derive(Clone)]
pub(crate) struct ServerSession {
    peer: PeerId,
    authentication: SenderAuthentication,
    digest: SessionDigest,
    expected_seq: u64,
    signed: Option<(Arc<dyn Signer>, PublicKey)>,
}

impl ServerSession {
    /// The peer's name (authenticated or claimed, see
    /// [`ServerSession::authentication`]).
    pub(crate) fn peer(&self) -> &PeerId {
        &self.peer
    }

    pub(crate) fn authentication(&self) -> SenderAuthentication {
        self.authentication
    }

    /// The sequence number the next DATA frame must carry.
    pub(crate) fn expected_seq(&self) -> u64 {
        self.expected_seq
    }

    /// The length of the signatures the peer's DATA frames carry (0
    /// without signatures).
    pub(crate) fn data_signature_len(&self) -> usize {
        self.signed.as_ref().map_or(0, |(_, key)| {
            SIGNATURE_HEADER_LEN + key.algorithm().signature_len()
        })
    }

    /// Checks a DATA frame: the next sequence number and the sender's
    /// signature over it. On success the sequence advances.
    pub(crate) fn open(
        &mut self,
        seq: u64,
        signature: &[u8],
        payload: &[u8],
    ) -> Result<(), String> {
        if seq != self.expected_seq {
            return Err(format!(
                "frame {seq} where frame {} was expected",
                self.expected_seq
            ));
        }
        match &self.signed {
            Some((_, key)) => {
                let digest = data_digest(&self.digest, seq, payload).map_err(|e| e.to_string())?;
                verify(key, CONTEXT_DATA, &digest, signature)
                    .map_err(|e| format!("the frame is not signed by the sender: {e}"))?;
            }
            None => {
                if !signature.is_empty() {
                    return Err("a signature in a mode without signatures".to_string());
                }
            }
        }
        self.advance()
    }

    /// Skips the expected sequence number (a frame refused before its
    /// body was read).
    pub(crate) fn advance(&mut self) -> Result<(), String> {
        self.expected_seq = self
            .expected_seq
            .checked_add(1)
            .ok_or_else(|| "sequence numbers exhausted".to_string())?;
        Ok(())
    }

    /// The ACK (`outcome` `None`) or NACK for frame `seq`, signed in signed
    /// mode.
    pub(crate) fn reply(&self, seq: u64, outcome: Option<NackReason>) -> Result<Frame, String> {
        let signature = match &self.signed {
            Some((signer, _)) => {
                let digest = reply_digest(&self.digest, seq, outcome).map_err(|e| e.to_string())?;
                sign(&**signer, CONTEXT_ACK, &digest).map_err(|e| e.to_string())?
            }
            None => Vec::new(),
        };
        Ok(match outcome {
            None => Frame::Ack { seq, signature },
            Some(reason) => Frame::Nack {
                seq,
                reason,
                signature,
            },
        })
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
