//! Anchoring statute proofs on an Ethereum chain, and verifying anchors.
//!
//! [`EthereumAnchor`] puts the content digest of a [`StatuteProof`] (or the
//! Merkle root of a [`BatchProof`]) into the calldata of a value-0 EIP-1559
//! transaction, signed with a secp256k1 key from legalis-crypto and sent
//! through legalis-net's JSON-RPC client; it waits for the receipt and
//! returns the proof with the transaction hash and block number filled in.
//!
//! [`EthereumAnchor::verify_proof_on_chain`] checks such a claim against a
//! node: the statute matches the digest; the node serves the chain of the
//! proof's network; the transaction exists, succeeded, has enough
//! confirmations, was sent by the expected account and carries exactly
//! that digest (legalis-net's anchor calldata `"LGAN" || 0x01 || len ||
//! digest`); and the block number is the one claimed.
//!
//! # What a verified anchor means
//!
//! *The account you expect published this digest no later than the block
//! it is in*, as reported by the node you asked. The node is trusted for
//! the chain it reports: a node that lies can fabricate a receipt. Ask a
//! node you operate, or several independent ones, when that matters.
//! Requiring the sender is mandatory: anyone can anchor any digest.
//!
//! # Configuration
//!
//! A missing JSON-RPC endpoint, signing key or expected sender is a typed
//! [`BackendError::NotConfigured`]; nothing falls back to a local
//! simulation. secp256k1 and Keccak-256 are fixed by Ethereum; there is no
//! post-quantum choice to make here (the statute digest itself is SHA-256).
//!
//! # Outcome-unknown sends
//!
//! When the transaction was signed but the node's answer to
//! `eth_sendRawTransaction` was lost (a timeout, a broken connection), the
//! transaction may or may not have been broadcast.
//! [`AnchorError::OutcomeUnknown`] carries its hash; check it with
//! [`EthereumAnchor::wait_for`] before anchoring again. Nothing is retried
//! automatically.

use super::{BatchProof, BlockchainNetwork, StatuteProof, VerificationError, parse_sha256};
use crate::Statute;
use crate::backend::BackendError;
use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
use legalis_net::NetError;
use legalis_net::ethereum::{
    AnchorExpectation, EthereumClient, TransactionReceipt, TxHash, WaitOptions, anchor_calldata,
};
use legalis_net::http::{HttpClient, HttpClientOptions};
use std::sync::Arc;

/// Errors of [`EthereumAnchor`].
#[derive(Debug, thiserror::Error)]
pub enum AnchorError {
    /// A required endpoint, key or expectation is not configured.
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// The proof or statute does not verify locally, or the networks
    /// differ.
    #[error(transparent)]
    Verification(#[from] VerificationError),
    /// The chain does not support the claim (no such transaction, another
    /// digest, sender or block, reverted, too few confirmations).
    #[error("anchor rejected: {0}")]
    Rejected(String),
    /// The transaction `tx_hash` was signed and sent, but whether the node
    /// accepted it is unknown.
    #[error("outcome of anchoring transaction {tx_hash} is unknown: {source}")]
    OutcomeUnknown {
        /// The hash of the signed transaction.
        tx_hash: String,
        /// What went wrong.
        #[source]
        source: NetError,
    },
    /// The node or the transport failed.
    #[error(transparent)]
    Net(#[from] NetError),
}

/// A transaction that anchors a digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorReceipt {
    /// The transaction hash, `0x` and 64 hex digits.
    pub tx_hash: String,
    /// The including block.
    pub block_number: u64,
}

/// The result of [`EthereumAnchor::verify_proof_on_chain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnChainVerification {
    /// The anchoring transaction.
    pub tx_hash: String,
    /// The including block.
    pub block_number: u64,
    /// The hash of the including block.
    pub block_hash: String,
    /// Confirmations at verification time (the including block counts 1).
    pub confirmations: u64,
    /// The account that sent the anchor.
    pub sender: String,
}

/// Anchors statute proofs on, and verifies them against, one Ethereum
/// network through a JSON-RPC node.
#[derive(Debug, Clone)]
pub struct EthereumAnchor {
    client: EthereumClient,
    network: BlockchainNetwork,
    signer: Option<Arc<Secp256k1SigningKey>>,
    expected_sender: Option<EthereumAddress>,
    min_confirmations: u64,
    wait: WaitOptions,
}

impl EthereumAnchor {
    /// An anchor for `network` through the node at `rpc_url`.
    ///
    /// # Errors
    ///
    /// [`BackendError::NotConfigured`] when `rpc_url` is `None`; the
    /// errors of [`HttpClient::new`] and [`EthereumClient::new`].
    pub fn connect(
        network: BlockchainNetwork,
        rpc_url: Option<&str>,
        options: &HttpClientOptions,
    ) -> Result<Self, AnchorError> {
        let url =
            rpc_url.ok_or_else(|| BackendError::not_configured("Ethereum JSON-RPC endpoint"))?;
        let http = HttpClient::new(options)?;
        Ok(Self::from_client(network, EthereumClient::new(http, url)?))
    }

