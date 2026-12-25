//! TLS and TLS client certificates (feature `transport-tls-tests`), against
//! legalis-net's in-process test PKI.

use std::sync::Arc;

use super::*;
use legalis_net::test_util::TestPki;

fn tls_node(
    name: &str,
    server: &TestPki,
    client: legalis_net::TlsOptions,
    authentication: PeerAuthentication,
) -> Result<TcpTransport, Box<dyn std::error::Error>> {
    let settings = TlsSettings::new(&client, server.server_config(&[TRANSPORT_ALPN])?)?;
    Ok(TcpTransport::bind_tls(
        peer(name)?,
        loopback(),
        quick(),
        settings,
        authentication,
    )?)
}

#[test]
fn signed_messages_cross_tls_authenticated() -> TestResult {
    let pki = TestPki::generate()?;
    let alice_key = key()?;
    let bob_key = key()?;
    let alice_public = alice_key.public_key().clone();
    let alice = tls_node(
        "alice",
        &pki,
        pki.tls_options(),
        PeerAuthentication::signed(Arc::new(alice_key)),
    )?;
    let bob_public = bob_key.public_key().clone();
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options(),
        PeerAuthentication::signed(Arc::new(bob_key)),
    )?;
    alice.add_signed_peer(
        peer("bob")?,
        PeerAddress::tls(bob.local_addr(), "localhost"),
        bob_public,
    )?;
    bob.add_signed_peer(
        peer("alice")?,
        PeerAddress::tls(alice.local_addr(), "localhost"),
        alice_public,
    )?;
    alice.send(&peer("bob")?, b"over tls")?;
    alice.send(&peer("bob")?, b"again")?;
    let first = bob.recv_timeout(WAIT)?;
    assert_eq!(
        first.authenticated_sender().map(PeerId::as_str),
        Some("alice")
    );
    assert_eq!(first.payload(), b"over tls");
    assert_eq!(bob.recv_timeout(WAIT)?.payload(), b"again");
    assert!(matches!(
        alice.add_signed_peer(
            peer("x")?,
            PeerAddress::plain(bob.local_addr()),
            key()?.public_key().clone()
        ),
        Err(TransportError::Configuration(_))
    ));
    Ok(())
}

