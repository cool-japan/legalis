//! Anchoring evidence digests in the Bitcoin block chain with
//! OpenTimestamps (feature `opentimestamps`).
//!
//! [`anchor_evidence`] submits an [`evidence_digest`](super::evidence_digest)
//! to OpenTimestamps calendars ([`legalis_net::opentimestamps`]); the calendars
//! see only a salted hash of it. The proof is pending until a calendar has
//! committed it to a block; [`upgrade_anchor`] fetches the completed path.
//! [`verify_anchor`] checks a stored proof **against the expected digest**
//! (through `Verifier::verify_digest`, so a proof for another record is
//! refused) and reports [`AnchorStatus`].
//!
//! # What a confirmation means
//!
//! A [`AnchorStatus::Confirmed`] result says that the digest is connected by
//! the proof's operations to the Merkle root of the block header the
//! verifier's header source reported for that height, with valid proof of
//! work. **The header source is trusted for the chain it reports**: the
//! verifier does not follow the chain of headers itself, so configure
//! sources you trust (several sources must agree byte for byte). The block
//! time is set by the miner and is approximate; read a confirmation as
//! "existed before about this time". Pending, Litecoin, Ethereum and unknown
//! attestations never count as confirmed.

use super::Digest;
use crate::error::VerifierError;
use legalis_net::opentimestamps::{
    CalendarClient, DetachedTimestamp, FileHashOp, VerificationStatus, Verifier,
};

/// An evidence digest with its OpenTimestamps proof.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AnchoredEvidence {
    /// The anchored digest (the proof's file digest, SHA-256).
    pub digest: Digest<32>,
    /// The detached proof (`.ots` bytes), the form to store.
    pub proof: Vec<u8>,
}

/// The state of an anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnchorStatus {
    /// A Bitcoin attestation matched its block.
    Confirmed {
        /// The block height.
        height: u64,
        /// The block time (seconds since the Unix epoch, set by the miner).
        block_time_unix: u64,
    },
    /// Not yet in a block (or not enough confirmations).
    Pending,
    /// Only attestations this crate does not verify.
    Unverifiable,
    /// A Bitcoin attestation does not match its block: the proof is false.
    Invalid {
        /// Why.
        reason: String,
    },
}

/// Submits `digest` to the calendars of `calendars` and returns the pending
/// proof.
///
/// # Errors
///
/// [`VerifierError::Network`] when too few calendars accept it or a request
/// fails.
pub async fn anchor_evidence(
    calendars: &CalendarClient,
    digest: &Digest<32>,
) -> Result<AnchoredEvidence, VerifierError> {
    let mut proof = DetachedTimestamp::for_digest(FileHashOp::Sha256, digest.as_ref())?;
    calendars.stamp(&mut proof).await?;
    Ok(AnchoredEvidence {
        digest: *digest,
        proof: proof.to_bytes()?,
    })
}

/// Asks the calendars for the completed path of a pending proof; returns
/// whether the stored proof changed.
///
/// # Errors
///
/// [`VerifierError::Network`] when the stored proof does not parse or the
/// upgrade fails.
pub async fn upgrade_anchor(
    calendars: &CalendarClient,
    evidence: &mut AnchoredEvidence,
) -> Result<bool, VerifierError> {
    let mut proof = DetachedTimestamp::parse(&evidence.proof)?;
    proof.check_digest(evidence.digest.as_ref())?;
    let report = calendars.upgrade(&mut proof).await?;
    if report.changed {
        evidence.proof = proof.to_bytes()?;
    }
    Ok(report.changed)
}

