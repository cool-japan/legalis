//! Real sockets on 127.0.0.1 with port 0; every wait has a deadline.

use std::net::TcpListener;
use std::time::Duration;

use super::*;
use crate::transport::test_support::{introduce, key, loopback, quick, signed_node, signed_pair};
use crate::transport::{SenderAuthentication, Transport, TransportError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn peer(name: &str) -> Result<PeerId, TransportError> {
    PeerId::new(name)
}

fn pair(
    config_a: TcpConfig,
    config_b: TcpConfig,
) -> Result<(TcpTransport, TcpTransport), TransportError> {
    signed_pair("alice", "bob", config_a, config_b)
}

#[test]
fn messages_cross_real_sockets_in_order() -> TestResult {
    let (alice, bob) = pair(quick(), quick())?;
    assert!(alice.authenticates_peers());
    for i in 0..20u8 {
        alice.send(&peer("bob")?, &[i; 3])?;
    }
    for i in 0..20u8 {
        let envelope = bob.recv_timeout(WAIT)?;
        assert_eq!(
            envelope.authenticated_sender().map(PeerId::as_str),
            Some("alice")
        );
        assert_eq!(envelope.payload(), [i; 3]);
    }
    bob.send(&peer("alice")?, b"reply")?;
    assert_eq!(alice.recv_timeout(WAIT)?.payload(), b"reply");
    assert!(matches!(bob.try_recv(), Ok(None)));
    assert!(matches!(
        bob.recv_timeout(Duration::from_millis(20)),
        Err(TransportError::Timeout)
    ));
    // An empty payload is a message too.
    alice.send(&peer("bob")?, b"")?;
    assert!(bob.recv_timeout(WAIT)?.payload().is_empty());
    Ok(())
}

#[test]
fn unknown_and_unreachable_peers_are_not_delivered() -> TestResult {
    let (alice, _) = signed_node("alice", quick())?;
    assert!(matches!(
        alice.send(&peer("nobody")?, b"x"),
        Err(TransportError::UnknownPeer(_))
    ));
    // A port with no listener: bind one, note the port, close it.
    let closed = TcpListener::bind(loopback())?.local_addr()?;
    alice.add_signed_peer(
        peer("ghost")?,
        PeerAddress::plain(closed),
        key()?.public_key().clone(),
    )?;
    assert!(matches!(
        alice.send(&peer("ghost")?, b"x"),
        Err(TransportError::Unreachable { .. })
    ));
    Ok(())
}

#[test]
fn the_reached_peer_must_have_the_registered_name() -> TestResult {
    let (alice, bob) = pair(quick(), quick())?;
    // Carol is registered at bob's address with carol's key.
    alice.add_signed_peer(
        peer("carol")?,
        PeerAddress::plain(bob.local_addr()),
        key()?.public_key().clone(),
    )?;
    assert!(matches!(
        alice.send(&peer("carol")?, b"x"),
        Err(TransportError::Protocol { .. })
    ));
    assert!(matches!(bob.try_recv(), Ok(None)));
    Ok(())
}

#[test]
fn a_full_inbox_refuses_and_the_connection_survives() -> TestResult {
    let small = TcpConfig {
        inbox_capacity: 1,
        ..quick()
    };
    let (alice, bob) = pair(quick(), small)?;
    alice.send(&peer("bob")?, b"one")?;
    assert!(matches!(
        alice.send(&peer("bob")?, b"two"),
        Err(TransportError::InboxFull { .. })
    ));
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"one");
    alice.send(&peer("bob")?, b"three")?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"three");
    Ok(())
}

#[test]
fn size_limits_are_enforced_on_both_sides() -> TestResult {
    let tiny = TcpConfig {
        max_payload: 16,
        ..quick()
    };
    let (alice, bob) = pair(quick(), tiny)?;
    assert!(matches!(
        bob.send(&peer("alice")?, &[0u8; 17]),
        Err(TransportError::PayloadTooLarge {
            size: 17,
            limit: 16
        })
    ));
    let refused = alice.send(&peer("bob")?, &[0u8; 100]);
    assert!(
        matches!(refused, Err(TransportError::Rejected { .. })),
        "{refused:?}"
    );
    // A message within bob's limit still goes through on a new connection.
    alice.send(&peer("bob")?, &[1u8; 16])?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), [1u8; 16]);
    Ok(())
}

