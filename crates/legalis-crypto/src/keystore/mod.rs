//! Key storage behind a backend trait that never hands out private keys.
//!
//! * [`KeyBackend`]: generate, import, sign, decapsulate, export the public
//!   key, list and retire keys, all by [`crate::sign::PublicKeyId`]. No
//!   method returns private key material, so the software stores below and
//!   a hardware module (PKCS#11, in a later adapter crate) are
//!   interchangeable.
//! * [`SoftwareKeyStore`]: a directory of passphrase-wrapped key files.
//! * [`MemoryKeyStore`]: the same behaviour in memory, for tests.
//! * [`BackendSigner`] / [`BackendDecapsulator`]: use a stored key wherever
//!   a [`crate::sign::Signer`] or [`crate::kem::Decapsulator`] is expected.
//!
//! Retiring a key ([`KeyStatus::Retired`]) stops it from signing; it can
//! still decapsulate, so data encrypted to it stays readable, and its public
//! key stays exportable for verifying old signatures. Retirement is
//! permanent.
//!
//! # Wrapped key file format (version 1)
//!
//! One file per key, named `<key id hex>.lgkey`:
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGWK"` |
//! | 4 | 1 | format version `0x01` |
//! | 5 | 1 | kind: `0x01` signing key, `0x02` encryption key |
//! | 6 | 1 | algorithm id ([`crate::sign::SignatureAlgorithm::id`] or [`crate::kem::KemAlgorithm::id`]) |
//! | 7 | 1 | flags: bit 0 = retired; other bits must be zero |
//! | 8 | 8 | creation time, seconds since the Unix epoch, big-endian |
//! | 16 | 32 | key id |
//! | 48 | 2 | length `L` of the Argon2id parameters, big-endian |
//! | 50 | L | Argon2id parameters and salt, PHC text without hash: `$argon2id$v=19$m=..,t=..,p=..$<salt>` |
//! | 50+L | 4 | length `P` of the public key, big-endian |
//! | 54+L | P | encoded public key (`LGVK…` or `LGEK…`) |
//! | 54+L+P | 24 | XChaCha20-Poly1305 nonce |
//! | 78+L+P | rest | encrypted secret key encoding (`LGSK…` or `LGDK…`) and 16-byte tag |
//!
//! * Key-wrapping key = Argon2id(passphrase, parameters and salt above),
//!   32 bytes ([`crate::aead::SymmetricKey::from_password`]).
//! * Associated data = `F("legalis-crypto/keystore/wrapped-key/v1") ||
//!   F(header)`, where the header is every byte before the ciphertext; the
//!   retired flag, creation time, parameters and public key are therefore
//!   authenticated.
//! * On load the key id is recomputed from the public key, and the
//!   decrypted private key must derive the stored public key.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::keystore::{BackendDecapsulator, KeyBackend, KeySpec, MemoryKeyStore};
//! use legalis_crypto::kem::{open, seal};
//!
//! let store = MemoryKeyStore::new();
//! let info = store.generate(KeySpec::encryption())?;
//! let recipient = info.public_key().as_encryption().cloned();
//! let recipient = recipient.ok_or(legalis_crypto::CryptoError::Internal { context: "kind" })?;
//! let sealed = seal(&recipient, b"payload", b"")?;
//! let key = BackendDecapsulator::new(&store, info.key_id())?;
//! assert_eq!(open(&key, &sealed, b"")?, b"payload");
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod backend;
mod fsutil;
mod memory;
mod software;
mod wrapped;

pub use backend::{
    BackendDecapsulator, BackendSigner, KeyBackend, KeyInfo, KeySpec, KeyStatus, PublicKeyMaterial,
};
pub use memory::MemoryKeyStore;
pub use software::{KEY_FILE_EXTENSION, SoftwareKeyStore, SoftwareKeyStoreOptions};
pub use wrapped::{WRAPPED_KEY_MAGIC, WRAPPED_KEY_VERSION};

#[cfg(test)]
mod tests;
