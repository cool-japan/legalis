//! The sigma-protocol engine: linear relations, AND / OR composition and
//! the Fiat-Shamir transformation.
//!
//! # Relations
//!
//! Every atomic statement in [`crate::zk`] is a *linear relation*: the
//! prover knows scalars `w_1..w_k` such that, for each equation `e`,
//! `sum_j w_j * B_{e,j} = P_e` for public group elements `B` (bases) and
//! `P` (targets). The classic three-move protocol for it:
//!
//! 1. commitment `A_e = sum_j k_j * B_{e,j}` for random nonces `k_j`;
//! 2. challenge `c`;
//! 3. responses `z_j = k_j + c * w_j`; the verifier checks
//!    `sum_j z_j * B_{e,j} = A_e + c * P_e`.
//!
//! It can be simulated without a witness for a challenge fixed in advance:
//! choose the `z_j` at random and set `A_e = sum_j z_j * B_{e,j} - c * P_e`.
//!
//! # Composition (Cramer, Damgard, Schoenmakers 1994)
//!
//! * **AND**: every child answers the same challenge.
//! * **OR** of `n` children: the children answer challenges `c_1..c_n` with
//!   `c_1 + .. + c_n = c`. The prover simulates the children it has no
//!   witness for under challenges of its choice and answers the remaining
//!   one honestly under whatever challenge makes the sum come out. The
//!   verifier sees `n` uniformly random challenges that sum to `c` and
//!   cannot tell which child was real.
//!
//! # Non-interactive form
//!
//! The caller's transcript already holds the protocol name, the context and
//! the public inputs. The engine then absorbs the complete formula - its
//! shape and every base and target - then every commitment `A_e`, and draws
//! `c`. A proof is `(c, the first n-1 challenges of every OR node, all
//! responses)`; the verifier recomputes every `A_e` from them, replays the
//! transcript and compares the challenge.
//!
//! # Side channels
//!
//! A real leaf and a simulated leaf run the same group operations (one
//! constant-time multi-scalar multiplication of the same shape per
//! equation) and draw the same number of random scalars. The bookkeeping
//! that selects the real child of an OR node is ordinary Rust and is not
//! hardened against an attacker who can observe the prover's memory access
//! pattern.

use curve25519_dalek::ristretto::RistrettoPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::{MultiscalarMul, VartimeMultiscalarMul};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::zk::group::{ELEMENT_LEN, Element, scalar_from_bytes};
use crate::zk::transcript::{ProverRng, ZkTranscript};

/// Largest number of OR-node challenges in one proof.
pub(crate) const MAX_OR_CHALLENGES: usize = 4096;
/// Largest number of responses in one proof.
pub(crate) const MAX_RESPONSES: usize = 8192;

/// What a verifier is told when a sigma proof does not verify.
const FAILED: &str = "zero-knowledge proof";

/// One equation `sum_j w[index_j] * base_j = target`.
#[derive(Clone, Debug)]
pub(crate) struct Equation {
    /// The right-hand side `P`.
    pub(crate) target: Element,
    /// The terms `(index of the witness scalar, base)`.
    pub(crate) terms: Vec<(usize, Element)>,
}

/// A linear relation over `witnesses` secret scalars.
#[derive(Clone, Debug)]
pub(crate) struct Relation {
    /// Number of witness scalars.
    pub(crate) witnesses: usize,
    /// The equations they satisfy.
    pub(crate) equations: Vec<Equation>,
}

/// A monotone formula over linear relations.
pub(crate) enum Formula {
    /// A relation, with its witness when the prover knows one.
    Leaf {
        /// The relation.
        relation: Relation,
        /// The witness scalars (`None` for the verifier, and for a prover
        /// who cannot satisfy this leaf).
        witness: Option<Zeroizing<Vec<Scalar>>>,
    },
    /// All children hold.
    And(Vec<Formula>),
    /// At least one child holds.
    Or(Vec<Formula>),
}

impl Formula {
    /// A leaf without a witness (the verifier's view).
    pub(crate) fn statement(relation: Relation) -> Self {
        Self::Leaf {
            relation,
            witness: None,
        }
    }

    /// A leaf with the prover's witness, if it has one.
    pub(crate) fn leaf(relation: Relation, witness: Option<Vec<Scalar>>) -> Self {
        Self::Leaf {
            relation,
            witness: witness.map(Zeroizing::new),
        }
    }

