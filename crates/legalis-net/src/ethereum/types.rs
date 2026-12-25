//! Values exchanged with an Ethereum node: transaction hashes, block tags,
//! call requests, fee history, receipts and mined transactions.

use std::fmt;
use std::str::FromStr;

use legalis_crypto::secp256k1::EthereumAddress;
use serde_json::{Map, Value};

use super::error::invalid_value;
use super::quantity::{
    encode_data, encode_quantity, opt_str_field, opt_u64_field, opt_u128_field, parse_data,
    parse_fixed, parse_quantity_u128, str_field, u64_field,
};
use crate::error::NetError;

/// A 32-byte transaction (or block) hash, written `0x` + 64 hex digits.
///
/// ```
/// use legalis_net::ethereum::TxHash;
///
/// let hash: TxHash = "0x0000000000000000000000000000000000000000000000000000000000000001".parse()?;
/// assert_eq!(hash.as_bytes()[31], 1);
/// assert!("0x01".parse::<TxHash>().is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TxHash([u8; 32]);

impl TxHash {
    /// Wrap 32 hash bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The hash bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for TxHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{}", hex::encode(self.0))
    }
}

impl fmt::Debug for TxHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TxHash({self})")
    }
}

impl FromStr for TxHash {
    type Err = NetError;

    fn from_str(text: &str) -> Result<Self, NetError> {
        if text.len() != 66 {
            return Err(invalid_value(
                "transaction hash",
                "expected 0x and 64 hex digits",
            ));
        }
        Ok(Self(parse_fixed::<32>("transaction hash", text)?))
    }
}

/// Which block state a query refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockTag {
    /// The most recent block.
    Latest,
    /// The pending state (includes transactions in the node's pool).
    Pending,
    /// The most recent block the consensus layer marks safe.
    Safe,
    /// The most recent finalized block.
    Finalized,
    /// The genesis block.
    Earliest,
    /// A block number.
    Number(u64),
}

impl BlockTag {
    pub(crate) fn to_json(self) -> Value {
        Value::String(match self {
            Self::Latest => "latest".to_string(),
            Self::Pending => "pending".to_string(),
            Self::Safe => "safe".to_string(),
            Self::Finalized => "finalized".to_string(),
            Self::Earliest => "earliest".to_string(),
            Self::Number(n) => encode_quantity(u128::from(n)),
        })
    }
}

/// Parameters of `eth_call` and `eth_estimateGas`.
///
/// ```
/// use legalis_net::ethereum::CallRequest;
///
/// let to = "0x000000000000000000000000000000000000aaaa".parse()?;
/// let call = CallRequest::new().to(to).data(vec![0x70, 0xa0, 0x82, 0x31]);
/// assert_eq!(call.data_value(), &[0x70, 0xa0, 0x82, 0x31]);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallRequest {
    from: Option<EthereumAddress>,
    to: Option<EthereumAddress>,
    value: Option<u128>,
    data: Vec<u8>,
    gas: Option<u64>,
}

impl CallRequest {
    /// An empty request (a contract creation unless [`Self::to`] is set).
    pub fn new() -> Self {
        Self::default()
    }

    /// The sender.
    pub fn from(mut self, from: EthereumAddress) -> Self {
        self.from = Some(from);
        self
    }

    /// The recipient.
    pub fn to(mut self, to: EthereumAddress) -> Self {
        self.to = Some(to);
        self
    }

    /// The value in wei.
    pub fn value(mut self, wei: u128) -> Self {
        self.value = Some(wei);
        self
    }

    /// The calldata.
    pub fn data(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.data = data.into();
        self
    }

    /// A gas limit for the call.
    pub fn gas(mut self, gas: u64) -> Self {
        self.gas = Some(gas);
        self
    }

