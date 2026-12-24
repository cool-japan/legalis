//! The dialing side: connection set-up, the client handshake and DATA
//! exchanges.

use std::cell::Cell;
use std::net::TcpStream;
use std::time::Instant;

use super::super::auth::{
    ClientCredentials, ClientHello, HandshakeFailure, ReplyVerdict, on_auth_answer,
};
use super::super::frame::{
    CONTROL_FRAME_LIMIT, FrameError, NackReason, read_frame, write_data, write_frame,
};
use super::{Counters, Exchange, PeerEntry, Pooled, Stream, TcpTransport, Timed};
use crate::transport::{AuthenticationMode, PeerAuthentication, PeerId, TransportError};

impl TcpTransport {
    pub(super) fn connect(&self, to: &PeerId, entry: &PeerEntry) -> Result<Pooled, TransportError> {
        let config = &self.shared.config;
        let unreachable = |reason: String| TransportError::Unreachable {
            peer: to.to_string(),
            reason,
        };
        let credentials = match (&self.shared.auth, &entry.key) {
            (PeerAuthentication::Signed(signer), Some(key)) => ClientCredentials::Signed {
                signer: std::sync::Arc::clone(signer),
                server_key: key.clone(),
            },
            (PeerAuthentication::Signed(_), None) => {
                return Err(TransportError::Configuration(format!(
                    "no public key is registered for peer {to}"
                )));
            }
            _ => ClientCredentials::Unsigned,
        };
        self.check_dial(to, &entry.address)?;
        let tcp = TcpStream::connect_timeout(&entry.address.addr, config.connect_timeout)
            .map_err(|e| unreachable(e.to_string()))?;
        tcp.set_nodelay(true)
            .and_then(|()| tcp.set_read_timeout(Some(config.io_timeout)))
            .and_then(|()| tcp.set_write_timeout(Some(config.io_timeout)))
            .map_err(|e| unreachable(e.to_string()))?;
        let mut stream = self.wrap_client(tcp, to, &entry.address)?;
        match self.handshake(to, &mut stream, &credentials) {
            Ok(session) => Ok(Pooled {
                stream,
                session,
                generation: entry.generation,
            }),
            Err(err) => {
                stream.shutdown();
                Err(err)
            }
        }
    }

    fn handshake(
        &self,
        to: &PeerId,
        stream: &mut Stream,
        credentials: &ClientCredentials,
    ) -> Result<super::super::auth::ClientSession, TransportError> {
        let unreachable = |reason: String| TransportError::Unreachable {
            peer: to.to_string(),
            reason,
        };
        let deadline = Cell::new(Instant::now() + self.shared.config.io_timeout);
        let hello = ClientHello::new(self.shared.mode, self.shared.local.clone(), to.clone())
            .map_err(|failure| self.failed(to, failure))?;
        write_frame(stream, &hello.frame()).map_err(|e| unreachable(e.to_string()))?;
        let answer = read_frame(
            &mut Timed {
                stream: &mut *stream,
                deadline: &deadline,
            },
            CONTROL_FRAME_LIMIT,
            &mut || {},
        )
        .map_err(|e| self.read_failure(to, e))?;
        let (session, client_auth) = hello
            .on_hello_ack(answer, credentials)
            .map_err(|failure| self.failed(to, failure))?;
        if let Some(frame) = client_auth {
            write_frame(stream, &frame).map_err(|e| unreachable(e.to_string()))?;
            let answer = read_frame(
                &mut Timed {
                    stream: &mut *stream,
                    deadline: &deadline,
                },
                CONTROL_FRAME_LIMIT,
                &mut || {},
            )
            .map_err(|e| self.read_failure(to, e))?;
            on_auth_answer(answer).map_err(|failure| self.failed(to, failure))?;
        }
        Ok(session)
    }

    /// A handshake read that failed: a closed or timed-out connection is
    /// unreachable (a server that refuses says so with REFUSE first), an
    /// unreadable answer an authentication failure.
    fn read_failure(&self, to: &PeerId, err: FrameError) -> TransportError {
        match err {
            FrameError::Eof | FrameError::Io(_) => TransportError::Unreachable {
                peer: to.to_string(),
                reason: format!("the handshake did not complete: {err}"),
            },
            // Not a protocol version 2 answer (a TLS alert to a plain
            // client, garbage): the peer does not speak this protocol.
            other => {
                Counters::bump(&self.shared.counters.failed_outgoing_handshakes);
                TransportError::Unreachable {
                    peer: to.to_string(),
                    reason: format!(
                        "the peer does not speak transport protocol version 2: {other}"
                    ),
                }
            }
        }
    }

    fn failed(&self, to: &PeerId, failure: HandshakeFailure) -> TransportError {
        Counters::bump(&self.shared.counters.failed_outgoing_handshakes);
        let peer = to.to_string();
        match failure {
            HandshakeFailure::WrongPeer(_) | HandshakeFailure::Unexpected(_) => {
                TransportError::Protocol {
                    peer,
                    reason: failure.to_string(),
                }
            }
            HandshakeFailure::Refused(_)
            | HandshakeFailure::ModeMismatch
            | HandshakeFailure::Authentication(_)
            | HandshakeFailure::Local(_) => TransportError::Authentication {
                peer,
                reason: failure.to_string(),
            },
        }
    }