#[test]
fn idle_connections_are_closed_and_replaced() -> TestResult {
    let impatient = TcpConfig {
        idle_timeout: Duration::from_millis(100),
        ..quick()
    };
    let (alice, bob) = pair(quick(), impatient)?;
    alice.send(&peer("bob")?, b"first")?;
    std::thread::sleep(Duration::from_millis(400));
    alice.send(&peer("bob")?, b"second")?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"first");
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"second");
    Ok(())
}

#[test]
fn connections_beyond_the_limit_are_refused() -> TestResult {
    let one = TcpConfig {
        max_connections: 1,
        ..quick()
    };
    let (bob, kb) = signed_node("bob", one)?;
    let (alice, ka) = signed_node("alice", quick())?;
    let (carol, kc) = signed_node("carol", quick())?;
    introduce(&[(&bob, &kb), (&alice, &ka), (&carol, &kc)])?;
    alice.send(&peer("bob")?, b"a")?;
    assert!(matches!(
        carol.send(&peer("bob")?, b"c"),
        Err(TransportError::Unreachable { .. })
    ));
    assert!(bob.security_counters().over_connection_limit >= 1);
    // Alice's connection keeps working.
    alice.send(&peer("bob")?, b"b")?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"a");
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"b");
    Ok(())
}

#[test]
fn a_dropped_transport_is_unreachable_afterwards() -> TestResult {
    let (alice, bob) = pair(quick(), quick())?;
    alice.send(&peer("bob")?, b"before")?;
    drop(bob);
    // Let the FIN of the closed connection reach alice's socket.
    std::thread::sleep(Duration::from_millis(100));
    let result = alice.send(&peer("bob")?, b"after");
    assert!(
        matches!(result, Err(TransportError::Unreachable { .. })),
        "{result:?}"
    );
    Ok(())
}

#[test]
fn concurrent_senders_all_arrive() -> TestResult {
    let (bob, kb) = signed_node("bob", quick())?;
    let bob = std::sync::Arc::new(bob);
    let mut senders = Vec::new();
    for name in ["s1", "s2", "s3", "s4"] {
        let (sender, key) = signed_node(name, quick())?;
        introduce(&[(&bob, &kb), (&sender, &key)])?;
        senders.push(sender);
    }
    std::thread::scope(|scope| {
        for sender in &senders {
            scope.spawn(move || {
                for i in 0..10u8 {
                    let sent = PeerId::new("bob").and_then(|bob| sender.send(&bob, &[i]));
                    assert!(sent.is_ok(), "{sent:?}");
                }
            });
        }
    });
    let mut count = std::collections::BTreeMap::new();
    for _ in 0..40 {
        let envelope = bob.recv_timeout(WAIT)?;
        let from = envelope
            .authenticated_sender()
            .map(|p| p.as_str().to_string())
            .ok_or("unauthenticated")?;
        *count.entry(from).or_insert(0) += 1;
    }
    assert_eq!(
        count.values().copied().collect::<Vec<i32>>(),
        [10, 10, 10, 10]
    );
    Ok(())
}

