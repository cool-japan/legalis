//! Signing keys for CMS creation: the [`RawSigner`] trait a key store or
//! cloud KMS implements, and the in-memory [`SoftwareSigner`].

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use legalis_crypto::external::{ExternalPrivateKey, MlDsaParameterSet};
use zeroize::Zeroizing;

use crate::error::NetError;

use super::algorithm::{AlgorithmPolicy, ParsedSignatureAlgorithm, SignatureAlgorithm};
use super::certificate::Certificate;
use super::error::X509Error;
use super::pem;
use super::pkcs8::{self, KeyShape};
use super::public_key::EcCurve;

/// The future a [`RawSigner`] returns.
pub type SignFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, NetError>> + Send + 'a>>;

/// A private key that makes raw signatures, wherever it lives (memory, a
/// key store, a hardware module, a cloud KMS).
///
/// `sign` receives the complete message (for CMS: the DER `SET OF`
/// signed attributes) and returns the signature value exactly as X.509 /
/// CMS carry it: PKCS #1 v1.5 or PSS bytes for RSA, a DER
/// `Ecdsa-Sig-Value` for ECDSA, 64 bytes for Ed25519, the FIPS 204
/// encoding for ML-DSA (pure mode, empty context). An implementation that
/// can only sign digests hashes the message itself with
/// [`SignatureAlgorithm::hash`].
///
/// ```
/// use legalis_net::x509::{RawSigner, SignFuture, SignatureAlgorithm};
///
/// #[derive(Debug)]
/// struct Kms; // forwards to a remote key service
///
/// impl RawSigner for Kms {
///     fn signature_algorithm(&self) -> SignatureAlgorithm {
///         SignatureAlgorithm::EcdsaSha384
///     }
///     fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a> {
///         Box::pin(async move {
///             let _ = message;
///             Err(legalis_net::NetError::not_configured("KMS key"))
///         })
///     }
/// }
/// ```
pub trait RawSigner: Send + Sync + fmt::Debug {
    /// The algorithm of the signatures this key makes.
    fn signature_algorithm(&self) -> SignatureAlgorithm;

    /// Sign `message`.
    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a>;
}

/// An in-memory private key loaded from PKCS #8: Ed25519, ECDSA P-256 /
/// P-384 / P-521, RSA (2048 bits and more by default) and ML-DSA-44 / 65
/// / 87 (seed form). The key is zeroized on drop and never printed.
///
/// Default algorithms: Ed25519; ECDSA with SHA-256 / SHA-384 / SHA-512 by
/// curve; RSASSA-PSS with SHA-256 (choose
/// [`SignatureAlgorithm::RsaPkcs1Sha256`] with
/// [`SoftwareSigner::with_algorithm`] for PKCS #1 v1.5); ML-DSA of the
/// key's parameter set. ML-DSA signing is hedged (FIPS 204 section 3.4)
/// with fresh operating-system randomness.
///
/// The key is held, and every signature made, by
/// `legalis_crypto::external::ExternalPrivateKey`. Like every raw signer
/// of that crate, an Ed25519 key refuses a message that begins with the
/// framed-transcript prefix of `legalis-crypto`'s own signatures, so a
/// certificate or CMS signature can never be mistaken for one of them.
///
/// ```
/// use legalis_net::x509::{RawSigner, SignatureAlgorithm, SoftwareSigner};
///
/// let signer = SoftwareSigner::generate_ml_dsa_65()?;
/// assert_eq!(signer.signature_algorithm(), SignatureAlgorithm::MlDsa65);
/// assert!(!format!("{signer:?}").contains("seed"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
pub struct SoftwareSigner {
    key: ExternalPrivateKey,
    shape: KeyShape,
    algorithm: SignatureAlgorithm,
}

impl fmt::Debug for SoftwareSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoftwareSigner")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

fn crypto(what: &str, e: impl fmt::Display) -> NetError {
    NetError::Crypto {
        reason: format!("{what}: {e}"),
    }
}

fn compatible(key: KeyShape, algorithm: SignatureAlgorithm) -> bool {
    use SignatureAlgorithm as S;
    match key {
        KeyShape::Ed25519 => algorithm == S::Ed25519,
        KeyShape::Ec(_) => {
            matches!(algorithm, S::EcdsaSha256 | S::EcdsaSha384 | S::EcdsaSha512)
        }
        KeyShape::Rsa { .. } => matches!(
            algorithm,
            S::RsaPkcs1Sha256
                | S::RsaPkcs1Sha384
                | S::RsaPkcs1Sha512
                | S::RsaPssSha256
                | S::RsaPssSha384
                | S::RsaPssSha512
        ),
        KeyShape::MlDsa(set) => matches!(
            (set, algorithm),
            (MlDsaParameterSet::MlDsa44, S::MlDsa44)
                | (MlDsaParameterSet::MlDsa65, S::MlDsa65)
                | (MlDsaParameterSet::MlDsa87, S::MlDsa87)
        ),
    }
}