    /// The calldata.
    pub fn data_value(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(from) = self.from {
            object.insert("from".into(), Value::String(encode_data(from.as_bytes())));
        }
        if let Some(to) = self.to {
            object.insert("to".into(), Value::String(encode_data(to.as_bytes())));
        }
        if let Some(value) = self.value {
            object.insert("value".into(), Value::String(encode_quantity(value)));
        }
        if let Some(gas) = self.gas {
            object.insert(
                "gas".into(),
                Value::String(encode_quantity(u128::from(gas))),
            );
        }
        if !self.data.is_empty() {
            object.insert("input".into(), Value::String(encode_data(&self.data)));
        }
        Value::Object(object)
    }
}

/// The reply of `eth_feeHistory`.
#[derive(Debug, Clone, PartialEq)]
pub struct FeeHistory {
    oldest_block: u64,
    base_fee_per_gas: Vec<u128>,
    gas_used_ratio: Vec<f64>,
    reward: Vec<Vec<u128>>,
}

impl FeeHistory {
    pub(crate) fn from_json(value: &Value) -> Result<Self, NetError> {
        let oldest_block = u64_field(value, "oldestBlock")?;
        let quantities = |name: &str| -> Result<Vec<u128>, NetError> {
            match value.get(name) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .ok_or_else(|| invalid_value(name, "not a string"))
                            .and_then(|t| parse_quantity_u128(name, t))
                    })
                    .collect(),
                Some(_) => Err(invalid_value(name, "not an array")),
            }
        };
        let base_fee_per_gas = quantities("baseFeePerGas")?;
        let gas_used_ratio = match value.get("gasUsedRatio") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_f64()
                        .ok_or_else(|| invalid_value("gasUsedRatio", "not a number"))
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(invalid_value("gasUsedRatio", "missing or not an array")),
        };
        let reward = match value.get("reward") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(rows)) => rows
                .iter()
                .map(|row| match row {
                    Value::Array(items) => items
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .ok_or_else(|| invalid_value("reward", "not a string"))
                                .and_then(|t| parse_quantity_u128("reward", t))
                        })
                        .collect::<Result<Vec<_>, _>>(),
                    _ => Err(invalid_value("reward", "row is not an array")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(invalid_value("reward", "not an array")),
        };
        Ok(Self {
            oldest_block,
            base_fee_per_gas,
            gas_used_ratio,
            reward,
        })
    }

    /// The first block of the range.
    pub fn oldest_block(&self) -> u64 {
        self.oldest_block
    }

    /// Base fee per gas of each block, plus the next block's (one more
    /// entry than blocks).
    pub fn base_fee_per_gas(&self) -> &[u128] {
        &self.base_fee_per_gas
    }

    /// Gas used / gas limit of each block.
    pub fn gas_used_ratio(&self) -> &[f64] {
        &self.gas_used_ratio
    }

    /// Priority-fee percentiles per block (empty if none were requested).
    pub fn reward(&self) -> &[Vec<u128>] {
        &self.reward
    }

    /// The base fee of the next block (the last entry).
    pub fn next_base_fee(&self) -> Option<u128> {
        self.base_fee_per_gas.last().copied()
    }
}

/// The most topics a log can carry (`LOG0` to `LOG4`).
const MAX_LOG_TOPICS: usize = 4;

/// A log (event) of a [`TransactionReceipt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptLog {
    address: EthereumAddress,
    topics: Vec<[u8; 32]>,
    data: Vec<u8>,
    removed: bool,
    log_index: Option<u64>,
}

impl ReceiptLog {
    /// A log emitted by `address` (to script a mock node with).
    pub fn new(address: EthereumAddress, topics: Vec<[u8; 32]>, data: Vec<u8>) -> Self {
        Self {
            address,
            topics,
            data,
            removed: false,
            log_index: None,
        }
    }