    /// An anchor for `network` through an existing client.
    pub fn from_client(network: BlockchainNetwork, client: EthereumClient) -> Self {
        Self {
            client,
            network,
            signer: None,
            expected_sender: None,
            min_confirmations: 1,
            wait: WaitOptions::new(),
        }
    }

    /// The key that signs anchoring transactions. Its address also becomes
    /// the expected sender unless [`EthereumAnchor::expect_sender`] sets
    /// another.
    #[must_use]
    pub fn with_signer(mut self, key: Secp256k1SigningKey) -> Self {
        self.signer = Some(Arc::new(key));
        self
    }

    /// Accept anchors sent by `sender` only.
    #[must_use]
    pub fn expect_sender(mut self, sender: EthereumAddress) -> Self {
        self.expected_sender = Some(sender);
        self
    }

    /// Require at least this many confirmations when anchoring and when
    /// verifying (`0` counts as `1`).
    #[must_use]
    pub fn min_confirmations(mut self, confirmations: u64) -> Self {
        self.min_confirmations = confirmations.max(1);
        self
    }

    /// How long and how often to poll for receipts.
    #[must_use]
    pub fn wait_options(mut self, wait: WaitOptions) -> Self {
        self.wait = wait;
        self
    }

    /// The network of this anchor.
    pub fn network(&self) -> BlockchainNetwork {
        self.network
    }

    fn sender(&self) -> Result<EthereumAddress, AnchorError> {
        self.expected_sender
            .or_else(|| self.signer.as_ref().map(|k| k.ethereum_address()))
            .ok_or_else(|| BackendError::not_configured("expected anchor sender address").into())
    }

    /// Checks that the node serves the chain of this anchor's network and
    /// returns its chain id.
    ///
    /// # Errors
    ///
    /// [`VerificationError::NetworkMismatch`] for another chain; the
    /// errors of `eth_chainId`.
    pub async fn check_network(&self) -> Result<u64, AnchorError> {
        let actual = self.client.chain_id().await?;
        let expected = self.network.chain_id();
        if actual != expected {
            return Err(VerificationError::NetworkMismatch {
                expected: format!("{} (chain id {expected})", self.network),
                actual: format!("chain id {actual}"),
            }
            .into());
        }
        Ok(actual)
    }

    /// Anchors `digest` and waits for the receipt with the configured
    /// confirmations.
    ///
    /// # Errors
    ///
    /// [`BackendError::NotConfigured`] without a signing key;
    /// [`VerificationError::NetworkMismatch`]; [`AnchorError::OutcomeUnknown`]
    /// when the send or the wait gave no answer; [`AnchorError::Net`] when
    /// the node rejected the transaction or it reverted.
    pub async fn anchor_digest(&self, digest: &[u8]) -> Result<AnchorReceipt, AnchorError> {
        let key = self
            .signer
            .as_ref()
            .ok_or_else(|| BackendError::not_configured("Ethereum anchor signing key"))?;
        self.check_network().await?;
        let from = key.ethereum_address();
        let tx = self
            .client
            .prepare_transaction(from, Some(from), 0, anchor_calldata(digest)?)
            .await?;
        let signed = tx.sign(key)?;
        let hash = signed.hash();
        match self.client.send_raw_transaction(&signed).await {
            Ok(_) => {}
            // The node answered and refused: definitely not accepted.
            Err(e @ NetError::Rpc { .. }) => return Err(e.into()),
            Err(source) => {
                return Err(AnchorError::OutcomeUnknown {
                    tx_hash: hash.to_string(),
                    source,
                });
            }
        }
        let receipt = self.wait_for(hash).await?;
        Ok(AnchorReceipt {
            tx_hash: hash.to_string(),
            block_number: receipt.block_number(),
        })
    }

    /// Waits for the receipt of `hash` with the configured confirmations.
    ///
    /// # Errors
    ///
    /// [`AnchorError::OutcomeUnknown`] when the wait times out;
    /// [`AnchorError::Net`] when the transaction reverted or the node
    /// failed.
    pub async fn wait_for(&self, hash: TxHash) -> Result<TransactionReceipt, AnchorError> {
        let options = self.wait.confirmations(self.min_confirmations);
        match self.client.wait_for_receipt(hash, &options).await {
            Ok(receipt) => Ok(receipt),
            Err(source) if source.is_timeout() => Err(AnchorError::OutcomeUnknown {
                tx_hash: hash.to_string(),
                source,
            }),
            Err(e) => Err(e.into()),
        }
    }

