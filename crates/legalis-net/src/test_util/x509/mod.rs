//! A run-time test PKI for [`crate::x509`]: CAs, intermediates and end
//! entities with chosen key types, purposes, validity periods, name
//! constraints, policies and CRL distribution points, CRLs, and a CRL
//! server.
//!
//! Certificates are encoded by this module with the crate's DER writer
//! and signed by [`SoftwareSigner`]; keys come from `oxitls-rcgen`
//! (Ed25519, ECDSA P-256 / P-384, RSA 2048 / 4096) or are generated ML-DSA
//! keys. Nothing is mocked: every certificate and CRL is real and verifies
//! with any X.509 implementation (the interop tests check them with
//! OpenSSL).
//!
//! ```
//! use legalis_net::test_util::x509::{KeyKind, TestCa};
//! use legalis_net::x509::Purpose;
//!
//! let root = TestCa::new(KeyKind::EcdsaP256)?;
//! let intermediate = root.issue_intermediate("CN=Issuing CA", KeyKind::MlDsa44)?;
//! let leaf = intermediate.issue_end_entity("CN=Clerk", KeyKind::Ed25519, Purpose::document_signing())?;
//! assert_eq!(leaf.certificate().issuer(), intermediate.certificate().subject());
//! # Ok::<(), legalis_net::NetError>(())
//! ```

mod issue;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rcgen::PublicKeyData;
use zeroize::Zeroizing;

use crate::error::NetError;
use crate::test_util::{MockHttpServer, MockResponse};
use crate::x509::{Certificate, Crl, KeyPurpose, Purpose, RevocationReason, SoftwareSigner};

pub use issue::{CertificateSpec, Subtree};

/// Distinguishes the default names of the roots of one process.
static ROOT_NUMBER: AtomicU64 = AtomicU64::new(1);

const DAY: Duration = Duration::from_secs(86_400);

fn pki_error(what: &str, err: impl fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("x509 test PKI {what}: {err}"),
    }
}

/// The key type of a test certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyKind {
    /// Ed25519.
    Ed25519,
    /// ECDSA P-256 (signs with SHA-256).
    EcdsaP256,
    /// ECDSA P-384 (signs with SHA-384).
    EcdsaP384,
    /// RSA 2048 (signs with RSASSA-PSS SHA-256 by default).
    Rsa2048,
    /// RSA 2048 signing with PKCS #1 v1.5 SHA-256.
    Rsa2048Pkcs1,
    /// RSA 4096.
    Rsa4096,
    /// ML-DSA-44.
    MlDsa44,
    /// ML-DSA-65.
    MlDsa65,
    /// ML-DSA-87.
    MlDsa87,
}

/// A generated key: its signer, its SubjectPublicKeyInfo, and its PKCS #8
/// encoding (for handing to other tools).
pub struct TestKey {
    signer: Arc<SoftwareSigner>,
    spki: Vec<u8>,
    pkcs8: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for TestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestKey")
            .field("signer", &self.signer)
            .finish_non_exhaustive()
    }
}

