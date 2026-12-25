//! Formal methods: consistency proofs of statutes for Lean 4, Coq,
//! Isabelle/HOL, ACL2 and PVS.
//!
//! Every generator states the same theorem about one statute - its
//! *consistency*: there is a case in which it applies - and every
//! validator checks a proof **against the statute**, never on its own.
//!
//! * **Lean 4** ([`Lean4ProofGenerator`], feature `lean`): the proof is made
//!   and kernel-checked in process by legalis-formal (OxiLean); see
//!   `lean` below. Without the feature it is [`VerifierError::Unsupported`].
//! * **Coq, Isabelle/HOL, ACL2, PVS** ([`CoqProofGenerator`],
//!   [`IsabelleHOLProofGenerator`], [`ACL2ModelGenerator`],
//!   [`PVSSpecificationGenerator`]): the statement is printed from the
//!   formal reading of legalis-core (`legalis_core::formal::lower`), and,
//!   when a witness case is known, a proof that instantiates the
//!   existential with it. The proof is checked by running the prover
//!   through a [`ProverCommand`] the caller configures (`with_prover`);
//!   without one, validation is [`VerifierError::NotConfigured`]. An exit
//!   status of zero is not accepted alone (see the table in `external`).
//!
//! A witness case comes from the cases supplied with `with_case`
//! (attributes, read as `AttributeBasedContext` reads them) and, with the
//! feature `smt-solver`, from the OxiZ solver of legalis-formal; each is
//! replayed through the ordinary evaluator first. Without a witness the
//! external generators write the obligation with the prover's marker of an
//! unfinished proof (`Admitted`, `sorry`, no hint), which validation
//! rejects, and the Lean generator returns an error.
//!
//! What the theorem says, and what it does not: it is about the formal
//! reading of the statute. Where the reading abstracts a condition
//! (`Custom`, compound growth, ...), the theorem holds only modulo that
//! abstraction, and the generated file and the validation say so.
//!
//! [`FormalMethodsVerifier::verify_with_formal_methods`] runs the enabled
//! systems and reports every statute whose consistency was not proved as a
//! check that was not carried out ([`crate::checks::CheckKind::FormalProofs`]),
//! never as passed.

mod external;
mod lean;
mod reading;
mod targets;

pub use lean::CERTIFICATE_MARKER;

use crate::checks::{CheckKind, Unchecked, VerificationReport};
use crate::error::VerifierError;
use crate::prover::ProverCommand;
use crate::{Statute, VerificationResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use targets::Target;

/// Represents different formal proof systems
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProofSystem {
    /// Coq proof assistant
    Coq,
    /// Lean 4 theorem prover
    Lean4,
    /// Isabelle/HOL
    IsabelleHOL,
    /// ACL2 (A Computational Logic for Applicative Common Lisp)
    ACL2,
    /// PVS (Prototype Verification System)
    PVS,
}

/// Represents a formal proof or specification in a specific proof system
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormalProof {
    /// The proof system used
    pub system: ProofSystem,
    /// The proof script or specification
    pub content: String,
    /// The theorem or property being proven
    pub theorem_statement: String,
    /// Metadata about the proof
    pub metadata: ProofMetadata,
}

/// Metadata about a formal proof
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofMetadata {
    /// Which statute this proof pertains to
    pub statute_id: String,
    /// The property being verified (e.g., "consistency", "completeness", "termination")
    pub property: String,
    /// Optional dependencies on other proofs
    pub dependencies: Vec<String>,
    /// Proof complexity metrics
    pub complexity: ProofComplexity,
}

/// Complexity metrics for a formal proof
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofComplexity {
    /// Number of lines in the proof
    pub lines: usize,
    /// Number of lemmas used (the Lean proof's own lemmas; 0 for the
    /// external provers)
    pub lemmas: usize,
    /// Number of proof commands (Lean: theorems) written; 0 when no proof
    /// was written
    pub tactics: usize,
    /// A size measure of the obligation, not an estimate of human effort:
    /// the number of facts the theorem quantifies over (for Lean, the
    /// number of answers in the witness case), capped at 100.
    pub difficulty: u8,
}

/// Result of validating a formal proof
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofValidationResult {
    /// Whether the proof was checked and accepted, as a proof of the
    /// consistency of the statute it was validated against
    pub valid: bool,
    /// Error messages if validation failed
    pub errors: Vec<String>,
    /// Warnings from the proof checker
    pub warnings: Vec<String>,
    /// Time taken to validate (in milliseconds)
    pub validation_time_ms: u64,
}

/// Configuration for formal methods verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormalMethodsConfig {
    /// Which proof systems to use
    pub enabled_systems: Vec<ProofSystem>,
    /// Time limit of one run of an external prover (in seconds); it
    /// replaces the limit of the configured [`ProverCommand`]
    pub timeout_seconds: u64,
    /// Not used: no intermediate lemmas are generated for the external
    /// provers (the Lean proof term has its own lemmas regardless).
    pub generate_lemmas: bool,
    /// Whether to write a proof from a witness case. When false, the
    /// external generators write the obligation only (with the prover's
    /// marker of an unfinished proof) and the Lean generator returns an
    /// error.
    pub auto_generate: bool,
}

