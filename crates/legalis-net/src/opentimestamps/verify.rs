//! Verification of a proof against Bitcoin block headers.

use std::collections::{BTreeSet, HashMap};
use std::time::SystemTime;

use super::attestation::Attestation;
use super::bitcoin::{BitcoinNetwork, BlockHash, BlockHeader, WorkFloor};
use super::error::{OtsError, header_source, limit};
use super::file::DetachedTimestamp;
use super::source::HeaderSource;
use super::timestamp::Timestamp;
use crate::error::NetError;

/// Most distinct block heights one verification looks up. Each costs a
/// header request to every source (two HTTP requests for Esplora); the
/// heights are counted before any request, and a proof naming more is
/// refused with [`OtsError::LimitExceeded`]. Real proofs name one to a
/// few blocks (one per calendar).
pub const MAX_VERIFIED_HEIGHTS: usize = 16;

/// Headers and tip heights fetched during one verification, so that no
/// height is asked for twice.
#[derive(Default)]
struct LookupCache {
    headers: HashMap<u32, BlockHeader>,
    tips: Option<Vec<u64>>,
}

/// A Bitcoin attestation that matched its block.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Confirmation {
    /// The block height.
    pub height: u32,
    /// The block hash.
    pub block_hash: BlockHash,
    /// The block time from the header (seconds since the Unix epoch).
    pub block_time_unix: u32,
    /// Confirmations (tip height - height + 1, the smallest over the
    /// sources), when the verifier was asked for them.
    pub confirmations: Option<u64>,
    /// The sources that returned this header (all configured sources: they
    /// had to agree).
    pub sources: Vec<String>,
}

impl Confirmation {
    /// The block time.
    pub fn block_time(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(u64::from(self.block_time_unix))
    }
}

/// What one attestation of a proof turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttestationOutcome {
    /// A Bitcoin attestation whose message is the Merkle root of the block.
    Confirmed(Confirmation),
    /// A Bitcoin attestation that matched its block, but the block has
    /// fewer confirmations than required.
    TooFewConfirmations {
        /// The confirmation (with its count).
        confirmation: Confirmation,
        /// The number required.
        required: u64,
    },
    /// A Bitcoin attestation whose message is not the block's Merkle root
    /// (or is not 32 bytes long).
    Invalid {
        /// The claimed height.
        height: u32,
        /// Why.
        reason: String,
    },
    /// A pending attestation: the calendar has not delivered the complete
    /// proof yet (see [`super::CalendarClient::upgrade`]).
    Pending {
        /// The calendar URI.
        uri: String,
    },
    /// An attestation this crate does not verify (Litecoin, Ethereum,
    /// unknown kinds).
    Unverifiable {
        /// The attestation.
        attestation: Attestation,
    },
}

/// The overall verdict on a proof.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerificationStatus {
    /// At least one Bitcoin attestation matched its block, and none
    /// failed. Carries the earliest (lowest height) confirmation.
    Confirmed(Confirmation),
    /// No Bitcoin attestation has been confirmed yet, and none failed: the
    /// proof is pending at a calendar, or its block lacks confirmations.
    Pending,
    /// The proof has only attestations this crate does not verify
    /// (Litecoin, Ethereum, unknown kinds): nothing is pending and nothing
    /// was confirmed.
    Unverifiable,
    /// At least one Bitcoin attestation does not match its block. A proof
    /// that contains a false claim is refused as a whole, even if another
    /// attestation matches.
    Invalid {
        /// The first failure.
        reason: String,
    },
}

/// The result of [`Verifier::verify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    status: VerificationStatus,
    outcomes: Vec<AttestationOutcome>,
}

impl Verification {
    /// The verdict.
    pub fn status(&self) -> &VerificationStatus {
        &self.status
    }

    /// The earliest confirmation, when the verdict is
    /// [`VerificationStatus::Confirmed`].
    pub fn confirmation(&self) -> Option<&Confirmation> {
        match &self.status {
            VerificationStatus::Confirmed(c) => Some(c),
            _ => None,
        }
    }

    /// Whether the verdict is [`VerificationStatus::Confirmed`].
    pub fn is_confirmed(&self) -> bool {
        matches!(self.status, VerificationStatus::Confirmed(_))
    }

    /// The outcome of every attestation, in the proof's canonical order.
    pub fn outcomes(&self) -> &[AttestationOutcome] {
        &self.outcomes
    }
}