/// Verifies a stored anchor against the digest it must cover.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the stored digest is not `expected`;
/// [`VerifierError::Network`] when the proof does not parse, is for another
/// digest, or the header sources fail or disagree.
pub async fn verify_anchor(
    verifier: &Verifier,
    evidence: &AnchoredEvidence,
    expected: &Digest<32>,
) -> Result<AnchorStatus, VerifierError> {
    if &evidence.digest != expected {
        return Err(VerifierError::invalid_input(
            "the anchored digest is not the expected evidence digest",
        ));
    }
    let proof = DetachedTimestamp::parse(&evidence.proof)?;
    let verification = verifier.verify_digest(&proof, expected.as_ref()).await?;
    Ok(match verification.status() {
        VerificationStatus::Confirmed(c) => AnchorStatus::Confirmed {
            height: u64::from(c.height),
            block_time_unix: u64::from(c.block_time_unix),
        },
        VerificationStatus::Pending => AnchorStatus::Pending,
        VerificationStatus::Invalid { reason } => AnchorStatus::Invalid {
            reason: reason.clone(),
        },
        _ => AnchorStatus::Unverifiable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VerificationResult;
    use legalis_core::{Effect, EffectType, Statute};
    use legalis_net::http::{HttpClient, RetryPolicy};
    use legalis_net::opentimestamps::{BitcoinNetwork, HeaderSource};
    use legalis_net::test_util::ScriptedRandom;
    use legalis_net::test_util::opentimestamps::{MockCalendar, MockEsplora};
    use std::sync::Arc;
    use std::time::Duration;

    fn digest_of(id: &str) -> Result<Digest<32>, VerifierError> {
        let statute = Statute::new(id, "S", Effect::new(EffectType::Grant, "x"));
        super::super::evidence_digest(&statute, &VerificationResult::pass())
    }

    fn calendars(calendar: &MockCalendar) -> Result<CalendarClient, VerifierError> {
        let http = HttpClient::builder(calendar.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .attempt_timeout(Duration::from_secs(5))
            .build()?;
        Ok(CalendarClient::new(http)?
            .calendars([calendar.url()])?
            .min_accepted(1)
            .random_source(Arc::new(ScriptedRandom::new([
                0x0102_0304_0506_0708,
                0x1112_1314_1516_1718,
            ]))))
    }

    #[test]
    fn pending_then_confirmed_and_bound_to_the_digest() -> Result<(), VerifierError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let calendar = MockCalendar::start()?;
            let client = calendars(&calendar)?;
            let d = digest_of("s")?;
            let mut evidence = anchor_evidence(&client, &d).await?;

            let esplora = MockEsplora::start()?;
            let verifier =
                Verifier::new()
                    .network(BitcoinNetwork::Regtest)
                    .source(HeaderSource::esplora(
                        HttpClient::new(&esplora.client_options())?,
                        &esplora.base_url(),
                    )?);
            assert_eq!(
                verify_anchor(&verifier, &evidence, &d).await?,
                AnchorStatus::Pending
            );

            let header = calendar
                .mine_block(1000, 1_700_000_000)?
                .ok_or_else(|| VerifierError::invalid_input("nothing mined"))?;
            esplora.add_header(1000, header);
            assert!(upgrade_anchor(&client, &mut evidence).await?);
            assert_eq!(
                verify_anchor(&verifier, &evidence, &d).await?,
                AnchorStatus::Confirmed {
                    height: 1000,
                    block_time_unix: 1_700_000_000
                }
            );

            // Another digest is refused, also when the stored digest is forged.
            let other = digest_of("t")?;
            assert!(verify_anchor(&verifier, &evidence, &other).await.is_err());
            let mut forged = evidence.clone();
            forged.digest = other;
            assert!(verify_anchor(&verifier, &forged, &other).await.is_err());

            // A tampered proof is refused or invalid, never confirmed: flip a
            // byte of the salt on the path to the block, and of the attested
            // height (1000 = varuint e8 07).
            let position = |pattern: &[u8]| {
                evidence
                    .proof
                    .windows(pattern.len())
                    .position(|w| w == pattern)
                    .ok_or_else(|| VerifierError::invalid_input("pattern not in proof"))
            };
            let salt = position(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08])?;
            let height = position(&[0x02, 0xe8, 0x07])? + 1;
            for i in [salt + 3, height] {
                let mut tampered = evidence.clone();
                tampered.proof[i] ^= 0x01;
                let outcome = verify_anchor(&verifier, &tampered, &d).await;
                assert!(
                    !matches!(outcome, Ok(AnchorStatus::Confirmed { .. })),
                    "byte {i}: {outcome:?}"
                );
            }
            Ok(())
        })
    }
}
