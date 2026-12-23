//! Real sockets on 127.0.0.1 with port 0; every wait has a deadline.

use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use super::*;
use crate::transport::{Transport, TransportError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

fn peer(name: &str) -> Result<PeerId, TransportError> {
    PeerId::new(name)
}

fn quick() -> TcpConfig {
    TcpConfig {
        connect_timeout: Duration::from_secs(2),
        io_timeout: Duration::from_secs(2),
        ack_timeout: Duration::from_secs(2),
        ..TcpConfig::default()
    }
}

fn pair(
    config_a: TcpConfig,
    config_b: TcpConfig,
) -> Result<(TcpTransport, TcpTransport), TransportError> {
    let a = TcpTransport::bind(peer("alice")?, loopback(), config_a)?;
    let b = TcpTransport::bind(peer("bob")?, loopback(), config_b)?;
    a.add_peer(peer("bob")?, PeerAddress::plain(b.local_addr()))?;
    b.add_peer(peer("alice")?, PeerAddress::plain(a.local_addr()))?;
    Ok((a, b))
}

#[test]
fn messages_cross_real_sockets_in_order() -> TestResult {
    let (alice, bob) = pair(quick(), quick())?;
    for i in 0..20u8 {
        alice.send(&peer("bob")?, &[i; 3])?;
    }
    for i in 0..20u8 {
        let envelope = bob.recv_timeout(WAIT)?;
        assert_eq!(envelope.from.as_str(), "alice");
        assert_eq!(envelope.payload, vec![i; 3]);
    }
    bob.send(&peer("alice")?, b"reply")?;
    assert_eq!(alice.recv_timeout(WAIT)?.payload, b"reply");
    assert!(matches!(bob.try_recv(), Ok(None)));
    assert!(matches!(
        bob.recv_timeout(Duration::from_millis(20)),
        Err(TransportError::Timeout)
    ));
    // An empty payload is a message too.
    alice.send(&peer("bob")?, b"")?;
    assert!(bob.recv_timeout(WAIT)?.payload.is_empty());
    Ok(())
}

#[test]
fn unknown_and_unreachable_peers_are_not_delivered() -> TestResult {
    let alice = TcpTransport::bind(peer("alice")?, loopback(), quick())?;
    assert!(matches!(
        alice.send(&peer("nobody")?, b"x"),
        Err(TransportError::UnknownPeer(_))
    ));
    // A port with no listener: bind one, note the port, close it.
    let closed = TcpListener::bind(loopback())?.local_addr()?;
    alice.add_peer(peer("ghost")?, PeerAddress::plain(closed))?;
    assert!(matches!(
        alice.send(&peer("ghost")?, b"x"),
        Err(TransportError::Unreachable { .. })
    ));
    Ok(())
}

#[test]
fn the_reached_peer_must_have_the_registered_name() -> TestResult {
    let (alice, bob) = pair(quick(), quick())?;
    alice.add_peer(peer("carol")?, PeerAddress::plain(bob.local_addr()))?;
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
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"one");
    alice.send(&peer("bob")?, b"three")?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"three");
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
    assert!(matches!(
        alice.send(&peer("bob")?, &[0u8; 100]),
        Err(TransportError::Rejected { .. })
    ));
    // A message within bob's limit still goes through on a new connection.
    alice.send(&peer("bob")?, &[1u8; 16])?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload, vec![1u8; 16]);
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
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"first");
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"second");
    Ok(())
}

