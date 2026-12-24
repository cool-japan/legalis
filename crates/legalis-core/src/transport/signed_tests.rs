//! Signed mode over real sockets: wrong and missing keys, a man in the
//! middle that records, replays, flips bits and forges acknowledgements,
//! downgrades, key replacement, and hostile peers at every handshake step.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use legalis_crypto::sign::SigningKey;

use super::*;
use crate::transport::auth::{
    CONTEXT_ACK, ClientCredentials, ClientHello, handshake_digest, reply_digest, sign,
};
use crate::transport::frame::{self, Frame};
use crate::transport::test_support::{introduce, key, loopback, quick, signed_node};
use crate::transport::{AuthenticationMode, Transport, TransportError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn peer(name: &str) -> Result<PeerId, TransportError> {
    PeerId::new(name)
}

fn is_auth_error(result: &Result<(), TransportError>) -> bool {
    matches!(result, Err(TransportError::Authentication { .. }))
}

/// A node bound with a key the test keeps.
fn node_with_key(
    name: &str,
    config: TcpConfig,
) -> Result<(TcpTransport, Arc<SigningKey>), Box<dyn std::error::Error>> {
    let key = Arc::new(key()?);
    let transport = TcpTransport::bind(
        peer(name)?,
        loopback(),
        config,
        PeerAuthentication::signed(Arc::clone(&key) as Arc<dyn legalis_crypto::sign::Signer>),
    )?;
    Ok((transport, key))
}

fn read_raw_frame(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header)?;
    let length = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
    if length > (1 << 21) {
        return Err(std::io::Error::other("frame too long for the proxy"));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let mut out = header.to_vec();
    out.extend_from_slice(&body);
    Ok(out)
}

fn decode_raw(bytes: &[u8]) -> Option<Frame> {
    bytes.get(4..).and_then(|body| frame::decode(body).ok())
}

/// What a proxy does with one frame: frames to pass on, and frames to send
/// back to where it came from.
#[derive(Default)]
struct Action {
    forward: Vec<Vec<u8>>,
    reply: Vec<Vec<u8>>,
}

impl Action {
    fn pass(bytes: Vec<u8>) -> Self {
        Self {
            forward: vec![bytes],
            reply: Vec::new(),
        }
    }
}

/// `(connection, frame index in this direction, frame bytes)`.
type Filter = Arc<dyn Fn(usize, usize, Vec<u8>) -> Action + Send + Sync>;

/// A man in the middle in front of `target`: every frame from the client
/// goes through `up`, every frame from the server through `down`.
fn proxy(target: SocketAddr, up: Filter, down: Filter) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(loopback())?;
    let address = listener.local_addr()?;
    std::thread::spawn(move || {
        for (connection, accepted) in listener.incoming().enumerate() {
            let Ok(client) = accepted else { return };
            let Ok(server) = TcpStream::connect_timeout(&target, WAIT) else {
                continue;
            };
            let pumps = [
                (client.try_clone(), server.try_clone(), Arc::clone(&up)),
                (server.try_clone(), client.try_clone(), Arc::clone(&down)),
            ];
            for (from, to, filter) in pumps {
                let (Ok(mut from), Ok(mut to)) = (from, to) else {
                    continue;
                };
                std::thread::spawn(move || {
                    let Ok(mut back) = from.try_clone() else {
                        return;
                    };
                    let mut index = 0;
                    while let Ok(bytes) = read_raw_frame(&mut from) {
                        let action = filter(connection, index, bytes);
                        index += 1;
                        for out in action.reply {
                            if back.write_all(&out).is_err() {
                                return;
                            }
                        }
                        for out in action.forward {
                            if to.write_all(&out).is_err() {
                                return;
                            }
                        }
                    }
                    from.shutdown(std::net::Shutdown::Both).ok();
                    to.shutdown(std::net::Shutdown::Both).ok();
                });
            }
        }
    });
    Ok(address)
}

fn passthrough() -> Filter {
    Arc::new(|_, _, bytes| Action::pass(bytes))
}

