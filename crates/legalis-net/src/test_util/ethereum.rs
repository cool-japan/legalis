//! A mock Ethereum JSON-RPC node with real transaction validation.
//!
//! [`MockEthereumNode`] answers the methods [`crate::ethereum`] uses. Raw
//! transactions are decoded with [`SignedTransaction::decode`] (so the
//! signature, chain id, nonce, fee cap and intrinsic gas are really
//! checked), kept in a pool, and mined into numbered blocks manually, on
//! submission, or after every few requests. Receipts and transactions are
//! served from the mined state. Faults (HTTP errors, malformed replies,
//! delays, JSON-RPC errors, a wrong returned hash, reverted receipts) and
//! a required API header are scriptable.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use legalis_crypto::hash::keccak256;
use legalis_crypto::secp256k1::EthereumAddress;
use serde_json::{Map, Value, json};

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::ethereum::{ReceiptLog, SignedTransaction, TxHash};
use crate::http::HttpClientOptions;

/// Base fee per gas the node reports by default (1 gwei).
pub const DEFAULT_BASE_FEE: u128 = 1_000_000_000;
/// Suggested tip by default (0.1 gwei).
pub const DEFAULT_PRIORITY_FEE: u128 = 100_000_000;

/// A scripted misbehaviour of [`MockEthereumNode`]; it applies to every
/// request until cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EthFault {
    /// Answer with this HTTP status and a text body.
    Status(u16),
    /// Answer 200 with a body that is not JSON.
    MalformedReply,
    /// Answer 200 with a JSON-RPC reply that has neither `result` nor
    /// `error`.
    InvalidEnvelope,
    /// Answer normally after this delay.
    Delay(Duration),
    /// Answer every call with this JSON-RPC error.
    RpcError {
        /// The error code.
        code: i64,
        /// The message.
        message: String,
    },
    /// Return a hash other than the transaction's from
    /// `eth_sendRawTransaction`.
    WrongTransactionHash,
    /// Mine transactions with receipt status 0.
    RevertTransactions,
    /// Report this chain id from `eth_chainId` (transactions are still
    /// validated against the real one).
    ReportChainId(u64),
}

#[derive(Debug, Clone)]
struct Mined {
    tx: SignedTransaction,
    block: u64,
    success: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Production {
    Manual,
    OnSubmit,
    EveryRequests(u32),
}

#[derive(Debug)]
struct NodeState {
    chain_id: u64,
    block_number: u64,
    base_fee: u128,
    priority_fee: u128,
    nonces: HashMap<EthereumAddress, u64>,
    pool: Vec<SignedTransaction>,
    mined: HashMap<TxHash, Mined>,
    order: Vec<TxHash>,
    production: Production,
    requests_since_block: u32,
    required_header: Option<(String, String)>,
    fault: Option<EthFault>,
    calls: HashMap<(EthereumAddress, Vec<u8>), Vec<u8>>,
    logs: HashMap<TxHash, Vec<ReceiptLog>>,
    methods: Vec<String>,
}

impl NodeState {
    fn pending_nonce(&self, address: EthereumAddress) -> u64 {
        let confirmed = self.nonces.get(&address).copied().unwrap_or(0);
        let pooled = self.pool.iter().filter(|t| t.sender() == address).count() as u64;
        confirmed + pooled
    }

