//! The accepting side: the accept loop, the server handshake and the DATA
//! loop of an incoming connection.

use std::cell::Cell;
use std::io;
use std::io::Read;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::TrySendError;
use std::thread;
use std::time::{Duration, Instant};

use super::super::auth::{ServerCredentials, ServerSession, on_hello};
use super::super::frame::{
    CONTROL_FRAME_LIMIT, DATA_HEADER, Frame, FrameError, HELLO_LIMIT, NackReason, RefuseReason,
    read_frame, write_frame,
};
use super::{Counters, Live, Shared, Stream, Timed, lock};
use crate::transport::{AuthenticationMode, Envelope, PeerAuthentication};

pub(super) fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    loop {
        let accepted = listener.accept();
        if shared.shutdown.load(Ordering::SeqCst) {
            return;
        }
        match accepted {
            Ok((tcp, _)) => {
                if shared.active.fetch_add(1, Ordering::SeqCst) >= shared.config.max_connections {
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                    Counters::bump(&shared.counters.over_connection_limit);
                    // Over the limit: refuse by closing.
                    tcp.shutdown(Shutdown::Both).ok();
                    continue;
                }
                let worker = Arc::clone(shared);
                let spawned = thread::Builder::new()
                    .name("legalis-transport-conn".to_string())
                    .spawn(move || {
                        serve(tcp, &worker);
                        worker.active.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    // The closure (and the socket) was dropped unrun.
                    shared.active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            // Transient accept failures (descriptor exhaustion, aborted
            // handshakes): back off briefly instead of spinning.
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Removes a served connection from the live set when it ends.
struct LiveGuard<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for LiveGuard<'_> {
    fn drop(&mut self) {
        lock(&self.shared.live).remove(&self.id);
    }
}

fn wrap_server(tcp: TcpStream, shared: &Shared) -> Option<Stream> {
    #[cfg(feature = "transport-tls")]
    if let Some(tls) = &shared.tls {
        let connection =
            legalis_net::rustls::ServerConnection::new(Arc::clone(&tls.server)).ok()?;
        return Some(Stream::TlsServer(Box::new(
            legalis_net::rustls::StreamOwned::new(connection, tcp),
        )));
    }
    let _ = shared;
    Some(Stream::Plain(tcp))
}

/// The end-entity certificate the TLS client presented, if any.
#[cfg(feature = "transport-tls")]
fn client_certificate(stream: &Stream) -> Option<Vec<u8>> {
    match stream {
        Stream::TlsServer(tls) => tls
            .conn
            .peer_certificates()
            .and_then(|chain| chain.first())
            .map(|cert| cert.as_ref().to_vec()),
        _ => None,
    }
}

/// The credentials for the name a HELLO announced and the generation of
/// its registration, or why it is refused.
fn credentials_for(
    shared: &Shared,
    stream: &Stream,
    peer: &crate::transport::PeerId,
) -> Result<(ServerCredentials, Option<u64>), RefuseReason> {
    let entry = lock(&shared.peers).get(peer).cloned();
    match (&shared.auth, entry) {
        (PeerAuthentication::Unauthenticated, _) => Ok((ServerCredentials::Unsigned, None)),
        (_, None) => Err(RefuseReason::UnknownPeer),
        (PeerAuthentication::Signed(signer), Some(entry)) => {
            let key = entry.key.ok_or(RefuseReason::UnknownPeer)?;
            Ok((
                ServerCredentials::Signed {
                    signer: Arc::clone(signer),
                    client_key: key,
                },
                Some(entry.generation),
            ))
        }
        (PeerAuthentication::TlsClientCertificates, Some(entry)) => {
            let name = entry
                .address
                .server_name()
                .ok_or(RefuseReason::UnknownPeer)?;
            #[cfg(feature = "transport-tls")]
            {
                let certificate =
                    client_certificate(stream).ok_or(RefuseReason::AuthenticationFailed)?;
                super::super::tls_identity::certificate_valid_for(&certificate, name)
                    .map_err(|_| RefuseReason::AuthenticationFailed)?;
                Ok((ServerCredentials::Unsigned, Some(entry.generation)))
            }
            #[cfg(not(feature = "transport-tls"))]
            {
                let _ = (name, stream);
                Err(RefuseReason::AuthenticationFailed)
            }
        }
    }
}

/// Refuses a handshake: REFUSE (best effort, unsigned) and a count.
fn refuse(shared: &Shared, stream: &mut Stream, reason: RefuseReason) {
    Counters::bump(&shared.counters.refused_handshakes);
    write_frame(stream, &Frame::Refuse { reason }).ok();
}

/// Runs the server handshake within one deadline. `None`: refused (and
/// counted).
fn handshake(shared: &Shared, stream: &mut Stream, id: u64) -> Option<ServerSession> {
    let deadline = Cell::new(Instant::now() + shared.config.io_timeout);
    let hello = read_frame(
        &mut Timed {
            stream: &mut *stream,
            deadline: &deadline,
        },
        HELLO_LIMIT,
        &mut || {},
    );
    let hello = match hello {
        Ok(hello) => hello,
        Err(FrameError::Version(_)) => {
            refuse(shared, stream, RefuseReason::Version);
            return None;
        }
        Err(_) => {
            if !shared.shutdown.load(Ordering::SeqCst) {
                Counters::bump(&shared.counters.refused_handshakes);
            }
            return None;
        }
    };
    let mut generation = None;
    let outcome = on_hello(hello, shared.mode, &shared.local, |peer| {
        let (credentials, registered) = credentials_for(shared, stream, peer)?;
        generation = registered;
        Ok(credentials)
    });
    let (pending, answer) = match outcome {
        Ok(accepted) => accepted,
        Err((reason, _)) => {
            refuse(shared, stream, reason);
            return None;
        }
    };
    if write_frame(stream, &answer).is_err() {
        Counters::bump(&shared.counters.refused_handshakes);
        return None;
    }
    let session = if pending.awaits_client_auth() {
        let frame = read_frame(
            &mut Timed {
                stream: &mut *stream,
                deadline: &deadline,
            },
            CONTROL_FRAME_LIMIT,
            &mut || {},
        );
        let verified = frame
            .ok()
            .and_then(|frame| pending.on_client_auth(frame).ok());
        match verified {
            Some(session) => session,
            None => {
                refuse(shared, stream, RefuseReason::AuthenticationFailed);
                return None;
            }
        }
    } else {
        match pending.established() {
            Ok(session) => session,
            Err(_) => {
                refuse(shared, stream, RefuseReason::AuthenticationFailed);
                return None;
            }
        }
    };
    if shared.mode.authenticates() {
        // The registration the handshake used must still be current; then
        // the connection is recorded under the peer, so that removing or
        // replacing the peer closes it (both under the `peers` lock).
        let peers = lock(&shared.peers);
        let current = peers.get(session.peer()).map(|e| e.generation);
        if current.is_none() || current != generation {
            drop(peers);
            refuse(shared, stream, RefuseReason::UnknownPeer);
            return None;
        }
        if let Some(live) = lock(&shared.live).get_mut(&id) {
            live.peer = Some(session.peer().clone());
        }
    }
    if shared.mode == AuthenticationMode::Signed && write_frame(stream, &Frame::AuthOk).is_err() {
        return None;
    }
    Some(session)
}

pub(super) fn serve(tcp: TcpStream, shared: &Shared) {
    let id = shared.next_connection.fetch_add(1, Ordering::SeqCst);
    // Without a handle in the live set the connection could not be closed
    // when its peer is removed: refuse to serve it.
    let Ok(clone) = tcp.try_clone() else {
        return;
    };
    lock(&shared.live).insert(
        id,
        Live {
            tcp: clone,
            peer: None,
        },
    );
    let _guard = LiveGuard { shared, id };
    if shared.shutdown.load(Ordering::SeqCst) {
        return;
    }
    let config = &shared.config;
    if tcp
        .set_nodelay(true)
        .and_then(|()| tcp.set_read_timeout(Some(config.io_timeout)))
        .and_then(|()| tcp.set_write_timeout(Some(config.io_timeout)))
        .is_err()
    {
        return;
    }
    let Some(mut stream) = wrap_server(tcp, shared) else {
        return;
    };
    let Some(mut session) = handshake(shared, &mut stream, id) else {
        return;
    };
    let limit = DATA_HEADER
        .saturating_add(session.data_signature_len())
        .saturating_add(config.max_payload);
    let deadline = Cell::new(Instant::now());
    loop {
        if shared.shutdown.load(Ordering::SeqCst) {
            return;
        }
        deadline.set(Instant::now() + config.idle_timeout);
        let mut switch_to_io_deadline = || deadline.set(Instant::now() + config.io_timeout);
        let read = read_frame(
            &mut Timed {
                stream: &mut stream,
                deadline: &deadline,
            },
            limit,
            &mut switch_to_io_deadline,
        );
        let reply = match read {
            Ok(Frame::Data {
                seq,
                signature,
                payload,
            }) => {
                if session.open(seq, &signature, &payload).is_err() {
                    Counters::bump(&shared.counters.rejected_frames);
                    return;
                }
                let reason = if payload.len() > config.max_payload {
                    Some(NackReason::TooLarge)
                } else if shared.shutdown.load(Ordering::SeqCst) {
                    Some(NackReason::Closing)
                } else {
                    let envelope = match session.authentication() {
                        crate::transport::SenderAuthentication::Authenticated => {
                            Envelope::authenticated(session.peer().clone(), payload)
                        }
                        crate::transport::SenderAuthentication::Claimed => {
                            Envelope::claimed(session.peer().clone(), payload)
                        }
                    };
                    match shared.inbox.try_send(envelope) {
                        Ok(()) => None,
                        Err(TrySendError::Full(_)) => Some(NackReason::InboxFull),
                        Err(TrySendError::Disconnected(_)) => Some(NackReason::Closing),
                    }
                };
                match session.reply(seq, reason) {
                    Ok(reply) => reply,
                    Err(_) => return,
                }
            }
            Err(FrameError::TooLarge { length, .. }) => {
                // The body is not read; the NACK names the frame that was
                // due, and the connection closes after it.
                let seq = session.expected_seq();
                if session.advance().is_err() {
                    return;
                }
                if let Ok(nack) = session.reply(seq, Some(NackReason::TooLarge))
                    && write_frame(&mut stream, &nack).is_ok()
                {
                    // Read and drop the announced body (bounded by its
                    // length and the I/O deadline) so that closing does not
                    // reset the connection before the sender reads the NACK.
                    switch_to_io_deadline();
                    let mut body = Timed {
                        stream: &mut stream,
                        deadline: &deadline,
                    }
                    .take(u64::try_from(length).unwrap_or(u64::MAX));
                    io::copy(&mut body, &mut io::sink()).ok();
                }
                return;
            }
            Err(FrameError::Eof | FrameError::Io(_)) => return,
            Ok(_) | Err(_) => {
                Counters::bump(&shared.counters.rejected_frames);
                return;
            }
        };
        if write_frame(&mut stream, &reply).is_err() {
            return;
        }
    }
}