    /// `true` when the witnesses present are enough to prove the formula.
    pub(crate) fn is_satisfied(&self) -> bool {
        match self {
            Self::Leaf { witness, .. } => witness.is_some(),
            Self::And(children) => children.iter().all(Self::is_satisfied),
            Self::Or(children) => children.iter().any(Self::is_satisfied),
        }
    }

    /// Checks the shape: no empty node, witness indices in range, witness
    /// vectors of the right length.
    fn validate(&self) -> Result<()> {
        let malformed = || CryptoError::Internal {
            context: "sigma formula shape",
        };
        match self {
            Self::Leaf { relation, witness } => {
                if relation.equations.is_empty() || relation.witnesses == 0 {
                    return Err(malformed());
                }
                for equation in &relation.equations {
                    if equation.terms.is_empty()
                        || equation
                            .terms
                            .iter()
                            .any(|(index, _)| *index >= relation.witnesses)
                    {
                        return Err(malformed());
                    }
                }
                if witness
                    .as_ref()
                    .is_some_and(|w| w.len() != relation.witnesses)
                {
                    return Err(malformed());
                }
                Ok(())
            }
            Self::And(children) | Self::Or(children) => {
                if children.is_empty() {
                    return Err(malformed());
                }
                children.iter().try_for_each(Self::validate)
            }
        }
    }

    /// Absorbs the shape of the formula and every base and target.
    fn absorb(&self, transcript: &mut ZkTranscript) {
        match self {
            Self::Leaf { relation, .. } => {
                transcript.append_u64("sigma-leaf", relation.witnesses as u64);
                transcript.append_u64("sigma-equations", relation.equations.len() as u64);
                for equation in &relation.equations {
                    transcript.append_point("sigma-target", &equation.target.bytes);
                    transcript.append_u64("sigma-terms", equation.terms.len() as u64);
                    for (index, base) in &equation.terms {
                        transcript.append_u64("sigma-witness", *index as u64);
                        transcript.append_point("sigma-base", &base.bytes);
                    }
                }
            }
            Self::And(children) => {
                transcript.append_u64("sigma-and", children.len() as u64);
                children.iter().for_each(|c| c.absorb(transcript));
            }
            Self::Or(children) => {
                transcript.append_u64("sigma-or", children.len() as u64);
                children.iter().for_each(|c| c.absorb(transcript));
            }
        }
    }

    /// `(number of OR challenges, number of responses)` of a proof.
    pub(crate) fn proof_shape(&self) -> (usize, usize) {
        match self {
            Self::Leaf { relation, .. } => (0, relation.witnesses),
            Self::And(children) => children.iter().fold((0, 0), |acc, child| {
                let (c, r) = child.proof_shape();
                (acc.0 + c, acc.1 + r)
            }),
            Self::Or(children) => {
                children
                    .iter()
                    .fold((children.len().saturating_sub(1), 0), |acc, child| {
                        let (c, r) = child.proof_shape();
                        (acc.0 + c, acc.1 + r)
                    })
            }
        }
    }
}

/// The non-interactive proof of a formula.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProofBody {
    /// The Fiat-Shamir challenge of the root.
    pub(crate) challenge: Scalar,
    /// The first `n - 1` child challenges of every OR node, in depth-first
    /// order.
    pub(crate) or_challenges: Vec<Scalar>,
    /// The responses of every leaf, in depth-first order.
    pub(crate) responses: Vec<Scalar>,
}

impl ProofBody {
    /// Appends the encoding: challenge, `u16` count + OR challenges, `u16`
    /// count + responses; every scalar 32 bytes little-endian.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = |n: usize| {
            u16::try_from(n).map_err(|_| CryptoError::limit("sigma proof with too many scalars"))
        };
        out.extend_from_slice(self.challenge.as_bytes());
        out.extend_from_slice(&count(self.or_challenges.len())?.to_be_bytes());
        for c in &self.or_challenges {
            out.extend_from_slice(c.as_bytes());
        }
        out.extend_from_slice(&count(self.responses.len())?.to_be_bytes());
        for z in &self.responses {
            out.extend_from_slice(z.as_bytes());
        }
        Ok(())
    }

    /// Reads the encoding. Counts are bounded before anything is
    /// allocated, and every scalar must be canonical.
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        const WHAT: &str = "zk sigma proof";
        let challenge = scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?;
        let mut scalars = |max: usize| -> Result<Vec<Scalar>> {
            let n = usize::from(r.u16()?);
            if n > max {
                return Err(CryptoError::malformed(WHAT, "too many scalars"));
            }
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push(scalar_from_bytes(WHAT, r.take(ELEMENT_LEN)?)?);
            }
            Ok(out)
        };
        let or_challenges = scalars(MAX_OR_CHALLENGES)?;
        let responses = scalars(MAX_RESPONSES)?;
        Ok(Self {
            challenge,
            or_challenges,
            responses,
        })
    }
}