    fn mine(&mut self) {
        self.block_number += 1;
        let block = self.block_number;
        let success = self.fault != Some(EthFault::RevertTransactions);
        for tx in std::mem::take(&mut self.pool) {
            *self.nonces.entry(tx.sender()).or_insert(0) += 1;
            self.order.push(tx.hash());
            self.mined.insert(tx.hash(), Mined { tx, block, success });
        }
        self.requests_since_block = 0;
    }
}

fn lock(state: &Mutex<NodeState>) -> MutexGuard<'_, NodeState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A mock Ethereum node on `127.0.0.1` (plain HTTP, path `/`).
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::ethereum::EthereumClient;
/// use legalis_net::http::HttpClient;
/// use legalis_net::test_util::ethereum::MockEthereumNode;
///
/// let node = MockEthereumNode::start(1)?;
/// node.advance_blocks(5);
/// let eth = EthereumClient::new(HttpClient::new(&node.client_options())?, &node.url())?;
/// assert_eq!(eth.chain_id().await?, 1);
/// assert_eq!(eth.block_number().await?, 5);
/// # Ok(())
/// # }
/// ```
pub struct MockEthereumNode {
    server: MockHttpServer,
    state: Arc<Mutex<NodeState>>,
}

impl fmt::Debug for MockEthereumNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEthereumNode")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

impl MockEthereumNode {
    /// Start a node for `chain_id` at block 0 with manual mining.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start(chain_id: u64) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(NodeState {
            chain_id,
            block_number: 0,
            base_fee: DEFAULT_BASE_FEE,
            priority_fee: DEFAULT_PRIORITY_FEE,
            nonces: HashMap::new(),
            pool: Vec::new(),
            mined: HashMap::new(),
            order: Vec::new(),
            production: Production::Manual,
            requests_since_block: 0,
            required_header: None,
            fault: None,
            calls: HashMap::new(),
            logs: HashMap::new(),
            methods: Vec::new(),
        }));
        let shared = Arc::clone(&state);
        server
            .on("POST", "/")
            .respond_with(move |request| handle(&shared, request));
        Ok(Self { server, state })
    }

    /// The endpoint URL.
    pub fn url(&self) -> String {
        self.server.url("/")
    }

    /// HTTP client options for this node (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Mine every accepted transaction immediately (`true`) or only on
    /// [`Self::mine_block`] (`false`, the default).
    pub fn auto_mine(&self, on: bool) {
        lock(&self.state).production = if on {
            Production::OnSubmit
        } else {
            Production::Manual
        };
    }

    /// Mine a block (with the pool's transactions) after every `requests`
    /// JSON-RPC requests, so a polling client sees the chain advance.
    pub fn mine_every(&self, requests: u32) {
        lock(&self.state).production = Production::EveryRequests(requests.max(1));
    }

    /// Mine one block with the pool's transactions.
    pub fn mine_block(&self) {
        lock(&self.state).mine();
    }

    /// Mine `count` blocks.
    pub fn advance_blocks(&self, count: u64) {
        let mut state = lock(&self.state);
        for _ in 0..count {
            state.mine();
        }
    }

    /// Set the base fee per gas.
    pub fn set_base_fee(&self, wei: u128) {
        lock(&self.state).base_fee = wei;
    }

    /// Require header `name: value` on every request (401 otherwise).
    pub fn require_header(&self, name: &str, value: &str) {
        lock(&self.state).required_header = Some((name.to_ascii_lowercase(), value.to_string()));
    }

    /// Apply `fault` to every request until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: EthFault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Behave correctly again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// Answer `eth_call` to `to` with calldata `data` by returning
    /// `output`. Other calls revert.
    pub fn on_call(&self, to: EthereumAddress, data: &[u8], output: &[u8]) {
        lock(&self.state)
            .calls
            .insert((to, data.to_vec()), output.to_vec());
    }

    /// Put `logs` in the receipt of transaction `hash` (served once it is
    /// mined).
    pub fn set_receipt_logs(&self, hash: TxHash, logs: Vec<ReceiptLog>) {
        lock(&self.state).logs.insert(hash, logs);
    }

    /// The current block number.
    pub fn block_number(&self) -> u64 {
        lock(&self.state).block_number
    }

    /// Transactions waiting in the pool.
    pub fn pending_transactions(&self) -> Vec<SignedTransaction> {
        lock(&self.state).pool.clone()
    }

    /// Mined transactions, in mining order.
    pub fn mined_transactions(&self) -> Vec<SignedTransaction> {
        let state = lock(&self.state);
        state
            .order
            .iter()
            .filter_map(|h| state.mined.get(h).map(|m| m.tx.clone()))
            .collect()
    }

    /// The JSON-RPC methods received, in order.
    pub fn methods(&self) -> Vec<String> {
        lock(&self.state).methods.clone()
    }

    /// Every HTTP request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn handle(state: &Mutex<NodeState>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    if let Some((name, value)) = &state.required_header
        && request.header(name) != Some(value.as_str())
    {
        return MockResponse::text(401, "missing or wrong API key");
    }
    let fault = state.fault.clone();
    match &fault {
        Some(EthFault::Status(code)) => return MockResponse::text(*code, "mock node failure"),
        Some(EthFault::MalformedReply) => {
            return MockResponse::new(200)
                .header("content-type", "application/json")
                .body("{\"jsonrpc\": \"2.0\", \"id\": ");
        }
        _ => {}
    }
    let body: Value = match serde_json::from_slice(request.body()) {
        Ok(body) => body,
        Err(_) => {
            return reply(
                &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
                None,
            );
        }
    };
    let answer = match body {
        Value::Array(calls) => Value::Array(
            calls
                .iter()
                .filter_map(|c| answer_call(&mut state, c, fault.as_ref()))
                .collect(),
        ),
        call => answer_call(&mut state, &call, fault.as_ref()).unwrap_or(Value::Null),
    };
    if let Production::EveryRequests(n) = state.production {
        state.requests_since_block += 1;
        if state.requests_since_block >= n {
            state.mine();
        }
    }
    let delay = match fault {
        Some(EthFault::Delay(delay)) => Some(delay),
        _ => None,
    };
    reply(&answer, delay)
}

