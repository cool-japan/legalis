//! Token ledger and metered, pay-per-call pricing for paid API access.
//!
//! [`TokenLedger`] is an account-based, integer-exact ledger of a utility token
//! used to pay for diff-service API calls. It lives in this process:
//!
//! - **Ownership** — an account's [`Address`] is the hash of a public key
//!   ([`address_of`](super::authorization::address_of)). Every operation on the
//!   account is a [`SignedTransaction`] of that key. The ledger never sees the
//!   secret key, and anyone can check the signature later.
//! - **Replay protection** — every account has a nonce that each operation
//!   uses up, and a signature names the ledger it is for: give each ledger a
//!   name of its own ([`TokenLedger::with_id`]).
//! - **Conservation** — `mint`/`burn` adjust the total supply; transfers and
//!   fees never create or destroy tokens, and all arithmetic is overflow-checked.
//! - **Metering** — a [`PricingTable`] assigns a token cost to each
//!   [`ApiOperation`]; [`TokenLedger::submit_charge`] debits the caller and
//!   credits the treasury, recording per-account usage for billing.
//!
//! Whoever runs the process decides what is minted and could change any
//! balance: the ledger proves what the owners ordered, not that the operator is
//! honest. Tokens at an address that is not the hash of a public key (a label,
//! or a secret of 0.1.6) cannot be spent, and neither can those of the treasury.
//! Nothing here is settled on a public chain.
//!
//! ```
//! use legalis_crypto::sign::SigningKey;
//! use legalis_diff::blockchain::authorization::address_of;
//! use legalis_diff::blockchain::{Address, TokenLedger};
//! use legalis_diff::blockchain::token::{SignedTransaction, TokenOperation};
//!
//! let key = SigningKey::generate(Default::default())?;
//! let alice = address_of(key.public_key());
//! let bob = Address::from_label("bob");
//! let mut ledger = TokenLedger::with_id("billing.example/2026");
//! ledger.mint(&alice, 1_000)?;
//!
//! let transfer = SignedTransaction::sign(
//!     ledger.id(),
//!     ledger.expected_nonce(&alice),
//!     TokenOperation::Transfer { to: bob.clone(), amount: 300, fee: 10 },
//!     &key,
//! )?;
//! ledger.submit(&transfer)?;
//! assert_eq!(ledger.balance(&bob), 300);
//! assert!(ledger.submit(&transfer).is_err(), "used up");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use super::{Address, sha256_parts};
use crate::{DiffError, DiffResult};
use legalis_crypto::sign::SigningKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

mod signed;

pub use signed::{SignedTransaction, TokenOperation};

/// [`TokenLedger::id`] of a ledger that was not given a name.
const DEFAULT_ID: &str = "legalis-diff";

/// The well-known treasury account that receives fees and API charges.
fn treasury() -> Address {
    Address::from_label("treasury")
}

/// A recorded token transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenTransaction {
    /// Sender address.
    pub from: String,
    /// Recipient address.
    pub to: String,
    /// Amount transferred.
    pub amount: u64,
    /// Fee paid to the treasury.
    pub fee: u64,
    /// Sender nonce consumed by this transfer.
    pub nonce: u64,
    /// The signature of the sender, checked by [`TokenTransaction::verify`].
    pub auth_tag: String,
}

/// An API operation that can be metered and charged for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApiOperation {
    /// A structural/semantic diff computation.
    ComputeDiff,
    /// A deeper semantic analysis pass.
    SemanticAnalysis,
    /// An LLM-backed natural-language explanation.
    LlmExplanation,
    /// A batch export to one or more formats.
    BatchExport,
    /// A quantum-inspired comparison.
    QuantumCompare,
    /// Anchoring a diff hash to an external chain.
    ChainAnchor,
}

impl ApiOperation {
    /// The name in signatures and usage reports.
    fn name(self) -> &'static str {
        match self {
            Self::ComputeDiff => "ComputeDiff",
            Self::SemanticAnalysis => "SemanticAnalysis",
            Self::LlmExplanation => "LlmExplanation",
            Self::BatchExport => "BatchExport",
            Self::QuantumCompare => "QuantumCompare",
            Self::ChainAnchor => "ChainAnchor",
        }
    }
}

/// Maps [`ApiOperation`]s to token prices.
#[derive(Debug, Clone)]
pub struct PricingTable {
    prices: HashMap<ApiOperation, u64>,
    default_price: u64,
}