/// alice → (proxy) → bob, both signed, each knowing the other.
struct Mitm {
    alice: TcpTransport,
    bob: TcpTransport,
    alice_key: Arc<SigningKey>,
    bob_key: Arc<SigningKey>,
}

fn mitm(up: Filter, down: Filter) -> Result<Mitm, Box<dyn std::error::Error>> {
    let (alice, alice_key) = node_with_key("alice", quick())?;
    let (bob, bob_key) = node_with_key("bob", quick())?;
    let address = proxy(bob.local_addr(), up, down)?;
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(address),
        bob_key.public_key().clone(),
    )?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        alice_key.public_key().clone(),
    )?;
    Ok(Mitm {
        alice,
        bob,
        alice_key,
        bob_key,
    })
}

fn drain(transport: &TcpTransport) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while let Ok(envelope) = transport.recv_timeout(Duration::from_millis(300)) {
        out.push(envelope.into_payload());
    }
    out
}

#[test]
fn a_wrong_key_is_refused_in_both_directions() -> TestResult {
    let (alice, ka) = signed_node("alice", quick())?;
    let (bob, kb) = signed_node("bob", quick())?;
    introduce(&[(&alice, &ka), (&bob, &kb)])?;
    // Alice holds a wrong key for bob: bob's HELLO_ACK does not verify.
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(bob.local_addr()),
        key()?.public_key().clone(),
    )?;
    let result = alice.send(&peer("bob")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(alice.security_counters().failed_outgoing_handshakes >= 1);
    // Bob holds a wrong key for alice: her CLIENT_AUTH does not verify.
    alice.add_signed_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()), kb)?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        key()?.public_key().clone(),
    )?;
    let result = alice.send(&peer("bob")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&bob).is_empty());
    assert!(bob.security_counters().refused_handshakes >= 1);
    Ok(())
}

#[test]
fn a_name_without_a_registered_key_is_refused() -> TestResult {
    let (alice, _) = signed_node("alice", quick())?;
    let (bob, kb) = signed_node("bob", quick())?;
    // Bob has no key for alice.
    alice.add_signed_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()), kb)?;
    let result = alice.send(&peer("bob")?, b"x");
    assert!(
        matches!(&result, Err(TransportError::Authentication { reason, .. }) if reason.contains("refused")),
        "{result:?}"
    );
    assert!(drain(&bob).is_empty());
    assert_eq!(bob.security_counters().refused_handshakes, 1);
    Ok(())
}

#[test]
fn a_recorded_handshake_replayed_on_a_new_connection_delivers_nothing() -> TestResult {
    let recorded: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let record = Arc::clone(&recorded);
    let up: Filter = Arc::new(move |_, _, bytes| {
        if let Ok(mut frames) = record.lock() {
            frames.push(bytes.clone());
        }
        Action::pass(bytes)
    });
    let m = mitm(up, passthrough())?;
    m.alice.send(&peer("bob")?, b"original")?;
    assert_eq!(drain(&m.bob), vec![b"original".to_vec()]);
    let frames = recorded.lock().map_err(|_| "poisoned")?.clone();
    assert_eq!(frames.len(), 3, "HELLO, CLIENT_AUTH, DATA");
    // The attacker replays alice's frames on its own connection.
    let mut raw = TcpStream::connect_timeout(&m.bob.local_addr(), WAIT)?;
    raw.set_read_timeout(Some(WAIT))?;
    raw.write_all(&frames[0])?;
    let hello_ack = read_raw_frame(&mut raw)?;
    assert!(matches!(
        decode_raw(&hello_ack),
        Some(Frame::HelloAck { .. })
    ));
    raw.write_all(&frames[1])?;
    let answer = read_raw_frame(&mut raw);
    assert!(
        matches!(
            answer.as_deref().ok().and_then(decode_raw),
            Some(Frame::Refuse { .. })
        ),
        "{answer:?}"
    );
    let _ = raw.write_all(&frames[2]);
    assert!(drain(&m.bob).is_empty());
    assert!(m.bob.security_counters().refused_handshakes >= 1);
    Ok(())
}

