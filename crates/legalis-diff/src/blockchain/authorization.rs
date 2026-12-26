//! Signed authorizations: how the owner of an [`Address`] agrees to an
//! operation on what the address holds.
//!
//! An address is derived from a public key ([`address_of`]). An
//! [`Authorization`] carries that key and a signature over the operation, so
//! anyone can check both: the key gives the address, and the signature is of
//! that key over exactly this operation. The context string says what kind of
//! operation it is ([`crate::crypto_contexts`]); a signature for one kind is
//! none for another. Against replay, the payload has to contain something that
//! is used once (a sequence number, a previous hash).
//!
//! ```
//! use legalis_crypto::sign::SigningKey;
//! use legalis_diff::blockchain::authorization::{Authorization, address_of};
//! use legalis_diff::crypto_contexts::{NFT_OPERATION, TOKEN_TRANSACTION};
//!
//! let key = SigningKey::generate(Default::default())?;
//! let owner = address_of(key.public_key());
//! let transfer = ("transfer", owner.as_str(), "0xother", 5, "sequence 7");
//!
//! let authorization = Authorization::sign(TOKEN_TRANSACTION, &transfer, &key)?;
//! authorization.verify(TOKEN_TRANSACTION, &transfer, &owner)?;
//!
//! let more = ("transfer", owner.as_str(), "0xother", 500, "sequence 7");
//! assert!(authorization.verify(TOKEN_TRANSACTION, &more, &owner).is_err());
//! assert!(authorization.verify(NFT_OPERATION, &transfer, &owner).is_err());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::Address;
use crate::{DiffError, DiffResult};
use legalis_crypto::canonical::to_canonical_bytes;
use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, SigningKey};
use serde::{Deserialize, Serialize};

/// The address that the holder of a key controls.
#[must_use]
pub fn address_of(key: &PublicKey) -> Address {
    Address::from_key(&key.to_bytes())
}

/// A signature over an operation, with the public key it was made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authorization {
    public_key: String,
    signature: String,
}

impl Authorization {
    /// Signs an operation.
    ///
    /// # Errors
    ///
    /// When the payload has no canonical JSON form, or signing fails.
    pub fn sign<T: Serialize>(context: &str, payload: &T, key: &SigningKey) -> DiffResult<Self> {
        let signature = key.sign(context, &to_canonical_bytes(payload)?)?;
        Ok(Self {
            public_key: hex_encode(&key.public_key().to_bytes()),
            signature: hex_encode(&signature.to_bytes()),
        })
    }

    /// Checks that the holder of `owner` signed exactly this operation, and
    /// returns the key.
    ///
    /// # Errors
    ///
    /// [`DiffError::AccessDenied`] when the key is not the one of `owner`,
    /// [`DiffError::AuthenticationFailed`] when the signature does not cover
    /// this operation, [`DiffError::SerializationError`] when the
    /// authorization is malformed.
    pub fn verify<T: Serialize>(
        &self,
        context: &str,
        payload: &T,
        owner: &Address,
    ) -> DiffResult<PublicKeyId> {
        let key = PublicKey::from_bytes(&hex_decode(&self.public_key)?)?;
        let signature = Signature::from_bytes(&hex_decode(&self.signature)?)?;
        if address_of(&key) != *owner {
            return Err(DiffError::AccessDenied(format!(
                "the authorization is not of the owner {owner}"
            )));
        }
        key.verify(context, &to_canonical_bytes(payload)?, &signature)?;
        Ok(key.key_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto_contexts::TOKEN_TRANSACTION;

    #[test]
    fn only_the_owner_authorizes() -> DiffResult<()> {
        let key = SigningKey::generate(Default::default())?;
        let thief = SigningKey::generate(Default::default())?;
        let owner = address_of(key.public_key());
        let payload = ("burn", 7);
        let stolen = Authorization::sign(TOKEN_TRANSACTION, &payload, &thief)?;
        assert!(matches!(
            stolen.verify(TOKEN_TRANSACTION, &payload, &owner),
            Err(DiffError::AccessDenied(_))
        ));
        // The key of the owner with the signature of the thief.
        let mixed = Authorization {
            public_key: Authorization::sign(TOKEN_TRANSACTION, &payload, &key)?.public_key,
            signature: stolen.signature,
        };
        assert!(matches!(
            mixed.verify(TOKEN_TRANSACTION, &payload, &owner),
            Err(DiffError::AuthenticationFailed(_))
        ));
        let garbage = Authorization {
            public_key: "zz".into(),
            signature: String::new(),
        };
        assert!(garbage.verify(TOKEN_TRANSACTION, &payload, &owner).is_err());
        Ok(())
    }
}
