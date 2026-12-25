//! Secure multi-party evaluation of a statute: several parties, each holding
//! some of the subject's facts privately, learn whether the statute applies
//! and nothing else about each other's facts.
//!
//! # Protocol
//!
//! The statute's applicability is compiled once into a Boolean program over
//! comparisons of the subject's age and income with the statute's constants
//! (the translation shared with [`crate::homomorphic`]; other condition
//! kinds are refused with [`VerifierError::Unsupported`]). Each fact is
//! secret-shared by the one party that supplies it (additive sharing over
//! the prime field of [`legalis_crypto::sharing`]). The comparisons run on
//! shares with [`MpcSession::less_than`] (Catrina–de Hoogh bit
//! decomposition: `x < k` directly, `x ≥ k` as `1 − [x < k]`, `x = k` as
//! `[x ≥ k]·[k ≥ x]`), `And` is a Beaver multiplication, `Or` is
//! `a + b − a·b` and `Not` is `1 − a`. Only the final bit is opened.
//!
//! Before the computation every party commits to its facts with a salted
//! hash commitment ([`legalis_crypto::commit`], context
//! [`MULTIPARTY_INPUT_COMMITMENT_CONTEXT`]); the commitments, the program
//! and the opened verdict form the public transcript, whose digest
//! ([`MULTIPARTY_TRANSCRIPT_DOMAIN`]) a coordinator can sign under
//! [`contexts::MULTIPARTY_RESULT`]. A party can later show an auditor which
//! facts it contributed by revealing its [`Opening`].
//!
//! # Security model (read before relying on it)
//!
//! * **Semi-honest parties and a trusted dealer** (the model of
//!   [`MpcSession`]): parties follow the protocol; any coalition of up to
//!   `n − 1` parties learns nothing beyond the verdict and the openings the
//!   protocol makes by design (Beaver-masked differences, statistically
//!   masked comparison operands with leakage below 2⁻¹²⁷). The dealer that
//!   makes the Beaver triples must not collude with any party. Malicious
//!   parties are not detected (no MACs on shares).
//! * **In-process simulation.** All parties run in this process; messages
//!   are function calls. A deployment over a network needs authenticated
//!   channels between separately run parties, which this module does not
//!   provide.
//! * **No proof of correct computation.** The transcript digest and its
//!   signature say what the coordinator reports, not that the computation
//!   was carried out correctly; the input commitments bind what each party
//!   claims to have contributed, they do not prove it was used.
//! * What is public: the statute (its constants are not secret), the party
//!   names, which party supplied which fact, the number of comparisons
//!   (fixed by the statute), the number of Beaver multiplications (fixed by
//!   the statute and by the bits of the masked comparison operands that the
//!   protocol opens anyway, which are statistically independent of the
//!   facts) and the verdict.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use legalis_core::{ComparisonOp, Statute};
use legalis_crypto::Digest;
use legalis_crypto::commit::{Commitment, Opening, commit_with};
use legalis_crypto::rand::SecureRandom;
use legalis_crypto::sharing::{FieldElement, MAX_PARTIES, MpcSession, SharedValue, TrustedDealer};
use legalis_crypto::sign::{PublicKey, Signature, Signer};

use crate::error::VerifierError;
use crate::evidence::contexts;
use crate::private_eval::{self, Attribute, Program, Step};

/// The commitment context of a party's facts.
pub const MULTIPARTY_INPUT_COMMITMENT_CONTEXT: &str = "legalis/verifier/multiparty-input/v1";

/// The domain of [`MultiPartyEvaluation::transcript_digest`].
pub const MULTIPARTY_TRANSCRIPT_DOMAIN: &str = "legalis/verifier/multiparty-transcript/v1";

/// The version of the transcript model (its `format` member).
pub const MULTIPARTY_TRANSCRIPT_FORMAT_VERSION: u32 = 1;

/// One party and the facts it supplies (kept private by the protocol).
#[derive(Clone, PartialEq, Eq)]
pub struct PartyInput {
    name: String,
    age: Option<u32>,
    income: Option<u64>,
}

impl std::fmt::Debug for PartyInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PartyInput")
            .field("name", &self.name)
            .field("age", &self.age.map(|_| "<private>"))
            .field("income", &self.income.map(|_| "<private>"))
            .finish()
    }
}