impl Default for FormalMethodsConfig {
    fn default() -> Self {
        Self {
            enabled_systems: vec![ProofSystem::Coq, ProofSystem::Lean4],
            timeout_seconds: 300,
            generate_lemmas: true,
            auto_generate: false,
        }
    }
}

/// The message of the 0.1.6 `validate_proof` methods, which have no statute
/// to check a proof against.
const NO_STATUTE: &str = "a proof is validated against the statute it is about: use \
                          validate_proof_for(statute, proof)";

fn without_statute() -> ProofValidationResult {
    ProofValidationResult {
        valid: false,
        errors: vec![NO_STATUTE.to_string()],
        warnings: vec![],
        validation_time_ms: 0,
    }
}

/// What the external generators share: configuration, supplied cases and
/// the prover command.
#[derive(Debug, Clone)]
struct External {
    config: FormalMethodsConfig,
    cases: Vec<BTreeMap<String, String>>,
    prover: Option<ProverCommand>,
}

impl External {
    fn new(config: FormalMethodsConfig) -> Self {
        Self {
            config,
            cases: Vec::new(),
            prover: None,
        }
    }

    fn generate(
        &self,
        target: Target,
        system: ProofSystem,
        statute: &Statute,
    ) -> Result<FormalProof, VerifierError> {
        let ob = reading::obligation(statute)?;
        let witness = if self.config.auto_generate {
            reading::find_witness(statute, &ob, &self.cases)?
        } else {
            None
        };
        let generated = targets::generate(target, statute, &ob, witness.as_ref())?;
        Ok(FormalProof {
            system,
            theorem_statement: generated.statement.clone(),
            metadata: ProofMetadata {
                statute_id: statute.id.clone(),
                property: "consistency".to_string(),
                dependencies: vec![],
                complexity: ProofComplexity {
                    lines: generated.content.lines().count(),
                    lemmas: 0,
                    tactics: generated.tactics,
                    difficulty: u8::try_from(ob.facts.len().min(100)).unwrap_or(100),
                },
            },
            content: generated.content,
        })
    }

    fn validate(
        &self,
        target: Target,
        system: ProofSystem,
        statute: &Statute,
        proof: &FormalProof,
    ) -> Result<ProofValidationResult, VerifierError> {
        external::validate(
            target,
            system,
            statute,
            proof,
            self.prover.as_ref(),
            Duration::from_secs(self.config.timeout_seconds),
        )
    }
}

