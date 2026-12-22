//! Compact JWS / JWT verification.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::algorithm::JwsAlgorithm;
use super::clock::{Clock, SystemClock};
use super::jwk::JwkSet;
use super::keys::VerificationKey;
use super::validation::Validation;
use crate::encoding::base64url_decode;
use crate::error::{CryptoError, Result};
use crate::json_strict::parse_object;

/// Verifies compact JWTs against an explicit list of (key, algorithm)
/// pairs.
///
/// Order of checks: size limit; exactly three base64url (strict, no
/// padding, canonical) segments; header parsed as JSON with duplicate
/// members rejected; `alg` must be one of [`JwsAlgorithm`] (`none` is not);
/// any `crit` header is rejected (no extensions are understood); `jwk`,
/// `jku`, `x5u`, `x5c` headers are never used to find keys; candidate keys
/// are the configured keys for that `alg` whose `kid` equals the token's
/// `kid` (a token without `kid` may use any key for its `alg`; a key
/// configured without `kid` is a candidate for any token of its `alg`);
/// the signature must verify with one of them; then the payload is parsed
/// (duplicates rejected) and checked against [`Validation`].
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use legalis_crypto::jwt::{FixedClock, JwtSigner, JwtVerifier, Validation};
///
/// let secret = [7u8; 32];
/// let token = JwtSigner::hs256(&secret)?
///     .sign(&serde_json::json!({"sub": "alice", "aud": "api", "exp": 1_000}))?;
/// let verifier = JwtVerifier::new(Validation::new().audience("api"))
///     .with_key(legalis_crypto::jwt::VerificationKey::hs256(&secret)?)
///     .with_clock(Arc::new(FixedClock::new(900)));
/// assert_eq!(verifier.verify(&token)?.claims()["sub"], "alice");
///
/// let late = verifier.clone().with_clock(Arc::new(FixedClock::new(1_060)));
/// assert!(late.verify(&token).unwrap_err().is_claim_rejected());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone)]
pub struct JwtVerifier {
    keys: Vec<VerificationKey>,
    validation: Validation,
    clock: Arc<dyn Clock>,
}

/// A token whose signature and claims verified.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedToken {
    header: Value,
    claims: Value,
    algorithm: JwsAlgorithm,
    kid: Option<String>,
}

impl VerifiedToken {
    /// The protected header (always a JSON object).
    #[must_use]
    pub fn header(&self) -> &Value {
        &self.header
    }

    /// The claims set (always a JSON object).
    #[must_use]
    pub fn claims(&self) -> &Value {
        &self.claims
    }

    /// The claims deserialised into `T`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the claims do not fit `T`.
    pub fn claims_as<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_value(self.claims.clone())
            .map_err(|e| CryptoError::malformed("JWT claims", e.to_string()))
    }

    /// The algorithm that verified the token.
    #[must_use]
    pub fn algorithm(&self) -> JwsAlgorithm {
        self.algorithm
    }

    /// The `kid` of the configured key that verified the token, if it had
    /// one.
    #[must_use]
    pub fn kid(&self) -> Option<&str> {
        self.kid.as_deref()
    }
}

fn header_error(reason: &'static str) -> CryptoError {
    CryptoError::malformed("JWS header", reason)
}

impl JwtVerifier {
    /// A verifier with no keys (every token fails with
    /// [`CryptoError::NotConfigured`] until keys are added), using the
    /// system clock.
    #[must_use]
    pub fn new(validation: Validation) -> Self {
        Self {
            keys: Vec::new(),
            validation,
            clock: Arc::new(SystemClock),
        }
    }

    /// Adds one (key, algorithm) pair.
    #[must_use]
    pub fn with_key(mut self, key: VerificationKey) -> Self {
        self.keys.push(key);
        self
    }

