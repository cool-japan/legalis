//! Zero-knowledge proofs that a private value satisfies a condition.
//!
//! A [`ZkCircuit`] compiled from a [`Condition`] (`Age`, `Income`,
//! `ResidencyDuration`, combined with `And`, `Or` and `Not`) states a
//! predicate over private integers. [`ZkProver`] proves, without revealing
//! the values, that a [`PrivateWitness`] satisfies it; [`ZkVerifier`]
//! checks the proof against the verifier's own circuit.
//!
//! # Proof system
//!
//! The proofs are those of `legalis_crypto::zk`: Pedersen commitments in
//! ristretto255, sigma protocols composed with AND / OR (Cramer, Damgard,
//! Schoenmakers 1994) for equality and the connectives, and Bulletproofs
//! range proofs (Bunz et al., IEEE S&P 2018) for the comparisons, made
//! non-interactive with the Fiat-Shamir transformation. Only
//! [`ZkProofSystem::Bulletproof`] is implemented; SNARKs, STARKs, Groth16
//! and PLONK need a general-purpose circuit prover that this crate does not
//! have, and are refused with an unsupported error
//! ([`ZkError::is_unsupported`]).
//!
//! # What a verified proof means
//!
//! [`ZkVerifier::verify`] returning `Ok(true)` means: *whoever made the
//! proof knew values for the commitments carried in the proof that satisfy
//! the circuit, and made the proof for this circuit* (its condition, its
//! subject and, when set, the verifier's nonce). The commitments in a proof
//! come from the prover, who can commit to any number: on its own, a
//! verified proof says nothing about the prover's *real* age or income.
//! When that matters, an issuer the verifier trusts must commit to the
//! values: prove with [`ZkProver::prove_committed`] from the issuer's
//! openings and verify with [`ZkVerifier::verify_with_commitments`] against
//! the issuer's commitments (or use the credential flow of
//! `legalis_crypto::zk`, which also checks the issuer's signature).
//!
//! Without a nonce ([`ZkCircuit::with_nonce`]) a proof can be shown again
//! by anyone who has seen it. The soundness of the proofs rests on the
//! discrete-logarithm problem and is not post-quantum; the hiding of the
//! values is unconditional (see the security model of `legalis_crypto::zk`).
//!
//! # Encodings
//!
//! `ZkProof::public_inputs` is the encoded statement (`legalis_crypto::zk`
//! magic `LGZS`). `ZkProof::proof_data` is, in format version 1:
//! `"LGCZ" || 0x01 || u32 BE length || committed attributes (LGZA) || u32 BE
//! length || proof (LGZP)`, parsed strictly. `ZkProof::commitment` is the
//! hex SHA-256 of both, length-framed under the domain
//! `legalis/core/zkp/proof-digest/v1`.

use crate::clock::{Clock, SystemClock};
use crate::{ComparisonOp, Condition};
use legalis_crypto::CryptoError;
use legalis_crypto::rand::{SecureRandom, SystemRandom};
use legalis_crypto::zk::{self, AttributeValue, CommittedAttributes, Predicate, Statement};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// The proof-context domain of the proofs of this module (one purpose,
/// never reused elsewhere).
pub const ZKP_CONTEXT_DOMAIN: &str = "legalis/core/zkp/condition/v1";

/// Domain of [`ZkProof::commitment`].
const PROOF_DIGEST_DOMAIN: &[u8] = b"legalis/core/zkp/proof-digest/v1";

/// Magic of `ZkProof::proof_data`.
const PROOF_DATA_MAGIC: &[u8; 4] = b"LGCZ";

/// Format version of `ZkProof::proof_data`.
pub const ZKP_PROOF_FORMAT_VERSION: u8 = 1;

/// The largest encoded part (attributes or proof) accepted in
/// `ZkProof::proof_data`; a statement of this module is far smaller.
const MAX_PART_LEN: usize = 1 << 20;

/// Zero-knowledge proof system type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ZkProofSystem {
    /// zk-SNARKs (not implemented: [`ZkError::is_unsupported`])
    Snark,
    /// zk-STARKs (not implemented: [`ZkError::is_unsupported`])
    Stark,
    /// Bulletproofs range proofs with sigma protocols (implemented)
    Bulletproof,
    /// Groth16 (not implemented: [`ZkError::is_unsupported`])
    Groth16,
    /// PLONK (not implemented: [`ZkError::is_unsupported`])
    Plonk,
}

