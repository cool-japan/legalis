//! Lean 4 consistency proofs, checked by the OxiLean kernel in process
//! (feature `lean`).
//!
//! Nothing here writes Lean or decides what counts as proved. The proof is
//! made by the obligation engine of legalis-formal
//! ([`legalis_formal::engine::prove`] with the obligation "the statute can
//! apply"): a case - supplied with `with_case`, or found by the OxiZ solver
//! when the feature `smt-solver` is on - is replayed through the evaluator,
//! `legalis_core::formal::proof` writes the Lean statement (from the statute
//! alone) and the proof term, and the kernel checks them. Only a
//! kernel-checked result becomes a [`FormalProof`].
//!
//! The proof's text is the Lean file (the definitions written by
//! `legalis_core::formal::lean::emit`, then the theorems) followed by a Lean
//! block comment holding the engine certificate (versioned JSON, base64).
//! Validation decodes the certificate and checks it again from scratch with
//! [`legalis_formal::engine::reverify`] against the statute it is given:
//! the statute must be the one certified, the statement must be "this
//! statute can apply", the case must replay, the proof must be the one
//! Legalis writes for it and the kernel must accept it again - and the Lean
//! text of the file must be exactly the text that was checked.

use super::{FormalProof, ProofValidationResult};
use crate::error::VerifierError;
use legalis_core::Statute;
use std::collections::BTreeMap;

/// The first line of the certificate comment.
pub const CERTIFICATE_MARKER: &str = "/- legalis-engine-certificate v1 base64";

#[cfg(feature = "lean")]
mod imp {
    use super::*;
    use crate::formal_methods::{ProofComplexity, ProofMetadata, ProofSystem};
    use legalis_core::formal::lean::{LeanOptions, emit};
    use legalis_core::formal::{Statement, StatuteRef, Trust, lower};
    use legalis_formal::engine::{
        EngineCertificate, ObligationKind, ProveOptions, SuppliedCase, TheoremRole, VerifyOptions,
        prove, reverify,
    };

    fn lean_text(statute: &Statute, theorems: &str) -> Result<String, VerifierError> {
        let lowered = lower(std::slice::from_ref(statute)).map_err(|e| {
            VerifierError::invalid_input(format!(
                "statute {:?} cannot be read formally: {e}",
                statute.id
            ))
        })?;
        let module = emit(lowered.spec(), &LeanOptions::new()).map_err(|e| {
            VerifierError::unsupported(format!(
                "statute {:?} cannot be written in the Lean Core profile: {e}",
                statute.id
            ))
        })?;
        Ok(module.with_theorems(theorems))
    }

    fn statement(statute: &Statute) -> Result<Statement, VerifierError> {
        Ok(Statement::CanApply {
            statute: StatuteRef::of(statute).map_err(|e| {
                VerifierError::invalid_input(format!("statute {:?}: {e}", statute.id))
            })?,
        })
    }

    pub(super) fn generate(
        statute: &Statute,
        cases: &[BTreeMap<String, String>],
    ) -> Result<FormalProof, VerifierError> {
        let mut options = ProveOptions::new().with_kinds(&[ObligationKind::CanApply]);
        for case in cases {
            options = options.with_case(SuppliedCase::Attributes(case.clone()));
        }
        let report = prove(std::slice::from_ref(statute), &options).map_err(|e| {
            VerifierError::not_configured(format!(
                "no Lean proof of the consistency of statute {:?}: {e}",
                statute.id
            ))
        })?;
        let wanted = statement(statute)?;
        let result = report
            .results()
            .iter()
            .find(|r| *r.statement() == wanted)
            .ok_or_else(|| {
                VerifierError::unsupported(format!(
                    "the engine asked nothing about whether statute {:?} can apply",
                    statute.id
                ))
            })?;
        let certificate = result.certificate();
        let kernel = match (result.trust(), certificate.kernel()) {
            (Trust::KernelChecked { .. }, Some(kernel)) => kernel,
            (Trust::SolverReported, _) => {
                return Err(VerifierError::invalid_input(format!(
                    "the solver reports that no case exists in which statute {:?} applies",
                    statute.id
                )));
            }
            (trust, _) => {
                return Err(VerifierError::not_configured(format!(
                    "the consistency of statute {:?} was not kernel-checked ({trust:?}; {:?}): \
                     supply a case in which it applies (with_case) or enable the feature \
                     smt-solver",
                    statute.id,
                    result.kernel()
                )));
            }
        };
        let json = certificate.to_json().map_err(|e| {
            VerifierError::invalid_input(format!("the certificate cannot be written: {e}"))
        })?;
        let text = lean_text(statute, kernel.text())?;
        let encoded = legalis_crypto::encoding::base64_encode(json.as_bytes());
        let content = format!("{text}\n{CERTIFICATE_MARKER}\n{encoded}\n-/\n");
        let theorem = kernel
            .theorems()
            .iter()
            .find(|t| t.role() == TheoremRole::Existential)
            .or_else(|| {
                kernel
                    .theorems()
                    .iter()
                    .find(|t| t.role() == TheoremRole::Instance)
            })
            .map(|t| t.statement().to_string())
            .unwrap_or_default();
        let lemmas = kernel
            .theorems()
            .iter()
            .filter(|t| t.role() == TheoremRole::Lemma)
            .count();
        let binders = certificate.witness().map_or(0, |w| w.describe().len());
        Ok(FormalProof {
            system: ProofSystem::Lean4,
            theorem_statement: theorem,
            metadata: ProofMetadata {
                statute_id: statute.id.clone(),
                property: "consistency".to_string(),
                dependencies: vec![],
                complexity: ProofComplexity {
                    lines: content.lines().count(),
                    lemmas,
                    tactics: kernel.theorems().len(),
                    difficulty: u8::try_from(binders.min(100)).unwrap_or(100),
                },
            },
            content,
        })
    }

