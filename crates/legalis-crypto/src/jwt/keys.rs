//! JWS verification keys and the token signer.

use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::algorithm::JwsAlgorithm;
use super::jwk::{Jwk, JwkMaterial};
use crate::classical::{ClassicalKeyType, ClassicalPublicKey, ClassicalSignature};
use crate::encoding::base64url_encode;
use crate::error::{CryptoError, Result};
use crate::mac::{hmac_sha256, verify_hmac_sha256};
use crate::secret::SecretBytes;
use crate::sign::primitives::{
    ed25519_check_public, ed25519_public_from_seed, ed25519_sign, ed25519_verify,
};
use crate::sign::{SignatureAlgorithm, SigningKey};

/// Smallest HS256 secret accepted (RFC 7518 §3.2: at least the hash size).
pub const MIN_HMAC_KEY_LEN: usize = 32;

#[derive(Clone)]
enum Material {
    Hmac(SecretBytes),
    Ed25519([u8; 32]),
    /// ES256 / ES384 / RS* / PS*: verified by [`crate::classical`].
    Classical(ClassicalPublicKey),
}

/// One key the verifier accepts, bound to exactly one algorithm.
///
/// The binding is what makes algorithm confusion impossible: a token is
/// only ever checked with keys whose configured algorithm equals its `alg`,
/// an HMAC key can only come from secret bytes or an `oct` JWK, and an
/// asymmetric key can never be used as an HMAC secret.
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::{JwsAlgorithm, Jwk, VerificationKey};
///
/// let jwk = Jwk::from_json(r#"{"kty":"OKP","crv":"Ed25519",
///     "x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}"#)?;
/// let key = VerificationKey::from_jwk(&jwk, JwsAlgorithm::EdDsa)?.with_kid("ed-1");
/// assert_eq!(key.algorithm(), JwsAlgorithm::EdDsa);
/// // The same key cannot be configured for HS256.
/// assert!(VerificationKey::from_jwk(&jwk, JwsAlgorithm::Hs256).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct VerificationKey {
    alg: JwsAlgorithm,
    kid: Option<String>,
    material: Material,
}

fn mismatch(alg: JwsAlgorithm, kty: &str) -> CryptoError {
    CryptoError::malformed(
        "JWS verification key",
        format!("a {kty} key cannot verify {alg}"),
    )
}

impl VerificationKey {
    /// An HS256 key. The secret must be at least [`MIN_HMAC_KEY_LEN`] bytes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a shorter secret.
    pub fn hs256(secret: &[u8]) -> Result<Self> {
        if secret.len() < MIN_HMAC_KEY_LEN {
            return Err(CryptoError::malformed(
                "HS256 key",
                "secret shorter than 32 bytes",
            ));
        }
        Ok(Self {
            alg: JwsAlgorithm::Hs256,
            kid: None,
            material: Material::Hmac(SecretBytes::from_slice(secret)),
        })
    }

    /// An EdDSA (Ed25519) key from its 32-byte public key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid or small-order point.
    pub fn ed25519(public: &[u8; 32]) -> Result<Self> {
        ed25519_check_public(public)?;
        Ok(Self {
            alg: JwsAlgorithm::EdDsa,
            kid: None,
            material: Material::Ed25519(*public),
        })
    }

    /// An ES256 key from a SEC1 point (65-byte uncompressed or 33-byte
    /// compressed).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the point is not on P-256.
    pub fn es256(sec1: &[u8]) -> Result<Self> {
        Self::classical(
            JwsAlgorithm::Es256,
            ClassicalPublicKey::from_sec1(ClassicalKeyType::EcP256, sec1)?,
        )
    }

    /// An ES384 key from a SEC1 point (97-byte uncompressed or 49-byte
    /// compressed).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the point is not on P-384.
    pub fn es384(sec1: &[u8]) -> Result<Self> {
        Self::classical(
            JwsAlgorithm::Es384,
            ClassicalPublicKey::from_sec1(ClassicalKeyType::EcP384, sec1)?,
        )
    }

    /// An RS256/384/512 or PS256/384/512 key from its big-endian modulus and
    /// exponent.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `alg` is not an RSA algorithm, for a
    /// modulus under 2048 bits or an invalid exponent;
    /// [`CryptoError::LimitExceeded`] above 8192 bits.
    pub fn rsa(alg: JwsAlgorithm, n: &[u8], e: &[u8]) -> Result<Self> {
        if !alg.classical().is_some_and(|c| c.is_rsa()) {
            return Err(mismatch(alg, "RSA"));
        }
        Self::classical(alg, ClassicalPublicKey::from_rsa_components(n, e)?)
    }