macro_rules! external_generator {
    ($name:ident, $target:expr, $system:expr, $what:literal, $prover:literal) => {
        impl $name {
            /// Create a new generator.
            pub fn new(config: FormalMethodsConfig) -> Self {
                Self {
                    inner: External::new(config),
                }
            }

            /// Adds a case (attributes, read as `AttributeBasedContext`
            /// reads them) to try as the witness of consistency; the first
            /// case in which the evaluator says the statute applies is
            /// used.
            #[must_use]
            pub fn with_case(mut self, attributes: BTreeMap<String, String>) -> Self {
                self.inner.cases.push(attributes);
                self
            }

            #[doc = concat!("Validates with this command (", $prover, ").")]
            #[must_use]
            pub fn with_prover(mut self, command: ProverCommand) -> Self {
                self.inner.prover = Some(command);
                self
            }

            #[doc = concat!("Generate ", $what, " of the consistency of a statute (see the [module documentation](self)).")]
            ///
            /// # Errors
            ///
            /// The message of [`Self::try_generate_proof`].
            pub fn generate_proof(&self, statute: &Statute) -> Result<FormalProof, String> {
                self.try_generate_proof(statute).map_err(|e| e.to_string())
            }

            #[doc = concat!("Generate ", $what, " of the consistency of a statute: proved from a witness case when `auto_generate` is set and one is found, otherwise with the marker of an unfinished proof.")]
            ///
            /// # Errors
            ///
            /// [`VerifierError::InvalidInput`] when the statute cannot be
            /// read formally or the solver reports that it can never apply.
            pub fn try_generate_proof(
                &self,
                statute: &Statute,
            ) -> Result<FormalProof, VerifierError> {
                self.inner.generate($target, $system, statute)
            }

            /// Always invalid: a proof is checked against its statute. Use
            /// [`Self::validate_proof_for`].
            #[deprecated(since = "0.1.7", note = "use validate_proof_for(statute, proof)")]
            pub fn validate_proof(&self, _proof: &FormalProof) -> ProofValidationResult {
                without_statute()
            }

            /// Validates `proof` as a proof of the consistency of `statute`
            /// by running the configured prover (see the module
            /// documentation for what is required besides exit status 0).
            ///
            /// # Errors
            ///
            /// [`VerifierError::NotConfigured`] without a prover command;
            /// [`VerifierError::ProverNotInstalled`],
            /// [`VerifierError::Timeout`], [`VerifierError::Io`] from
            /// running it.
            pub fn validate_proof_for(
                &self,
                statute: &Statute,
                proof: &FormalProof,
            ) -> Result<ProofValidationResult, VerifierError> {
                self.inner.validate($target, $system, statute, proof)
            }
        }
    };
}

/// Coq proof generator for legal statutes
#[derive(Debug, Clone)]
pub struct CoqProofGenerator {
    inner: External,
}

external_generator!(
    CoqProofGenerator,
    Target::Coq,
    ProofSystem::Coq,
    "a Coq proof",
    "for example `coqc` with the input file"
);

/// Isabelle/HOL proof generator for legal statutes
#[derive(Debug, Clone)]
pub struct IsabelleHOLProofGenerator {
    inner: External,
}

external_generator!(
    IsabelleHOLProofGenerator,
    Target::Isabelle,
    ProofSystem::IsabelleHOL,
    "an Isabelle/HOL theory",
    "a script that runs `isabelle process` on the theory, whose name is the file stem"
);

/// ACL2 model generator for legal statutes
#[derive(Debug, Clone)]
pub struct ACL2ModelGenerator {
    inner: External,
}

external_generator!(
    ACL2ModelGenerator,
    Target::Acl2,
    ProofSystem::ACL2,
    "an ACL2 book",
    "a script that feeds the file to `acl2`"
);

/// PVS specification generator for legal statutes
#[derive(Debug, Clone)]
pub struct PVSSpecificationGenerator {
    inner: External,
}

external_generator!(
    PVSSpecificationGenerator,
    Target::Pvs,
    ProofSystem::PVS,
    "a PVS theory (the proof, when a witness is known, is given as a `% proof:` comment for the prover's proof file)",
    "a script that type-checks the theory, proves it with `proveit` and prints the summary"
);

/// Lean 4 proof generator for legal statutes
#[derive(Debug, Clone)]
pub struct Lean4ProofGenerator {
    config: FormalMethodsConfig,
    cases: Vec<BTreeMap<String, String>>,
}

impl Lean4ProofGenerator {
    /// Create a new Lean 4 proof generator
    pub fn new(config: FormalMethodsConfig) -> Self {
        Self {
            config,
            cases: Vec::new(),
        }
    }