impl TestKey {
    /// Generate a key.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation fails.
    pub fn generate(kind: KeyKind) -> Result<Self, NetError> {
        use oxitls_rcgen::keypair as k;
        let rcgen = |pkcs8: &[u8], spki: Vec<u8>| -> Result<Self, NetError> {
            Ok(Self {
                signer: Arc::new(SoftwareSigner::from_pkcs8_der(pkcs8)?),
                spki,
                pkcs8: Zeroizing::new(pkcs8.to_vec()),
            })
        };
        let key = match kind {
            KeyKind::Ed25519 => {
                let key = k::OxiEd25519Key::generate().map_err(|e| pki_error("Ed25519", e))?;
                rcgen(key.pkcs8_der(), key.subject_public_key_info())?
            }
            KeyKind::EcdsaP256 => {
                let key = k::OxiEcdsaP256Key::generate().map_err(|e| pki_error("P-256", e))?;
                rcgen(key.pkcs8_der(), key.subject_public_key_info())?
            }
            KeyKind::EcdsaP384 => {
                let key = k::OxiEcdsaP384Key::generate().map_err(|e| pki_error("P-384", e))?;
                rcgen(key.pkcs8_der(), key.subject_public_key_info())?
            }
            KeyKind::Rsa2048 | KeyKind::Rsa2048Pkcs1 => {
                let key = k::OxiRsa2048Key::generate().map_err(|e| pki_error("RSA", e))?;
                let mut test_key = rcgen(key.pkcs8_der(), key.subject_public_key_info())?;
                if kind == KeyKind::Rsa2048Pkcs1 {
                    let signer = SoftwareSigner::from_pkcs8_der(key.pkcs8_der())?
                        .with_algorithm(crate::x509::SignatureAlgorithm::RsaPkcs1Sha256)?;
                    test_key.signer = Arc::new(signer);
                }
                test_key
            }
            KeyKind::Rsa4096 => {
                let key = k::OxiRsa4096Key::generate().map_err(|e| pki_error("RSA", e))?;
                rcgen(key.pkcs8_der(), key.subject_public_key_info())?
            }
            KeyKind::MlDsa44 | KeyKind::MlDsa65 | KeyKind::MlDsa87 => {
                let signer = match kind {
                    KeyKind::MlDsa44 => SoftwareSigner::generate_ml_dsa_44()?,
                    KeyKind::MlDsa65 => SoftwareSigner::generate_ml_dsa_65()?,
                    _ => SoftwareSigner::generate_ml_dsa_87()?,
                };
                let spki = signer.public_key_der()?;
                let pkcs8 = signer
                    .ml_dsa_pkcs8()
                    .ok_or_else(|| pki_error("ML-DSA", "no seed"))?;
                Self {
                    signer: Arc::new(signer),
                    spki,
                    pkcs8,
                }
            }
        };
        Ok(key)
    }

    /// The signer.
    pub fn signer(&self) -> Arc<SoftwareSigner> {
        Arc::clone(&self.signer)
    }

    /// The DER SubjectPublicKeyInfo.
    pub fn spki_der(&self) -> &[u8] {
        &self.spki
    }

    /// The DER PKCS #8 private key.
    pub fn pkcs8_der(&self) -> &[u8] {
        &self.pkcs8
    }

    /// The PEM PKCS #8 private key.
    pub fn pkcs8_pem(&self) -> Zeroizing<String> {
        Zeroizing::new(crate::x509::pem_encode("PRIVATE KEY", &self.pkcs8))
    }
}

/// A test end entity: certificate and key.
#[derive(Debug, Clone)]
pub struct TestEndEntity {
    certificate: Certificate,
    key: Arc<TestKey>,
}

impl TestEndEntity {
    /// The certificate.
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    /// The key.
    pub fn key(&self) -> &TestKey {
        &self.key
    }

    /// A signer for the key (a fresh copy of the PKCS #8 key, using the
    /// key's default algorithm).
    ///
    /// # Errors
    ///
    /// As [`SoftwareSigner::from_pkcs8_der`].
    pub fn signer(&self) -> Result<SoftwareSigner, NetError> {
        let signer = SoftwareSigner::from_pkcs8_der(self.key.pkcs8_der())?;
        let algorithm = crate::x509::RawSigner::signature_algorithm(self.key.signer.as_ref());
        signer.with_algorithm(algorithm)
    }
}

/// A test certification authority (root or intermediate).
#[derive(Debug, Clone)]
pub struct TestCa {
    certificate: Certificate,
    key: Arc<TestKey>,
    serials: Arc<AtomicU64>,
    crl_url: Option<String>,
}

/// The serial-number source shared by every CA of one test PKI: each
/// certificate gets a distinct positive 9-byte serial.
fn next_serial(counter: &AtomicU64) -> Vec<u8> {
    let n = counter.fetch_add(1, Ordering::Relaxed);
    let mut serial = vec![0x11];
    serial.extend_from_slice(&n.to_be_bytes());
    serial
}