    /// A key for one of the classical JWS algorithms (`ES*`, `RS*`, `PS*`)
    /// from a [`ClassicalPublicKey`] (for example parsed from SPKI PEM).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the key type does not fit `alg`.
    pub fn classical(alg: JwsAlgorithm, key: ClassicalPublicKey) -> Result<Self> {
        match alg.classical() {
            Some(c) if key.supports(c) => Ok(Self {
                alg,
                kid: None,
                material: Material::Classical(key),
            }),
            _ => Err(mismatch(alg, key.key_type().name())),
        }
    }

    /// A key from a JWK, for exactly one algorithm.
    ///
    /// The JWK's `kid` is copied. When the JWK carries `alg`, it must equal
    /// `alg`; when it carries `use` or `key_ops`, they must allow signature
    /// verification.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the key type does not fit `alg`, the
    /// JWK names another algorithm, or the key itself is invalid.
    pub fn from_jwk(jwk: &Jwk, alg: JwsAlgorithm) -> Result<Self> {
        if let Some(declared) = jwk.alg()
            && declared != alg.name()
        {
            return Err(CryptoError::malformed(
                "JWS verification key",
                format!("JWK declares alg {declared:?}, configured for {alg}"),
            ));
        }
        if !jwk.allows_verification() {
            return Err(CryptoError::malformed(
                "JWS verification key",
                "JWK use / key_ops exclude signature verification",
            ));
        }
        let key = match (jwk.material(), alg) {
            (JwkMaterial::Oct(k), JwsAlgorithm::Hs256) => Self::hs256(k.expose())?,
            (JwkMaterial::Ed25519(x), JwsAlgorithm::EdDsa) => Self::ed25519(x)?,
            (JwkMaterial::P256(p), JwsAlgorithm::Es256) => Self::es256(p)?,
            (JwkMaterial::P384(p), JwsAlgorithm::Es384) => Self::es384(p)?,
            (JwkMaterial::Rsa { n, e }, _) if alg.classical().is_some_and(|c| c.is_rsa()) => {
                Self::rsa(alg, n, e)?
            }
            _ => return Err(mismatch(alg, jwk.kty())),
        };
        Ok(match jwk.kid() {
            Some(kid) => key.with_kid(kid),
            None => key,
        })
    }

    /// Sets the key id matched against a token's `kid` header.
    #[must_use]
    pub fn with_kid(mut self, kid: impl Into<String>) -> Self {
        self.kid = Some(kid.into());
        self
    }

    /// The one algorithm this key verifies.
    #[must_use]
    pub fn algorithm(&self) -> JwsAlgorithm {
        self.alg
    }

    /// The key id, if set.
    #[must_use]
    pub fn kid(&self) -> Option<&str> {
        self.kid.as_deref()
    }

    /// The RSA modulus size in bits, for RSA keys.
    #[must_use]
    pub fn rsa_bits(&self) -> Option<usize> {
        match &self.material {
            Material::Classical(k) => k.rsa_bits(),
            _ => None,
        }
    }

    /// Checks `signature` over the JWS signing input with this key.
    pub(crate) fn verify(&self, signing_input: &[u8], signature: &[u8]) -> Result<()> {
        let fail = || CryptoError::verification("JWS signature");
        match &self.material {
            Material::Hmac(k) => {
                verify_hmac_sha256(k.expose(), signing_input, signature).map_err(|_| fail())
            }
            Material::Ed25519(pk) => {
                ed25519_verify(pk, signing_input, signature).map_err(|_| fail())
            }
            Material::Classical(key) => {
                // JWS uses the fixed r‖s form for ECDSA (RFC 7518 §3.4):
                // DER, other lengths, zero or out-of-range scalars fail.
                let alg = self.alg.classical().ok_or_else(fail)?;
                let sig = ClassicalSignature::from_bytes(alg, signature).map_err(|_| fail())?;
                key.verify(alg, signing_input, &sig).map_err(|_| fail())
            }
        }
    }
}

impl std::fmt::Debug for VerificationKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VerificationKey({}, kid {:?})", self.alg, self.kid)
    }
}

enum SignerMaterial {
    Hmac(SecretBytes),
    Ed25519(Zeroizing<[u8; 32]>),
}