impl ZkProofSystem {
    /// Whether this build can prove and verify with the system.
    pub fn is_supported(self) -> bool {
        matches!(self, ZkProofSystem::Bulletproof)
    }

    fn require_supported(self) -> Result<(), ZkError> {
        if self.is_supported() {
            Ok(())
        } else {
            Err(ZkError::unsupported(format!(
                "{self}: no general-purpose circuit prover in this build; use ZkProofSystem::Bulletproof"
            )))
        }
    }
}

impl fmt::Display for ZkProofSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZkProofSystem::Snark => write!(f, "zk-SNARK"),
            ZkProofSystem::Stark => write!(f, "zk-STARK"),
            ZkProofSystem::Bulletproof => write!(f, "Bulletproof"),
            ZkProofSystem::Groth16 => write!(f, "Groth16"),
            ZkProofSystem::Plonk => write!(f, "PLONK"),
        }
    }
}

/// A zero-knowledge proof
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ZkProof {
    /// Proof system used
    pub system: ZkProofSystem,
    /// Proof data: committed attributes and the proof (see the module
    /// documentation for the encoding)
    pub proof_data: Vec<u8>,
    /// Public inputs: the encoded statement
    pub public_inputs: Vec<u8>,
    /// Integrity digest of `proof_data` and `public_inputs` (hex)
    pub commitment: String,
    /// Proof generation timestamp (seconds since the Unix epoch)
    pub timestamp: u64,
}

impl ZkProof {
    /// Wrap proof bytes, timestamped with the system clock.
    pub fn new(system: ZkProofSystem, proof_data: Vec<u8>, public_inputs: Vec<u8>) -> Self {
        Self::new_at(
            system,
            proof_data,
            public_inputs,
            unix_seconds(&SystemClock),
        )
    }

    /// Wrap proof bytes with the given timestamp.
    pub fn new_at(
        system: ZkProofSystem,
        proof_data: Vec<u8>,
        public_inputs: Vec<u8>,
        timestamp: u64,
    ) -> Self {
        let commitment = Self::compute_commitment(&proof_data, &public_inputs);
        Self {
            system,
            proof_data,
            public_inputs,
            commitment,
            timestamp,
        }
    }

    /// SHA-256 over the domain and both byte strings, each preceded by its
    /// length (u64 big-endian), as hex.
    fn compute_commitment(proof_data: &[u8], public_inputs: &[u8]) -> String {
        let mut buf = Vec::with_capacity(
            PROOF_DIGEST_DOMAIN.len() + proof_data.len() + public_inputs.len() + 24,
        );
        for part in [PROOF_DIGEST_DOMAIN, proof_data, public_inputs] {
            buf.extend_from_slice(&(part.len() as u64).to_be_bytes());
            buf.extend_from_slice(part);
        }
        legalis_crypto::hash::sha256(&buf).to_hex()
    }

    /// Get proof size in bytes
    pub fn size(&self) -> usize {
        self.proof_data.len() + self.public_inputs.len()
    }

    /// Check if proof is compact (< 1KB)
    pub fn is_compact(&self) -> bool {
        self.size() < 1024
    }
}

/// Zero-knowledge circuit for condition evaluation
///
/// The constraints are a postfix program: a comparison pushes one
/// predicate, `And` / `Or` with `operands: n` combine the last `n`, `Not`
/// negates the last one, and the predicates left at the end must all hold.
/// The right side of a comparison is a public input registered with a
/// value ([`ZkCircuit::add_public_input_value`]) or a decimal literal.
///
/// # Example
///
/// ```
/// use legalis_core::{Condition, ComparisonOp};
/// use legalis_core::zkp::{ZkCircuit, ZkProofSystem};
///
/// let condition = Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 };
/// let circuit = ZkCircuit::try_from_condition(&condition).unwrap();
///
/// assert_eq!(circuit.num_constraints(), 1);
/// assert_eq!(circuit.public_input_value("threshold_18"), Some(18));
///
/// // Conditions on dates, text or formulas are not compiled.
/// let dates = Condition::DateRange { start: None, end: None };
/// assert!(ZkCircuit::try_from_condition(&dates).is_err());
/// ```
#[derive(Debug, Clone)]
pub struct ZkCircuit {
    /// Circuit constraints
    constraints: Vec<Constraint>,
    /// Public inputs
    public_inputs: Vec<String>,
    /// Private inputs (witness)
    private_inputs: Vec<String>,
    /// Values of the named public inputs.
    public_values: BTreeMap<String, u64>,
    /// Why compiling the condition failed (from [`ZkCircuit::from_condition`]).
    compile_error: Option<String>,
    /// Subject of the proof context.
    subject: Vec<u8>,
    /// Verifier nonce of the proof context.
    nonce: Option<Vec<u8>>,
}