/// Checks OpenTimestamps proofs against Bitcoin block headers.
///
/// For every Bitcoin attestation the verifier replays the operations from
/// the document digest to the attested message (done when the proof was
/// parsed: every node's message is the result of its operation), fetches
/// the block header at the attested height from every configured
/// [`HeaderSource`], requires the sources to return the identical header,
/// checks that header's proof of work, and compares the message with the
/// header's Merkle root.
///
/// ```no_run
/// # async fn run(proof_bytes: &[u8], document: &[u8]) -> Result<(), legalis_net::NetError> {
/// use legalis_net::HttpClientOptions;
/// use legalis_net::http::HttpClient;
/// use legalis_net::opentimestamps::{DetachedTimestamp, HeaderSource, Verifier, VerificationStatus};
///
/// let http = HttpClient::new(&HttpClientOptions::new())?;
/// let verifier = Verifier::new()
///     .source(HeaderSource::esplora(http.clone(), "https://blockstream.info/api")?)
///     .source(HeaderSource::esplora(http, "https://mempool.space/api")?);
/// let proof = DetachedTimestamp::parse(proof_bytes)?;
/// // Checks that the proof is for `document`, then verifies it.
/// match verifier.verify_document(&proof, document).await?.status() {
///     VerificationStatus::Confirmed(c) => println!("existed before block {} ({}s)", c.height, c.block_time_unix),
///     VerificationStatus::Pending => println!("not yet in Bitcoin"),
///     VerificationStatus::Invalid { reason } => println!("invalid: {reason}"),
///     _ => {}
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Verifier {
    sources: Vec<HeaderSource>,
    network: BitcoinNetwork,
    floor: WorkFloor,
    min_confirmations: u64,
}

impl Default for Verifier {
    fn default() -> Self {
        Self::new()
    }
}

