//! Proofs of statements: `prove`, `verify` and the proof encoding.

use std::fmt;

use zeroize::Zeroizing;

use super::attributes::{CommittedAttributes, Witness};
use super::commitment::{Opening, ZK_FORMAT_VERSION};
use super::group::{ELEMENT_LEN, Element};
use super::plan::{self, MAX_STATEMENT_RANGE_VALUES, Node, Plan};
use super::range::bulletproof::{self, RangeProofBody};
use super::sigma::engine::{self, Formula, ProofBody};
use super::statement::Statement;
use super::transcript::{ProverRng, ZkTranscript};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};

/// Magic bytes of an encoded [`Proof`]: `"LGZP"`.
pub const PROOF_MAGIC: [u8; 4] = *b"LGZP";

/// Transcript family of statement proofs.
const STATEMENT_DOMAIN: &str = "legalis-crypto/zk/statement/v1";

/// Width of every range value in a statement proof.
const RANGE_BITS: usize = 64;

const WHAT: &str = "zk proof";

/// How the prover behaves. Everything but `Honest` exists for the tests,
/// which need provers that try to prove false statements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProverMode {
    /// Refuses statements the witness does not satisfy.
    Honest,
    /// Answers the sigma leaf of a false condition with whatever numbers
    /// it has (and keeps the auxiliary values in range).
    #[cfg(test)]
    CheatLink,
    /// Commits the true, out-of-range difference in the auxiliary
    /// commitment (so that the sigma leaf is true) and runs the range
    /// proof on its low 64 bits.
    #[cfg(test)]
    CheatRange,
}

