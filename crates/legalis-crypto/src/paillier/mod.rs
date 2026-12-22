//! Paillier additively homomorphic encryption, for privacy-preserving
//! aggregation of audit and statistics values.
//!
//! * [`PaillierSecretKey::generate`]: a key pair with a 3072-bit modulus
//!   (2048 bits at least, [`PaillierSecretKey::generate_with`]).
//! * [`PaillierPublicKey::encrypt_i64`] / [`encrypt_i128`] /
//!   [`encrypt_fixed`]: probabilistic encryption of signed integers and
//!   fixed-point amounts.
//! * [`PaillierPublicKey::add`], [`add_i128`], [`mul_i128`],
//!   [`rerandomize`]: computing on ciphertexts without the secret key.
//! * [`PaillierSecretKey::decrypt`] → [`Plaintext`]: CRT decryption with a
//!   fault check and a wrap-around check.
//!
//! [`encrypt_i128`]: PaillierPublicKey::encrypt_i128
//! [`encrypt_fixed`]: PaillierPublicKey::encrypt_fixed
//! [`add_i128`]: PaillierPublicKey::add_i128
//! [`mul_i128`]: PaillierPublicKey::mul_i128
//! [`rerandomize`]: PaillierPublicKey::rerandomize
//!
//! # Construction
//!
//! `n = p·q` with `p`, `q` random primes of equal size (top two bits set,
//! a trial-division sieve over the primes below 2¹⁴, then Miller-Rabin
//! with 40 random bases), `|p − q| > 2^(bits/2 − 100)` and
//! `gcd(n, φ(n)) = 1`. The generator is `g = n + 1`.
//! `Enc(m; r) = (1 + m·n) · rⁿ mod n²` with a fresh uniformly random
//! `r ∈ Z*_n` from the crate's random source (injectable with the `_with`
//! variants). Decryption uses the CRT over `p²` and `q²` (Paillier 1999,
//! §7), then recovers `r = (c mod n)^(n⁻¹ mod φ(n)) mod n` and re-encrypts:
//! a computation fault yields [`crate::CryptoError::Internal`], never a
//! wrong plaintext.
//!
//! Signed values are encoded as `v mod n` and decoded as negative above
//! `n / 2`. Every ciphertext carries a public bound on `|plaintext|`
//! derived from the plaintext type and the operations performed (see
//! [`Ciphertext`]); decryption refuses a bound that reaches `n / 2`, so a
//! sum that may have wrapped the modulus is an error, never a wrong total.
//!
//! # Security model
//!
//! * **Semantic security (IND-CPA)** under the decisional composite
//!   residuosity assumption, against **passive** adversaries. Paillier is
//!   malleable by design: anyone can add to or scale an encrypted value.
//!   It gives no integrity: authenticate ciphertexts (for example sign the
//!   encoded aggregate with [`crate::sign`]) when tampering matters. The
//!   public bound is bookkeeping, not authentication: decryption only
//!   detects bounds inconsistent with the plaintext.
//! * **Not post-quantum.** Shor's algorithm factors `n`; ciphertexts
//!   recorded today can be decrypted by a future quantum computer. Use it
//!   only for values whose confidentiality has a limited lifetime, and
//!   prefer [`crate::sharing`] (information-theoretic) where a quantum
//!   adversary matters.
//! * **No constant-time claim.** `num-bigint` arithmetic (modular
//!   exponentiation, inversion, division) has data-dependent timing and
//!   memory access, so key generation and decryption may leak through side
//!   channels to a co-located attacker. Do not decrypt attacker-chosen
//!   ciphertexts on shared hardware.
//! * **Zeroisation is best effort.** The secret factors and CRT constants
//!   are overwritten when the key is dropped, but `num-bigint` temporaries
//!   created while generating keys and decrypting are freed without being
//!   wiped.
//! * Intended use: aggregation of audit counters, amounts and statistics by
//!   a party that must not see individual values, with decryption by a
//!   separate key holder.
//!
//! # Encodings
//!
//! | Type | Magic |
//! |---|---|
//! | [`PaillierPublicKey`] | `LGPP` |
//! | [`PaillierSecretKey`] (secret) | `LGPS` |
//! | [`Ciphertext`] | `LGPC` |
//!
//! All are versioned (`0x01`), minimally encoded, length-checked, refuse
//! trailing bytes and never panic on arbitrary input.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::paillier::{PaillierSecretKey, MIN_MODULUS_BITS};
//! use legalis_crypto::rand::SystemRandom;
//!
//! let auditor = PaillierSecretKey::generate_with(&mut SystemRandom, MIN_MODULUS_BITS)?;
//! let pk = auditor.public_key();
//!
//! // Branch offices report encrypted fines (in cents); the aggregator adds
//! // them without seeing any single amount.
//! let reports = [pk.encrypt_fixed(125_000, 2)?, pk.encrypt_fixed(-2_550, 2)?];
//! let total = pk.add(&reports[0], &reports[1])?;
//!
//! assert_eq!(auditor.decrypt(&total)?.to_decimal_string(), "1224.50");
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod ciphertext;
mod keys;
mod prime;

pub use ciphertext::{CIPHERTEXT_MAGIC, Ciphertext, MAX_SCALE, Plaintext};
pub use keys::{
    DEFAULT_MODULUS_BITS, MAX_MODULUS_BITS, MIN_MODULUS_BITS, PAILLIER_FORMAT_VERSION,
    PUBLIC_KEY_MAGIC, PaillierPublicKey, PaillierSecretKey, SECRET_KEY_MAGIC,
};

#[cfg(test)]
mod tests;
