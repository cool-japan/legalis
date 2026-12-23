//! A test PKI generated at run time: a private CA, a server certificate for
//! `localhost` and `127.0.0.1`, and client certificates on demand (valid or
//! expired), all ECDSA P-256, made with `rcgen` and `oxitls-rcgen`'s Pure
//! Rust keys.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyIdMethod, KeyUsagePurpose, PublicKeyData, SanType, SerialNumber,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use zeroize::Zeroizing;

use crate::civil_time::CivilTime;
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::tls::{ClientIdentity, KeyExchangePolicy, TlsOptions};

/// Names the default server certificate is valid for.
pub const DEFAULT_SERVER_NAMES: &[&str] = &["localhost", "127.0.0.1"];

const DAY: Duration = Duration::from_secs(86_400);

fn pki_error(what: &str, err: impl fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("test PKI {what}: {err}"),
    }
}

fn ymd(time: SystemTime) -> Result<(i32, u8, u8), NetError> {
    let civil = CivilTime::from_system_time(time)?;
    Ok((
        i32::try_from(civil.year).map_err(|e| pki_error("year", e))?,
        u8::try_from(civil.month).map_err(|e| pki_error("month", e))?,
        u8::try_from(civil.day).map_err(|e| pki_error("day", e))?,
    ))
}

fn shifted(now: SystemTime, days: i32) -> SystemTime {
    let by = DAY * days.unsigned_abs();
    let moved = if days < 0 {
        now.checked_sub(by)
    } else {
        now.checked_add(by)
    };
    moved.unwrap_or(now)
}

/// The 20-byte key identifier (truncated SHA-256 of the SPKI).
fn key_id(key: &impl PublicKeyData) -> Result<Vec<u8>, NetError> {
    let mut digest = crate::digest::sha256(&key.subject_public_key_info())?.to_vec();
    digest.truncate(20);
    Ok(digest)
}

fn random_serial() -> Result<SerialNumber, NetError> {
    let mut bytes =
        legalis_crypto::rand::random_bytes(16).map_err(|e| pki_error("serial number", e))?;
    // Positive and non-zero.
    if let Some(first) = bytes.first_mut() {
        *first = (*first & 0x7f) | 0x01;
    }
    Ok(SerialNumber::from(bytes))
}

fn base_params(
    common_name: &str,
    key: &impl PublicKeyData,
    not_before: SystemTime,
    not_after: SystemTime,
) -> Result<CertificateParams, NetError> {
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    name.push(DnType::OrganizationName, "legalis-net test PKI");
    params.distinguished_name = name;
    params.serial_number = Some(random_serial()?);
    let (y, m, d) = ymd(not_before)?;
    params.not_before = rcgen::date_time_ymd(y, m, d);
    let (y, m, d) = ymd(not_after)?;
    params.not_after = rcgen::date_time_ymd(y, m, d);
    params.key_identifier_method = KeyIdMethod::PreSpecified(key_id(key)?);
    Ok(params)
}

fn pem(label: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// The CA's signing key and parameters, kept to issue more certificates.
struct Ca {
    key: oxitls_rcgen::OxiEcdsaP256Key,
    params: CertificateParams,
}

/// A client certificate issued by [`TestPki`] and its private key.
#[derive(Clone)]
pub struct TestClientCertificate {
    cert_der: Vec<u8>,
    key_pkcs8: Arc<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for TestClientCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestClientCertificate")
            .field("cert_der_len", &self.cert_der.len())
            .finish_non_exhaustive()
    }
}

impl TestClientCertificate {
    /// The certificate, DER.
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    /// The certificate, PEM.
    pub fn cert_pem(&self) -> String {
        pem("CERTIFICATE", &self.cert_der)
    }

    /// The private key, PKCS #8 DER.
    pub fn key_der(&self) -> &[u8] {
        &self.key_pkcs8
    }

    /// The private key, PKCS #8 PEM.
    pub fn key_pem(&self) -> Zeroizing<String> {
        Zeroizing::new(pem("PRIVATE KEY", &self.key_pkcs8))
    }