/// The prover's state between its two moves.
enum State {
    Leaf {
        /// The nonces of a real leaf, or the responses of a simulated one.
        nonces: Zeroizing<Vec<Scalar>>,
        commitments: Vec<RistrettoPoint>,
        simulated: bool,
    },
    And(Vec<State>),
    Or {
        children: Vec<State>,
        /// One challenge per child; the real child's entry is filled in
        /// once the root challenge is known.
        challenges: Vec<Scalar>,
        real: Option<usize>,
    },
}

/// First move. `preset` is the challenge a simulated subtree must answer;
/// `None` means the subtree is proven for real.
fn commit(formula: &Formula, preset: Option<Scalar>, prng: &mut ProverRng) -> Result<State> {
    match formula {
        Formula::Leaf { relation, witness } => {
            if preset.is_none() && witness.is_none() {
                return Err(CryptoError::Internal {
                    context: "sigma prover reached a leaf without a witness",
                });
            }
            let nonces = prng.scalars(relation.witnesses)?;
            // The same computation in both modes: with `preset` zero this
            // is the honest commitment, otherwise the simulated one.
            let minus_preset = -preset.unwrap_or(Scalar::ZERO);
            let mut commitments = Vec::with_capacity(relation.equations.len());
            for equation in &relation.equations {
                let scalars = equation
                    .terms
                    .iter()
                    .map(|(index, _)| &nonces[*index])
                    .chain(std::iter::once(&minus_preset));
                let points = equation
                    .terms
                    .iter()
                    .map(|(_, base)| &base.point)
                    .chain(std::iter::once(&equation.target.point));
                commitments.push(RistrettoPoint::multiscalar_mul(scalars, points));
            }
            Ok(State::Leaf {
                nonces,
                commitments,
                simulated: preset.is_some(),
            })
        }
        Formula::And(children) => Ok(State::And(
            children
                .iter()
                .map(|child| commit(child, preset, prng))
                .collect::<Result<_>>()?,
        )),
        Formula::Or(children) => {
            let n = children.len();
            let mut challenges = vec![Scalar::ZERO; n];
            let real = match preset {
                // Simulated: n - 1 random challenges, the last makes the sum.
                Some(total) => {
                    let mut sum = Scalar::ZERO;
                    for slot in challenges.iter_mut().take(n - 1) {
                        *slot = prng.scalar()?;
                        sum += *slot;
                    }
                    challenges[n - 1] = total - sum;
                    None
                }
                // Real: every child but one gets a random challenge.
                None => {
                    let real = children.iter().position(Formula::is_satisfied).ok_or(
                        CryptoError::Internal {
                            context: "sigma prover reached an unsatisfied OR",
                        },
                    )?;
                    for (i, slot) in challenges.iter_mut().enumerate() {
                        if i != real {
                            *slot = prng.scalar()?;
                        }
                    }
                    Some(real)
                }
            };
            let mut states = Vec::with_capacity(n);
            for (i, child) in children.iter().enumerate() {
                let child_preset = if real == Some(i) {
                    None
                } else {
                    Some(challenges[i])
                };
                states.push(commit(child, child_preset, prng)?);
            }
            Ok(State::Or {
                children: states,
                challenges,
                real,
            })
        }
    }
}

/// Collects the commitments in depth-first order.
fn collect_commitments(state: &State, out: &mut Vec<RistrettoPoint>) {
    match state {
        State::Leaf { commitments, .. } => out.extend_from_slice(commitments),
        State::And(children) | State::Or { children, .. } => {
            children.iter().for_each(|c| collect_commitments(c, out));
        }
    }
}