fn reply(value: &Value, delay: Option<Duration>) -> MockResponse {
    let response = MockResponse::json(200, value);
    match delay {
        Some(delay) => response.delay(delay),
        None => response,
    }
}

/// The reply object for one call; `None` for a notification.
fn answer_call(state: &mut NodeState, call: &Value, fault: Option<&EthFault>) -> Option<Value> {
    let id = call.get("id").cloned()?;
    let method = call.get("method").and_then(Value::as_str).unwrap_or("");
    state.methods.push(method.to_string());
    let params = call
        .get("params")
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));
    let outcome = match fault {
        Some(EthFault::InvalidEnvelope) => return Some(json!({"jsonrpc": "2.0", "id": id})),
        Some(EthFault::RpcError { code, message }) => Err((*code, message.clone())),
        _ => dispatch(state, method, &params, fault),
    };
    Some(match outcome {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    })
}

type RpcResult = Result<Value, (i64, String)>;

fn invalid_params(reason: &str) -> (i64, String) {
    (-32602, format!("invalid params: {reason}"))
}

fn quantity(value: u128) -> Value {
    Value::String(format!("0x{value:x}"))
}

fn data(bytes: &[u8]) -> Value {
    Value::String(format!("0x{}", hex::encode(bytes)))
}

fn param(params: &Value, index: usize) -> Result<&Value, (i64, String)> {
    params
        .get(index)
        .ok_or_else(|| invalid_params(&format!("missing parameter {index}")))
}

fn param_address(params: &Value, index: usize) -> Result<EthereumAddress, (i64, String)> {
    param(params, index)?
        .as_str()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| invalid_params("bad address"))
}

fn param_hash(params: &Value, index: usize) -> Result<TxHash, (i64, String)> {
    param(params, index)?
        .as_str()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| invalid_params("bad hash"))
}

fn param_bytes(value: Option<&Value>) -> Result<Vec<u8>, (i64, String)> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => text
            .strip_prefix("0x")
            .and_then(|h| hex::decode(h).ok())
            .ok_or_else(|| invalid_params("bad data")),
        Some(_) => Err(invalid_params("bad data")),
    }
}

fn intrinsic_gas(data: &[u8]) -> u64 {
    data.iter()
        .fold(21_000u64, |gas, b| gas + if *b == 0 { 4 } else { 16 })
}

fn block_hash(number: u64) -> TxHash {
    let mut input = b"mock-block".to_vec();
    input.extend_from_slice(&number.to_be_bytes());
    TxHash::from_bytes(keccak256(&input).into_bytes())
}

