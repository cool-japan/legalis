//! JSON Web Tokens: compact JWS signing and verification (RFC 7515,
//! RFC 7519), JSON Web Keys (RFC 7517) and EdDSA (RFC 8037).
//!
//! * Signing: HS256 and EdDSA ([`JwtSigner`]).
//! * Verification: HS256, EdDSA, ES256, RS256 and PS256 ([`JwtVerifier`]),
//!   RSA keys of 2048 to 8192 bits.
//!
//! The verifier is built from an explicit list of (key, algorithm) pairs
//! ([`VerificationKey`] is bound to one [`JwsAlgorithm`]), so:
//!
//! * `alg: "none"` is not an algorithm and is always rejected;
//! * algorithm confusion is impossible by construction: a token is checked
//!   only with keys configured for its `alg`, and an HMAC key can only be
//!   made from secret bytes or an `oct` JWK, never from a public key;
//! * `kid` only chooses among configured keys; `jwk`, `jku`, `x5u` and
//!   `x5c` headers are never followed, and any `crit` header is rejected.
//!
//! Parsing is strict: a size limit checked before decoding, canonical
//! base64url without padding, JSON with duplicate members rejected (header,
//! claims and JWKs), ES256 signatures only in the fixed 64-byte `r‖s` form.
//! ES256 signatures are not unique (`s` and `n − s` both verify), as in
//! every ECDSA JWS implementation: never use signature bytes as a token
//! identifier.
//!
//! Claims ([`Validation`]): `exp` / `nbf` / `iat` with leeway against an
//! injected [`Clock`], `iss`, `aud` (string or array), required claims.
//!
//! These are classical algorithms, required for interoperability with
//! identity providers. For Legalis-internal signed statements prefer
//! [`crate::sign`], whose default is the post-quantum hybrid.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use legalis_crypto::jwt::{FixedClock, JwkSet, JwsAlgorithm, JwtVerifier, Validation};
//!
//! // RFC 8037 A.2 public key, as an identity provider would publish it.
//! let jwks = JwkSet::from_json(r#"{"keys":[{"kty":"OKP","crv":"Ed25519","kid":"idp-1",
//!     "x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}]}"#)?;
//! let verifier = JwtVerifier::new(Validation::new())
//!     .with_jwk_set(&jwks, &[JwsAlgorithm::EdDsa, JwsAlgorithm::Es256])?
//!     .with_clock(Arc::new(FixedClock::new(1_700_000_000)));
//!
//! // RFC 8037 A.4: a JWS whose payload is plain text.
//! let jws = verifier.verify_jws("eyJhbGciOiJFZERTQSJ9.RXhhbXBsZSBvZiBFZDI1NTE5IHNpZ25pbmc.\
//!     hgyY0il_MGCjP0JzlnLWG1PPOt7-09PGcvMg3AIbQR6dWbhijcNR4ki4iylGjg5BhVsPt9g7sVvpAr_MuM0KAg")?;
//! assert_eq!(jws.payload(), b"Example of Ed25519 signing");
//! assert_eq!(jws.kid(), Some("idp-1"));
//!
//! let forged = "eyJhbGciOiJub25lIn0.e30.";
//! assert!(verifier.verify(forged).unwrap_err().is_unsupported());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
mod clock;
mod jwk;
mod keys;
mod rsa;
mod validation;
mod verifier;

pub use algorithm::JwsAlgorithm;
pub use clock::{Clock, FixedClock, SystemClock};
pub use jwk::{Jwk, JwkSet, MAX_JWKS_KEYS, MAX_JWKS_LEN};
pub use keys::{JwtSigner, MIN_HMAC_KEY_LEN, VerificationKey};
pub use validation::{DEFAULT_LEEWAY, DEFAULT_MAX_TOKEN_LEN, Validation};
pub use verifier::{JwtVerifier, VerifiedJws, VerifiedToken};

#[cfg(test)]
mod tests;
