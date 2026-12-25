//! OpenTimestamps for [`BitcoinTimestamp`] records (feature
//! `opentimestamps`): obtain proofs from calendar servers, upgrade them once
//! the calendars have committed to Bitcoin, and verify a record's proof
//! against Bitcoin block headers, all through
//! `legalis_net::opentimestamps`.
//!
//! What a verified record means: the record's `event_hash` (a SHA-256
//! digest) is bound to the proof ([`Verifier::verify_digest`]), the proof
//! connects it to the Merkle root of the block header at the attested
//! height, and that height, the block hash and the block time are the ones
//! the record states. **The header sources are trusted for the chain**: the
//! header must hash to the block hash the source named and carry valid proof
//! of work above the work floor, and several sources must agree, but a source
//! with the mining power to meet the floor, or one that reports a stale
//! fork, is not detected (see the security model of
//! `legalis_net::opentimestamps`). The block time is the miner's clock
//! (about two hours of tolerance). The record's `txid` is not covered:
//! OpenTimestamps attests a block, not a transaction id, and records created
//! here from a proof carry an empty `txid`.

use legalis_net::NetError;
use legalis_net::opentimestamps::{
    self as ots, Confirmation, DetachedTimestamp, FileHashOp, HeaderSource, OtsError,
    VerificationStatus, Verifier,
};

use super::connection::parse_digest_text;
use super::{BitcoinNetwork, BitcoinTimestamp, BitcoinTimestampManager, BitcoinTxId};
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_scoped;

/// The verdict on a record whose proof is well formed and bound to it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OtsRecordStatus {
    /// A Bitcoin attestation matched its block, and the block is the one
    /// the record states.
    Confirmed(Confirmation),
    /// Not in Bitcoin yet (pending at a calendar, or too few
    /// confirmations). Not a verification.
    Pending,
}

impl OtsRecordStatus {
    /// Whether the record was confirmed.
    pub fn is_confirmed(&self) -> bool {
        matches!(self, Self::Confirmed(_))
    }
}

fn net_network(network: BitcoinNetwork) -> ots::BitcoinNetwork {
    match network {
        BitcoinNetwork::Mainnet => ots::BitcoinNetwork::Mainnet,
        BitcoinNetwork::Testnet => ots::BitcoinNetwork::Testnet,
        BitcoinNetwork::Regtest => ots::BitcoinNetwork::Regtest,
    }
}

fn verifier(network: BitcoinNetwork, sources: &[HeaderSource], min_confirmations: u64) -> Verifier {
    sources
        .iter()
        .cloned()
        .fold(
            Verifier::new().network(net_network(network)),
            Verifier::source,
        )
        .min_confirmations(min_confirmations)
}

fn map_ots(err: NetError) -> ServiceError {
    match &err {
        NetError::OpenTimestamps(inner) => match inner.as_ref() {
            OtsError::DigestMismatch => ServiceError::Integrity(
                "the OpenTimestamps proof is for another digest".to_string(),
            ),
            OtsError::Malformed { .. } | OtsError::LimitExceeded { .. } => {
                ServiceError::invalid(format!("OpenTimestamps proof: {err}"))
            }
            _ => ServiceError::from(err),
        },
        _ => ServiceError::from(err),
    }
}

fn sha256_digest(event_hash: &str) -> ServiceResult<Vec<u8>> {
    let digest = parse_digest_text(event_hash)?;
    if digest.len() != 32 {
        return Err(ServiceError::invalid(format!(
            "event hash {event_hash:?} is not a SHA-256 digest"
        )));
    }
    Ok(digest)
}

