//! Protocol-neutral TLS client configuration, post-quantum key exchange and
//! client certificates.
//!
//! [`TlsOptions`] is the one place that decides which certificates a
//! Legalis-RS client trusts, which key-exchange groups it offers, which
//! client certificate it presents and which crypto provider it uses. Every
//! TLS client, HTTP or not (SMTP, LDAP, syslog, memcached, PostgreSQL, ...),
//! builds its [`rustls::ClientConfig`] from it and passes the ALPN
//! identifiers of its own protocol, or none.
//!
//! # Post-quantum key exchange
//!
//! By default every configuration offers the hybrid group
//! [`X25519MLKEM768`] first (ML-KEM-768 with X25519, implemented in Pure
//! Rust in this crate) and the classical groups X25519, P-256 and P-384
//! after it ([`KeyExchangePolicy::PreferPostQuantum`]). The client sends an
//! X25519MLKEM768 key share and an X25519 key share taken from it, so a
//! server without post-quantum support completes the handshake with X25519
//! and no extra round trip. [`TlsOptions::require_post_quantum`] offers the
//! hybrid group alone over TLS 1.3 only; a peer that cannot use it fails
//! the handshake, reported as [`crate::TransportKind::KeyExchange`].
//!
//! ## Wire format of X25519MLKEM768
//!
//! `draft-ietf-tls-ecdhe-mlkem`, code point `0x11EC`, in the layout of
//! rustls's `aws-lc-rs` provider (interoperability tested against OpenSSL 4.1), post-quantum part first
//! in every field:
//!
//! | field | content | length |
//! |-------|---------|--------|
//! | client key share | ML-KEM-768 encapsulation key ‖ X25519 public key | 1184 + 32 = 1216 |
//! | server key share | ML-KEM-768 ciphertext ‖ X25519 public key | 1088 + 32 = 1120 |
//! | shared secret | ML-KEM-768 shared key ‖ X25519 shared secret | 32 + 32 = 64 |
//!
//! A key share of any other length, an encapsulation key failing the
//! FIPS 203 modulus check, and an X25519 share giving the all-zero secret
//! are rejected as `PeerMisbehaved::InvalidKeyShare` (never a panic). The
//! secrets are zeroised; X25519 and ML-KEM decapsulation (with implicit
//! rejection) run in constant time.
//!
//! # Servers
//!
//! With feature `tls-server`, `TlsServerOptions` builds the server side
//! (certificate, demanded client certificates, the same key-exchange
//! policies) and `TlsListener` runs the handshakes of a TCP listener.
//!
//! ```
//! use legalis_net::TlsOptions;
//! use legalis_net::tls::{KeyExchangePolicy, X25519MLKEM768};
//!
//! // A non-HTTP client: Mozilla roots, no ALPN, X25519MLKEM768 first.
//! let config = TlsOptions::new().client_config(&[])?;
//! assert!(config.alpn_protocols.is_empty());
//! assert_eq!(config.crypto_provider().kx_groups[0].name(), X25519MLKEM768.name());
//!
//! // Post-quantum or nothing.
//! let strict = TlsOptions::new().require_post_quantum();
//! assert_eq!(strict.key_exchange_policy(), KeyExchangePolicy::RequirePostQuantum);
//! # Ok::<(), legalis_net::NetError>(())
//! ```

mod identity;
mod kx;
#[cfg(feature = "tls-server")]
mod server;

use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::error::NetError;
use crate::provider::crypto_provider_for;

pub use identity::ClientIdentity;
pub use kx::{
    MLKEM768_CIPHERTEXT_LEN, MLKEM768_ENCAPSULATION_KEY_LEN, MLKEM768_SHARED_KEY_LEN, X25519,
    X25519_LEN, X25519MLKEM768, X25519MLKEM768_CLIENT_SHARE_LEN, X25519MLKEM768_SECRET_LEN,
    X25519MLKEM768_SERVER_SHARE_LEN,
};

