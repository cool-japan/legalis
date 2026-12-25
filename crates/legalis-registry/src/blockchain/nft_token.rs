//! Which token is meant: an ERC-721 or ERC-1155 token id is unique within
//! its contract only, so a token is named by network, contract and id.

use super::nft_chain::token_id_word;
use super::{EthereumNetwork, NftContractAddress, NftOwnershipManager, StatuteNft};
use crate::error::{ServiceError, ServiceResult};

/// The full name of an NFT: network, contract and token id.
///
/// Two names are equal when they name the same token: contract addresses
/// are compared without regard to letter case, token ids as numbers when
/// both are `uint256` values (`7` and `0x07`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NftToken {
    /// The network the contract is on.
    pub network: EthereumNetwork,
    /// The contract.
    pub contract_address: NftContractAddress,
    /// The token id within the contract.
    pub token_id: String,
}

impl NftToken {
    /// The token `token_id` of the contract at `contract_address`.
    pub fn new(
        network: EthereumNetwork,
        contract_address: NftContractAddress,
        token_id: impl Into<String>,
    ) -> Self {
        Self {
            network,
            contract_address,
            token_id: token_id.into(),
        }
    }

    /// The token `nft` is a record of.
    #[must_use]
    pub fn of(nft: &StatuteNft) -> Self {
        Self::new(
            nft.network,
            nft.contract_address.clone(),
            nft.token_id.clone(),
        )
    }

    fn names(&self, nft: &StatuteNft) -> bool {
        self.network == nft.network
            && self
                .contract_address
                .as_str()
                .eq_ignore_ascii_case(nft.contract_address.as_str())
            && same_id(&self.token_id, &nft.token_id)
    }

    /// The text that stands for the transfer of this token by `tx_hash` in
    /// the manager's set of verified transfers.
    pub(super) fn transfer_key(&self, tx_hash: &str) -> String {
        let id = token_id_word(&self.token_id).map_or_else(
            |_| self.token_id.clone(),
            |word| legalis_crypto::encoding::hex_encode(&word),
        );
        format!(
            "{}/{}/{}/{id}",
            tx_hash.to_ascii_lowercase(),
            self.network.chain_id(),
            self.contract_address.as_str().to_ascii_lowercase(),
        )
    }
}

impl PartialEq for NftToken {
    fn eq(&self, other: &Self) -> bool {
        self.network == other.network
            && self
                .contract_address
                .as_str()
                .eq_ignore_ascii_case(other.contract_address.as_str())
            && same_id(&self.token_id, &other.token_id)
    }
}

impl Eq for NftToken {}

impl std::fmt::Display for NftToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "token {:?} of contract {} on {}",
            self.token_id,
            self.contract_address.as_str(),
            self.network.name()
        )
    }
}

fn same_id(a: &str, b: &str) -> bool {
    a == b || matches!((token_id_word(a), token_id_word(b)), (Ok(a), Ok(b)) if a == b)
}

impl NftOwnershipManager {
    /// The tokens on record with the id `token_id`: one for each contract
    /// that has such a token.
    #[must_use]
    pub fn tokens_with_id(&self, token_id: &str) -> Vec<NftToken> {
        let mut tokens: Vec<NftToken> = Vec::new();
        for nft in self.nfts.values().flatten() {
            if same_id(&nft.token_id, token_id) {
                let token = NftToken::of(nft);
                if !tokens.contains(&token) {
                    tokens.push(token);
                }
            }
        }
        tokens
    }

    /// The one token with the id `token_id`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when no token has the id, and when
    /// tokens of several contracts have it.
    pub(super) fn only_token_with_id(&self, token_id: &str) -> ServiceResult<NftToken> {
        let mut tokens = self.tokens_with_id(token_id);
        match (tokens.pop(), tokens.len()) {
            (Some(token), 0) => Ok(token),
            (None, _) => Err(ServiceError::invalid(format!(
                "unknown NFT token {token_id:?}"
            ))),
            (Some(_), others) => Err(ServiceError::invalid(format!(
                "{} contracts have a token {token_id:?}: name the contract (NftToken)",
                others + 1
            ))),
        }
    }

    /// The record of `token`: with several records of the same token, the
    /// one added last.
    #[must_use]
    pub fn get_nft(&self, token: &NftToken) -> Option<&StatuteNft> {
        let latest = self.token_index.get(&token.token_id);
        self.nfts
            .values()
            .flatten()
            .filter(|nft| token.names(nft))
            .max_by_key(|nft| (latest == Some(&nft.nft_id), nft.minted_at, nft.nft_id))
    }

    /// [`Self::get_nft`], to change the record.
    pub fn get_nft_mut(&mut self, token: &NftToken) -> Option<&mut StatuteNft> {
        let id = self.get_nft(token)?.nft_id;
        self.nfts
            .values_mut()
            .flatten()
            .find(|nft| nft.nft_id == id && token.names(nft))
    }

    /// The record of `token`, or an error naming it.
    pub(super) fn require_nft(&self, token: &NftToken) -> ServiceResult<&StatuteNft> {
        self.get_nft(token)
            .ok_or_else(|| ServiceError::invalid(format!("unknown NFT: {token}")))
    }
}