#[test]
fn connections_beyond_the_limit_are_refused() -> TestResult {
    let one = TcpConfig {
        max_connections: 1,
        ..quick()
    };
    let bob = TcpTransport::bind(peer("bob")?, loopback(), one)?;
    let alice = TcpTransport::bind(peer("alice")?, loopback(), quick())?;
    let carol = TcpTransport::bind(peer("carol")?, loopback(), quick())?;
    alice.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
    carol.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
    alice.send(&peer("bob")?, b"a")?;
    assert!(matches!(
        carol.send(&peer("bob")?, b"c"),
        Err(TransportError::Unreachable { .. })
    ));
    // Alice's connection keeps working.
    alice.send(&peer("bob")?, b"b")?;
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"a");
    assert_eq!(bob.recv_timeout(WAIT)?.payload, b"b");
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
    let bob = std::sync::Arc::new(TcpTransport::bind(peer("bob")?, loopback(), quick())?);
    let mut senders = Vec::new();
    for name in ["s1", "s2", "s3", "s4"] {
        let sender = TcpTransport::bind(peer(name)?, loopback(), quick())?;
        sender.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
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
        *count.entry(envelope.from.as_str().to_string()).or_insert(0) += 1;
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
        TcpTransport::bind(peer("x")?, loopback(), zero),
        Err(TransportError::Configuration(_))
    ));
    let huge = TcpConfig {
        max_payload: usize::MAX,
        ..TcpConfig::default()
    };
    assert!(matches!(
        TcpTransport::bind(peer("x")?, loopback(), huge),
        Err(TransportError::Configuration(_))
    ));
    assert!(PeerId::new("").is_err());
    assert!(PeerId::new("a\nb").is_err());
    assert!(PeerId::new("x".repeat(256)).is_err());
    Ok(())
}

#[test]
fn a_peer_that_breaks_the_protocol_is_cut_off() -> TestResult {
    use std::io::{Read, Write};
    let bob = TcpTransport::bind(peer("bob")?, loopback(), quick())?;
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

#[cfg(feature = "transport-tls-tests")]
mod tls {
    use super::*;
    use legalis_net::test_util::TestPki;

    fn tls_node(
        name: &str,
        pki: &TestPki,
        trust: &TestPki,
    ) -> Result<TcpTransport, Box<dyn std::error::Error>> {
        let settings =
            TlsSettings::new(&trust.tls_options(), pki.server_config(&[TRANSPORT_ALPN])?)?;
        Ok(TcpTransport::bind_tls(
            peer(name)?,
            loopback(),
            quick(),
            settings,
        )?)
    }

    #[test]
    fn messages_cross_tls() -> TestResult {
        let pki = TestPki::generate()?;
        let alice = tls_node("alice", &pki, &pki)?;
        let bob = tls_node("bob", &pki, &pki)?;
        alice.add_peer(
            peer("bob")?,
            PeerAddress::tls(bob.local_addr(), "localhost"),
        )?;
        alice.send(&peer("bob")?, b"over tls")?;
        alice.send(&peer("bob")?, b"again")?;
        assert_eq!(bob.recv_timeout(WAIT)?.payload, b"over tls");
        assert_eq!(bob.recv_timeout(WAIT)?.payload, b"again");
        assert!(matches!(
            alice.add_peer(peer("x")?, PeerAddress::plain(bob.local_addr())),
            Err(TransportError::Configuration(_))
        ));
        Ok(())
    }

    #[test]
    fn an_untrusted_server_is_unreachable() -> TestResult {
        let pki = TestPki::generate()?;
        let other = TestPki::generate()?;
        // Alice trusts only `other`'s CA; Bob presents `pki`'s certificate.
        let alice = tls_node("alice", &pki, &other)?;
        let bob = tls_node("bob", &pki, &pki)?;
        alice.add_peer(
            peer("bob")?,
            PeerAddress::tls(bob.local_addr(), "localhost"),
        )?;
        assert!(matches!(
            alice.send(&peer("bob")?, b"x"),
            Err(TransportError::Unreachable { .. })
        ));
        assert!(matches!(bob.try_recv(), Ok(None)));
        Ok(())
    }

    #[test]
    fn a_plain_client_cannot_talk_to_a_tls_node() -> TestResult {
        let pki = TestPki::generate()?;
        let bob = tls_node("bob", &pki, &pki)?;
        let alice = TcpTransport::bind(peer("alice")?, loopback(), quick())?;
        alice.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
        assert!(matches!(
            alice.send(&peer("bob")?, b"x"),
            Err(TransportError::Unreachable { .. })
        ));
        Ok(())
    }
}