/// Verifies `proof` for `digest` and returns the status.
async fn verify_proof(
    proof: &DetachedTimestamp,
    digest: &[u8],
    network: BitcoinNetwork,
    sources: &[HeaderSource],
    min_confirmations: u64,
) -> ServiceResult<OtsRecordStatus> {
    if proof.file_hash() != FileHashOp::Sha256 {
        return Err(ServiceError::invalid(
            "the OpenTimestamps proof does not use SHA-256 as its file hash",
        ));
    }
    let verification = verifier(network, sources, min_confirmations)
        .verify_digest(proof, digest)
        .await
        .map_err(map_ots)?;
    match verification.status() {
        VerificationStatus::Confirmed(confirmation) => {
            Ok(OtsRecordStatus::Confirmed(confirmation.clone()))
        }
        VerificationStatus::Pending => Ok(OtsRecordStatus::Pending),
        VerificationStatus::Invalid { reason } => Err(ServiceError::Integrity(format!(
            "the OpenTimestamps proof does not match its block: {reason}"
        ))),
        VerificationStatus::Unverifiable => Err(ServiceError::unsupported(
            "OpenTimestamps attestations other than Bitcoin (Litecoin, Ethereum, unknown)",
        )),
        other => Err(ServiceError::Integrity(format!(
            "unexpected OpenTimestamps verdict {other:?}"
        ))),
    }
}

impl BitcoinTimestamp {
    /// Verifies this record's OpenTimestamps proof against the Bitcoin block
    /// headers of `sources` (all must agree) on the record's network: the
    /// proof must be for `event_hash`, and a confirmation must name the
    /// record's block height, block hash and block time.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] without a proof, for a malformed proof
    /// or an event hash that is not a SHA-256 digest;
    /// [`ServiceError::Integrity`] when the proof is for another digest, does
    /// not match its block, or confirms another block than the record
    /// states; [`ServiceError::NotConfigured`] without sources (for a proof
    /// with a Bitcoin attestation); [`ServiceError::Unsupported`] for proofs
    /// with only non-Bitcoin attestations; network errors.
    pub async fn verify_ots_proof_async(
        &self,
        sources: &[HeaderSource],
        min_confirmations: u64,
    ) -> ServiceResult<OtsRecordStatus> {
        let bytes = self
            .ots_proof
            .as_deref()
            .ok_or_else(|| ServiceError::invalid("the timestamp has no OpenTimestamps proof"))?;
        let proof = DetachedTimestamp::parse(bytes).map_err(map_ots)?;
        let digest = sha256_digest(&self.event_hash)?;
        let status =
            verify_proof(&proof, &digest, self.network, sources, min_confirmations).await?;
        if let OtsRecordStatus::Confirmed(confirmation) = &status {
            if u64::from(confirmation.height) != self.block_height {
                return Err(ServiceError::Integrity(format!(
                    "the proof confirms block {}, the record states {}",
                    confirmation.height, self.block_height
                )));
            }
            if !confirmation
                .block_hash
                .to_display_hex()
                .eq_ignore_ascii_case(self.block_hash.trim_start_matches("0x"))
            {
                return Err(ServiceError::Integrity(format!(
                    "the proof confirms block hash {}, the record states {}",
                    confirmation.block_hash.to_display_hex(),
                    self.block_hash
                )));
            }
            if i64::from(confirmation.block_time_unix) != self.block_time.timestamp() {
                return Err(ServiceError::Integrity(format!(
                    "the block time is {}, the record states {}",
                    confirmation.block_time_unix,
                    self.block_time.timestamp()
                )));
            }
        }
        Ok(status)
    }

    /// [`Self::verify_ots_proof_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_ots_proof_async`].
    pub fn verify_ots_proof(
        &self,
        sources: &[HeaderSource],
        min_confirmations: u64,
    ) -> ServiceResult<OtsRecordStatus> {
        block_on_scoped(self.verify_ots_proof_async(sources, min_confirmations))?
    }
}

/// A proof requested from calendars and not yet in Bitcoin. Keep
/// [`Self::proof_bytes`] (e.g. in storage) and resume with
/// [`Self::from_proof_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOtsTimestamp {
    statute_id: String,
    version: u32,
    event_hash: String,
    network: BitcoinNetwork,
    proof: DetachedTimestamp,
}

impl PendingOtsTimestamp {
    /// Resumes a pending timestamp from a stored proof.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a malformed proof or event hash;
    /// [`ServiceError::Integrity`] when the proof is for another digest.
    pub fn from_proof_bytes(
        statute_id: impl Into<String>,
        version: u32,
        event_hash: impl Into<String>,
        network: BitcoinNetwork,
        proof: &[u8],
    ) -> ServiceResult<Self> {
        let event_hash = event_hash.into();
        let proof = DetachedTimestamp::parse(proof).map_err(map_ots)?;
        proof
            .check_digest(&sha256_digest(&event_hash)?)
            .map_err(map_ots)?;
        Ok(Self {
            statute_id: statute_id.into(),
            version,
            event_hash,
            network,
            proof,
        })
    }

