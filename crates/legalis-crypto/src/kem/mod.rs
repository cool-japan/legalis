//! Public-key encryption to a recipient: hybrid X25519 + ML-KEM-768
//! (FIPS 203) key encapsulation feeding the [`crate::aead`] layer.
//!
//! * [`RecipientSecretKey`] / [`RecipientPublicKey`]: algorithm-tagged,
//!   versioned key encodings. Key ids are [`PublicKeyId`]s, shared with
//!   [`crate::sign`].
//! * [`seal`] / [`open`]: an anonymous sealed box ([`SealedBox`], a
//!   versioned, self-describing envelope with associated data bound).
//! * [`seal_authenticated`] / [`open_authenticated`]: sign-then-encrypt with
//!   the sender's [`crate::sign::Signer`]; the recipient is bound into the
//!   signed data.
//! * [`encapsulate`] and the object-safe [`Decapsulator`] trait for raw key
//!   encapsulation; key-store backends implement [`Decapsulator`].
//!
//! # The combiner
//!
//! The KEM shared secret is
//! `HKDF-SHA256(salt = "legalis-crypto/kem/combiner/v1", ikm = F(ss_X25519)
//! || F(ss_ML-KEM), info = F(algorithm) || F(ct_X25519) || F(ct_ML-KEM) ||
//! F(pk_X25519) || F(pk_ML-KEM))`, `F(x) = u64be(len(x)) || x`, where
//! `ct_X25519` is the sender's ephemeral X25519 public key. It binds both
//! shared secrets, both ciphertexts and both recipient public keys (the
//! X-Wing construction binds only the X25519 ones), so it is secure as long
//! as either component is. In the single-algorithm modes the absent
//! component's fields are empty.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::kem::{open, seal, KemAlgorithm, RecipientSecretKey};
//!
//! let recipient = RecipientSecretKey::generate(KemAlgorithm::default())?;
//! let sealed = seal(recipient.public_key(), b"witness statement", b"case/7")?;
//! assert_eq!(open(&recipient, &sealed, b"case/7")?, b"witness statement");
//!
//! let stranger = RecipientSecretKey::generate(KemAlgorithm::default())?;
//! assert!(open(&stranger, &sealed, b"case/7").unwrap_err().is_key_not_found());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
mod keys;
pub(crate) mod primitives;
pub mod raw;
mod sealed;

pub use crate::sign::PublicKeyId;
pub use algorithm::KemAlgorithm;
pub use keys::{
    Decapsulator, KEM_FORMAT_VERSION, KemCiphertext, KemSharedSecret, RECIPIENT_PUBLIC_KEY_MAGIC,
    RECIPIENT_SECRET_KEY_MAGIC, RecipientPublicKey, RecipientSecretKey, encapsulate,
    encapsulate_with,
};
pub use sealed::{
    SEALED_BOX_MAGIC, SealedBox, open, open_authenticated, seal, seal_authenticated, seal_with,
};

#[cfg(test)]
mod tests;