impl TestCa {
    /// A self-signed root CA named
    /// `CN=legalis-net test root <n> (<kind>),O=legalis-net` (`<n>` makes
    /// the names of the roots of one process distinct), valid from a day
    /// ago for ten years.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails.
    pub fn new(kind: KeyKind) -> Result<Self, NetError> {
        Self::root(
            CertificateSpec::ca(
                &format!(
                    "CN=legalis-net test root {} ({kind:?}),O=legalis-net",
                    ROOT_NUMBER.fetch_add(1, Ordering::Relaxed)
                ),
                kind,
            )
            .validity_days(-1, 3650),
        )
    }

    /// A self-signed root from `spec` (its key kind; `ca` is forced on).
    ///
    /// # Errors
    ///
    /// As [`TestCa::new`].
    pub fn root(spec: CertificateSpec) -> Result<Self, NetError> {
        let key = Arc::new(TestKey::generate(spec.key_kind())?);
        let serials = Arc::new(AtomicU64::new(1));
        let spec = spec.make_ca();
        let der = issue::encode(
            &spec,
            &key.spki,
            None,
            &next_serial(&serials),
            key.signer.as_ref(),
        )?;
        Ok(Self {
            certificate: Certificate::from_der(&der)?,
            key,
            serials,
            crl_url: None,
        })
    }

    /// The CA of `certificate` with an already generated key.
    pub(crate) fn from_parts(
        certificate: &[u8],
        pkcs8: &[u8],
        spki: Vec<u8>,
    ) -> Result<Self, NetError> {
        Ok(Self {
            certificate: Certificate::from_der(certificate)?,
            key: Arc::new(TestKey {
                signer: Arc::new(SoftwareSigner::from_pkcs8_der(pkcs8)?),
                spki,
                pkcs8: Zeroizing::new(pkcs8.to_vec()),
            }),
            serials: Arc::new(AtomicU64::new(1)),
            crl_url: None,
        })
    }

    /// Put `url` in the CRL distribution points of every certificate this
    /// CA issues from now on.
    #[must_use]
    pub fn with_crl_url(mut self, url: impl Into<String>) -> Self {
        self.crl_url = Some(url.into());
        self
    }

    /// The CA certificate.
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    /// The CA key.
    pub fn key(&self) -> &TestKey {
        &self.key
    }

    /// A shared handle to the CA key, for issuing another certificate for
    /// the same key with [`CertificateSpec::with_key`] (cross
    /// certificates).
    pub fn key_handle(&self) -> Arc<TestKey> {
        Arc::clone(&self.key)
    }

    fn sign(&self, spec: &CertificateSpec) -> Result<(Certificate, Arc<TestKey>), NetError> {
        let key = match spec.existing_key() {
            Some(key) => key,
            None => Arc::new(TestKey::generate(spec.key_kind())?),
        };
        let mut spec = spec.clone();
        if let Some(url) = &self.crl_url
            && spec.crl_urls().is_empty()
        {
            spec = spec.crl_url(url.clone());
        }
        let der = issue::encode(
            &spec,
            &key.spki,
            Some(&self.certificate),
            &next_serial(&self.serials),
            self.key.signer.as_ref(),
        )?;
        Ok((Certificate::from_der(&der)?, key))
    }

    /// Issue a certificate from `spec`.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key generation or signing fails.
    pub fn issue(&self, spec: &CertificateSpec) -> Result<TestEndEntity, NetError> {
        let (certificate, key) = self.sign(spec)?;
        Ok(TestEndEntity { certificate, key })
    }

    /// Issue an intermediate CA from `spec` (`ca` is forced on).
    ///
    /// # Errors
    ///
    /// As [`TestCa::issue`].
    pub fn issue_ca(&self, spec: &CertificateSpec) -> Result<TestCa, NetError> {
        let (certificate, key) = self.sign(&spec.clone().make_ca())?;
        Ok(TestCa {
            certificate,
            key,
            serials: Arc::clone(&self.serials),
            crl_url: None,
        })
    }

