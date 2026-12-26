//! Anchors and time stamps on an Ethereum chain (feature `ethereum`).
//!
//! An [`EthereumLedger`] records SHA-256 digests in transactions and reads
//! them back as [`RecordedRoot`]s, against which the types of
//! [`crate::blockchain`] are checked. A digest is recorded in one of two ways:
//!
//! - by a call of `anchor(bytes32)` of an [`AnchorContract`], when one is
//!   configured;
//! - otherwise in the data of a transaction of the account to itself, in the
//!   format of [`legalis_net::ethereum::anchor_calldata`]. No contract is
//!   needed.
//!
//! What a check says, and what it does not:
//!
//! - The transaction succeeded, carries exactly this digest, and has the
//!   required confirmations. Its time is that of its block.
//! - All of this is what the configured node reports; use one that you trust.
//! - Anyone can record any digest. *Who* did is checked only for a ledger
//!   with [`EthereumLedgerConfig::sender`].
//! - For a contract, that the transaction called it with the digest. What
//!   the contract did with it, only the contract can say:
//!   [`EthereumLedger::contract_confirms`].
//!
//! Ethereum prescribes the signature algorithm of transactions (ECDSA on
//! secp256k1); there is no post-quantum one.
//!
//! ```no_run
//! use legalis_crypto::secp256k1::Secp256k1SigningKey;
//! use legalis_lod::blockchain::ProvenanceChain;
//! use legalis_lod::ethereum_anchor::EthereumLedgerConfig;
//! use legalis_lod::ipld::Cid;
//! use legalis_net::{HttpClientOptions, http::HttpClient};
//!
//! # async fn run(key: Secp256k1SigningKey, cid: Cid) -> Result<(), Box<dyn std::error::Error>> {
//! let http = HttpClient::new(&HttpClientOptions::new())?;
//! let ledger = EthereumLedgerConfig::new()
//!     .endpoint(http, "https://node.example/rpc")
//!     .chain_id(11_155_111)
//!     .key(key)
//!     .build()?;
//!
//! let mut chain = ProvenanceChain::new();
//! // Store `prepared` before the next step: it can be completed again after
//! // a crash or a lost answer, without a second transaction.
//! let prepared = ledger.prepare(&chain.next_link(&cid)?).await?;
//! let recorded = ledger.complete(&prepared).await?;
//! chain.add_recorded(cid, &recorded, prepared.contract_address())?;
//! ledger.verify_chain(&chain).await?;
//! # Ok(())
//! # }
//! ```