impl ProverMode {
    /// `true` for the prover that answers false sigma leaves.
    pub(crate) fn forges_links(self) -> bool {
        #[cfg(test)]
        {
            self == Self::CheatLink
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// `true` for the prover that feeds out-of-range values to the range
    /// proof.
    pub(crate) fn forges_ranges(self) -> bool {
        #[cfg(test)]
        {
            self == Self::CheatRange
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

/// A zero-knowledge proof that committed attributes satisfy a
/// [`Statement`].
///
/// Made by [`prove`] (or by a credential's
/// [`present`](super::Credential::present)), checked by [`verify`]. It
/// contains no attribute value and no blinding factor; what it reveals is
/// its own shape, which depends only on the statement.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZP"` |
/// | version | 1 | `0x01` |
/// | count | 2 | number of auxiliary commitments, big-endian, at most 64 |
/// | auxiliary commitments | 32 each | group elements (one per comparison with a bound, two per ordered comparison of two attributes) |
/// | range marker | 1 | `1` when a range proof follows, else `0` |
/// | range proof | `289 + 64 * k` | `A`, `S`, `T1`, `T2`, `t_x`, `tau_x`, `mu`, the number of rounds `k` (1 byte), `k` pairs `L`, `R`, then `a`, `b` |
/// | challenge | 32 | the Fiat-Shamir challenge of the sigma part |
/// | count | 2 | number of branch challenges |
/// | branch challenges | 32 each | for every OR with `n` branches, the first `n - 1` |
/// | count | 2 | number of responses |
/// | responses | 32 each | one per secret scalar |
///
/// Group elements are canonical ristretto255 encodings, scalars canonical
/// little-endian integers below the group order; anything else is refused
/// when parsing, as are trailing bytes. Text form (`Display`, `FromStr`,
/// serde): unpadded base64url.
///
/// Sizes: a statement with one comparison against a bound (`age >= 18`) is
/// 845 bytes; every doubling of the number of comparisons adds 64 bytes to
/// the range proof, and each comparison 64 bytes (one auxiliary commitment,
/// one response). An equality costs 32 bytes, a membership in a set of `n`
/// values `64 * n - 32` bytes.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{self, Predicate, Proof, ProofContext, Statement, Witness};
///
/// let mut witness = Witness::new();
/// witness.commit("age", 34u64)?;
/// let statement = Statement::new(
///     Predicate::at_least("age", 18u64),
///     ProofContext::new("legalis/example/v1", "JP-STATUTE-1")?,
/// )?;
/// let proof = zk::prove(&statement, &witness)?;
/// assert_eq!(proof.to_bytes().len(), 845);
/// let received: Proof = proof.to_string().parse()?;
/// zk::verify(&statement, &witness.commitments(), &received)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Proof {
    aux: Vec<Element>,
    range: Option<RangeProofBody>,
    sigma: ProofBody,
}

impl Proof {
    /// Appends the proof without its header.
    pub(crate) fn encode_body(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u16::try_from(self.aux.len())
            .map_err(|_| CryptoError::limit("a proof with too many auxiliary commitments"))?;
        out.extend_from_slice(&count.to_be_bytes());
        for commitment in &self.aux {
            out.extend_from_slice(commitment.as_bytes());
        }
        match &self.range {
            None => out.push(0),
            Some(range) => {
                out.push(1);
                range.encode(out);
            }
        }
        self.sigma.encode(out)
    }

    /// Reads what [`Proof::encode_body`] wrote.
    pub(crate) fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let count = usize::from(r.u16()?);
        if count > MAX_STATEMENT_RANGE_VALUES {
            return Err(CryptoError::malformed(
                WHAT,
                format!("{count} auxiliary commitments, at most {MAX_STATEMENT_RANGE_VALUES}"),
            ));
        }
        let mut aux = Vec::with_capacity(count);
        for _ in 0..count {
            aux.push(Element::from_bytes(WHAT, r.take(ELEMENT_LEN)?)?);
        }
        let range = match r.u8()? {
            0 => None,
            1 => Some(RangeProofBody::decode(r)?),
            other => {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("the range marker is 0 or 1, found {other}"),
                ));
            }
        };
        let sigma = ProofBody::decode(r)?;
        Ok(Self { aux, range, sigma })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, truncation, trailing
    /// bytes, a count over its limit, a byte string that is not a group
    /// element or a non-canonical scalar;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&PROOF_MAGIC, ZK_FORMAT_VERSION)?;
        let proof = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(proof)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1024);
        out.extend_from_slice(&PROOF_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        // Proofs come from the prover or the parser, both of which bound
        // every count.
        if self.encode_body(&mut out).is_err() {
            out.truncate(5);
        }
        out
    }
}

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Proof({} auxiliary commitments, ", self.aux.len())?;
        match &self.range {
            Some(range) => write!(f, "range proof of {} rounds, ", range.rounds())?,
            None => f.write_str("no range proof, ")?,
        }
        write!(
            f,
            "{} branch challenges, {} responses)",
            self.sigma.or_challenges.len(),
            self.sigma.responses.len()
        )
    }
}

base64url_text_impls!(Proof, "a base64url-encoded zero-knowledge proof");

/// Starts the transcript of a statement proof: the context, the binding
/// (a credential digest in a presentation), the predicate and the
/// attributes it refers to.
fn start_transcript(
    statement: &Statement,
    plan: &Plan,
    binding: Option<&[u8]>,
) -> Result<ZkTranscript> {
    let mut transcript = ZkTranscript::new(STATEMENT_DOMAIN, "statement")?;
    statement.context().absorb(&mut transcript);
    transcript.append_u64("binding-present", u64::from(binding.is_some()));
    transcript.append_bytes("binding", binding.unwrap_or_default());
    transcript.append_bytes("predicate", statement.predicate_bytes());
    plan.absorb_attributes(&mut transcript);
    Ok(transcript)
}

/// Absorbs the auxiliary commitments.
fn absorb_aux(transcript: &mut ZkTranscript, aux: &[Element]) {
    transcript.append_u64("aux-commitments", aux.len() as u64);
    for commitment in aux {
        transcript.append_point("aux-commitment", &commitment.bytes);
    }
}

/// What the prover accumulates while walking the plan.
struct ProverState {
    aux: Vec<Element>,
    range_commitments: Vec<Element>,
    range_values: Zeroizing<Vec<u64>>,
    range_blindings: Zeroizing<Vec<curve25519_dalek::scalar::Scalar>>,
}

