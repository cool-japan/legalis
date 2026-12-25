//! Signed third-party attestations: the behaviour of
//! [`ThirdPartyAttestation`].
//!
//! An attestation records that an auditor states a compliance finding about
//! an organisation for a framework, at a time, for a validity period. It is
//! evidence only once [`ThirdPartyAttestation::verify_at`] (or
//! [`ThirdPartyAttestation::verify_with_key`]) has checked its signature
//! against a key the relying party trusts; an unsigned attestation proves
//! nothing. The signature binds the auditor's *key*: `auditor_name` is a
//! name the key holder wrote, so relying parties pin the key, not the name.
//!
//! # What is signed
//!
//! The SHA-256 digest, domain [`ATTESTATION_DIGEST_DOMAIN`], of the RFC 8785
//! canonical JSON of
//!
//! ```json
//! {"format": 1, "framework": "...", "attesting_organization": "...",
//!  "auditor_name": "...", "attestation_date": "<RFC 3339>",
//!  "statement": "...", "validity_days": 365}
//! ```
//!
//! The signature is a legalis-crypto signature (hybrid Ed25519 + ML-DSA-65
//! by default) under the context
//! [`contexts::ATTESTATION`], stored
//! in `signature` in its text form (which names the signing key's id).
//! `attestation_id` is [`ATTESTATION_ID_PREFIX`], the framework in upper
//! case and the hex of the signed digest; it is checked too, so it cannot
//! be swapped onto another attestation.

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use legalis_core::clock::Clock;
use legalis_crypto::Digest;
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, Signer, TrustStore};

use super::{CertificationFramework, ThirdPartyAttestation};
use crate::error::VerifierError;
use crate::evidence::contexts;

/// The domain of the digest an attestation signature covers.
pub const ATTESTATION_DIGEST_DOMAIN: &str = "legalis/verifier/attestation-digest/v1";

/// The version of the signed attestation model (its `format` member).
pub const ATTESTATION_FORMAT_VERSION: u32 = 1;

/// The prefix of an [`ThirdPartyAttestation::attestation_id`].
pub const ATTESTATION_ID_PREFIX: &str = "ATT-";

/// The validity period of an attestation, in days.
pub const ATTESTATION_VALIDITY_DAYS: u32 = 365;

/// The statement text of an attestation.
pub(crate) fn statement_text(
    framework: &str,
    organization: &str,
    is_compliant: bool,
    date: &str,
) -> String {
    if is_compliant {
        format!(
            "This is to attest that {organization} has been audited for {framework} compliance and meets all required controls and criteria as of {date}."
        )
    } else {
        format!(
            "This is to attest that {organization} has been audited for {framework} compliance. Non-compliance issues have been identified and documented as of {date}."
        )
    }
}

/// The framework part of an attestation id.
pub(crate) fn framework_tag(framework: &str) -> String {
    framework.to_uppercase().replace(' ', "-")
}

impl CertificationFramework {
    /// Issues a signed attestation: the statement (compliant or not) by
    /// `auditor` about `organization` for `framework`, dated by `clock`,
    /// valid for [`ATTESTATION_VALIDITY_DAYS`] days, signed by `signer`
    /// under [`contexts::ATTESTATION`].
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when signing fails; as
    /// [`legalis_crypto::canonical::canonical_digest`].
    pub fn issue_attestation(
        &self,
        framework: &str,
        organization: &str,
        auditor: &str,
        is_compliant: bool,
        signer: &dyn Signer,
        clock: &dyn Clock,
    ) -> Result<ThirdPartyAttestation, VerifierError> {
        let now = clock.now();
        let date = now.format("%Y-%m-%d").to_string();
        let mut attestation = ThirdPartyAttestation {
            attestation_id: String::new(),
            attesting_organization: organization.to_string(),
            auditor_name: auditor.to_string(),
            attestation_date: now.to_rfc3339(),
            framework: framework.to_string(),
            statement: statement_text(framework, organization, is_compliant, &date),
            signature: String::new(),
            validity_days: ATTESTATION_VALIDITY_DAYS,
        };
        attestation.sign(signer)?;
        Ok(attestation)
    }
}

impl ThirdPartyAttestation {
    /// Whether the attestation carries a signature (not whether it
    /// verifies: use [`ThirdPartyAttestation::verify_at`]).
    #[must_use]
    pub fn is_signed(&self) -> bool {
        !self.signature.is_empty()
    }

