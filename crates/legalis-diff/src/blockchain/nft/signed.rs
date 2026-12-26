//! Signed operations on the tokens of an
//! [`NftRegistry`](super::NftRegistry).

use super::{DiffNft, token_id_for};
use crate::blockchain::Address;
use crate::blockchain::authorization::{Authorization, address_of};
use crate::crypto_contexts::NFT_OPERATION;
use crate::{DiffError, DiffResult};
use legalis_crypto::sign::{PublicKeyId, SigningKey};
use serde::{Deserialize, Serialize};

/// What the owner of a token can order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum NftOperation {
    /// Give the token to another owner.
    Transfer {
        /// The new owner.
        to: Address,
    },
    /// Destroy the token.
    Burn,
}

/// An operation on a token in its present state, for the owner to sign. Made
/// by [`NftRegistry::prepare`](super::NftRegistry::prepare).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftRequest {
    pub(super) registry: String,
    pub(super) token_id: String,
    pub(super) owner: Address,
    /// The number of operations before this one.
    pub(super) sequence: u64,
    /// The hash of the last provenance entry.
    pub(super) provenance_head: String,
    pub(super) operation: NftOperation,
}

impl NftRequest {
    /// The registry it is for.
    #[must_use]
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// The token.
    #[must_use]
    pub fn token_id(&self) -> &str {
        &self.token_id
    }

    /// The owner, who has to sign.
    #[must_use]
    pub fn owner(&self) -> &Address {
        &self.owner
    }

    /// What is ordered.
    #[must_use]
    pub fn operation(&self) -> &NftOperation {
        &self.operation
    }

    /// The number as text: canonical JSON has no integers above 2^53.
    pub(super) fn payload(&self) -> impl Serialize + '_ {
        let (kind, to) = match &self.operation {
            NftOperation::Transfer { to } => ("transfer", Some(to.as_str())),
            NftOperation::Burn => ("burn", None),
        };
        (
            &self.registry,
            &self.token_id,
            &self.owner,
            self.sequence.to_string(),
            &self.provenance_head,
            kind,
            to,
        )
    }

    /// Signs the request with the key of the owner.
    ///
    /// # Errors
    ///
    /// [`DiffError::AccessDenied`] when the key is not the owner's, and when
    /// signing fails.
    pub fn sign(self, key: &SigningKey) -> DiffResult<SignedNftOperation> {
        if address_of(key.public_key()) != self.owner {
            return Err(DiffError::AccessDenied(format!(
                "the key is not the one of the owner {}",
                self.owner
            )));
        }
        let authorization = Authorization::sign(NFT_OPERATION, &self.payload(), key)?;
        Ok(SignedNftOperation {
            request: self,
            authorization,
        })
    }
}

/// An operation signed by the owner of the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedNftOperation {
    request: NftRequest,
    authorization: Authorization,
}

impl SignedNftOperation {
    /// What was signed.
    #[must_use]
    pub fn request(&self) -> &NftRequest {
        &self.request
    }

    /// Checks that the owner named in the request signed exactly it, and
    /// returns the key. Whether that is the owner of the token, and whether
    /// the operation was carried out, only the registry knows.
    ///
    /// # Errors
    ///
    /// As [`Authorization::verify`].
    pub fn verify(&self) -> DiffResult<PublicKeyId> {
        self.authorization
            .verify(NFT_OPERATION, &self.request.payload(), &self.request.owner)
    }
}

/// A token with the signatures of all its transfers, from
/// [`NftRegistry::proof`](super::NftRegistry::proof).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftProof {
    /// The token.
    pub token: DiffNft,
    /// The signed transfers, one for every provenance entry after the mint.
    pub transfers: Vec<SignedNftOperation>,
}

impl NftProof {
    /// Checks that the token was handed from its first owner to the present
    /// one by transfers that each owner signed, in the registry of that name.
    ///
    /// That is all it shows. Who minted the token, who its first owner was (so
    /// the owner of a token that was never transferred), the times, and what the
    /// metadata says beyond statute and diff hash are the word of the registry.
    /// The token may also have been moved or burned since: ask the registry.
    ///
    /// # Errors
    ///
    /// [`DiffError::ChainIntegrity`] when token, provenance and signed
    /// transfers do not fit together; [`DiffError::AccessDenied`] or
    /// [`DiffError::AuthenticationFailed`] when an owner did not sign.
    pub fn verify(&self, registry: &str) -> DiffResult<()> {
        let broken = |what: &str| Err(DiffError::ChainIntegrity(what.to_string()));
        let token = &self.token;
        if token.token_id != token_id_for(&token.metadata.diff_hash, &token.metadata.statute_id) {
            return broken("the token ID is not the one of the diff");
        }
        if !token.verify_provenance() {
            return broken("the provenance of the token is inconsistent");
        }
        let moves = token.provenance.get(1..).unwrap_or_default();
        if moves.len() != self.transfers.len() {
            return broken("there is not one signed transfer for each provenance entry");
        }
        let mut last = None;
        for (entry, signed) in moves.iter().zip(&self.transfers) {
            let request = &signed.request;
            let same = request.registry == registry
                && request.token_id == token.token_id
                && Some(request.owner.as_str()) == entry.from.as_deref()
                && request.provenance_head == entry.previous_hash
                && last.is_none_or(|last| request.sequence > last)
                && matches!(&request.operation, NftOperation::Transfer { to }
                    if to.as_str() == entry.to);
            if !same {
                return broken("a signed transfer is not the one of the provenance entry");
            }
            signed.verify()?;
            last = Some(request.sequence);
        }
        Ok(())
    }
}
