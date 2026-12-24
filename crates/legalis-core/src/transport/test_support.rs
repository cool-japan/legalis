//! Signed TCP transports on loopback for the tests of this crate.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use legalis_crypto::sign::{PublicKey, SignatureAlgorithm, SigningKey};

use super::tcp::{PeerAddress, TcpConfig, TcpTransport};
use super::{PeerAuthentication, PeerId, TransportError};

pub(crate) fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

/// Short timeouts so that failing tests fail fast.
pub(crate) fn quick() -> TcpConfig {
    TcpConfig {
        connect_timeout: Duration::from_secs(2),
        io_timeout: Duration::from_secs(2),
        ack_timeout: Duration::from_secs(2),
        ..TcpConfig::default()
    }
}

/// A fresh key of the default (hybrid Ed25519 + ML-DSA-65) algorithm.
pub(crate) fn key() -> Result<SigningKey, TransportError> {
    SigningKey::generate(SignatureAlgorithm::default())
        .map_err(|e| TransportError::Configuration(e.to_string()))
}

/// A signed transport named `name` and its public key.
pub(crate) fn signed_node(
    name: &str,
    config: TcpConfig,
) -> Result<(TcpTransport, PublicKey), TransportError> {
    let key = key()?;
    let public = key.public_key().clone();
    let transport = TcpTransport::bind(
        PeerId::new(name)?,
        loopback(),
        config,
        PeerAuthentication::signed(Arc::new(key)),
    )?;
    Ok((transport, public))
}

/// Registers every node with every other (address and key).
pub(crate) fn introduce(nodes: &[(&TcpTransport, &PublicKey)]) -> Result<(), TransportError> {
    use super::Transport as _;
    for (a, _) in nodes {
        for (b, key) in nodes {
            if a.local_peer() != b.local_peer() {
                a.add_signed_peer(
                    b.local_peer().clone(),
                    PeerAddress::plain(b.local_addr()),
                    (*key).clone(),
                )?;
            }
        }
    }
    Ok(())
}

/// Two signed nodes that know each other.
pub(crate) fn signed_pair(
    a: &str,
    b: &str,
    config_a: TcpConfig,
    config_b: TcpConfig,
) -> Result<(TcpTransport, TcpTransport), TransportError> {
    let (ta, ka) = signed_node(a, config_a)?;
    let (tb, kb) = signed_node(b, config_b)?;
    introduce(&[(&ta, &ka), (&tb, &kb)])?;
    Ok((ta, tb))
}
