//! Sigma protocols about single commitments: the building blocks under
//! [`crate::zk::prove`].
//!
//! Most callers want the statement layer ([`crate::zk::Predicate`],
//! [`crate::zk::prove`], [`crate::zk::verify`]), which names attributes,
//! composes these protocols with AND and OR and adds range proofs. The
//! functions here prove one fact about one or two bare [`Commitment`]s:
//!
//! | Functions | Fact proven without revealing the value |
//! |---|---|
//! | [`prove_opening`] / [`verify_opening`] | the prover knows the value and blinding factor inside the commitment |
//! | [`prove_value`] / [`verify_value`] | the commitment opens to a given public value |
//! | [`prove_same_value`] / [`verify_same_value`] | two commitments hide the same value |
//! | [`prove_different_value`] / [`verify_different_value`] | the committed value is not a given public value |
//! | [`prove_bit`] / [`verify_bit`] | the committed value is 0 or 1 |
//! | [`prove_membership`] / [`verify_membership`] | the committed value is one of a public set, without showing which |
//!
//! # Security model
//!
//! *What a verified proof means.* Whoever produced it knew, when producing
//! it, secret numbers that make the stated fact true for exactly the
//! commitments, public values and [`ProofContext`] given to the verifier
//! (a proof of knowledge: the secret can be extracted from a prover that
//! succeeds twice on the same first message, see the tests). It does **not**
//! say who that was, nor that the commitment belongs to any person: that
//! comes from a signature over the commitment ([`crate::zk::Credential`]).
//!
//! *Assumptions.* Soundness holds if discrete logarithms in ristretto255
//! are infeasible and SHA-512 behaves as a random oracle (the Fiat-Shamir
//! transformation). Both are classical assumptions: **a quantum computer
//! that computes discrete logarithms can prove false statements.**
//! Zero-knowledge needs no assumption beyond the random oracle: the proofs
//! are perfectly simulatable (the test suite contains the simulator), so
//! what a proof hides stays hidden against any future computer.
//!
//! *What is not hidden.* The commitments, the public values and sets, the
//! context and the kind of fact proven. Two proofs about the same
//! commitment are linkable through it.
//!
//! *Proof size.* 37 bytes plus 32 bytes per secret scalar and per branch
//! challenge; a membership proof over `n` values is `64*n + 9` bytes.
//!
//! # Transcript
//!
//! Family `legalis-crypto/zk/sigma/v1`. After the common header (see
//! [`crate::zk`]) each protocol absorbs its name, the [`ProofContext`] and
//! its public inputs under the labels shown on each function, then the
//! complete relation (shape, every base and target point), the prover's
//! commitments, and draws one challenge.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::rand::SystemRandom;
//! use legalis_crypto::zk::{commit, sigma, AttributeValue, ProofContext};
//!
//! // The holder committed to a residency status.
//! let (commitment, opening) = commit(&AttributeValue::from("permanent"))?;
//! let allowed = [AttributeValue::from("permanent"), AttributeValue::from("long-term")];
//! let context = ProofContext::new("legalis/example/residency/v1", "JP-IMMIGRATION-22")?;
//!
//! let proof =
//!     sigma::prove_membership(&mut SystemRandom, &context, &commitment, &opening, &allowed)?;
//! sigma::verify_membership(&context, &commitment, &allowed, &proof)?;
//!
//! // Not a proof for another statute.
//! let other = ProofContext::new("legalis/example/residency/v1", "JP-IMMIGRATION-23")?;
//! assert!(sigma::verify_membership(&other, &commitment, &allowed, &proof).is_err());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

pub(crate) mod engine;
pub(crate) mod relations;

use std::fmt;

use curve25519_dalek::scalar::Scalar;
use subtle::ConstantTimeEq;

use self::engine::{Formula, ProofBody};
use super::commitment::{Commitment, Opening, ZK_FORMAT_VERSION};
use super::context::ProofContext;
use super::transcript::{ProverRng, ZkTranscript};
use super::value::{AttributeKind, AttributeValue, canonical_set};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// Magic bytes of an encoded [`SigmaProof`]: `"LGZG"`.
pub const SIGMA_PROOF_MAGIC: [u8; 4] = *b"LGZG";

