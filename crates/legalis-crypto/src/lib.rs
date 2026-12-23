//! Legalis-Crypto: the single home of cryptography for Legalis-RS (reviewed
//! in one place; no independent security review).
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
//! | [`encoding`] | strict hex, base64 / base64url, PEM, base32, base58btc / Base58Check, bech32 / bech32m |
//! | [`multiformats`] | varint, multibase, multicodec, multihash, CIDv0 / CIDv1, `did:key` |
//! | [`hash`] | SHA-256, SHA-512, SHA3-256, Keccak-256, BLAKE3; [`Digest`]; streaming and reader digests; [`hash::Transcript`] for domain separation; [`hash::legacy`] SHA-1 / MD5 / RIPEMD-160 for legacy digests only |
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
//! | [`sign`] | Ed25519, ML-DSA-65 / ML-DSA-87, SLH-DSA (FIPS 205, twelve sets) and the Ed25519 hybrids (default Ed25519+ML-DSA-65); versioned keys and signatures; mandatory context; [`sign::TrustStore`] with validity and revocation; [`sign::quorum`] k-of-n certificates; FROST threshold Ed25519 behind the `frost-ed25519` feature |
//! | [`kem`] | X25519, ML-KEM-768 / ML-KEM-1024 and the X25519 hybrids (default X25519+ML-KEM-768); anonymous and sender-authenticated sealed boxes |
//! | [`keystore`] | [`keystore::KeyBackend`] (no private key ever leaves it): rotation, classical keys, raw signatures, RSA-OAEP unwrap, data keys and envelope encryption; passphrase-wrapped directory store with a passphrase check record and authenticated metadata; in-memory store |
//! | [`classical`] | **classical only**, for interoperability: ECDSA P-256 / P-384 / P-521, RSA PKCS#1 v1.5 / PSS, RSA-OAEP-SHA256; SPKI / PKCS#8 / PKCS#1 / JWK keys |
//! | [`external`] | signatures in the exact bytes an external standard dictates (X.509 / CMS, XML-DSig, JOSE, cloud KMS, NATS): RSA PKCS#1 v1.5 / PSS, ECDSA on any curve × SHA-2, Ed25519, Ed448 (verify), ML-DSA-44 / 65 / 87 with a context and over an external μ; the one RSA acceptance policy; raw-path guards |
//! | [`jwt`] | JWS / JWT: HS256 and EdDSA signing; HS256, EdDSA, ES256 / ES384, RS256 / RS384 / RS512, PS256 / PS384 / PS512 verification; JWK / JWKS |
//! | [`secp256k1`] | ECDSA with RFC 6979 and low-S, recovery, Ethereum addresses (EIP-55), EIP-191, EIP-155 `v`, EIP-712 typed data |
//!
//! Advanced layers:
//!
//! | Module | Purpose |
//! |---|---|
//! | [`zk`] | zero-knowledge proofs for statute predicates over committed attributes: Pedersen commitments, sigma protocols, Bulletproofs range proofs, issuer-signed credentials and presentations |
//! | [`commit`] | salted hash commitments; selective disclosure of fields of an issuer-signed record (post-quantum safe, linkable) |
//! | [`sharing`] | Shamir sharing over GF(2⁸) (plain and authenticated) and over a prime field; additive sharing, Beaver triples and an n-party MPC harness (semi-honest, trusted dealer) |
//! | [`paillier`] | Paillier additively homomorphic encryption for private aggregation (not post-quantum, not constant time) |
//! | [`dp`] | differential privacy: exact discrete Laplace / Gaussian samplers without floating point, Laplace, Gaussian, randomised response and permute-and-flip mechanisms on integers and fixed point, a privacy accountant (pure, approximate with basic or advanced composition, zCDP) and noisy count / sum / mean / histogram / clipped vector sums |
//! | [`secagg`] | secure aggregation by pairwise masking (Bonawitz et al., active-server variant with signatures and a consistency check): client and server round state machines, dropouts up to the threshold, an in-process harness |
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
//!   [`kem`] modules). The proofs of [`zk`] hide their secrets
//!   unconditionally, but their soundness rests on discrete logarithms:
//!   see the security model there. [`paillier`] and the opt-in FROST
//!   signatures, [`classical`], [`jwt`] and [`secp256k1`] are classical
//!   only and documented as such; [`commit`],
//!   [`sharing`] and [`sign::quorum`] are post-quantum safe. [`secagg`]
//!   uses the hybrid KEM and signatures by default; [`dp`] uses no
//!   public-key cryptography.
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
pub mod classical;
mod codec;
pub mod commit;
pub mod dp;
pub mod encoding;
pub mod error;
pub mod external;
pub mod hash;
mod json_strict;
pub mod jwt;
pub mod kdf;
pub mod kem;
pub mod keystore;
pub mod mac;
pub mod merkle;
pub mod multiformats;
pub mod paillier;
pub mod rand;
mod rng_bridge;
pub mod secagg;
pub mod secp256k1;
pub mod secret;
pub mod sharing;
pub mod sign;
pub mod zk;

#[cfg(test)]
mod fuzz;

pub use error::{CryptoError, RemoteFailure, Result, UnsupportedDetail, UnsupportedKind};
pub use hash::{Digest, HashAlgorithm, PrefixedDigest};