impl PartyInput {
    /// A party that supplies no fact yet.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            age: None,
            income: None,
        }
    }

    /// The party supplies the subject's age.
    #[must_use]
    pub fn with_age(mut self, age: u32) -> Self {
        self.age = Some(age);
        self
    }

    /// The party supplies the subject's income.
    #[must_use]
    pub fn with_income(mut self, income: u64) -> Self {
        self.income = Some(income);
        self
    }

    /// The party's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn fact(&self, attribute: Attribute) -> Option<u64> {
        match attribute {
            Attribute::Age => self.age.map(u64::from),
            Attribute::Income => self.income,
        }
    }

    fn committed_value(&self, statute_digest: &str) -> Result<Vec<u8>, VerifierError> {
        let value = serde_json::json!({
            "format": MULTIPARTY_TRANSCRIPT_FORMAT_VERSION,
            "statute_digest": statute_digest,
            "party": self.name,
            "age": self.age,
            // A string: canonical JSON writes numbers as doubles, exact
            // only up to 2^53.
            "income": self.income.map(|i| i.to_string()),
        });
        Ok(legalis_crypto::canonical::to_canonical_bytes(&value)?)
    }
}

/// A party's public commitment to its facts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartyCommitment {
    /// The party.
    pub party: String,
    /// The commitment in its text form.
    pub commitment: String,
}

/// The secret that opens a party's commitment (give it only to that party).
#[non_exhaustive]
pub struct InputOpening {
    /// The party.
    pub party: String,
    /// The opening.
    pub opening: Opening,
}

impl std::fmt::Debug for InputOpening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputOpening")
            .field("party", &self.party)
            .field("opening", &"<secret>")
            .finish()
    }
}

/// The public result of a multi-party evaluation (see the
/// [module documentation](self) for what it does and does not show).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MultiPartyEvaluation {
    /// The statute evaluated.
    pub statute_id: String,
    /// Its canonical content digest (hex).
    pub statute_digest: String,
    /// The evaluation date, when the statute has a period of validity.
    pub as_of: Option<NaiveDate>,
    /// The parties, in input order.
    pub parties: Vec<String>,
    /// Which party supplied each fact the statute reads.
    pub suppliers: BTreeMap<String, String>,
    /// Every party's commitment to its facts.
    pub input_commitments: Vec<PartyCommitment>,
    /// Whether the statute applies to the subject: the only value opened.
    pub applies: bool,
    /// Comparisons computed on shares.
    pub comparisons: usize,
    /// Beaver triples consumed (varies with the comparison masks, see the
    /// [module documentation](self)).
    pub multiplications: u64,
    /// The digest of the public transcript (domain
    /// [`MULTIPARTY_TRANSCRIPT_DOMAIN`]).
    pub transcript_digest: Digest<32>,
}

/// A multi-party evaluation and the openings of the input commitments.
#[derive(Debug)]
#[non_exhaustive]
pub struct MultiPartyOutcome {
    /// The public result.
    pub evaluation: MultiPartyEvaluation,
    /// One opening per party, in input order (secret: hand each to its
    /// party only).
    pub openings: Vec<InputOpening>,
}

/// Evaluates whether `statute` applies on facts held by several parties,
/// with a dealer and commitment salts on the system CSPRNG (see the
/// [module documentation](self)).
///
/// # Errors
///
/// As [`secure_multiparty_evaluation_with`].
pub fn secure_multiparty_evaluation(
    statute: &Statute,
    inputs: &[PartyInput],
    as_of: Option<NaiveDate>,
) -> Result<MultiPartyOutcome, VerifierError> {
    let parties = party_count(inputs)?;
    let dealer = TrustedDealer::new(parties)?;
    secure_multiparty_evaluation_with(
        statute,
        inputs,
        as_of,
        dealer,
        &mut legalis_crypto::rand::SystemRandom,
    )
}

fn party_count(inputs: &[PartyInput]) -> Result<u8, VerifierError> {
    u8::try_from(inputs.len())
        .ok()
        .filter(|n| (2..=MAX_PARTIES).contains(n))
        .ok_or_else(|| {
            VerifierError::invalid_input(format!(
                "a multi-party evaluation needs 2 to {MAX_PARTIES} parties, not {}",
                inputs.len()
            ))
        })
}

