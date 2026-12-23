//! Signatures and keys in the **exact bytes an external standard
//! dictates**: X.509 / CMS (RFC 5280, RFC 5652, RFC 9881 / 9882), XML
//! Signature, JOSE, cloud key services (AWS KMS `EXTERNAL_MU`), NATS
//! NKeys. This is the one place where the workspace verifies and makes such
//! signatures; no other crate calls a primitive crate for them.
//!
//! Nothing here carries this crate's transcript framing, and nothing here
//! is a default: [`crate::sign`] (hybrid Ed25519 + ML-DSA by default) is
//! for the workspace's own signatures. Classical keys stay classical: an
//! [`ExternalPublicKey`] is not a [`crate::sign::PublicKey`], so it never
//! enters a [`crate::sign::TrustStore`] or a
//! [`crate::sign::quorum::QuorumPolicy`].
//!
//! | Type | Purpose |
//! |---|---|
//! | [`ExternalScheme`] | RSASSA-PKCS1-v1_5 / PSS (SHA-2; SHA-1 legacy), ECDSA (any curve × SHA-2, DER or `r ‖ s`), Ed25519, Ed448, ML-DSA with a context |
//! | [`ExternalKeyPolicy`] | the one RSA acceptance policy (2048 bits by default, 1024 and SHA-1 only under [`ExternalKeyPolicy::legacy`]) |
//! | [`ExternalPublicKey`] | verification; keys from PKCS #1, SEC1, raw EdDSA / ML-DSA, or a strict SPKI |
//! | [`ExternalPrivateKey`] | signing; keys from PKCS #8, PKCS #1, seeds |
//! | [`RawEd25519Signer`] | raw Ed25519 from a seed the caller holds (NATS NKeys) |
//! | [`MlDsaMu`] | the FIPS 204 message representative μ for services that sign μ |
//!
//! # Raw-path guards
//!
//! A raw signature can never stand in for one of this crate's framed
//! signatures, even when the same key is used for both:
//!
//! * **Ed25519**: a message that begins with `F("legalis-crypto/sign/v1")`
//!   (the first 30 bytes of every framed transcript) is refused with
//!   [`crate::CryptoError::KeyUnusable`], exactly as by
//!   [`crate::keystore::KeyBackend::sign_raw`].
//! * **ML-DSA**: a caller context that starts with
//!   [`RESERVED_CONTEXT_PREFIX`] (`"legalis-crypto/"`) is refused, for
//!   signing, verification and μ computation alike; framed signatures use
//!   the context `"legalis-crypto/sign/v1"`. The μ of a framed signature
//!   comes only from [`crate::sign::PublicKey::framed_ml_dsa_mu`].
//!
//! # Acceptance rules (one per key type, shared with [`crate::classical`]
//! and [`crate::jwt`])
//!
//! | Key | Rule |
//! |---|---|
//! | RSA | modulus 1024 to 8192 bits, odd, minimal; exponent odd, 3 to 32 bits; per-use minimum from [`ExternalKeyPolicy`] (2048 by default); signature exactly the modulus length |
//! | ECDSA P-256 / P-384 / P-521 | point on the curve, not the identity (compressed or uncompressed); DER signatures canonical; `r`, `s` in `[1, n − 1]`; both `s` halves accepted (malleable) |
//! | Ed25519 | canonical encoding, not of small order; strict verification (canonical `S`) |
//! | Ed448 | 57-byte encoding of a curve point; verification only |
//! | ML-DSA-44 / 65 / 87 | exact FIPS 204 lengths |
//!
//! # Example
//!
//! ```
//! use legalis_crypto::external::{ExternalKeyPolicy, ExternalPrivateKey, ExternalScheme, MlDsaParameterSet};
//!
//! // An RFC 9881 certificate signature: pure ML-DSA-65, empty context.
//! let key = ExternalPrivateKey::generate_ml_dsa(MlDsaParameterSet::MlDsa65)?;
//! let scheme = ExternalScheme::ml_dsa(MlDsaParameterSet::MlDsa65, b"")?;
//! let signature = key.sign(&scheme, b"tbsCertificate")?;
//! let public = key.public_key()?;
//! public.verify(&ExternalKeyPolicy::default(), &scheme, b"tbsCertificate", &signature)?;
//!
//! // The same signature through a service that signs mu.
//! let mu = public.ml_dsa_external_mu(b"", b"tbsCertificate")?;
//! public.verify_ml_dsa_mu(&mu, &signature)?;
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod ed25519;
mod mldsa;
mod oids;
mod private;
mod public;
mod scheme;

pub use ed25519::RawEd25519Signer;
pub use mldsa::MlDsaMu;
pub use private::ExternalPrivateKey;
pub use public::{
    ED448_PUBLIC_KEY_LEN, ED448_SIGNATURE_LEN, ED25519_SIGNATURE_LEN, ExternalPublicKey,
};
pub use scheme::{
    EcdsaEncoding, ExternalDigest, ExternalKeyPolicy, ExternalKeyType, ExternalScheme,
    MAX_ML_DSA_CONTEXT_LEN, MAX_PSS_SALT_LEN, MlDsaParameterSet, RESERVED_CONTEXT_PREFIX,
};

pub(crate) use mldsa::mu as ml_dsa_mu_unchecked;

#[cfg(test)]
mod tests;