impl PricingTable {
    /// Creates a pricing table with sensible default prices.
    pub fn new() -> Self {
        let mut prices = HashMap::new();
        prices.insert(ApiOperation::ComputeDiff, 1);
        prices.insert(ApiOperation::SemanticAnalysis, 3);
        prices.insert(ApiOperation::LlmExplanation, 10);
        prices.insert(ApiOperation::BatchExport, 5);
        prices.insert(ApiOperation::QuantumCompare, 8);
        prices.insert(ApiOperation::ChainAnchor, 4);
        Self {
            prices,
            default_price: 1,
        }
    }

    /// Overrides the price of an operation (builder style).
    pub fn with_price(mut self, op: ApiOperation, price: u64) -> Self {
        self.prices.insert(op, price);
        self
    }

    /// Returns the price of an operation, falling back to the default price.
    pub fn price_of(&self, op: ApiOperation) -> u64 {
        self.prices.get(&op).copied().unwrap_or(self.default_price)
    }
}

impl Default for PricingTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-account usage summary for billing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The account the report is for.
    pub account: String,
    /// Total tokens spent on metered API calls.
    pub total_spent: u64,
    /// Total number of metered calls.
    pub calls: u64,
    /// Call counts keyed by operation name.
    pub by_operation: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default)]
struct AccountState {
    balance: u64,
    nonce: u64,
    spent: u64,
    usage: HashMap<ApiOperation, u64>,
}

/// An account-based token ledger.
#[derive(Debug, Clone)]
pub struct TokenLedger {
    id: String,
    accounts: HashMap<Address, AccountState>,
    supply: u64,
}

impl TokenLedger {
    /// Creates an empty ledger with a zero-balance treasury, named
    /// `legalis-diff` like every other ledger made this way. A signature for
    /// one of them is good for all: where there are several, use
    /// [`Self::with_id`].
    pub fn new() -> Self {
        Self::with_id(DEFAULT_ID)
    }

    /// Creates an empty ledger with a name that no other ledger has. The
    /// owners sign it with every operation.
    pub fn with_id(id: impl Into<String>) -> Self {
        let mut accounts = HashMap::new();
        accounts.insert(treasury(), AccountState::default());
        Self {
            id: id.into(),
            accounts,
            supply: 0,
        }
    }

    /// The name of the ledger.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The treasury address.
    pub fn treasury_address(&self) -> Address {
        treasury()
    }

    /// Total tokens in existence.
    pub fn total_supply(&self) -> u64 {
        self.supply
    }

    /// Balance of an account (zero if unknown).
    pub fn balance(&self, address: &Address) -> u64 {
        self.accounts.get(address).map(|a| a.balance).unwrap_or(0)
    }

    /// The next valid nonce for an account.
    pub fn expected_nonce(&self, address: &Address) -> u64 {
        self.accounts.get(address).map(|a| a.nonce).unwrap_or(0)
    }

    /// Tokens an account has spent on metered API calls.
    pub fn spent(&self, address: &Address) -> u64 {
        self.accounts.get(address).map(|a| a.spent).unwrap_or(0)
    }

    fn entry(&mut self, address: &Address) -> &mut AccountState {
        self.accounts.entry(address.clone()).or_default()
    }

    /// Mints `amount` tokens to `to`, increasing total supply. This is the
    /// operator's decision; nobody signs it.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::InvalidTransaction`] on supply or balance overflow.
    pub fn mint(&mut self, to: &Address, amount: u64) -> DiffResult<()> {
        self.supply = self
            .supply
            .checked_add(amount)
            .ok_or_else(|| DiffError::InvalidTransaction("total supply overflow".to_string()))?;
        let account = self.entry(to);
        account.balance = account
            .balance
            .checked_add(amount)
            .ok_or_else(|| DiffError::InvalidTransaction("balance overflow".to_string()))?;
        Ok(())
    }

