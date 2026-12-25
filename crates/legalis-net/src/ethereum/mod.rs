//! Ethereum over JSON-RPC: typed node calls, RLP, EIP-1559 (type 2)
//! transactions signed with [`legalis_crypto::secp256k1`], receipt waiting,
//! and on-chain data anchoring.
//!
//! - [`EthereumClient`]: `eth_chainId`, `eth_blockNumber`,
//!   `eth_getTransactionCount`, `eth_estimateGas`,
//!   `eth_maxPriorityFeePerGas`, `eth_feeHistory`, `eth_call`,
//!   `eth_sendRawTransaction` (the returned hash is checked against the
//!   local one), `eth_getTransactionReceipt`, `eth_getTransactionByHash`,
//!   [`EthereumClient::wait_for_receipt`] (pauses with the injected
//!   clock) and [`EthereumClient::prepare_transaction`].
//! - [`rlp`]: canonical RLP encoding and strict decoding.
//! - [`Eip1559Transaction`] / [`SignedTransaction`]: building, signing,
//!   decoding and sender recovery.
//! - [`anchor_calldata`], [`EthereumClient::anchor`] and
//!   [`EthereumClient::verify_anchor`]: put a digest on chain and check it
//!   later from the receipt and the transaction.
//!
//! secp256k1 and Keccak-256 are fixed by Ethereum; there is no
//! post-quantum variant to choose here.
//!
//! Anchoring a digest against the `test-util` mock node:
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_crypto::secp256k1::Secp256k1SigningKey;
//! use legalis_net::ethereum::{AnchorExpectation, EthereumClient, WaitOptions};
//! use legalis_net::http::HttpClient;
//! use legalis_net::test_util::ethereum::MockEthereumNode;
//!
//! let node = MockEthereumNode::start(11155111)?;
//! node.auto_mine(true);
//! let eth = EthereumClient::new(HttpClient::new(&node.client_options())?, &node.url())?;
//! let key = Secp256k1SigningKey::from_bytes(&[42u8; 32])?;
//! let digest = [0x5a; 32];
//! let hash = eth.anchor(&key, &digest, None).await?;
//! eth.wait_for_receipt(hash, &WaitOptions::new()).await?;
//! let anchor = eth
//!     .verify_anchor(hash, &digest, &AnchorExpectation::new().sender(key.ethereum_address()))
//!     .await?;
//! assert_eq!(anchor.sender(), key.ethereum_address());
//! # Ok(())
//! # }
//! ```

mod anchor;
mod client;
mod error;
#[cfg(test)]
mod fuzz_tests;
mod quantity;
pub mod rlp;
mod transaction;
mod types;

pub use anchor::{
    ANCHOR_MAGIC, ANCHOR_VERSION, AnchorExpectation, MAX_ANCHOR_DIGEST_LEN, MIN_ANCHOR_DIGEST_LEN,
    VerifiedAnchor, anchor_calldata, parse_anchor_calldata,
};
pub use client::{DEFAULT_POLL_INTERVAL, DEFAULT_RECEIPT_TIMEOUT, EthereumClient, WaitOptions};
pub use error::EthereumError;
pub use transaction::{
    AccessListItem, EIP1559_TX_TYPE, Eip1559Transaction, INTRINSIC_GAS, SignedTransaction,
};
pub use types::{
    BlockTag, CallRequest, FeeHistory, ReceiptLog, TransactionInfo, TransactionReceipt, TxHash,
};
