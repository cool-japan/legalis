//! Signed evidence of a verification: one canonical digest, one context
//! string per purpose, signatures from legalis-crypto.
//!
//! Every artefact of this crate that claims "this statute was verified with
//! this result" (proofs, attestations, certificates) binds the same thing:
//! the [`evidence_digest`] of the statute and the [`VerificationResult`]. It
//! is the SHA-256 digest, domain [`EVIDENCE_DIGEST_DOMAIN`], of the RFC 8785
//! canonical JSON of
//!
//! ```json
//! {"format": 1, "statute": "<legalis-core statute digest, hex>", "result": <the result as JSON>}
//! ```
//!
//! so any change of any statute field or of the result gives another digest.
//!
//! Signatures are made with [`legalis_crypto::sign`] (hybrid Ed25519 +
//! ML-DSA-65 by default; SLH-DSA where a stateless hash-based scheme is
//! wanted) under a context string from [`contexts`]. Each purpose has its own
//! context, so a signature made for one purpose never verifies for another;
//! a module must not reuse another purpose's context.

#[cfg(feature = "opentimestamps")]
pub mod anchor;
#[cfg(feature = "timestamp")]
pub mod timestamp;

use crate::VerificationResult;
use crate::error::VerifierError;
use legalis_core::Statute;
use legalis_crypto::Digest;
use legalis_crypto::sign::{PublicKey, Signature, SignatureAlgorithm, Signer};

/// The domain of [`evidence_digest`].
pub const EVIDENCE_DIGEST_DOMAIN: &str = "legalis/verifier/evidence-digest/v1";

/// The version of the digest model (the `format` member).
pub const EVIDENCE_FORMAT_VERSION: u32 = 1;

/// The signature context strings of this crate, one per purpose. Never sign
/// two kinds of statement under one context.
pub mod contexts {
    /// A plain signed verification record ([`super::sign_evidence`]).
    pub const VERIFICATION_EVIDENCE: &str = "legalis/verifier/verification-evidence/v1";
    /// `quantum_verification::QuantumResistantProof`.
    pub const QUANTUM_RESISTANT_PROOF: &str = "legalis/verifier/quantum-resistant-proof/v1";
    /// Attestations of `certification_framework`.
    pub const ATTESTATION: &str = "legalis/verifier/attestation/v1";
    /// `ProofCertificate`.
    pub const PROOF_CERTIFICATE: &str = "legalis/verifier/proof-certificate/v1";
    /// Signed results of multi-party verification.
    pub const MULTIPARTY_RESULT: &str = "legalis/verifier/multiparty-result/v1";
    /// Signed distributed-verification results of a worker.
    pub const DISTRIBUTED_RESULT: &str = "legalis/verifier/distributed-result/v1";
}

/// The canonical digest of a statute and a verification result (see the
/// [module documentation](self)).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the statute has no canonical digest
/// (a condition nested beyond the limit) or the result cannot be
/// canonicalised.
pub fn evidence_digest(
    statute: &Statute,
    result: &VerificationResult,
) -> Result<Digest<32>, VerifierError> {
    let statute_digest = legalis_core::digest::statute_digest(statute)?;
    let result_value = serde_json::to_value(result)
        .map_err(|e| VerifierError::invalid_input(format!("verification result: {e}")))?;
    let model = serde_json::json!({
        "format": EVIDENCE_FORMAT_VERSION,
        "statute": statute_digest.to_hex(),
        "result": result_value,
    });
    Ok(legalis_crypto::canonical::canonical_digest(
        EVIDENCE_DIGEST_DOMAIN,
        &model,
    )?)
}

/// A signature over an [`evidence_digest`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignedEvidence {
    /// The context the signature was made under.
    pub context: String,
    /// The signed digest.
    pub digest: Digest<32>,
    /// The signature (algorithm-tagged, names its key id).
    pub signature: Signature,
}

/// Signs the evidence digest of `statute` and `result` under `context`.
///
/// # Errors
///
/// As [`evidence_digest`]; [`VerifierError::Crypto`] when signing fails.
pub fn sign_evidence(
    signer: &dyn Signer,
    context: &str,
    statute: &Statute,
    result: &VerificationResult,
) -> Result<SignedEvidence, VerifierError> {
    let digest = evidence_digest(statute, result)?;
    let signature = signer.sign(context, digest.as_ref())?;
    Ok(SignedEvidence {
        context: context.to_string(),
        digest,
        signature,
    })
}

/// Checks that `signature` was made by `key` under `context` over the
/// evidence digest of exactly this `statute` and `result`.
///
/// # Errors
///
/// [`VerifierError::Crypto`] when the signature does not verify (another
/// key, context, statute or result); as [`evidence_digest`].
pub fn verify_evidence(
    key: &PublicKey,
    context: &str,
    statute: &Statute,
    result: &VerificationResult,
    signature: &Signature,
) -> Result<(), VerifierError> {
    let digest = evidence_digest(statute, result)?;
    key.verify(context, digest.as_ref(), signature)?;
    Ok(())
}