    /// Anchors the content digest of `proof` (made by this release) and
    /// returns the proof with the transaction hash and block number.
    ///
    /// # Errors
    ///
    /// [`VerificationError::InvalidProof`] for a proof without a
    /// `sha256:<hex>` digest; [`VerificationError::NetworkMismatch`] when
    /// the proof is for another network; the errors of
    /// [`EthereumAnchor::anchor_digest`].
    pub async fn anchor_proof(&self, proof: &StatuteProof) -> Result<StatuteProof, AnchorError> {
        self.check_proof_network(proof.network)?;
        let digest = proof.digest().ok_or_else(|| {
            VerificationError::InvalidProof(
                "content_hash is not a sha256:<hex> digest (a 0.1.6 proof?)".into(),
            )
        })?;
        let receipt = self.anchor_digest(digest.as_bytes()).await?;
        Ok(proof
            .clone()
            .with_tx_details(receipt.tx_hash, receipt.block_number))
    }

    /// Anchors the Merkle root of `batch`.
    ///
    /// # Errors
    ///
    /// As [`EthereumAnchor::anchor_proof`].
    pub async fn anchor_batch(&self, batch: &BatchProof) -> Result<AnchorReceipt, AnchorError> {
        self.check_proof_network(batch.network)?;
        let root = batch.root_digest().ok_or_else(|| {
            VerificationError::InvalidProof("merkle_root is not a sha256:<hex> digest".into())
        })?;
        self.anchor_digest(root.as_bytes()).await
    }

    fn check_proof_network(&self, network: BlockchainNetwork) -> Result<(), AnchorError> {
        if network != self.network {
            return Err(VerificationError::NetworkMismatch {
                expected: self.network.to_string(),
                actual: network.to_string(),
            }
            .into());
        }
        Ok(())
    }

    /// Verifies that `proof` is the proof of `statute` and that its claimed
    /// transaction anchors its digest on this network (see the module
    /// documentation for every check).
    ///
    /// # Errors
    ///
    /// [`AnchorError::Verification`] when the proof does not match the
    /// statute or the network differs; [`BackendError::NotConfigured`]
    /// when no expected sender is known; [`AnchorError::Rejected`] when
    /// the chain does not support the claim; [`AnchorError::Net`] for node
    /// and transport failures.
    pub async fn verify_proof_on_chain(
        &self,
        statute: &Statute,
        proof: &StatuteProof,
    ) -> Result<OnChainVerification, AnchorError> {
        super::OnChainVerifier::new(self.network).try_verify_proof(statute, proof)?;
        self.check_proof_network(proof.network)?;
        let digest = proof
            .digest()
            .ok_or_else(|| AnchorError::Rejected("no content digest".into()))?;
        let (tx_hash, block_number) = match (&proof.tx_hash, proof.block_number) {
            (Some(t), Some(b)) => (t.as_str(), b),
            _ => {
                return Err(AnchorError::Rejected(
                    "the proof claims no transaction".into(),
                ));
            }
        };
        self.verify_digest_on_chain(digest.as_bytes(), tx_hash, block_number)
            .await
    }

    /// Verifies that transaction `tx_hash`, claimed to be in block
    /// `block_number`, anchors the Merkle root of `batch`. Check the batch
    /// against its statutes with [`super::BatchVerifier::try_verify_batch`].
    ///
    /// # Errors
    ///
    /// As [`EthereumAnchor::verify_proof_on_chain`].
    pub async fn verify_batch_on_chain(
        &self,
        batch: &BatchProof,
        tx_hash: &str,
        block_number: u64,
    ) -> Result<OnChainVerification, AnchorError> {
        self.check_proof_network(batch.network)?;
        let root = parse_sha256(&batch.merkle_root)
            .ok_or_else(|| AnchorError::Rejected("merkle_root is malformed".into()))?;
        self.verify_digest_on_chain(root.as_bytes(), tx_hash, block_number)
            .await
    }

    async fn verify_digest_on_chain(
        &self,
        digest: &[u8],
        tx_hash: &str,
        block_number: u64,
    ) -> Result<OnChainVerification, AnchorError> {
        let sender = self.sender()?;
        let hash: TxHash = tx_hash.parse().map_err(|_| {
            AnchorError::Rejected(format!("malformed transaction hash {tx_hash:?}"))
        })?;
        self.check_network().await?;
        let expect = AnchorExpectation::new()
            .sender(sender)
            .min_confirmations(self.min_confirmations);
        let anchor = match self.client.verify_anchor(hash, digest, &expect).await {
            Ok(anchor) => anchor,
            Err(NetError::Ethereum(e)) => return Err(AnchorError::Rejected(e.to_string())),
            Err(e) => return Err(e.into()),
        };
        if anchor.block_number() != block_number {
            return Err(AnchorError::Rejected(format!(
                "the transaction is in block {}, the proof claims {block_number}",
                anchor.block_number()
            )));
        }
        Ok(OnChainVerification {
            tx_hash: anchor.transaction_hash().to_string(),
            block_number: anchor.block_number(),
            block_hash: anchor.block_hash().to_string(),
            confirmations: anchor.confirmations(),
            sender: anchor.sender().to_string(),
        })
    }
}

#[cfg(all(test, feature = "ethereum-tests"))]
#[path = "ethereum_tests.rs"]
mod tests;