/// Transcript family of the protocols of this module.
const SIGMA_DOMAIN: &str = "legalis-crypto/zk/sigma/v1";

/// A non-interactive sigma proof made by one of the `prove_*` functions of
/// this module. It verifies only with the matching `verify_*` function, the
/// same commitments, public values and context.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZG"` |
/// | version | 1 | `0x01` |
/// | challenge | 32 | the Fiat-Shamir challenge |
/// | count | 2 | number of branch challenges, big-endian |
/// | branch challenges | 32 each | for every OR with `n` branches, the first `n - 1` |
/// | count | 2 | number of responses, big-endian |
/// | responses | 32 each | one per secret scalar |
///
/// Scalars are canonical (below the group order), little-endian. Text form
/// (`Display`, `FromStr`, serde): unpadded base64url.
///
/// # Example
///
/// ```
/// use legalis_crypto::rand::SystemRandom;
/// use legalis_crypto::zk::{commit, sigma, AttributeValue, ProofContext};
///
/// let (commitment, opening) = commit(&AttributeValue::from(34u64))?;
/// let context = ProofContext::new("legalis/example/v1", "record-17")?;
/// let proof = sigma::prove_opening(&mut SystemRandom, &context, &commitment, &opening)?;
/// let wire = proof.to_string();
/// let parsed: sigma::SigmaProof = wire.parse()?;
/// sigma::verify_opening(&context, &commitment, &parsed)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SigmaProof {
    body: ProofBody,
}

impl SigmaProof {
    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, truncation, trailing
    /// bytes, a count over the limit or a non-canonical scalar;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("zk sigma proof", bytes);
        r.header(&SIGMA_PROOF_MAGIC, ZK_FORMAT_VERSION)?;
        let body = ProofBody::decode(&mut r)?;
        r.finish()?;
        Ok(Self { body })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            41 + 32 * (self.body.or_challenges.len() + self.body.responses.len()),
        );
        out.extend_from_slice(&SIGMA_PROOF_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        // Proofs are only built by the engine (bounded) or by the parser
        // (bounded): the counts always fit.
        if self.body.encode(&mut out).is_err() {
            out.truncate(5);
        }
        out
    }
}

impl fmt::Debug for SigmaProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SigmaProof({} branch challenges, {} responses)",
            self.body.or_challenges.len(),
            self.body.responses.len()
        )
    }
}

base64url_text_impls!(SigmaProof, "a base64url-encoded sigma proof");

/// Refuses an opening that does not open the commitment.
fn check_opening(commitment: &Commitment, opening: &Opening) -> Result<()> {
    commitment
        .verify_opening(opening)
        .map_err(|_| CryptoError::not_satisfied("the opening does not open the commitment"))
}

/// Refuses a claim about a value of another kind than the committed one.
///
/// A bare [`Commitment`] binds a scalar, not a kind (unsigned 5, signed 5
/// and the date 5 are one scalar), so the verifier cannot tell kinds
/// apart; the prover refuses to make a claim whose kind is not the kind of
/// its opening, as documented. Kinds are bound for the verifier only
/// through [`crate::zk::CommittedAttributes`] and the statement layer.
fn check_kind(opening: &Opening, claimed: AttributeKind) -> Result<()> {
    if opening.kind() == claimed {
        Ok(())
    } else {
        Err(CryptoError::not_satisfied(
            "the claimed value is of another kind than the committed value",
        ))
    }
}

/// Starts the transcript of `protocol` under `context`.
fn transcript(protocol: &'static str, context: &ProofContext) -> Result<ZkTranscript> {
    let mut t = ZkTranscript::new(SIGMA_DOMAIN, protocol)?;
    context.absorb(&mut t);
    Ok(t)
}

/// Runs the engine for a prover.
fn finish_proof<'a>(
    rng: &mut dyn SecureRandom,
    mut t: ZkTranscript,
    formula: &Formula,
    secrets: impl IntoIterator<Item = &'a Scalar>,
) -> Result<SigmaProof> {
    let mut prng = ProverRng::new(rng, &t, secrets)?;
    Ok(SigmaProof {
        body: engine::prove(formula, &mut t, &mut prng)?,
    })
}

