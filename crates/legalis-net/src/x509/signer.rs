//! Signing keys for CMS creation: the [`RawSigner`] trait a key store or
//! cloud KMS implements, and the in-memory [`SoftwareSigner`].

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::SeedableRng as _;
use zeroize::Zeroizing;

use crate::error::NetError;

use super::algorithm::{AlgorithmPolicy, SignatureAlgorithm};
use super::certificate::Certificate;
use super::error::X509Error;
use super::pem;
use super::pkcs8::{self, MlDsaLevel, PrivateKey};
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
/// ```
/// use legalis_net::x509::{RawSigner, SignatureAlgorithm, SoftwareSigner};
///
/// let signer = SoftwareSigner::generate_ml_dsa_65()?;
/// assert_eq!(signer.signature_algorithm(), SignatureAlgorithm::MlDsa65);
/// assert!(!format!("{signer:?}").contains("seed"));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
pub struct SoftwareSigner {
    key: PrivateKey,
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

fn os_rng() -> Result<ChaCha20Rng, NetError> {
    let seed =
        Zeroizing::new(oxicrypto_rand::random_bytes(32).map_err(|e| crypto("random source", e))?);
    let array: [u8; 32] = seed
        .as_slice()
        .try_into()
        .map_err(|_| crypto("random source", "short read"))?;
    let array = Zeroizing::new(array);
    Ok(ChaCha20Rng::from_seed(*array))
}

/// A one-shot generator that yields a stored 32-byte seed, so that a key
/// generation function derives the public key of an existing seed. Any
/// other request fails.
struct SeedFeeder(Option<Zeroizing<[u8; 32]>>);

#[derive(Debug)]
struct SeedFeederExhausted;

impl fmt::Display for SeedFeederExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the seed was already used")
    }
}

impl std::error::Error for SeedFeederExhausted {}

impl rand_chacha::rand_core::TryRng for SeedFeeder {
    type Error = SeedFeederExhausted;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Err(SeedFeederExhausted)
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Err(SeedFeederExhausted)
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        match self.0.take() {
            Some(seed) if dst.len() == seed.len() => {
                dst.copy_from_slice(seed.as_slice());
                Ok(())
            }
            _ => Err(SeedFeederExhausted),
        }
    }
}

impl rand_chacha::rand_core::TryCryptoRng for SeedFeeder {}