fn build_prover(
    node: &Node,
    plan: &Plan,
    openings: &[&Opening],
    prng: &mut ProverRng,
    mode: ProverMode,
    state: &mut ProverState,
) -> Result<Formula> {
    match node {
        Node::Atom(atom) => {
            let witness = atom.witness(openings, prng, mode)?;
            let aux = witness
                .aux
                .iter()
                .map(plan::commit_aux)
                .collect::<Result<Vec<_>>>()?;
            let statement = atom.statement(&plan.attributes, &aux)?;
            state.aux.extend_from_slice(&aux);
            state.range_commitments.extend_from_slice(&statement.range);
            for (value, blinding) in &witness.range {
                state.range_values.push(*value);
                state.range_blindings.push(*blinding);
            }
            Ok(Formula::leaf(statement.relation, witness.witness))
        }
        Node::And(children) | Node::Or(children) => {
            let formulas = children
                .iter()
                .map(|child| build_prover(child, plan, openings, prng, mode, state))
                .collect::<Result<Vec<_>>>()?;
            Ok(if matches!(node, Node::And(_)) {
                Formula::And(formulas)
            } else {
                Formula::Or(formulas)
            })
        }
    }
}

fn build_verifier(
    node: &Node,
    plan: &Plan,
    aux: &mut std::slice::Iter<'_, Element>,
    range_commitments: &mut Vec<Element>,
) -> Result<Formula> {
    match node {
        Node::Atom(atom) => {
            let mut own = Vec::with_capacity(atom.aux_count());
            for _ in 0..atom.aux_count() {
                own.push(
                    *aux.next()
                        .ok_or_else(|| CryptoError::verification("zero-knowledge proof"))?,
                );
            }
            let statement = atom.statement(&plan.attributes, &own)?;
            range_commitments.extend_from_slice(&statement.range);
            Ok(Formula::statement(statement.relation))
        }
        Node::And(children) | Node::Or(children) => {
            let formulas = children
                .iter()
                .map(|child| build_verifier(child, plan, aux, range_commitments))
                .collect::<Result<Vec<_>>>()?;
            Ok(if matches!(node, Node::And(_)) {
                Formula::And(formulas)
            } else {
                Formula::Or(formulas)
            })
        }
    }
}

/// The prover behind [`prove_with`] and the presentations.
pub(crate) fn prove_internal(
    rng: &mut dyn SecureRandom,
    statement: &Statement,
    witness: &Witness,
    binding: Option<&[u8]>,
    mode: ProverMode,
) -> Result<Proof> {
    let plan = plan::compile(statement.predicate(), &|name| {
        witness
            .entry(name)
            .map(|(commitment, opening)| (opening.kind(), *commitment.element()))
    })?;
    let mut openings = Vec::with_capacity(plan.attributes.len());
    for attribute in &plan.attributes {
        let (_, opening) = witness
            .entry(&attribute.name)
            .ok_or(CryptoError::Internal {
                context: "compiled attribute missing from the witness",
            })?;
        openings.push(opening);
    }
    let mut transcript = start_transcript(statement, &plan, binding)?;
    let secrets = openings
        .iter()
        .flat_map(|opening| [&opening.value_scalar, &opening.blinding]);
    let mut prng = ProverRng::new(rng, &transcript, secrets)?;

    let mut state = ProverState {
        aux: Vec::with_capacity(plan.aux_count),
        range_commitments: Vec::with_capacity(plan.range_count),
        range_values: Zeroizing::new(Vec::with_capacity(plan.range_count)),
        range_blindings: Zeroizing::new(Vec::with_capacity(plan.range_count)),
    };
    let formula = build_prover(&plan.root, &plan, &openings, &mut prng, mode, &mut state)?;
    if !formula.is_satisfied() {
        return Err(CryptoError::not_satisfied(
            "the attributes do not satisfy the statement",
        ));
    }
    absorb_aux(&mut transcript, &state.aux);
    let range = if state.range_commitments.is_empty() {
        None
    } else {
        Some(bulletproof::prove(
            &mut transcript,
            &mut prng,
            RANGE_BITS,
            &state.range_commitments,
            &state.range_values,
            &state.range_blindings,
        )?)
    };
    let sigma = engine::prove(&formula, &mut transcript, &mut prng)?;
    Ok(Proof {
        aux: state.aux,
        range,
        sigma,
    })
}

