//! Identifiers of the external signature schemes, key types and the key
//! acceptance policy.

use std::fmt;

use crate::classical::{ClassicalDigest, LEGACY_MIN_RSA_BITS, MAX_RSA_BITS, MIN_RSA_BITS};
use crate::error::{CryptoError, Result};

/// Largest RSASSA-PSS salt accepted, in bytes (an 8192-bit modulus leaves
/// room for at most 1024 − 2 − 64 bytes; anything longer is refused before
/// the key is consulted).
pub const MAX_PSS_SALT_LEN: usize = 512;

/// Longest FIPS 204 context string (`ctx`), in bytes.
pub const MAX_ML_DSA_CONTEXT_LEN: usize = 255;

/// The context prefix that raw ML-DSA entry points refuse: every context
/// this crate uses for its own framed signatures starts with it
/// (`"legalis-crypto/sign/v1"`), so a raw signature can never be made, or
/// accepted, in the crate's own domain.
pub const RESERVED_CONTEXT_PREFIX: &[u8] = b"legalis-crypto/";

/// The SHA-2 digest an external scheme hashes the message with.
///
/// SHA-1 is not a value of this type: the legacy SHA-1 schemes have their
/// own constructors ([`ExternalScheme::legacy_rsa_pkcs1v15_sha1`],
/// [`ExternalScheme::legacy_ecdsa_sha1`]), verify only, and only under
/// [`ExternalKeyPolicy::legacy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExternalDigest {
    /// SHA-256 (FIPS 180-4).
    Sha256,
    /// SHA-384 (FIPS 180-4).
    Sha384,
    /// SHA-512 (FIPS 180-4).
    Sha512,
}

impl ExternalDigest {
    /// The digest length in bytes.
    #[must_use]
    pub const fn output_len(self) -> usize {
        match self {
            ExternalDigest::Sha256 => 32,
            ExternalDigest::Sha384 => 48,
            ExternalDigest::Sha512 => 64,
        }
    }

    /// The name (`"SHA-256"`, `"SHA-384"`, `"SHA-512"`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ExternalDigest::Sha256 => "SHA-256",
            ExternalDigest::Sha384 => "SHA-384",
            ExternalDigest::Sha512 => "SHA-512",
        }
    }

    /// The digest of `data`.
    #[must_use]
    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        self.internal().digest(data)
    }

    pub(crate) const fn internal(self) -> ClassicalDigest {
        match self {
            ExternalDigest::Sha256 => ClassicalDigest::Sha256,
            ExternalDigest::Sha384 => ClassicalDigest::Sha384,
            ExternalDigest::Sha512 => ClassicalDigest::Sha512,
        }
    }
}

impl fmt::Display for ExternalDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// How an ECDSA signature is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EcdsaEncoding {
    /// ASN.1 DER `Ecdsa-Sig-Value` (X.509, CMS, XML-DSig with DER, TLS).
    /// Verification requires the canonical DER encoding.
    Der,
    /// Fixed-width `r ‖ s` (IEEE P1363; JWS, XML-DSig, PKCS #11, cloud
    /// KMS).
    Fixed,
}

/// An ML-DSA parameter set (FIPS 204). Post-quantum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MlDsaParameterSet {
    /// ML-DSA-44, NIST category 2.
    MlDsa44,
    /// ML-DSA-65, NIST category 3.
    MlDsa65,
    /// ML-DSA-87, NIST category 5.
    MlDsa87,
}

impl MlDsaParameterSet {
    /// The encoded public-key length in bytes.
    #[must_use]
    pub const fn public_key_len(self) -> usize {
        match self {
            MlDsaParameterSet::MlDsa44 => 1312,
            MlDsaParameterSet::MlDsa65 => 1952,
            MlDsaParameterSet::MlDsa87 => 2592,
        }
    }

    /// The signature length in bytes.
    #[must_use]
    pub const fn signature_len(self) -> usize {
        match self {
            MlDsaParameterSet::MlDsa44 => 2420,
            MlDsaParameterSet::MlDsa65 => 3309,
            MlDsaParameterSet::MlDsa87 => 4627,
        }
    }

    /// The name (`"ML-DSA-44"`, `"ML-DSA-65"`, `"ML-DSA-87"`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            MlDsaParameterSet::MlDsa44 => "ML-DSA-44",
            MlDsaParameterSet::MlDsa65 => "ML-DSA-65",
            MlDsaParameterSet::MlDsa87 => "ML-DSA-87",
        }
    }
}