    /// Signs the attestation as it stands (every field except the id and
    /// the signature) and sets `attestation_id` and `signature`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when signing fails.
    pub fn sign(&mut self, signer: &dyn Signer) -> Result<(), VerifierError> {
        let digest = self.content_digest()?;
        let signature = signer.sign(contexts::ATTESTATION, digest.as_ref())?;
        self.attestation_id = self.expected_id(&digest);
        self.signature = signature.to_string();
        Ok(())
    }

    /// Verifies the attestation against the auditor keys of `trust` at time
    /// `at`, and returns the key that signed it.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when it is unsigned, its signature or
    /// date does not parse, its id does not match its content, or `at` lies
    /// before the attestation date or after the validity period;
    /// [`VerifierError::Crypto`] when the signature does not verify (another
    /// key, an edited field, another purpose's signature) or the key is not
    /// usable at `at` in `trust`.
    pub fn verify_at(
        &self,
        trust: &TrustStore,
        at: DateTime<Utc>,
    ) -> Result<PublicKeyId, VerifierError> {
        let (digest, signature) = self.prepare_verification(at)?;
        Ok(trust.verify_at(
            SystemTime::from(at),
            contexts::ATTESTATION,
            digest.as_ref(),
            &signature,
        )?)
    }

    /// As [`ThirdPartyAttestation::verify_at`], with one auditor key instead
    /// of a trust store.
    ///
    /// # Errors
    ///
    /// As [`ThirdPartyAttestation::verify_at`].
    pub fn verify_with_key(&self, key: &PublicKey, at: DateTime<Utc>) -> Result<(), VerifierError> {
        let (digest, signature) = self.prepare_verification(at)?;
        key.verify(contexts::ATTESTATION, digest.as_ref(), &signature)?;
        Ok(())
    }

    /// The digest of the signed model.
    pub(crate) fn content_digest(&self) -> Result<Digest<32>, VerifierError> {
        let model = serde_json::json!({
            "format": ATTESTATION_FORMAT_VERSION,
            "framework": self.framework,
            "attesting_organization": self.attesting_organization,
            "auditor_name": self.auditor_name,
            "attestation_date": self.attestation_date,
            "statement": self.statement,
            "validity_days": self.validity_days,
        });
        Ok(legalis_crypto::canonical::canonical_digest(
            ATTESTATION_DIGEST_DOMAIN,
            &model,
        )?)
    }

    fn expected_id(&self, digest: &Digest<32>) -> String {
        format!(
            "{ATTESTATION_ID_PREFIX}{}-{}",
            framework_tag(&self.framework),
            digest.to_hex()
        )
    }

    fn prepare_verification(
        &self,
        at: DateTime<Utc>,
    ) -> Result<(Digest<32>, Signature), VerifierError> {
        if !self.is_signed() {
            return Err(VerifierError::invalid_input(
                "the attestation is not signed",
            ));
        }
        let signature: Signature = self
            .signature
            .parse()
            .map_err(|e| VerifierError::invalid_input(format!("attestation signature: {e}")))?;
        let digest = self.content_digest()?;
        if self.attestation_id != self.expected_id(&digest) {
            return Err(VerifierError::invalid_input(
                "the attestation id does not match the attestation's content",
            ));
        }
        let dated = DateTime::parse_from_rfc3339(&self.attestation_date)
            .map_err(|e| VerifierError::invalid_input(format!("attestation_date: {e}")))?
            .with_timezone(&Utc);
        if at < dated {
            return Err(VerifierError::invalid_input(format!(
                "the attestation is dated {dated}, after the verification time {at}"
            )));
        }
        let expires = dated
            .checked_add_signed(chrono::Duration::days(i64::from(self.validity_days)))
            .ok_or_else(|| VerifierError::invalid_input("validity period out of range"))?;
        if at >= expires {
            return Err(VerifierError::invalid_input(format!(
                "the attestation expired at {expires}"
            )));
        }
        Ok((digest, signature))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certification_framework::CertificationConfig;
    use legalis_core::clock::FixedClock;
    use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, Validity};

    const ISSUED: i64 = 1_780_272_000; // 2026-06-01T00:00:00Z

    fn clock() -> Result<FixedClock, VerifierError> {
        FixedClock::from_unix_seconds(ISSUED).ok_or_else(|| VerifierError::invalid_input("clock"))
    }

    fn at(seconds: i64) -> Result<DateTime<Utc>, VerifierError> {
        DateTime::from_timestamp(seconds, 0).ok_or_else(|| VerifierError::invalid_input("time"))
    }

    fn issued(key: &SigningKey, compliant: bool) -> Result<ThirdPartyAttestation, VerifierError> {
        CertificationFramework::new(CertificationConfig::default()).issue_attestation(
            "ISO 27001",
            "Test Organization",
            "Test Auditor",
            compliant,
            key,
            &clock()?,
        )
    }

