//! Range proofs: a committed integer lies in `[0, 2^n)`.
//!
//! Most callers want the statement layer ([`crate::zk::Predicate`] with
//! `at_least`, `at_most`, `between`, ...), which turns a comparison with
//! any bound, signed or unsigned, into the right range statements. This
//! module is the building block underneath, usable on its own:
//!
//! | Type | Protocol | Size for one 64-bit value | Size for `m` values |
//! |---|---|---|---|
//! | [`RangeProof`] | Bulletproofs (logarithmic) | 680 bytes | 64 more bytes per doubling of `m` |
//! | [`BitRangeProof`] | bit decomposition (linear) | 8266 bytes | one proof per value |
//!
//! # Why Bulletproofs are implemented here
//!
//! The `bulletproofs` crate (5.0.0 when this was written) depends on
//! `curve25519-dalek` 4, `rand` 0.8, `merlin` and `clear_on_drop`, whose
//! build script compiles C. Using it would have put a second, older copy of
//! the curve arithmetic and a C build into a crate that promises neither.
//! The protocol is implemented here on the workspace's `curve25519-dalek`,
//! this crate's transcript and this crate's generators, and is checked
//! against the independent bit-decomposition proof in the test suite: both
//! must accept and reject the same commitments.
//!
//! # What exactly is proven
//!
//! A commitment hides an element of the scalar field of ristretto255, the
//! integers modulo a prime `l` just above 2^252. A verified proof for `n`
//! bits says that the hidden element, read as an integer in `[0, l)`, is
//! below `2^n`. Negative numbers are stored as `l - |v|` and are therefore
//! **outside** every range of this module, as they should be; nothing wraps
//! around. Ranges with other bounds (`18 <= age`, `-5 <= x <= 5`) are
//! obtained by shifting the commitment, which is what the statement layer
//! does.
//!
//! # Security model
//!
//! *What a verified proof means.* Whoever made the proof knew openings of
//! the commitments to integers in `[0, 2^n)`. Nothing else about the
//! values is revealed.
//!
//! *Assumptions.* Soundness: discrete logarithms in ristretto255 are
//! infeasible and SHA-512 is a random oracle (Fiat-Shamir over a
//! logarithmic number of rounds). **Not post-quantum:** a quantum computer
//! that computes discrete logarithms can forge these proofs. Zero-knowledge
//! holds against any adversary, quantum or not: what is hidden today stays
//! hidden.
//!
//! *Side channels.* The prover handles the bits of a value and the blinding
//! factors without secret-dependent branches or memory indices in the
//! logarithmic proof. The bit-decomposition proof selects the real branch
//! of each OR by the bit and is not hardened against an attacker who
//! observes the prover's memory access pattern. Verification handles only
//! public data and is variable-time.
//!
//! *Limits.* `n` is 8, 16, 32 or 64; one [`RangeProof`] covers at most
//! [`MAX_RANGE_VALUES`] commitments. There is no batch verification of
//! several proofs.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::rand::SystemRandom;
//! use legalis_crypto::zk::range::{self, RangeBits};
//! use legalis_crypto::zk::{commit, AttributeValue, ProofContext};
//!
//! // Two household incomes, each shown to fit in 32 bits, in one proof.
//! let (c1, o1) = commit(&AttributeValue::from(3_200_000u64))?;
//! let (c2, o2) = commit(&AttributeValue::from(0u64))?;
//! let context = ProofContext::new("legalis/example/income/v1", "household-9")?;
//!
//! let proof = range::prove_range(
//!     &mut SystemRandom, &context, RangeBits::Bits32, &[(&c1, &o1), (&c2, &o2)])?;
//! range::verify_range(&context, RangeBits::Bits32, &[c1, c2], &proof)?;
//!
//! // The order of the commitments is part of the statement.
//! assert!(range::verify_range(&context, RangeBits::Bits32, &[c2, c1], &proof).is_err());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod bitwise;
pub(crate) mod bulletproof;
pub(crate) mod inner_product;

use std::fmt;

use self::bulletproof::RangeProofBody;
use super::commitment::{Commitment, Opening, ZK_FORMAT_VERSION};
use super::context::ProofContext;
use super::transcript::{ProverRng, ZkTranscript};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

pub use bitwise::{
    BIT_RANGE_PROOF_MAGIC, BitRangeProof, prove_range_bitwise, verify_range_bitwise,
};

/// Magic bytes of an encoded [`RangeProof`]: `"LGZR"`.
pub const RANGE_PROOF_MAGIC: [u8; 4] = *b"LGZR";

/// Largest number of commitments one [`RangeProof`] covers.
pub const MAX_RANGE_VALUES: usize = bulletproof::MAX_VALUES;

/// Transcript family of the protocols of this module.
const RANGE_DOMAIN: &str = "legalis-crypto/zk/range/v1";

const WHAT: &str = "zk range proof";