#[cfg(feature = "tls-server")]
pub use server::{
    DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_MAX_HANDSHAKES, TlsListener, TlsServerOptions,
    TlsServerStream,
};

static TLS13_ONLY: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// Which key-exchange groups a TLS configuration offers (clients) or
/// accepts (servers), in order of preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum KeyExchangePolicy {
    /// [`X25519MLKEM768`] first, then X25519, P-256 and P-384 (the
    /// default). TLS 1.2 stays available with the classical groups.
    #[default]
    PreferPostQuantum,
    /// [`X25519MLKEM768`] only, over TLS 1.3 only: the handshake fails
    /// unless the peer supports the hybrid group.
    ///
    /// This protects the **confidentiality** of the session (against
    /// recording traffic now and decrypting it later) as long as X25519 or
    /// ML-KEM-768 holds. It does **not** make the connection post-quantum
    /// *authenticated*: the peer is still authenticated by classical
    /// signatures (the certificate chain and the CertificateVerify message
    /// use ECDSA, RSA or Ed25519, because no post-quantum certificate scheme
    /// is deployed in the WebPKI), so an adversary able to forge those
    /// signatures during the handshake can still impersonate the peer.
    RequirePostQuantum,
    /// X25519, P-256 and P-384 only. Recorded traffic is open to a future
    /// quantum computer; use it only for peers or middleboxes that break on
    /// the larger hybrid key share.
    ClassicalOnly,
}

impl KeyExchangePolicy {
    /// The key-exchange groups of this policy, in order of preference.
    pub fn groups(self) -> Vec<&'static dyn rustls::crypto::SupportedKxGroup> {
        crate::provider::kx_groups_for(self)
    }

    /// Whether every group of this policy is post-quantum secure (key
    /// exchange only; peer authentication stays classical, see
    /// [`KeyExchangePolicy::RequirePostQuantum`]).
    pub fn requires_post_quantum(self) -> bool {
        self == Self::RequirePostQuantum
    }

    /// The TLS versions this policy can use: TLS 1.3 only when post-quantum
    /// key exchange is required (the hybrid group does not exist in TLS
    /// 1.2), otherwise TLS 1.2 and 1.3.
    pub fn protocol_versions(self) -> &'static [&'static rustls::SupportedProtocolVersion] {
        match self {
            Self::RequirePostQuantum => TLS13_ONLY,
            Self::PreferPostQuantum | Self::ClassicalOnly => rustls::DEFAULT_VERSIONS,
        }
    }

    /// The Pure Rust crypto provider with this policy's groups.
    pub fn crypto_provider(self) -> Arc<rustls::crypto::CryptoProvider> {
        crypto_provider_for(self)
    }
}

/// Whether `err`, from a handshake of a client whose configuration required
/// post-quantum key exchange or not, means the peers had no key-exchange
/// group in common.
pub(crate) fn is_key_exchange_refusal(err: &rustls::Error, post_quantum_required: bool) -> bool {
    use rustls::{AlertDescription, Error, PeerIncompatible, PeerMisbehaved};
    match err {
        Error::PeerIncompatible(PeerIncompatible::NoKxGroupsInCommon) => true,
        Error::AlertReceived(
            AlertDescription::HandshakeFailure | AlertDescription::InsufficientSecurity,
        )
        | Error::PeerMisbehaved(
            PeerMisbehaved::SelectedUnofferedKxGroup
            | PeerMisbehaved::IllegalHelloRetryRequestWithUnofferedNamedGroup
            | PeerMisbehaved::IllegalHelloRetryRequestWithOfferedGroup,
        ) => post_quantum_required,
        _ => false,
    }
}

/// Whether every key-exchange group of `config` is post-quantum secure.
pub(crate) fn requires_post_quantum(config: &rustls::ClientConfig) -> bool {
    let groups = &config.crypto_provider().kx_groups;
    !groups.is_empty() && groups.iter().all(|g| g.name().post_quantum_secure())
}

