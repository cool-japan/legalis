//! Signed proof certificates: the behaviour of [`ProofCertificate`].
//!
//! A certificate records *who* (the issuer's key) states *what* (a claim
//! about a statute, backed by the recorded proof steps and the method that
//! produced them) *when* (the issuance time and a validity period). It is
//! evidence only once [`ProofCertificate::verify_at`] (or
//! [`ProofCertificate::verify_with_key`]) has checked its signature against
//! a key the relying party trusts; an unsigned certificate proves nothing.
//!
//! # What is signed
//!
//! The SHA-256 digest, domain [`PROOF_CERTIFICATE_DIGEST_DOMAIN`], of the
//! RFC 8785 canonical JSON of
//!
//! ```json
//! {"format": 1, "statute_id": "...", "statute_digest": "<hex>",
//!  "claim": "...", "proof_method": "...", "proof": <the proof as JSON>,
//!  "issuer": "...", "issued_at": "...", "valid_for_days": 365}
//! ```
//!
//! `statute_digest` is legalis-core's canonical [`statute_digest`] of the
//! statute the certificate is about, so a certificate verifies only for
//! exactly that statute text. The signature is a legalis-crypto signature
//! (hybrid Ed25519 + ML-DSA-65 by default) under the context
//! [`contexts::PROOF_CERTIFICATE`], stored base64url-encoded in
//! `signature`. `certificate_id` is `CERT-` followed by the hex of the
//! signed digest; it is checked too, so it cannot be swapped.
//!
//! [`statute_digest`]: legalis_core::digest::statute_digest
//! [`contexts::PROOF_CERTIFICATE`]: crate::evidence::contexts::PROOF_CERTIFICATE

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::Digest;
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, Signer, TrustStore};

use crate::error::VerifierError;
use crate::evidence::contexts;
use crate::{ProofCertificate, VerificationProof};

/// The domain of the digest a [`ProofCertificate`] signature covers.
pub const PROOF_CERTIFICATE_DIGEST_DOMAIN: &str = "legalis/verifier/proof-certificate-digest/v1";

/// The version of the signed certificate model (its `format` member).
pub const PROOF_CERTIFICATE_FORMAT_VERSION: u32 = 1;

/// The `proof_method` that [`ProofCertificate::new`] records: it is not
/// told which method produced the proof.
pub const UNSPECIFIED_PROOF_METHOD: &str = "unspecified";

/// The prefix of a [`ProofCertificate::certificate_id`].
pub const CERTIFICATE_ID_PREFIX: &str = "CERT-";

/// The validity period [`ProofCertificate::new`] and
/// [`ProofCertificate::new_at`] give a certificate, in days.
pub const DEFAULT_VALIDITY_DAYS: u32 = 365;

impl ProofCertificate {
    /// Creates an unsigned certificate issued now (system clock), with the
    /// method [`UNSPECIFIED_PROOF_METHOD`].
    ///
    /// Use [`ProofCertificate::issue`] for a signed certificate, or
    /// [`ProofCertificate::new_at`] to name the method and the clock.
    pub fn new(
        statute_id: impl Into<String>,
        claim: impl Into<String>,
        proof: VerificationProof,
    ) -> Self {
        Self::new_at(
            statute_id,
            claim,
            proof,
            UNSPECIFIED_PROOF_METHOD,
            &SystemClock,
        )
    }