use crate::blockchain::{
    AnchorContract, BlockchainAnchor, ProvenanceChain, RecordedRoot, TimestampBatch,
    TimestampProof, anchored_by_call, cid_digest,
};
use crate::ipld::Cid;
use crate::{LodError, LodResult};
use chrono::{DateTime, Utc};
use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::hash::Digest;
use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
use legalis_net::ethereum::{
    BlockTag, CallRequest, EthereumClient, EthereumError, SignedTransaction, TxHash, WaitOptions,
    anchor_calldata, parse_anchor_calldata,
};
use legalis_net::http::HttpClient;
use legalis_net::jsonrpc::JsonRpcClient;
use legalis_net::{NetError, TimeoutScope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;

/// Requests that change nothing: whatever happened, they can be repeated.
fn failed(error: NetError) -> LodError {
    if error.is_not_configured() {
        LodError::not_configured(error)
    } else {
        LodError::SerializationError(format!("Ethereum: {error}"))
    }
}

fn refused(reason: impl fmt::Display) -> LodError {
    LodError::SerializationError(format!("Ethereum: {reason}"))
}

/// Why a transaction could not be read.
enum ReadError {
    /// The node did not answer, or not with what was asked for.
    Net(NetError),
    /// The node answers for another state than the one it gave before.
    Inconsistent(String),
    /// What the node reports is no confirmed anchor.
    Definite(LodError),
}

impl From<NetError> for ReadError {
    fn from(error: NetError) -> Self {
        Self::Net(error)
    }
}

impl From<LodError> for ReadError {
    fn from(error: LodError) -> Self {
        Self::Definite(error)
    }
}

impl ReadError {
    /// For a check, which changes nothing.
    fn of_check(self) -> LodError {
        match self {
            Self::Net(error) => failed(error),
            Self::Inconsistent(what) => refused(what),
            Self::Definite(error) => error,
        }
    }

    /// For a transaction that was sent, or may have been by an earlier call.
    fn of_sent(self, hash: TxHash) -> LodError {
        match self {
            Self::Net(error) if error.is_not_configured() => failed(error),
            Self::Net(error) => LodError::outcome_unknown(format!("{hash}: {error}")),
            Self::Inconsistent(what) => LodError::outcome_unknown(format!("{hash}: {what}")),
            Self::Definite(error) => error,
        }
    }
}

/// The name of a chain in [`BlockchainAnchor::network`]: `ethereum` and
/// `polygon` for the main networks, `eip155:<chain id>` for all others.
pub fn network_name(chain_id: u64) -> String {
    match chain_id {
        1 => "ethereum".to_string(),
        137 => "polygon".to_string(),
        other => format!("eip155:{other}"),
    }
}

fn chain_id_of(network: &str) -> Option<u64> {
    match network {
        "ethereum" => Some(1),
        "polygon" => Some(137),
        other => {
            let digits = other.strip_prefix("eip155:")?;
            let id = digits.parse().ok()?;
            (digits == format!("{id}")).then_some(id)
        }
    }
}

fn address(text: &str) -> LodResult<EthereumAddress> {
    text.parse()
        .map_err(|e| LodError::InvalidUri(format!("the address {text:?}: {e}")))
}

/// What an [`EthereumLedger`] needs. A missing part is reported by
/// [`Self::build`].
#[derive(Default)]
pub struct EthereumLedgerConfig {
    endpoint: Option<(HttpClient, String)>,
    headers: Vec<(String, String)>,
    chain_id: Option<u64>,
    key: Option<Secp256k1SigningKey>,
    contract: Option<AnchorContract>,
    sender: Option<EthereumAddress>,
    wait: WaitOptions,
}

impl EthereumLedgerConfig {
    /// Nothing configured, one confirmation required.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The JSON-RPC endpoint of the node.
    #[must_use]
    pub fn endpoint(mut self, http: HttpClient, url: impl Into<String>) -> Self {
        self.endpoint = Some((http, url.into()));
        self
    }

    /// A header for every request, for example with an API key.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The chain the node has to be on, for example 1 for the main network.
    #[must_use]
    pub fn chain_id(mut self, chain_id: u64) -> Self {
        self.chain_id = Some(chain_id);
        self
    }

    /// The key of the account that sends (and pays for) the transactions.
    /// Reading and checking need none.
    #[must_use]
    pub fn key(mut self, key: Secp256k1SigningKey) -> Self {
        self.key = Some(key);
        self
    }

    /// The contract that records the digests. It must be of the configured
    /// chain.
    #[must_use]
    pub fn contract(mut self, contract: AnchorContract) -> Self {
        self.contract = Some(contract);
        self
    }

    /// Accepts only what this account recorded.
    #[must_use]
    pub fn sender(mut self, sender: EthereumAddress) -> Self {
        self.sender = Some(sender);
        self
    }

    /// The confirmations that are required, and how long
    /// [`EthereumLedger::complete`] waits for them.
    #[must_use]
    pub fn wait(mut self, wait: WaitOptions) -> Self {
        self.wait = wait;
        self
    }

    /// The ledger. Nothing is sent yet.
    ///
    /// # Errors
    ///
    /// One for which [`LodError::is_not_configured`] is true without an
    /// endpoint or a chain id; [`LodError::InvalidUri`] when the address of
    /// the contract is none; [`LodError::SerializationError`] for a URL or a
    /// header that cannot be used, and a contract of another network.
    pub fn build(self) -> LodResult<EthereumLedger> {
        let (http, url) = self
            .endpoint
            .ok_or_else(|| LodError::not_configured("the endpoint of an Ethereum node"))?;
        let chain_id = self
            .chain_id
            .ok_or_else(|| LodError::not_configured("the chain id of the Ethereum chain"))?;
        let mut client = EthereumClient::new(http.clone(), &url).map_err(failed)?;
        let mut blocks = JsonRpcClient::new(http, &url)
            .map_err(failed)?
            .idempotent(true);
        for (name, value) in &self.headers {
            client = client.header(name, value).map_err(failed)?;
            blocks = blocks.header(name, value).map_err(failed)?;
        }
        let contract = match self.contract {
            Some(contract) if chain_id_of(&contract.network) != Some(chain_id) => {
                return Err(refused(format!(
                    "the contract is on {:?}, not on {}",
                    contract.network,
                    network_name(chain_id)
                )));
            }
            Some(contract) => Some((address(&contract.address)?, contract)),
            None => None,
        };
        Ok(EthereumLedger {
            client,
            blocks,
            chain_id,
            key: self.key,
            contract,
            sender: self.sender,
            wait: self.wait,
        })
    }
}

/// A signed transaction that records a digest. It is no secret, but whoever
/// has it can send it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedAnchor {
    /// The transaction as it is sent, hexadecimal.
    raw: String,
    /// The contract it calls.
    contract: Option<String>,
}