/// Trust, key-exchange and client-certificate settings for a TLS client.
///
/// Defaults: the Mozilla public roots from `webpki-roots` are trusted and no
/// private root is added; key exchange
/// [`KeyExchangePolicy::PreferPostQuantum`]; no client certificate. The
/// resulting configuration always uses the Pure Rust crypto provider
/// ([`crate::crypto_provider`]) with full certificate and hostname
/// verification.
#[derive(Debug, Clone)]
pub struct TlsOptions {
    public_roots: bool,
    extra_roots: Vec<CertificateDer<'static>>,
    key_exchange: KeyExchangePolicy,
    client_identity: Option<ClientIdentity>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl TlsOptions {
    /// Trust the Mozilla public roots and nothing else; prefer
    /// post-quantum key exchange; no client certificate.
    pub fn new() -> Self {
        Self {
            public_roots: true,
            extra_roots: Vec::new(),
            key_exchange: KeyExchangePolicy::default(),
            client_identity: None,
        }
    }

    /// Do not trust the Mozilla public roots; only roots added with
    /// [`Self::add_root_certificates_pem`] or
    /// [`Self::add_root_certificate_der`] are trusted.
    pub fn without_public_roots(mut self) -> Self {
        self.public_roots = false;
        self
    }

    /// Trust every certificate in `pem` (one or more `CERTIFICATE`
    /// sections) as an additional root, for servers behind a private CA.
    ///
    /// # Errors
    ///
    /// [`NetError::Pem`] for malformed PEM, [`NetError::NoCertificatesInPem`]
    /// when `pem` contains no certificate. Certificates that are not usable
    /// as trust anchors are reported by [`Self::client_config`] as
    /// [`NetError::InvalidRootCertificate`].
    pub fn add_root_certificates_pem(mut self, pem: &[u8]) -> Result<Self, NetError> {
        let certs = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(NetError::Pem)?;
        if certs.is_empty() {
            return Err(NetError::NoCertificatesInPem);
        }
        self.extra_roots.extend(certs);
        Ok(self)
    }

    /// Trust a DER-encoded certificate as an additional root. It is parsed
    /// when the configuration is built.
    pub fn add_root_certificate_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.extra_roots.push(CertificateDer::from(der.into()));
        self
    }

    /// Choose which key-exchange groups are offered.
    pub fn key_exchange(mut self, policy: KeyExchangePolicy) -> Self {
        self.key_exchange = policy;
        self
    }

    /// Offer only post-quantum key exchange ([`X25519MLKEM768`], TLS 1.3):
    /// shorthand for `key_exchange(KeyExchangePolicy::RequirePostQuantum)`.
    /// Post-quantum confidentiality only: peer authentication stays
    /// classical (see [`KeyExchangePolicy::RequirePostQuantum`]).
    pub fn require_post_quantum(self) -> Self {
        self.key_exchange(KeyExchangePolicy::RequirePostQuantum)
    }

    /// Present `identity` to servers that request a client certificate.
    pub fn client_identity(mut self, identity: ClientIdentity) -> Self {
        self.client_identity = Some(identity);
        self
    }

    /// Whether the Mozilla public roots are trusted.
    pub fn public_roots_enabled(&self) -> bool {
        self.public_roots
    }

    /// Number of additional (private) roots.
    pub fn extra_root_count(&self) -> usize {
        self.extra_roots.len()
    }

    /// The key-exchange policy.
    pub fn key_exchange_policy(&self) -> KeyExchangePolicy {
        self.key_exchange
    }

    /// The client certificate presented to servers, if any.
    pub fn client_identity_value(&self) -> Option<&ClientIdentity> {
        self.client_identity.as_ref()
    }

