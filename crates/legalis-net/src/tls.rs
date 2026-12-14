//! Protocol-neutral TLS client configuration.
//!
//! [`TlsOptions`] is the one place that decides which certificates a
//! Legalis-RS client trusts and which crypto provider it uses. Every TLS
//! client, HTTP or not (SMTP, LDAP, PostgreSQL, ...), builds its
//! [`rustls::ClientConfig`] from it and passes the ALPN identifiers of its
//! own protocol, or none.
//!
//! ```
//! // A non-HTTP client: Mozilla roots, no ALPN.
//! let config = legalis_net::TlsOptions::new().client_config(&[])?;
//! assert!(config.alpn_protocols.is_empty());
//! # Ok::<(), legalis_net::NetError>(())
//! ```

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::error::NetError;
use crate::provider::crypto_provider;

/// Trust settings for a TLS client.
///
/// Defaults: the Mozilla public roots from `webpki-roots` are trusted and no
/// private root is added. The resulting configuration always uses the Pure
/// Rust crypto provider ([`crate::crypto_provider`]), TLS 1.2 and 1.3, full
/// certificate and hostname verification, and no client certificate.
#[derive(Debug, Clone)]
pub struct TlsOptions {
    public_roots: bool,
    extra_roots: Vec<CertificateDer<'static>>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl TlsOptions {
    /// Trust the Mozilla public roots and nothing else.
    pub fn new() -> Self {
        Self {
            public_roots: true,
            extra_roots: Vec::new(),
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

    /// Whether the Mozilla public roots are trusted.
    pub fn public_roots_enabled(&self) -> bool {
        self.public_roots
    }

    /// Number of additional (private) roots.
    pub fn extra_root_count(&self) -> usize {
        self.extra_roots.len()
    }

    /// A rustls client configuration with these trust settings, offering
    /// `alpn` (in order of preference) during the handshake. Pass an empty
    /// slice for protocols that do not use ALPN.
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
        let mut config = rustls::ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(NetError::Tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|id| id.to_vec()).collect();
        tracing::trace!(
            public_roots = self.public_roots,
            extra_roots = self.extra_roots.len(),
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
    fn alpn_order_is_kept() {
        let config = TlsOptions::new().client_config(&[b"smtp", b"x"]);
        assert!(config.is_ok_and(|c| c.alpn_protocols == vec![b"smtp".to_vec(), b"x".to_vec()]));
    }
}