impl Verifier {
    /// A mainnet verifier with no sources yet, the checkpoint work floor,
    /// and no confirmation requirement beyond inclusion.
    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
            network: BitcoinNetwork::Mainnet,
            floor: WorkFloor::Checkpoints,
            min_confirmations: 1,
        }
    }

    /// Add a header source. With several, all must return the same header.
    pub fn source(mut self, source: HeaderSource) -> Self {
        self.sources.push(source);
        self
    }

    /// The network whose proof-of-work limit applies (default mainnet).
    /// Also resets the work floor to [`WorkFloor::default_for`] the
    /// network.
    pub fn network(mut self, network: BitcoinNetwork) -> Self {
        self.network = network;
        self.floor = WorkFloor::default_for(network);
        self
    }

    /// The work floor (see [`WorkFloor`]).
    pub fn work_floor(mut self, floor: WorkFloor) -> Self {
        self.floor = floor;
        self
    }

    /// Require at least this many confirmations (asks every source for its
    /// tip height when above 1). Default 1: being in the block.
    pub fn min_confirmations(mut self, confirmations: u64) -> Self {
        self.min_confirmations = confirmations.max(1);
        self
    }

    /// The configured sources.
    pub fn sources(&self) -> &[HeaderSource] {
        &self.sources
    }

    /// Verify that `proof` is a proof for `document`, then verify the
    /// proof: the entry point for checking a record's anchor. A proof for
    /// another document is the error [`OtsError::DigestMismatch`] before
    /// any header is fetched.
    ///
    /// # Errors
    ///
    /// [`OtsError::DigestMismatch`] when the document's digest (under the
    /// proof's file hash) is not the proof's digest; otherwise as for
    /// [`Self::verify`].
    pub async fn verify_document(
        &self,
        proof: &DetachedTimestamp,
        document: &[u8],
    ) -> Result<Verification, NetError> {
        proof.check_document(document)?;
        self.verify(proof).await
    }

    /// As [`Self::verify_document`], for a document known by its digest
    /// under the proof's [`DetachedTimestamp::file_hash`] (compared in
    /// constant time).
    ///
    /// # Errors
    ///
    /// [`OtsError::DigestMismatch`] when `digest` is not the proof's
    /// digest; otherwise as for [`Self::verify`].
    pub async fn verify_digest(
        &self,
        proof: &DetachedTimestamp,
        digest: &[u8],
    ) -> Result<Verification, NetError> {
        proof.check_digest(digest)?;
        self.verify(proof).await
    }

    /// Verify a detached proof **without** checking which document it is
    /// for: a confirmed result says only that the proof's own digest
    /// existed before the block. Use [`Self::verify_document`] or
    /// [`Self::verify_digest`] unless you have checked the document
    /// yourself ([`DetachedTimestamp::check_document`]).
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when no source is configured and the
    /// proof has a Bitcoin attestation; [`OtsError::HeaderSource`] /
    /// [`OtsError::SourcesDisagree`] when the sources misbehave; transport
    /// errors. A proof that does not match its block is not an error but
    /// [`VerificationStatus::Invalid`].
    pub async fn verify(&self, proof: &DetachedTimestamp) -> Result<Verification, NetError> {
        self.verify_timestamp(proof.timestamp()).await
    }

    /// Verify a bare timestamp tree.
    ///
    /// # Errors
    ///
    /// As for [`Self::verify`].
    pub async fn verify_timestamp(&self, timestamp: &Timestamp) -> Result<Verification, NetError> {
        let attestations = timestamp.all_attestations();
        let heights: BTreeSet<u32> = attestations
            .iter()
            .filter_map(|(msg, attestation)| match attestation {
                // A message of the wrong length is refused without a lookup.
                Attestation::Bitcoin { height } if msg.len() == 32 => Some(*height),
                _ => None,
            })
            .collect();
        if heights.len() > MAX_VERIFIED_HEIGHTS {
            return Err(limit(
                "distinct Bitcoin block heights in one proof",
                MAX_VERIFIED_HEIGHTS as u64,
            ));
        }
        let mut cache = LookupCache::default();
        let mut outcomes = Vec::new();
        for (msg, attestation) in attestations {
            let outcome = match attestation {
                Attestation::Bitcoin { height } => {
                    self.check_bitcoin(msg, *height, &mut cache).await?
                }
                Attestation::Pending { uri } => AttestationOutcome::Pending { uri: uri.clone() },
                other => AttestationOutcome::Unverifiable {
                    attestation: other.clone(),
                },
            };
            outcomes.push(outcome);
        }
        let status = summarize(&outcomes);
        Ok(Verification { status, outcomes })
    }

    async fn check_bitcoin(
        &self,
        msg: &[u8],
        height: u32,
        cache: &mut LookupCache,
    ) -> Result<AttestationOutcome, NetError> {
        if msg.len() != 32 {
            return Ok(AttestationOutcome::Invalid {
                height,
                reason: format!("the attested message has {} bytes, not 32", msg.len()),
            });
        }
        let header = match cache.headers.get(&height) {
            Some(header) => header.clone(),
            None => {
                let header = self.agreed_header(height).await?;
                cache.headers.insert(height, header.clone());
                header
            }
        };
        if header.merkle_root().as_slice() != msg {
            return Ok(AttestationOutcome::Invalid {
                height,
                reason: format!(
                    "the attested message is not the Merkle root of block {height} ({})",
                    header.block_hash()
                ),
            });
        }
        let confirmations = if self.min_confirmations > 1 {
            Some(self.confirmations(height, cache).await?)
        } else {
            None
        };
        let confirmation = Confirmation {
            height,
            block_hash: header.block_hash(),
            block_time_unix: header.time_unix(),
            confirmations,
            sources: self.sources.iter().map(|s| s.name().to_string()).collect(),
        };
        Ok(match confirmations {
            Some(have) if have < self.min_confirmations => {
                AttestationOutcome::TooFewConfirmations {
                    confirmation,
                    required: self.min_confirmations,
                }
            }
            _ => AttestationOutcome::Confirmed(confirmation),
        })
    }

    async fn agreed_header(&self, height: u32) -> Result<BlockHeader, NetError> {
        if self.sources.is_empty() {
            return Err(NetError::not_configured("Bitcoin block-header source"));
        }
        let mut headers = Vec::with_capacity(self.sources.len());
        for source in &self.sources {
            let header = source.header_at(height).await?;
            header
                .check_proof_of_work(self.network, height, self.floor)
                .map_err(|e| header_source(source.name(), format!("height {height}: {e}")))?;
            headers.push((source.name(), header));
        }
        let Some((_, first)) = headers.first().cloned() else {
            return Err(NetError::not_configured("Bitcoin block-header source"));
        };
        if headers.iter().any(|(_, h)| *h != first) {
            return Err(OtsError::SourcesDisagree {
                height,
                sources: headers
                    .iter()
                    .map(|(name, h)| format!("{name}: {}", h.block_hash()))
                    .collect(),
            }
            .into());
        }
        Ok(first)
    }

    async fn confirmations(&self, height: u32, cache: &mut LookupCache) -> Result<u64, NetError> {
        let tips = match &cache.tips {
            Some(tips) => tips.clone(),
            None => {
                let mut tips = Vec::with_capacity(self.sources.len());
                for source in &self.sources {
                    tips.push(source.tip_height().await?);
                }
                cache.tips = Some(tips.clone());
                tips
            }
        };
        let mut least = u64::MAX;
        for (source, tip) in self.sources.iter().zip(tips) {
            let confirmations = tip
                .checked_sub(u64::from(height))
                // A tip of u64::MAX at the genesis block: saturate.
                .map(|d| d.saturating_add(1))
                .ok_or_else(|| {
                    header_source(
                        source.name(),
                        format!("tip height {tip} is below the block at {height} it returned"),
                    )
                })?;
            least = least.min(confirmations);
        }
        Ok(least)
    }
}

fn summarize(outcomes: &[AttestationOutcome]) -> VerificationStatus {
    if let Some(reason) = outcomes.iter().find_map(|o| match o {
        AttestationOutcome::Invalid { reason, .. } => Some(reason.clone()),
        _ => None,
    }) {
        return VerificationStatus::Invalid { reason };
    }
    let earliest = outcomes
        .iter()
        .filter_map(|o| match o {
            AttestationOutcome::Confirmed(c) => Some(c),
            _ => None,
        })
        .min_by_key(|c| c.height)
        .cloned();
    if let Some(confirmation) = earliest {
        return VerificationStatus::Confirmed(confirmation);
    }
    let waiting = outcomes.iter().any(|o| {
        matches!(
            o,
            AttestationOutcome::Pending { .. } | AttestationOutcome::TooFewConfirmations { .. }
        )
    });
    if waiting {
        VerificationStatus::Pending
    } else {
        VerificationStatus::Unverifiable
    }
}