    /// Carries out a transfer or burn that the owner of the account signed.
    ///
    /// # Errors
    ///
    /// Nothing changes on an error:
    ///
    /// - [`DiffError::InvalidTransaction`] when it is for another ledger, does
    ///   not use the [`expected_nonce`](Self::expected_nonce), or is a charge
    ///   (see [`Self::submit_charge`]).
    /// - [`DiffError::AccessDenied`] or [`DiffError::AuthenticationFailed`]
    ///   when the owner did not sign it.
    /// - [`DiffError::InsufficientBalance`] when the account does not cover it.
    pub fn submit(&mut self, transaction: &SignedTransaction) -> DiffResult<()> {
        match transaction.operation() {
            TokenOperation::Transfer { to, amount, fee } => {
                let total = amount.checked_add(*fee).ok_or_else(|| {
                    DiffError::InvalidTransaction("amount + fee overflow".to_string())
                })?;
                self.debit(transaction, total)?;
                self.credit(to, *amount);
                self.credit(&treasury(), *fee);
            }
            TokenOperation::Burn { amount } => {
                self.debit(transaction, *amount)?;
                self.supply -= amount;
            }
            TokenOperation::Charge { .. } => {
                return Err(DiffError::InvalidTransaction(
                    "a charge needs the price list; use submit_charge".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Carries out a charge that the payer signed, crediting the treasury and
    /// recording usage. Returns the amount charged.
    ///
    /// # Errors
    ///
    /// As [`Self::submit`], and [`DiffError::InvalidTransaction`] when the
    /// price is not the one of `pricing` or the transaction is no charge.
    pub fn submit_charge(
        &mut self,
        transaction: &SignedTransaction,
        pricing: &PricingTable,
    ) -> DiffResult<u64> {
        let TokenOperation::Charge { operation, price } = transaction.operation() else {
            return Err(DiffError::InvalidTransaction(
                "the transaction is not a charge".to_string(),
            ));
        };
        let listed = pricing.price_of(*operation);
        if *price != listed {
            return Err(DiffError::InvalidTransaction(format!(
                "the payer agreed to a price of {price} for {}, but it is {listed}",
                operation.name()
            )));
        }
        self.debit(transaction, listed)?;
        let account = self.entry(transaction.from());
        account.spent += listed;
        *account.usage.entry(*operation).or_insert(0) += 1;
        self.credit(&treasury(), listed);
        Ok(listed)
    }

    /// Checks a transaction, takes `total` from its account and uses up the
    /// nonce.
    fn debit(&mut self, transaction: &SignedTransaction, total: u64) -> DiffResult<()> {
        if transaction.ledger() != self.id {
            return Err(DiffError::InvalidTransaction(format!(
                "the transaction is for the ledger '{}', not for '{}'",
                transaction.ledger(),
                self.id
            )));
        }
        let from = transaction.from();
        let expected = self.expected_nonce(from);
        if transaction.nonce() != expected {
            return Err(DiffError::InvalidTransaction(format!(
                "nonce mismatch for {}: expected {}, got {}",
                from,
                expected,
                transaction.nonce()
            )));
        }
        let next = expected
            .checked_add(1)
            .ok_or_else(|| DiffError::InvalidTransaction("nonces used up".to_string()))?;
        transaction.verify()?;
        let available = self.balance(from);
        let balance =
            available
                .checked_sub(total)
                .ok_or_else(|| DiffError::InsufficientBalance {
                    account: from.to_string(),
                    available,
                    required: total,
                })?;
        let account = self.entry(from);
        account.balance = balance;
        account.nonce = next;
        Ok(())
    }

    /// Adds tokens that were taken from another account. The balances add up
    /// to the supply, so this cannot overflow.
    fn credit(&mut self, to: &Address, amount: u64) {
        self.entry(to).balance += amount;
    }

    /// Returns whether an account covers the price of an operation.
    #[must_use]
    pub fn can_pay(&self, payer: &Address, op: ApiOperation, pricing: &PricingTable) -> bool {
        self.balance(payer) >= pricing.price_of(op)
    }

    /// Signs an operation with the next nonce, for the entry points that take
    /// a secret.
    fn sign_with(
        &self,
        secret: &[u8],
        nonce: Option<u64>,
        operation: TokenOperation,
    ) -> DiffResult<SignedTransaction> {
        let key = exported_key(secret)?;
        let nonce = nonce.unwrap_or_else(|| {
            self.expected_nonce(&super::authorization::address_of(key.public_key()))
        });
        SignedTransaction::sign(&self.id, nonce, operation, &key)
    }

    /// Burns `amount` tokens of the account of a key.
    ///
    /// `secret` has to be the export of a [`SigningKey`]
    /// ([`SigningKey::export_secret`]). The free-form secrets of 0.1.6 are
    /// refused: whoever saw one, like this ledger, could spend with it.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] for another secret; otherwise as
    /// [`Self::submit`].
    #[deprecated(
        since = "0.1.7",
        note = "hands the secret key to the ledger; use SignedTransaction::sign and submit"
    )]
    pub fn burn(&mut self, secret: &[u8], amount: u64) -> DiffResult<()> {
        self.submit(&self.sign_with(secret, None, TokenOperation::Burn { amount })?)
    }

    /// Transfers `amount` (plus `fee`) from the account of a key to `to`.
    ///
    /// `secret` is as for `burn`; `nonce` must equal the sender's
    /// [`expected_nonce`](Self::expected_nonce). The fee is credited to the
    /// treasury.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] when `secret` is not the export of a
    /// [`SigningKey`]; otherwise as [`Self::submit`].
    #[deprecated(
        since = "0.1.7",
        note = "hands the secret key to the ledger; use SignedTransaction::sign and submit"
    )]
    pub fn transfer(
        &mut self,
        secret: &[u8],
        to: &Address,
        amount: u64,
        fee: u64,
        nonce: u64,
    ) -> DiffResult<TokenTransaction> {
        let operation = TokenOperation::Transfer {
            to: to.clone(),
            amount,
            fee,
        };
        let signed = self.sign_with(secret, Some(nonce), operation)?;
        let record = signed.to_transfer_record()?.ok_or_else(|| {
            DiffError::InvalidTransaction("the transaction is not a transfer".to_string())
        })?;
        self.submit(&signed)?;
        Ok(record)
    }

    /// Charges the account of a key for an API operation at the price of
    /// `pricing`, using up a nonce. Returns the amount charged.
    ///
    /// `secret` is as for `burn`.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] when `secret` is not the export of a
    /// [`SigningKey`]; otherwise as [`Self::submit_charge`].
    #[deprecated(
        since = "0.1.7",
        note = "hands the secret key to the ledger; use SignedTransaction::sign and submit_charge"
    )]
    pub fn charge(
        &mut self,
        secret: &[u8],
        op: ApiOperation,
        pricing: &PricingTable,
    ) -> DiffResult<u64> {
        let operation = TokenOperation::Charge {
            operation: op,
            price: pricing.price_of(op),
        };
        self.submit_charge(&self.sign_with(secret, None, operation)?, pricing)
    }

    /// Returns whether the account of a key can afford an operation. `false`
    /// when `secret` is not the export of a [`SigningKey`].
    #[deprecated(
        since = "0.1.7",
        note = "takes a secret key; use can_pay with the address"
    )]
    pub fn can_afford(&self, secret: &[u8], op: ApiOperation, pricing: &PricingTable) -> bool {
        exported_key(secret).is_ok_and(|key| {
            let payer = super::authorization::address_of(key.public_key());
            self.can_pay(&payer, op, pricing)
        })
    }

    /// Builds a usage report for an account.
    pub fn usage_report(&self, address: &Address) -> UsageReport {
        let account = self.accounts.get(address);
        let mut by_operation = BTreeMap::new();
        let mut calls = 0u64;
        if let Some(state) = account {
            for (op, count) in &state.usage {
                by_operation.insert(op.name().to_string(), *count);
                calls += *count;
            }
        }
        UsageReport {
            account: address.to_string(),
            total_spent: account.map(|a| a.spent).unwrap_or(0),
            calls,
            by_operation,
        }
    }

    /// A deterministic hash committing to the full ledger state (balances and
    /// nonces of every account, in address order).
    pub fn state_root(&self) -> String {
        let mut sorted: Vec<(&Address, &AccountState)> = self.accounts.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        let mut parts: Vec<Vec<u8>> = Vec::new();
        for (address, state) in sorted {
            let line = format!("{}:{}:{}", address, state.balance, state.nonce);
            parts.push(line.into_bytes());
        }
        let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
        sha256_parts(&refs)
    }
}

fn exported_key(secret: &[u8]) -> DiffResult<SigningKey> {
    SigningKey::from_secret_bytes(secret).map_err(|_| {
        DiffError::AuthenticationFailed(
            "the secret is not an exported legalis_crypto::sign::SigningKey; the free-form \
             secrets of 0.1.6 are no longer accepted"
                .to_string(),
        )
    })
}

impl Default for TokenLedger {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
