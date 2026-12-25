//! RFC 3161 time-stamps of evidence digests (feature `timestamp`).
//!
//! A time-stamp is evidence that an [`evidence_digest`](super::evidence_digest)
//! existed at the time the time-stamping authority (TSA) states. The token is
//! obtained and checked with [`legalis_net::tsa`]: CMS signature, signed
//! attributes, the signer's time-stamping purpose and its certificate path to
//! a trust anchor the caller configured in the [`TimeStampVerifier`], valid at
//! the token's `genTime`.
//!
//! Revocation of the TSA's certificates is never implied: the caller chooses
//! a [`RevocationCheck`], and [`VerifiedTime::revocation`] reports what was
//! established for each certificate of the path
//! ([`RevocationStatus::NotChecked`] when the caller chose not to check).
//!
//! A signing time claimed by a signer (in a signature or a record) is not
//! evidence of time; only a verified token is.

use super::Digest;
use crate::error::VerifierError;
use legalis_net::tsa::{
    HashAlgorithm, MessageImprint, TimeStampToken, TimeStampVerifier, TsaClient,
};
use legalis_net::x509::{Certificate, PathValidator, RevocationStatus, ValidationPolicy};
use std::time::SystemTime;

/// An evidence digest with its RFC 3161 token.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimestampedEvidence {
    /// The time-stamped digest (the token's message imprint, SHA-256).
    pub digest: Digest<32>,
    /// The `TimeStampToken` (DER), the form to store.
    pub token_der: Vec<u8>,
}

/// How the revocation of the TSA's certificates is checked.
#[non_exhaustive]
pub enum RevocationCheck {
    /// Nothing beyond what the [`TimeStampVerifier`] checks at `genTime`
    /// under its own revocation policy; every certificate reports
    /// [`RevocationStatus::NotChecked`] when it has none.
    NotChecked,
    /// Checked with the CRLs supplied to `validator` (no network access),
    /// under `policy` (its purpose should be time stamping and its
    /// revocation policy says whether a missing CRL fails), at `at`.
    Crls {
        /// A validator with the trust anchors and CRLs.
        validator: Box<PathValidator>,
        /// The validation policy.
        policy: Box<ValidationPolicy>,
        /// The validation time.
        at: SystemTime,
    },
}

/// What a verified token establishes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedTime {
    /// The time the TSA states (`genTime`).
    pub gen_time: SystemTime,
    /// The TSA policy OID.
    pub policy: String,
    /// The revocation status of each certificate of the TSA's path, from the
    /// signer up ([`RevocationStatus::NotChecked`] when not checked).
    pub revocation: Vec<RevocationStatus>,
}

fn imprint_of(digest: &Digest<32>) -> Result<MessageImprint, VerifierError> {
    Ok(MessageImprint::from_digest(
        HashAlgorithm::Sha256,
        digest.as_ref(),
    )?)
}

/// Obtains a time-stamp for `digest` from the TSA behind `client` (whose own
/// verifier checks the token before it is returned).
///
/// # Errors
///
/// [`VerifierError::Network`] for every failure of the request or of the
/// token's verification.
pub async fn timestamp_evidence(
    client: &TsaClient,
    digest: &Digest<32>,
) -> Result<TimestampedEvidence, VerifierError> {
    let token = client.timestamp_imprint(imprint_of(digest)?).await?;
    Ok(TimestampedEvidence {
        digest: *digest,
        token_der: token.into_der(),
    })
}