#[test]
fn a_data_frame_replayed_on_the_same_connection_is_delivered_once() -> TestResult {
    // Frame 2 from the client on connection 0 is DATA: send it twice.
    let up: Filter = Arc::new(|connection, index, bytes| {
        if connection == 0 && index == 2 {
            Action {
                forward: vec![bytes.clone(), bytes],
                reply: Vec::new(),
            }
        } else {
            Action::pass(bytes)
        }
    });
    let m = mitm(up, passthrough())?;
    m.alice.send(&peer("bob")?, b"pay once")?;
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(drain(&m.bob), vec![b"pay once".to_vec()]);
    assert_eq!(m.bob.security_counters().rejected_frames, 1);
    // Bob closed that connection; alice notices and reconnects.
    m.alice.send(&peer("bob")?, b"next")?;
    assert_eq!(drain(&m.bob), vec![b"next".to_vec()]);
    Ok(())
}

#[test]
fn a_data_frame_replayed_on_another_connection_is_refused() -> TestResult {
    let recorded: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
    let record = Arc::clone(&recorded);
    let up: Filter = Arc::new(move |connection, index, bytes| {
        if index != 2 {
            return Action::pass(bytes);
        }
        match (connection, record.lock()) {
            (0, Ok(mut slot)) => {
                *slot = Some(bytes.clone());
                Action::pass(bytes)
            }
            // On the next connection, alice's DATA is swapped for the
            // recorded one (also sequence 1).
            (_, Ok(slot)) => Action::pass(slot.clone().unwrap_or(bytes)),
            (_, Err(_)) => Action::pass(bytes),
        }
    });
    let m = mitm(up, passthrough())?;
    m.alice.send(&peer("bob")?, b"one")?;
    assert_eq!(drain(&m.bob), vec![b"one".to_vec()]);
    // Re-registering bob closes alice's pooled connection.
    m.alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(proxy_address_of(&m)?),
        m.bob_key.public_key().clone(),
    )?;
    let result = m.alice.send(&peer("bob")?, b"two");
    assert!(
        matches!(result, Err(TransportError::OutcomeUnknown { .. })),
        "{result:?}"
    );
    assert!(drain(&m.bob).is_empty());
    assert_eq!(m.bob.security_counters().rejected_frames, 1);
    Ok(())
}

fn proxy_address_of(m: &Mitm) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    let peers = lock(&m.alice.shared.peers);
    Ok(peers.get(&peer("bob")?).ok_or("bob")?.address.addr())
}

/// A hand-driven client with alice's real key: completes the handshake,
/// then hands the socket and session to the test.
fn raw_signed_client(
    bob: &TcpTransport,
    alice_key: &Arc<SigningKey>,
    bob_public: &legalis_crypto::sign::PublicKey,
) -> Result<(TcpStream, crate::transport::auth::ClientSession), Box<dyn std::error::Error>> {
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    raw.set_read_timeout(Some(WAIT))?;
    let hello = ClientHello::new(AuthenticationMode::Signed, peer("alice")?, peer("bob")?)
        .map_err(|e| e.to_string())?;
    raw.write_all(&frame::encode(&hello.frame())?)?;
    let ack = decode_raw(&read_raw_frame(&mut raw)?).ok_or("no HELLO_ACK")?;
    let credentials = ClientCredentials::Signed {
        signer: Arc::clone(alice_key) as Arc<dyn legalis_crypto::sign::Signer>,
        server_key: bob_public.clone(),
    };
    let (session, auth) = hello
        .on_hello_ack(ack, &credentials)
        .map_err(|e| e.to_string())?;
    raw.write_all(&frame::encode(&auth.ok_or("no CLIENT_AUTH")?)?)?;
    let ok = decode_raw(&read_raw_frame(&mut raw)?);
    assert_eq!(ok, Some(Frame::AuthOk));
    Ok((raw, session))
}