fn dispatch(
    state: &mut NodeState,
    method: &str,
    params: &Value,
    fault: Option<&EthFault>,
) -> RpcResult {
    match method {
        "eth_chainId" => {
            let chain = match fault {
                Some(EthFault::ReportChainId(other)) => *other,
                _ => state.chain_id,
            };
            Ok(quantity(u128::from(chain)))
        }
        "eth_blockNumber" => Ok(quantity(u128::from(state.block_number))),
        "eth_getTransactionCount" => {
            let address = param_address(params, 0)?;
            let tag = param(params, 1)?.as_str().unwrap_or("latest");
            let count = if tag == "pending" {
                state.pending_nonce(address)
            } else {
                state.nonces.get(&address).copied().unwrap_or(0)
            };
            Ok(quantity(u128::from(count)))
        }
        "eth_estimateGas" => {
            let call = param(params, 0)?;
            let input = param_bytes(call.get("input").or_else(|| call.get("data")))?;
            Ok(quantity(u128::from(intrinsic_gas(&input))))
        }
        "eth_maxPriorityFeePerGas" => Ok(quantity(state.priority_fee)),
        "eth_feeHistory" => {
            let percentiles = params.get(2).and_then(Value::as_array).map_or(0, Vec::len);
            let mut object = Map::new();
            object.insert(
                "oldestBlock".into(),
                quantity(u128::from(state.block_number)),
            );
            object.insert(
                "baseFeePerGas".into(),
                json!([quantity(state.base_fee), quantity(state.base_fee)]),
            );
            object.insert("gasUsedRatio".into(), json!([0.5]));
            if percentiles > 0 {
                object.insert(
                    "reward".into(),
                    json!([vec![quantity(state.priority_fee); percentiles]]),
                );
            }
            Ok(Value::Object(object))
        }
        "eth_call" => {
            let call = param(params, 0)?;
            let to: EthereumAddress = call
                .get("to")
                .and_then(Value::as_str)
                .and_then(|t| t.parse().ok())
                .ok_or_else(|| invalid_params("eth_call needs to"))?;
            let input = param_bytes(call.get("input").or_else(|| call.get("data")))?;
            state
                .calls
                .get(&(to, input))
                .map(|output| data(output))
                .ok_or((3, "execution reverted".to_string()))
        }
        "eth_sendRawTransaction" => send_raw(state, params, fault),
        "eth_getTransactionReceipt" => {
            let hash = param_hash(params, 0)?;
            Ok(match state.mined.get(&hash) {
                None => Value::Null,
                Some(mined) => json!({
                    "transactionHash": hash.to_string(),
                    "blockHash": block_hash(mined.block).to_string(),
                    "blockNumber": quantity(u128::from(mined.block)),
                    "from": data(mined.tx.sender().as_bytes()),
                    "to": mined.tx.transaction().to_value().map(|a| data(a.as_bytes())),
                    "status": if mined.success { "0x1" } else { "0x0" },
                    "gasUsed": quantity(u128::from(intrinsic_gas(mined.tx.transaction().data_value()))),
                    "effectiveGasPrice": quantity(state.base_fee + mined.tx.transaction().max_priority_fee_per_gas_value()),
                    "logs": state
                        .logs
                        .get(&hash)
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .map(|(index, log)| json!({
                            "address": data(log.address().as_bytes()),
                            "topics": log.topics().iter().map(|t| data(t)).collect::<Vec<_>>(),
                            "data": data(log.data()),
                            "logIndex": quantity(index as u128),
                            "removed": log.is_removed(),
                        }))
                        .collect::<Vec<_>>(),
                    "type": "0x2",
                }),
            })
        }
        "eth_getTransactionByHash" => {
            let hash = param_hash(params, 0)?;
            let (tx, block) = match state.mined.get(&hash) {
                Some(mined) => (mined.tx.clone(), Some(mined.block)),
                None => match state.pool.iter().find(|t| t.hash() == hash) {
                    Some(tx) => (tx.clone(), None),
                    None => return Ok(Value::Null),
                },
            };
            let t = tx.transaction();
            Ok(json!({
                "hash": hash.to_string(),
                "from": data(tx.sender().as_bytes()),
                "to": t.to_value().map(|a| data(a.as_bytes())),
                "nonce": quantity(u128::from(t.nonce_value())),
                "value": quantity(t.value_value()),
                "input": data(t.data_value()),
                "blockNumber": block.map(|b| quantity(u128::from(b))),
                "blockHash": block.map(|b| block_hash(b).to_string()),
                "type": "0x2",
                "chainId": quantity(u128::from(t.chain_id_value())),
            }))
        }
        other => Err((-32601, format!("the method {other} does not exist"))),
    }
}

fn send_raw(state: &mut NodeState, params: &Value, fault: Option<&EthFault>) -> RpcResult {
    let raw = param_bytes(params.get(0))?;
    let tx = SignedTransaction::decode(&raw)
        .map_err(|e| (-32000, format!("invalid transaction: {e}")))?;
    let t = tx.transaction();
    if t.chain_id_value() != state.chain_id {
        return Err((-32000, "invalid chain id for signer".to_string()));
    }
    if state.mined.contains_key(&tx.hash()) || state.pool.iter().any(|p| p.hash() == tx.hash()) {
        return Err((-32000, "already known".to_string()));
    }
    let expected = state.pending_nonce(tx.sender());
    if t.nonce_value() < expected {
        return Err((
            -32000,
            format!(
                "nonce too low: next nonce {expected}, tx nonce {}",
                t.nonce_value()
            ),
        ));
    }
    if t.nonce_value() > expected {
        return Err((
            -32000,
            format!(
                "nonce too high: next nonce {expected}, tx nonce {}",
                t.nonce_value()
            ),
        ));
    }
    if t.max_fee_per_gas_value() < state.base_fee {
        return Err((
            -32000,
            "max fee per gas less than block base fee".to_string(),
        ));
    }
    if t.gas_limit_value() < intrinsic_gas(t.data_value()) {
        return Err((-32000, "intrinsic gas too low".to_string()));
    }
    let hash = tx.hash();
    state.pool.push(tx);
    if state.production == Production::OnSubmit {
        state.mine();
    }
    if fault == Some(&EthFault::WrongTransactionHash) {
        let mut other = *hash.as_bytes();
        other[0] ^= 0xff;
        return Ok(Value::String(TxHash::from_bytes(other).to_string()));
    }
    Ok(Value::String(hash.to_string()))
}