#[test]
fn invalid_configurations_are_rejected() -> TestResult {
    let zero = TcpConfig {
        io_timeout: Duration::ZERO,
        ..TcpConfig::default()
    };
    assert!(matches!(
        TcpTransport::bind(
            peer("x")?,
            loopback(),
            zero,
            PeerAuthentication::Unauthenticated
        ),
        Err(TransportError::Configuration(_))
    ));
    let huge = TcpConfig {
        max_payload: usize::MAX,
        ..TcpConfig::default()
    };
    assert!(matches!(
        TcpTransport::bind(
            peer("x")?,
            loopback(),
            huge,
            PeerAuthentication::Unauthenticated
        ),
        Err(TransportError::Configuration(_))
    ));
    // Client certificates need TLS.
    assert!(matches!(
        TcpTransport::bind(
            peer("x")?,
            loopback(),
            quick(),
            PeerAuthentication::TlsClientCertificates
        ),
        Err(TransportError::Configuration(_))
    ));
    // A signed transport takes keys, an unauthenticated one does not.
    let (signed, _) = signed_node("s", quick())?;
    assert!(matches!(
        signed.add_peer(peer("p")?, PeerAddress::plain(loopback())),
        Err(TransportError::Configuration(_))
    ));
    let open = TcpTransport::bind(
        peer("o")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    assert!(matches!(
        open.add_signed_peer(
            peer("p")?,
            PeerAddress::plain(loopback()),
            key()?.public_key().clone()
        ),
        Err(TransportError::Configuration(_))
    ));
    assert!(!open.authenticates_peers());
    assert!(PeerId::new("").is_err());
    assert!(PeerId::new("a\nb").is_err());
    assert!(PeerId::new("x".repeat(256)).is_err());
    Ok(())
}

#[test]
fn a_peer_that_breaks_the_protocol_is_cut_off() -> TestResult {
    use std::io::{Read, Write};
    let (bob, _) = signed_node("bob", quick())?;
    let mut raw = std::net::TcpStream::connect_timeout(&bob.local_addr(), WAIT)?;
    raw.set_read_timeout(Some(WAIT))?;
    // A frame header announcing 4 GiB before any HELLO.
    raw.write_all(&[0xFF, 0xFF, 0xFF, 0xFF, 1])?;
    let mut buffer = Vec::new();
    let read = raw.read_to_end(&mut buffer);
    assert!(read.is_ok() || buffer.is_empty());
    assert!(buffer.is_empty());
    assert!(matches!(bob.try_recv(), Ok(None)));
    Ok(())
}

#[test]
fn unauthenticated_mode_delivers_claimed_names_only() -> TestResult {
    let alice = TcpTransport::bind(
        peer("alice")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    let bob = TcpTransport::bind(
        peer("bob")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    alice.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
    alice.send(&peer("bob")?, b"hi")?;
    let envelope = bob.recv_timeout(WAIT)?;
    assert_eq!(envelope.authentication(), SenderAuthentication::Claimed);
    assert_eq!(envelope.authenticated_sender(), None);
    assert_eq!(envelope.claimed_sender().as_str(), "alice");
    Ok(())
}

/// Puts a record for `name` into `node` behind the registration checks
/// (which refuse a record that does not match the transport).
fn plant_record(node: &TcpTransport, name: &str, address: PeerAddress) -> TestResult {
    let generation = node.shared.next_generation.fetch_add(1, Ordering::SeqCst);
    lock(&node.shared.peers).insert(
        peer(name)?,
        PeerEntry {
            address,
            key: None,
            generation,
        },
    );
    Ok(())
}

/// Whether nothing connected to `listener`.
fn nobody_connected(listener: &TcpListener) -> Result<bool, std::io::Error> {
    listener.set_nonblocking(true)?;
    match listener.accept() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        Err(e) => Err(e),
    }
}

/// The dial decides from the transport, not from the peer's record alone:
/// a transport without TLS never talks to a peer that is registered with
/// a TLS name, not even when such a record got past registration.
#[test]
fn a_plain_transport_never_dials_a_peer_registered_for_tls() -> TestResult {
    let alice = TcpTransport::bind(
        peer("alice")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    let listener = TcpListener::bind(loopback())?;
    // Written as a literal: the constructor of a TLS address exists only
    // with the TLS feature, this rule holds without it as well.
    let address = PeerAddress {
        addr: listener.local_addr()?,
        server_name: Some("localhost".to_string()),
    };
    assert!(matches!(
        alice.add_peer(peer("bob")?, address.clone()),
        Err(TransportError::Configuration(_))
    ));
    plant_record(&alice, "bob", address)?;
    let sent = alice.send(&peer("bob")?, b"for a TLS peer only");
    assert!(
        matches!(sent, Err(TransportError::Configuration(_))),
        "{sent:?}"
    );
    assert!(nobody_connected(&listener)?);
    Ok(())
}

#[cfg(feature = "transport-tls-tests")]
#[path = "tcp_tls_tests.rs"]
mod tls;