    /// Whether this transport may open a connection to `address` at all.
    ///
    /// The dial decides about TLS from the transport, never from the
    /// peer's record alone. Registration refuses a record that does not
    /// match the transport ([`TcpTransport::add_peer`]); should one exist
    /// all the same, nothing is sent: a TLS transport never falls back to
    /// plain TCP, a transport without TLS never talks to a peer that is
    /// registered with a TLS name, and the client-certificate mode never
    /// runs without TLS.
    fn check_dial(&self, to: &PeerId, address: &super::PeerAddress) -> Result<(), TransportError> {
        match (self.shared.uses_tls(), address.server_name.is_some()) {
            (true, false) => Err(TransportError::Configuration(format!(
                "no TLS server name is registered for peer {to}; a TLS transport does not connect in plain text"
            ))),
            (false, true) => Err(TransportError::Configuration(format!(
                "peer {to} is registered with a TLS name, but this transport has no TLS"
            ))),
            (false, false) if self.shared.mode == AuthenticationMode::TlsClientCertificates => {
                Err(TransportError::Configuration(
                    "the TLS client-certificate mode needs TLS".to_string(),
                ))
            }
            _ => Ok(()),
        }
    }

    /// The stream the handshake runs on: TLS on a TLS transport, plain TCP
    /// on one without. Fails closed on its own ([`Self::check_dial`]).
    fn wrap_client(
        &self,
        tcp: TcpStream,
        to: &PeerId,
        address: &super::PeerAddress,
    ) -> Result<Stream, TransportError> {
        self.check_dial(to, address)?;
        #[cfg(feature = "transport-tls")]
        if let Some(tls) = &self.shared.tls {
            let Some(name) = &address.server_name else {
                return Err(TransportError::Configuration(format!(
                    "no TLS server name is registered for peer {to}"
                )));
            };
            let server_name = legalis_net::rustls::pki_types::ServerName::try_from(name.clone())
                .map_err(|e| TransportError::Configuration(format!("server name {name}: {e}")))?;
            let connection = legalis_net::rustls::ClientConnection::new(
                std::sync::Arc::clone(&tls.client),
                server_name,
            )
            .map_err(|e| TransportError::Unreachable {
                peer: to.to_string(),
                reason: e.to_string(),
            })?;
            return Ok(Stream::TlsClient(Box::new(
                legalis_net::rustls::StreamOwned::new(connection, tcp),
            )));
        }
        Ok(Stream::Plain(tcp))
    }

    pub(super) fn exchange(&self, to: &PeerId, pooled: &mut Pooled, payload: &[u8]) -> Exchange {
        let config = &self.shared.config;
        let unknown = |reason: String| {
            Exchange::Drop(TransportError::OutcomeUnknown {
                peer: to.to_string(),
                reason,
            })
        };
        if let Err(err) = pooled
            .stream
            .tcp()
            .set_write_timeout(Some(config.io_timeout))
        {
            return Exchange::Drop(TransportError::Unreachable {
                peer: to.to_string(),
                reason: err.to_string(),
            });
        }
        let (seq, signature) = match pooled.session.seal(payload) {
            Ok(sealed) => sealed,
            // Nothing was written.
            Err(reason) => {
                return Exchange::Drop(TransportError::Authentication {
                    peer: to.to_string(),
                    reason: format!("the message could not be signed: {reason}"),
                });
            }
        };
        if let Err(err) = write_data(&mut pooled.stream, seq, &signature, payload) {
            return unknown(format!("sending failed: {err}"));
        }
        let deadline = Cell::new(Instant::now() + config.ack_timeout);
        let reply = match read_frame(
            &mut Timed {
                stream: &mut pooled.stream,
                deadline: &deadline,
            },
            CONTROL_FRAME_LIMIT,
            &mut || {},
        ) {
            Ok(reply) => reply,
            Err(err) => return unknown(format!("no acknowledgement: {err}")),
        };
        match pooled.session.check_reply(seq, &reply) {
            ReplyVerdict::Delivered => Exchange::Delivered,
            ReplyVerdict::Refused(NackReason::InboxFull) => {
                Exchange::Keep(TransportError::InboxFull {
                    peer: to.to_string(),
                })
            }
            ReplyVerdict::Refused(NackReason::TooLarge) => {
                Exchange::Drop(TransportError::Rejected {
                    peer: to.to_string(),
                    reason: "message larger than the peer accepts".to_string(),
                })
            }
            ReplyVerdict::Refused(NackReason::Closing) => {
                Exchange::Drop(TransportError::Rejected {
                    peer: to.to_string(),
                    reason: "peer is shutting down".to_string(),
                })
            }
            ReplyVerdict::Invalid(reason) => {
                Counters::bump(&self.shared.counters.rejected_acknowledgements);
                unknown(reason)
            }
        }
    }
}
