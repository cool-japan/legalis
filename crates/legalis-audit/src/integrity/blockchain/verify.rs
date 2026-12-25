//! On-chain verification of anchors.

use super::BlockchainAnchor;
#[cfg(any(feature = "net", feature = "opentimestamps"))]
use super::batch;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};

/// The chain confirmed an anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AnchorConfirmation {
    /// Height of the block that contains the anchored root.
    pub block_number: u64,
    /// Hash of that block (hex, in the chain's usual display order).
    pub block_hash: String,
    /// Confirmations (the including block counts as 1), when known.
    pub confirmations: Option<u64>,
    /// The block time from its header (Bitcoin), when known.
    pub block_time: Option<DateTime<Utc>>,
    /// The sources that vouched for the block (OpenTimestamps header
    /// sources; empty for Ethereum, where the node is the source).
    pub sources: Vec<String>,
}

/// The result of [`AnchorVerifier::verify`] for an anchor whose record
/// binding holds and whose chain evidence is not false.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnchorStatus {
    /// The anchored root is in a block of the chain.
    Confirmed(AnchorConfirmation),
    /// Not (yet) in a block, or with fewer confirmations than required.
    Pending {
        /// Why.
        reason: String,
    },
    /// The proof holds only attestations this crate cannot check
    /// (Litecoin, Ethereum or unknown OpenTimestamps attestations).
    Unverifiable,
}

impl AnchorStatus {
    /// Whether the chain confirmed the anchor.
    #[must_use]
    pub fn is_confirmed(&self) -> bool {
        matches!(self, Self::Confirmed(_))
    }
}

/// Verifies anchors on their chain: first the record binding
/// ([`BlockchainAnchor::check_binding`]: record hash and inclusion proof
/// recomputed from the record), then the chain evidence for that root.
///
/// * OpenTimestamps (feature `opentimestamps`): the `.ots` proof is checked
///   with `Verifier::verify_digest` against the root recomputed from the
///   record, never against the digest the proof names. **The header
///   sources are trusted for the chain**: a header must hash to the block
///   hash its source named, carry valid proof of work (and the mainnet work
///   floor), and all configured sources must return the same header; the
///   chain of headers itself is not followed. Configure two independent
///   sources where it matters.
/// * Ethereum (feature `net`): `EthereumClient::verify_anchor` - receipt
///   status, block, calldata carrying exactly the root, the sender recorded
///   in the anchor, and the confirmation depth. The node is trusted to
///   report the chain; its chain id is checked against the anchor's
///   network.
///
/// A verifier without the back end an anchor needs answers
/// [`AuditError::is_not_configured`].
#[derive(Debug, Clone)]
pub struct AnchorVerifier {
    #[cfg(feature = "opentimestamps")]
    ots: Option<legalis_net::opentimestamps::Verifier>,
    #[cfg(feature = "net")]
    ethereum: Option<legalis_net::ethereum::EthereumClient>,
    #[cfg(feature = "net")]
    custom_chain_id: Option<u64>,
    min_confirmations: u64,
}