impl fmt::Display for MlDsaParameterSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The type of an [`super::ExternalPublicKey`] or
/// [`super::ExternalPrivateKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExternalKeyType {
    /// RSA (1024 to 8192 bits; below 2048 only under
    /// [`ExternalKeyPolicy::legacy`]). Classical only.
    Rsa,
    /// ECDSA over NIST P-256. Classical only.
    EcP256,
    /// ECDSA over NIST P-384. Classical only.
    EcP384,
    /// ECDSA over NIST P-521. Classical only.
    EcP521,
    /// Ed25519 (RFC 8032). Classical only.
    Ed25519,
    /// Ed448 (RFC 8032), verification only. Classical only.
    Ed448,
    /// ML-DSA (FIPS 204). Post-quantum.
    MlDsa(MlDsaParameterSet),
}

impl ExternalKeyType {
    /// `true` for ML-DSA.
    #[must_use]
    pub const fn is_post_quantum(self) -> bool {
        matches!(self, ExternalKeyType::MlDsa(_))
    }
}

impl fmt::Display for ExternalKeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExternalKeyType::Rsa => f.write_str("RSA"),
            ExternalKeyType::EcP256 => f.write_str("ECDSA P-256"),
            ExternalKeyType::EcP384 => f.write_str("ECDSA P-384"),
            ExternalKeyType::EcP521 => f.write_str("ECDSA P-521"),
            ExternalKeyType::Ed25519 => f.write_str("Ed25519"),
            ExternalKeyType::Ed448 => f.write_str("Ed448"),
            ExternalKeyType::MlDsa(set) => f.write_str(set.name()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum SchemeKind {
    RsaPkcs1v15(ClassicalDigest),
    RsaPss {
        hash: ClassicalDigest,
        salt_len: usize,
    },
    Ecdsa {
        hash: ClassicalDigest,
        encoding: EcdsaEncoding,
    },
    Ed25519,
    Ed448,
    MlDsa {
        set: MlDsaParameterSet,
        context: Vec<u8>,
    },
}

/// A signature scheme in the exact form an external standard dictates
/// (X.509 / CMS, XML-DSig, JOSE, cloud KMS, PKCS #11).
///
/// Nothing here carries this crate's transcript framing: these schemes
/// sign the caller's bytes exactly. Use [`crate::sign`] for the crate's own
/// signatures (hybrid and post-quantum by default).
///
/// | Constructor | Signature | Post-quantum |
/// |---|---|---|
/// | [`ExternalScheme::rsa_pkcs1v15`] | RSASSA-PKCS1-v1_5, SHA-2 | no |
/// | [`ExternalScheme::rsa_pss`] | RSASSA-PSS, MGF1 with the same hash, stated salt, trailer `0xbc` | no |
/// | [`ExternalScheme::ecdsa`] | ECDSA with SHA-2 on any supported curve, DER or `r ‖ s` | no |
/// | [`ExternalScheme::ed25519`] / [`ExternalScheme::ed448`] | pure EdDSA (RFC 8032) | no |
/// | [`ExternalScheme::ml_dsa`] | pure ML-DSA with a caller context (RFC 9881 uses the empty one) | yes |
/// | [`ExternalScheme::legacy_rsa_pkcs1v15_sha1`] / [`ExternalScheme::legacy_ecdsa_sha1`] | SHA-1, verification only | no |
///
/// # Example
///
/// ```
/// use legalis_crypto::external::{ExternalDigest, ExternalScheme, MlDsaParameterSet};
///
/// let pss = ExternalScheme::rsa_pss(ExternalDigest::Sha256, 32)?;
/// assert!(!pss.is_post_quantum());
/// let pq = ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa65, b"")?;
/// assert!(pq.is_post_quantum());
/// // The crate's own context is reserved for framed signatures.
/// assert!(ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa65, b"legalis-crypto/sign/v1").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternalScheme {
    pub(crate) kind: SchemeKind,
}

/// Refuses a raw ML-DSA context that is too long or starts with
/// [`RESERVED_CONTEXT_PREFIX`].
pub(crate) fn check_raw_context(context: &[u8]) -> Result<()> {
    if context.len() > MAX_ML_DSA_CONTEXT_LEN {
        return Err(CryptoError::malformed(
            "ML-DSA context",
            "longer than 255 bytes",
        ));
    }
    if context.starts_with(RESERVED_CONTEXT_PREFIX) {
        return Err(CryptoError::malformed(
            "ML-DSA context",
            "contexts starting with \"legalis-crypto/\" are reserved for this crate's framed signatures",
        ));
    }
    Ok(())
}

impl ExternalScheme {
    /// RSASSA-PKCS1-v1_5 (RFC 8017 §8.2) with `digest`.
    #[must_use]
    pub fn rsa_pkcs1v15(digest: ExternalDigest) -> Self {
        Self {
            kind: SchemeKind::RsaPkcs1v15(digest.internal()),
        }
    }

