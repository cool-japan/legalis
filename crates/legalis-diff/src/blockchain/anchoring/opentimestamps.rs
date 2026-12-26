//! Anchoring in Bitcoin through OpenTimestamps calendars.

use super::payload_digest;
use crate::blockchain::{AnchorReceipt, ChainAnchor};
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffError, DiffResult};
use legalis_net::opentimestamps::{
    CalendarClient, Confirmation, DetachedTimestamp, FileHashOp, VerificationStatus, Verifier,
};
use std::collections::BTreeMap;

/// A [`ChainAnchor`] in Bitcoin.
///
/// `anchor` sends a blinded commitment to the calendar servers and is
/// [`pending`](DiffError::is_pending) until they have it in a Bitcoin block,
/// which takes hours. Then the receipt states the block hash as `anchor_id`,
/// the block height as `height` and the time of the block as `timestamp`
/// (the clock of the miner, exact to about two hours). The proof is what
/// convinces others: store [`Self::proof`], also while it is pending.
#[derive(Debug)]
pub struct OpenTimestampsAnchor {
    calendars: Option<CalendarClient>,
    verifier: Verifier,
    network: String,
    proofs: BTreeMap<String, DetachedTimestamp>,
    receipts: BTreeMap<String, AnchorReceipt>,
}

impl OpenTimestampsAnchor {
    /// Anchors through `calendars` and checks blocks with `verifier`, which
    /// needs at least one header source.
    #[must_use]
    pub fn new(calendars: CalendarClient, verifier: Verifier) -> Self {
        Self {
            calendars: Some(calendars),
            ..Self::verifying(verifier)
        }
    }

    /// Checks stored proofs only: `anchor` of a new payload is
    /// [`ServiceError::NotConfigured`].
    #[must_use]
    pub fn verifying(verifier: Verifier) -> Self {
        Self {
            calendars: None,
            verifier,
            network: "opentimestamps:bitcoin".to_string(),
            proofs: BTreeMap::new(),
            receipts: BTreeMap::new(),
        }
    }

    /// The proof of a payload in the `.ots` format, confirmed or not.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the proof cannot be encoded.
    pub fn proof(&self, payload_hash: &str) -> ServiceResult<Option<Vec<u8>>> {
        self.proofs
            .get(payload_hash)
            .map(|proof| Ok(proof.to_bytes()?))
            .transpose()
    }

    /// Takes over a stored proof. It is verified by the next `anchor`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the proof is malformed or for another
    /// payload.
    pub fn import(&mut self, payload_hash: &str, proof: &[u8]) -> ServiceResult<()> {
        let proof = DetachedTimestamp::parse(proof)?;
        if proof.file_hash() != FileHashOp::Sha256 {
            return Err(ServiceError::invalid(
                "the OpenTimestamps proof does not start from a SHA-256 digest",
            ));
        }
        proof.check_digest(&payload_digest(payload_hash)?)?;
        self.receipts.remove(payload_hash);
        self.proofs.insert(payload_hash.to_string(), proof);
        Ok(())
    }

    /// [`ChainAnchor::anchor`] with the error type of this crate's
    /// integrations.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Pending`] until the proof leads to a confirmed block;
    /// [`ServiceError::NotConfigured`] without calendars for a new payload;
    /// [`ServiceError::Integrity`] when the proof does not match its block.
    pub fn try_anchor(&mut self, payload_hash: &str) -> ServiceResult<AnchorReceipt> {
        let digest = payload_digest(payload_hash)?;
        if let Some(receipt) = self.receipts.get(payload_hash) {
            return Ok(receipt.clone());
        }
        block_on_scoped(self.anchor_async(payload_hash, &digest))?
    }

    async fn anchor_async(
        &mut self,
        payload_hash: &str,
        digest: &[u8],
    ) -> ServiceResult<AnchorReceipt> {
        if !self.proofs.contains_key(payload_hash) {
            let calendars = self
                .calendars
                .as_ref()
                .ok_or_else(|| ServiceError::not_configured("OpenTimestamps calendars"))?;
            let mut proof = DetachedTimestamp::for_digest(FileHashOp::Sha256, digest)?;
            calendars.stamp(&mut proof).await?;
            self.proofs.insert(payload_hash.to_string(), proof);
            return Err(pending("sent to the calendars, not in a block yet"));
        }
        let proof = self
            .proofs
            .get_mut(payload_hash)
            .ok_or_else(|| ServiceError::Internal("the proof is missing".to_string()))?;
        let confirmation = match confirmation(&self.verifier, proof, digest).await? {
            Some(confirmation) => confirmation,
            None => {
                let Some(calendars) = &self.calendars else {
                    return Err(pending("the proof is not in a confirmed block yet"));
                };
                let report = calendars.upgrade(proof).await?;
                confirmation(&self.verifier, proof, digest)
                    .await?
                    .ok_or_else(|| match report.failures.first() {
                        Some(failure) => pending(&format!("a calendar failed: {failure}")),
                        None => pending("the proof is not in a confirmed block yet"),
                    })?
            }
        };
        let receipt = AnchorReceipt {
            payload_hash: payload_hash.to_string(),
            anchor_id: confirmation.block_hash.to_display_hex(),
            height: u64::from(confirmation.height),
            timestamp: u64::from(confirmation.block_time_unix),
            network: self.network.clone(),
        };
        self.receipts
            .insert(payload_hash.to_string(), receipt.clone());
        Ok(receipt)
    }
}