    /// Adds a case (attributes) to offer the engine as the witness.
    #[must_use]
    pub fn with_case(mut self, attributes: BTreeMap<String, String>) -> Self {
        self.cases.push(attributes);
        self
    }

    /// Generate a kernel-checked Lean 4 proof that a statute can apply.
    ///
    /// # Errors
    ///
    /// The message of [`Self::try_generate_proof`].
    pub fn generate_proof(&self, statute: &Statute) -> Result<FormalProof, String> {
        self.try_generate_proof(statute).map_err(|e| e.to_string())
    }

    /// Generate a kernel-checked Lean 4 proof that a statute can apply (see
    /// the module `lean`).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] without the feature `lean`;
    /// [`VerifierError::NotConfigured`] when `auto_generate` is off or no
    /// case shows that the statute applies (supply one with
    /// [`Self::with_case`], or enable `smt-solver`);
    /// [`VerifierError::InvalidInput`] when the solver reports that it can
    /// never apply.
    pub fn try_generate_proof(&self, statute: &Statute) -> Result<FormalProof, VerifierError> {
        if !self.config.auto_generate {
            return Err(VerifierError::not_configured(
                "auto_generate is off: Lean proofs exist only as kernel-checked proofs",
            ));
        }
        lean::generate(statute, &self.cases)
    }

    /// Always invalid: a proof is checked against its statute. Use
    /// [`Self::validate_proof_for`].
    #[deprecated(since = "0.1.7", note = "use validate_proof_for(statute, proof)")]
    pub fn validate_proof(&self, _proof: &FormalProof) -> ProofValidationResult {
        without_statute()
    }

    /// Checks `proof` again, from scratch, as a proof that `statute` can
    /// apply: its certificate is re-verified by legalis-formal and the
    /// OxiLean kernel.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] without the feature `lean`.
    pub fn validate_proof_for(
        &self,
        statute: &Statute,
        proof: &FormalProof,
    ) -> Result<ProofValidationResult, VerifierError> {
        lean::validate(statute, proof)
    }
}

/// Unified formal methods verifier
#[derive(Debug, Clone)]
pub struct FormalMethodsVerifier {
    config: FormalMethodsConfig,
    coq_generator: CoqProofGenerator,
    lean4_generator: Lean4ProofGenerator,
    isabelle_generator: IsabelleHOLProofGenerator,
    acl2_generator: ACL2ModelGenerator,
    pvs_generator: PVSSpecificationGenerator,
}

impl FormalMethodsVerifier {
    /// Create a new formal methods verifier
    pub fn new(config: FormalMethodsConfig) -> Self {
        Self {
            coq_generator: CoqProofGenerator::new(config.clone()),
            lean4_generator: Lean4ProofGenerator::new(config.clone()),
            isabelle_generator: IsabelleHOLProofGenerator::new(config.clone()),
            acl2_generator: ACL2ModelGenerator::new(config.clone()),
            pvs_generator: PVSSpecificationGenerator::new(config.clone()),
            config,
        }
    }

    /// Offers a witness case to every generator.
    #[must_use]
    pub fn with_case(mut self, attributes: BTreeMap<String, String>) -> Self {
        self.coq_generator = self.coq_generator.with_case(attributes.clone());
        self.lean4_generator = self.lean4_generator.with_case(attributes.clone());
        self.isabelle_generator = self.isabelle_generator.with_case(attributes.clone());
        self.acl2_generator = self.acl2_generator.with_case(attributes.clone());
        self.pvs_generator = self.pvs_generator.with_case(attributes);
        self
    }

    /// Validates proofs of `system` with `command` (no effect for
    /// [`ProofSystem::Lean4`], which is checked in process).
    #[must_use]
    pub fn with_prover(mut self, system: ProofSystem, command: ProverCommand) -> Self {
        match system {
            ProofSystem::Coq => self.coq_generator = self.coq_generator.with_prover(command),
            ProofSystem::IsabelleHOL => {
                self.isabelle_generator = self.isabelle_generator.with_prover(command)
            }
            ProofSystem::ACL2 => self.acl2_generator = self.acl2_generator.with_prover(command),
            ProofSystem::PVS => self.pvs_generator = self.pvs_generator.with_prover(command),
            ProofSystem::Lean4 => {}
        }
        self
    }