    /// RSASSA-PSS (RFC 8017 §8.1) with `digest`, MGF1 over the same digest,
    /// exactly `salt_len` bytes of salt and trailer field `0xbc`. Signing
    /// supports only `salt_len == digest.output_len()` (RFC 4055's
    /// recommendation); verification accepts any stated length.
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] above [`MAX_PSS_SALT_LEN`].
    pub fn rsa_pss(digest: ExternalDigest, salt_len: usize) -> Result<Self> {
        if salt_len > MAX_PSS_SALT_LEN {
            return Err(CryptoError::limit(format!(
                "RSASSA-PSS salt longer than {MAX_PSS_SALT_LEN} bytes"
            )));
        }
        Ok(Self {
            kind: SchemeKind::RsaPss {
                hash: digest.internal(),
                salt_len,
            },
        })
    }

    /// ECDSA (FIPS 186-5) with `digest` on whatever curve the key has;
    /// signatures in `encoding`. A digest shorter than the curve order is
    /// used as an integer without truncation (FIPS 186-5 §6.4.1), a longer
    /// one is truncated to the order's bit length.
    #[must_use]
    pub fn ecdsa(digest: ExternalDigest, encoding: EcdsaEncoding) -> Self {
        Self {
            kind: SchemeKind::Ecdsa {
                hash: digest.internal(),
                encoding,
            },
        }
    }

    /// Pure Ed25519 (RFC 8032 §5.1).
    #[must_use]
    pub fn ed25519() -> Self {
        Self {
            kind: SchemeKind::Ed25519,
        }
    }

    /// Pure Ed448 (RFC 8032 §5.2) with an empty context; verification
    /// only.
    #[must_use]
    pub fn ed448() -> Self {
        Self {
            kind: SchemeKind::Ed448,
        }
    }

    /// Pure ML-DSA (FIPS 204 Algorithms 2 / 3) of `set` with the FIPS 204
    /// context string `context` (X.509 and CMS, RFC 9881 / RFC 9882, use
    /// the empty context).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a context over 255 bytes or one that
    /// starts with [`RESERVED_CONTEXT_PREFIX`] (the crate's own framed
    /// signatures use such a context; a raw signature must never stand in
    /// for one).
    pub fn ml_dsa(set: MlDsaParameterSet, context: &[u8]) -> Result<Self> {
        check_raw_context(context)?;
        Ok(Self {
            kind: SchemeKind::MlDsa {
                set,
                context: context.to_vec(),
            },
        })
    }

    /// **Legacy**: RSASSA-PKCS1-v1_5 with SHA-1, for verifying signatures
    /// made before SHA-1 was withdrawn. Accepted only by a key used under
    /// [`ExternalKeyPolicy::legacy`]; never used for signing. SHA-1
    /// collisions are practical.
    #[must_use]
    pub fn legacy_rsa_pkcs1v15_sha1() -> Self {
        Self {
            kind: SchemeKind::RsaPkcs1v15(ClassicalDigest::Sha1),
        }
    }

    /// **Legacy**: ECDSA with SHA-1; as for
    /// [`ExternalScheme::legacy_rsa_pkcs1v15_sha1`].
    #[must_use]
    pub fn legacy_ecdsa_sha1(encoding: EcdsaEncoding) -> Self {
        Self {
            kind: SchemeKind::Ecdsa {
                hash: ClassicalDigest::Sha1,
                encoding,
            },
        }
    }

    /// `true` for the SHA-1 schemes.
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        matches!(
            self.kind,
            SchemeKind::RsaPkcs1v15(ClassicalDigest::Sha1)
                | SchemeKind::Ecdsa {
                    hash: ClassicalDigest::Sha1,
                    ..
                }
        )
    }

    /// `true` for ML-DSA.
    #[must_use]
    pub fn is_post_quantum(&self) -> bool {
        matches!(self.kind, SchemeKind::MlDsa { .. })
    }

    /// The length of the digest an RSA or ECDSA scheme signs (`None` for
    /// EdDSA and ML-DSA, which take the whole message).
    #[must_use]
    pub fn digest_len(&self) -> Option<usize> {
        match &self.kind {
            SchemeKind::RsaPkcs1v15(hash)
            | SchemeKind::RsaPss { hash, .. }
            | SchemeKind::Ecdsa { hash, .. } => Some(hash.len()),
            _ => None,
        }
    }

    /// The message digest of an RSA or ECDSA scheme (`None` otherwise).
    pub(crate) fn hash(&self) -> Option<ClassicalDigest> {
        match &self.kind {
            SchemeKind::RsaPkcs1v15(hash)
            | SchemeKind::RsaPss { hash, .. }
            | SchemeKind::Ecdsa { hash, .. } => Some(*hash),
            _ => None,
        }
    }

    /// A short name for errors and diagnostics.
    #[must_use]
    pub fn name(&self) -> String {
        let hash_name = |h: &ClassicalDigest| match h {
            ClassicalDigest::Sha1 => "SHA-1",
            ClassicalDigest::Sha256 => "SHA-256",
            ClassicalDigest::Sha384 => "SHA-384",
            ClassicalDigest::Sha512 => "SHA-512",
        };
        match &self.kind {
            SchemeKind::RsaPkcs1v15(h) => format!("RSASSA-PKCS1-v1_5 {}", hash_name(h)),
            SchemeKind::RsaPss { hash, salt_len } => {
                format!("RSASSA-PSS {} salt {salt_len}", hash_name(hash))
            }
            SchemeKind::Ecdsa { hash, .. } => format!("ECDSA {}", hash_name(hash)),
            SchemeKind::Ed25519 => "Ed25519".to_owned(),
            SchemeKind::Ed448 => "Ed448".to_owned(),
            SchemeKind::MlDsa { set, .. } => set.name().to_owned(),
        }
    }
}

