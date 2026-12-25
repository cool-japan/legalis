//! Anchoring in the Bitcoin block chain through OpenTimestamps calendars
//! (feature `opentimestamps`).

use super::batch::{ANCHOR_METHOD_OPENTIMESTAMPS, AnchorBatch, OTS_PROOF_KEY};
use super::{AnchorConfig, BlockchainAnchor, BlockchainNetwork};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_net::opentimestamps::{CalendarClient, DetachedTimestamp, FileHashOp, MAX_PROOF_LEN};
use std::sync::Arc;

/// Longest base64 text of an `.ots` proof accepted from anchor metadata.
const MAX_OTS_TEXT: usize = MAX_PROOF_LEN.div_ceil(3) * 4 + 4;

/// Reads the `.ots` proof stored in an anchor.
pub(super) fn stored_proof(anchor: &BlockchainAnchor) -> AuditResult<DetachedTimestamp> {
    let text = anchor
        .metadata
        .get(OTS_PROOF_KEY)
        .ok_or_else(|| AuditError::InvalidRecord("anchor has no OpenTimestamps proof".into()))?;
    if text.len() > MAX_OTS_TEXT {
        return Err(AuditError::InvalidRecord(
            "anchor OpenTimestamps proof is too long".into(),
        ));
    }
    let bytes = legalis_crypto::encoding::base64_decode(text)
        .map_err(|e| AuditError::InvalidRecord(format!("anchor OpenTimestamps proof: {e}")))?;
    DetachedTimestamp::parse(&bytes)
        .map_err(|e| AuditError::InvalidRecord(format!("anchor OpenTimestamps proof: {e}")))
}

fn encode_proof(proof: &DetachedTimestamp) -> AuditResult<String> {
    Ok(legalis_crypto::encoding::base64_encode(&proof.to_bytes()?))
}

/// What [`OtsAnchorer::upgrade`] achieved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct OtsUpgrade {
    /// Anchors whose proof gained attestations.
    pub changed: usize,
    /// Anchors whose proof now has a Bitcoin attestation (still to be
    /// verified with [`super::AnchorVerifier`]).
    pub with_bitcoin_attestation: usize,
    /// One line per failed calendar request.
    pub failures: Vec<String>,
}

/// Anchors the Merkle root of a batch of records in Bitcoin through
/// OpenTimestamps calendars (`legalis_net::opentimestamps::CalendarClient`).
///
/// [`Self::anchor_batch`] submits the root once; each anchor carries the
/// record's inclusion proof and the `.ots` proof of the root, and starts
/// with 0 confirmations and no block: a calendar commits submissions to
/// Bitcoin within hours. [`Self::upgrade`] fetches the completed proofs;
/// [`super::AnchorVerifier`] checks them against block headers.
#[derive(Debug, Clone)]
pub struct OtsAnchorer {
    calendars: CalendarClient,
    config: AnchorConfig,
    clock: Arc<dyn Clock>,
}

impl OtsAnchorer {
    /// An anchorer for Bitcoin mainnet with the calendars and allow list of
    /// `calendars` and the batch size of [`AnchorConfig::default`].
    #[must_use]
    pub fn new(calendars: CalendarClient) -> Self {
        Self {
            calendars,
            config: AnchorConfig::new(BlockchainNetwork::Bitcoin),
            clock: Arc::new(SystemClock),
        }
    }

    /// Use `config` (its network must be [`BlockchainNetwork::Bitcoin`] or
    /// [`BlockchainNetwork::BitcoinTestnet`]; the batch size limits
    /// [`Self::anchor_batch`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::unsupported`] for another network.
    pub fn with_config(mut self, config: AnchorConfig) -> AuditResult<Self> {
        if !matches!(
            config.network,
            BlockchainNetwork::Bitcoin | BlockchainNetwork::BitcoinTestnet
        ) {
            return Err(AuditError::unsupported(format!(
                "OpenTimestamps anchoring on {}",
                config.network.as_str()
            )));
        }
        self.config = config;
        Ok(self)
    }

    /// The clock that dates new anchors.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Anchors one record.
    ///
    /// # Errors
    ///
    /// As [`Self::anchor_batch`].
    pub async fn anchor(&self, record: &AuditRecord) -> AuditResult<BlockchainAnchor> {
        let mut anchors = self.anchor_batch(std::slice::from_ref(record)).await?;
        anchors
            .pop()
            .ok_or_else(|| AuditError::ExportError("OpenTimestamps: no anchor made".into()))
    }

    /// Anchors `records` with one submission of their Merkle root.
    ///
    /// # Errors
    ///
    /// The errors of [`AnchorBatch::build`]; [`AuditError::InvalidRecord`]
    /// above the configured batch size; the calendar errors (fewer
    /// calendars accepted than required, network failures) as
    /// [`AuditError::ExportError`]; [`AuditError::is_not_configured`]
    /// without calendars.
    pub async fn anchor_batch(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<Vec<BlockchainAnchor>> {
        if records.len() > self.config.batch_size {
            return Err(AuditError::InvalidRecord(format!(
                "{} records exceed the batch size of {}",
                records.len(),
                self.config.batch_size
            )));
        }
        let batch = AnchorBatch::build(records)?;
        let mut proof = DetachedTimestamp::for_digest(FileHashOp::Sha256, &batch.root())?;
        let report = self.calendars.stamp(&mut proof).await?;
        let extra = [
            (OTS_PROOF_KEY, encode_proof(&proof)?),
            ("legalis.anchor.ots_calendars", report.accepted.join(" ")),
        ];
        batch.anchors(
            self.config.network,
            self.clock.now(),
            ANCHOR_METHOD_OPENTIMESTAMPS,
            "",
            &extra,
        )
    }

    /// Asks the calendars for the completed proofs of `anchors` and stores
    /// them. Anchors that share a proof (one batch) are upgraded with one
    /// request per calendar. Anchors of another method are skipped.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a stored proof that does not parse;
    /// calendar errors that concern the whole proof (no allowed calendar).
    pub async fn upgrade(&self, anchors: &mut [BlockchainAnchor]) -> AuditResult<OtsUpgrade> {
        let mut outcome = OtsUpgrade::default();
        let mut done: Vec<(String, String, bool)> = Vec::new();
        for anchor in anchors.iter_mut() {
            if anchor.anchor_method() != Some(ANCHOR_METHOD_OPENTIMESTAMPS) {
                continue;
            }
            let before = anchor
                .metadata
                .get(OTS_PROOF_KEY)
                .cloned()
                .unwrap_or_default();
            if let Some((_, after, bitcoin)) = done.iter().find(|(b, _, _)| *b == before) {
                if *after != before {
                    anchor.metadata.insert(OTS_PROOF_KEY.into(), after.clone());
                    outcome.changed += 1;
                }
                if *bitcoin {
                    outcome.with_bitcoin_attestation += 1;
                }
                continue;
            }
            let mut proof = stored_proof(anchor)?;
            let report = self.calendars.upgrade(&mut proof).await?;
            outcome.failures.extend(report.failures.iter().cloned());
            let after = if report.changed {
                let text = encode_proof(&proof)?;
                anchor.metadata.insert(OTS_PROOF_KEY.into(), text.clone());
                outcome.changed += 1;
                text
            } else {
                before.clone()
            };
            let bitcoin = proof.timestamp().has_bitcoin_attestation();
            if bitcoin {
                outcome.with_bitcoin_attestation += 1;
            }
            done.push((before, after, bitcoin));
        }
        Ok(outcome)
    }
}