/// The width `n` of a range `[0, 2^n)`.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::range::RangeBits;
///
/// assert_eq!(RangeBits::Bits32.bits(), 32);
/// assert_eq!(RangeBits::from_bits(8)?, RangeBits::Bits8);
/// assert!(RangeBits::from_bits(12).is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum RangeBits {
    /// `[0, 256)`.
    Bits8,
    /// `[0, 65536)`.
    Bits16,
    /// `[0, 2^32)`.
    Bits32,
    /// `[0, 2^64)`.
    Bits64,
}

impl RangeBits {
    /// The number of bits.
    #[must_use]
    pub const fn bits(self) -> u32 {
        match self {
            Self::Bits8 => 8,
            Self::Bits16 => 16,
            Self::Bits32 => 32,
            Self::Bits64 => 64,
        }
    }

    /// The width for a number of bits.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but 8, 16, 32 or 64.
    pub fn from_bits(bits: u32) -> Result<Self> {
        match bits {
            8 => Ok(Self::Bits8),
            16 => Ok(Self::Bits16),
            32 => Ok(Self::Bits32),
            64 => Ok(Self::Bits64),
            other => Err(CryptoError::malformed(
                WHAT,
                format!("a range is 8, 16, 32 or 64 bits wide, not {other}"),
            )),
        }
    }

    /// The largest value of the range, `2^n - 1`.
    #[must_use]
    pub const fn max_value(self) -> u64 {
        match self {
            Self::Bits64 => u64::MAX,
            other => (1u64 << other.bits()) - 1,
        }
    }
}

/// Starts the transcript of `protocol` under `context`.
pub(crate) fn range_transcript(
    protocol: &'static str,
    context: &ProofContext,
) -> Result<ZkTranscript> {
    let mut t = ZkTranscript::new(RANGE_DOMAIN, protocol)?;
    context.absorb(&mut t);
    Ok(t)
}

/// The integer of an opening, if it lies in `[0, 2^n)`.
pub(crate) fn range_value(opening: &Opening, bits: RangeBits) -> Result<u64> {
    let integer = opening.value().integer().ok_or_else(|| {
        CryptoError::unsupported(format!(
            "a range proof about a {} attribute",
            opening.kind()
        ))
    })?;
    u64::try_from(integer)
        .ok()
        .filter(|value| *value <= bits.max_value())
        .ok_or_else(|| CryptoError::not_satisfied("the committed value is outside the range"))
}

/// A logarithmic-size proof (Bulletproofs) that every one of 1 to
/// [`MAX_RANGE_VALUES`] committed integers lies in `[0, 2^n)`.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZR"` |
/// | version | 1 | `0x01` |
/// | bits | 1 | `n`: 8, 16, 32 or 64 |
/// | values | 1 | `m`: number of commitments, 1 to 64 |
/// | `A`, `S`, `T1`, `T2` | 4 * 32 | group elements |
/// | `t_x`, `tau_x`, `mu` | 3 * 32 | scalars |
/// | rounds | 1 | `k = log2(n * m')`, `m'` = `m` rounded up to a power of two |
/// | `L_1`, `R_1`, ... | `k` * 64 | group elements |
/// | `a`, `b` | 2 * 32 | scalars |
///
/// Group elements are canonical ristretto255 encodings, scalars canonical
/// little-endian integers below the group order; anything else is refused
/// when parsing. Text form (`Display`, `FromStr`, serde): unpadded
/// base64url.
///
/// # Example
///
/// ```
/// use legalis_crypto::rand::SystemRandom;
/// use legalis_crypto::zk::range::{self, RangeBits, RangeProof};
/// use legalis_crypto::zk::{commit, AttributeValue, ProofContext};
///
/// let (commitment, opening) = commit(&AttributeValue::from(34u64))?;
/// let context = ProofContext::new("legalis/example/v1", "record-17")?;
/// let proof = range::prove_range(
///     &mut SystemRandom, &context, RangeBits::Bits8, &[(&commitment, &opening)])?;
/// let parsed = RangeProof::from_bytes(&proof.to_bytes())?;
/// assert_eq!(parsed.to_bytes().len(), 488);
/// range::verify_range(&context, RangeBits::Bits8, &[commitment], &parsed)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct RangeProof {
    bits: RangeBits,
    values: usize,
    body: RangeProofBody,
}

impl RangeProof {
    /// Wraps the messages of a proof (the tests build proofs from the
    /// protocol functions directly).
    #[cfg(test)]
    pub(crate) fn from_parts(bits: RangeBits, values: usize, body: RangeProofBody) -> Self {
        Self { bits, values, body }
    }

    /// The width `n` of the range the proof was made for.
    #[must_use]
    pub fn bits(&self) -> RangeBits {
        self.bits
    }

