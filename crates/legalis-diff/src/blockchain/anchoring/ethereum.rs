//! Anchoring on an Ethereum chain.

use super::payload_digest;
use crate::blockchain::{AnchorReceipt, ChainAnchor};
use crate::runtime::{block_on_scoped, unix_seconds};
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffError, DiffResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::secp256k1::Secp256k1SigningKey;
use legalis_net::ethereum::{
    AnchorExpectation, EthereumClient, EthereumError, SignedTransaction, TxHash, VerifiedAnchor,
    WaitOptions, anchor_calldata,
};
use legalis_net::{NetError, TimeoutScope};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What an [`EthereumAnchor`] needs. A missing part is reported by
/// [`EthereumAnchorConfig::build`].
#[derive(Default)]
pub struct EthereumAnchorConfig {
    client: Option<EthereumClient>,
    key: Option<Secp256k1SigningKey>,
    chain_id: Option<u64>,
    wait: WaitOptions,
    clock: Option<Arc<dyn Clock>>,
}

impl EthereumAnchorConfig {
    /// No client, no key, no chain.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The node to talk to.
    #[must_use]
    pub fn client(mut self, client: EthereumClient) -> Self {
        self.client = Some(client);
        self
    }

    /// The key of the account that sends (and pays for) the transactions.
    #[must_use]
    pub fn key(mut self, key: Secp256k1SigningKey) -> Self {
        self.key = Some(key);
        self
    }

    /// The chain the node has to be on, for example 1 for the main network.
    #[must_use]
    pub fn chain_id(mut self, chain_id: u64) -> Self {
        self.chain_id = Some(chain_id);
        self
    }

    /// How many confirmations make a receipt, and how long
    /// [`ChainAnchor::anchor`] waits for them before it reports the anchor as
    /// pending.
    #[must_use]
    pub fn wait(mut self, wait: WaitOptions) -> Self {
        self.wait = wait;
        self
    }

    /// The clock for [`AnchorReceipt::timestamp`].
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// The anchor.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a client, a key or a chain id.
    pub fn build(self) -> ServiceResult<EthereumAnchor> {
        let missing = |what: &str| ServiceError::not_configured(format!("Ethereum {what}"));
        let chain_id = self.chain_id.ok_or_else(|| missing("chain id"))?;
        Ok(EthereumAnchor {
            client: self.client.ok_or_else(|| missing("node endpoint"))?,
            key: self.key.ok_or_else(|| missing("signing key"))?,
            chain_id,
            network: format!("eip155:{chain_id}"),
            wait: self.wait,
            clock: self.clock.unwrap_or_else(|| Arc::new(SystemClock)),
            state: EthereumAnchorState::default(),
        })
    }
}

/// What an [`EthereumAnchor`] has to remember across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EthereumAnchorState {
    /// Receipts by payload hash.
    receipts: BTreeMap<String, AnchorReceipt>,
    /// Signed transactions (raw, hex) by payload hash that were made and are
    /// not confirmed.
    pending: BTreeMap<String, String>,
}

/// A [`ChainAnchor`] on an Ethereum chain.
///
/// Each payload becomes one transaction of the account to itself, with value
/// 0 and [`legalis_net::ethereum::anchor_calldata`] of [`payload_digest`].
/// The receipt states the transaction hash as `anchor_id`, the number of the
/// block as `height`, `eip155:<chain id>` as `network`, and as `timestamp` the
/// time at which this process saw the required confirmations.
///
/// A transaction is signed and remembered before it is sent, and only that
/// one is sent again. To keep that across a crash, call
/// [`Self::prepare`], store [`Self::state`], then call
/// [`ChainAnchor::anchor`].
///
/// ```no_run
/// use legalis_crypto::secp256k1::Secp256k1SigningKey;
/// use legalis_diff::blockchain::ChainAnchor;
/// use legalis_diff::blockchain::anchoring::ethereum::EthereumAnchorConfig;
/// use legalis_net::http::HttpClient;
/// use legalis_net::{HttpClientOptions, ethereum::EthereumClient};
///
/// # fn run(key: Secp256k1SigningKey, diff_hash: &str) -> Result<(), Box<dyn std::error::Error>> {
/// let http = HttpClient::new(&HttpClientOptions::new())?;
/// let mut anchor = EthereumAnchorConfig::new()
///     .client(EthereumClient::new(http, "https://node.example/rpc")?)
///     .key(key)
///     .chain_id(11_155_111)
///     .build()?;
/// let receipt = anchor.anchor(diff_hash)?;
/// println!("{} in block {}", receipt.anchor_id, receipt.height);
/// # Ok(())
/// # }
/// ```
pub struct EthereumAnchor {
    client: EthereumClient,
    key: Secp256k1SigningKey,
    chain_id: u64,
    network: String,
    wait: WaitOptions,
    clock: Arc<dyn Clock>,
    state: EthereumAnchorState,
}