fn compatible(key: &PrivateKey, algorithm: SignatureAlgorithm) -> bool {
    use SignatureAlgorithm as S;
    match key {
        PrivateKey::Ed25519(_) => algorithm == S::Ed25519,
        PrivateKey::Ec { .. } => {
            matches!(algorithm, S::EcdsaSha256 | S::EcdsaSha384 | S::EcdsaSha512)
        }
        PrivateKey::Rsa(_) => matches!(
            algorithm,
            S::RsaPkcs1Sha256
                | S::RsaPkcs1Sha384
                | S::RsaPkcs1Sha512
                | S::RsaPssSha256
                | S::RsaPssSha384
                | S::RsaPssSha512
        ),
        PrivateKey::MlDsa { level, .. } => matches!(
            (level, algorithm),
            (MlDsaLevel::L44, S::MlDsa44)
                | (MlDsaLevel::L65, S::MlDsa65)
                | (MlDsaLevel::L87, S::MlDsa87)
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
        let key = pkcs8::parse(der)?;
        let algorithm = match &key {
            PrivateKey::Ed25519(_) => SignatureAlgorithm::Ed25519,
            PrivateKey::Ec { curve, .. } => match curve {
                EcCurve::P256 => SignatureAlgorithm::EcdsaSha256,
                EcCurve::P384 => SignatureAlgorithm::EcdsaSha384,
                EcCurve::P521 => SignatureAlgorithm::EcdsaSha512,
            },
            PrivateKey::Rsa(rsa_key) => {
                use rsa::traits::PublicKeyParts as _;
                let bits = rsa_key.n().bit_width() as usize;
                AlgorithmPolicy::default().check_rsa_bits(bits)?;
                SignatureAlgorithm::RsaPssSha256
            }
            PrivateKey::MlDsa { level, .. } => match level {
                MlDsaLevel::L44 => SignatureAlgorithm::MlDsa44,
                MlDsaLevel::L65 => SignatureAlgorithm::MlDsa65,
                MlDsaLevel::L87 => SignatureAlgorithm::MlDsa87,
            },
        };
        Ok(Self { key, algorithm })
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
        Self::generate_ml_dsa(MlDsaLevel::L44)
    }

    /// A fresh ML-DSA-65 key.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate_ml_dsa_65() -> Result<Self, NetError> {
        Self::generate_ml_dsa(MlDsaLevel::L65)
    }

    /// A fresh ML-DSA-87 key.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate_ml_dsa_87() -> Result<Self, NetError> {
        Self::generate_ml_dsa(MlDsaLevel::L87)
    }

    fn generate_ml_dsa(level: MlDsaLevel) -> Result<Self, NetError> {
        let bytes = Zeroizing::new(
            oxicrypto_rand::random_bytes(32).map_err(|e| crypto("random source", e))?,
        );
        let seed: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| crypto("random source", "short read"))?;
        let algorithm = match level {
            MlDsaLevel::L44 => SignatureAlgorithm::MlDsa44,
            MlDsaLevel::L65 => SignatureAlgorithm::MlDsa65,
            MlDsaLevel::L87 => SignatureAlgorithm::MlDsa87,
        };
        Ok(Self {
            key: PrivateKey::MlDsa {
                level,
                seed: Zeroizing::new(seed),
            },
            algorithm,
        })
    }

    /// The PKCS #8 encoding of an ML-DSA key (seed form, RFC 9881), for
    /// storing a generated key; `None` for other key types.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn ml_dsa_pkcs8(&self) -> Option<Zeroizing<Vec<u8>>> {
        match &self.key {
            PrivateKey::MlDsa { level, seed } => Some(pkcs8::encode_ml_dsa_seed(*level, seed)),
            _ => None,
        }
    }

    /// The SubjectPublicKeyInfo DER of the key, when it can be derived
    /// (Ed25519, ML-DSA, RSA, and ECDSA with a compressed point).
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the key is unusable.
    pub fn public_key_der(&self) -> Result<Vec<u8>, NetError> {
        use crate::asn1::Writer;
        let (algorithm_oid, parameters, key): (&[u8], Option<&[u8]>, Vec<u8>) = match &self.key {
            PrivateKey::Ed25519(seed) => {
                // RFC 8032 key generation from the stored seed: the
                // generator is fed exactly that seed.
                let mut feeder = SeedFeeder(Some(Zeroizing::new(**seed)));
                let (_, public) = oxicrypto_sig::ed25519_generate_keypair(&mut feeder)
                    .map_err(|e| crypto("Ed25519 key", e))?;
                (super::oids::ED25519, None, public.to_vec())
            }
            PrivateKey::Ec { curve, scalar } => {
                let (point, curve_oid) = match curve {
                    EcCurve::P256 => (
                        oxicrypto_sig::EcdsaP256Signer::from_bytes(scalar)
                            .map_err(|e| crypto("P-256 key", e))?
                            .verifying_key_bytes(),
                        super::oids::CURVE_P256,
                    ),
                    EcCurve::P384 => (
                        oxicrypto_sig::EcdsaP384Signer::from_bytes(scalar)
                            .map_err(|e| crypto("P-384 key", e))?
                            .verifying_key_bytes(),
                        super::oids::CURVE_P384,
                    ),
                    EcCurve::P521 => (
                        oxicrypto_sig::EcdsaP521Signer::from_bytes(scalar)
                            .map_err(|e| crypto("P-521 key", e))?
                            .verifying_key_bytes(),
                        super::oids::CURVE_P521,
                    ),
                };
                (super::oids::EC_PUBLIC_KEY, Some(curve_oid), point)
            }
            PrivateKey::Rsa(rsa_key) => {
                use rsa::pkcs1::EncodeRsaPublicKey as _;
                let public = rsa_key.as_ref().as_ref().clone();
                let der = public.to_pkcs1_der().map_err(|e| crypto("RSA key", e))?;
                (super::oids::RSA_ENCRYPTION, None, der.as_bytes().to_vec())
            }
            PrivateKey::MlDsa { level, seed } => {
                use oxicrypto_pq::mldsa::{SigningKey44, SigningKey65, SigningKey87};
                let (oid, key) = match level {
                    MlDsaLevel::L44 => (
                        super::oids::ML_DSA_44,
                        SigningKey44::from_bytes(seed.as_slice())
                            .map_err(|e| crypto("ML-DSA key", e))?
                            .verifying_key()
                            .to_bytes(),
                    ),
                    MlDsaLevel::L65 => (
                        super::oids::ML_DSA_65,
                        SigningKey65::from_bytes(seed.as_slice())
                            .map_err(|e| crypto("ML-DSA key", e))?
                            .verifying_key()
                            .to_bytes(),
                    ),
                    MlDsaLevel::L87 => (
                        super::oids::ML_DSA_87,
                        SigningKey87::from_bytes(seed.as_slice())
                            .map_err(|e| crypto("ML-DSA key", e))?
                            .verifying_key()
                            .to_bytes(),
                    ),
                };
                (oid, None, key)
            }
        };
        let rsa = matches!(self.key, PrivateKey::Rsa(_));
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
        if !compatible(&self.key, algorithm) {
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
        use SignatureAlgorithm as S;
        match (&self.key, self.algorithm) {
            (PrivateKey::Ed25519(seed), _) => {
                use oxicrypto_core::Signer as _;
                let mut out = [0_u8; 64];
                oxicrypto_sig::Ed25519
                    .sign(seed.as_slice(), message, &mut out)
                    .map_err(|e| crypto("Ed25519 signing", e))?;
                Ok(out.to_vec())
            }
            (PrivateKey::Ec { curve, scalar }, algorithm) => {
                let hash: &dyn oxicrypto_core::Hash = match algorithm {
                    S::EcdsaSha384 => &oxicrypto_hash::Sha384,
                    S::EcdsaSha512 => &oxicrypto_hash::Sha512,
                    _ => &oxicrypto_hash::Sha256,
                };
                let result = match curve {
                    EcCurve::P256 => oxicrypto_sig::EcdsaP256Signer::from_bytes(scalar)
                        .and_then(|k| k.sign_with_hash(hash, message)),
                    EcCurve::P384 => oxicrypto_sig::EcdsaP384Signer::from_bytes(scalar)
                        .and_then(|k| k.sign_with_hash(hash, message)),
                    EcCurve::P521 => oxicrypto_sig::EcdsaP521Signer::from_bytes(scalar)
                        .and_then(|k| k.sign_with_hash(hash, message)),
                };
                result.map_err(|e| crypto("ECDSA signing", e))
            }
            (PrivateKey::Rsa(rsa_key), algorithm) => {
                use rsa::signature::{RandomizedSigner as _, SignatureEncoding as _, Signer as _};
                let key = rsa_key.as_ref().clone();
                let fail = |e: rsa::signature::Error| crypto("RSA signing", e);
                let bytes = match algorithm {
                    S::RsaPkcs1Sha256 => rsa::pkcs1v15::SigningKey::<rsa::sha2::Sha256>::new(key)
                        .try_sign(message)
                        .map_err(fail)?
                        .to_vec(),
                    S::RsaPkcs1Sha384 => rsa::pkcs1v15::SigningKey::<rsa::sha2::Sha384>::new(key)
                        .try_sign(message)
                        .map_err(fail)?
                        .to_vec(),
                    S::RsaPkcs1Sha512 => rsa::pkcs1v15::SigningKey::<rsa::sha2::Sha512>::new(key)
                        .try_sign(message)
                        .map_err(fail)?
                        .to_vec(),
                    S::RsaPssSha384 => {
                        let mut rng = os_rng()?;
                        rsa::pss::SigningKey::<rsa::sha2::Sha384>::new_with_salt_len(key, 48)
                            .try_sign_with_rng(&mut rng, message)
                            .map_err(fail)?
                            .to_vec()
                    }
                    S::RsaPssSha512 => {
                        let mut rng = os_rng()?;
                        rsa::pss::SigningKey::<rsa::sha2::Sha512>::new_with_salt_len(key, 64)
                            .try_sign_with_rng(&mut rng, message)
                            .map_err(fail)?
                            .to_vec()
                    }
                    _ => {
                        let mut rng = os_rng()?;
                        rsa::pss::SigningKey::<rsa::sha2::Sha256>::new_with_salt_len(key, 32)
                            .try_sign_with_rng(&mut rng, message)
                            .map_err(fail)?
                            .to_vec()
                    }
                };
                Ok(bytes)
            }
            (PrivateKey::MlDsa { level, seed }, _) => {
                let mut rng = os_rng()?;
                let (len, result) = match level {
                    MlDsaLevel::L44 => {
                        let mut out = vec![0_u8; oxicrypto_pq::mldsa::MlDsa44::SIGNATURE_LEN];
                        let r = oxicrypto_pq::mldsa::mldsa44_sign_ctx(
                            seed.as_slice(),
                            message,
                            b"",
                            &mut out,
                            &mut rng,
                        );
                        (r, out)
                    }
                    MlDsaLevel::L65 => {
                        let mut out = vec![0_u8; oxicrypto_pq::mldsa::MlDsa65::SIGNATURE_LEN];
                        let r = oxicrypto_pq::mldsa::mldsa65_sign_ctx(
                            seed.as_slice(),
                            message,
                            b"",
                            &mut out,
                            &mut rng,
                        );
                        (r, out)
                    }
                    MlDsaLevel::L87 => {
                        let mut out = vec![0_u8; oxicrypto_pq::mldsa::MlDsa87::SIGNATURE_LEN];
                        let r = oxicrypto_pq::mldsa::mldsa87_sign_ctx(
                            seed.as_slice(),
                            message,
                            b"",
                            &mut out,
                            &mut rng,
                        );
                        (r, out)
                    }
                };
                let mut out = result;
                let written = len.map_err(|e| crypto("ML-DSA signing", e))?;
                out.truncate(written);
                Ok(out)
            }
        }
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