#[test]
fn tls_without_client_authentication_is_claimed() -> TestResult {
    let pki = TestPki::generate()?;
    let alice = tls_node(
        "alice",
        &pki,
        pki.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    assert!(!bob.authenticates_peers());
    alice.add_peer(
        peer("bob")?,
        PeerAddress::tls(bob.local_addr(), "localhost"),
    )?;
    alice.send(&peer("bob")?, b"over tls")?;
    let envelope = bob.recv_timeout(WAIT)?;
    assert_eq!(envelope.authentication(), SenderAuthentication::Claimed);
    assert_eq!(envelope.authenticated_sender(), None);
    Ok(())
}

#[test]
fn server_options_give_the_same_transport() -> TestResult {
    let pki = TestPki::generate()?;
    let server = legalis_net::tls::TlsServerOptions::from_pem(
        pki.server_cert_pem().as_bytes(),
        pki.server_key_pem().as_bytes(),
    )?;
    let bob = TcpTransport::bind_tls(
        peer("bob")?,
        loopback(),
        quick(),
        TlsSettings::from_options(&pki.tls_options(), &server)?,
        PeerAuthentication::Unauthenticated,
    )?;
    let alice = tls_node(
        "alice",
        &pki,
        pki.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    alice.add_peer(
        peer("bob")?,
        PeerAddress::tls(bob.local_addr(), "localhost"),
    )?;
    alice.send(&peer("bob")?, b"hello")?;
    let received = bob.recv_timeout(WAIT)?;
    assert_eq!(received.payload, b"hello");
    Ok(())
}

#[test]
fn an_untrusted_server_is_unreachable() -> TestResult {
    let pki = TestPki::generate()?;
    let other = TestPki::generate()?;
    // Alice trusts only `other`'s CA; Bob presents `pki`'s certificate.
    let alice = tls_node(
        "alice",
        &pki,
        other.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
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
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    let alice = TcpTransport::bind(
        peer("alice")?,
        loopback(),
        quick(),
        PeerAuthentication::Unauthenticated,
    )?;
    alice.add_peer(peer("bob")?, PeerAddress::plain(bob.local_addr()))?;
    assert!(matches!(
        alice.send(&peer("bob")?, b"x"),
        Err(TransportError::Unreachable { .. })
    ));
    Ok(())
}

/// A TLS transport never falls back to plain TCP: should a record without
/// a TLS name exist on it (registration refuses one), the send is a
/// configuration error and no connection is opened, so nothing leaves the
/// node in plain text.
#[test]
fn a_tls_transport_never_dials_in_plain_text() -> TestResult {
    let pki = TestPki::generate()?;
    for signed in [false, true] {
        let authentication = if signed {
            PeerAuthentication::signed(Arc::new(key()?))
        } else {
            PeerAuthentication::Unauthenticated
        };
        let alice = tls_node("alice", &pki, pki.tls_options(), authentication)?;
        let listener = TcpListener::bind(loopback())?;
        let address = PeerAddress::plain(listener.local_addr()?);
        let bob_key = key()?.public_key().clone();
        let registered = if signed {
            alice.add_signed_peer(peer("bob")?, address.clone(), bob_key.clone())
        } else {
            alice.add_peer(peer("bob")?, address.clone())
        };
        assert!(matches!(registered, Err(TransportError::Configuration(_))));
        plant_record(&alice, "bob", address)?;
        if signed && let Some(entry) = lock(&alice.shared.peers).get_mut(&peer("bob")?) {
            // A signed transport dials only peers whose key it holds.
            entry.key = Some(bob_key);
        }
        let sent = alice.send(&peer("bob")?, b"not for the wire in plain text");
        assert!(
            matches!(sent, Err(TransportError::Configuration(_))),
            "signed = {signed}: {sent:?}"
        );
        assert!(nobody_connected(&listener)?, "signed = {signed}");
    }
    Ok(())
}

/// Bob demands client certificates from `pki`'s CA and knows alice under
/// the TLS name `alice_name`.
fn client_cert_pair(
    alice_local: &str,
    alice_cert_name: &str,
    registered_name: &str,
) -> Result<(TcpTransport, TcpTransport, TestPki), Box<dyn std::error::Error>> {
    let pki = TestPki::generate()?.require_client_certificates();
    let alice_identity = pki.client_certificate(alice_cert_name)?.identity()?;
    let alice = tls_node(
        alice_local,
        &pki,
        pki.tls_options().client_identity(alice_identity),
        PeerAuthentication::TlsClientCertificates,
    )?;
    let bob_identity = pki.client_certificate("bob")?.identity()?;
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options().client_identity(bob_identity),
        PeerAuthentication::TlsClientCertificates,
    )?;
    assert!(bob.authenticates_peers());
    alice.add_peer(
        peer("bob")?,
        PeerAddress::tls(bob.local_addr(), "localhost"),
    )?;
    bob.add_peer(
        peer(alice_local)?,
        PeerAddress::tls(alice.local_addr(), registered_name),
    )?;
    Ok((alice, bob, pki))
}

#[test]
fn a_client_certificate_for_the_registered_name_authenticates() -> TestResult {
    let (alice, bob, _pki) = client_cert_pair("alice", "alice", "alice")?;
    alice.send(&peer("bob")?, b"certified")?;
    let envelope = bob.recv_timeout(WAIT)?;
    assert_eq!(
        envelope.authenticated_sender().map(PeerId::as_str),
        Some("alice")
    );
    Ok(())
}

#[test]
fn a_certificate_for_name_a_does_not_authenticate_peer_b() -> TestResult {
    // The node announces "carol" (registered at bob under the TLS name
    // "carol") but presents a certificate valid for "alice".
    let (carol, bob, _pki) = client_cert_pair("carol", "alice", "carol")?;
    let result = carol.send(&peer("bob")?, b"x");
    assert!(
        matches!(result, Err(TransportError::Authentication { .. })),
        "{result:?}"
    );
    assert!(matches!(bob.try_recv(), Ok(None)));
    assert!(bob.security_counters().refused_handshakes >= 1);
    Ok(())
}

#[test]
fn a_connection_without_a_client_certificate_is_refused() -> TestResult {
    // Bob's TLS configuration does not ask for client certificates, so the
    // TLS handshake succeeds without one; the transport refuses it.
    let pki = TestPki::generate()?;
    let issuing = TestPki::generate()?;
    let identity = issuing.client_certificate("alice")?.identity()?;
    let bob_identity = issuing.client_certificate("bob")?.identity()?;
    let alice = tls_node(
        "alice",
        &pki,
        pki.tls_options().client_identity(identity),
        PeerAuthentication::TlsClientCertificates,
    )?;
    let bob = tls_node(
        "bob",
        &pki,
        pki.tls_options().client_identity(bob_identity),
        PeerAuthentication::TlsClientCertificates,
    )?;
    alice.add_peer(
        peer("bob")?,
        PeerAddress::tls(bob.local_addr(), "localhost"),
    )?;
    bob.add_peer(
        peer("alice")?,
        PeerAddress::tls(alice.local_addr(), "alice"),
    )?;
    let result = alice.send(&peer("bob")?, b"x");
    assert!(
        matches!(result, Err(TransportError::Authentication { .. })),
        "{result:?}"
    );
    assert!(matches!(bob.try_recv(), Ok(None)));

    // A server that demands certificates refuses a client without one in
    // the TLS handshake.
    let strict = TestPki::generate()?.require_client_certificates();
    let anchor = strict.client_certificate("bob")?.identity()?;
    let guarded = tls_node(
        "guarded",
        &strict,
        strict.tls_options().client_identity(anchor),
        PeerAuthentication::TlsClientCertificates,
    )?;
    let anonymous = tls_node(
        "alice",
        &strict,
        strict.tls_options(),
        PeerAuthentication::Unauthenticated,
    )?;
    anonymous.add_peer(
        peer("guarded")?,
        PeerAddress::tls(guarded.local_addr(), "localhost"),
    )?;
    assert!(anonymous.send(&peer("guarded")?, b"x").is_err());
    assert!(matches!(guarded.try_recv(), Ok(None)));
    Ok(())
}

#[test]
fn client_certificate_mode_needs_a_client_certificate() -> TestResult {
    let pki = TestPki::generate()?;
    assert!(matches!(
        tls_node(
            "alice",
            &pki,
            pki.tls_options(),
            PeerAuthentication::TlsClientCertificates
        )
        .map_err(|e| e.to_string()),
        Err(e) if e.contains("client certificate")
    ));
    Ok(())
}