impl std::fmt::Debug for EthereumAnchor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EthereumAnchor")
            .field("network", &self.network)
            .field("account", &self.key.ethereum_address())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl EthereumAnchor {
    /// The receipts and the unconfirmed transactions, for storing them.
    #[must_use]
    pub fn state(&self) -> &EthereumAnchorState {
        &self.state
    }

    /// Continues with a stored state.
    ///
    /// The receipts are taken as they are: check them with [`Self::verify`]
    /// when the storage is not trusted.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] when a receipt is of another chain or
    /// payload, or a pending transaction is not one of this account for its
    /// payload.
    pub fn with_state(mut self, state: EthereumAnchorState) -> ServiceResult<Self> {
        for (payload, receipt) in &state.receipts {
            if *payload != receipt.payload_hash || receipt.network != self.network {
                return Err(ServiceError::Integrity(format!(
                    "the stored receipt of {payload} is of another payload or chain"
                )));
            }
        }
        for (payload, raw) in &state.pending {
            let transaction = decode(raw)?;
            if transaction.sender() != self.key.ethereum_address()
                || transaction.transaction().chain_id_value() != self.chain_id
                || transaction.transaction().data_value()
                    != anchor_calldata(&payload_digest(payload)?)?
            {
                return Err(ServiceError::Integrity(format!(
                    "the stored transaction of {payload} is not an anchor of this account"
                )));
            }
        }
        self.state = state;
        Ok(self)
    }

    /// Signs the transaction for a payload without sending it, unless there
    /// is one already.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when the node is on another chain than
    /// configured; [`ServiceError::Pending`] when a transaction prepared for
    /// another payload has to be sent first, because both would take the same
    /// place in the order of the account; and the errors of the calls made.
    pub fn prepare(&mut self, payload_hash: &str) -> ServiceResult<()> {
        let digest = payload_digest(payload_hash)?;
        block_on_scoped(self.prepare_async(payload_hash, &digest))?
    }

    async fn prepare_async(&mut self, payload_hash: &str, digest: &[u8]) -> ServiceResult<()> {
        if self.state.receipts.contains_key(payload_hash)
            || self.state.pending.contains_key(payload_hash)
        {
            return Ok(());
        }
        let node_chain = self.client.chain_id().await?;
        if node_chain != self.chain_id {
            return Err(ServiceError::Refused(format!(
                "the node is on chain {node_chain}, not on {}",
                self.chain_id
            )));
        }
        let account = self.key.ethereum_address();
        let transaction = self
            .client
            .prepare_transaction(account, Some(account), 0, anchor_calldata(digest)?)
            .await?;
        // The node does not know what was prepared and not sent.
        for (other, raw) in &self.state.pending {
            if decode(raw)?.transaction().nonce_value() == transaction.nonce_value() {
                return Err(ServiceError::Pending(format!(
                    "the transaction of {other} has to be sent first"
                )));
            }
        }
        let transaction = transaction.sign(&self.key)?;
        self.state
            .pending
            .insert(payload_hash.to_string(), hex_encode(transaction.raw()));
        Ok(())
    }

    /// Gives up an unconfirmed transaction. Nothing else does, except that it
    /// was mined and failed: a node that refuses a transaction may have taken
    /// it before. Do this when it cannot be mined any more, for example because
    /// another one took its nonce. The next [`ChainAnchor::anchor`] makes a new
    /// one; the old one, if it was sent after all, may still be mined.
    pub fn abandon(&mut self, payload_hash: &str) -> bool {
        self.state.pending.remove(payload_hash).is_some()
    }

    /// Checks a receipt against the chain: the transaction is mined with the
    /// required confirmations in the block the receipt states, was sent by
    /// this account and carries exactly this payload.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] when the block or the chain is another one,
    /// and the errors of [`EthereumClient::verify_anchor`].
    pub fn verify(&self, receipt: &AnchorReceipt) -> ServiceResult<VerifiedAnchor> {
        let digest = payload_digest(&receipt.payload_hash)?;
        let hash: TxHash = receipt.anchor_id.parse()?;
        let verified = block_on_scoped(self.verify_async(hash, &digest))??;
        if receipt.network != self.network || verified.block_number() != receipt.height {
            return Err(ServiceError::Integrity(format!(
                "the receipt states {} block {}, the anchor is in {} block {}",
                receipt.network,
                receipt.height,
                self.network,
                verified.block_number()
            )));
        }
        Ok(verified)
    }

    async fn verify_async(&self, hash: TxHash, digest: &[u8]) -> ServiceResult<VerifiedAnchor> {
        let expectation = AnchorExpectation::new()
            .sender(self.key.ethereum_address())
            .min_confirmations(self.wait.confirmations_value());
        Ok(self
            .client
            .verify_anchor(hash, digest, &expectation)
            .await?)
    }

    /// [`ChainAnchor::anchor`] with the error type of this crate's
    /// integrations.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Pending`] when the transaction does not have the
    /// required confirmations yet; an error for which
    /// [`ServiceError::is_outcome_unknown`] is true when it is unknown whether
    /// the node took the transaction; the error of the node when it refused it
    /// (in both cases the next call sends the same one again, see
    /// [`Self::abandon`]);
    /// [`ServiceError::Refused`] when it was mined and failed.
    pub fn try_anchor(&mut self, payload_hash: &str) -> ServiceResult<AnchorReceipt> {
        let digest = payload_digest(payload_hash)?;
        if let Some(receipt) = self.state.receipts.get(payload_hash) {
            return Ok(receipt.clone());
        }
        block_on_scoped(self.anchor_async(payload_hash, &digest))?
    }

    async fn anchor_async(
        &mut self,
        payload_hash: &str,
        digest: &[u8],
    ) -> ServiceResult<AnchorReceipt> {
        self.prepare_async(payload_hash, digest).await?;
        let raw = self.state.pending.get(payload_hash).ok_or_else(|| {
            ServiceError::Internal("the prepared transaction is missing".to_string())
        })?;
        let transaction = decode(raw)?;
        let hash = transaction.hash();
        // Sending the same bytes twice is harmless, but a node refuses what it
        // already has, so ask first.
        if self.client.transaction_by_hash(hash).await?.is_none()
            && let Err(error) = self.client.send_raw_transaction(&transaction).await
        {
            if error.is_outcome_unknown() {
                return Err(error.into());
            }
            if self.client.transaction_by_hash(hash).await?.is_none() {
                return Err(error.into());
            }
        }
        match self.client.wait_for_receipt(hash, &self.wait).await {
            Ok(_) => {}
            Err(NetError::Timeout {
                scope: TimeoutScope::Wait,
                ..
            }) => {
                return Err(ServiceError::Pending(format!(
                    "transaction {hash} does not have {} confirmations yet",
                    self.wait.confirmations_value()
                )));
            }
            Err(NetError::Ethereum(error))
                if matches!(*error, EthereumError::TransactionReverted { .. }) =>
            {
                self.state.pending.remove(payload_hash);
                return Err(ServiceError::Refused(error.to_string()));
            }
            Err(error) => return Err(error.into()),
        }
        let verified = self.verify_async(hash, digest).await?;
        let receipt = AnchorReceipt {
            payload_hash: payload_hash.to_string(),
            anchor_id: hash.to_string(),
            height: verified.block_number(),
            timestamp: unix_seconds(self.clock.as_ref()),
            network: self.network.clone(),
        };
        self.state.pending.remove(payload_hash);
        self.state
            .receipts
            .insert(payload_hash.to_string(), receipt.clone());
        Ok(receipt)
    }
}