    fn invalid(error: String) -> ProofValidationResult {
        ProofValidationResult {
            valid: false,
            errors: vec![error],
            warnings: vec![],
            validation_time_ms: 0,
        }
    }

    pub(super) fn validate(
        statute: &Statute,
        proof: &FormalProof,
    ) -> Result<ProofValidationResult, VerifierError> {
        let start = std::time::Instant::now();
        if proof.system != ProofSystem::Lean4 {
            return Ok(invalid(format!(
                "a {:?} proof given to the Lean 4 validator",
                proof.system
            )));
        }
        let Some((lean, tail)) = proof
            .content
            .split_once(&format!("\n{CERTIFICATE_MARKER}\n"))
        else {
            return Ok(invalid(
                "the proof carries no engine certificate".to_string(),
            ));
        };
        let Some(encoded) = tail.trim_end().strip_suffix("-/") else {
            return Ok(invalid("the certificate comment is not closed".to_string()));
        };
        let json = match legalis_crypto::encoding::base64_decode(encoded.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        {
            Some(json) => json,
            None => return Ok(invalid("the certificate is not base64 text".to_string())),
        };
        let certificate = match EngineCertificate::from_json(&json) {
            Ok(c) => c,
            Err(e) => return Ok(invalid(format!("the certificate cannot be read: {e}"))),
        };
        if *certificate.core().statement() != statement(statute)? {
            return Ok(invalid(format!(
                "the certificate does not state that statute {:?} can apply",
                statute.id
            )));
        }
        let Some(kernel) = certificate.kernel() else {
            return Ok(invalid("the certificate holds no kernel proof".to_string()));
        };
        if lean_text(statute, kernel.text())? != lean {
            return Ok(invalid(
                "the Lean text of the file is not the text that was checked".to_string(),
            ));
        }
        let reverified = match reverify(
            std::slice::from_ref(statute),
            &certificate,
            &VerifyOptions::new(),
        ) {
            Ok(r) => r,
            Err(e) => return Ok(invalid(format!("the certificate is refused: {e}"))),
        };
        let millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut warnings: Vec<String> = reverified.checks().to_vec();
        warnings.retain(|c| !c.is_empty());
        match reverified.trust() {
            Trust::KernelChecked { .. } if reverified.is_established() => {
                Ok(ProofValidationResult {
                    valid: true,
                    errors: vec![],
                    warnings,
                    validation_time_ms: millis,
                })
            }
            other => Ok(ProofValidationResult {
                valid: false,
                errors: vec![format!(
                    "the proof re-verifies only as {other:?}, not as kernel-checked"
                )],
                warnings,
                validation_time_ms: millis,
            }),
        }
    }
}

/// A kernel-checked Lean proof that `statute` can apply.
pub(super) fn generate(
    statute: &Statute,
    cases: &[BTreeMap<String, String>],
) -> Result<FormalProof, VerifierError> {
    #[cfg(feature = "lean")]
    {
        imp::generate(statute, cases)
    }
    #[cfg(not(feature = "lean"))]
    {
        let _ = (statute, cases);
        Err(VerifierError::unsupported(
            "Lean 4 proofs are checked by the OxiLean kernel of legalis-formal: enable the cargo \
             feature `lean`",
        ))
    }
}

/// Checks a Lean proof of the consistency of `statute` again.
pub(super) fn validate(
    statute: &Statute,
    proof: &FormalProof,
) -> Result<ProofValidationResult, VerifierError> {
    #[cfg(feature = "lean")]
    {
        imp::validate(statute, proof)
    }
    #[cfg(not(feature = "lean"))]
    {
        let _ = (statute, proof);
        Err(VerifierError::unsupported(
            "Lean 4 proofs are checked by the OxiLean kernel of legalis-formal: enable the cargo \
             feature `lean`",
        ))
    }
}