    fn from_json(value: &Value) -> Result<Self, NetError> {
        let topics = value
            .get("topics")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_value("topics", "missing or not an array"))?;
        if topics.len() > MAX_LOG_TOPICS {
            return Err(invalid_value("topics", "more than four topics"));
        }
        Ok(Self {
            address: parse_address("address", str_field(value, "address")?)?,
            topics: topics
                .iter()
                .map(|topic| {
                    let text = topic
                        .as_str()
                        .ok_or_else(|| invalid_value("topic", "not a string"))?;
                    parse_fixed::<32>("topic", text)
                })
                .collect::<Result<_, _>>()?,
            data: parse_data("data", str_field(value, "data")?)?,
            removed: match value.get("removed") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(removed)) => *removed,
                Some(_) => return Err(invalid_value("removed", "not a boolean")),
            },
            log_index: opt_u64_field(value, "logIndex")?,
        })
    }

    /// The contract that emitted the log.
    pub fn address(&self) -> EthereumAddress {
        self.address
    }

    /// The topics (at most four); the first is usually the event signature.
    pub fn topics(&self) -> &[[u8; 32]] {
        &self.topics
    }

    /// The data of the event that is not indexed.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether the log was taken back by a chain reorganisation; such a log
    /// says nothing about the current chain.
    pub fn is_removed(&self) -> bool {
        self.removed
    }

    /// The position of the log in its block, when the node reports it.
    pub fn log_index(&self) -> Option<u64> {
        self.log_index
    }
}

/// A transaction receipt (`eth_getTransactionReceipt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionReceipt {
    transaction_hash: TxHash,
    block_hash: TxHash,
    block_number: u64,
    from: EthereumAddress,
    to: Option<EthereumAddress>,
    success: bool,
    gas_used: u64,
    effective_gas_price: Option<u128>,
    logs: Vec<ReceiptLog>,
}

impl TransactionReceipt {
    pub(crate) fn from_json(value: &Value) -> Result<Self, NetError> {
        let status = u64_field(value, "status")?;
        if status > 1 {
            return Err(invalid_value("status", "expected 0x0 or 0x1"));
        }
        Ok(Self {
            transaction_hash: str_field(value, "transactionHash")?.parse()?,
            block_hash: str_field(value, "blockHash")?.parse()?,
            block_number: u64_field(value, "blockNumber")?,
            from: parse_address("from", str_field(value, "from")?)?,
            to: opt_str_field(value, "to")?
                .map(|t| parse_address("to", t))
                .transpose()?,
            success: status == 1,
            gas_used: u64_field(value, "gasUsed")?,
            effective_gas_price: opt_u128_field(value, "effectiveGasPrice")?,
            logs: value
                .get("logs")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid_value("logs", "missing or not an array"))?
                .iter()
                .map(ReceiptLog::from_json)
                .collect::<Result<_, _>>()?,
        })
    }

    /// The transaction hash.
    pub fn transaction_hash(&self) -> TxHash {
        self.transaction_hash
    }

    /// The hash of the including block.
    pub fn block_hash(&self) -> TxHash {
        self.block_hash
    }

    /// The number of the including block.
    pub fn block_number(&self) -> u64 {
        self.block_number
    }

    /// The sender.
    pub fn from(&self) -> EthereumAddress {
        self.from
    }

    /// The recipient (`None` for a contract creation).
    pub fn to(&self) -> Option<EthereumAddress> {
        self.to
    }

    /// Whether execution succeeded (status `0x1`).
    pub fn is_success(&self) -> bool {
        self.success
    }

    /// Gas used by this transaction.
    pub fn gas_used(&self) -> u64 {
        self.gas_used
    }

    /// The price per gas actually paid, when the node reports it.
    pub fn effective_gas_price(&self) -> Option<u128> {
        self.effective_gas_price
    }

    /// The logs the transaction emitted, in order. Ignore those that are
    /// [`ReceiptLog::is_removed`].
    pub fn logs(&self) -> &[ReceiptLog] {
        &self.logs
    }
}

/// A transaction as returned by `eth_getTransactionByHash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionInfo {
    hash: TxHash,
    from: EthereumAddress,
    to: Option<EthereumAddress>,
    nonce: u64,
    value: u128,
    input: Vec<u8>,
    block_number: Option<u64>,
}