impl PreparedAnchor {
    /// The hash of the transaction, by which it can be looked up.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the stored data are none.
    pub fn transaction_id(&self) -> LodResult<String> {
        Ok(self.decode()?.hash().to_string())
    }

    /// The address of the contract that the transaction calls, if any: the
    /// value for [`BlockchainAnchor::contract_address`].
    pub fn contract_address(&self) -> Option<String> {
        self.contract.clone()
    }

    fn decode(&self) -> LodResult<SignedTransaction> {
        let raw = hex_decode(&self.raw).map_err(refused)?;
        SignedTransaction::decode(&raw).map_err(failed)
    }
}

/// Records digests on an Ethereum chain and reads them back. See the
/// [module](self).
pub struct EthereumLedger {
    client: EthereumClient,
    /// For the calls that [`EthereumClient`] does not have.
    blocks: JsonRpcClient,
    chain_id: u64,
    key: Option<Secp256k1SigningKey>,
    contract: Option<(EthereumAddress, AnchorContract)>,
    sender: Option<EthereumAddress>,
    wait: WaitOptions,
}

impl fmt::Debug for EthereumLedger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the endpoint: its URL may have an API key.
        f.debug_struct("EthereumLedger")
            .field("network", &self.network())
            .field("contract", &self.contract_address())
            .field("sender", &self.sender)
            .finish_non_exhaustive()
    }
}

impl EthereumLedger {
    /// The name of the chain, see [`network_name`].
    pub fn network(&self) -> String {
        network_name(self.chain_id)
    }

    /// The address of the configured contract.
    pub fn contract_address(&self) -> Option<String> {
        self.contract
            .as_ref()
            .map(|(address, _)| address.to_checksum_string())
    }

    /// Refuses a node of another chain.
    async fn check_chain(&self) -> Result<(), ReadError> {
        let actual = self.client.chain_id().await?;
        if actual == self.chain_id {
            Ok(())
        } else {
            Err(ReadError::Definite(refused(format!(
                "the node is on chain {actual}, not on {}",
                self.chain_id
            ))))
        }
    }

    /// The digest that a transaction with these parts records, see
    /// [`Self::recorded`].
    fn root_in(
        &self,
        from: EthereumAddress,
        to: Option<EthereumAddress>,
        input: &[u8],
        contract: Option<EthereumAddress>,
    ) -> LodResult<Digest<32>> {
        if self.sender.is_some_and(|sender| sender != from) {
            return Err(refused("the transaction is of another account"));
        }
        match contract {
            Some(contract) if to == Some(contract) => anchored_by_call(input)
                .ok_or_else(|| refused("the transaction is no call of anchor(bytes32)")),
            Some(_) => Err(refused("the transaction does not call the contract")),
            None => {
                let digest = parse_anchor_calldata(input).map_err(failed)?;
                Digest::from_slice(&digest).map_err(refused)
            }
        }
    }