    /// Creates an unsigned certificate issued at `clock.now()`, recording
    /// `proof_method` (the back end that produced `proof`).
    ///
    /// `certificate_id` is derived from the certificate's content without a
    /// statute digest; signing ([`ProofCertificate::sign`]) replaces it with
    /// the id of the signed content.
    pub fn new_at(
        statute_id: impl Into<String>,
        claim: impl Into<String>,
        proof: VerificationProof,
        proof_method: impl Into<String>,
        clock: &dyn Clock,
    ) -> Self {
        let mut certificate = Self {
            certificate_id: String::new(),
            statute_id: statute_id.into(),
            claim: claim.into(),
            proof_method: proof_method.into(),
            proof,
            issuer: "Legalis Verifier".to_string(),
            issued_at: clock.now().to_rfc3339(),
            valid_for_days: Some(DEFAULT_VALIDITY_DAYS),
            signature: None,
        };
        certificate.certificate_id = match certificate.content_digest(None) {
            Ok(digest) => format!("{CERTIFICATE_ID_PREFIX}{}", digest.to_hex()),
            // The proof could not be canonicalised (it holds a float that
            // JSON cannot carry): the certificate has no content id.
            Err(_) => String::new(),
        };
        certificate
    }

    /// Issues a signed certificate for `statute`: issued by `issuer` at
    /// `clock.now()`, recording `proof_method`, signed by `signer`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the proof is not complete or is
    /// about another statute; as [`ProofCertificate::sign`].
    pub fn issue(
        statute: &Statute,
        claim: impl Into<String>,
        proof: VerificationProof,
        proof_method: impl Into<String>,
        issuer: impl Into<String>,
        signer: &dyn Signer,
        clock: &dyn Clock,
    ) -> Result<Self, VerifierError> {
        let mut certificate = Self::new_at(statute.id.clone(), claim, proof, proof_method, clock);
        certificate.issuer = issuer.into();
        certificate.sign(statute, signer)?;
        Ok(certificate)
    }

    /// Signs the certificate for `statute` (see the [module
    /// documentation](crate::proof_certificate)) and sets `certificate_id`
    /// to the id of the signed content. Any earlier signature is replaced.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the proof is not complete, when
    /// `statute_id` or the proof's statute differs from `statute.id`, or
    /// when the content cannot be canonicalised; [`VerifierError::Crypto`]
    /// when signing fails.
    pub fn sign(&mut self, statute: &Statute, signer: &dyn Signer) -> Result<(), VerifierError> {
        self.check_subject(statute)?;
        let digest = self.content_digest(Some(statute))?;
        let signature = signer.sign(contexts::PROOF_CERTIFICATE, digest.as_ref())?;
        self.certificate_id = format!("{CERTIFICATE_ID_PREFIX}{}", digest.to_hex());
        self.signature = Some(signature.to_string());
        Ok(())
    }

    /// Verifies the certificate for `statute` against the issuer keys of
    /// `trust` at time `at`, and returns the key that signed it.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the certificate is unsigned, its
    /// signature or issuance time does not parse, its id does not match its
    /// content, its proof is incomplete or about another statute, or `at`
    /// lies before the issuance or after the validity period;
    /// [`VerifierError::Crypto`] when the signature does not verify (another
    /// key, an edited field, another statute) or the key is not usable at
    /// `at` in `trust`.
    pub fn verify_at(
        &self,
        statute: &Statute,
        trust: &TrustStore,
        at: DateTime<Utc>,
    ) -> Result<PublicKeyId, VerifierError> {
        let (digest, signature) = self.prepare_verification(statute, at)?;
        Ok(trust.verify_at(
            SystemTime::from(at),
            contexts::PROOF_CERTIFICATE,
            digest.as_ref(),
            &signature,
        )?)
    }

    /// As [`ProofCertificate::verify_at`], with one issuer key instead of a
    /// trust store.
    ///
    /// # Errors
    ///
    /// As [`ProofCertificate::verify_at`].
    pub fn verify_with_key(
        &self,
        statute: &Statute,
        key: &PublicKey,
        at: DateTime<Utc>,
    ) -> Result<(), VerifierError> {
        let (digest, signature) = self.prepare_verification(statute, at)?;
        key.verify(contexts::PROOF_CERTIFICATE, digest.as_ref(), &signature)?;
        Ok(())
    }