    /// The statute id.
    pub fn statute_id(&self) -> &str {
        &self.statute_id
    }

    /// The statute version.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The timestamped digest.
    pub fn event_hash(&self) -> &str {
        &self.event_hash
    }

    /// The `.ots` serialization of the proof so far.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the proof cannot be serialized.
    pub fn proof_bytes(&self) -> ServiceResult<Vec<u8>> {
        self.proof.to_bytes().map_err(map_ots)
    }
}

impl BitcoinTimestampManager {
    /// Submits `event_hash` (a SHA-256 digest) to the calendars of
    /// `calendar` and returns the pending proof. Only
    /// `SHA-256(digest || nonce)` leaves this process.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an event hash that is not a SHA-256
    /// digest; [`ServiceError::NotConfigured`] without calendars; network
    /// errors (including too few calendars accepting).
    pub async fn stamp_async(
        &self,
        calendar: &ots::CalendarClient,
        statute_id: &str,
        version: u32,
        event_hash: &str,
    ) -> ServiceResult<PendingOtsTimestamp> {
        let digest = sha256_digest(event_hash)?;
        let mut proof =
            DetachedTimestamp::for_digest(FileHashOp::Sha256, &digest).map_err(map_ots)?;
        calendar.stamp(&mut proof).await.map_err(map_ots)?;
        Ok(PendingOtsTimestamp {
            statute_id: statute_id.to_string(),
            version,
            event_hash: event_hash.to_string(),
            network: self.default_network,
            proof,
        })
    }

    /// [`Self::stamp_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::stamp_async`].
    pub fn stamp(
        &self,
        calendar: &ots::CalendarClient,
        statute_id: &str,
        version: u32,
        event_hash: &str,
    ) -> ServiceResult<PendingOtsTimestamp> {
        block_on_scoped(self.stamp_async(calendar, statute_id, version, event_hash))?
    }

    /// Asks the calendars for the complete proof and verifies it. When it is
    /// confirmed, records a [`BitcoinTimestamp`] (height, block hash and
    /// block time from the verified header, the proof attached, an empty
    /// `txid`) and returns it; `Ok(None)` while it is still pending (the
    /// pending proof keeps what the calendars sent).
    ///
    /// # Errors
    ///
    /// As [`BitcoinTimestamp::verify_ots_proof_async`] and the calendar
    /// errors.
    pub async fn upgrade_async(
        &mut self,
        calendar: &ots::CalendarClient,
        sources: &[HeaderSource],
        min_confirmations: u64,
        pending: &mut PendingOtsTimestamp,
    ) -> ServiceResult<Option<BitcoinTimestamp>> {
        calendar
            .upgrade(&mut pending.proof)
            .await
            .map_err(map_ots)?;
        let digest = sha256_digest(&pending.event_hash)?;
        let status = verify_proof(
            &pending.proof,
            &digest,
            pending.network,
            sources,
            min_confirmations,
        )
        .await?;
        let OtsRecordStatus::Confirmed(confirmation) = status else {
            return Ok(None);
        };
        let block_time =
            chrono::DateTime::from_timestamp(i64::from(confirmation.block_time_unix), 0)
                .ok_or_else(|| ServiceError::Integrity("block time out of range".to_string()))?;
        let record = BitcoinTimestamp::new(
            pending.statute_id.clone(),
            pending.version,
            pending.event_hash.clone(),
            pending.network,
            BitcoinTxId::new(String::new()),
            u64::from(confirmation.height),
            confirmation.block_hash.to_display_hex(),
            block_time,
        )
        .with_ots_proof(pending.proof_bytes()?);
        self.add_timestamp(record.clone());
        Ok(Some(record))
    }

    /// [`Self::upgrade_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::upgrade_async`].
    pub fn upgrade(
        &mut self,
        calendar: &ots::CalendarClient,
        sources: &[HeaderSource],
        min_confirmations: u64,
        pending: &mut PendingOtsTimestamp,
    ) -> ServiceResult<Option<BitcoinTimestamp>> {
        block_on_scoped(self.upgrade_async(calendar, sources, min_confirmations, pending))?
    }
}