    /// Makes and signs the transaction that records a digest, without
    /// sending it. The fees are those the node suggests.
    ///
    /// The transaction has the next free place in the order of the account.
    /// Complete it before preparing another one, or both take the same place
    /// and only one of them can be mined.
    ///
    /// # Errors
    ///
    /// One for which [`LodError::is_not_configured`] is true without a key;
    /// [`LodError::SerializationError`] when the node is on another chain,
    /// cannot be reached, or refuses.
    pub async fn prepare(&self, root: &Digest<32>) -> LodResult<PreparedAnchor> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| LodError::not_configured("the signing key of an Ethereum account"))?;
        self.check_chain().await.map_err(ReadError::of_check)?;
        let account = key.ethereum_address();
        let (to, data) = match &self.contract {
            Some((address, contract)) => (*address, contract.anchor_calldata(root)),
            None => (account, anchor_calldata(root.as_bytes()).map_err(failed)?),
        };
        let transaction = self
            .client
            .prepare_transaction(account, Some(to), 0, data)
            .await
            .and_then(|transaction| transaction.sign(key))
            .map_err(failed)?;
        Ok(PreparedAnchor {
            raw: hex_encode(transaction.raw()),
            contract: self.contract_address(),
        })
    }

    /// Sends a prepared transaction, unless the node has it already, and
    /// waits until it has the required confirmations.
    ///
    /// Calling this again with the same [`PreparedAnchor`] never records
    /// anything twice.
    ///
    /// # Errors
    ///
    /// One for which [`LodError::is_pending`] is true when the time is up
    /// before the transaction is confirmed, and one for which
    /// [`LodError::is_outcome_unknown`] is true when the node could not be
    /// asked or its answer was lost, so that the transaction may be on its
    /// way or mined: call this again. Otherwise
    /// [`LodError::SerializationError`]: the node refused the transaction, it
    /// was mined and failed, or it does not fit this ledger and was not sent.
    pub async fn complete(&self, prepared: &PreparedAnchor) -> LodResult<RecordedRoot> {
        let transaction = prepared.decode()?;
        let hash = transaction.hash();
        if transaction.transaction().chain_id_value() != self.chain_id {
            return Err(refused(format!("{hash} is for another chain")));
        }
        let contract = prepared.contract.as_deref().map(address).transpose()?;
        let parts = transaction.transaction();
        self.root_in(
            transaction.sender(),
            parts.to_value(),
            parts.data_value(),
            contract,
        )?;
        let lost = |error: NetError| ReadError::Net(error).of_sent(hash);
        self.check_chain().await.map_err(|e| e.of_sent(hash))?;
        let known = self.client.transaction_by_hash(hash).await.map_err(lost)?;
        if known.is_none()
            && let Err(error) = self.client.send_raw_transaction(&transaction).await
        {
            if error.is_outcome_unknown() {
                return Err(lost(error));
            }
            // It may have arrived in the meantime, on another way.
            let known = self.client.transaction_by_hash(hash).await.map_err(lost)?;
            if known.is_none() {
                return Err(failed(error));
            }
        }
        match self.client.wait_for_receipt(hash, &self.wait).await {
            Ok(_) => {}
            Err(NetError::Timeout {
                scope: TimeoutScope::Wait,
                ..
            }) => {
                return Err(LodError::pending(format!(
                    "{hash} does not have {} confirmations yet",
                    self.wait.confirmations_value()
                )));
            }
            Err(NetError::Ethereum(error))
                if matches!(*error, EthereumError::TransactionReverted { .. }) =>
            {
                return Err(refused(error));
            }
            // It was sent; what became of it is not known.
            Err(error) => return Err(lost(error)),
        }
        self.read(hash, contract).await.map_err(|e| e.of_sent(hash))
    }

    /// Reads what a transaction records. With the address of a contract, it
    /// must be a call of `anchor(bytes32)` of that contract; without, one with
    /// the data format of [`legalis_net::ethereum::anchor_calldata`].
    ///
    /// # Errors
    ///
    /// One for which [`LodError::is_pending`] is true when the node does not
    /// know the transaction, or not as mined with the required
    /// confirmations; [`LodError::SerializationError`] when it failed,
    /// records nothing, or is of another sender than configured, and when the
    /// answers of the node do not fit together.
    pub async fn recorded(&self, tx_id: &str, contract: Option<&str>) -> LodResult<RecordedRoot> {
        let hash: TxHash = tx_id.parse().map_err(failed)?;
        let contract = contract.map(address).transpose()?;
        self.read(hash, contract).await.map_err(ReadError::of_check)
    }

    async fn read(
        &self,
        hash: TxHash,
        contract: Option<EthereumAddress>,
    ) -> Result<RecordedRoot, ReadError> {
        self.check_chain().await?;
        let receipt = self.client.transaction_receipt(hash).await?;
        let info = self.client.transaction_by_hash(hash).await?;
        let (Some(receipt), Some(info)) = (receipt, info) else {
            return Err(LodError::pending(format!("{hash} is not mined or unknown")).into());
        };
        if !receipt.is_success() {
            return Err(refused(format!("{hash} failed")).into());
        }
        if info.block_number() != Some(receipt.block_number())
            || info.from() != receipt.from()
            || info.to() != receipt.to()
        {
            return Err(ReadError::Inconsistent(format!(
                "the transaction and the receipt of {hash} do not agree"
            )));
        }
        let root = self.root_in(info.from(), info.to(), info.input(), contract)?;
        let block_number = receipt.block_number();
        let block_timestamp = self.block_time(receipt.block_hash(), block_number).await?;
        let head = self.client.block_number().await?;
        let confirmations = head
            .checked_sub(block_number)
            .map_or(0, |blocks| blocks.saturating_add(1));
        if confirmations < self.wait.confirmations_value().max(1) {
            return Err(LodError::pending(format!(
                "{hash} has {confirmations} confirmations of {}",
                self.wait.confirmations_value()
            ))
            .into());
        }
        Ok(RecordedRoot {
            network: self.network(),
            tx_id: hash.to_string(),
            block_number,
            block_timestamp,
            root,
        })
    }

    /// The time of a block, asked for by its hash.
    async fn block_time(&self, hash: TxHash, number: u64) -> Result<DateTime<Utc>, ReadError> {
        let block: Value = self
            .blocks
            .call("eth_getBlockByHash", json!([hash.to_string(), false]))
            .await?;
        time_in_block(&block, hash, number).map_err(ReadError::Inconsistent)
    }

    /// Whether the configured contract says that it has the digest, by its
    /// method `verify(bytes32)`.
    ///
    /// # Errors
    ///
    /// One for which [`LodError::is_not_configured`] is true without a
    /// contract; [`LodError::SerializationError`] when the call fails or the
    /// answer is no `bool`, for example because there is no contract at the
    /// address.
    pub async fn contract_confirms(&self, root: &Digest<32>) -> LodResult<bool> {
        let (address, contract) = self
            .contract
            .as_ref()
            .ok_or_else(|| LodError::not_configured("the contract that records the digests"))?;
        self.check_chain().await.map_err(ReadError::of_check)?;
        let call = CallRequest::new()
            .to(*address)
            .data(contract.verify_calldata(root));
        let answer = self
            .client
            .call(&call, BlockTag::Latest)
            .await
            .map_err(failed)?;
        // The ABI has a bool as a number of 32 bytes.
        match answer.split_last() {
            Some((last @ (0 | 1), rest)) if rest.len() == 31 && rest.iter().all(|b| *b == 0) => {
                Ok(*last == 1)
            }
            _ => Err(refused("the contract did not answer with a bool")),
        }
    }

    /// Records the digest of a content identifier: [`Self::prepare`] and
    /// [`Self::complete`] in one. When this fails, whether the transaction
    /// was sent can only be told from the error; use the two steps when that
    /// matters.
    ///
    /// # Errors
    ///
    /// Those of [`cid_digest`] and of the two steps.
    pub async fn anchor(&self, cid: &Cid) -> LodResult<BlockchainAnchor> {
        let prepared = self.prepare(&cid_digest(cid)?).await?;
        let recorded = self.complete(&prepared).await?;
        let mut anchor = BlockchainAnchor::from_recorded(cid.clone(), &recorded)?;
        anchor.contract_address = prepared.contract_address();
        Ok(anchor)
    }

    /// Time-stamps digests with one transaction, as [`Self::anchor`] does
    /// for one identifier.
    ///
    /// # Errors
    ///
    /// Those of [`TimestampBatch::new`] and of the two steps.
    pub async fn timestamp(&self, hashes: &[Digest<32>]) -> LodResult<Vec<TimestampProof>> {
        let batch = TimestampBatch::new(hashes)?;
        let prepared = self.prepare(&batch.root()).await?;
        batch.proofs(&self.complete(&prepared).await?)
    }

    /// [`Self::recorded`] for something that names a network and a
    /// transaction in its own words, which the result has as well.
    async fn recorded_for(
        &self,
        network: &str,
        tx_id: &str,
        contract: Option<&str>,
    ) -> LodResult<RecordedRoot> {
        if chain_id_of(network) != Some(self.chain_id) {
            return Err(refused(format!(
                "the anchor is on {network:?}, the ledger on {}",
                self.network()
            )));
        }
        let mut recorded = self.recorded(tx_id, contract).await?;
        recorded.network = network.to_string();
        recorded.tx_id = tx_id.to_string();
        Ok(recorded)
    }

    /// Checks a time stamp against the chain. When a contract is configured,
    /// the digest must have been recorded with it.
    ///
    /// # Errors
    ///
    /// Those of [`Self::recorded`] and [`TimestampProof::verify_against`],
    /// and [`LodError::SerializationError`] for another network.
    pub async fn verify_timestamp(&self, proof: &TimestampProof) -> LodResult<()> {
        let contract = self.contract_address();
        let recorded = self
            .recorded_for(&proof.network, &proof.tx_id, contract.as_deref())
            .await?;
        proof.verify_against(&recorded)
    }

    /// Checks a single anchor against the chain. The contract is the one the
    /// anchor names.
    ///
    /// # Errors
    ///
    /// Those of [`Self::recorded`] and [`BlockchainAnchor::verify_against`],
    /// and [`LodError::SerializationError`] for another network.
    pub async fn verify_anchor(&self, anchor: &BlockchainAnchor) -> LodResult<()> {
        anchor.verify_against(&self.recorded_by(anchor).await?)
    }

    async fn recorded_by(&self, anchor: &BlockchainAnchor) -> LodResult<RecordedRoot> {
        let contract = anchor.contract_address.as_deref();
        self.recorded_for(&anchor.network, &anchor.tx_hash, contract)
            .await
    }

    /// Checks every anchor of a chain and the links between them. The
    /// contracts are those the anchors name.
    ///
    /// # Errors
    ///
    /// Those of [`Self::recorded`] and [`ProvenanceChain::verify_against`],
    /// and [`LodError::SerializationError`] for another network.
    pub async fn verify_chain(&self, chain: &ProvenanceChain) -> LodResult<()> {
        let mut recorded = VecDeque::new();
        for anchor in chain.all_anchors() {
            recorded.push_back(self.recorded_by(anchor).await?);
        }
        chain.verify_against(|anchor| {
            recorded
                .pop_front()
                .ok_or_else(|| refused(format!("{} was not read", anchor.tx_hash)))
        })
    }
}

/// The time in an answer to `eth_getBlockByHash`, if it is the block asked
/// for.
fn time_in_block(block: &Value, hash: TxHash, number: u64) -> Result<DateTime<Utc>, String> {
    let field = |name: &str| block.get(name).and_then(Value::as_str);
    let same = field("hash").and_then(|text| text.parse::<TxHash>().ok()) == Some(hash)
        && field("number").and_then(quantity) == Some(number);
    if !same {
        return Err(format!(
            "the node does not have the block {number} ({hash})"
        ));
    }
    field("timestamp")
        .and_then(quantity)
        .and_then(|seconds| DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0))
        .ok_or_else(|| format!("the block {number} has no valid time"))
}

/// A number as JSON-RPC of Ethereum has it: `0x`, no leading zeros.
fn quantity(text: &str) -> Option<u64> {
    let digits = text.strip_prefix("0x")?;
    let canonical = digits == "0" || !digits.starts_with('0');
    (canonical && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u64::from_str_radix(digits, 16).ok())?
}

#[cfg(test)]
mod tests;