/// As [`secure_multiparty_evaluation`], with the given dealer (which fixes
/// the number of parties) and `rng` for the commitment salts.
///
/// # Errors
///
/// * [`VerifierError::InvalidInput`] for fewer than two or more than
///   `MAX_PARTIES` parties, a dealer for another number of parties,
///   duplicate party names, a fact the statute reads that no party or more
///   than one party supplies (the answer would be undetermined or
///   ambiguous), a statute with a period of validity and no `as_of`, or a
///   condition nested beyond the limit;
/// * [`VerifierError::Unsupported`] for a condition kind other than Age,
///   Income, And, Or and Not;
/// * [`VerifierError::Crypto`] when the computation fails (randomness).
pub fn secure_multiparty_evaluation_with(
    statute: &Statute,
    inputs: &[PartyInput],
    as_of: Option<NaiveDate>,
    dealer: TrustedDealer,
    rng: &mut dyn SecureRandom,
) -> Result<MultiPartyOutcome, VerifierError> {
    let parties = party_count(inputs)?;
    if dealer.parties() != parties {
        return Err(VerifierError::invalid_input(format!(
            "the dealer serves {} parties, the evaluation has {parties}",
            dealer.parties()
        )));
    }
    let mut names = std::collections::BTreeSet::new();
    for input in inputs {
        if !names.insert(input.name.as_str()) {
            return Err(VerifierError::invalid_input(format!(
                "party {:?} appears twice",
                input.name
            )));
        }
    }
    let program = private_eval::compile(statute, as_of)?;
    let statute_digest = legalis_core::digest::statute_digest(statute)?.to_hex();

    // Who supplies each fact the program reads.
    let mut supplier_of: BTreeMap<Attribute, usize> = BTreeMap::new();
    for comparison in &program.leaves {
        if supplier_of.contains_key(&comparison.attribute) {
            continue;
        }
        let owners: Vec<usize> = inputs
            .iter()
            .enumerate()
            .filter(|(_, p)| p.fact(comparison.attribute).is_some())
            .map(|(i, _)| i)
            .collect();
        match owners.as_slice() {
            [one] => {
                supplier_of.insert(comparison.attribute, *one);
            }
            [] => {
                return Err(VerifierError::invalid_input(format!(
                    "no party supplies the fact {:?}: whether statute {} applies is undetermined",
                    comparison.attribute.name(),
                    statute.id
                )));
            }
            _ => {
                return Err(VerifierError::invalid_input(format!(
                    "more than one party supplies the fact {:?}",
                    comparison.attribute.name()
                )));
            }
        }
    }

    // Commitments to every party's facts, made before the computation.
    let mut input_commitments = Vec::with_capacity(inputs.len());
    let mut openings = Vec::with_capacity(inputs.len());
    for input in inputs {
        let value = input.committed_value(&statute_digest)?;
        let (commitment, opening) = commit_with(rng, MULTIPARTY_INPUT_COMMITMENT_CONTEXT, &value)?;
        input_commitments.push(PartyCommitment {
            party: input.name.clone(),
            commitment: commitment.to_string(),
        });
        openings.push(InputOpening {
            party: input.name.clone(),
            opening,
        });
    }

    let (applies, comparisons, multiplications) = if program.leaves.is_empty() {
        // Nothing private is read: the verdict is a public constant.
        (program.evaluate(&[])?, 0, 0)
    } else {
        run_on_shares(&program, inputs, &supplier_of, dealer)?
    };

    let suppliers: BTreeMap<String, String> = supplier_of
        .iter()
        .filter_map(|(attribute, &i)| {
            inputs
                .get(i)
                .map(|p| (attribute.name().to_string(), p.name.clone()))
        })
        .collect();
    let mut evaluation = MultiPartyEvaluation {
        statute_id: statute.id.clone(),
        statute_digest,
        as_of,
        parties: inputs.iter().map(|p| p.name.clone()).collect(),
        suppliers,
        input_commitments,
        applies,
        comparisons,
        multiplications,
        transcript_digest: Digest::from_bytes([0u8; 32]),
    };
    evaluation.transcript_digest = evaluation.compute_transcript_digest(&program)?;
    Ok(MultiPartyOutcome {
        evaluation,
        openings,
    })
}