/// Second move: the responses under `challenge`.
fn respond(
    formula: &Formula,
    state: &State,
    challenge: Scalar,
    or_challenges: &mut Vec<Scalar>,
    responses: &mut Vec<Scalar>,
) -> Result<()> {
    let mismatch = || CryptoError::Internal {
        context: "sigma prover state does not match the formula",
    };
    match (formula, state) {
        (
            Formula::Leaf { relation, witness },
            State::Leaf {
                nonces, simulated, ..
            },
        ) => {
            // A simulated leaf already holds its responses.
            let factor = if *simulated { Scalar::ZERO } else { challenge };
            let zeros = Zeroizing::new(vec![Scalar::ZERO; relation.witnesses]);
            let witness = witness.as_ref().unwrap_or(&zeros);
            for (nonce, w) in nonces.iter().zip(witness.iter()) {
                responses.push(nonce + factor * w);
            }
            Ok(())
        }
        (Formula::And(children), State::And(states)) => {
            if children.len() != states.len() {
                return Err(mismatch());
            }
            for (child, state) in children.iter().zip(states) {
                respond(child, state, challenge, or_challenges, responses)?;
            }
            Ok(())
        }
        (
            Formula::Or(children),
            State::Or {
                children: states,
                challenges,
                real,
            },
        ) => {
            if children.len() != states.len() || children.len() != challenges.len() {
                return Err(mismatch());
            }
            let mut challenges = challenges.clone();
            if let Some(real) = *real {
                let others: Scalar = challenges
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != real)
                    .map(|(_, c)| c)
                    .sum();
                challenges[real] = challenge - others;
            }
            or_challenges.extend_from_slice(&challenges[..challenges.len() - 1]);
            for ((child, state), c) in children.iter().zip(states).zip(&challenges) {
                respond(child, state, *c, or_challenges, responses)?;
            }
            Ok(())
        }
        _ => Err(mismatch()),
    }
}

/// The verifier's side of a conversation: the commitments that the
/// challenge and responses imply.
fn recompute(
    formula: &Formula,
    challenge: Scalar,
    or_challenges: &mut std::slice::Iter<'_, Scalar>,
    responses: &mut std::slice::Iter<'_, Scalar>,
    out: &mut Vec<RistrettoPoint>,
) -> Result<()> {
    match formula {
        Formula::Leaf { relation, .. } => {
            let mut z = Vec::with_capacity(relation.witnesses);
            for _ in 0..relation.witnesses {
                z.push(
                    *responses
                        .next()
                        .ok_or_else(|| CryptoError::verification(FAILED))?,
                );
            }
            let minus_challenge = -challenge;
            for equation in &relation.equations {
                let scalars = equation
                    .terms
                    .iter()
                    .map(|(index, _)| &z[*index])
                    .chain(std::iter::once(&minus_challenge));
                let points = equation
                    .terms
                    .iter()
                    .map(|(_, base)| &base.point)
                    .chain(std::iter::once(&equation.target.point));
                out.push(RistrettoPoint::vartime_multiscalar_mul(scalars, points));
            }
            Ok(())
        }
        Formula::And(children) => {
            for child in children {
                recompute(child, challenge, or_challenges, responses, out)?;
            }
            Ok(())
        }
        Formula::Or(children) => {
            let n = children.len();
            let mut challenges = Vec::with_capacity(n);
            let mut sum = Scalar::ZERO;
            for _ in 0..n - 1 {
                let c = *or_challenges
                    .next()
                    .ok_or_else(|| CryptoError::verification(FAILED))?;
                sum += c;
                challenges.push(c);
            }
            challenges.push(challenge - sum);
            for (child, c) in children.iter().zip(challenges) {
                recompute(child, c, or_challenges, responses, out)?;
            }
            Ok(())
        }
    }
}

/// Absorbs the commitments and draws the root challenge.
fn fiat_shamir(transcript: &mut ZkTranscript, commitments: &[RistrettoPoint]) -> Result<Scalar> {
    transcript.append_u64("sigma-commitments", commitments.len() as u64);
    for commitment in commitments {
        transcript.append_point("sigma-commitment", &commitment.compress());
    }
    transcript.challenge_scalar("sigma")
}

/// Proves `formula`. The transcript must already hold the protocol name,
/// the context and every public input; it is left holding the whole proof.
///
/// # Errors
///
/// [`CryptoError::NotSatisfied`] when the witnesses present do not satisfy
/// the formula.
pub(crate) fn prove(
    formula: &Formula,
    transcript: &mut ZkTranscript,
    prng: &mut ProverRng,
) -> Result<ProofBody> {
    formula.validate()?;
    if !formula.is_satisfied() {
        return Err(CryptoError::not_satisfied(
            "the witness does not satisfy the statement",
        ));
    }
    let (or_count, response_count) = formula.proof_shape();
    if or_count > MAX_OR_CHALLENGES || response_count > MAX_RESPONSES {
        return Err(CryptoError::limit(
            "the statement needs more proof scalars than one proof may hold",
        ));
    }
    formula.absorb(transcript);
    let state = commit(formula, None, prng)?;
    let mut commitments = Vec::new();
    collect_commitments(&state, &mut commitments);
    let challenge = fiat_shamir(transcript, &commitments)?;
    let mut or_challenges = Vec::with_capacity(or_count);
    let mut responses = Vec::with_capacity(response_count);
    respond(
        formula,
        &state,
        challenge,
        &mut or_challenges,
        &mut responses,
    )?;
    let body = ProofBody {
        challenge,
        or_challenges,
        responses,
    };
    absorb_responses(transcript, &body);
    Ok(body)
}

