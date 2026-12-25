//! Attestations under standardised post-quantum signatures.

use crate::autonomous::attestation::{ComplianceAttestation, check_links};
use crate::contexts::ATTESTATION_SIGNATURE_CONTEXT;
use crate::quantum::standard::require_post_quantum;
use crate::{AuditError, AuditResult};
use legalis_crypto::sign::{PublicKeyId, Signature, Signer, Verifier};
use serde::{Deserialize, Serialize};

/// A [`ComplianceAttestation`] with a signature of a `legalis_crypto::sign`
/// key (SLH-DSA, ML-DSA or a hybrid with Ed25519), made by
/// [`crate::autonomous::AttestationEngine::attest_records_signed`].
///
/// The signature covers `attestation_hash`, and so every field except the
/// attestation's own `signature`, which stays empty here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedAttestation {
    attestation: ComplianceAttestation,
    signature: Signature,
}

impl SignedAttestation {
    /// Signs `attestation` with `signer`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a signer whose algorithm is not
    /// post-quantum, and for an attestation that carries a signature of its
    /// own; [`AuditError::TamperDetected`] when its content does not match
    /// its hash; the signer's errors.
    pub fn sign(attestation: ComplianceAttestation, signer: &dyn Signer) -> AuditResult<Self> {
        require_post_quantum(signer.algorithm())?;
        check_content(&attestation)?;
        let signature = signer.sign(
            ATTESTATION_SIGNATURE_CONTEXT,
            attestation.attestation_hash.as_bytes(),
        )?;
        Ok(Self {
            attestation,
            signature,
        })
    }

    /// Verifies that a key `trusted` knows signed exactly this attestation,
    /// and returns the id of that key. `trusted` is one `PublicKey`, or a
    /// `TrustStore` at a point in time (`TrustStore::at`).
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the content does not match its
    /// hash or the signature does not verify; [`AuditError::InvalidRecord`]
    /// for a signature that is not post-quantum and for a key that `trusted`
    /// does not know or no longer accepts.
    pub fn verify_with(&self, trusted: &dyn Verifier) -> AuditResult<PublicKeyId> {
        require_post_quantum(self.signature.algorithm())?;
        check_content(&self.attestation)?;
        Ok(trusted.verify(
            ATTESTATION_SIGNATURE_CONTEXT,
            self.attestation.attestation_hash.as_bytes(),
            &self.signature,
        )?)
    }

    /// The attestation. Verify it first ([`Self::verify_with`]).
    #[must_use]
    pub fn attestation(&self) -> &ComplianceAttestation {
        &self.attestation
    }

    /// The signature.
    #[must_use]
    pub fn signature(&self) -> &Signature {
        &self.signature
    }
}

/// The content matches the hash, and nothing lies outside it.
fn check_content(attestation: &ComplianceAttestation) -> AuditResult<()> {
    if attestation.signature.is_some() {
        return Err(AuditError::InvalidRecord(format!(
            "attestation {} carries a second signature that this one does not cover",
            attestation.id
        )));
    }
    if attestation.try_compute_hash()? != attestation.attestation_hash {
        return Err(AuditError::TamperDetected(format!(
            "attestation {}: the content does not match its hash",
            attestation.id
        )));
    }
    Ok(())
}

/// Verifies a chain of signed attestations from its first one: each is signed
/// by a key `trusted` knows and names its predecessor.
///
/// Attestations missing at the end are not noticed: compare the last hash
/// with [`crate::autonomous::AttestationEngine::last_hash`].
///
/// # Errors
///
/// The errors of [`SignedAttestation::verify_with`];
/// [`AuditError::TamperDetected`] for a broken link.
pub fn verify_signed_attestation_chain(
    chain: &[SignedAttestation],
    trusted: &dyn Verifier,
) -> AuditResult<()> {
    for signed in chain {
        signed.verify_with(trusted)?;
    }
    check_links(chain.iter().map(SignedAttestation::attestation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomous::AttestationEngine;
    use crate::autonomous::AttestationVerdict;
    use chrono::{Duration, Utc};
    use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};

    fn key(algorithm: SignatureAlgorithm) -> SigningKey {
        SigningKey::generate(algorithm).expect("key")
    }

    #[test]
    fn a_chain_signed_with_slh_dsa_verifies_for_the_trusted_key_only() {
        let signer = key(SignatureAlgorithm::SlhDsaSha2_128f);
        let public = signer.public_key();
        let mut engine = AttestationEngine::with_defaults();
        let (now, hour) = (Utc::now(), Duration::hours(1));
        let mut attest = || {
            engine
                .attest_records_signed(&[], now - hour, now, &signer)
                .expect("attest")
        };
        let chain = [attest(), attest()];
        assert_eq!(
            engine.last_hash(),
            Some(chain[1].attestation().attestation_hash.as_str())
        );
        let json = serde_json::to_string(&chain).expect("json");
        let chain: Vec<SignedAttestation> = serde_json::from_str(&json).expect("read");
        verify_signed_attestation_chain(&chain, public).expect("chain");
        assert!(verify_signed_attestation_chain(&chain[1..], public).is_err());

        let other = key(SignatureAlgorithm::SlhDsaSha2_128f);
        assert!(chain[0].verify_with(other.public_key()).is_err());

        // A better verdict, with the hash made to fit.
        let mut forged = chain[0].clone();
        forged.attestation.verdict = AttestationVerdict::Compliant;
        assert!(forged.verify_with(public).is_err());
        forged.attestation.attestation_hash = forged.attestation.try_compute_hash().expect("hash");
        assert!(matches!(
            forged.verify_with(public),
            Err(AuditError::TamperDetected(_))
        ));
    }

    #[test]
    fn an_attestation_that_is_not_signed_does_not_enter_the_chain() {
        let mut engine = AttestationEngine::with_defaults();
        let now = Utc::now();
        let classical = key(SignatureAlgorithm::Ed25519);
        assert!(
            engine
                .attest_records_signed(&[], now, now, &classical)
                .is_err()
        );
        assert_eq!(engine.last_hash(), None);
    }

    #[test]
    fn a_signature_outside_the_signed_content_is_refused() {
        let now = Utc::now();
        let mut own = AttestationEngine::with_defaults()
            .with_signing(1)
            .expect("engine");
        let attestation = own.attest_records(&[], now, now).expect("attest");
        let signer = key(SignatureAlgorithm::MlDsa65);
        assert!(SignedAttestation::sign(attestation.clone(), &signer).is_err());

        let mut plain = attestation.clone();
        plain.signature = None;
        let mut signed = SignedAttestation::sign(plain, &signer).expect("sign");
        signed.verify_with(signer.public_key()).expect("verify");
        signed.attestation.signature = attestation.signature;
        assert!(signed.verify_with(signer.public_key()).is_err());
    }
}