#[test]
fn frames_out_of_order_close_the_connection() -> TestResult {
    let (alice, alice_key) = node_with_key("alice", quick())?;
    let (bob, bob_key) = node_with_key("bob", quick())?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        alice_key.public_key().clone(),
    )?;
    let (mut raw, mut session) = raw_signed_client(&bob, &alice_key, bob_key.public_key())?;
    let (s1, sig1) = session.seal(b"first")?;
    let (s2, sig2) = session.seal(b"second")?;
    // Frame 2 first.
    let mut out = Vec::new();
    frame::write_data(&mut out, s2, &sig2, b"second")?;
    raw.write_all(&out)?;
    assert!(read_raw_frame(&mut raw).is_err(), "bob answered frame 2");
    let _ = (s1, sig1);
    assert!(drain(&bob).is_empty());
    assert_eq!(bob.security_counters().rejected_frames, 1);
    Ok(())
}

#[test]
fn flipped_bits_on_the_path_never_deliver_or_confirm() -> TestResult {
    // A bit of the DATA payload (client frame 2).
    let up: Filter = Arc::new(|_, index, mut bytes| {
        if index == 2
            && let Some(last) = bytes.last_mut()
        {
            *last ^= 0x10;
        }
        Action::pass(bytes)
    });
    let m = mitm(up, passthrough())?;
    let result = m.alice.send(&peer("bob")?, b"amount: 100");
    assert!(
        matches!(result, Err(TransportError::OutcomeUnknown { .. })),
        "{result:?}"
    );
    assert!(drain(&m.bob).is_empty());
    assert_eq!(m.bob.security_counters().rejected_frames, 1);

    // A bit of each byte position of the HELLO_ACK, sampled: every one
    // fails the handshake.
    for position in [4usize, 6, 9, 20, 60, 100, 1000, 3000] {
        let down: Filter = Arc::new(move |_, index, mut bytes| {
            if index == 0
                && let Some(byte) = bytes.get_mut(position)
            {
                *byte ^= 1 << (position % 8);
            }
            Action::pass(bytes)
        });
        let m = mitm(passthrough(), down)?;
        let result = m.alice.send(&peer("bob")?, b"x");
        assert!(
            matches!(
                result,
                Err(TransportError::Authentication { .. }
                    | TransportError::Protocol { .. }
                    | TransportError::Unreachable { .. })
            ),
            "position {position}: {result:?}"
        );
        assert!(drain(&m.bob).is_empty(), "position {position}");
    }

    // A bit of the ACK (server frame 2): bob has the message, alice must
    // not claim it was delivered.
    let down: Filter = Arc::new(|_, index, mut bytes| {
        if index == 2
            && let Some(last) = bytes.last_mut()
        {
            *last ^= 0x01;
        }
        Action::pass(bytes)
    });
    let m = mitm(passthrough(), down)?;
    let result = m.alice.send(&peer("bob")?, b"x");
    assert!(
        matches!(result, Err(TransportError::OutcomeUnknown { .. })),
        "{result:?}"
    );
    assert_eq!(drain(&m.bob), vec![b"x".to_vec()]);
    assert_eq!(m.alice.security_counters().rejected_acknowledgements, 1);
    Ok(())
}

