//! The bit-decomposition range proof: the simple, linear-size construction
//! that predates Bulletproofs.
//!
//! It shares no code with [`super::bulletproof`] beyond the group and the
//! transcript: it is built on the sigma-protocol engine. The test suite
//! uses it as an independent implementation of the same statement and
//! checks that both accept and reject the same commitments.
//!
//! # Protocol
//!
//! For `V = v * G + gamma * H` and `n` bits:
//!
//! 1. the prover commits to every bit: `B_i = b_i * G + r_i * H`;
//! 2. it proves, in one sigma proof, the AND of
//!    * for every `i`: `B_i` opens to 0 **or** `B_i` opens to 1;
//!    * `V - sum_i 2^i * B_i = d * H` (the bits add up to the value).
//!
//! The second statement makes `V` a commitment to `sum_i 2^i * b_i`, which
//! lies in `[0, 2^n)` because every `b_i` is a bit and `2^n` is far below
//! the group order.
//!
//! # Transcript
//!
//! Family `legalis-crypto/zk/range/v1`, protocol `bit-decomposition`: the
//! [`ProofContext`], `range-bits`, `range-commitment`, one `bit-commitment`
//! per bit, then the sigma engine.

use std::fmt;

use curve25519_dalek::ristretto::RistrettoPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::VartimeMultiscalarMul;
use subtle::{Choice, ConditionallySelectable};
use zeroize::Zeroizing;

use super::{RangeBits, range_transcript, range_value};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;
use crate::zk::commitment::{Commitment, Opening, ZK_FORMAT_VERSION};
use crate::zk::context::ProofContext;
use crate::zk::group::{ELEMENT_LEN, Element, pedersen_commit};
use crate::zk::sigma::engine::{self, Formula, ProofBody};
use crate::zk::sigma::relations;
use crate::zk::transcript::{ProverRng, ZkTranscript};

/// Magic bytes of an encoded [`BitRangeProof`]: `"LGZB"`.
pub const BIT_RANGE_PROOF_MAGIC: [u8; 4] = *b"LGZB";

const WHAT: &str = "zk bit-decomposition range proof";

/// A bit-decomposition proof that one committed integer lies in
/// `[0, 2^n)`.
///
/// It proves the same statement as a [`super::RangeProof`] over a single
/// commitment, by a simpler and independently coded protocol, at about
/// `128 * n` bytes instead of a few hundred. Use [`super::RangeProof`]
/// unless you want exactly that independence (the test suite does).
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZB"` |
/// | version | 1 | `0x01` |
/// | bits | 1 | `n`: 8, 16, 32 or 64 |
/// | bit commitments | 32 each | `n` group elements |
/// | sigma proof | `68 + 96 * n` | challenge, `n` branch challenges, `2n + 1` responses, each list preceded by its `u16` count |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url.
///
/// # Example
///
/// ```
/// use legalis_crypto::rand::SystemRandom;
/// use legalis_crypto::zk::range::{self, RangeBits};
/// use legalis_crypto::zk::{commit, AttributeValue, ProofContext};
///
/// let (commitment, opening) = commit(&AttributeValue::from(200u64))?;
/// let context = ProofContext::new("legalis/example/v1", "record-17")?;
/// let proof = range::prove_range_bitwise(
///     &mut SystemRandom, &context, RangeBits::Bits8, &commitment, &opening)?;
/// range::verify_range_bitwise(&context, RangeBits::Bits8, &commitment, &proof)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct BitRangeProof {
    bits: RangeBits,
    bit_commitments: Vec<Element>,
    sigma: ProofBody,
}

impl BitRangeProof {
    /// The width `n` of the range `[0, 2^n)` the proof was made for.
    #[must_use]
    pub fn bits(&self) -> RangeBits {
        self.bits
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, an unknown width,
    /// truncation, trailing bytes, a byte string that is not a group
    /// element, a non-canonical scalar or counts that do not match the
    /// width; [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&BIT_RANGE_PROOF_MAGIC, ZK_FORMAT_VERSION)?;
        let bits = RangeBits::from_bits(u32::from(r.u8()?))?;
        let n = bits.bits() as usize;
        let mut bit_commitments = Vec::with_capacity(n);
        for _ in 0..n {
            bit_commitments.push(Element::from_bytes(WHAT, r.take(ELEMENT_LEN)?)?);
        }
        let sigma = ProofBody::decode(&mut r)?;
        r.finish()?;
        if sigma.or_challenges.len() != n || sigma.responses.len() != 2 * n + 1 {
            return Err(CryptoError::malformed(
                WHAT,
                "the number of scalars does not match the width",
            ));
        }
        Ok(Self {
            bits,
            bit_commitments,
            sigma,
        })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let n = self.bit_commitments.len();
        let mut out = Vec::with_capacity(6 + ELEMENT_LEN * (4 * n + 2) + 4);
        out.extend_from_slice(&BIT_RANGE_PROOF_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        out.push(self.bits.bits() as u8);
        for commitment in &self.bit_commitments {
            out.extend_from_slice(commitment.as_bytes());
        }
        // The counts are 64 and 129 at most: they always fit.
        if self.sigma.encode(&mut out).is_err() {
            out.truncate(5);
        }
        out
    }
}

impl fmt::Debug for BitRangeProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BitRangeProof({} bits)", self.bits.bits())
    }
}

base64url_text_impls!(
    BitRangeProof,
    "a base64url-encoded bit-decomposition range proof"
);