/// Proves knowledge of the opening of `commitment`.
///
/// Transcript: protocol `opening`; public input `commitment`.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when `opening` does not open
/// `commitment`; [`CryptoError::RandomnessUnavailable`] when `rng` fails.
pub fn prove_opening(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    commitment: &Commitment,
    opening: &Opening,
) -> Result<SigmaProof> {
    check_opening(commitment, opening)?;
    let mut t = transcript("opening", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    let formula = Formula::leaf(
        relations::opening(commitment.element())?,
        Some(vec![opening.value_scalar, opening.blinding]),
    );
    finish_proof(rng, t, &formula, [&opening.value_scalar, &opening.blinding])
}

/// Verifies a proof made by [`prove_opening`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify for
/// this commitment and context.
pub fn verify_opening(
    context: &ProofContext,
    commitment: &Commitment,
    proof: &SigmaProof,
) -> Result<()> {
    let mut t = transcript("opening", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    let formula = Formula::statement(relations::opening(commitment.element())?);
    engine::verify(&formula, &mut t, &proof.body)
}

/// The transcript and relation of "`commitment` opens to `value`".
fn value_statement(
    context: &ProofContext,
    commitment: &Commitment,
    value: &AttributeValue,
) -> Result<(ZkTranscript, engine::Relation)> {
    let mut t = transcript("value", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    t.append_bytes("value", &value.to_canonical_bytes()?);
    let target = commitment.element().point - relations::g()?.point * value.to_scalar()?;
    Ok((t, relations::blinding_only(target)?))
}

/// Proves that `commitment` opens to the public `value`.
///
/// Transcript: protocol `value`; public inputs `commitment`, `value` (the
/// typed canonical encoding: unsigned 5 and signed 5 are different claims).
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the opening does not open the
/// commitment, the committed value is not `value`, or the opening is of
/// another kind than `value` (an opening of `Unsigned(5)` is not proved to
/// be `Signed(5)`).
pub fn prove_value(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    commitment: &Commitment,
    opening: &Opening,
    value: &AttributeValue,
) -> Result<SigmaProof> {
    check_opening(commitment, opening)?;
    check_kind(opening, value.kind())?;
    let (t, relation) = value_statement(context, commitment, value)?;
    if !bool::from(opening.value_scalar.ct_eq(&value.to_scalar()?)) {
        return Err(CryptoError::not_satisfied(
            "the committed value is not the claimed value",
        ));
    }
    let formula = Formula::leaf(relation, Some(vec![opening.blinding]));
    finish_proof(rng, t, &formula, [&opening.value_scalar, &opening.blinding])
}

/// Verifies a proof made by [`prove_value`].
///
/// A bare commitment binds a scalar, not a kind: the proof shows that the
/// commitment opens to the scalar encoding of `value` (unsigned 5, signed 5
/// and the date 5 share one). The kind is bound only when the commitment
/// comes from [`crate::zk::CommittedAttributes`] (for example a signed
/// credential) through the statement layer ([`crate::zk::verify`]).
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify.
pub fn verify_value(
    context: &ProofContext,
    commitment: &Commitment,
    value: &AttributeValue,
    proof: &SigmaProof,
) -> Result<()> {
    let (mut t, relation) = value_statement(context, commitment, value)?;
    engine::verify(&Formula::statement(relation), &mut t, &proof.body)
}

/// The transcript and relation of "`first` and `second` hide one value".
fn same_value_statement(
    context: &ProofContext,
    first: &Commitment,
    second: &Commitment,
) -> Result<(ZkTranscript, engine::Relation)> {
    let mut t = transcript("same-value", context)?;
    t.append_point("first", &first.element().bytes);
    t.append_point("second", &second.element().bytes);
    let target = first.element().point - second.element().point;
    Ok((t, relations::blinding_only(target)?))
}

/// Proves that `first` and `second` commit to the same value, for example
/// that a re-randomised commitment ([`Opening::rerandomize_with`]) hides
/// the value of the original.
///
/// Transcript: protocol `same-value`; public inputs `first`, `second` (in
/// this order: the proof does not verify with the two swapped).
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when an opening does not open its
/// commitment or the two values differ.
pub fn prove_same_value(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    first: &Commitment,
    first_opening: &Opening,
    second: &Commitment,
    second_opening: &Opening,
) -> Result<SigmaProof> {
    check_opening(first, first_opening)?;
    check_opening(second, second_opening)?;
    let (t, relation) = same_value_statement(context, first, second)?;
    if !bool::from(
        first_opening
            .value_scalar
            .ct_eq(&second_opening.value_scalar),
    ) {
        return Err(CryptoError::not_satisfied(
            "the two commitments hide different values",
        ));
    }
    let formula = Formula::leaf(
        relation,
        Some(vec![first_opening.blinding - second_opening.blinding]),
    );
    finish_proof(
        rng,
        t,
        &formula,
        [
            &first_opening.value_scalar,
            &first_opening.blinding,
            &second_opening.blinding,
        ],
    )
}

/// Verifies a proof made by [`prove_same_value`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify.
pub fn verify_same_value(
    context: &ProofContext,
    first: &Commitment,
    second: &Commitment,
    proof: &SigmaProof,
) -> Result<()> {
    let (mut t, relation) = same_value_statement(context, first, second)?;
    engine::verify(&Formula::statement(relation), &mut t, &proof.body)
}

/// The transcript and relation of "`commitment` does not open to `value`".
fn different_value_statement(
    context: &ProofContext,
    commitment: &Commitment,
    value: &AttributeValue,
) -> Result<(ZkTranscript, engine::Relation)> {
    let mut t = transcript("different-value", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    t.append_bytes("value", &value.to_canonical_bytes()?);
    let difference = commitment.element().point - relations::g()?.point * value.to_scalar()?;
    Ok((t, relations::nonzero(difference)?))
}

/// Proves that the committed value is **not** the public `value`.
///
/// Transcript: protocol `different-value`; public inputs `commitment`,
/// `value`.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the opening does not open the
/// commitment, the committed value is `value`, or the opening is of another
/// kind than `value`.
pub fn prove_different_value(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    commitment: &Commitment,
    opening: &Opening,
    value: &AttributeValue,
) -> Result<SigmaProof> {
    check_opening(commitment, opening)?;
    check_kind(opening, value.kind())?;
    let (t, relation) = different_value_statement(context, commitment, value)?;
    let gap = opening.value_scalar - value.to_scalar()?;
    let witness = relations::nonzero_witness(&gap, &opening.blinding).ok_or_else(|| {
        CryptoError::not_satisfied("the committed value is the value it should differ from")
    })?;
    let formula = Formula::leaf(relation, Some(witness));
    finish_proof(rng, t, &formula, [&opening.value_scalar, &opening.blinding])
}

/// Verifies a proof made by [`prove_different_value`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify.
pub fn verify_different_value(
    context: &ProofContext,
    commitment: &Commitment,
    value: &AttributeValue,
    proof: &SigmaProof,
) -> Result<()> {
    let (mut t, relation) = different_value_statement(context, commitment, value)?;
    engine::verify(&Formula::statement(relation), &mut t, &proof.body)
}

/// The formula "`commitment` opens to one of `scalars`" for a prover whose
/// value is `known` (with blinding `blinding`), or for the verifier.
fn one_of_formula(
    commitment: &Commitment,
    scalars: &[Scalar],
    prover: Option<(&Scalar, &Scalar)>,
) -> Result<Formula> {
    let g = relations::g()?.point;
    let mut branches = Vec::with_capacity(scalars.len());
    for scalar in scalars {
        let relation = relations::blinding_only(commitment.element().point - g * scalar)?;
        let witness = prover
            .filter(|(value, _)| bool::from(value.ct_eq(scalar)))
            .map(|(_, blinding)| vec![*blinding]);
        branches.push(Formula::leaf(relation, witness));
    }
    Ok(Formula::Or(branches))
}

/// Proves that the committed value is 0 or 1, without showing which.
///
/// Transcript: protocol `bit`; public input `commitment`. The statement is
/// the OR of "`commitment` opens to 0" and "`commitment` opens to 1".
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the opening does not open the
/// commitment or the committed value is neither 0 nor 1.
pub fn prove_bit(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    commitment: &Commitment,
    opening: &Opening,
) -> Result<SigmaProof> {
    check_opening(commitment, opening)?;
    let mut t = transcript("bit", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    let formula = one_of_formula(
        commitment,
        &[Scalar::ZERO, Scalar::ONE],
        Some((&opening.value_scalar, &opening.blinding)),
    )?;
    if !formula.is_satisfied() {
        return Err(CryptoError::not_satisfied(
            "the committed value is not a bit",
        ));
    }
    finish_proof(rng, t, &formula, [&opening.value_scalar, &opening.blinding])
}

/// Verifies a proof made by [`prove_bit`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify.
pub fn verify_bit(
    context: &ProofContext,
    commitment: &Commitment,
    proof: &SigmaProof,
) -> Result<()> {
    let mut t = transcript("bit", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    let formula = one_of_formula(commitment, &[Scalar::ZERO, Scalar::ONE], None)?;
    engine::verify(&formula, &mut t, &proof.body)
}

/// The transcript and the scalars of the canonical form of `set`.
fn membership_statement(
    context: &ProofContext,
    commitment: &Commitment,
    set: &[AttributeValue],
) -> Result<(ZkTranscript, Vec<Scalar>)> {
    let set = canonical_set(set)?;
    let mut t = transcript("membership", context)?;
    t.append_point("commitment", &commitment.element().bytes);
    t.append_u64("set-size", set.len() as u64);
    let mut scalars = Vec::with_capacity(set.len());
    for value in &set {
        t.append_bytes("set-value", &value.to_canonical_bytes()?);
        scalars.push(value.to_scalar()?);
    }
    Ok((t, scalars))
}

/// Proves that the committed value is one of the public `set`, without
/// showing which one.
///
/// The set is treated as a set: its values must be of one kind, duplicates
/// and order are ignored (it is sorted before use), and it holds 1 to
/// [`crate::zk::MAX_SET_SIZE`] values. The proof is one OR branch per
/// value, so its size grows linearly with the set.
///
/// Transcript: protocol `membership`; public inputs `commitment`,
/// `set-size`, then one `set-value` per value in canonical order.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the opening does not open the
/// commitment, the committed value is not in the set, or the set is of
/// another kind than the opening;
/// [`CryptoError::Malformed`] / [`CryptoError::LimitExceeded`] for an
/// empty, mixed-kind or oversized set.
pub fn prove_membership(
    rng: &mut dyn SecureRandom,
    context: &ProofContext,
    commitment: &Commitment,
    opening: &Opening,
    set: &[AttributeValue],
) -> Result<SigmaProof> {
    check_opening(commitment, opening)?;
    let (t, scalars) = membership_statement(context, commitment, set)?;
    // The set is non-empty and of one kind (checked by the statement).
    if let Some(first) = set.first() {
        check_kind(opening, first.kind())?;
    }
    let formula = one_of_formula(
        commitment,
        &scalars,
        Some((&opening.value_scalar, &opening.blinding)),
    )?;
    if !formula.is_satisfied() {
        return Err(CryptoError::not_satisfied(
            "the committed value is not in the set",
        ));
    }
    finish_proof(rng, t, &formula, [&opening.value_scalar, &opening.blinding])
}

/// Verifies a proof made by [`prove_membership`].
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify;
/// [`CryptoError::Malformed`] / [`CryptoError::LimitExceeded`] for an
/// invalid set.
pub fn verify_membership(
    context: &ProofContext,
    commitment: &Commitment,
    set: &[AttributeValue],
    proof: &SigmaProof,
) -> Result<()> {
    let (mut t, scalars) = membership_statement(context, commitment, set)?;
    let formula = one_of_formula(commitment, &scalars, None)?;
    engine::verify(&formula, &mut t, &proof.body)
}

#[cfg(test)]
mod tests;
