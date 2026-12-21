//! A test PKI generated at run time: a private CA and a server certificate
//! for `localhost` and `127.0.0.1`, both ECDSA P-256, made with
//! `oxitls-rcgen` (Pure Rust).

use std::fmt;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::tls::TlsOptions;

/// Names the default server certificate is valid for.
pub const DEFAULT_SERVER_NAMES: &[&str] = &["localhost", "127.0.0.1"];

/// A private CA and one server certificate it issued.
///
/// ```
/// use legalis_net::test_util::TestPki;
///
/// let pki = TestPki::generate()?;
/// assert!(pki.ca_pem().starts_with("-----BEGIN CERTIFICATE-----"));
/// let config = pki.tls_options().client_config(&[])?;
/// # drop(config);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct TestPki {
    ca_der: Vec<u8>,
    ca_pem: String,
    server_cert_der: Vec<u8>,
    server_key_pkcs8: Vec<u8>,
}

impl fmt::Debug for TestPki {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestPki")
            .field("ca_der_len", &self.ca_der.len())
            .finish_non_exhaustive()
    }
}

fn pki_error(what: &str, err: impl fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("test PKI {what}: {err}"),
    }
}

impl TestPki {
    /// A fresh CA and a server certificate for [`DEFAULT_SERVER_NAMES`].
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails.
    pub fn generate() -> Result<Self, NetError> {
        Self::generate_for(DEFAULT_SERVER_NAMES)
    }

    /// A fresh CA and a server certificate for `names` (DNS names or IP
    /// addresses).
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails, or `names`
    /// is empty.
    pub fn generate_for(names: &[&str]) -> Result<Self, NetError> {
        let ca = oxitls_rcgen::generate_ca(
            "legalis-net test CA",
            oxitls_rcgen::SigningAlgorithm::EcdsaP256,
        )
        .map_err(|e| pki_error("CA generation", e))?;
        let leaf = oxitls_rcgen::generate_ca_signed_leaf(
            names,
            oxitls_rcgen::SigningAlgorithm::EcdsaP256,
            &ca,
        )
        .map_err(|e| pki_error("server certificate", e))?;
        let ca_cert = ca.as_certified_key();
        Ok(Self {
            ca_der: ca_cert.cert_der.clone(),
            ca_pem: ca_cert.cert_pem.clone(),
            server_cert_der: leaf.cert_der,
            server_key_pkcs8: leaf.pkcs8_der,
        })
    }

    /// The CA certificate, PEM.
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// The CA certificate, DER.
    pub fn ca_der(&self) -> &[u8] {
        &self.ca_der
    }

    /// The server certificate, DER.
    pub fn server_cert_der(&self) -> &[u8] {
        &self.server_cert_der
    }

    /// Client trust settings that trust only this CA.
    pub fn tls_options(&self) -> TlsOptions {
        TlsOptions::new()
            .without_public_roots()
            .add_root_certificate_der(self.ca_der.clone())
    }

    /// HTTP client options that trust only this CA and ignore proxy
    /// environment variables.
    pub fn http_client_options(&self) -> HttpClientOptions {
        HttpClientOptions::new()
            .no_proxy()
            .tls_options(self.tls_options())
    }

    /// A rustls server configuration presenting the server certificate,
    /// built on [`crate::crypto_provider`], offering `alpn`.
    ///
    /// # Errors
    ///
    /// [`NetError::Tls`] if rustls rejects the certificate or key.
    pub fn server_config(&self, alpn: &[&[u8]]) -> Result<Arc<rustls::ServerConfig>, NetError> {
        let chain = vec![CertificateDer::from(self.server_cert_der.clone())];
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.server_key_pkcs8.clone()));
        let mut config = rustls::ServerConfig::builder_with_provider(crate::crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(NetError::Tls)?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(NetError::Tls)?;
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        Ok(Arc::new(config))
    }
}