/// The comparison bit `[fact op k]` on shares.
fn comparison_bit(
    mpc: &mut MpcSession,
    fact: SharedValue,
    op: ComparisonOp,
    k: u64,
) -> Result<SharedValue, VerifierError> {
    let zero = mpc.sub(fact, fact)?;
    let constant = mpc.add_public(zero, FieldElement::from_u64(k))?;
    let not = |mpc: &mut MpcSession, v: SharedValue| -> Result<SharedValue, VerifierError> {
        let negated = mpc.mul_public(v, -FieldElement::one())?;
        Ok(mpc.add_public(negated, FieldElement::one())?)
    };
    Ok(match op {
        ComparisonOp::LessThan => mpc.less_than(fact, constant)?,
        ComparisonOp::GreaterThan => mpc.less_than(constant, fact)?,
        ComparisonOp::GreaterOrEqual => {
            let lt = mpc.less_than(fact, constant)?;
            not(mpc, lt)?
        }
        ComparisonOp::LessOrEqual => {
            let gt = mpc.less_than(constant, fact)?;
            not(mpc, gt)?
        }
        ComparisonOp::Equal | ComparisonOp::NotEqual => {
            let lt = mpc.less_than(fact, constant)?;
            let gt = mpc.less_than(constant, fact)?;
            let ge = not(mpc, lt)?;
            let le = not(mpc, gt)?;
            let eq = mpc.mul(ge, le)?;
            if op == ComparisonOp::Equal {
                eq
            } else {
                not(mpc, eq)?
            }
        }
    })
}

fn run_on_shares(
    program: &Program,
    inputs: &[PartyInput],
    supplier_of: &BTreeMap<Attribute, usize>,
    dealer: TrustedDealer,
) -> Result<(bool, usize, u64), VerifierError> {
    let mut mpc = MpcSession::with_dealer(dealer)?;
    let mut facts: BTreeMap<Attribute, SharedValue> = BTreeMap::new();
    for (&attribute, &owner) in supplier_of {
        let value = inputs
            .get(owner)
            .and_then(|p| p.fact(attribute))
            .ok_or_else(|| VerifierError::invalid_input("fact supplier vanished"))?;
        let owner = u8::try_from(owner)
            .map_err(|_| VerifierError::invalid_input("party index out of range"))?;
        facts.insert(attribute, mpc.input_u64(owner, value)?);
    }
    let any_fact = *facts
        .values()
        .next()
        .ok_or_else(|| VerifierError::invalid_input("no fact to compare"))?;
    let mut bits = Vec::with_capacity(program.leaves.len());
    for comparison in &program.leaves {
        let fact = *facts
            .get(&comparison.attribute)
            .ok_or_else(|| VerifierError::invalid_input("fact not shared"))?;
        bits.push(comparison_bit(
            &mut mpc,
            fact,
            comparison.op,
            comparison.value,
        )?);
    }
    let mpc = std::cell::RefCell::new(mpc);
    let verdict = program.fold(
        |i| {
            bits.get(i)
                .copied()
                .ok_or_else(|| VerifierError::invalid_input("missing comparison"))
        },
        |b| {
            let mut m = mpc.borrow_mut();
            let zero = m.sub(any_fact, any_fact)?;
            Ok(m.add_public(zero, FieldElement::from_u64(u64::from(b)))?)
        },
        |a, b| Ok(mpc.borrow_mut().mul(a, b)?),
        |a, b| {
            let mut m = mpc.borrow_mut();
            let sum = m.add(a, b)?;
            let product = m.mul(a, b)?;
            Ok(m.sub(sum, product)?)
        },
        |a| {
            let mut m = mpc.borrow_mut();
            let negated = m.mul_public(a, -FieldElement::one())?;
            Ok(m.add_public(negated, FieldElement::one())?)
        },
    )?;
    let mpc = mpc.into_inner();
    let opened = mpc.open(verdict)?.to_u128()?;
    let applies = match opened {
        0 => false,
        1 => true,
        other => {
            return Err(VerifierError::Crypto(format!(
                "the opened verdict is {other}, not a bit (a share was corrupted)"
            )));
        }
    };
    let comparisons = program
        .leaves
        .iter()
        .map(|c| match c.op {
            ComparisonOp::Equal | ComparisonOp::NotEqual => 2,
            _ => 1,
        })
        .sum();
    Ok((applies, comparisons, mpc.triples_used()))
}