impl ZkCircuit {
    /// Create a new empty circuit
    pub fn new() -> Self {
        Self {
            constraints: Vec::new(),
            public_inputs: Vec::new(),
            private_inputs: Vec::new(),
            public_values: BTreeMap::new(),
            compile_error: None,
            subject: Vec::new(),
            nonce: None,
        }
    }

    /// Compile a condition into a circuit.
    ///
    /// Supported: `Age`, `Income` and `ResidencyDuration` (private inputs
    /// `age`, `income`, `residency_months`; thresholds as numeric public
    /// inputs), `And`, `Or`, `Not`. The proof-context subject is the hex
    /// canonical digest of the condition ([`crate::digest::condition_digest`]).
    ///
    /// # Errors
    ///
    /// [`ZkError::InvalidCircuit`] for any other condition kind, nesting
    /// deeper than `legalis_crypto::zk::MAX_PREDICATE_DEPTH`, or a digest
    /// that cannot be computed.
    pub fn try_from_condition(condition: &Condition) -> Result<Self, ZkError> {
        let mut circuit = Self::new();
        circuit.compile_condition(condition, 0)?;
        let digest = crate::digest::condition_digest(condition)
            .map_err(|e| ZkError::InvalidCircuit(format!("condition digest: {e}")))?;
        circuit.subject = digest.to_hex().into_bytes();
        Ok(circuit)
    }

    /// Create a circuit from a condition.
    ///
    /// The signature cannot report an error: a condition that
    /// [`ZkCircuit::try_from_condition`] refuses gives a circuit holding one
    /// `Custom` constraint with the reason, which [`ZkProver::prove`] and
    /// [`ZkVerifier::verify`] refuse with [`ZkError::InvalidCircuit`].
    pub fn from_condition(condition: &Condition) -> Self {
        Self::try_from_condition(condition).unwrap_or_else(|e| {
            let mut circuit = Self::new();
            let reason = e.to_string();
            circuit.add_constraint(Constraint::Custom {
                description: reason.clone(),
            });
            circuit.compile_error = Some(reason);
            circuit
        })
    }

    /// Bind proofs to `subject` (for example a statute id) instead of the
    /// default (the condition digest, or nothing for a hand-built circuit).
    #[must_use]
    pub fn with_subject(mut self, subject: impl AsRef<[u8]>) -> Self {
        self.subject = subject.as_ref().to_vec();
        self
    }

    /// Bind proofs to the verifier's fresh `nonce` (16 to 64 bytes), so that
    /// a proof cannot be replayed to another verifier or later.
    #[must_use]
    pub fn with_nonce(mut self, nonce: impl AsRef<[u8]>) -> Self {
        self.nonce = Some(nonce.as_ref().to_vec());
        self
    }

    /// Add a constraint to the circuit
    pub fn add_constraint(&mut self, constraint: Constraint) {
        self.constraints.push(constraint);
    }

    /// Add a public input (its value is set with
    /// [`ZkCircuit::add_public_input_value`]).
    pub fn add_public_input(&mut self, name: String) {
        if !self.public_inputs.contains(&name) {
            self.public_inputs.push(name);
        }
    }

    /// Add a public input with its value.
    pub fn add_public_input_value(&mut self, name: impl Into<String>, value: u64) {
        let name = name.into();
        self.add_public_input(name.clone());
        self.public_values.insert(name, value);
    }

    /// Add a private input
    pub fn add_private_input(&mut self, name: String) {
        if !self.private_inputs.contains(&name) {
            self.private_inputs.push(name);
        }
    }

    /// The value of a public input, if it has one.
    pub fn public_input_value(&self, name: &str) -> Option<u64> {
        self.public_values.get(name).copied()
    }