/// Absorbs the responses, so that whatever follows in the same transcript
/// is bound to the complete proof.
fn absorb_responses(transcript: &mut ZkTranscript, body: &ProofBody) {
    for c in &body.or_challenges {
        transcript.append_scalar("sigma-or-challenge", c);
    }
    for z in &body.responses {
        transcript.append_scalar("sigma-response", z);
    }
}

/// Verifies a proof of `formula` (witnesses in the formula are ignored).
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`], whatever the reason.
pub(crate) fn verify(
    formula: &Formula,
    transcript: &mut ZkTranscript,
    proof: &ProofBody,
) -> Result<()> {
    formula.validate()?;
    let (or_count, response_count) = formula.proof_shape();
    if proof.or_challenges.len() != or_count || proof.responses.len() != response_count {
        return Err(CryptoError::verification(FAILED));
    }
    formula.absorb(transcript);
    let mut commitments = Vec::new();
    let mut or_iter = proof.or_challenges.iter();
    let mut response_iter = proof.responses.iter();
    recompute(
        formula,
        proof.challenge,
        &mut or_iter,
        &mut response_iter,
        &mut commitments,
    )?;
    if or_iter.next().is_some() || response_iter.next().is_some() {
        return Err(CryptoError::verification(FAILED));
    }
    let challenge = fiat_shamir(transcript, &commitments)?;
    absorb_responses(transcript, proof);
    if bool::from(challenge.ct_eq(&proof.challenge)) {
        Ok(())
    } else {
        Err(CryptoError::verification(FAILED))
    }
}

/// One accepting conversation of the interactive protocol: commitments,
/// challenge, responses. Used by the tests to exhibit the simulator.
#[cfg(test)]
pub(crate) struct Conversation {
    pub(crate) commitments: Vec<RistrettoPoint>,
    pub(crate) body: ProofBody,
}

/// The honest-verifier zero-knowledge simulator: an accepting conversation
/// for a challenge fixed in advance, made without any witness.
#[cfg(test)]
pub(crate) fn simulate(
    formula: &Formula,
    challenge: Scalar,
    prng: &mut ProverRng,
) -> Result<Conversation> {
    formula.validate()?;
    let state = commit(formula, Some(challenge), prng)?;
    let mut commitments = Vec::new();
    collect_commitments(&state, &mut commitments);
    let mut or_challenges = Vec::new();
    let mut responses = Vec::new();
    respond(
        formula,
        &state,
        challenge,
        &mut or_challenges,
        &mut responses,
    )?;
    Ok(Conversation {
        commitments,
        body: ProofBody {
            challenge,
            or_challenges,
            responses,
        },
    })
}

/// The honest prover's conversation for a challenge supplied by an
/// interactive verifier.
#[cfg(test)]
pub(crate) fn converse(
    formula: &Formula,
    challenge: Scalar,
    prng: &mut ProverRng,
) -> Result<Conversation> {
    formula.validate()?;
    let state = commit(formula, None, prng)?;
    let mut commitments = Vec::new();
    collect_commitments(&state, &mut commitments);
    let mut or_challenges = Vec::new();
    let mut responses = Vec::new();
    respond(
        formula,
        &state,
        challenge,
        &mut or_challenges,
        &mut responses,
    )?;
    Ok(Conversation {
        commitments,
        body: ProofBody {
            challenge,
            or_challenges,
            responses,
        },
    })
}

/// The interactive verifier's acceptance test.
#[cfg(test)]
pub(crate) fn accepts(formula: &Formula, conversation: &Conversation) -> bool {
    let mut recomputed = Vec::new();
    let mut or_iter = conversation.body.or_challenges.iter();
    let mut response_iter = conversation.body.responses.iter();
    recompute(
        formula,
        conversation.body.challenge,
        &mut or_iter,
        &mut response_iter,
        &mut recomputed,
    )
    .is_ok()
        && or_iter.next().is_none()
        && response_iter.next().is_none()
        && recomputed == conversation.commitments
}