impl TransactionInfo {
    pub(crate) fn from_json(value: &Value) -> Result<Self, NetError> {
        Ok(Self {
            hash: str_field(value, "hash")?.parse()?,
            from: parse_address("from", str_field(value, "from")?)?,
            to: opt_str_field(value, "to")?
                .map(|t| parse_address("to", t))
                .transpose()?,
            nonce: u64_field(value, "nonce")?,
            value: parse_quantity_u128("value", str_field(value, "value")?)?,
            input: parse_data("input", str_field(value, "input")?)?,
            block_number: opt_u64_field(value, "blockNumber")?,
        })
    }

    /// The transaction hash.
    pub fn hash(&self) -> TxHash {
        self.hash
    }

    /// The sender.
    pub fn from(&self) -> EthereumAddress {
        self.from
    }

    /// The recipient.
    pub fn to(&self) -> Option<EthereumAddress> {
        self.to
    }

    /// The sender's nonce.
    pub fn nonce(&self) -> u64 {
        self.nonce
    }

    /// The value in wei.
    pub fn value(&self) -> u128 {
        self.value
    }

    /// The calldata.
    pub fn input(&self) -> &[u8] {
        &self.input
    }

    /// The including block, `None` while pending.
    pub fn block_number(&self) -> Option<u64> {
        self.block_number
    }
}

pub(crate) fn parse_address(what: &str, text: &str) -> Result<EthereumAddress, NetError> {
    // Nodes send lower-case addresses; mixed case must carry a valid
    // EIP-55 checksum.
    text.parse::<EthereumAddress>()
        .map_err(|e| invalid_value(what, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt_json() -> Value {
        let word = |n: u8| format!("0x{}", hex::encode([n; 32]));
        serde_json::json!({
            "transactionHash": word(1),
            "blockHash": word(2),
            "blockNumber": "0x10",
            "from": "0x000000000000000000000000000000000000aaaa",
            "to": null,
            "status": "0x1",
            "gasUsed": "0x5208",
            "logs": [{
                "address": "0x000000000000000000000000000000000000bbbb",
                "topics": [word(3), word(4)],
                "data": "0xdeadbeef",
                "logIndex": "0x2",
                "removed": true,
            }],
        })
    }

    #[test]
    fn receipt_logs_are_read_strictly() {
        let receipt = TransactionReceipt::from_json(&receipt_json()).unwrap();
        let [log] = receipt.logs() else {
            panic!("one log expected");
        };
        assert_eq!(
            log.address().to_string().to_ascii_lowercase(),
            "0x000000000000000000000000000000000000bbbb"
        );
        assert_eq!(log.topics(), &[[3; 32], [4; 32]]);
        assert_eq!(log.data(), &[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(log.log_index(), Some(2));
        assert!(log.is_removed());

        let five = vec![format!("0x{}", hex::encode([0; 32])); 5];
        for (field, bad) in [
            ("address", serde_json::json!("0x00")),
            ("topics", serde_json::json!(five)),
            ("topics", serde_json::json!(["0x00"])),
            ("topics", Value::Null),
            ("data", serde_json::json!("0xabc")),
            ("data", Value::Null),
            ("logIndex", serde_json::json!("2")),
            ("removed", serde_json::json!("false")),
        ] {
            let mut value = receipt_json();
            value["logs"][0][field] = bad;
            assert!(TransactionReceipt::from_json(&value).is_err(), "{field}");
        }
        let mut value = receipt_json();
        value["logs"] = Value::Null;
        assert!(TransactionReceipt::from_json(&value).is_err());
    }

    proptest::proptest! {
        #[test]
        fn mutated_receipts_never_panic(
            path in 0usize..7,
            text in proptest::prelude::any::<String>(),
            number in proptest::prelude::any::<i64>(),
        ) {
            let bad = if number % 2 == 0 { Value::from(text) } else { Value::from(number) };
            let mut value = receipt_json();
            match path {
                0 => value["transactionHash"] = bad,
                1 => value["blockNumber"] = bad,
                2 => value["logs"] = bad,
                3 => value["logs"][0] = bad,
                4 => value["logs"][0]["address"] = bad,
                5 => value["logs"][0]["topics"][1] = bad,
                _ => value["logs"][0]["data"] = bad,
            }
            proptest::prop_assert!(TransactionReceipt::from_json(&value).is_err());
        }
    }
}