    /// The constraints, in program order.
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// Compile a condition into circuit constraints
    fn compile_condition(&mut self, condition: &Condition, depth: usize) -> Result<(), ZkError> {
        if depth >= zk::MAX_PREDICATE_DEPTH {
            return Err(ZkError::InvalidCircuit(format!(
                "conditions nested deeper than {}",
                zk::MAX_PREDICATE_DEPTH
            )));
        }
        match condition {
            Condition::Age { operator, value } => {
                self.compile_comparison("age", *operator, u64::from(*value));
            }
            Condition::Income { operator, value } => {
                self.compile_comparison("income", *operator, *value);
            }
            Condition::ResidencyDuration { operator, months } => {
                self.compile_comparison("residency_months", *operator, u64::from(*months));
            }
            Condition::And(left, right) => {
                self.compile_condition(left, depth + 1)?;
                self.compile_condition(right, depth + 1)?;
                self.add_constraint(Constraint::And { operands: 2 });
            }
            Condition::Or(left, right) => {
                self.compile_condition(left, depth + 1)?;
                self.compile_condition(right, depth + 1)?;
                self.add_constraint(Constraint::Or { operands: 2 });
            }
            Condition::Not(cond) => {
                self.compile_condition(cond, depth + 1)?;
                self.add_constraint(Constraint::Not);
            }
            other => {
                return Err(ZkError::InvalidCircuit(format!(
                    "{} conditions cannot be compiled into a circuit (supported: Age, Income, ResidencyDuration, And, Or, Not)",
                    condition_kind(other)
                )));
            }
        }
        Ok(())
    }

    fn compile_comparison(&mut self, variable: &str, op: ComparisonOp, value: u64) {
        let name = format!("threshold_{value}");
        self.add_private_input(variable.to_string());
        self.add_public_input_value(name.clone(), value);
        self.add_constraint(Constraint::Comparison {
            left: variable.to_string(),
            right: name,
            op,
        });
    }

    /// The predicate the constraints state.
    fn predicate(&self) -> Result<Predicate, ZkError> {
        if let Some(reason) = &self.compile_error {
            return Err(ZkError::InvalidCircuit(reason.clone()));
        }
        let mut stack: Vec<Predicate> = Vec::new();
        let pop_n = |stack: &mut Vec<Predicate>, n: usize, what: &str| {
            if n < 2 || stack.len() < n {
                return Err(ZkError::InvalidCircuit(format!(
                    "{what} needs {n} >= 2 operands, {} available",
                    stack.len()
                )));
            }
            Ok(stack.split_off(stack.len() - n))
        };
        for constraint in &self.constraints {
            match constraint {
                Constraint::Comparison { left, right, op } => {
                    let value = self.resolve(right)?;
                    stack.push(comparison(left, *op, value));
                }
                Constraint::Range { variable, min, max } => {
                    if min > max || *max < 0 {
                        return Err(ZkError::InvalidCircuit(format!(
                            "range {min}..={max} of {variable} holds for no unsigned value"
                        )));
                    }
                    let low = u64::try_from(*min).unwrap_or(0);
                    let high = u64::try_from(*max).unwrap_or(0);
                    stack.push(Predicate::between(variable.clone(), low, high));
                }
                Constraint::And { operands } => {
                    let parts = pop_n(&mut stack, *operands, "And")?;
                    stack.push(Predicate::all(parts));
                }
                Constraint::Or { operands } => {
                    let parts = pop_n(&mut stack, *operands, "Or")?;
                    stack.push(Predicate::any(parts));
                }
                Constraint::Not => {
                    let inner = stack
                        .pop()
                        .ok_or_else(|| ZkError::InvalidCircuit("Not without an operand".into()))?;
                    stack.push(inner.negate());
                }
                Constraint::Custom { description } => {
                    return Err(ZkError::unsupported(format!(
                        "custom constraint {description:?}"
                    )));
                }
            }
        }
        match stack.len() {
            0 => Err(ZkError::InvalidCircuit(
                "the circuit has no constraints".into(),
            )),
            1 => stack
                .pop()
                .ok_or_else(|| ZkError::InvalidCircuit("empty".into())),
            _ => Ok(Predicate::all(stack)),
        }
    }

    fn resolve(&self, right: &str) -> Result<u64, ZkError> {
        if let Some(v) = self.public_values.get(right) {
            return Ok(*v);
        }
        right.parse::<u64>().map_err(|_| {
            ZkError::InvalidCircuit(format!(
                "public input {right:?} has no value (add it with add_public_input_value)"
            ))
        })
    }