impl SoftwareSigner {
    /// Load a DER PKCS #8 private key.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`], [`X509Error::UnsupportedAlgorithm`] or
    /// [`X509Error::Unsupported`] (ML-DSA keys without their seed);
    /// [`X509Error::AlgorithmRefused`] for an RSA key below 2048 bits.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, NetError> {
        let (shape, key) = pkcs8::parse(der, &AlgorithmPolicy::default())?;
        let algorithm = default_algorithm(shape);
        Ok(Self {
            key,
            shape,
            algorithm,
        })
    }

    /// Load the single `PRIVATE KEY` block of a PEM text.
    ///
    /// # Errors
    ///
    /// [`X509Error::Malformed`] unless there is exactly one block; as
    /// [`SoftwareSigner::from_pkcs8_der`].
    pub fn from_pkcs8_pem(pem_text: &[u8]) -> Result<Self, NetError> {
        let blocks = pem::parse_blocks(pem_text)?;
        let mut keys = blocks.into_iter().filter(|b| b.label == "PRIVATE KEY");
        match (keys.next(), keys.next()) {
            (Some(block), None) => {
                let der = Zeroizing::new(block.der);
                Self::from_pkcs8_der(&der)
            }
            (None, _) => Err(X509Error::malformed("PEM", "no PRIVATE KEY block").into()),
            (Some(_), Some(_)) => {
                Err(X509Error::malformed("PEM", "more than one PRIVATE KEY block").into())
            }
        }
    }

    /// A fresh ML-DSA-44 key (FIPS 204 key generation from an
    /// operating-system seed).
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate_ml_dsa_44() -> Result<Self, NetError> {
        Self::generate_ml_dsa(MlDsaParameterSet::MlDsa44)
    }

    /// A fresh ML-DSA-65 key.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate_ml_dsa_65() -> Result<Self, NetError> {
        Self::generate_ml_dsa(MlDsaParameterSet::MlDsa65)
    }

    /// A fresh ML-DSA-87 key.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate_ml_dsa_87() -> Result<Self, NetError> {
        Self::generate_ml_dsa(MlDsaParameterSet::MlDsa87)
    }

    fn generate_ml_dsa(set: MlDsaParameterSet) -> Result<Self, NetError> {
        let key = ExternalPrivateKey::generate_ml_dsa(set).map_err(|e| crypto("ML-DSA key", e))?;
        let shape = KeyShape::MlDsa(set);
        Ok(Self {
            key,
            shape,
            algorithm: default_algorithm(shape),
        })
    }

    /// The PKCS #8 encoding of an ML-DSA key (seed form, RFC 9881), for
    /// storing a generated key; `None` for other key types.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn ml_dsa_pkcs8(&self) -> Option<Zeroizing<Vec<u8>>> {
        match self.shape {
            KeyShape::MlDsa(_) => self
                .key
                .to_pkcs8_der()
                .ok()
                .map(|der| Zeroizing::new(der.expose().to_vec())),
            _ => None,
        }
    }

    /// The SubjectPublicKeyInfo DER of the key: Ed25519, ML-DSA, RSA
    /// (`rsaEncryption`, NULL parameters), and ECDSA with the uncompressed
    /// point (`04 || X || Y`, RFC 5480 section 2.2). These are the bytes
    /// OpenSSL writes (`openssl pkey -pubout`) and the canonical form that
    /// `legalis_crypto::external::ExternalPublicKey::from_spki_der` reads;
    /// they are a stored format and do not change between releases.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the key is unusable.
    pub fn public_key_der(&self) -> Result<Vec<u8>, NetError> {
        use crate::asn1::Writer;
        let public = self.key.public_key().map_err(|e| crypto("public key", e))?;
        let missing = || crypto("public key", "no encoding for this key type");
        let (algorithm_oid, parameters, key): (&[u8], Option<&[u8]>, Vec<u8>) = match self.shape {
            KeyShape::Ed25519 => (
                super::oids::ED25519,
                None,
                public.raw_bytes().ok_or_else(missing)?.to_vec(),
            ),
            KeyShape::Ec(curve) => {
                let curve_oid = match curve {
                    EcCurve::P256 => super::oids::CURVE_P256,
                    EcCurve::P384 => super::oids::CURVE_P384,
                    EcCurve::P521 => super::oids::CURVE_P521,
                };
                (
                    super::oids::EC_PUBLIC_KEY,
                    Some(curve_oid),
                    public.ec_point(false).ok_or_else(missing)?,
                )
            }
            KeyShape::Rsa { .. } => (
                super::oids::RSA_ENCRYPTION,
                None,
                public.rsa_pkcs1_der().ok_or_else(missing)?,
            ),
            KeyShape::MlDsa(set) => (
                match set {
                    MlDsaParameterSet::MlDsa44 => super::oids::ML_DSA_44,
                    MlDsaParameterSet::MlDsa65 => super::oids::ML_DSA_65,
                    _ => super::oids::ML_DSA_87,
                },
                None,
                public.raw_bytes().ok_or_else(missing)?.to_vec(),
            ),
        };
        let rsa = matches!(self.shape, KeyShape::Rsa { .. });
        let mut w = Writer::new();
        w.sequence(|w| {
            w.sequence(|w| {
                w.oid(algorithm_oid);
                if let Some(p) = parameters {
                    w.oid(p);
                } else if rsa {
                    w.null();
                }
            });
            w.bit_string(&key);
        });
        Ok(w.into_bytes())
    }

    /// Use `algorithm` instead of the key's default.
    ///
    /// # Errors
    ///
    /// [`X509Error::KeyMismatch`] when the key cannot make such
    /// signatures (for example ECDSA with an RSA key); legacy SHA-1
    /// algorithms are never used for signing.
    pub fn with_algorithm(mut self, algorithm: SignatureAlgorithm) -> Result<Self, NetError> {
        if !compatible(self.shape, algorithm) {
            return Err(X509Error::KeyMismatch {
                reason: format!("this key cannot make {algorithm} signatures"),
            }
            .into());
        }
        self.algorithm = algorithm;
        Ok(self)
    }

    /// Check that this key belongs to `certificate`: a signature made now
    /// must verify with the certificate's public key.
    ///
    /// # Errors
    ///
    /// [`X509Error::KeyMismatch`] when it does not.
    pub fn check_certificate(&self, certificate: &Certificate) -> Result<(), NetError> {
        let probe = b"legalis-net x509 key / certificate pairing check";
        let signature = self.sign_now(probe)?;
        certificate
            .verify_signature_with(
                self.algorithm,
                probe,
                &signature,
                &AlgorithmPolicy::legacy_allow_sha1(),
            )
            .map_err(|_| {
                X509Error::KeyMismatch {
                    reason: "the private key does not belong to the certificate".to_string(),
                }
                .into()
            })
    }

    /// Sign synchronously (all software keys are local).
    pub(crate) fn sign_now(&self, message: &[u8]) -> Result<Vec<u8>, NetError> {
        if self.algorithm.is_legacy() {
            return Err(X509Error::refused(format!(
                "{} is never used to create signatures",
                self.algorithm
            ))
            .into());
        }
        // RSASSA-PSS salts are as long as the digest (RFC 4055 section 3.1,
        // the parameters `algorithm_identifier_der` writes).
        let scheme = ParsedSignatureAlgorithm {
            algorithm: self.algorithm,
            pss_salt: None,
        }
        .external_scheme()?;
        self.key
            .sign(&scheme, message)
            .map_err(|e| crypto(&format!("{} signing", self.algorithm), e))
    }
}