    fn generate(
        &self,
        system: ProofSystem,
        statute: &Statute,
    ) -> Result<FormalProof, VerifierError> {
        match system {
            ProofSystem::Coq => self.coq_generator.try_generate_proof(statute),
            ProofSystem::Lean4 => self.lean4_generator.try_generate_proof(statute),
            ProofSystem::IsabelleHOL => self.isabelle_generator.try_generate_proof(statute),
            ProofSystem::ACL2 => self.acl2_generator.try_generate_proof(statute),
            ProofSystem::PVS => self.pvs_generator.try_generate_proof(statute),
        }
    }

    fn validate(
        &self,
        system: ProofSystem,
        statute: &Statute,
        proof: &FormalProof,
    ) -> Result<ProofValidationResult, VerifierError> {
        match system {
            ProofSystem::Coq => self.coq_generator.validate_proof_for(statute, proof),
            ProofSystem::Lean4 => self.lean4_generator.validate_proof_for(statute, proof),
            ProofSystem::IsabelleHOL => self.isabelle_generator.validate_proof_for(statute, proof),
            ProofSystem::ACL2 => self.acl2_generator.validate_proof_for(statute, proof),
            ProofSystem::PVS => self.pvs_generator.validate_proof_for(statute, proof),
        }
    }

    /// Generate proofs for a statute in all enabled proof systems (the
    /// systems whose generator returns an error are left out; see
    /// [`Self::verify_report`] for the reasons).
    pub fn generate_all_proofs(&self, statute: &Statute) -> HashMap<ProofSystem, FormalProof> {
        let mut proofs = HashMap::new();
        for system in &self.config.enabled_systems {
            if let Ok(proof) = self.generate(*system, statute) {
                proofs.insert(*system, proof);
            }
        }
        proofs
    }

    /// Proves the consistency of every statute in every enabled system and
    /// checks each proof against its statute. A proof that was checked
    /// and accepted gives a suggestion naming the system; every other
    /// outcome is a [`CheckKind::FormalProofs`] check that was not carried
    /// out: *not checked* when a capability is missing (no prover command,
    /// feature off, no witness case, `auto_generate` off), *undecided* when
    /// the prover ran and did not accept the proof.
    pub fn verify_report(&self, statutes: &[Statute]) -> VerificationReport {
        let mut report = VerificationReport::new();
        for statute in statutes {
            for system in &self.config.enabled_systems {
                let ids = vec![statute.id.clone()];
                let outcome = self
                    .generate(*system, statute)
                    .and_then(|proof| self.validate(*system, statute, &proof));
                match outcome {
                    Ok(v) if v.valid => {
                        let mut line = format!(
                            "consistency of statute '{}' proved with {system:?} (checked by the prover)",
                            statute.id
                        );
                        if !v.warnings.is_empty() {
                            line.push_str(&format!("; {}", v.warnings.join("; ")));
                        }
                        report.result.suggestions.push(line);
                    }
                    Ok(v) => report.push_unchecked(Unchecked::undecided(
                        CheckKind::FormalProofs,
                        ids,
                        format!(
                            "{system:?} did not accept the proof: {}",
                            v.errors.join("; ")
                        ),
                    )),
                    Err(e) => report.push_unchecked(Unchecked::not_checked(
                        CheckKind::FormalProofs,
                        ids,
                        format!("{system:?}: {e}"),
                    )),
                }
            }
        }
        report
    }

    /// Verify statutes using formal methods and integrate with existing
    /// verification: [`Self::verify_report`] merged into `base_result`. A
    /// statute whose consistency was not proved in an enabled system makes
    /// the result fail with an `Ambiguity` error prefixed `not checked: ` or
    /// `undecided: ` ([`crate::checks::is_unchecked`]).
    pub fn verify_with_formal_methods(
        &self,
        statutes: &[Statute],
        base_result: VerificationResult,
    ) -> VerificationResult {
        let mut result = base_result;
        result.merge(self.verify_report(statutes).into_result());
        result
    }
}

#[cfg(test)]
mod tests;