#[test]
fn a_forged_ack_from_a_fake_recipient_is_not_a_delivery() -> TestResult {
    // The man in the middle watches the handshake, computes H (it is
    // public), swallows the DATA frame and answers with an ACK signed by
    // its own key.
    let mallory = Arc::new(key()?);
    let seen: Arc<Mutex<(Option<Frame>, Option<Frame>)>> = Arc::default();
    let up_seen = Arc::clone(&seen);
    let up: Filter = Arc::new(move |_, index, bytes| {
        let Ok(mut seen) = up_seen.lock() else {
            return Action::pass(bytes);
        };
        match index {
            0 => {
                seen.0 = decode_raw(&bytes);
                Action::pass(bytes)
            }
            2 => {
                let (
                    Some(Frame::Hello {
                        peer: client,
                        nonce: cn,
                        ..
                    }),
                    Some(Frame::HelloAck {
                        peer: server,
                        nonce: sn,
                        ..
                    }),
                ) = (&seen.0, &seen.1)
                else {
                    return Action::default();
                };
                let Some(Frame::Data { seq, .. }) = decode_raw(&bytes) else {
                    return Action::default();
                };
                let forged = handshake_digest(AuthenticationMode::Signed, client, server, cn, sn)
                    .and_then(|h| reply_digest(&h, seq, None))
                    .and_then(|d| sign(&*mallory, CONTEXT_ACK, &d))
                    .ok()
                    .and_then(|signature| frame::encode(&Frame::Ack { seq, signature }).ok());
                Action {
                    forward: Vec::new(),
                    reply: forged.into_iter().collect(),
                }
            }
            _ => Action::pass(bytes),
        }
    });
    let down_seen = Arc::clone(&seen);
    let down: Filter = Arc::new(move |_, index, bytes| {
        if index == 0
            && let Ok(mut seen) = down_seen.lock()
        {
            seen.1 = decode_raw(&bytes);
        }
        Action::pass(bytes)
    });
    let m = mitm(up, down)?;
    let result = m.alice.send(&peer("bob")?, b"transfer");
    assert!(
        matches!(result, Err(TransportError::OutcomeUnknown { .. })),
        "{result:?}"
    );
    assert!(drain(&m.bob).is_empty());
    let _ = &m.alice_key;
    Ok(())
}

#[test]
fn downgrades_are_refused_in_both_directions() -> TestResult {
    let (signed, ks) = signed_node("signed", quick())?;
    let open = TcpTransport::bind(
        peer("open")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    // A signed node does not talk to an unauthenticated one...
    signed.add_signed_peer(
        peer("open")?,
        PeerAddress::plain(open.local_addr()),
        key()?.public_key().clone(),
    )?;
    let result = signed.send(&peer("open")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&open).is_empty());
    // ...nor accepts one.
    open.add_peer(peer("signed")?, PeerAddress::plain(signed.local_addr()))?;
    let result = open.send(&peer("signed")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&signed).is_empty());
    assert!(signed.security_counters().refused_handshakes >= 1);
    let _ = ks;

    // A man in the middle that rewrites bob's HELLO_ACK to the
    // unauthenticated mode and strips the signature.
    let down: Filter = Arc::new(|_, index, bytes| {
        if index != 0 {
            return Action::pass(bytes);
        }
        match decode_raw(&bytes) {
            Some(Frame::HelloAck { peer, nonce, .. }) => {
                let stripped = Frame::HelloAck {
                    peer,
                    mode: AuthenticationMode::Unauthenticated.code(),
                    nonce,
                    signature: Vec::new(),
                };
                Action::pass(frame::encode(&stripped).unwrap_or(bytes))
            }
            _ => Action::pass(bytes),
        }
    });
    let m = mitm(passthrough(), down)?;
    let result = m.alice.send(&peer("bob")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    // And one that rewrites alice's HELLO to the unauthenticated mode.
    let up: Filter = Arc::new(|_, index, bytes| {
        if index != 0 {
            return Action::pass(bytes);
        }
        match decode_raw(&bytes) {
            Some(Frame::Hello { peer, nonce, .. }) => {
                let rewritten = Frame::Hello {
                    mode: AuthenticationMode::Unauthenticated.code(),
                    peer,
                    nonce,
                };
                Action::pass(frame::encode(&rewritten).unwrap_or(bytes))
            }
            _ => Action::pass(bytes),
        }
    });
    let m = mitm(up, passthrough())?;
    let result = m.alice.send(&peer("bob")?, b"x");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&m.bob).is_empty());
    Ok(())
}