fn pending(what: &str) -> ServiceError {
    ServiceError::Pending(what.to_string())
}

/// The block that confirms a proof; `None` while there is none.
async fn confirmation(
    verifier: &Verifier,
    proof: &DetachedTimestamp,
    digest: &[u8],
) -> ServiceResult<Option<Confirmation>> {
    let verification = verifier.verify_digest(proof, digest).await?;
    match verification.status() {
        VerificationStatus::Confirmed(confirmation) => Ok(Some(confirmation.clone())),
        VerificationStatus::Pending => Ok(None),
        VerificationStatus::Unverifiable => Err(ServiceError::unsupported(
            "OpenTimestamps attestations other than Bitcoin",
        )),
        VerificationStatus::Invalid { reason } => Err(ServiceError::Integrity(format!(
            "the proof does not match its block: {reason}"
        ))),
        other => Err(ServiceError::Integrity(format!(
            "unexpected verdict on the proof: {other:?}"
        ))),
    }
}

impl ChainAnchor for OpenTimestampsAnchor {
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        self.try_anchor(payload_hash).map_err(DiffError::from)
    }

    fn is_anchored(&self, payload_hash: &str) -> bool {
        self.receipts.contains_key(payload_hash)
    }

    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt> {
        self.receipts.get(payload_hash).cloned()
    }

    fn network(&self) -> &str {
        &self.network
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_net::http::HttpClient;
    use legalis_net::opentimestamps::{BitcoinNetwork, HeaderSource};
    use legalis_net::test_util::opentimestamps::{
        HELLO_WORLD_OTS, MockCalendar, MockEsplora, mine_regtest_header,
    };

    fn verifier(esplora: &MockEsplora) -> Verifier {
        let http = HttpClient::new(&esplora.client_options()).expect("http");
        Verifier::new()
            .network(BitcoinNetwork::Regtest)
            .source(HeaderSource::esplora(http, &esplora.base_url()).expect("source"))
    }

    #[test]
    fn a_receipt_is_a_confirmed_block() {
        let calendar = MockCalendar::start().expect("calendar");
        let esplora = MockEsplora::start().expect("esplora");
        let http = HttpClient::new(&calendar.client_options()).expect("http");
        let calendars = CalendarClient::new(http)
            .and_then(|client| client.calendars([calendar.url()]))
            .expect("client")
            .min_accepted(1);
        let mut anchor = OpenTimestampsAnchor::new(calendars, verifier(&esplora));

        for _ in 0..2 {
            assert!(anchor.anchor("diff-1").expect_err("no block").is_pending());
        }
        assert_eq!(calendar.submissions().len(), 1);
        assert!(!anchor.is_anchored("diff-1"));

        let stored = anchor.proof("diff-1").expect("encodes").expect("pending");
        let header = calendar
            .mine_block(100, 1_700_000_000)
            .expect("mined")
            .expect("a submission");
        esplora.add_header(100, header.clone());
        esplora.set_tip(100);
        let receipt = anchor.anchor("diff-1").expect("confirmed");
        assert_eq!((receipt.height, receipt.timestamp), (100, 1_700_000_000));
        assert_eq!(receipt.anchor_id, header.block_hash().to_display_hex());

        // Others check the complete proof without a calendar.
        let complete = anchor.proof("diff-1").expect("encodes").expect("complete");
        let mut other = OpenTimestampsAnchor::verifying(verifier(&esplora));
        assert!(other.import("diff-2", &complete).is_err());
        assert!(other.import("diff-1", HELLO_WORLD_OTS).is_err());
        other.import("diff-1", &stored).expect("own payload");
        assert!(other.anchor("diff-1").expect_err("pending").is_pending());
        other.import("diff-1", &complete).expect("own payload");
        assert_eq!(other.anchor("diff-1").expect("confirmed"), receipt);
        assert!(
            other
                .try_anchor("diff-3")
                .expect_err("no calendars")
                .is_not_configured()
        );

        // A block that does not contain the proof.
        let foreign = MockEsplora::start().expect("esplora");
        let header = mine_regtest_header([7; 32], 1_700_000_000).expect("header");
        foreign.add_header(100, header);
        foreign.set_tip(100);
        let mut deceived = OpenTimestampsAnchor::verifying(verifier(&foreign));
        deceived.import("diff-1", &complete).expect("own payload");
        assert!(matches!(
            deceived.try_anchor("diff-1"),
            Err(ServiceError::Integrity(_))
        ));
    }
}