impl Default for AnchorVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl AnchorVerifier {
    /// A verifier with no back end, requiring one confirmation.
    #[must_use]
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "opentimestamps")]
            ots: None,
            #[cfg(feature = "net")]
            ethereum: None,
            #[cfg(feature = "net")]
            custom_chain_id: None,
            min_confirmations: 1,
        }
    }

    /// Verify OpenTimestamps anchors with `verifier` (its header sources,
    /// network and work floor).
    #[cfg(feature = "opentimestamps")]
    #[must_use]
    pub fn with_opentimestamps(mut self, verifier: legalis_net::opentimestamps::Verifier) -> Self {
        self.ots = Some(verifier);
        self
    }

    /// Verify Ethereum anchors through `client`.
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_ethereum(mut self, client: legalis_net::ethereum::EthereumClient) -> Self {
        self.ethereum = Some(client);
        self
    }

    /// The chain id expected for anchors on [`super::BlockchainNetwork::Custom`].
    #[cfg(feature = "net")]
    #[must_use]
    pub fn with_custom_chain_id(mut self, chain_id: u64) -> Self {
        self.custom_chain_id = Some(chain_id);
        self
    }

    /// Require at least this many confirmations (`0` counts as `1`); fewer
    /// give [`AnchorStatus::Pending`].
    #[must_use]
    pub fn with_min_confirmations(mut self, confirmations: u64) -> Self {
        self.min_confirmations = confirmations.max(1);
        self
    }

    /// Verifies `anchor` for `record`.
    ///
    /// # Errors
    ///
    /// The errors of [`BlockchainAnchor::check_binding`];
    /// [`AuditError::TamperDetected`] when the chain evidence is false (a
    /// Bitcoin attestation that does not match its block, a proof or
    /// transaction for another digest, another sender);
    /// [`AuditError::is_not_configured`] without the needed back end;
    /// [`AuditError::InvalidRecord`] for an anchor that was never submitted;
    /// network failures as [`AuditError::ExportError`].
    pub async fn verify(
        &self,
        anchor: &BlockchainAnchor,
        record: &AuditRecord,
    ) -> AuditResult<AnchorStatus> {
        let root = anchor.check_binding(record)?;
        #[cfg(not(any(feature = "net", feature = "opentimestamps")))]
        let _ = root;
        match anchor.anchor_method() {
            #[cfg(feature = "opentimestamps")]
            Some(batch::ANCHOR_METHOD_OPENTIMESTAMPS) => self.verify_ots(anchor, &root).await,
            #[cfg(not(feature = "opentimestamps"))]
            Some(super::batch::ANCHOR_METHOD_OPENTIMESTAMPS) => Err(AuditError::unsupported(
                "OpenTimestamps verification (cargo feature `opentimestamps` of legalis-audit)",
            )),
            #[cfg(feature = "net")]
            Some(batch::ANCHOR_METHOD_ETHEREUM) => self.verify_ethereum(anchor, &root).await,
            #[cfg(not(feature = "net"))]
            Some(super::batch::ANCHOR_METHOD_ETHEREUM) => Err(AuditError::unsupported(
                "Ethereum verification (cargo feature `net` of legalis-audit)",
            )),
            Some(super::batch::ANCHOR_METHOD_NONE) => Err(AuditError::InvalidRecord(
                "the anchor was never submitted to a chain".into(),
            )),
            other => Err(AuditError::InvalidRecord(format!(
                "unknown anchor method {:?}",
                other.unwrap_or("<none>")
            ))),
        }
    }

    /// [`Self::verify`], and on confirmation records the block number, block
    /// hash and confirmations in `anchor`.
    ///
    /// # Errors
    ///
    /// As [`Self::verify`]; `anchor` is changed only on success.
    pub async fn confirm(
        &self,
        anchor: &mut BlockchainAnchor,
        record: &AuditRecord,
    ) -> AuditResult<AnchorStatus> {
        let status = self.verify(anchor, record).await?;
        if let AnchorStatus::Confirmed(c) = &status {
            anchor.block_number = Some(c.block_number);
            anchor.block_hash = Some(c.block_hash.clone());
            if let Some(n) = c.confirmations {
                anchor.confirmations = u32::try_from(n).unwrap_or(u32::MAX);
            }
        }
        Ok(status)
    }

    #[cfg(feature = "opentimestamps")]
    async fn verify_ots(
        &self,
        anchor: &BlockchainAnchor,
        root: &[u8; 32],
    ) -> AuditResult<AnchorStatus> {
        use legalis_net::opentimestamps::{OtsError, VerificationStatus};
        let verifier = self
            .ots
            .as_ref()
            .ok_or_else(|| AuditError::not_configured("OpenTimestamps header source"))?
            .clone()
            .min_confirmations(self.min_confirmations);
        let proof = super::ots::stored_proof(anchor)?;
        let verification = verifier.verify_digest(&proof, root).await.map_err(|e| {
            match e.as_opentimestamps() {
                Some(OtsError::DigestMismatch) => AuditError::TamperDetected(
                    "the OpenTimestamps proof is for another digest than the anchored root".into(),
                ),
                _ => AuditError::from(e),
            }
        })?;
        match verification.status() {
            VerificationStatus::Confirmed(c) => Ok(AnchorStatus::Confirmed(AnchorConfirmation {
                block_number: u64::from(c.height),
                block_hash: c.block_hash.to_display_hex(),
                confirmations: c.confirmations,
                block_time: DateTime::<Utc>::from_timestamp(i64::from(c.block_time_unix), 0),
                sources: c.sources.clone(),
            })),
            VerificationStatus::Pending => Ok(AnchorStatus::Pending {
                reason: "no confirmed Bitcoin attestation yet".into(),
            }),
            VerificationStatus::Unverifiable => Ok(AnchorStatus::Unverifiable),
            VerificationStatus::Invalid { reason } => Err(AuditError::TamperDetected(format!(
                "OpenTimestamps proof: {reason}"
            ))),
            other => Err(AuditError::InvalidRecord(format!(
                "OpenTimestamps verification result not understood: {other:?}"
            ))),
        }
    }

    #[cfg(feature = "net")]
    async fn verify_ethereum(
        &self,
        anchor: &BlockchainAnchor,
        root: &[u8; 32],
    ) -> AuditResult<AnchorStatus> {
        use legalis_crypto::secp256k1::EthereumAddress;
        use legalis_net::ethereum::{AnchorExpectation, TxHash};
        let client = self
            .ethereum
            .as_ref()
            .ok_or_else(|| AuditError::not_configured("Ethereum node"))?;
        super::ethereum::check_chain(client, anchor.network, self.custom_chain_id).await?;
        let hash: TxHash = anchor
            .transaction_hash
            .parse()
            .map_err(|e| AuditError::InvalidRecord(format!("anchor transaction hash: {e}")))?;
        let sender: EthereumAddress = anchor
            .metadata
            .get(batch::ETHEREUM_SENDER_KEY)
            .ok_or_else(|| AuditError::InvalidRecord("anchor names no Ethereum sender".into()))?
            .parse()
            .map_err(|e| AuditError::InvalidRecord(format!("anchor Ethereum sender: {e}")))?;
        if client.transaction_receipt(hash).await?.is_none() {
            return Ok(AnchorStatus::Pending {
                reason: format!("{hash} is not mined yet"),
            });
        }
        let verified = client
            .verify_anchor(hash, root, &AnchorExpectation::new().sender(sender))
            .await
            .map_err(|e| match e.as_ethereum() {
                Some(legalis_net::ethereum::EthereumError::AnchorMismatch { reason, .. }) => {
                    AuditError::TamperDetected(format!("Ethereum anchor: {reason}"))
                }
                _ => AuditError::from(e),
            })?;
        if verified.confirmations() < self.min_confirmations {
            return Ok(AnchorStatus::Pending {
                reason: format!(
                    "{} confirmations, {} required",
                    verified.confirmations(),
                    self.min_confirmations
                ),
            });
        }
        Ok(AnchorStatus::Confirmed(AnchorConfirmation {
            block_number: verified.block_number(),
            block_hash: verified.block_hash().to_string(),
            confirmations: Some(verified.confirmations()),
            block_time: None,
            sources: Vec::new(),
        }))
    }
}
