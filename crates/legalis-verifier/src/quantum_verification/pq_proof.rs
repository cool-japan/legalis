//! Post-quantum signatures over a statute: the real form of
//! [`QuantumResistantProof`].
//!
//! A proof is a signature made with [`legalis_crypto::sign`] under the
//! context [`contexts::QUANTUM_RESISTANT_PROOF`] over the canonical digest
//! (RFC 8785 JSON, SHA-256, domain [`QUANTUM_RESISTANT_PROOF_DIGEST_DOMAIN`])
//! of
//!
//! ```json
//! {"format": 1, "statute": "<legalis-core statute digest, hex>",
//!  "statute_id": "...", "algorithm": "Dilithium" | "SPHINCS",
//!  "signature_algorithm": "<legalis-crypto algorithm name>",
//!  "security_level": 192, "timestamp": <unix seconds>}
//! ```
//!
//! so any change of any statute field, of the id, the algorithm, the level
//! or the time gives another digest. `Dilithium` means ML-DSA (FIPS 204,
//! alone or in the hybrid with Ed25519), `SPHINCS` means SLH-DSA (FIPS
//! 205). The security level is the NIST category of the post-quantum
//! component in bits (ML-DSA-65: 192, ML-DSA-87: 256, SLH-DSA-*-128/192/256:
//! 128/192/256), derived from the key, never taken from the caller. Kyber and
//! Classic McEliece are key-encapsulation schemes and sign nothing; Rainbow
//! and SIKE are broken; all four are refused with
//! [`VerifierError::Unsupported`].
//!
//! A proof verifies only against a public key the verifier trusts
//! ([`QuantumResistantProof::verify_with_key`]); the key bytes inside the
//! proof must be that key, but they are never trusted on their own.

use super::{PostQuantumAlgorithm, ProofMetadata, QuantumResistantProof};
use crate::error::VerifierError;
use crate::evidence::{contexts, signature_algorithm_for};
use legalis_core::Statute;
use legalis_core::clock::Clock;
use legalis_crypto::Digest;
use legalis_crypto::sign::{PublicKey, Signature, SignatureAlgorithm, Signer};

/// The digest domain of a quantum-resistant proof.
pub const QUANTUM_RESISTANT_PROOF_DIGEST_DOMAIN: &str =
    "legalis/verifier/quantum-resistant-proof-digest/v1";

/// The version of the signed model (the `format` member); a signed proof
/// lists `format:1` in its metadata properties.
pub const QUANTUM_RESISTANT_PROOF_FORMAT_VERSION: u32 = 1;

const FORMAT_PROPERTY: &str = "format:1";

/// The proof family and the post-quantum security level of a signature
/// algorithm, or `None` when it is not post-quantum.
#[must_use]
pub fn post_quantum_family(algorithm: SignatureAlgorithm) -> Option<(PostQuantumAlgorithm, usize)> {
    use SignatureAlgorithm as S;
    match algorithm {
        S::MlDsa65 | S::Ed25519MlDsa65 => Some((PostQuantumAlgorithm::Dilithium, 192)),
        S::MlDsa87 | S::Ed25519MlDsa87 => Some((PostQuantumAlgorithm::Dilithium, 256)),
        S::SlhDsaSha2_128s | S::SlhDsaSha2_128f | S::SlhDsaShake128s | S::SlhDsaShake128f => {
            Some((PostQuantumAlgorithm::SPHINCS, 128))
        }
        S::SlhDsaSha2_192s | S::SlhDsaSha2_192f | S::SlhDsaShake192s | S::SlhDsaShake192f => {
            Some((PostQuantumAlgorithm::SPHINCS, 192))
        }
        S::SlhDsaSha2_256s | S::SlhDsaSha2_256f | S::SlhDsaShake256s | S::SlhDsaShake256f => {
            Some((PostQuantumAlgorithm::SPHINCS, 256))
        }
        _ => None,
    }
}

fn algorithm_name(algorithm: SignatureAlgorithm) -> Result<String, VerifierError> {
    match serde_json::to_value(algorithm) {
        Ok(serde_json::Value::String(name)) => Ok(name),
        _ => Err(VerifierError::invalid_input(format!(
            "signature algorithm {algorithm:?} has no name"
        ))),
    }
}