    /// Exports certificate to JSON
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Exports the certificate in a human-readable form. The text states
    /// whether the certificate is signed; it does not verify the signature
    /// (use [`ProofCertificate::verify_at`]).
    pub fn to_human_readable(&self) -> String {
        let mut output = String::new();
        output.push_str("PROOF CERTIFICATE\n");
        output.push_str("=================\n\n");
        output.push_str(&format!("Certificate ID: {}\n", self.certificate_id));
        output.push_str(&format!("Statute: {}\n", self.statute_id));
        output.push_str(&format!("Claim: {}\n", self.claim));
        output.push_str(&format!("Proof Method: {}\n", self.proof_method));
        output.push_str(&format!("Issued By: {}\n", self.issuer));
        output.push_str(&format!("Issued At: {}\n", self.issued_at));
        if let Some(days) = self.valid_for_days {
            output.push_str(&format!("Valid For: {} days\n", days));
        }
        let signature_line = match self.signature.as_deref().map(str::parse::<Signature>) {
            None => "none (unsigned: this certificate is not evidence)".to_string(),
            Some(Ok(signature)) => format!(
                "present, by key {} (not checked by this report)",
                signature.key_id()
            ),
            Some(Err(_)) => "present but malformed (does not verify)".to_string(),
        };
        output.push_str(&format!("Signature: {signature_line}\n"));
        output.push_str(&format!(
            "\nProof Status: {}\n",
            if self.proof.is_complete {
                "Complete"
            } else {
                "Incomplete"
            }
        ));
        output.push_str(&format!("Proof Steps: {}\n\n", self.proof.steps.len()));
        output.push_str(&self.proof.to_human_readable());
        output.push_str(
            "\nThis certificate records a claim, the proof steps and the method as issued.\n\
             It is evidence only after its signature has been verified against a trusted\n\
             issuer key for the statute it names (ProofCertificate::verify_at).\n",
        );
        output
    }

    /// The digest of the signed model; `statute` adds its canonical digest
    /// (`null` without one).
    pub(crate) fn content_digest(
        &self,
        statute: Option<&Statute>,
    ) -> Result<Digest<32>, VerifierError> {
        let statute_digest = match statute {
            Some(statute) => {
                serde_json::Value::String(legalis_core::digest::statute_digest(statute)?.to_hex())
            }
            None => serde_json::Value::Null,
        };
        let proof = serde_json::to_value(&self.proof)
            .map_err(|e| VerifierError::invalid_input(format!("proof: {e}")))?;
        let model = serde_json::json!({
            "format": PROOF_CERTIFICATE_FORMAT_VERSION,
            "statute_id": self.statute_id,
            "statute_digest": statute_digest,
            "claim": self.claim,
            "proof_method": self.proof_method,
            "proof": proof,
            "issuer": self.issuer,
            "issued_at": self.issued_at,
            "valid_for_days": self.valid_for_days,
        });
        Ok(legalis_crypto::canonical::canonical_digest(
            PROOF_CERTIFICATE_DIGEST_DOMAIN,
            &model,
        )?)
    }

    fn check_subject(&self, statute: &Statute) -> Result<(), VerifierError> {
        if !self.proof.is_complete {
            return Err(VerifierError::invalid_input(
                "the proof of the certificate is not complete",
            ));
        }
        if self.statute_id != statute.id || self.proof.statute_id != statute.id {
            return Err(VerifierError::invalid_input(format!(
                "the certificate (statute {:?}, proof for {:?}) is not about statute {:?}",
                self.statute_id, self.proof.statute_id, statute.id
            )));
        }
        Ok(())
    }