    /// The statement a proof for this circuit shows.
    ///
    /// # Errors
    ///
    /// [`ZkError::InvalidCircuit`] (also for what is unsupported) when the
    /// constraints do not form a provable predicate, or the nonce has the
    /// wrong length.
    pub fn statement(&self) -> Result<Statement, ZkError> {
        let mut context = zk::ProofContext::new(ZKP_CONTEXT_DOMAIN, &self.subject)
            .map_err(|e| ZkError::InvalidCircuit(format!("proof context: {e}")))?;
        if let Some(nonce) = &self.nonce {
            context = context
                .with_nonce(nonce)
                .map_err(|e| ZkError::InvalidCircuit(format!("nonce: {e}")))?;
        }
        Statement::new(self.predicate()?, context).map_err(crypto_error)
    }

    /// The variables the constraints compare.
    fn variables(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for c in &self.constraints {
            let name = match c {
                Constraint::Comparison { left, .. } => left,
                Constraint::Range { variable, .. } => variable,
                _ => continue,
            };
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// Get number of constraints
    pub fn num_constraints(&self) -> usize {
        self.constraints.len()
    }

    /// Get number of public inputs
    pub fn num_public_inputs(&self) -> usize {
        self.public_inputs.len()
    }

    /// Get number of private inputs
    pub fn num_private_inputs(&self) -> usize {
        self.private_inputs.len()
    }
}

impl Default for ZkCircuit {
    fn default() -> Self {
        Self::new()
    }
}

fn comparison(variable: &str, op: ComparisonOp, value: u64) -> Predicate {
    let name = variable.to_string();
    match op {
        ComparisonOp::Equal => Predicate::equals(name, value),
        ComparisonOp::NotEqual => Predicate::not_equals(name, value),
        ComparisonOp::GreaterThan => Predicate::greater_than(name, value),
        ComparisonOp::GreaterOrEqual => Predicate::at_least(name, value),
        ComparisonOp::LessThan => Predicate::less_than(name, value),
        ComparisonOp::LessOrEqual => Predicate::at_most(name, value),
    }
}

fn condition_kind(c: &Condition) -> &'static str {
    match c {
        Condition::Age { .. } => "Age",
        Condition::Income { .. } => "Income",
        Condition::HasAttribute { .. } => "HasAttribute",
        Condition::AttributeEquals { .. } => "AttributeEquals",
        Condition::DateRange { .. } => "DateRange",
        Condition::Geographic { .. } => "Geographic",
        Condition::EntityRelationship { .. } => "EntityRelationship",
        Condition::ResidencyDuration { .. } => "ResidencyDuration",
        Condition::Duration { .. } => "Duration",
        Condition::Percentage { .. } => "Percentage",
        Condition::SetMembership { .. } => "SetMembership",
        Condition::Pattern { .. } => "Pattern",
        Condition::Calculation { .. } => "Calculation",
        Condition::Composite { .. } => "Composite",
        Condition::Threshold { .. } => "Threshold",
        Condition::Fuzzy { .. } => "Fuzzy",
        Condition::Probabilistic { .. } => "Probabilistic",
        Condition::Temporal { .. } => "Temporal",
        Condition::And(..) => "And",
        Condition::Or(..) => "Or",
        Condition::Not(..) => "Not",
        Condition::Custom { .. } => "Custom",
    }
}

/// Circuit constraint types
#[derive(Debug, Clone)]
pub enum Constraint {
    /// `left op right`: `left` is a private input, `right` a public input
    /// with a value or a decimal literal.
    Comparison {
        left: String,
        right: String,
        op: ComparisonOp,
    },
    /// Logical AND of the last `operands` predicates
    And { operands: usize },
    /// Logical OR of the last `operands` predicates
    Or { operands: usize },
    /// Logical NOT of the last predicate
    Not,
    /// `min <= variable <= max`
    Range {
        variable: String,
        min: i64,
        max: i64,
    },
    /// A constraint that cannot be proven ([`ZkError::is_unsupported`])
    Custom { description: String },
}

/// Zero-knowledge prover
///
/// # Example
///
/// ```
/// use legalis_core::{Condition, ComparisonOp};
/// use legalis_core::zkp::{ZkProver, ZkCircuit, ZkProofSystem, PrivateWitness, ZkError};
///
/// let condition = Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 };
/// let circuit = ZkCircuit::try_from_condition(&condition).unwrap();
///
/// let mut witness = PrivateWitness::new();
/// witness.set("age", 25);
///
/// let prover = ZkProver::new(ZkProofSystem::Bulletproof);
/// let proof = prover.prove(&circuit, &witness).unwrap();
/// assert!(proof.size() > 0);
///
/// // No proof of a false statement.
/// witness.set("age", 10);
/// assert!(matches!(prover.prove(&circuit, &witness), Err(e) if e.is_not_satisfied()));
/// ```
pub struct ZkProver {
    system: ZkProofSystem,
    clock: Arc<dyn Clock>,
}

impl ZkProver {
    /// Create a new ZK prover
    pub fn new(system: ZkProofSystem) -> Self {
        Self {
            system,
            clock: Arc::new(SystemClock),
        }
    }