    /// The number of commitments the proof covers.
    #[must_use]
    pub fn value_count(&self) -> usize {
        self.values
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, an unknown width, a count
    /// of zero or above the limit, a number of rounds that does not match,
    /// truncation, trailing bytes, a byte string that is not a group
    /// element or a non-canonical scalar;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&RANGE_PROOF_MAGIC, ZK_FORMAT_VERSION)?;
        let bits = RangeBits::from_bits(u32::from(r.u8()?))?;
        let values = usize::from(r.u8()?);
        if values == 0 || values > MAX_RANGE_VALUES {
            return Err(CryptoError::malformed(
                WHAT,
                format!("{values} values, expected 1..={MAX_RANGE_VALUES}"),
            ));
        }
        let body = RangeProofBody::decode(&mut r)?;
        r.finish()?;
        if body.rounds() != bulletproof::rounds_for(bits.bits() as usize, values)? {
            return Err(CryptoError::malformed(
                WHAT,
                "the number of rounds does not match the width and the number of values",
            ));
        }
        Ok(Self { bits, values, body })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(7 + RangeProofBody::encoded_len(self.body.rounds()));
        out.extend_from_slice(&RANGE_PROOF_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        out.push(self.bits.bits() as u8);
        // 1..=64 by construction and by the parser.
        out.push(self.values as u8);
        self.body.encode(&mut out);
        out
    }
}

impl fmt::Debug for RangeProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RangeProof({} bits, {} values)",
            self.bits.bits(),
            self.values
        )
    }
}

base64url_text_impls!(RangeProof, "a base64url-encoded range proof");

/// Proves that every committed integer lies in `[0, 2^n)`, in one proof.
///
/// `entries` pairs each commitment with its opening, in the order the
/// verifier will list the commitments. Integers of any ordered kind are
/// accepted (unsigned, signed, amount, date); a negative one is outside
/// the range.
///
/// Transcript: family `legalis-crypto/zk/range/v1`, protocol
/// `bulletproof`; the [`ProofContext`], the width, the number of
/// commitments and every commitment, then the prover's messages.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when an opening does not open its
/// commitment or a value is outside the range;
/// [`CryptoError::Unsupported`] for a text or boolean attribute;
/// [`CryptoError::Malformed`] for no entry and
/// [`CryptoError::LimitExceeded`] for more than [`MAX_RANGE_VALUES`].
pub fn prove_range(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    bits: RangeBits,
    entries: &[(&Commitment, &Opening)],
) -> Result<RangeProof> {
    if entries.is_empty() {
        return Err(CryptoError::malformed(
            WHAT,
            "a range proof covers at least one value",
        ));
    }
    if entries.len() > MAX_RANGE_VALUES {
        return Err(CryptoError::limit(format!(
            "a range proof over {} values exceeds the limit of {MAX_RANGE_VALUES}",
            entries.len()
        )));
    }
    let mut elements = Vec::with_capacity(entries.len());
    let mut values = zeroize::Zeroizing::new(Vec::with_capacity(entries.len()));
    let mut blindings = zeroize::Zeroizing::new(Vec::with_capacity(entries.len()));
    for (commitment, opening) in entries {
        commitment
            .verify_opening(opening)
            .map_err(|_| CryptoError::not_satisfied("the opening does not open the commitment"))?;
        values.push(range_value(opening, bits)?);
        blindings.push(opening.blinding);
        elements.push(*commitment.element());
    }
    let mut transcript = range_transcript("bulletproof", context)?;
    let secrets = entries
        .iter()
        .flat_map(|(_, opening)| [&opening.value_scalar, &opening.blinding]);
    // The hedged nonces are keyed by the whole statement (context, width,
    // number of values, commitments), not only by the context: with a
    // repeating RNG, another width or commitment list must not reuse alpha,
    // rho, tau1, tau2. `bulletproof::prove` absorbs the statement into the
    // real transcript itself; the copy here only keys the generator.
    let mut keyed = transcript.clone();
    bulletproof::absorb_statement(&mut keyed, bits.bits() as usize, &elements)?;
    let mut prng = ProverRng::new(rng, &keyed, secrets)?;
    drop(keyed);
    let body = bulletproof::prove(
        &mut transcript,
        &mut prng,
        bits.bits() as usize,
        &elements,
        &values,
        &blindings,
    )?;
    Ok(RangeProof {
        bits,
        values: entries.len(),
        body,
    })
}

/// Verifies a proof made by [`prove_range`] for these commitments, in this
/// order.
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify for
/// this width, these commitments and this context;
/// [`CryptoError::Malformed`] / [`CryptoError::LimitExceeded`] for no
/// commitment or too many.
pub fn verify_range(
    context: &ProofContext,
    bits: RangeBits,
    commitments: &[Commitment],
    proof: &RangeProof,
) -> Result<()> {
    if commitments.is_empty() {
        return Err(CryptoError::malformed(
            WHAT,
            "a range proof covers at least one value",
        ));
    }
    if commitments.len() > MAX_RANGE_VALUES {
        return Err(CryptoError::limit(format!(
            "a range proof over {} values exceeds the limit of {MAX_RANGE_VALUES}",
            commitments.len()
        )));
    }
    if proof.bits != bits || proof.values != commitments.len() {
        return Err(CryptoError::verification("zero-knowledge proof"));
    }
    let elements: Vec<_> = commitments.iter().map(|c| *c.element()).collect();
    let mut transcript = range_transcript("bulletproof", context)?;
    bulletproof::verify(
        &mut transcript,
        bits.bits() as usize,
        &elements,
        &proof.body,
    )
}

#[cfg(test)]
mod tests;