/// The verifier behind [`verify`] and the presentations.
pub(crate) fn verify_internal(
    statement: &Statement,
    attributes: &CommittedAttributes,
    proof: &Proof,
    binding: Option<&[u8]>,
) -> Result<()> {
    let failed = || CryptoError::verification("zero-knowledge proof");
    let plan = plan::compile(statement.predicate(), &|name| {
        attributes
            .get(name)
            .map(|(kind, commitment)| (kind, *commitment.element()))
    })?;
    if proof.aux.len() != plan.aux_count || proof.range.is_some() != (plan.range_count > 0) {
        return Err(failed());
    }
    let mut transcript = start_transcript(statement, &plan, binding)?;
    absorb_aux(&mut transcript, &proof.aux);
    let mut aux = proof.aux.iter();
    let mut range_commitments = Vec::with_capacity(plan.range_count);
    let formula = build_verifier(&plan.root, &plan, &mut aux, &mut range_commitments)?;
    if aux.next().is_some() || range_commitments.len() != plan.range_count {
        return Err(failed());
    }
    if let Some(range) = &proof.range {
        bulletproof::verify(&mut transcript, RANGE_BITS, &range_commitments, range)?;
    }
    engine::verify(&formula, &mut transcript, &proof.sigma)
}

/// Proves that the attributes of `witness` satisfy `statement`, with
/// randomness from the operating system.
///
/// The proof is about the commitments [`Witness::commitments`] of the
/// attributes the statement names; other attributes of the witness play no
/// part.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the attributes do not satisfy the
/// statement: no proof of a false statement is ever produced.
/// [`CryptoError::Malformed`] when the statement names an attribute the
/// witness does not have, or compares an attribute with a value of another
/// kind; [`CryptoError::Unsupported`] for an order on a kind that has
/// none or between amounts of different scales;
/// [`CryptoError::LimitExceeded`] when the statement holds more
/// comparisons than one proof carries;
/// [`CryptoError::RandomnessUnavailable`] when the random source fails.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{self, Predicate, ProofContext, Statement, Witness};
///
/// let mut witness = Witness::new();
/// witness.commit("age", 17u64)?;
/// let statement = Statement::new(
///     Predicate::at_least("age", 18u64),
///     ProofContext::new("legalis/example/v1", "JP-STATUTE-1")?,
/// )?;
/// assert!(zk::prove(&statement, &witness).unwrap_err().is_not_satisfied());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn prove(statement: &Statement, witness: &Witness) -> Result<Proof> {
    prove_with(&mut SystemRandom, statement, witness)
}

/// As [`prove`], with the caller's random number generator.
///
/// # Errors
///
/// As [`prove`].
pub fn prove_with(
    rng: &mut dyn SecureRandom,
    statement: &Statement,
    witness: &Witness,
) -> Result<Proof> {
    prove_internal(rng, statement, witness, None, ProverMode::Honest)
}

/// Verifies that `proof` shows `statement` for the committed `attributes`.
///
/// `Ok(())` means: whoever made the proof knew openings of the named
/// commitments whose values satisfy the predicate, and made the proof for
/// this context (and after the nonce was chosen, if the context has one).
/// It does not mean that the commitments belong to anyone in particular;
/// that is what the issuer's signature in a
/// [`Presentation`](super::Presentation) establishes.
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] when the proof does not verify; the
/// error is the same whatever the reason.
/// [`CryptoError::Malformed`] / [`CryptoError::Unsupported`] /
/// [`CryptoError::LimitExceeded`] when the statement does not fit the
/// attributes at all (a missing attribute, another kind), as for
/// [`prove`]; these depend only on public inputs, not on the proof.
pub fn verify(
    statement: &Statement,
    attributes: &CommittedAttributes,
    proof: &Proof,
) -> Result<()> {
    verify_internal(statement, attributes, proof, None)
}