#[test]
fn replacing_or_removing_a_key_closes_pooled_and_incoming_connections() -> TestResult {
    let (alice, alice_key) = node_with_key("alice", quick())?;
    let (bob, bob_key) = node_with_key("bob", quick())?;
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(bob.local_addr()),
        bob_key.public_key().clone(),
    )?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        alice_key.public_key().clone(),
    )?;
    alice.send(&peer("bob")?, b"pooled")?;
    assert_eq!(drain(&bob).len(), 1);

    // Bob replaces alice's key: his side of the pooled connection closes,
    // and the next connection fails her handshake.
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        key()?.public_key().clone(),
    )?;
    std::thread::sleep(Duration::from_millis(200));
    let result = alice.send(&peer("bob")?, b"after bob replaced the key");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&bob).is_empty());

    // Restore, then alice replaces bob's key with a wrong one: her pooled
    // connection is closed and the new handshake fails.
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        alice_key.public_key().clone(),
    )?;
    alice.send(&peer("bob")?, b"again")?;
    assert_eq!(drain(&bob).len(), 1);
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(bob.local_addr()),
        key()?.public_key().clone(),
    )?;
    let result = alice.send(&peer("bob")?, b"after alice replaced the key");
    assert!(is_auth_error(&result), "{result:?}");

    // Removing a peer closes its connections too.
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(bob.local_addr()),
        bob_key.public_key().clone(),
    )?;
    alice.send(&peer("bob")?, b"third")?;
    assert_eq!(drain(&bob).len(), 1);
    bob.remove_peer(&peer("alice")?);
    std::thread::sleep(Duration::from_millis(200));
    let result = alice.send(&peer("bob")?, b"after removal");
    assert!(is_auth_error(&result), "{result:?}");
    assert!(drain(&bob).is_empty());
    Ok(())
}

fn hostile_config() -> TcpConfig {
    TcpConfig {
        io_timeout: Duration::from_millis(600),
        ack_timeout: Duration::from_millis(600),
        connect_timeout: Duration::from_secs(2),
        max_connections: 2,
        ..TcpConfig::default()
    }
}

/// Reads until the server closes; the time it took.
fn time_to_close(raw: &mut TcpStream) -> Duration {
    let started = Instant::now();
    let mut sink = Vec::new();
    raw.set_read_timeout(Some(WAIT)).ok();
    let _ = raw.read_to_end(&mut sink);
    started.elapsed()
}

#[test]
fn hostile_clients_are_cut_off_at_every_handshake_step() -> TestResult {
    let (alice, alice_key) = node_with_key("alice", quick())?;
    let (bob, bob_key) = node_with_key("bob", hostile_config())?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::plain(alice.local_addr()),
        alice_key.public_key().clone(),
    )?;
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::plain(bob.local_addr()),
        bob_key.public_key().clone(),
    )?;
    let limit = Duration::from_secs(3);
    // Silent before HELLO.
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    assert!(time_to_close(&mut raw) < limit);
    // Garbage instead of HELLO.
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    raw.write_all(&[0, 0, 0, 9, 0xEE, 1, 2, 3, 4, 5, 6, 7, 8])?;
    assert!(time_to_close(&mut raw) < limit);
    // A HELLO trickled one byte at a time: the deadline, not a per-read
    // timeout, ends it.
    let hello = ClientHello::new(AuthenticationMode::Signed, peer("alice")?, peer("bob")?)
        .map_err(|e| e.to_string())?;
    let bytes = frame::encode(&hello.frame())?;
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    let started = Instant::now();
    for byte in &bytes {
        if raw.write_all(&[*byte]).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        if started.elapsed() > limit {
            break;
        }
    }
    assert!(started.elapsed() < limit + Duration::from_secs(1));
    let mut probe = [0u8; 1];
    // macOS refuses socket options on a connection the peer already reset.
    raw.set_read_timeout(Some(WAIT)).ok();
    assert!(matches!(raw.read(&mut probe), Ok(0) | Err(_)));
    // A valid HELLO, then silence instead of CLIENT_AUTH.
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    raw.write_all(&bytes)?;
    assert!(time_to_close(&mut raw) < limit);
    // A valid HELLO, then garbage instead of CLIENT_AUTH.
    let mut raw = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    raw.set_read_timeout(Some(WAIT))?;
    raw.write_all(&bytes)?;
    let _ = read_raw_frame(&mut raw)?;
    raw.write_all(&[0, 0, 0, 3, 7, 0xFF, 0xFF])?;
    let refused = read_raw_frame(&mut raw);
    assert!(matches!(
        refused.as_deref().ok().and_then(decode_raw),
        Some(Frame::Refuse { .. }) | None
    ));
    assert!(drain(&bob).is_empty());
    assert!(bob.security_counters().refused_handshakes >= 5);

    // The connection limit still bounds the work: two stalled connections
    // hold both slots, a third is closed at once; after the deadline the
    // slots are free again.
    let stalled: Vec<TcpStream> = (0..2)
        .filter_map(|_| TcpStream::connect_timeout(&bob.local_addr(), WAIT).ok())
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    let mut third = TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    assert!(time_to_close(&mut third) < Duration::from_millis(500));
    assert!(bob.security_counters().over_connection_limit >= 1);
    std::thread::sleep(Duration::from_millis(900));
    drop(stalled);
    alice.send(&peer("bob")?, b"still serving")?;
    assert_eq!(drain(&bob), vec![b"still serving".to_vec()]);
    Ok(())
}

