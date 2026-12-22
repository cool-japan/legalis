//! Typed Ethereum JSON-RPC calls over [`crate::jsonrpc::JsonRpcClient`].

use std::sync::Arc;
use std::time::Duration;

use legalis_crypto::secp256k1::EthereumAddress;
use serde_json::{Value, json};

use super::error::{EthereumError, invalid_value};
use super::quantity::{encode_data, parse_data, parse_quantity_u128};
use super::transaction::{Eip1559Transaction, SignedTransaction};
use super::types::{
    BlockTag, CallRequest, FeeHistory, TransactionInfo, TransactionReceipt, TxHash,
};
use crate::error::{NetError, TimeoutScope};
use crate::http::{Clock, HttpClient};
use crate::jsonrpc::JsonRpcClient;

/// Default pause between receipt polls.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Default limit for waiting on a receipt.
pub const DEFAULT_RECEIPT_TIMEOUT: Duration = Duration::from_secs(300);

/// How [`EthereumClient::wait_for_receipt`] waits.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::ethereum::WaitOptions;
///
/// let wait = WaitOptions::new().confirmations(3).poll_interval(Duration::from_secs(1));
/// assert_eq!(wait.confirmations_value(), 3);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitOptions {
    confirmations: u64,
    poll_interval: Duration,
    timeout: Duration,
}

impl Default for WaitOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitOptions {
    /// One confirmation (the including block), polling every
    /// [`DEFAULT_POLL_INTERVAL`], for at most [`DEFAULT_RECEIPT_TIMEOUT`].
    pub fn new() -> Self {
        Self {
            confirmations: 1,
            poll_interval: DEFAULT_POLL_INTERVAL,
            timeout: DEFAULT_RECEIPT_TIMEOUT,
        }
    }

    /// Blocks required on top of and including the including block
    /// (`1` = included). `0` is treated as `1`.
    pub fn confirmations(mut self, confirmations: u64) -> Self {
        self.confirmations = confirmations.max(1);
        self
    }

    /// Pause between polls.
    pub fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Give up after this long.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The required confirmations.
    pub fn confirmations_value(&self) -> u64 {
        self.confirmations
    }

    /// The poll interval.
    pub fn poll_interval_value(&self) -> Duration {
        self.poll_interval
    }

    /// The timeout.
    pub fn timeout_value(&self) -> Duration {
        self.timeout
    }
}

/// A client for one Ethereum JSON-RPC endpoint.
///
/// Read-only methods are retried by the HTTP layer on transient failures;
/// `eth_sendRawTransaction` is not (a duplicate submission is harmless on
/// Ethereum, but the node's answer to the first one would be lost).
/// Waiting uses the clock of the [`HttpClient`], so tests run instantly
/// with a manual clock.
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::ethereum::EthereumClient;
/// use legalis_net::http::HttpClient;
///
/// let http = HttpClient::new(&legalis_net::HttpClientOptions::new())?;
/// let eth = EthereumClient::new(http, "https://node.example/rpc")?;
/// let chain = eth.chain_id().await?;
/// let head = eth.block_number().await?;
/// # drop((chain, head));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct EthereumClient {
    read: JsonRpcClient,
    write: JsonRpcClient,
    clock: Arc<dyn Clock>,
}

impl EthereumClient {
    /// A client for the node at `url`. Redirects are not followed even if
    /// `http` would follow them (see [`Self::follow_redirects`]).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`]; the errors of
    /// [`HttpClient::without_redirects`].
    pub fn new(http: HttpClient, url: &str) -> Result<Self, NetError> {
        let clock = http.clock().clone();
        let write = JsonRpcClient::new(http, url)?;
        let read = write.clone().idempotent(true);
        Ok(Self { read, write, clock })
    }