    /// The certificate and key as a [`ClientIdentity`].
    ///
    /// # Errors
    ///
    /// As [`ClientIdentity::from_der`].
    pub fn identity(&self) -> Result<ClientIdentity, NetError> {
        ClientIdentity::from_der(vec![self.cert_der.clone()], &self.key_pkcs8)
    }
}

/// A private CA, one server certificate it issued, and the server's TLS
/// settings: the key-exchange policy and, optionally, mandatory client
/// certificates from this CA.
///
/// ```
/// use legalis_net::test_util::TestPki;
///
/// let pki = TestPki::generate()?.require_client_certificates();
/// assert!(pki.ca_pem().starts_with("-----BEGIN CERTIFICATE-----"));
/// let client = pki.client_certificate("alice")?;
/// let config = pki
///     .tls_options()
///     .client_identity(client.identity()?)
///     .client_config(&[])?;
/// # drop(config);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone)]
pub struct TestPki {
    ca: Arc<Ca>,
    ca_der: Vec<u8>,
    ca_pem: String,
    server_cert_der: Vec<u8>,
    server_key_pkcs8: Arc<Zeroizing<Vec<u8>>>,
    key_exchange: KeyExchangePolicy,
    client_roots: Option<Vec<Vec<u8>>>,
}

impl fmt::Debug for TestPki {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestPki")
            .field("ca_der_len", &self.ca_der.len())
            .field("key_exchange", &self.key_exchange)
            .field("client_certificates_required", &self.client_roots.is_some())
            .finish_non_exhaustive()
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
        if names.is_empty() {
            return Err(pki_error("server certificate", "no names given"));
        }
        let now = SystemTime::now();
        let ca_key =
            oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("CA key", e))?;
        // A unique name per CA, so a certificate from another test CA is
        // an unknown issuer rather than a bad signature.
        let ca_name = format!(
            "legalis-net test CA {}",
            hex::encode(&key_id(&ca_key)?[..6])
        );
        let mut ca_params = base_params(&ca_name, &ca_key, shifted(now, -2), shifted(now, 3650))?;
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let ca_der = ca_params
            .self_signed(&ca_key)
            .map_err(|e| pki_error("CA certificate", e))?
            .der()
            .to_vec();
        let ca = Ca {
            key: ca_key,
            params: ca_params,
        };

        let server_key =
            oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("server key", e))?;
        let mut params = base_params(
            names.first().copied().unwrap_or("localhost"),
            &server_key,
            shifted(now, -1),
            shifted(now, 365),
        )?;
        params.subject_alt_names = names
            .iter()
            .map(|name| match name.parse::<std::net::IpAddr>() {
                Ok(ip) => Ok(SanType::IpAddress(ip)),
                Err(_) => name
                    .to_string()
                    .try_into()
                    .map(SanType::DnsName)
                    .map_err(|e| pki_error("server name", e)),
            })
            .collect::<Result<_, _>>()?;
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let issuer = Issuer::from_params(&ca.params, &ca.key);
        let server_cert_der = params
            .signed_by(&server_key, &issuer)
            .map_err(|e| pki_error("server certificate", e))?
            .der()
            .to_vec();
        Ok(Self {
            ca_pem: pem("CERTIFICATE", &ca_der),
            ca_der,
            server_cert_der,
            server_key_pkcs8: Arc::new(Zeroizing::new(server_key.pkcs8_der().to_vec())),
            ca: Arc::new(ca),
            key_exchange: KeyExchangePolicy::default(),
            client_roots: None,
        })
    }

    /// Serve with `policy` instead of the default
    /// [`KeyExchangePolicy::PreferPostQuantum`] (for example
    /// [`KeyExchangePolicy::ClassicalOnly`] to stand in for a server
    /// without post-quantum key exchange).
    pub fn with_key_exchange(mut self, policy: KeyExchangePolicy) -> Self {
        self.key_exchange = policy;
        self
    }

    /// Require every client to present a valid certificate issued by this
    /// CA (mutual TLS). Missing, expired and foreign certificates fail the
    /// handshake on the server.
    pub fn require_client_certificates(mut self) -> Self {
        self.client_roots = Some(vec![self.ca_der.clone()]);
        self
    }

    /// Require client certificates issued by `other`'s CA instead of this
    /// one.
    pub fn require_client_certificates_from(mut self, other: &TestPki) -> Self {
        self.client_roots = Some(vec![other.ca_der.clone()]);
        self
    }

    /// The server's key-exchange policy.
    pub fn key_exchange_policy(&self) -> KeyExchangePolicy {
        self.key_exchange
    }

    /// Whether the server requires client certificates.
    pub fn client_certificates_required(&self) -> bool {
        self.client_roots.is_some()
    }

    /// A client certificate for `common_name`, valid from yesterday for a
    /// year, with the `clientAuth` extended key usage.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails.
    pub fn client_certificate(&self, common_name: &str) -> Result<TestClientCertificate, NetError> {
        let now = SystemTime::now();
        self.issue_client(common_name, shifted(now, -1), shifted(now, 365))
    }

    /// A client certificate for `common_name` that expired yesterday.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails.
    pub fn expired_client_certificate(
        &self,
        common_name: &str,
    ) -> Result<TestClientCertificate, NetError> {
        let now = SystemTime::now();
        self.issue_client(common_name, shifted(now, -30), shifted(now, -1))
    }

    fn issue_client(
        &self,
        common_name: &str,
        not_before: SystemTime,
        not_after: SystemTime,
    ) -> Result<TestClientCertificate, NetError> {
        let key =
            oxitls_rcgen::OxiEcdsaP256Key::generate().map_err(|e| pki_error("client key", e))?;
        let mut params = base_params(common_name, &key, not_before, not_after)?;
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let issuer = Issuer::from_params(&self.ca.params, &self.ca.key);
        let cert_der = params
            .signed_by(&key, &issuer)
            .map_err(|e| pki_error("client certificate", e))?
            .der()
            .to_vec();
        Ok(TestClientCertificate {
            cert_der,
            key_pkcs8: Arc::new(Zeroizing::new(key.pkcs8_der().to_vec())),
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

    /// The server certificate, PEM.
    pub fn server_cert_pem(&self) -> String {
        pem("CERTIFICATE", &self.server_cert_der)
    }

    /// The server's private key, PKCS #8 PEM (for handing the server
    /// identity to another TLS implementation in interoperability tests).
    pub fn server_key_pem(&self) -> Zeroizing<String> {
        Zeroizing::new(pem("PRIVATE KEY", &self.server_key_pkcs8))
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
    /// built on the Pure Rust provider with this PKI's key-exchange policy,
    /// verifying client certificates when required, offering `alpn`.
    ///
    /// # Errors
    ///
    /// [`NetError::Tls`] if rustls rejects the certificate or key,
    /// [`NetError::InvalidRootCertificate`] for an unusable client CA.
    pub fn server_config(&self, alpn: &[&[u8]]) -> Result<Arc<rustls::ServerConfig>, NetError> {
        let chain = vec![CertificateDer::from(self.server_cert_der.clone())];
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            self.server_key_pkcs8.as_slice().to_vec(),
        ));
        let provider = self.key_exchange.crypto_provider();
        let builder = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(self.key_exchange.protocol_versions())
            .map_err(NetError::Tls)?;
        let builder = match &self.client_roots {
            Some(roots_der) => {
                let mut roots = rustls::RootCertStore::empty();
                for der in roots_der {
                    roots
                        .add(CertificateDer::from(der.clone()))
                        .map_err(NetError::InvalidRootCertificate)?;
                }
                let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                    Arc::new(roots),
                    provider,
                )
                .build()
                .map_err(|e| pki_error("client certificate verifier", e))?;
                builder.with_client_cert_verifier(verifier)
            }
            None => builder.with_no_client_auth(),
        };
        let mut config = builder
            .with_single_cert(chain, key)
            .map_err(NetError::Tls)?;
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        Ok(Arc::new(config))
    }
}