/// The default algorithm of a key: Ed25519; ECDSA with the curve's hash;
/// RSASSA-PSS with SHA-256; ML-DSA of the key's parameter set.
fn default_algorithm(shape: KeyShape) -> SignatureAlgorithm {
    match shape {
        KeyShape::Ed25519 => SignatureAlgorithm::Ed25519,
        KeyShape::Ec(EcCurve::P256) => SignatureAlgorithm::EcdsaSha256,
        KeyShape::Ec(EcCurve::P384) => SignatureAlgorithm::EcdsaSha384,
        KeyShape::Ec(EcCurve::P521) => SignatureAlgorithm::EcdsaSha512,
        KeyShape::Rsa { .. } => SignatureAlgorithm::RsaPssSha256,
        KeyShape::MlDsa(MlDsaParameterSet::MlDsa44) => SignatureAlgorithm::MlDsa44,
        KeyShape::MlDsa(MlDsaParameterSet::MlDsa65) => SignatureAlgorithm::MlDsa65,
        KeyShape::MlDsa(_) => SignatureAlgorithm::MlDsa87,
    }
}

impl RawSigner for SoftwareSigner {
    fn signature_algorithm(&self) -> SignatureAlgorithm {
        self.algorithm
    }

    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async move { self.sign_now(message) })
    }
}
