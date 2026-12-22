//! Digital signatures: Ed25519, ML-DSA-65 (FIPS 204) and the hybrid
//! Ed25519 + ML-DSA-65, the default for new signatures.
//!
//! * [`SigningKey`] / [`PublicKey`] / [`Signature`]: algorithm-tagged,
//!   versioned encodings (byte layouts on each type), so a stored signature
//!   says which algorithm and which key verify it.
//! * Every `sign` / `verify` takes a mandatory **domain-separation context**
//!   (a tag such as `legalis/audit/record/v1`): a signature made for one
//!   purpose never verifies for another.
//! * [`PublicKeyId`]: the key id, a SHA-256 digest of the encoded public key.
//! * [`TrustStore`]: trusted keys with validity windows and revocation;
//!   verifying against it reports which key verified.
//! * [`Signer`] / [`Verifier`]: object-safe traits, so key-store backends and
//!   hardware or remote signers plug in where a [`SigningKey`] does.
//! * [`quorum`]: k-of-n certificates of signatures by distinct registered
//!   keys (post-quantum by default).
//! * `frost` (feature `frost-ed25519`, off by default): FROST threshold
//!   Ed25519 signatures (RFC 9591), classical only.
//!
//! # What is signed
//!
//! Each component algorithm signs the transcript
//! `F("legalis-crypto/sign/v1") || F(algorithm name) || F(key id) ||
//! F(context) || F(message)` with `F(x) = u64be(len(x)) || x`. ML-DSA-65
//! additionally receives the FIPS 204 context string
//! `legalis-crypto/sign/v1`. Binding the algorithm name and the (hybrid) key
//! id means the Ed25519 half of a hybrid signature can never be presented as
//! a standalone Ed25519 signature, and the halves of two hybrid signatures
//! cannot be recombined.
//!
//! Ed25519 is pure RFC 8032 Ed25519 with strict verification (small-order
//! keys and non-canonical encodings rejected). ML-DSA-65 signing is hedged
//! (FIPS 204 §3.4): fresh randomness from the system CSPRNG is mixed into
//! every signature, so two signatures of the same message differ.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, Signature};
//!
//! let key = SigningKey::generate(SignatureAlgorithm::default())?; // hybrid
//! let sig = key.sign("legalis/core/statute/v1", b"statute bytes")?;
//! let stored = sig.to_string(); // base64url, self-describing
//!
//! let sig: Signature = stored.parse()?;
//! key.public_key().verify("legalis/core/statute/v1", b"statute bytes", &sig)?;
//! assert!(key.public_key().verify("legalis/core/statute/v1", b"tampered", &sig).is_err());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
#[cfg(feature = "frost-ed25519")]
pub mod frost;
mod key_id;
mod keys;
pub(crate) mod primitives;
pub mod quorum;
mod signature;
pub(crate) mod slhdsa;
#[cfg(test)]
mod slhdsa_kat;
pub(crate) mod tbs;
mod traits;
mod trust;

#[cfg(test)]
pub(crate) use algorithm::MlDsaLevel;
pub use algorithm::SignatureAlgorithm;
pub use key_id::PublicKeyId;
pub use keys::{PUBLIC_KEY_MAGIC, PublicKey, SECRET_KEY_MAGIC, SIGN_FORMAT_VERSION, SigningKey};
pub use signature::{SIGNATURE_MAGIC, Signature};
pub use traits::{Signer, Verifier};
pub use trust::{TrustStore, TrustStoreAt, TrustedKey, Validity};

#[cfg(test)]
mod tests;