/// Absorbs the statement and the bit commitments.
fn absorb(
    transcript: &mut ZkTranscript,
    bits: RangeBits,
    commitment: &Element,
    bit_commitments: &[Element],
) {
    transcript.append_u64("range-bits", u64::from(bits.bits()));
    transcript.append_point("range-commitment", &commitment.bytes);
    for bit_commitment in bit_commitments {
        transcript.append_point("bit-commitment", &bit_commitment.bytes);
    }
}

/// `commitment - sum_i 2^i * B_i`.
fn link_target(commitment: &Element, bit_commitments: &[Element]) -> RistrettoPoint {
    let mut weights = Vec::with_capacity(bit_commitments.len() + 1);
    let mut weight = Scalar::ONE;
    for _ in bit_commitments {
        weights.push(-weight);
        weight += weight;
    }
    weights.push(Scalar::ONE);
    RistrettoPoint::vartime_multiscalar_mul(
        weights.iter(),
        bit_commitments
            .iter()
            .map(|b| &b.point)
            .chain(std::iter::once(&commitment.point)),
    )
}

/// The protocol only: it uses the low `bits` bits of `value` and does not
/// check that `commitment` opens to `value` under `blinding`. The public
/// function does; a proof made from inputs that fail the check does not
/// verify.
pub(crate) fn prove(
    transcript: &mut ZkTranscript,
    prng: &mut ProverRng,
    bits: RangeBits,
    commitment: &Element,
    value: u64,
    blinding: &Scalar,
) -> Result<BitRangeProof> {
    let n = bits.bits() as usize;
    let g = relations::g()?.point;
    let bit_blindings = prng.scalars(n)?;
    let mut bit_commitments = Vec::with_capacity(n);
    let mut branches = Vec::with_capacity(n + 1);
    let mut link_blinding = Zeroizing::new(*blinding);
    let mut weight = Scalar::ONE;
    for (i, bit_blinding) in bit_blindings.iter().enumerate() {
        let bit = ((value >> i) & 1) as u8;
        let digit = Scalar::conditional_select(&Scalar::ZERO, &Scalar::ONE, Choice::from(bit));
        let point = pedersen_commit(&digit, bit_blinding)?;
        bit_commitments.push(Element::new(point));
        // Which of the two branches is real depends on the bit; see the
        // side-channel note of the sigma engine.
        branches.push(Formula::Or(vec![
            Formula::leaf(
                relations::blinding_only(point)?,
                (bit == 0).then(|| vec![*bit_blinding]),
            ),
            Formula::leaf(
                relations::blinding_only(point - g)?,
                (bit == 1).then(|| vec![*bit_blinding]),
            ),
        ]));
        *link_blinding -= weight * bit_blinding;
        weight += weight;
    }
    branches.push(Formula::leaf(
        relations::blinding_only(link_target(commitment, &bit_commitments))?,
        Some(vec![*link_blinding]),
    ));
    absorb(transcript, bits, commitment, &bit_commitments);
    let sigma = engine::prove(&Formula::And(branches), transcript, prng)?;
    Ok(BitRangeProof {
        bits,
        bit_commitments,
        sigma,
    })
}

/// Proves that the integer committed in `commitment` lies in `[0, 2^n)` by
/// bit decomposition.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the opening does not open the
/// commitment or the value is outside the range;
/// [`CryptoError::Unsupported`] for a text or boolean attribute.
pub fn prove_range_bitwise(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    bits: RangeBits,
    commitment: &Commitment,
    opening: &Opening,
) -> Result<BitRangeProof> {
    commitment
        .verify_opening(opening)
        .map_err(|_| CryptoError::not_satisfied("the opening does not open the commitment"))?;
    let value = range_value(opening, bits)?;
    let mut transcript = range_transcript("bit-decomposition", context)?;
    // The hedged nonces are keyed by the whole statement (context, width,
    // commitment), not only by the context: with a repeating RNG, another
    // width or commitment must not reuse the bit blindings. The verifier's
    // transcript is unchanged: the statement is absorbed into a copy that
    // only keys the generator.
    let mut keyed = transcript.clone();
    absorb(&mut keyed, bits, commitment.element(), &[]);
    let mut prng = ProverRng::new(rng, &keyed, [&opening.value_scalar, &opening.blinding])?;
    drop(keyed);
    prove(
        &mut transcript,
        &mut prng,
        bits,
        commitment.element(),
        value,
        &opening.blinding,
    )
}

/// Verifies a proof made by [`prove_range_bitwise`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify for
/// this width, commitment and context.
pub fn verify_range_bitwise(
    context: &ProofContext,
    bits: RangeBits,
    commitment: &Commitment,
    proof: &BitRangeProof,
) -> Result<()> {
    let n = bits.bits() as usize;
    if proof.bits != bits || proof.bit_commitments.len() != n {
        return Err(CryptoError::verification("zero-knowledge proof"));
    }
    let g = relations::g()?.point;
    let mut branches = Vec::with_capacity(n + 1);
    for bit_commitment in &proof.bit_commitments {
        branches.push(Formula::Or(vec![
            Formula::statement(relations::blinding_only(bit_commitment.point)?),
            Formula::statement(relations::blinding_only(bit_commitment.point - g)?),
        ]));
    }
    branches.push(Formula::statement(relations::blinding_only(link_target(
        commitment.element(),
        &proof.bit_commitments,
    ))?));
    let mut transcript = range_transcript("bit-decomposition", context)?;
    absorb(
        &mut transcript,
        bits,
        commitment.element(),
        &proof.bit_commitments,
    );
    engine::verify(&Formula::And(branches), &mut transcript, &proof.sigma)
}