    /// A rustls client configuration with these settings, offering `alpn`
    /// (in order of preference) during the handshake. Pass an empty slice
    /// for protocols that do not use ALPN.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRootCertificate`] if an additional root is not a
    /// usable trust anchor, [`NetError::NoTrustAnchors`] if no root is
    /// trusted at all, or [`NetError::Tls`] if the provider rejects the
    /// protocol versions.
    pub fn client_config(&self, alpn: &[&[u8]]) -> Result<rustls::ClientConfig, NetError> {
        let mut roots = rustls::RootCertStore::empty();
        if self.public_roots {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        for cert in &self.extra_roots {
            roots
                .add(cert.clone())
                .map_err(NetError::InvalidRootCertificate)?;
        }
        if roots.is_empty() {
            return Err(NetError::NoTrustAnchors);
        }
        let builder =
            rustls::ClientConfig::builder_with_provider(crypto_provider_for(self.key_exchange))
                .with_protocol_versions(self.key_exchange.protocol_versions())
                .map_err(NetError::Tls)?
                .with_root_certificates(roots);
        let mut config = match &self.client_identity {
            Some(identity) => builder.with_client_cert_resolver(Arc::new(
                rustls::sign::SingleCertAndKey::from(identity.certified_key()),
            )),
            None => builder.with_no_client_auth(),
        };
        config.alpn_protocols = alpn.iter().map(|id| id.to_vec()).collect();
        tracing::trace!(
            public_roots = self.public_roots,
            extra_roots = self.extra_roots.len(),
            key_exchange = ?self.key_exchange,
            client_certificate = self.client_identity.is_some(),
            alpn = alpn.len(),
            "built Pure Rust rustls client configuration"
        );
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_trusts_public_roots_without_alpn() {
        let options = TlsOptions::new();
        assert!(options.public_roots_enabled());
        assert_eq!(options.extra_root_count(), 0);
        let config = options.client_config(&[]);
        assert!(config.is_ok_and(|c| c.alpn_protocols.is_empty()));
    }

    #[test]
    fn default_offers_the_hybrid_group_first() {
        let config = TlsOptions::new().client_config(&[]);
        let groups: Vec<_> = config
            .map(|c| {
                c.crypto_provider()
                    .kx_groups
                    .iter()
                    .map(|g| g.name())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            groups,
            vec![
                rustls::NamedGroup::X25519MLKEM768,
                rustls::NamedGroup::X25519,
                rustls::NamedGroup::secp256r1,
                rustls::NamedGroup::secp384r1,
            ]
        );
    }

    #[test]
    fn required_post_quantum_offers_only_the_hybrid_group_over_tls13() {
        let options = TlsOptions::new().require_post_quantum();
        let config = options.client_config(&[]);
        let groups: Vec<_> = config
            .as_ref()
            .map(|c| {
                c.crypto_provider()
                    .kx_groups
                    .iter()
                    .map(|g| g.name())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(groups, vec![rustls::NamedGroup::X25519MLKEM768]);
        assert!(KeyExchangePolicy::RequirePostQuantum.requires_post_quantum());
        assert_eq!(
            KeyExchangePolicy::RequirePostQuantum
                .protocol_versions()
                .len(),
            1
        );
    }

    #[test]
    fn classical_only_has_no_hybrid_group() {
        let groups: Vec<_> = KeyExchangePolicy::ClassicalOnly
            .groups()
            .iter()
            .map(|g| g.name())
            .collect();
        assert_eq!(
            groups,
            vec![
                rustls::NamedGroup::X25519,
                rustls::NamedGroup::secp256r1,
                rustls::NamedGroup::secp384r1,
            ]
        );
    }

    #[test]
    fn alpn_order_is_kept() {
        let config = TlsOptions::new().client_config(&[b"smtp", b"x"]);
        assert!(config.is_ok_and(|c| c.alpn_protocols == vec![b"smtp".to_vec(), b"x".to_vec()]));
    }
}