    /// Use `clock` for proof timestamps.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Prove that `witness` satisfies `circuit`, with randomness from the
    /// operating system. The witness values are committed afresh, and the
    /// commitments travel in the proof (see the module documentation for
    /// what that means to a verifier).
    ///
    /// # Errors
    ///
    /// [`ZkError::InvalidCircuit`], with [`ZkError::is_unsupported`] true,
    /// for a proof system other than [`ZkProofSystem::Bulletproof`] or an
    /// unprovable constraint; [`ZkError::InvalidCircuit`];
    /// [`ZkError::MissingWitness`] when a compared variable has no value;
    /// [`ZkError::ProofGenerationFailed`] with
    /// [`ZkError::is_invalid_witness`] true for a negative value, with
    /// [`ZkError::is_not_satisfied`] true when the values do not satisfy the
    /// circuit (no proof exists), and otherwise for other failures.
    pub fn prove(&self, circuit: &ZkCircuit, witness: &PrivateWitness) -> Result<ZkProof, ZkError> {
        self.prove_with_rng(&mut SystemRandom, circuit, witness)
    }

    /// As [`ZkProver::prove`], with the caller's random number generator.
    ///
    /// # Errors
    ///
    /// As [`ZkProver::prove`].
    pub fn prove_with_rng(
        &self,
        rng: &mut dyn SecureRandom,
        circuit: &ZkCircuit,
        witness: &PrivateWitness,
    ) -> Result<ZkProof, ZkError> {
        self.system.require_supported()?;
        let statement = circuit.statement()?;
        let mut committed = zk::Witness::new();
        for name in circuit.variables() {
            let value = witness
                .get(&name)
                .ok_or_else(|| ZkError::MissingWitness(name.clone()))?;
            let value = u64::try_from(value)
                .map_err(|_| ZkError::invalid_witness(format!("{name} is negative ({value})")))?;
            committed
                .commit_with(rng, name, AttributeValue::Unsigned(value))
                .map_err(crypto_error)?;
        }
        self.finish(rng, &statement, &committed)
    }

    /// Prove from openings an issuer made (`legalis_crypto::zk::Witness`),
    /// so that a verifier can check the proof against the issuer's
    /// commitments with [`ZkVerifier::verify_with_commitments`]. The
    /// attributes must be unsigned integers named as the circuit's
    /// variables.
    ///
    /// # Errors
    ///
    /// As [`ZkProver::prove`]; a missing or differently typed attribute is
    /// [`ZkError::ProofGenerationFailed`].
    pub fn prove_committed(
        &self,
        circuit: &ZkCircuit,
        openings: &zk::Witness,
    ) -> Result<ZkProof, ZkError> {
        self.prove_committed_with_rng(&mut SystemRandom, circuit, openings)
    }

    /// As [`ZkProver::prove_committed`], with the caller's random number
    /// generator.
    ///
    /// # Errors
    ///
    /// As [`ZkProver::prove_committed`].
    pub fn prove_committed_with_rng(
        &self,
        rng: &mut dyn SecureRandom,
        circuit: &ZkCircuit,
        openings: &zk::Witness,
    ) -> Result<ZkProof, ZkError> {
        self.system.require_supported()?;
        let statement = circuit.statement()?;
        self.finish(rng, &statement, openings)
    }