impl fmt::Display for ExternalScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

/// Which keys and legacy schemes are acceptable: **the one RSA acceptance
/// policy of the workspace** (shared with [`crate::classical`] and
/// [`crate::jwt`]).
///
/// Every RSA key, under every policy, has a modulus of 1024 to 8192 bits
/// without leading zero octets, odd; and an odd public exponent of at least
/// 3 and at most 32 bits. EC points are on their curve and not the
/// identity; Ed25519 keys are canonical and not of small order.
///
/// * [`ExternalKeyPolicy::default`]: RSA from 2048 bits
///   ([`crate::classical::MIN_RSA_BITS`]), SHA-1 refused.
/// * [`ExternalKeyPolicy::legacy`]: RSA from 1024 bits and the SHA-1
///   schemes accepted for **verification**, for documents signed before
///   those were withdrawn (NIST PKITS, archives). Never a default.
///
/// # Example
///
/// ```
/// use legalis_crypto::external::ExternalKeyPolicy;
///
/// let strict = ExternalKeyPolicy::default().with_min_rsa_bits(3072)?;
/// assert_eq!(strict.min_rsa_bits(), 3072);
/// assert!(ExternalKeyPolicy::default().with_min_rsa_bits(1024).is_err());
/// assert!(ExternalKeyPolicy::legacy().allows_sha1());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExternalKeyPolicy {
    min_rsa_bits: usize,
    legacy: bool,
}

impl Default for ExternalKeyPolicy {
    fn default() -> Self {
        Self {
            min_rsa_bits: MIN_RSA_BITS,
            legacy: false,
        }
    }
}

impl ExternalKeyPolicy {
    /// The legacy policy: RSA from 1024 bits, SHA-1 accepted for
    /// verification. Use it only for documents whose existence before the
    /// SHA-1 collision attacks is otherwise established.
    #[must_use]
    pub fn legacy() -> Self {
        Self {
            min_rsa_bits: LEGACY_MIN_RSA_BITS,
            legacy: true,
        }
    }

    /// Requires RSA keys of at least `bits`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] below 2048 bits under the default policy
    /// (1024 under the legacy one) or above
    /// [`crate::classical::MAX_RSA_BITS`].
    pub fn with_min_rsa_bits(mut self, bits: usize) -> Result<Self> {
        let floor = if self.legacy {
            LEGACY_MIN_RSA_BITS
        } else {
            MIN_RSA_BITS
        };
        if bits < floor || bits > MAX_RSA_BITS {
            return Err(CryptoError::malformed(
                "RSA policy",
                format!("the minimum must be {floor} to {MAX_RSA_BITS} bits"),
            ));
        }
        self.min_rsa_bits = bits;
        Ok(self)
    }

    /// The smallest RSA modulus accepted, in bits.
    #[must_use]
    pub fn min_rsa_bits(&self) -> usize {
        self.min_rsa_bits
    }

    /// Whether the SHA-1 schemes are accepted (for verification).
    #[must_use]
    pub fn allows_sha1(&self) -> bool {
        self.legacy
    }

    /// `true` for [`ExternalKeyPolicy::legacy`].
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.legacy
    }

    pub(crate) fn check_rsa_bits(&self, bits: usize) -> Result<()> {
        if bits < self.min_rsa_bits {
            return Err(CryptoError::KeyUnusable {
                key_id: format!("rsa-{bits}"),
                reason: format!(
                    "a {bits}-bit RSA key is below the policy minimum of {} bits",
                    self.min_rsa_bits
                )
                .into(),
            });
        }
        Ok(())
    }

    pub(crate) fn check_scheme(&self, scheme: &ExternalScheme) -> Result<()> {
        if scheme.is_legacy() && !self.legacy {
            return Err(CryptoError::unsupported(format!(
                "{scheme} outside the legacy policy"
            )));
        }
        Ok(())
    }
}