fn proof_digest(
    statute: &Statute,
    algorithm: PostQuantumAlgorithm,
    signature_algorithm: SignatureAlgorithm,
    security_level: usize,
    timestamp: u64,
) -> Result<Digest<32>, VerifierError> {
    let statute_digest = legalis_core::digest::statute_digest(statute)?;
    let model = serde_json::json!({
        "format": QUANTUM_RESISTANT_PROOF_FORMAT_VERSION,
        "statute": statute_digest.to_hex(),
        "statute_id": statute.id,
        "algorithm": format!("{algorithm:?}"),
        "signature_algorithm": algorithm_name(signature_algorithm)?,
        "security_level": security_level,
        "timestamp": timestamp,
    });
    Ok(legalis_crypto::canonical::canonical_digest(
        QUANTUM_RESISTANT_PROOF_DIGEST_DOMAIN,
        &model,
    )?)
}

impl QuantumResistantProof {
    /// Signs `statute` with `signer` (see the module documentation), at
    /// the time `clock` reports.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] for Kyber, McEliece, Rainbow and SIKE
    /// and for a signer whose algorithm is not post-quantum;
    /// [`VerifierError::InvalidInput`] when the signer's family is not
    /// `algorithm`, the clock is before 1970, or the statute has no
    /// canonical digest; [`VerifierError::Crypto`] when signing fails.
    pub fn try_sign(
        statute: &Statute,
        algorithm: PostQuantumAlgorithm,
        signer: &dyn Signer,
        clock: &dyn Clock,
    ) -> Result<Self, VerifierError> {
        signature_algorithm_for(&format!("{algorithm:?}"))?;
        let signature_algorithm = signer.algorithm();
        let Some((family, security_level)) = post_quantum_family(signature_algorithm) else {
            return Err(VerifierError::unsupported(format!(
                "signature algorithm {signature_algorithm:?} is not post-quantum"
            )));
        };
        if family != algorithm {
            return Err(VerifierError::invalid_input(format!(
                "the signer makes {family:?} signatures ({signature_algorithm:?}), not {algorithm:?}"
            )));
        }
        let timestamp = u64::try_from(clock.unix_seconds())
            .map_err(|_| VerifierError::invalid_input("the clock is before 1970"))?;
        let digest = proof_digest(
            statute,
            algorithm,
            signature_algorithm,
            security_level,
            timestamp,
        )?;
        let signature = signer.sign(contexts::QUANTUM_RESISTANT_PROOF, digest.as_ref())?;
        let public_key = signer.public_key()?;
        Ok(Self {
            algorithm,
            proof_data: signature.to_bytes(),
            public_key: public_key.to_bytes(),
            security_level,
            metadata: ProofMetadata {
                statute_id: statute.id.clone(),
                timestamp,
                properties: vec![
                    FORMAT_PROPERTY.to_string(),
                    format!(
                        "signature-algorithm:{}",
                        algorithm_name(signature_algorithm)?
                    ),
                ],
            },
        })
    }

    /// Checks that this proof is a signature by `trusted` over exactly
    /// `statute` and the proof's own algorithm, level and time.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when the proof is unsigned (0.1.6 proofs
    /// were placeholder bytes and never verify), names another statute or
    /// key, its algorithm or level does not match its signature, or the
    /// signature does not verify; [`VerifierError::InvalidInput`] when the
    /// statute has no canonical digest.
    pub fn verify_with_key(
        &self,
        statute: &Statute,
        trusted: &PublicKey,
    ) -> Result<(), VerifierError> {
        if !self
            .metadata
            .properties
            .iter()
            .any(|p| p == FORMAT_PROPERTY)
        {
            return Err(VerifierError::Crypto(
                "not a signed proof (no format:1 marker)".to_string(),
            ));
        }
        if self.metadata.statute_id != statute.id {
            return Err(VerifierError::Crypto(format!(
                "the proof is for statute {:?}, not {:?}",
                self.metadata.statute_id, statute.id
            )));
        }
        let signature = Signature::from_bytes(&self.proof_data)?;
        let embedded = PublicKey::from_bytes(&self.public_key)?;
        if embedded.to_bytes() != trusted.to_bytes() {
            return Err(VerifierError::Crypto(
                "the proof names another key than the trusted one".to_string(),
            ));
        }
        let signature_algorithm = signature.algorithm();
        match post_quantum_family(signature_algorithm) {
            Some((family, level)) if family == self.algorithm && level == self.security_level => {}
            _ => {
                return Err(VerifierError::Crypto(format!(
                    "the signature algorithm {signature_algorithm:?} does not match {:?} at {} bits",
                    self.algorithm, self.security_level
                )));
            }
        }
        let digest = proof_digest(
            statute,
            self.algorithm,
            signature_algorithm,
            self.security_level,
            self.metadata.timestamp,
        )?;
        trusted.verify(
            contexts::QUANTUM_RESISTANT_PROOF,
            digest.as_ref(),
            &signature,
        )?;
        Ok(())
    }
}