    fn finish(
        &self,
        rng: &mut dyn SecureRandom,
        statement: &Statement,
        witness: &zk::Witness,
    ) -> Result<ZkProof, ZkError> {
        let proof = zk::prove_with(rng, statement, witness).map_err(crypto_error)?;
        let attributes = witness.commitments();
        let proof_data = encode_proof_data(&attributes.to_bytes(), &proof.to_bytes())?;
        Ok(ZkProof::new_at(
            self.system,
            proof_data,
            statement.to_bytes(),
            unix_seconds(self.clock.as_ref()),
        ))
    }
}

/// Zero-knowledge verifier
///
/// # Example
///
/// ```
/// use legalis_core::{Condition, ComparisonOp};
/// use legalis_core::zkp::{ZkProver, ZkVerifier, ZkCircuit, ZkProofSystem, PrivateWitness};
///
/// let condition = Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 };
/// let circuit = ZkCircuit::try_from_condition(&condition).unwrap();
///
/// let mut witness = PrivateWitness::new();
/// witness.set("age", 25);
///
/// let prover = ZkProver::new(ZkProofSystem::Bulletproof);
/// let proof = prover.prove(&circuit, &witness).unwrap();
///
/// let verifier = ZkVerifier::new(ZkProofSystem::Bulletproof);
/// assert!(verifier.verify(&circuit, &proof).unwrap());
///
/// // The same proof does not show a stricter condition.
/// let stricter = ZkCircuit::try_from_condition(&Condition::Age {
///     operator: ComparisonOp::GreaterOrEqual,
///     value: 21,
/// })
/// .unwrap();
/// assert!(!verifier.verify(&stricter, &proof).unwrap());
/// ```
pub struct ZkVerifier {
    system: ZkProofSystem,
}

impl ZkVerifier {
    /// Create a new ZK verifier
    pub fn new(system: ZkProofSystem) -> Self {
        Self { system }
    }

    /// Verify a proof against the verifier's circuit, with the commitments
    /// the proof carries. `Ok(false)` when the proof is not a valid proof
    /// of this circuit (another circuit, subject or nonce; tampered or
    /// malformed bytes).
    ///
    /// # Errors
    ///
    /// [`ZkError::SystemMismatch`]; [`ZkError::InvalidCircuit`] with
    /// [`ZkError::is_unsupported`] true for a proof system this build does
    /// not implement; [`ZkError::InvalidCircuit`]
    /// when the circuit itself is not provable.
    pub fn verify(&self, circuit: &ZkCircuit, proof: &ZkProof) -> Result<bool, ZkError> {
        let Some((statement, attributes, inner)) = self.open(circuit, proof)? else {
            return Ok(false);
        };
        Ok(zk::verify(&statement, &attributes, &inner).is_ok())
    }

    /// Verify a proof against commitments the verifier trusts (an
    /// issuer's), instead of those carried in the proof. Only then does a
    /// verified proof speak about the committed values.
    ///
    /// # Errors
    ///
    /// As [`ZkVerifier::verify`].
    pub fn verify_with_commitments(
        &self,
        circuit: &ZkCircuit,
        proof: &ZkProof,
        trusted: &CommittedAttributes,
    ) -> Result<bool, ZkError> {
        let Some((statement, _, inner)) = self.open(circuit, proof)? else {
            return Ok(false);
        };
        Ok(zk::verify(&statement, trusted, &inner).is_ok())
    }

    /// Checks system and framing; `None` when the proof is not one for
    /// this circuit or its bytes are malformed.
    fn open(
        &self,
        circuit: &ZkCircuit,
        proof: &ZkProof,
    ) -> Result<Option<(Statement, CommittedAttributes, zk::Proof)>, ZkError> {
        if proof.system != self.system {
            return Err(ZkError::SystemMismatch {
                expected: self.system,
                actual: proof.system,
            });
        }
        self.system.require_supported()?;
        let statement = circuit.statement()?;
        if proof.public_inputs != statement.to_bytes()
            || proof.commitment
                != ZkProof::compute_commitment(&proof.proof_data, &proof.public_inputs)
        {
            return Ok(None);
        }
        let Some((attributes, inner)) = decode_proof_data(&proof.proof_data) else {
            return Ok(None);
        };
        let (Ok(attributes), Ok(inner)) = (
            CommittedAttributes::from_bytes(attributes),
            zk::Proof::from_bytes(inner),
        ) else {
            return Ok(None);
        };
        Ok(Some((statement, attributes, inner)))
    }
}

fn encode_proof_data(attributes: &[u8], proof: &[u8]) -> Result<Vec<u8>, ZkError> {
    let mut out = Vec::with_capacity(13 + attributes.len() + proof.len());
    out.extend_from_slice(PROOF_DATA_MAGIC);
    out.push(ZKP_PROOF_FORMAT_VERSION);
    for part in [attributes, proof] {
        if part.len() > MAX_PART_LEN {
            return Err(ZkError::ProofGenerationFailed(format!(
                "encoded part of {} bytes exceeds {MAX_PART_LEN}",
                part.len()
            )));
        }
        let len = u32::try_from(part.len())
            .map_err(|_| ZkError::ProofGenerationFailed("part too long".into()))?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(part);
    }
    Ok(out)
}

/// Splits `proof_data` into the encoded attributes and proof; `None` for
/// anything that is not exactly the version-1 layout.
fn decode_proof_data(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let rest = data.strip_prefix(PROOF_DATA_MAGIC.as_slice())?;
    let (&version, mut rest) = rest.split_first()?;
    if version != ZKP_PROOF_FORMAT_VERSION {
        return None;
    }
    let mut parts = [&[][..]; 2];
    for part in &mut parts {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
        if len > MAX_PART_LEN || len > tail.len() {
            return None;
        }
        let (body, tail) = tail.split_at(len);
        *part = body;
        rest = tail;
    }
    if !rest.is_empty() {
        return None;
    }
    Some((parts[0], parts[1]))
}

/// Private witness for zero-knowledge proofs
#[derive(Clone)]
pub struct PrivateWitness {
    values: std::collections::HashMap<String, i64>,
}

impl fmt::Debug for PrivateWitness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&String> = self.values.keys().collect();
        names.sort();
        f.debug_struct("PrivateWitness")
            .field("names", &names)
            .finish_non_exhaustive()
    }
}