/// The legalis-crypto signature algorithm for a post-quantum scheme named by
/// its common name (`dilithium`, `ml-dsa`, `sphincs+`, `slh-dsa`, ...).
///
/// * ML-DSA (CRYSTALS-Dilithium): the hybrid Ed25519 + ML-DSA-65.
/// * SLH-DSA (SPHINCS+): SLH-DSA-SHA2-128s, the stateless hash-based scheme.
///
/// # Errors
///
/// [`VerifierError::Unsupported`] for broken schemes (Rainbow, SIKE / SIDH:
/// both have practical key-recovery attacks), for key-encapsulation schemes
/// that do not sign (Kyber / ML-KEM, Classic McEliece), for Falcon / FN-DSA
/// (no standardised encoding available to legalis-crypto yet) and for
/// unknown names.
pub fn signature_algorithm_for(name: &str) -> Result<SignatureAlgorithm, VerifierError> {
    let key: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    match key.as_str() {
        "dilithium" | "crystalsdilithium" | "mldsa" | "mldsa65" => {
            Ok(SignatureAlgorithm::Ed25519MlDsa65)
        }
        "mldsa87" => Ok(SignatureAlgorithm::Ed25519MlDsa87),
        "sphincs" | "sphincsplus" | "slhdsa" | "slhdsasha2128s" => {
            Ok(SignatureAlgorithm::SlhDsaSha2_128s)
        }
        "rainbow" => Err(VerifierError::unsupported(
            "Rainbow signatures (broken: practical key recovery, Beullens 2022)",
        )),
        "sike" | "sidh" => Err(VerifierError::unsupported(
            "SIKE (broken: practical key recovery, Castryck-Decru 2022)",
        )),
        "kyber" | "crystalskyber" | "mlkem" | "mceliece" | "classicmceliece" => {
            Err(VerifierError::unsupported(format!(
                "{name} is a key-encapsulation scheme and makes no signatures"
            )))
        }
        "falcon" | "fndsa" => Err(VerifierError::unsupported(
            "Falcon / FN-DSA signatures (FIPS 206 not final; not in legalis-crypto)",
        )),
        _ => Err(VerifierError::unsupported(format!(
            "post-quantum scheme {name:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
    use legalis_crypto::sign::SigningKey;

    fn statute() -> Statute {
        Statute::new("s", "S", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    }

    #[test]
    fn digest_changes_with_statute_and_result() -> Result<(), VerifierError> {
        let base = evidence_digest(&statute(), &VerificationResult::pass())?;
        assert_eq!(
            base,
            evidence_digest(&statute(), &VerificationResult::pass())?
        );
        let mut edited = statute();
        edited.title = "T".to_string();
        assert_ne!(base, evidence_digest(&edited, &VerificationResult::pass())?);
        let warned = VerificationResult::pass().with_warning("w");
        assert_ne!(base, evidence_digest(&statute(), &warned)?);
        Ok(())
    }

    #[test]
    fn signature_binds_context_statute_and_result() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let result = VerificationResult::pass();
        let signed = sign_evidence(&key, contexts::ATTESTATION, &statute(), &result)?;
        let public = key.public_key();
        verify_evidence(
            public,
            contexts::ATTESTATION,
            &statute(),
            &result,
            &signed.signature,
        )?;
        assert!(
            verify_evidence(
                public,
                contexts::PROOF_CERTIFICATE,
                &statute(),
                &result,
                &signed.signature
            )
            .is_err()
        );
        let failed = VerificationResult::fail(Vec::new());
        assert!(
            verify_evidence(
                public,
                contexts::ATTESTATION,
                &statute(),
                &failed,
                &signed.signature
            )
            .is_err()
        );
        let other = SigningKey::generate(SignatureAlgorithm::default())?;
        assert!(
            verify_evidence(
                other.public_key(),
                contexts::ATTESTATION,
                &statute(),
                &result,
                &signed.signature
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn hash_based_scheme_signs_and_broken_schemes_are_refused() -> Result<(), VerifierError> {
        let algorithm = signature_algorithm_for("SPHINCS+")?;
        assert_eq!(algorithm, SignatureAlgorithm::SlhDsaSha2_128s);
        let key = SigningKey::generate(algorithm)?;
        let result = VerificationResult::pass();
        let signed = sign_evidence(&key, contexts::QUANTUM_RESISTANT_PROOF, &statute(), &result)?;
        verify_evidence(
            key.public_key(),
            contexts::QUANTUM_RESISTANT_PROOF,
            &statute(),
            &result,
            &signed.signature,
        )?;
        for broken in ["Rainbow", "SIKE", "Kyber", "McEliece", "Falcon", "nonsense"] {
            assert!(signature_algorithm_for(broken).is_err_and(|e| e.is_unsupported()));
        }
        assert_eq!(
            signature_algorithm_for("Dilithium")?,
            SignatureAlgorithm::Ed25519MlDsa65
        );
        Ok(())
    }

    #[test]
    fn contexts_are_distinct() {
        let all = [
            contexts::VERIFICATION_EVIDENCE,
            contexts::QUANTUM_RESISTANT_PROOF,
            contexts::ATTESTATION,
            contexts::PROOF_CERTIFICATE,
            contexts::MULTIPARTY_RESULT,
            contexts::DISTRIBUTED_RESULT,
        ];
        let set: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(set.len(), all.len());
    }
}