    /// Adds every key of `set` whose type fits one of `allowed`.
    ///
    /// A key that declares `alg` is added for that algorithm only, and only
    /// if it is in `allowed`; a key without `alg` is added once for each
    /// algorithm of `allowed` its type supports (an RSA key with both
    /// `RS256` and `PS256` allowed is added for both). Keys whose `use` or
    /// `key_ops` exclude verification are skipped.
    ///
    /// # Errors
    ///
    /// Propagates key validation errors (for example an RSA modulus below
    /// 2048 bits), so a weak key in a key set is noticed rather than
    /// silently ignored.
    pub fn with_jwk_set(mut self, set: &JwkSet, allowed: &[JwsAlgorithm]) -> Result<Self> {
        for jwk in set.keys() {
            for &alg in allowed {
                if jwk.alg().is_some_and(|a| a != alg.name()) {
                    continue;
                }
                if is_type_mismatch(jwk.kty(), alg) || !jwk.allows_verification() {
                    continue;
                }
                self.keys.push(VerificationKey::from_jwk(jwk, alg)?);
            }
        }
        Ok(self)
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The configured keys.
    #[must_use]
    pub fn keys(&self) -> &[VerificationKey] {
        &self.keys
    }

    /// Verifies the signature of a compact JWS whose payload need not be a
    /// JWT claims set (no claim checks are made).
    ///
    /// # Errors
    ///
    /// As [`JwtVerifier::verify`], except [`CryptoError::ClaimRejected`].
    pub fn verify_jws(&self, token: &str) -> Result<VerifiedJws> {
        if self.keys.is_empty() {
            return Err(CryptoError::NotConfigured {
                what: "JWT verifier has no keys".into(),
            });
        }
        if token.len() > self.validation.max_token_len_value() {
            return Err(CryptoError::limit(format!(
                "JWT longer than {} bytes",
                self.validation.max_token_len_value()
            )));
        }
        let mut parts = token.split('.');
        let (Some(h64), Some(p64), Some(s64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(CryptoError::malformed(
                "JWT",
                "compact JWS must have exactly three segments",
            ));
        };
        let header_bytes = base64url_decode(h64)?;
        let payload = base64url_decode(p64)?;
        let signature = base64url_decode(s64)?;

        let header = parse_object("JWS header", &header_bytes)?;
        let alg: JwsAlgorithm = match header.get("alg") {
            Some(Value::String(a)) => a.parse()?,
            _ => return Err(header_error("alg must be a string")),
        };
        if header.contains_key("crit") {
            return Err(header_error("crit extensions are not supported"));
        }
        let kid = match header.get("kid") {
            None => None,
            Some(Value::String(k)) => Some(k.as_str()),
            Some(_) => return Err(header_error("kid must be a string")),
        };
        self.validation.check_typ(&header)?;

        let candidates: Vec<&VerificationKey> = self
            .keys
            .iter()
            .filter(|k| k.algorithm() == alg)
            .filter(|k| match (kid, k.kid()) {
                (Some(want), Some(have)) => want == have,
                _ => true,
            })
            .collect();
        if candidates.is_empty() {
            return Err(CryptoError::KeyNotFound {
                key_id: format!("{alg} key {}", kid.unwrap_or("(no kid)")),
            });
        }
        let signing_input = &token.as_bytes()[..h64.len() + 1 + p64.len()];
        let key = candidates
            .into_iter()
            .find(|k| k.verify(signing_input, &signature).is_ok())
            .ok_or_else(|| CryptoError::verification("JWS signature"))?;
        Ok(VerifiedJws {
            header: Value::Object(header),
            payload,
            algorithm: alg,
            kid: key.kid().map(str::to_owned),
        })
    }

    /// Verifies `token` and its claims.
    ///
    /// # Errors
    ///
    /// * [`CryptoError::NotConfigured`]: no keys configured.
    /// * [`CryptoError::LimitExceeded`]: token larger than the limit.
    /// * [`CryptoError::Malformed`]: not three canonical base64url segments,
    ///   invalid or duplicate-member JSON, `crit` present, bad `kid`/`typ`,
    ///   claims not a JSON object.
    /// * [`CryptoError::UnsupportedAlgorithm`]: `alg` is `none` or unknown.
    /// * [`CryptoError::KeyNotFound`]: no configured key for this `alg` and
    ///   `kid`.
    /// * [`CryptoError::VerificationFailed`]: the signature is invalid.
    /// * [`CryptoError::ClaimRejected`]: a claim check failed.
    pub fn verify(&self, token: &str) -> Result<VerifiedToken> {
        let jws = self.verify_jws(token)?;
        let claims = parse_object("JWT claims", &jws.payload)?;
        self.validation.check_claims(&claims, self.clock.now())?;
        Ok(VerifiedToken {
            header: jws.header,
            claims: Value::Object(claims),
            algorithm: jws.algorithm,
            kid: jws.kid,
        })
    }
}

/// A compact JWS whose signature verified (claims not examined).
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedJws {
    header: Value,
    payload: Vec<u8>,
    algorithm: JwsAlgorithm,
    kid: Option<String>,
}

impl VerifiedJws {
    /// The protected header (always a JSON object).
    #[must_use]
    pub fn header(&self) -> &Value {
        &self.header
    }

    /// The decoded payload.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The algorithm that verified the signature.
    #[must_use]
    pub fn algorithm(&self) -> JwsAlgorithm {
        self.algorithm
    }

    /// The `kid` of the configured key that verified it, if any.
    #[must_use]
    pub fn kid(&self) -> Option<&str> {
        self.kid.as_deref()
    }
}

fn is_type_mismatch(kty: &str, alg: JwsAlgorithm) -> bool {
    !matches!(
        (kty, alg),
        ("oct", JwsAlgorithm::Hs256)
            | ("OKP", JwsAlgorithm::EdDsa)
            | ("EC", JwsAlgorithm::Es256 | JwsAlgorithm::Es384)
            | (
                "RSA",
                JwsAlgorithm::Rs256
                    | JwsAlgorithm::Rs384
                    | JwsAlgorithm::Rs512
                    | JwsAlgorithm::Ps256
                    | JwsAlgorithm::Ps384
                    | JwsAlgorithm::Ps512
            )
    )
}