    #[test]
    fn issued_attestation_is_signed_dated_and_verifies() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let attestation = issued(&key, true)?;
        assert!(attestation.is_signed());
        assert!(attestation.attestation_id.starts_with("ATT-ISO-27001-"));
        assert_eq!(
            attestation.attestation_id.len(),
            "ATT-ISO-27001-".len() + 64
        );
        assert_eq!(attestation.attestation_date, "2026-06-01T00:00:00+00:00");
        assert!(
            attestation
                .statement
                .contains("meets all required controls")
        );
        assert!(attestation.statement.contains("as of 2026-06-01"));
        // The text form of a signature names the key, not the auditor and
        // not a time stamp (0.1.6: "SIG-TEST-AUDITOR-<unix time>").
        assert!(!attestation.signature.starts_with("SIG-"));
        let when = at(ISSUED + 86_400)?;
        attestation.verify_with_key(key.public_key(), when)?;
        let mut trust = TrustStore::new();
        trust.insert(key.public_key().clone(), Validity::unbounded())?;
        assert_eq!(
            attestation.verify_at(&trust, when)?,
            key.public_key().key_id()
        );
        let failing = issued(&key, false)?;
        assert!(failing.statement.contains("Non-compliance issues"));
        failing.verify_with_key(key.public_key(), when)?;
        Ok(())
    }

    #[test]
    fn tampered_foreign_expired_and_unsigned_attestations_are_rejected() -> Result<(), VerifierError>
    {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        let attestation = issued(&key, false)?;
        let when = at(ISSUED + 60)?;

        let mut altered = attestation.clone();
        altered.statement = statement_text("ISO 27001", "Test Organization", true, "2026-06-01");
        assert!(altered.verify_with_key(key.public_key(), when).is_err());

        let edits: [fn(&mut ThirdPartyAttestation); 6] = [
            |a: &mut ThirdPartyAttestation| a.auditor_name = "Other Auditor".to_string(),
            |a: &mut ThirdPartyAttestation| a.attesting_organization = "Other".to_string(),
            |a: &mut ThirdPartyAttestation| a.framework = "SOC 2".to_string(),
            |a: &mut ThirdPartyAttestation| a.validity_days = 3650,
            |a: &mut ThirdPartyAttestation| {
                a.attestation_date = "2027-06-01T00:00:00+00:00".to_string()
            },
            |a: &mut ThirdPartyAttestation| a.attestation_id = "ATT-ISO-27001-0".to_string(),
        ];
        for edit in edits {
            let mut altered = attestation.clone();
            edit(&mut altered);
            assert!(altered.verify_with_key(key.public_key(), when).is_err());
        }

        // Another key; an empty trust store.
        let other = SigningKey::generate(SignatureAlgorithm::default())?;
        assert!(
            attestation
                .verify_with_key(other.public_key(), when)
                .is_err()
        );
        assert!(attestation.verify_at(&TrustStore::new(), when).is_err());

        // A signature over the same digest made for another purpose.
        let digest = attestation.content_digest()?;
        let mut foreign = attestation.clone();
        foreign.signature = key
            .sign(contexts::PROOF_CERTIFICATE, digest.as_ref())?
            .to_string();
        assert!(foreign.verify_with_key(key.public_key(), when).is_err());

        // Unsigned, garbage, before the date and after the validity period.
        let mut unsigned = attestation.clone();
        unsigned.signature = String::new();
        assert!(unsigned.verify_with_key(key.public_key(), when).is_err());
        let mut garbage = attestation.clone();
        garbage.signature = "SIG-TEST-AUDITOR-1780272000".to_string();
        assert!(garbage.verify_with_key(key.public_key(), when).is_err());
        assert!(
            attestation
                .verify_with_key(key.public_key(), at(ISSUED - 1)?)
                .is_err()
        );
        let expiry = ISSUED + i64::from(ATTESTATION_VALIDITY_DAYS) * 86_400;
        assert!(
            attestation
                .verify_with_key(key.public_key(), at(expiry - 1)?)
                .is_ok()
        );
        assert!(
            attestation
                .verify_with_key(key.public_key(), at(expiry)?)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn slh_dsa_auditor_keys_work_too() -> Result<(), VerifierError> {
        let key = SigningKey::generate(SignatureAlgorithm::SlhDsaSha2_128s)?;
        let attestation = issued(&key, true)?;
        attestation.verify_with_key(key.public_key(), at(ISSUED + 1)?)?;
        Ok(())
    }
}