    fn prepare_verification(
        &self,
        statute: &Statute,
        at: DateTime<Utc>,
    ) -> Result<(Digest<32>, Signature), VerifierError> {
        let text = self
            .signature
            .as_deref()
            .ok_or_else(|| VerifierError::invalid_input("the certificate is not signed"))?;
        let signature: Signature = text
            .parse()
            .map_err(|e| VerifierError::invalid_input(format!("certificate signature: {e}")))?;
        self.check_subject(statute)?;
        let digest = self.content_digest(Some(statute))?;
        if self.certificate_id != format!("{CERTIFICATE_ID_PREFIX}{}", digest.to_hex()) {
            return Err(VerifierError::invalid_input(
                "the certificate id does not match the certificate's content",
            ));
        }
        let issued_at = DateTime::parse_from_rfc3339(&self.issued_at)
            .map_err(|e| VerifierError::invalid_input(format!("issued_at: {e}")))?
            .with_timezone(&Utc);
        if at < issued_at {
            return Err(VerifierError::invalid_input(format!(
                "the certificate was issued at {issued_at}, after the verification time {at}"
            )));
        }
        if let Some(days) = self.valid_for_days {
            let expires = issued_at
                .checked_add_signed(chrono::Duration::days(i64::from(days)))
                .ok_or_else(|| VerifierError::invalid_input("validity period out of range"))?;
            if at >= expires {
                return Err(VerifierError::invalid_input(format!(
                    "the certificate expired at {expires}"
                )));
            }
        }
        Ok((digest, signature))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProofStep, ProofStepType};
    use legalis_core::clock::FixedClock;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
    use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, Validity};

    fn statute() -> Statute {
        Statute::new("s-1", "Benefit", Effect::new(EffectType::Grant, "benefit"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    }

    fn clock() -> Result<FixedClock, VerifierError> {
        // 2026-06-01T00:00:00Z
        FixedClock::from_unix_seconds(1_780_272_000)
            .ok_or_else(|| VerifierError::invalid_input("clock"))
    }

    fn proof() -> VerificationProof {
        let mut proof = VerificationProof::new("s-1", "statute is satisfiable");
        proof.generated_at = "2026-06-01T00:00:00+00:00".to_string();
        proof.add_step(ProofStep {
            step_number: 1,
            step_type: ProofStepType::Premise,
            description: "age >= 18 holds for age 18".to_string(),
            formula: "age >= 18".to_string(),
            justification: "witness age = 18".to_string(),
            depends_on: Vec::new(),
        });
        proof.complete()
    }

    fn at(seconds: i64) -> Result<DateTime<Utc>, VerifierError> {
        DateTime::from_timestamp(seconds, 0).ok_or_else(|| VerifierError::invalid_input("time"))
    }

    fn issued(key: &SigningKey) -> Result<ProofCertificate, VerifierError> {
        ProofCertificate::issue(
            &statute(),
            "statute is satisfiable",
            proof(),
            "witness replay through legalis_core::formal::eval",
            "Test Registry",
            key,
            &clock()?,
        )
    }

    #[test]
    fn new_no_longer_claims_smt_or_reads_a_hash_of_the_time() -> Result<(), VerifierError> {
        let certificate = ProofCertificate::new("s-1", "claim", proof());
        assert_eq!(certificate.proof_method, UNSPECIFIED_PROOF_METHOD);
        assert!(certificate.signature.is_none());
        // Content id: the same content gives the same id.
        let a = ProofCertificate::new_at("s-1", "claim", proof(), "m", &clock()?);
        let b = ProofCertificate::new_at("s-1", "claim", proof(), "m", &clock()?);
        assert_eq!(a.certificate_id, b.certificate_id);
        assert!(a.certificate_id.starts_with(CERTIFICATE_ID_PREFIX));
        assert_eq!(a.certificate_id.len(), CERTIFICATE_ID_PREFIX.len() + 64);
        let c = ProofCertificate::new_at("s-1", "other claim", proof(), "m", &clock()?);
        assert_ne!(a.certificate_id, c.certificate_id);
        assert_eq!(a.issued_at, "2026-06-01T00:00:00+00:00");
        Ok(())
    }

    #[test]
    fn signed_certificate_verifies_and_every_alteration_is_rejected() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let certificate = issued(&key)?;
        assert!(certificate.signature.is_some());
        let mut trust = TrustStore::new();
        trust.insert(key.public_key().clone(), Validity::unbounded())?;
        let when = at(1_780_272_000 + 86_400)?;
        assert_eq!(
            certificate.verify_at(&statute(), &trust, when)?,
            key.public_key().key_id()
        );
        certificate.verify_with_key(&statute(), key.public_key(), when)?;

        let mut altered = certificate.clone();
        altered.claim = "statute is constitutional".to_string();
        assert!(altered.verify_at(&statute(), &trust, when).is_err());

        let mut altered = certificate.clone();
        altered.proof_method = "kernel-checked".to_string();
        assert!(altered.verify_at(&statute(), &trust, when).is_err());

        let mut altered = certificate.clone();
        altered.valid_for_days = None;
        assert!(altered.verify_at(&statute(), &trust, when).is_err());

        let mut altered = certificate.clone();
        altered.certificate_id = "CERT-0000".to_string();
        assert!(altered.verify_at(&statute(), &trust, when).is_err());

        let mut altered = certificate.clone();
        altered.proof.steps[0].formula = "age >= 0".to_string();
        assert!(altered.verify_at(&statute(), &trust, when).is_err());

        // Another statute text with the same id.
        let mut edited = statute();
        edited.title = "Other".to_string();
        assert!(certificate.verify_at(&edited, &trust, when).is_err());

        // Another key.
        let other = SigningKey::generate(SignatureAlgorithm::default())?;
        assert!(
            certificate
                .verify_with_key(&statute(), other.public_key(), when)
                .is_err()
        );
        let empty = TrustStore::new();
        assert!(certificate.verify_at(&statute(), &empty, when).is_err());

        // Unsigned.
        let mut unsigned = certificate.clone();
        unsigned.signature = None;
        assert!(unsigned.verify_at(&statute(), &trust, when).is_err());

        // Before issuance and after expiry.
        assert!(
            certificate
                .verify_at(&statute(), &trust, at(1_780_271_999)?)
                .is_err()
        );
        let expiry = 1_780_272_000 + i64::from(DEFAULT_VALIDITY_DAYS) * 86_400;
        assert!(
            certificate
                .verify_at(&statute(), &trust, at(expiry - 1)?)
                .is_ok()
        );
        assert!(
            certificate
                .verify_at(&statute(), &trust, at(expiry)?)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_signature_of_another_purpose_does_not_verify() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let mut certificate = issued(&key)?;
        let digest = certificate.content_digest(Some(&statute()))?;
        let foreign = key.sign(contexts::ATTESTATION, digest.as_ref())?;
        certificate.signature = Some(foreign.to_string());
        let when = at(1_780_272_000 + 60)?;
        assert!(
            certificate
                .verify_with_key(&statute(), key.public_key(), when)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn incomplete_or_foreign_proofs_are_not_certified() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let incomplete = VerificationProof::new("s-1", "claim");
        assert!(
            ProofCertificate::issue(&statute(), "c", incomplete, "m", "i", &key, &clock()?)
                .is_err()
        );
        let mut foreign = proof();
        foreign.statute_id = "s-2".to_string();
        assert!(
            ProofCertificate::issue(&statute(), "c", foreign, "m", "i", &key, &clock()?).is_err()
        );
        Ok(())
    }

    #[test]
    fn report_states_the_signature_and_claims_no_theorem_proving() -> Result<(), VerifierError> {
        let unsigned = ProofCertificate::new_at("s-1", "claim", proof(), "m", &clock()?);
        let text = unsigned.to_human_readable();
        assert!(text.contains("Signature: none"));
        assert!(!text.contains("formally"));
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let signed = issued(&key)?.to_human_readable();
        assert!(signed.contains(&key.public_key().key_id().to_string()));
        Ok(())
    }
}
