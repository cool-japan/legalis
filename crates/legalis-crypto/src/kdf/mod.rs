//! Key derivation: HKDF-SHA256, Argon2id, and PBKDF2 for protocols that
//! dictate it.
//!
//! * [`hkdf_sha256_extract`] / [`hkdf_sha256_expand`] / [`hkdf_sha256`]
//!   (RFC 5869) derive keys from keys. Output is [`SecretBytes`].
//! * Argon2id (RFC 9106) derives keys from passwords:
//!   [`hash_password`] / [`verify_password`] store and check password hashes
//!   as PHC strings; [`PasswordKeySpec`] derives key-wrapping keys and
//!   stores its parameters and salt as `$argon2id$v=19$m=..,t=..,p=..$<salt>`.
//!   Parameters are bounded on creation *and* on parsing
//!   ([`MIN_MEMORY_KIB`] .. [`MAX_MEMORY_KIB`] and friends), so neither a
//!   weak setting nor a stored hash that asks for gigabytes of memory is
//!   accepted.
//! * [`pbkdf2_hmac`] (RFC 8018) only for protocols that dictate PBKDF2
//!   (SCRAM); never a default.
//!
//! HKDF comes from `oxicrypto-kdf`; Argon2id comes from RustCrypto `argon2`
//! directly (the crate `oxicrypto-kdf` itself wraps), because the
//! OxiCrypto wrapper exposes neither the Argon2 secret nor associated data.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::kdf::hkdf_sha256;
//!
//! let okm = hkdf_sha256(b"salt", b"input key material", b"legalis/example/key/v1", 32)?;
//! assert_eq!(okm.len(), 32);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```
//!
//! [`SecretBytes`]: crate::secret::SecretBytes

mod argon2id;
mod hkdf;
mod pbkdf2;

pub use argon2id::{
    Argon2idParams, DERIVED_KEY_LEN, HASH_LEN, HASH_LEN_RANGE, MAX_ITERATIONS, MAX_MEMORY_KIB,
    MAX_PARALLELISM, MAX_SALT_LEN, MIN_ITERATIONS, MIN_MEMORY_KIB, PasswordKeySpec, SALT_LEN,
    hash_password, password_needs_rehash, verify_password,
};
pub use hkdf::{
    HKDF_SHA256_MAX_OUTPUT, Prk, hkdf_sha256, hkdf_sha256_expand, hkdf_sha256_expand_into,
    hkdf_sha256_extract,
};
pub use pbkdf2::{MAX_PBKDF2_ITERATIONS, MAX_PBKDF2_OUTPUT, pbkdf2_hmac};