/// Issues compact JWS tokens with HS256 or EdDSA.
///
/// The header is `{"alg":…,"typ":"JWT"}` plus `kid` when set; the payload
/// is the claims object serialised by `serde_json`.
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::{FixedClock, JwtSigner, JwtVerifier, Validation};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
/// use std::sync::Arc;
///
/// let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
/// let signer = JwtSigner::ed25519(&key)?.with_kid("2026-01");
/// let token = signer.sign(&serde_json::json!({"iss": "legalis", "exp": 2_000_000_000}))?;
///
/// let verifier = JwtVerifier::new(Validation::new().issuer("legalis"))
///     .with_key(signer.verification_key()?)
///     .with_clock(Arc::new(FixedClock::new(1_900_000_000)));
/// let verified = verifier.verify(&token)?;
/// assert_eq!(verified.claims()["iss"], "legalis");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct JwtSigner {
    material: SignerMaterial,
    kid: Option<String>,
}

impl JwtSigner {
    /// An HS256 signer. The secret must be at least [`MIN_HMAC_KEY_LEN`]
    /// bytes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a shorter secret.
    pub fn hs256(secret: &[u8]) -> Result<Self> {
        VerificationKey::hs256(secret)?;
        Ok(Self {
            material: SignerMaterial::Hmac(SecretBytes::from_slice(secret)),
            kid: None,
        })
    }

    /// An EdDSA signer from a [`SignatureAlgorithm::Ed25519`] signing key.
    ///
    /// Hybrid keys are refused: their Ed25519 half must only ever sign the
    /// hybrid transcript.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for any other key algorithm.
    pub fn ed25519(key: &SigningKey) -> Result<Self> {
        match (key.algorithm(), key.ed25519_seed()) {
            (SignatureAlgorithm::Ed25519, Some(seed)) => Ok(Self {
                material: SignerMaterial::Ed25519(Zeroizing::new(*seed)),
                kid: None,
            }),
            (other, _) => Err(CryptoError::UnsupportedAlgorithm {
                algorithm: format!("JWS EdDSA with a {other} key").into(),
            }),
        }
    }

    /// Sets the `kid` header.
    #[must_use]
    pub fn with_kid(mut self, kid: impl Into<String>) -> Self {
        self.kid = Some(kid.into());
        self
    }

    /// The algorithm this signer writes into `alg`.
    #[must_use]
    pub fn algorithm(&self) -> JwsAlgorithm {
        match self.material {
            SignerMaterial::Hmac(_) => JwsAlgorithm::Hs256,
            SignerMaterial::Ed25519(_) => JwsAlgorithm::EdDsa,
        }
    }

    /// The matching verification key (with the same `kid`).
    ///
    /// # Errors
    ///
    /// Propagates key validation errors (none expected for a valid signer).
    pub fn verification_key(&self) -> Result<VerificationKey> {
        let key = match &self.material {
            SignerMaterial::Hmac(k) => VerificationKey::hs256(k.expose())?,
            SignerMaterial::Ed25519(seed) => {
                VerificationKey::ed25519(&ed25519_public_from_seed(seed))?
            }
        };
        Ok(match &self.kid {
            Some(kid) => key.with_kid(kid.clone()),
            None => key,
        })
    }

    /// Signs `claims`, which must be a JSON object, and returns the compact
    /// serialisation `header.payload.signature`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `claims` is not an object.
    pub fn sign(&self, claims: &Value) -> Result<String> {
        let Value::Object(claims) = claims else {
            return Err(CryptoError::malformed("JWT claims", "not a JSON object"));
        };
        let mut header = Map::new();
        header.insert("alg".into(), self.algorithm().name().into());
        header.insert("typ".into(), "JWT".into());
        if let Some(kid) = &self.kid {
            header.insert("kid".into(), kid.clone().into());
        }
        let encode = |v: &Map<String, Value>| {
            serde_json::to_vec(v)
                .map(|b| base64url_encode(&b))
                .map_err(|_| CryptoError::Internal {
                    context: "JSON serialisation of a JWT",
                })
        };
        let mut token = encode(&header)?;
        token.push('.');
        token.push_str(&encode(claims)?);
        let signature = match &self.material {
            SignerMaterial::Hmac(k) => hmac_sha256(k.expose(), token.as_bytes())?.as_ref().to_vec(),
            SignerMaterial::Ed25519(seed) => ed25519_sign(seed, token.as_bytes())?.to_vec(),
        };
        token.push('.');
        token.push_str(&base64url_encode(&signature));
        Ok(token)
    }
}

impl std::fmt::Debug for JwtSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JwtSigner({}, kid {:?})", self.algorithm(), self.kid)
    }
}