/// Verifies a stored time-stamp against the digest it must cover.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the stored digest is not `expected`;
/// [`VerifierError::Network`] when the token does not parse or verify (wrong
/// imprint, signature, purpose, path, revocation).
pub fn verify_timestamped_evidence(
    evidence: &TimestampedEvidence,
    expected: &Digest<32>,
    verifier: &TimeStampVerifier,
    revocation: &RevocationCheck,
) -> Result<VerifiedTime, VerifierError> {
    if &evidence.digest != expected {
        return Err(VerifierError::invalid_input(
            "the time-stamped digest is not the expected evidence digest",
        ));
    }
    let token = TimeStampToken::from_der(&evidence.token_der)?;
    let verified = token.verify(verifier, &imprint_of(expected)?)?;
    let statuses = match revocation {
        RevocationCheck::NotChecked => verified.revocation().to_vec(),
        RevocationCheck::Crls {
            validator,
            policy,
            at,
        } => {
            let signer = Certificate::from_der(verified.signer_certificate())?;
            let others = token
                .certificates()
                .iter()
                .map(|der| Certificate::from_der(der))
                .collect::<Result<Vec<_>, _>>()?;
            validator
                .validate_offline(&signer, &others, *at, policy)?
                .revocation()
                .to_vec()
        }
    };
    Ok(VerifiedTime {
        gen_time: verified.gen_time(),
        policy: verified.policy().to_string(),
        revocation: statuses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VerificationResult;
    use legalis_core::{Effect, EffectType, Statute};
    use legalis_net::test_util::tsa::MockTsa;
    use legalis_net::x509::{Purpose, RevocationPolicy};

    fn digest() -> Result<Digest<32>, VerifierError> {
        let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "x"));
        super::super::evidence_digest(&statute, &VerificationResult::pass())
    }

    fn runtime() -> Result<tokio::runtime::Runtime, VerifierError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(VerifierError::from)
    }

    #[test]
    fn token_binds_the_digest_and_reports_revocation_explicitly() -> Result<(), VerifierError> {
        let issued_at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let clock =
            std::sync::Arc::new(legalis_net::test_util::ManualClock::starting_at(issued_at));
        let tsa = MockTsa::builder().clock(clock.clone()).start()?;
        let client = tsa.client_builder()?.build()?;
        let d = digest()?;
        let evidence = runtime()?.block_on(timestamp_evidence(&client, &d))?;
        let verifier = tsa.verifier_builder().build()?;

        let time =
            verify_timestamped_evidence(&evidence, &d, &verifier, &RevocationCheck::NotChecked)?;
        assert_eq!(time.gen_time, issued_at);
        assert_eq!(time.revocation, vec![RevocationStatus::NotChecked]);

        // Another digest is refused, also with a forged digest field.
        let statute = Statute::new("t", "T", Effect::new(EffectType::Grant, "x"));
        let other = super::super::evidence_digest(&statute, &VerificationResult::pass())?;
        assert!(
            verify_timestamped_evidence(&evidence, &other, &verifier, &RevocationCheck::NotChecked)
                .is_err()
        );
        let mut forged = evidence.clone();
        forged.digest = other;
        assert!(
            verify_timestamped_evidence(&forged, &other, &verifier, &RevocationCheck::NotChecked)
                .is_err()
        );

        // Required revocation without a CRL is not a pass.
        let anchor = Certificate::from_der(tsa.ca_der())?;
        let validator = PathValidator::builder().trust_anchor(anchor).build()?;
        let policy = ValidationPolicy::builder(Purpose::time_stamping())
            .revocation(RevocationPolicy::Required)
            .build()?;
        let check = RevocationCheck::Crls {
            validator: Box::new(validator),
            policy: Box::new(policy),
            at: time.gen_time,
        };
        assert!(verify_timestamped_evidence(&evidence, &d, &verifier, &check).is_err());

        // A CRL that revokes the TSA refuses the token, whether it is given
        // to the token's verifier or to a separate path check.
        let signer = Certificate::from_der(tsa.signer_certificate_der())?;
        let crl = tsa.crl().revoke(&signer, issued_at, None).build()?;
        let revoking = tsa
            .verifier_builder()
            .revocation(RevocationPolicy::Required)
            .crl(crl.clone())
            .build()?;
        assert!(
            verify_timestamped_evidence(&evidence, &d, &revoking, &RevocationCheck::NotChecked)
                .is_err()
        );
        let path_check = |crl| -> Result<RevocationCheck, VerifierError> {
            Ok(RevocationCheck::Crls {
                validator: Box::new(
                    PathValidator::builder()
                        .trust_anchor(Certificate::from_der(tsa.ca_der())?)
                        .crl(crl)
                        .clock(clock.clone())
                        .build()?,
                ),
                policy: Box::new(
                    ValidationPolicy::builder(Purpose::time_stamping())
                        .revocation(RevocationPolicy::Required)
                        .build()?,
                ),
                at: issued_at,
            })
        };
        assert!(verify_timestamped_evidence(&evidence, &d, &verifier, &path_check(crl)?).is_err());
        let good = path_check(tsa.crl().build()?)?;
        let time = verify_timestamped_evidence(&evidence, &d, &verifier, &good)?;
        assert!(matches!(
            time.revocation.as_slice(),
            [RevocationStatus::Good { .. }]
        ));

        // A verifier trusting another anchor refuses the token.
        let other_tsa = MockTsa::builder().clock(clock).start()?;
        let stranger = other_tsa.verifier_builder().build()?;
        assert!(
            verify_timestamped_evidence(&evidence, &d, &stranger, &RevocationCheck::NotChecked)
                .is_err()
        );
        Ok(())
    }
}
