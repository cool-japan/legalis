//! Key storage behind a backend trait that never hands out private keys.
//!
//! * [`KeyBackend`]: generate, import, sign, decapsulate, export the public
//!   key, list, retire and rotate keys, all by [`crate::sign::PublicKeyId`].
//!   No method returns private key material, so the software stores below
//!   and a hardware module (PKCS#11, in a later adapter crate) are
//!   interchangeable. The methods added in 0.1.7 have default bodies that
//!   return [`crate::CryptoError::Unsupported`], so existing backends keep
//!   compiling:
//!   * classical keys ([`KeySpec::Classical`],
//!     [`KeyBackend::import_classical_key`]) and RSA-OAEP unwrap
//!     ([`KeyBackend::rsa_oaep_unwrap`]), classical only;
//!   * raw signatures without the crate's framing
//!     ([`KeyBackend::sign_raw`], never the default);
//!   * symmetric 256-bit data keys that never leave the store
//!     ([`KeySpec::DataKey`]): [`KeyBackend::seal`] / [`KeyBackend::open`]
//!     and envelope encryption ([`KeyBackend::generate_data_key`] /
//!     [`KeyBackend::decrypt_data_key`]);
//!   * rotation ([`KeyBackend::rotate`]): a new key whose authenticated
//!     [`KeyInfo::predecessor`] names the old one, which is retired but
//!     kept for verification and decryption.
//! * [`SoftwareKeyStore`]: a directory of passphrase-wrapped key files.
//! * [`MemoryKeyStore`]: the same behaviour in memory, for tests.
//! * [`BackendSigner`] / [`BackendDecapsulator`]: use a stored key wherever
//!   a [`crate::sign::Signer`] or [`crate::kem::Decapsulator`] is expected.
//!
//! Retiring a key ([`KeyStatus::Retired`]) stops it from signing, sealing
//! and issuing data keys; it can still decapsulate, unwrap and open, so
//! data protected by it stays readable, and its public key stays exportable
//! for verifying old signatures. Retirement is permanent.
//!
//! # Wrapped key file format (versions 1 and 2)
//!
//! One file per key, named `<key id hex>.lgkey`. Version 1 is written for
//! signing and encryption keys without a predecessor (so stores that do
//! not use the new features stay readable by older releases); version 2
//! for everything else. Both are read.
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGWK"` |
//! | 4 | 1 | format version `0x01` or `0x02` |
//! | 5 | 1 | kind: `0x01` signing key, `0x02` encryption key; version 2 only: `0x03` classical key, `0x04` data key |
//! | 6 | 1 | algorithm id ([`crate::sign::SignatureAlgorithm::id`], [`crate::kem::KemAlgorithm::id`], classical `0x01` P-256 / `0x02` P-384 / `0x03` RSA / `0x04` P-521, or [`crate::aead::AeadAlgorithm::id`]) |
//! | 7 | 1 | flags: bit 0 = retired; version 2 only: bit 1 = has predecessor; other bits must be zero |
//! | 8 | 8 | creation time, seconds since the Unix epoch, big-endian |
//! | 16 | 32 | key id |
//! | 48 | 0 or 32 | version 2 with bit 1: key id of the predecessor (rotation) |
//! | +0 | 2 | length `L` of the Argon2id parameters, big-endian |
//! | +2 | L | Argon2id parameters and salt, PHC text without hash: `$argon2id$v=19$m=..,t=..,p=..$<salt>` |
//! | +2+L | 4 | length `P` of the public key, big-endian |
//! | +6+L | P | encoded public key (`LGVK…`, `LGEK…`, classical SPKI DER, or a data-key descriptor `LGDI…`) |
//! | +6+L+P | 24 | XChaCha20-Poly1305 nonce |
//! | +30+L+P | rest | encrypted secret (`LGSK…`, `LGDK…`, classical PKCS#8 DER, or the 32 data-key bytes) and 16-byte tag |
//!
//! * Key-wrapping key = Argon2id(passphrase, parameters and salt above),
//!   32 bytes ([`crate::aead::SymmetricKey::from_password`]).
//! * Associated data = `F("legalis-crypto/keystore/wrapped-key/v1") ||
//!   F(header)`, where the header is every byte before the ciphertext; the
//!   version, kind, retired flag, predecessor, creation time, parameters and
//!   public key are therefore authenticated.
//! * On load the key id is recomputed from the public key, and the
//!   decrypted private key must derive the stored public key.
//! * Metadata (retired flag, creation time) is reported by `list` and
//!   `key_info` only after the AEAD tag has authenticated it.
//!
//! # Passphrase check record (version 1)
//!
//! The file [`PASSPHRASE_CHECK_FILE`] is created, atomically and under the
//! writer lock, when a store is initialised and before any key is written:
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGKC"` |
//! | 4 | 1 | format version `0x01` |
//! | 5 | 2 | length `L` of the Argon2id parameters, big-endian |
//! | 7 | L | Argon2id parameters and salt, PHC text without hash |
//! | 7+L | 24 | XChaCha20-Poly1305 nonce |
//! | 31+L | 16 | tag over an empty plaintext, associated data `F("legalis-crypto/keystore/passphrase-check/v1") \|\| F(header)` |
//!
//! Only the passphrase that created it reproduces the tag. Key files written
//! later use the same Argon2id salt.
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
mod check;
mod data_key;
mod fsutil;
mod memory;
mod raw;
mod software;
mod wrapped;

pub use backend::{
    BackendDecapsulator, BackendSigner, KeyBackend, KeyInfo, KeySpec, KeyStatus, PublicKeyMaterial,
};
pub use data_key::{DATA_KEY_MAGIC, DataKeyDescriptor, GeneratedDataKey, MAX_WRAPPED_DATA_KEY_LEN};
pub use memory::MemoryKeyStore;
pub use raw::{RawSignInput, RawSignatureScheme};
pub use software::{
    KEY_FILE_EXTENSION, PASSPHRASE_CHECK_FILE, SoftwareKeyStore, SoftwareKeyStoreOptions,
};
pub use wrapped::{WRAPPED_KEY_MAGIC, WRAPPED_KEY_VERSION};

/// Feeds bytes to the key-file parsers (`LGWK` v1 / v2 and the `LGKC`
/// passphrase check) for the crate-wide parser sweep.
#[cfg(test)]
pub(crate) fn parse_key_files_for_fuzz(bytes: &[u8]) {
    let _ = wrapped::WrappedKey::parse(bytes);
    let _ = check::CheckRecord::parse(bytes);
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ext;
#[cfg(test)]
mod tests_raw_guard;
