//! Signed operations of a [`TokenLedger`](super::TokenLedger).

use super::{ApiOperation, TokenTransaction};
use crate::blockchain::Address;
use crate::blockchain::authorization::{Authorization, address_of};
use crate::crypto_contexts::TOKEN_TRANSACTION;
use crate::{DiffError, DiffResult};
use legalis_crypto::sign::{PublicKeyId, SigningKey};
use serde::{Deserialize, Serialize};

/// Start of [`TokenTransaction::auth_tag`]; the JSON of the [`Authorization`]
/// follows. 0.1.6 wrote 64 hexadecimal digits.
const TAG_PREFIX: &str = "v1:";

/// What the owner of an account can order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TokenOperation {
    /// Give tokens to another account, and a fee to the treasury.
    Transfer {
        /// The recipient.
        to: Address,
        /// What the recipient gets.
        amount: u64,
        /// What the treasury gets.
        fee: u64,
    },
    /// Destroy tokens.
    Burn {
        /// How many.
        amount: u64,
    },
    /// Pay for a call of the API.
    Charge {
        /// The operation that is called.
        operation: ApiOperation,
        /// The price the payer agrees to.
        price: u64,
    },
}

impl TokenOperation {
    /// Kind and arguments for signing. Numbers are text because canonical
    /// JSON has no integers above 2^53.
    fn payload(&self) -> (&'static str, Vec<String>) {
        match self {
            Self::Transfer { to, amount, fee } => (
                "transfer",
                vec![to.to_string(), amount.to_string(), fee.to_string()],
            ),
            Self::Burn { amount } => ("burn", vec![amount.to_string()]),
            Self::Charge { operation, price } => (
                "charge",
                vec![operation.name().to_string(), price.to_string()],
            ),
        }
    }
}

/// An operation signed by the owner of the account it draws on.
///
/// The signature covers the name of the ledger, the account, its nonce and the
/// operation, so it is good for one use on one ledger. It contains the public
/// key, whose hash is the address: anyone can check it with [`Self::verify`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedTransaction {
    ledger: String,
    from: Address,
    nonce: u64,
    operation: TokenOperation,
    authorization: Authorization,
}

impl SignedTransaction {
    /// Signs an operation on the account of `key`
    /// ([`address_of`] its public key).
    ///
    /// `ledger` is [`TokenLedger::id`](super::TokenLedger::id) and `nonce` is
    /// [`TokenLedger::expected_nonce`](super::TokenLedger::expected_nonce) of
    /// the account.
    ///
    /// # Errors
    ///
    /// When signing fails.
    pub fn sign(
        ledger: &str,
        nonce: u64,
        operation: TokenOperation,
        key: &SigningKey,
    ) -> DiffResult<Self> {
        let from = address_of(key.public_key());
        let payload = payload(ledger, &from, nonce, &operation);
        let authorization = Authorization::sign(TOKEN_TRANSACTION, &payload, key)?;
        Ok(Self {
            ledger: ledger.to_string(),
            from,
            nonce,
            operation,
            authorization,
        })
    }

    /// Checks that the owner of [`Self::from`] signed exactly this, and
    /// returns the key. Whether a ledger carried it out is another question.
    ///
    /// # Errors
    ///
    /// As [`Authorization::verify`].
    pub fn verify(&self) -> DiffResult<PublicKeyId> {
        let payload = payload(&self.ledger, &self.from, self.nonce, &self.operation);
        self.authorization
            .verify(TOKEN_TRANSACTION, &payload, &self.from)
    }

    /// The ledger it is for.
    #[must_use]
    pub fn ledger(&self) -> &str {
        &self.ledger
    }

    /// The account it draws on.
    #[must_use]
    pub fn from(&self) -> &Address {
        &self.from
    }

    /// The nonce of the account it uses up.
    #[must_use]
    pub fn nonce(&self) -> u64 {
        self.nonce
    }

    /// What is ordered.
    #[must_use]
    pub fn operation(&self) -> &TokenOperation {
        &self.operation
    }

    /// The record of a transfer; `None` for another operation.
    ///
    /// # Errors
    ///
    /// When the authorization cannot be written as JSON.
    pub fn to_transfer_record(&self) -> DiffResult<Option<TokenTransaction>> {
        let TokenOperation::Transfer { to, amount, fee } = &self.operation else {
            return Ok(None);
        };
        let tag = serde_json::to_string(&self.authorization)
            .map_err(|err| DiffError::SerializationError(err.to_string()))?;
        Ok(Some(TokenTransaction {
            from: self.from.to_string(),
            to: to.to_string(),
            amount: *amount,
            fee: *fee,
            nonce: self.nonce,
            auth_tag: format!("{TAG_PREFIX}{tag}"),
        }))
    }
}

pub(super) fn payload(
    ledger: &str,
    from: &Address,
    nonce: u64,
    operation: &TokenOperation,
) -> impl Serialize + use<> {
    let (kind, arguments) = operation.payload();
    (
        ledger.to_string(),
        from.to_string(),
        nonce.to_string(),
        kind,
        arguments,
    )
}

impl TokenTransaction {
    /// Whether this was written by 0.1.6, whose tag nobody can check.
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.auth_tag.len() == 64 && self.auth_tag.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Checks that the owner of [`Self::from`](TokenTransaction::from) signed
    /// exactly this transfer for the ledger of that name, and returns the key.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] when that is not proven, always for
    /// a record of 0.1.6; otherwise as [`Authorization::verify`].
    pub fn verify(&self, ledger: &str) -> DiffResult<PublicKeyId> {
        let Some(tag) = self.auth_tag.strip_prefix(TAG_PREFIX) else {
            return Err(DiffError::AuthenticationFailed(if self.is_legacy() {
                "the tag was written by 0.1.6; only the holder of the secret could check it"
                    .to_string()
            } else {
                "the transaction is not signed".to_string()
            }));
        };
        SignedTransaction {
            ledger: ledger.to_string(),
            from: Address::from_label(self.from.as_str()),
            nonce: self.nonce,
            operation: TokenOperation::Transfer {
                to: Address::from_label(self.to.as_str()),
                amount: self.amount,
                fee: self.fee,
            },
            authorization: serde_json::from_str(tag)
                .map_err(|err| DiffError::SerializationError(err.to_string()))?,
        }
        .verify()
    }
}
