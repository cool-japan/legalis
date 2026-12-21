//! Legalis-Crypto: the single audited home of cryptography for Legalis-RS.
//!
//! Every Legalis crate that hashes, authenticates, encrypts or proves
//! anything does it through this crate. It is built on the Pure Rust
//! OxiCrypto stack (no C, no assembly, no system libraries) and depends on no
//! other Legalis crate.
//!
//! # Module map
//!
//! Symmetric layer (this release):
//!
//! | Module | Purpose |
//! |---|---|
//! | [`error`] | [`CryptoError`], the one error type |
//! | [`encoding`] | strict hex and base64url (no padding) |
//! | [`hash`] | SHA-256, SHA-512, SHA3-256, Keccak-256, BLAKE3; [`Digest`]; streaming; [`hash::Transcript`] for domain separation |
//! | [`canonical`] | RFC 8785 JSON Canonicalization Scheme and `canonical_digest` |
//! | [`mac`] | HMAC-SHA256 / HMAC-SHA512 with constant-time verification |
//! | [`kdf`] | HKDF-SHA256 and Argon2id (password hashes, key-wrapping keys) |
//! | [`rand`] | the workspace's only CSPRNG entry point |
//! | [`aead`] | versioned AEAD envelopes, symmetric keys, key rings and rotation |
//! | [`merkle`] | RFC 6962 Merkle trees, inclusion and consistency proofs |
//! | [`chain`] | versioned hash chains for append-only logs |
//! | [`secret`] | zeroising containers for secret bytes |
//!
//! Asymmetric layer:
//!
//! | Module | Purpose |
//! |---|---|
//! | [`sign`] | Ed25519, ML-DSA-65 and the default Ed25519+ML-DSA-65 hybrid; versioned keys and signatures; mandatory context; [`sign::TrustStore`] with validity and revocation |
//! | [`kem`] | X25519, ML-KEM-768 and the default X25519+ML-KEM-768 hybrid; anonymous and sender-authenticated sealed boxes |
//! | [`keystore`] | [`keystore::KeyBackend`] (no private key ever leaves it); passphrase-wrapped directory store; in-memory store |
//! | [`jwt`] | JWS / JWT: HS256 and EdDSA signing; HS256, EdDSA, ES256, RS256, PS256 verification; JWK / JWKS |
//! | [`secp256k1`] | ECDSA with RFC 6979 and low-S, recovery, Ethereum addresses (EIP-55), EIP-191 |
//!
//! Advanced layers (filled in by later work; empty today): [`sharing`],
//! [`paillier`], [`zk`].
//!
//! # Conventions
//!
//! * **No fabricated success.** Every function performs the real operation
//!   or returns a typed [`CryptoError`]. Verification functions return
//!   `Result<(), CryptoError>`, never `bool`.
//! * **Domain separation.** Whenever a hash is used for a purpose (content
//!   address, chain link, commitment), it goes through
//!   [`hash::Transcript`] with a domain tag of the form
//!   `legalis/<crate-or-area>/<purpose>/v<N>`. Tags used by this crate
//!   itself start with `legalis-crypto/`.
//! * **Algorithm agility.** Stored digests are written as
//!   `<algorithm>:<lowercase hex>` ([`hash::PrefixedDigest`]); stored
//!   ciphertexts are self-describing envelopes ([`aead::Envelope`]).
//! * **Post-quantum transition.** New asymmetric schemes default to a hybrid
//!   of a classical and a NIST post-quantum algorithm (the [`sign`] and
//!   [`kem`] modules).
//!
//! # Example
//!
//! ```
//! use legalis_crypto::{canonical, hash};
//!
//! let statute = serde_json::json!({"id": "JP-CIVIL-709", "version": 3});
//! let digest = canonical::canonical_digest("legalis/core/statute/v1", &statute)?;
//! assert_eq!(digest.to_hex().len(), 64);
//! assert_eq!(hash::sha256(b"abc").to_hex(),
//!     "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented
    )
)]

pub mod aead;
pub mod canonical;
pub mod chain;
mod codec;
pub mod encoding;
pub mod error;
pub mod hash;
mod json_strict;
pub mod jwt;
pub mod kdf;
pub mod kem;
pub mod keystore;
pub mod mac;
pub mod merkle;
pub mod paillier;
pub mod rand;
mod rng_bridge;
pub mod secp256k1;
pub mod secret;
pub mod sharing;
pub mod sign;
pub mod zk;

pub use error::{CryptoError, Result};
pub use hash::{Digest, HashAlgorithm, PrefixedDigest};
