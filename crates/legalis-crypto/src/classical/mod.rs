//! **Classical-only** interoperability signatures and encryption: ECDSA
//! P-256 / P-384, RSA PKCS#1 v1.5 / PSS signatures, RSA-OAEP, and the SPKI,
//! PKCS#8, PEM and JWK key formats.
//!
//! Nothing here is post-quantum and nothing here is a default. These types
//! are kept apart from [`crate::sign`] on purpose: a [`ClassicalPublicKey`]
//! is not a [`crate::sign::PublicKey`], so it can never be added to a
//! [`crate::sign::TrustStore`] or count towards a
//! [`crate::sign::quorum::QuorumPolicy`], and every name here says
//! "classical". Use them to talk to systems that require them: JOSE peers
//! (`ES256`/`ES384`, `RS*`, `PS*` through [`crate::jwt`], which uses this
//! module for every one of those algorithms), X.509 / CMS / TSA tooling,
//! PKCS#11 tokens and cloud KMS keys, and archives signed before the PQC
//! migration. For new signatures use [`crate::sign`] (hybrid by default);
//! for new encryption [`crate::kem`].
//!
//! | Operation | Schemes |
//! |---|---|
//! | Key generation | P-256, P-384, RSA 2048 / 3072 / 4096 (e = 65537) |
//! | Sign / verify a message or a caller digest | [`ClassicalAlgorithm`] |
//! | Encrypt / decrypt | RSA-OAEP with SHA-256, MGF1-SHA-256, empty label or a caller's label |
//! | Public key formats | SPKI DER / PEM, JWK, SEC1, RSA `n` / `e` |
//! | Private key formats | PKCS#8 DER / PEM (unencrypted), private JWK (EC; RSA with two primes) |
//!
//! # Security model
//!
//! * **Classical.** A cryptographically relevant quantum computer breaks
//!   every scheme here (Shor). Signatures made today can be forged then;
//!   records that must stay verifiable for decades need [`crate::sign`].
//! * **ECDSA** signing is deterministic (RFC 6979), so it never depends on
//!   the quality of a runtime generator; verification accepts both `s`
//!   halves (NIST ECDSA has no low-`s` rule, and X.509, CMS and JWS
//!   interoperability need both). **ECDSA signatures are therefore
//!   malleable:** anyone can turn a valid `(r, s)` into a second valid
//!   signature `(r, n − s)` of the same message under the same key without
//!   the private key. A signature proves that the key holder signed the
//!   message; its bytes are not unique, so never use them as an identifier,
//!   a de-duplication or replay key, or a content address (use the digest
//!   of the signed message instead). Points are validated (on the curve,
//!   not the identity); DER signatures and SPKI keys must be in their
//!   canonical encoding.
//! * **RSA policy.** Moduli of 2048 to 8192 bits, odd public exponent of 3
//!   to 32 bits; anything else is a typed error. PSS uses MGF1 with the
//!   message hash and a salt as long as the digest; a PSS signature with
//!   any other salt length is refused (no auto-detection).
//! * **RSA side channels.** The backend is the RustCrypto `rsa` crate 0.10
//!   on `crypto-bigint` 0.7, whose modular arithmetic is constant-time
//!   (the 0.10 series contains the fix for RUSTSEC-2023-0071, "Marvin").
//!   Every private-key operation (signing, OAEP decryption) is blinded
//!   with randomness from the injected generator. Key generation and the
//!   conversion of public values use variable-time code, which handles no
//!   secret except while primes are being searched. A private JWK's `d`,
//!   `p` and `q` are decoded at the precision of the public modulus; the
//!   encoding of private components back to bytes (JWK export, and the
//!   consistency check of a JWK import) trims leading zero bytes, which
//!   takes time depending on the number of leading zero bytes of each
//!   component. RSA PKCS#1 v1.5 *encryption* is not offered at all
//!   (Bleichenbacher); OAEP decryption returns one error for every padding
//!   failure. Neither the `rsa` crate nor this crate has had an independent
//!   security review; treat RSA here as best effort and prefer ECDSA or,
//!   better, [`crate::sign`].
//! * **Secrets** (private keys, PKCS#8 and private JWK output, OAEP
//!   plaintexts) are zeroised on drop and never appear in `Debug`, error
//!   messages or logs. Temporaries this crate makes while exporting or
//!   importing a key (big-integer copies of `d`, `p`, `q`, `dp`, `dq`,
//!   `qi`, their byte encodings, the EC scalar) are wiped too; copies the
//!   `rsa`, `p256` and `p384` crates make internally are their own concern
//!   (their key types wipe themselves on drop).
//! * **Bounded parsing.** DER is limited to [`MAX_CLASSICAL_DER_LEN`],
//!   JWK text to 16 KiB, RSA signatures to 1024 bytes; every parser is
//!   property-tested against arbitrary input.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalPublicKey, ClassicalSignature};
//!
//! // A peer publishes a P-256 key as a JWK and sends a JWS-style r||s signature.
//! let peer = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP256)?;
//! let jwk = peer.public_key().to_jwk()?;
//! let sig = peer.sign(ClassicalAlgorithm::EcdsaP256Sha256, b"payload")?;
//!
//! let key = ClassicalPublicKey::from_jwk(&jwk)?;
//! let received = ClassicalSignature::from_ecdsa_fixed(ClassicalAlgorithm::EcdsaP256Sha256, sig.as_bytes())?;
//! key.verify(ClassicalAlgorithm::EcdsaP256Sha256, b"payload", &received)?;
//! assert!(!ClassicalAlgorithm::EcdsaP256Sha256.is_post_quantum());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod algorithm;
mod jwk;
mod private;
mod public;
mod rsa_policy;
mod signature;

pub(crate) use algorithm::ClassicalDigest;
pub use algorithm::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalKeyType};
pub use private::ClassicalPrivateKey;
pub use public::{ClassicalPublicKey, MAX_CLASSICAL_DER_LEN};
pub use rsa_policy::{LEGACY_MIN_RSA_BITS, MAX_RSA_BITS, MIN_RSA_BITS};
pub use signature::ClassicalSignature;
pub(crate) use signature::{ec_der_to_fixed, ecdsa_fixed_to_der};

#[cfg(test)]
mod tests;