/// A fake server that runs `script` on each accepted connection.
fn fake_server(script: impl Fn(TcpStream) + Send + Sync + 'static) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(loopback())?;
    let address = listener.local_addr()?;
    let script = Arc::new(script);
    std::thread::spawn(move || {
        for accepted in listener.incoming() {
            let Ok(stream) = accepted else { return };
            let script = Arc::clone(&script);
            std::thread::spawn(move || script(stream));
        }
    });
    Ok(address)
}

type Script = Box<dyn Fn(TcpStream) + Send + Sync>;

#[test]
fn hostile_servers_cannot_hang_or_fool_the_client() -> TestResult {
    let (alice, _) = node_with_key("alice", hostile_config())?;
    let bob_public = key()?.public_key().clone();
    let limit = Duration::from_secs(3);
    let scripts: Vec<(&str, Script)> = vec![
        (
            "silent",
            Box::new(|stream| {
                std::thread::sleep(Duration::from_secs(4));
                drop(stream);
            }),
        ),
        (
            "garbage",
            Box::new(|mut stream| {
                let _ = read_raw_frame(&mut stream);
                let _ = stream.write_all(&[0, 0, 0, 5, 0xAB, 0xCD, 0xEF, 0x01, 0x02]);
                std::thread::sleep(Duration::from_secs(1));
            }),
        ),
        (
            "unsigned answer",
            Box::new(|mut stream| {
                let _ = read_raw_frame(&mut stream);
                let ack = Frame::HelloAck {
                    peer: PeerId::new("bob").unwrap_or_else(|_| unreachable!("valid")),
                    mode: AuthenticationMode::Signed.code(),
                    nonce: [0; crate::transport::auth::NONCE_LEN],
                    signature: vec![0; 200],
                };
                if let Ok(bytes) = frame::encode(&ack) {
                    let _ = stream.write_all(&bytes);
                }
                std::thread::sleep(Duration::from_secs(1));
            }),
        ),
        (
            "trickle",
            Box::new(|mut stream| {
                let _ = read_raw_frame(&mut stream);
                for byte in [0u8, 0, 0, 40, 2, 3, b'b', b'o', b'b'] {
                    if stream.write_all(&[byte]).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            }),
        ),
        (
            "huge",
            Box::new(|mut stream| {
                let _ = read_raw_frame(&mut stream);
                let _ = stream.write_all(&[0xFF, 0xFF, 0xFF, 0xFF, 2]);
                std::thread::sleep(Duration::from_secs(1));
            }),
        ),
    ];
    for (name, script) in scripts {
        let address = fake_server(script)?;
        alice.add_signed_peer(
            peer("bob")?,
            PeerAddress::plain(address),
            bob_public.clone(),
        )?;
        let started = Instant::now();
        let result = alice.send(&peer("bob")?, b"x");
        assert!(started.elapsed() < limit, "{name}: {:?}", started.elapsed());
        assert!(
            matches!(
                result,
                Err(TransportError::Unreachable { .. }
                    | TransportError::Authentication { .. }
                    | TransportError::Protocol { .. })
            ),
            "{name}: {result:?}"
        );
    }
    Ok(())
}
