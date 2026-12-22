//! Secret sharing and multi-party computation.
//!
//! * **Shamir over GF(2⁸)** for byte strings: [`split`] / [`combine`];
//!   any `k` of `n` shares reconstruct, `k − 1` reveal nothing.
//!   [`split_authenticated`] / [`combine_authenticated`] add a salted hash
//!   commitment to the secret so that a corrupted share is detected.
//! * **Shamir over the prime field** `Z/ℓ` (ℓ the Ed25519 group order) for
//!   integers: [`split_field`] / [`combine_field`] with [`FieldElement`].
//! * **Additive sharing** for MPC: [`split_additive`] /
//!   [`combine_additive`], Beaver triples from a [`TrustedDealer`], and the
//!   in-process n-party harness [`MpcSession`] (sums, products,
//!   comparisons).
//!
//! # Security model
//!
//! * **Shamir (both fields)** is information-theoretically hiding: any
//!   `k − 1` shares are uniformly distributed whatever the secret (tested
//!   exhaustively for small cases), so no adversary, classical or
//!   quantum, learns anything from fewer than `k` shares. Plain Shamir has
//!   no integrity: with exactly `k` shares a corrupted share yields a wrong
//!   secret without notice (extra shares beyond `k` are checked for
//!   consistency). The authenticated variant binds the secret to a SHA-256
//!   commitment (with a 256-bit salt that is itself shared, so the
//!   commitment hides low-entropy secrets); a reconstruction that does not
//!   open it is rejected. Holders who replace every share's commitment are
//!   detected only when the dealer's commitment is pinned
//!   ([`combine_verified`]).
//! * **GF(2⁸) arithmetic** is constant time (no tables, no
//!   secret-dependent branches); the prime field uses `curve25519-dalek`'s
//!   constant-time scalar arithmetic. Reconstruction branches on public
//!   metadata only.
//! * **MPC** ([`MpcSession`]): **semi-honest** parties (they follow the
//!   protocol but may pool what they see; any coalition of up to `n − 1`
//!   parties learns nothing beyond the opened values) and a **trusted
//!   dealer** that generates Beaver triples and random bits, sees them,
//!   and must not collude with any party. Malicious parties (who deviate)
//!   are not handled: there are no MACs on shares. The harness runs all
//!   parties in one process to test protocols; it is not a networked MPC
//!   runtime.
//! * Comparison ([`MpcSession::less_than`]) opens the comparison operand
//!   masked by a dealer value with 128 bits of statistical slack, so its
//!   leakage is bounded by `2⁻¹²⁷`; it is correct only for inputs in
//!   `[0, 2⁶⁴)`.
//! * Secrets (shares, triples, party state) are zeroised on drop and
//!   redacted in `Debug`.
//!
//! # Encodings
//!
//! | Type | Magic |
//! |---|---|
//! | [`Share`] (secret) | `LGHB` |
//! | [`FieldShare`] (secret) | `LGHF` |
//!
//! Both are versioned (`0x01`), length-checked, refuse trailing bytes and
//! never panic on arbitrary input. Additive shares and MPC state are
//! in-process values with no byte encoding in this release.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::sharing::{combine_authenticated, split_authenticated};
//!
//! // Escrow a document key with five trustees, any three can recover it.
//! let shares = split_authenticated("legalis/escrow/document-key/v1", b"0123456789abcdef", 3, 5)?;
//! let recovered = combine_authenticated("legalis/escrow/document-key/v1", &shares[1..4])?;
//! assert_eq!(recovered.expose(), b"0123456789abcdef");
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod additive;
mod bytes;
mod field;
mod gf256;
mod mpc;
mod prime;

pub use additive::{
    BeaverTripleShare, MAX_PARTIES, TrustedDealer, combine_additive, split_additive,
    split_additive_with,
};
pub use bytes::{
    MAX_SECRET_LEN, SHARE_MAGIC, SHARING_FORMAT_VERSION, Share, combine, combine_authenticated,
    combine_verified, split, split_authenticated, split_authenticated_with, split_with,
};
pub use field::{FIELD_ORDER_LE_HEX, FieldElement};
pub use mpc::{COMPARISON_BITS, COMPARISON_STATISTICAL_BITS, MpcSession, SharedValue};
pub use prime::{FIELD_SHARE_MAGIC, FieldShare, combine_field, split_field, split_field_with};

#[cfg(test)]
mod mpc_tests;
#[cfg(test)]
mod tests;
