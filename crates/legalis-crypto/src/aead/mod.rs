//! Authenticated encryption with versioned, self-describing envelopes.
//!
//! * [`SymmetricKey`]: a 256-bit key bound to an [`AeadAlgorithm`], zeroised
//!   on drop, redacted in `Debug`; generated randomly, wrapped from bytes,
//!   derived with HKDF under a context string, or derived from a password.
//! * [`seal`] / [`open`]: encrypt and decrypt with one key. Callers never
//!   choose nonces; every encryption draws a fresh random nonce.
//! * [`Envelope`]: the stored form (byte layout documented on the type),
//!   carrying format version, algorithm, key id and nonce, all
//!   authenticated, plus caller-supplied associated data bound in.
//! * [`KeyRing`]: rotation. New envelopes use the primary key; decryption
//!   picks the key by the envelope's [`KeyId`]; [`KeyRing::reencrypt`]
//!   moves old envelopes to the primary key.
//!
//! Default algorithm: XChaCha20-Poly1305. AES-256-GCM is available for
//! interoperability; see [`AeadAlgorithm`] for its limits.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::aead::{open, seal, AeadAlgorithm, KeyId, SymmetricKey};
//!
//! let key = SymmetricKey::generate(AeadAlgorithm::XChaCha20Poly1305)?;
//! let id = KeyId::new("field:ssn:v1")?;
//! let env = seal(&key, &id, b"123-45-6789", b"person/17")?;
//! assert_eq!(open(&key, &id, &env, b"person/17")?, b"123-45-6789");
//! assert!(open(&key, &id, &env, b"person/18").unwrap_err().is_verification_failure());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
mod cipher;
mod envelope;
mod key;
mod key_id;
mod keyring;
pub mod raw;

pub use algorithm::{AeadAlgorithm, KEY_LEN, TAG_LEN};
pub use cipher::{open, seal};
/// Raw AEAD with a caller-built nonce and associated data, for the sealed
/// boxes of [`crate::kem`] and the wrapped key files of [`crate::keystore`].
pub(crate) use cipher::{open_raw as cipher_open_raw, seal_raw as cipher_seal_raw};
pub use envelope::{ENVELOPE_MAGIC, ENVELOPE_VERSION, Envelope};
pub use key::SymmetricKey;
pub use key_id::{KeyId, MAX_KEY_ID_LEN};
pub use keyring::KeyRing;

#[cfg(test)]
mod tests;