impl MultiPartyEvaluation {
    fn compute_transcript_digest(&self, program: &Program) -> Result<Digest<32>, VerifierError> {
        let leaves: Vec<serde_json::Value> = program
            .leaves
            .iter()
            .map(|c| {
                serde_json::json!([
                    c.attribute.name(),
                    private_eval::op_code(c.op),
                    c.value.to_string()
                ])
            })
            .collect();
        let steps: Vec<serde_json::Value> = program
            .steps
            .iter()
            .map(|s| match s {
                Step::Leaf(i) => serde_json::json!(["leaf", i]),
                Step::Const(b) => serde_json::json!(["const", b]),
                Step::And => serde_json::json!(["and"]),
                Step::Or => serde_json::json!(["or"]),
                Step::Not => serde_json::json!(["not"]),
            })
            .collect();
        let commitments: Vec<serde_json::Value> = self
            .input_commitments
            .iter()
            .map(|c| serde_json::json!([c.party, c.commitment]))
            .collect();
        let model = serde_json::json!({
            "format": MULTIPARTY_TRANSCRIPT_FORMAT_VERSION,
            "statute_id": self.statute_id,
            "statute_digest": self.statute_digest,
            "as_of": self.as_of.map(|d| d.to_string()),
            "parties": self.parties,
            "suppliers": self.suppliers,
            "input_commitments": commitments,
            "program": {"leaves": leaves, "steps": steps},
            "applies": self.applies,
            "comparisons": self.comparisons,
            "multiplications": self.multiplications,
        });
        Ok(legalis_crypto::canonical::canonical_digest(
            MULTIPARTY_TRANSCRIPT_DOMAIN,
            &model,
        )?)
    }

    /// Recomputes the transcript digest for `statute` and checks that it is
    /// the recorded one.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when a field was changed after the
    /// evaluation or the statute is another one; as the evaluation's
    /// compilation errors.
    pub fn check_transcript(&self, statute: &Statute) -> Result<(), VerifierError> {
        let program = private_eval::compile(statute, self.as_of)?;
        let digest = legalis_core::digest::statute_digest(statute)?.to_hex();
        if digest != self.statute_digest || statute.id != self.statute_id {
            return Err(VerifierError::invalid_input(
                "the evaluation is about another statute",
            ));
        }
        if self.compute_transcript_digest(&program)? != self.transcript_digest {
            return Err(VerifierError::invalid_input(
                "the transcript does not match its digest",
            ));
        }
        Ok(())
    }

    /// Signs the transcript digest under [`contexts::MULTIPARTY_RESULT`]
    /// (a statement by the signer about what was computed, not a proof).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when signing fails.
    pub fn sign(&self, signer: &dyn Signer) -> Result<Signature, VerifierError> {
        Ok(signer.sign(contexts::MULTIPARTY_RESULT, self.transcript_digest.as_ref())?)
    }

    /// Checks the transcript against `statute` and `signature` against
    /// `key`.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyEvaluation::check_transcript`];
    /// [`VerifierError::Crypto`] when the signature does not verify.
    pub fn verify_signature(
        &self,
        statute: &Statute,
        key: &PublicKey,
        signature: &Signature,
    ) -> Result<(), VerifierError> {
        self.check_transcript(statute)?;
        key.verify(
            contexts::MULTIPARTY_RESULT,
            self.transcript_digest.as_ref(),
            signature,
        )?;
        Ok(())
    }

    /// Checks that `opening` opens `party`'s commitment and returns the
    /// facts it committed to (age, income).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for an unknown party or a malformed
    /// committed value; [`VerifierError::Crypto`] when the opening does not
    /// open the commitment.
    pub fn open_input(
        &self,
        party: &str,
        opening: &Opening,
    ) -> Result<(Option<u32>, Option<u64>), VerifierError> {
        let recorded = self
            .input_commitments
            .iter()
            .find(|c| c.party == party)
            .ok_or_else(|| VerifierError::invalid_input(format!("no party {party:?}")))?;
        let commitment: Commitment = recorded.commitment.parse()?;
        commitment.verify(MULTIPARTY_INPUT_COMMITMENT_CONTEXT, opening)?;
        let value: serde_json::Value = serde_json::from_slice(opening.value())
            .map_err(|e| VerifierError::invalid_input(format!("committed value: {e}")))?;
        if value.get("party").and_then(|v| v.as_str()) != Some(party)
            || value.get("statute_digest").and_then(|v| v.as_str())
                != Some(self.statute_digest.as_str())
        {
            return Err(VerifierError::invalid_input(
                "the opening belongs to another party or evaluation",
            ));
        }
        let age = match value.get("age") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => Some(
                v.as_u64()
                    .and_then(|a| u32::try_from(a).ok())
                    .ok_or_else(|| VerifierError::invalid_input("committed age"))?,
            ),
        };
        let income = match value.get("income") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .and_then(|t| t.parse::<u64>().ok())
                    .ok_or_else(|| VerifierError::invalid_input("committed income"))?,
            ),
        };
        Ok((age, income))
    }
}

#[cfg(test)]
mod tests;