    /// Issue an intermediate CA named `subject` with a `kind` key, valid
    /// from a day ago for five years.
    ///
    /// # Errors
    ///
    /// As [`TestCa::issue`].
    pub fn issue_intermediate(&self, subject: &str, kind: KeyKind) -> Result<TestCa, NetError> {
        self.issue_ca(&CertificateSpec::ca(subject, kind).validity_days(-1, 1825))
    }

    /// Issue an end entity named `subject` with a `kind` key, fit for
    /// `purpose`, valid from a day ago for a year.
    ///
    /// # Errors
    ///
    /// As [`TestCa::issue`].
    pub fn issue_end_entity(
        &self,
        subject: &str,
        kind: KeyKind,
        purpose: Purpose,
    ) -> Result<TestEndEntity, NetError> {
        self.issue(&CertificateSpec::end_entity(subject, kind, &purpose).validity_days(-1, 365))
    }

    /// Start a CRL of this CA (version 2, `thisUpdate` an hour ago,
    /// `nextUpdate` in a week, CRL number 1).
    pub fn crl(&self) -> CrlSpec<'_> {
        let now = SystemTime::now();
        CrlSpec {
            ca: self,
            this_update: now.checked_sub(Duration::from_secs(3600)).unwrap_or(now),
            next_update: now.checked_add(DAY * 7),
            entries: Vec::new(),
            number: 1,
            idp_url: None,
        }
    }
}

/// A CRL being built by a [`TestCa`].
#[derive(Debug, Clone)]
pub struct CrlSpec<'a> {
    ca: &'a TestCa,
    this_update: SystemTime,
    next_update: Option<SystemTime>,
    entries: Vec<(Vec<u8>, SystemTime, Option<RevocationReason>)>,
    number: u64,
    idp_url: Option<String>,
}

impl CrlSpec<'_> {
    /// List `certificate` as revoked at `time` for `reason`.
    #[must_use]
    pub fn revoke(
        mut self,
        certificate: &Certificate,
        time: SystemTime,
        reason: Option<RevocationReason>,
    ) -> Self {
        self.entries
            .push((certificate.serial_number().to_vec(), time, reason));
        self
    }

    /// `thisUpdate`.
    #[must_use]
    pub fn this_update(mut self, time: SystemTime) -> Self {
        self.this_update = time;
        self
    }

    /// `nextUpdate` (`None` omits it).
    #[must_use]
    pub fn next_update(mut self, time: Option<SystemTime>) -> Self {
        self.next_update = time;
        self
    }

    /// The CRL number.
    #[must_use]
    pub fn number(mut self, number: u64) -> Self {
        self.number = number;
        self
    }

    /// Add an issuing-distribution-point extension naming `url`.
    #[must_use]
    pub fn issuing_distribution_point(mut self, url: impl Into<String>) -> Self {
        self.idp_url = Some(url.into());
        self
    }

    /// Sign and parse the CRL.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if signing fails.
    pub fn build(self) -> Result<Crl, NetError> {
        let der = issue::encode_crl(
            &self.ca.certificate,
            self.ca.key.signer.as_ref(),
            self.this_update,
            self.next_update,
            &self.entries,
            self.number,
            self.idp_url.as_deref(),
        )?;
        Crl::from_der(&der)
    }
}

/// Serve CRLs over HTTP from a [`MockHttpServer`]: `GET <path>` answers
/// the DER CRL with `application/pkix-crl`.
///
/// # Errors
///
/// Whatever [`MockHttpServer::start`] reports.
pub fn serve_crls(crls: &[(&str, &Crl)]) -> Result<MockHttpServer, NetError> {
    let server = MockHttpServer::start()?;
    for (path, crl) in crls {
        server.on("GET", path).respond(
            MockResponse::new(200)
                .header("content-type", "application/pkix-crl")
                .body(crl.as_der().to_vec()),
        );
    }
    Ok(server)
}

/// The key purposes and key usage a [`Purpose`] calls for, as a test
/// certificate should carry them.
pub(crate) fn purpose_profile(purpose: &Purpose) -> (Vec<KeyPurpose>, bool) {
    match purpose.extended_key_usage() {
        Some(p) => (vec![p.clone()], purpose.exclusive_critical_eku()),
        None => (Vec::new(), false),
    }
}
