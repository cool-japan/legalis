//! What identifies a generated contract, and how to publish that.
//!
//! * [`contract_digest`]: SHA-256 over every field of a
//!   [`GeneratedContract`]. This is what gets anchored and time-stamped.
//! * [`source_cid`]: the content identifier of the source on IPFS.
//! * With the feature `ipfs`: `publish_source` and `fetch_source`; every
//!   byte read is checked against the identifier.
//! * With `opentimestamps`: `stamp_contract` and `verify_stamp`.
//! * With `ethereum`: `anchor_contract` and `verify_anchor`.
//!
//! The network functions take a configured client of `legalis_net` and return
//! its error unchanged, since that tells whether a transaction may have been
//! sent although no answer came. Nothing here falls back to a local
//! substitute.

use legalis_crypto::hash::{HashAlgorithm, sha256};
use legalis_crypto::multiformats::{Cid, Multicodec};

use crate::functions::ChainResult;
use crate::types_19::{ChainError, GeneratedContract};

/// Largest source that is one IPFS block, the default chunk size of Kubo.
pub const MAX_SOURCE_LEN: usize = 256 * 1024;

const DIGEST_CONTEXT: &[u8] = b"legalis-chain/generated-contract/v1";

/// SHA-256 over the name, platform, source, ABI and deployment script of a
/// contract, each with its length in front, so that no two different
/// contracts give the same input to the hash.
#[must_use]
pub fn contract_digest(contract: &GeneratedContract) -> [u8; 32] {
    let platform = format!("{:?}", contract.platform);
    let mut input = DIGEST_CONTEXT.to_vec();
    for field in [
        Some(&contract.name),
        Some(&platform),
        Some(&contract.source),
        contract.abi.as_ref(),
        contract.deployment_script.as_ref(),
    ] {
        match field {
            None => input.push(0),
            Some(text) => {
                input.push(1);
                input.extend((text.len() as u64).to_be_bytes());
                input.extend(text.as_bytes());
            }
        }
    }
    *sha256(&input).as_bytes()
}

/// The CIDv1 (raw, SHA-256) of the source: what
/// `ipfs add --cid-version=1` prints for a file with it.
///
/// # Errors
///
/// [`ChainError::GenerationError`] for a source longer than
/// [`MAX_SOURCE_LEN`], which IPFS splits into several blocks.
pub fn source_cid(contract: &GeneratedContract) -> ChainResult<Cid> {
    let bytes = contract.source.as_bytes();
    if bytes.len() > MAX_SOURCE_LEN {
        return Err(ChainError::GenerationError(format!(
            "the source has {} bytes, more than the {MAX_SOURCE_LEN} of one IPFS block",
            bytes.len()
        )));
    }
    Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, bytes)
        .map_err(|e| ChainError::GenerationError(e.to_string()))
}

#[cfg(feature = "ipfs")]
mod ipfs {
    use legalis_crypto::multiformats::{Cid, CidVersion};
    use legalis_net::NetError;
    use legalis_net::ipfs::{AddOptions, GatewayClient, KuboClient};

    use crate::types_19::GeneratedContract;

    /// Adds the source to an IPFS node, pinned, and returns its identifier,
    /// which the client has compared with one computed locally. For sources
    /// up to [`super::MAX_SOURCE_LEN`] it is [`super::source_cid`].
    ///
    /// # Errors
    ///
    /// Those of [`KuboClient::add`].
    pub async fn publish_source(
        node: &KuboClient,
        contract: &GeneratedContract,
    ) -> Result<Cid, NetError> {
        let options = AddOptions::new()
            .cid_version(CidVersion::V1)
            .raw_leaves(true)
            .pin(true);
        let added = node.add(contract.source.as_bytes(), &options).await?;
        Ok(added.cid)
    }

    /// Reads a source from a gateway, which need not be trusted: bytes that
    /// do not belong to the identifier are an error.
    ///
    /// # Errors
    ///
    /// Those of [`GatewayClient::cat_bytes`].
    pub async fn fetch_source(gateway: &GatewayClient, cid: &Cid) -> Result<Vec<u8>, NetError> {
        gateway.cat_bytes(cid).await
    }
}

#[cfg(feature = "ipfs")]
pub use ipfs::{fetch_source, publish_source};

#[cfg(feature = "opentimestamps")]
mod stamps {
    use legalis_net::NetError;
    use legalis_net::opentimestamps::{
        CalendarClient, DetachedTimestamp, FileHashOp, Verification, Verifier,
    };

    use super::contract_digest;
    use crate::types_19::GeneratedContract;

    /// Submits [`contract_digest`] to the calendars. The proof is pending
    /// until a calendar has written it into a Bitcoin block; complete it later
    /// with [`CalendarClient::upgrade`].
    ///
    /// # Errors
    ///
    /// Those of [`CalendarClient::stamp`].
    pub async fn stamp_contract(
        calendars: &CalendarClient,
        contract: &GeneratedContract,
    ) -> Result<DetachedTimestamp, NetError> {
        let mut proof =
            DetachedTimestamp::for_digest(FileHashOp::Sha256, &contract_digest(contract))?;
        calendars.stamp(&mut proof).await?;
        Ok(proof)
    }

    /// Checks that the proof is about this contract and what it shows; ask
    /// the result with [`Verification::is_confirmed`]. A confirmation is as
    /// good as the source of block headers that the verifier was given:
    /// headers are checked for their proof of work only.
    ///
    /// # Errors
    ///
    /// Those of [`Verifier::verify_digest`], among them that the proof is
    /// about something else.
    pub async fn verify_stamp(
        verifier: &Verifier,
        contract: &GeneratedContract,
        proof: &DetachedTimestamp,
    ) -> Result<Verification, NetError> {
        verifier
            .verify_digest(proof, &contract_digest(contract))
            .await
    }
}

#[cfg(feature = "opentimestamps")]
pub use stamps::{stamp_contract, verify_stamp};

#[cfg(feature = "ethereum")]
mod anchors {
    use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
    use legalis_net::NetError;
    use legalis_net::ethereum::{AnchorExpectation, EthereumClient, TxHash, VerifiedAnchor};

    use super::contract_digest;
    use crate::types_19::GeneratedContract;

    /// Sends a transaction that carries [`contract_digest`]. It is an anchor
    /// once [`verify_anchor`] accepts it.
    ///
    /// # Errors
    ///
    /// Those of [`EthereumClient::anchor`].
    pub async fn anchor_contract(
        node: &EthereumClient,
        key: &Secp256k1SigningKey,
        contract: &GeneratedContract,
    ) -> Result<TxHash, NetError> {
        node.anchor(key, &contract_digest(contract), None).await
    }

    /// Checks that the mined transaction carries the digest of this contract,
    /// that `sender` sent it and that it has `confirmations`. The node is
    /// trusted for its view of the chain.
    ///
    /// # Errors
    ///
    /// Those of [`EthereumClient::verify_anchor`].
    pub async fn verify_anchor(
        node: &EthereumClient,
        transaction: TxHash,
        contract: &GeneratedContract,
        sender: EthereumAddress,
        confirmations: u64,
    ) -> Result<VerifiedAnchor, NetError> {
        let expected = AnchorExpectation::new()
            .sender(sender)
            .min_confirmations(confirmations);
        node.verify_anchor(transaction, &contract_digest(contract), &expected)
            .await
    }
}

#[cfg(feature = "ethereum")]
pub use anchors::{anchor_contract, verify_anchor};