fn decode(raw: &str) -> ServiceResult<SignedTransaction> {
    let raw = hex_decode(raw)?;
    Ok(SignedTransaction::decode(&raw)?)
}

impl ChainAnchor for EthereumAnchor {
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        self.try_anchor(payload_hash).map_err(DiffError::from)
    }

    fn is_anchored(&self, payload_hash: &str) -> bool {
        self.state.receipts.contains_key(payload_hash)
    }

    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt> {
        self.state.receipts.get(payload_hash).cloned()
    }

    fn network(&self) -> &str {
        &self.network
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::clock::FixedClock;
    use legalis_net::http::HttpClient;
    use legalis_net::test_util::ethereum::{EthFault, MockEthereumNode};
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    use serde_json::{Value, json};
    use std::time::Duration;

    const CHAIN: u64 = 31_337;

    fn anchor_on(node: &MockEthereumNode, confirmations: u64) -> EthereumAnchor {
        let http = HttpClient::new(&node.client_options()).expect("http");
        EthereumAnchorConfig::new()
            .client(EthereumClient::new(http, &node.url()).expect("client"))
            .key(Secp256k1SigningKey::from_bytes(&[42; 32]).expect("key"))
            .chain_id(CHAIN)
            .wait(
                WaitOptions::new()
                    .confirmations(confirmations)
                    .poll_interval(Duration::from_millis(1))
                    .timeout(Duration::from_millis(5)),
            )
            .clock(Arc::new(
                FixedClock::from_unix_seconds(1_700_000_000).expect("clock"),
            ))
            .build()
            .expect("configured")
    }

    #[test]
    fn a_missing_part_is_not_configured() {
        let error = EthereumAnchorConfig::new().build().expect_err("incomplete");
        assert!(error.is_not_configured());
    }

    #[test]
    fn a_receipt_is_a_mined_transaction() {
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(true);
        let mut anchor = anchor_on(&node, 1);
        let receipt = anchor.anchor("diff-1").expect("anchored");
        assert_eq!(anchor.anchor("diff-1").expect("again"), receipt);
        let mined = node.mined_transactions();
        assert_eq!(mined.len(), 1);
        assert_eq!(receipt.anchor_id, mined[0].hash().to_string());
        assert_eq!(receipt.timestamp, 1_700_000_000);
        assert_eq!(receipt.network, "eip155:31337");
        assert!(anchor.verify(&receipt).is_ok());

        for change in [
            |r: &mut AnchorReceipt| r.payload_hash = "diff-2".into(),
            |r: &mut AnchorReceipt| r.height += 1,
            |r: &mut AnchorReceipt| r.anchor_id = format!("0x{}", "11".repeat(32)),
        ] {
            let mut forged = receipt.clone();
            change(&mut forged);
            assert!(anchor.verify(&forged).is_err());
        }
        let resumed = anchor_on(&node, 1)
            .with_state(anchor.state().clone())
            .expect("own state");
        assert!(resumed.is_anchored("diff-1"));
    }

    #[test]
    fn an_unmined_transaction_is_pending_and_sent_once() {
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(false);
        let mut anchor = anchor_on(&node, 2);
        assert!(anchor.anchor("diff-1").expect_err("pending").is_pending());
        assert!(!anchor.is_anchored("diff-1"));
        node.mine_block();
        // One confirmation of two.
        assert!(anchor.anchor("diff-1").expect_err("pending").is_pending());

        // Another process continues from the stored state.
        let stored = serde_json::to_string(anchor.state()).expect("json");
        let state = serde_json::from_str(&stored).expect("state");
        let mut resumed = anchor_on(&node, 2).with_state(state).expect("own state");
        node.advance_blocks(1);
        let receipt = resumed.anchor("diff-1").expect("anchored");
        assert_eq!(node.mined_transactions().len(), 1);
        assert_eq!(receipt.height, 1);
    }

    #[test]
    fn an_unknown_outcome_is_passed_on_and_does_not_send_a_second_one() {
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(true);
        let mut anchor = anchor_on(&node, 1);
        anchor.prepare("diff-1").expect("prepared");
        node.set_fault(EthFault::WrongTransactionHash);
        let error = anchor.anchor("diff-1").expect_err("unknown");
        assert!(error.is_outcome_unknown(), "{error}");
        node.clear_fault();
        assert!(anchor.anchor("diff-1").is_ok());
        assert_eq!(node.mined_transactions().len(), 1);
    }

    #[test]
    fn two_prepared_transactions_do_not_take_one_place() {
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(true);
        let mut anchor = anchor_on(&node, 1);
        anchor.prepare("a").expect("prepared");
        let error = anchor.prepare("b").expect_err("same nonce");
        assert!(matches!(&error, ServiceError::Pending(text) if text.contains("of a ")));
        anchor.anchor("a").expect("anchored");
        anchor.prepare("b").expect("prepared");
        anchor.anchor("b").expect("anchored");
        assert_eq!(node.mined_transactions().len(), 2);
    }

    #[test]
    fn a_refused_transaction_is_kept_and_sent_again() {
        let server = MockHttpServer::start().expect("server");
        server.on("POST", "/").respond_with(|request| {
            let call: Value = request.json().unwrap_or_default();
            let mut reply = json!({"jsonrpc": "2.0", "id": call["id"]});
            if call["method"] == "eth_sendRawTransaction" {
                reply["error"] = json!({"code": -32000, "message": "limit exceeded"});
            } else {
                reply["result"] = Value::Null;
            }
            MockResponse::json(200, &reply)
        });
        // Prepared with a node that works, sent to one that refuses.
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(true);
        let mut anchor = anchor_on(&node, 1);
        anchor.prepare("diff-1").expect("prepared");
        let prepared = anchor.state().clone();
        let http = HttpClient::new(&server.client_options()).expect("http");
        let good = std::mem::replace(
            &mut anchor.client,
            EthereumClient::new(http, &server.url("/")).expect("client"),
        );
        for _ in 0..2 {
            assert!(!anchor.anchor("diff-1").expect_err("refused").is_pending());
            assert_eq!(anchor.state(), &prepared);
        }
        let sent: Vec<String> = server
            .requests()
            .iter()
            .map(|request| request.body_text())
            .filter(|body| body.contains("eth_sendRawTransaction"))
            .collect();
        assert_eq!(sent.len(), 2);
        assert!(
            sent.iter()
                .all(|body| body.contains(&prepared.pending["diff-1"]))
        );

        anchor.client = good;
        assert!(anchor.anchor("diff-1").is_ok());
        assert_eq!(node.mined_transactions().len(), 1);
    }

    #[test]
    fn a_wrong_chain_a_refusal_and_a_failure_give_no_receipt() {
        let node = MockEthereumNode::start(CHAIN).expect("node");
        node.auto_mine(true);
        let mut anchor = anchor_on(&node, 1);
        node.set_fault(EthFault::ReportChainId(1));
        assert!(anchor.anchor("diff-1").is_err());
        node.set_fault(EthFault::RpcError {
            code: -32000,
            message: "insufficient funds".into(),
        });
        assert!(anchor.anchor("diff-1").is_err());
        node.set_fault(EthFault::RevertTransactions);
        assert!(matches!(
            anchor.try_anchor("diff-1"),
            Err(ServiceError::Refused(_))
        ));
        assert!(!anchor.is_anchored("diff-1"));
        assert!(anchor.anchor("").is_err());
    }
}