    /// Follow redirects as the [`HttpClient`] given to [`Self::new`] is
    /// configured to. Off by default: a followed redirect would hand signed
    /// raw transactions and API-key headers to another origin; a `3xx`
    /// answer is then [`NetError::Status`].
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.read = self.read.follow_redirects(follow);
        self.write = self.write.follow_redirects(follow);
        self
    }

    /// Send `name: value` with every request (an API key header, for
    /// example). The value never appears in errors or logs.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`].
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, NetError> {
        self.read = self.read.header(name, value)?;
        self.write = self.write.header(name, value)?;
        Ok(self)
    }

    async fn read_value(&self, method: &str, params: Value) -> Result<Value, NetError> {
        self.read.call(method, params).await
    }

    async fn read_quantity(&self, method: &str, params: Value) -> Result<u128, NetError> {
        let value = self.read_value(method, params).await?;
        let text = value
            .as_str()
            .ok_or_else(|| invalid_value(method, "result is not a string"))?;
        parse_quantity_u128(method, text)
    }

    /// `eth_chainId`.
    ///
    /// # Errors
    ///
    /// [`NetError::Rpc`] from the node, [`NetError::Ethereum`] for a
    /// malformed result, and the transport errors of [`HttpClient::send`].
    pub async fn chain_id(&self) -> Result<u64, NetError> {
        let value = self.read_quantity("eth_chainId", json!([])).await?;
        u64::try_from(value).map_err(|_| invalid_value("eth_chainId", "wider than 64 bits"))
    }

    /// `eth_blockNumber`.
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn block_number(&self) -> Result<u64, NetError> {
        let value = self.read_quantity("eth_blockNumber", json!([])).await?;
        u64::try_from(value).map_err(|_| invalid_value("eth_blockNumber", "wider than 64 bits"))
    }

    /// `eth_getTransactionCount`: the next nonce of `address` at `block`
    /// (use [`BlockTag::Pending`] to count transactions in the pool).
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn transaction_count(
        &self,
        address: EthereumAddress,
        block: BlockTag,
    ) -> Result<u64, NetError> {
        let params = json!([encode_data(address.as_bytes()), block.to_json()]);
        let value = self
            .read_quantity("eth_getTransactionCount", params)
            .await?;
        u64::try_from(value)
            .map_err(|_| invalid_value("eth_getTransactionCount", "wider than 64 bits"))
    }

    /// `eth_estimateGas`.
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`]; a call that would revert is
    /// [`NetError::Rpc`].
    pub async fn estimate_gas(&self, call: &CallRequest) -> Result<u64, NetError> {
        let value = self
            .read_quantity("eth_estimateGas", json!([call.to_json()]))
            .await?;
        u64::try_from(value).map_err(|_| invalid_value("eth_estimateGas", "wider than 64 bits"))
    }

    /// `eth_maxPriorityFeePerGas`: the node's suggested tip.
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn max_priority_fee_per_gas(&self) -> Result<u128, NetError> {
        self.read_quantity("eth_maxPriorityFeePerGas", json!([]))
            .await
    }

    /// `eth_feeHistory` for `block_count` blocks ending at `newest`, with
    /// the given reward percentiles (may be empty).
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn fee_history(
        &self,
        block_count: u64,
        newest: BlockTag,
        percentiles: &[f64],
    ) -> Result<FeeHistory, NetError> {
        let params = json!([
            super::quantity::encode_quantity(u128::from(block_count)),
            newest.to_json(),
            percentiles
        ]);
        let value = self.read_value("eth_feeHistory", params).await?;
        FeeHistory::from_json(&value)
    }

    /// `eth_call`: execute without a transaction and return the output.
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`]; a revert is [`NetError::Rpc`] with the
    /// revert data in `data`.
    pub async fn call(&self, call: &CallRequest, block: BlockTag) -> Result<Vec<u8>, NetError> {
        let value = self
            .read_value("eth_call", json!([call.to_json(), block.to_json()]))
            .await?;
        let text = value
            .as_str()
            .ok_or_else(|| invalid_value("eth_call", "result is not a string"))?;
        parse_data("eth_call", text)
    }

    /// `eth_sendRawTransaction`. The hash the node returns must equal the
    /// hash of the bytes sent.
    ///
    /// # Errors
    ///
    /// [`NetError::Rpc`] when the node rejects the transaction (nonce too
    /// low, fee too low, ...), [`NetError::Ethereum`] for a different hash,
    /// and the transport errors of [`HttpClient::send`].
    pub async fn send_raw_transaction(
        &self,
        transaction: &SignedTransaction,
    ) -> Result<TxHash, NetError> {
        let value: Value = self
            .write
            .call(
                "eth_sendRawTransaction",
                json!([encode_data(transaction.raw())]),
            )
            .await?;
        let text = value
            .as_str()
            .ok_or_else(|| invalid_value("eth_sendRawTransaction", "result is not a string"))?;
        let remote: TxHash = text.parse()?;
        if remote != transaction.hash() {
            return Err(EthereumError::HashMismatch {
                local: transaction.hash().to_string(),
                remote: remote.to_string(),
            }
            .into());
        }
        Ok(remote)
    }

    /// `eth_getTransactionReceipt`; `None` while the transaction is not
    /// mined (or unknown).
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn transaction_receipt(
        &self,
        hash: TxHash,
    ) -> Result<Option<TransactionReceipt>, NetError> {
        let value = self
            .read_value("eth_getTransactionReceipt", json!([hash.to_string()]))
            .await?;
        if value.is_null() {
            return Ok(None);
        }
        let receipt = TransactionReceipt::from_json(&value)?;
        if receipt.transaction_hash() != hash {
            return Err(invalid_value(
                "eth_getTransactionReceipt",
                "receipt is for another transaction",
            ));
        }
        Ok(Some(receipt))
    }

    /// `eth_getTransactionByHash`; `None` when the node does not know it.
    ///
    /// # Errors
    ///
    /// As [`Self::chain_id`].
    pub async fn transaction_by_hash(
        &self,
        hash: TxHash,
    ) -> Result<Option<TransactionInfo>, NetError> {
        let value = self
            .read_value("eth_getTransactionByHash", json!([hash.to_string()]))
            .await?;
        if value.is_null() {
            return Ok(None);
        }
        let info = TransactionInfo::from_json(&value)?;
        if info.hash() != hash {
            return Err(invalid_value(
                "eth_getTransactionByHash",
                "reply is for another transaction",
            ));
        }
        Ok(Some(info))
    }

    /// Poll until `hash` has a receipt with the requested confirmations,
    /// pausing with the client's clock between polls.
    ///
    /// # Errors
    ///
    /// [`NetError::Timeout`] (scope [`TimeoutScope::Wait`]) when the
    /// timeout passes, [`NetError::Ethereum`] when the transaction
    /// reverted, and the errors of the calls made.
    pub async fn wait_for_receipt(
        &self,
        hash: TxHash,
        options: &WaitOptions,
    ) -> Result<TransactionReceipt, NetError> {
        let start = self.clock.now();
        loop {
            if let Some(receipt) = self.transaction_receipt(hash).await? {
                if !receipt.is_success() {
                    return Err(EthereumError::TransactionReverted {
                        hash: hash.to_string(),
                        block: receipt.block_number(),
                    }
                    .into());
                }
                let head = self.block_number().await?;
                let confirmations = head
                    .checked_sub(receipt.block_number())
                    .map_or(0, |d| d.saturating_add(1));
                if confirmations >= options.confirmations {
                    return Ok(receipt);
                }
            }
            let elapsed = self.clock.now().saturating_duration_since(start);
            if elapsed.saturating_add(options.poll_interval) > options.timeout {
                return Err(NetError::Timeout {
                    target: format!("receipt of {hash}"),
                    scope: TimeoutScope::Wait,
                    after: options.timeout,
                });
            }
            self.clock.sleep(options.poll_interval).await;
        }
    }

    /// Fill in chain id, nonce (pending), gas limit (the estimate plus
    /// 10 %) and fees (the node's suggested tip; fee cap twice the next
    /// base fee plus the tip) for a transaction from `from`.
    ///
    /// # Errors
    ///
    /// The errors of the calls made; [`NetError::Ethereum`] when the node
    /// reports no base fee (a pre-London chain).
    pub async fn prepare_transaction(
        &self,
        from: EthereumAddress,
        to: Option<EthereumAddress>,
        value: u128,
        data: Vec<u8>,
    ) -> Result<Eip1559Transaction, NetError> {
        let chain_id = self.chain_id().await?;
        let nonce = self.transaction_count(from, BlockTag::Pending).await?;
        let mut call = CallRequest::new()
            .from(from)
            .value(value)
            .data(data.clone());
        if let Some(to) = to {
            call = call.to(to);
        }
        let estimate = self.estimate_gas(&call).await?;
        let gas_limit = estimate.saturating_add(estimate / 10);
        let tip = self.max_priority_fee_per_gas().await?;
        let history = self.fee_history(1, BlockTag::Latest, &[]).await?;
        let base_fee = history
            .next_base_fee()
            .ok_or_else(|| invalid_value("eth_feeHistory", "no base fee (pre-London chain)"))?;
        let max_fee = base_fee.saturating_mul(2).saturating_add(tip);
        let mut tx = Eip1559Transaction::new(chain_id)
            .nonce(nonce)
            .value(value)
            .data(data)
            .gas_limit(gas_limit)
            .max_priority_fee_per_gas(tip)
            .max_fee_per_gas(max_fee);
        if let Some(to) = to {
            tx = tx.to(to);
        }
        Ok(tx)
    }
}