impl PrivateWitness {
    /// Create a new empty witness
    pub fn new() -> Self {
        Self {
            values: std::collections::HashMap::new(),
        }
    }

    /// Set a private value
    pub fn set(&mut self, key: impl Into<String>, value: i64) {
        self.values.insert(key.into(), value);
    }

    /// Get a private value
    pub fn get(&self, key: &str) -> Option<i64> {
        self.values.get(key).copied()
    }

    /// Check if witness has a value
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// Get number of values
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Check if witness is empty
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

impl Default for PrivateWitness {
    fn default() -> Self {
        Self::new()
    }
}

fn unix_seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

fn crypto_error(e: CryptoError) -> ZkError {
    if e.is_not_satisfied() {
        ZkError::not_satisfied(e.to_string())
    } else if e.is_unsupported() {
        ZkError::unsupported(e.to_string())
    } else {
        ZkError::ProofGenerationFailed(e.to_string())
    }
}

/// Zero-knowledge proof errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum ZkError {
    #[error("Missing witness value: {0}")]
    MissingWitness(String),

    #[error("Invalid circuit: {0}")]
    InvalidCircuit(String),

    #[error("Proof system mismatch: expected {expected}, got {actual}")]
    SystemMismatch {
        expected: ZkProofSystem,
        actual: ZkProofSystem,
    },

    #[error("Verification failed: {0}")]
    VerificationFailed(String),

    #[error("Proof generation failed: {0}")]
    ProofGenerationFailed(String),
}

/// Message prefixes that type the string-carrying variants (the enum keeps
/// its 0.1.6 variants, so exhaustive matches still compile).
const UNSUPPORTED: &str = "unsupported: ";
const NOT_SATISFIED: &str = "witness does not satisfy the circuit: ";
const INVALID_WITNESS: &str = "invalid witness: ";

impl ZkError {
    /// The proof system or a constraint is not implemented in this build
    /// ([`ZkError::InvalidCircuit`]).
    #[must_use]
    pub fn unsupported(message: impl std::fmt::Display) -> Self {
        Self::InvalidCircuit(format!("{UNSUPPORTED}{message}"))
    }

    /// The witness does not satisfy the circuit; no proof is produced
    /// ([`ZkError::ProofGenerationFailed`]).
    #[must_use]
    pub fn not_satisfied(message: impl std::fmt::Display) -> Self {
        Self::ProofGenerationFailed(format!("{NOT_SATISFIED}{message}"))
    }

    /// A witness value is out of range, for example negative
    /// ([`ZkError::ProofGenerationFailed`]).
    #[must_use]
    pub fn invalid_witness(message: impl std::fmt::Display) -> Self {
        Self::ProofGenerationFailed(format!("{INVALID_WITNESS}{message}"))
    }

    /// Whether this is [`ZkError::unsupported`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::InvalidCircuit(m) if m.starts_with(UNSUPPORTED))
    }

    /// Whether this is [`ZkError::not_satisfied`].
    #[must_use]
    pub fn is_not_satisfied(&self) -> bool {
        matches!(self, Self::ProofGenerationFailed(m) if m.starts_with(NOT_SATISFIED))
    }

    /// Whether this is [`ZkError::invalid_witness`].
    #[must_use]
    pub fn is_invalid_witness(&self) -> bool {
        matches!(self, Self::ProofGenerationFailed(m) if m.starts_with(INVALID_WITNESS))
    }
}
