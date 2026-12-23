//! Transaction support for batch updates to legal data.
//!
//! This module provides transactional semantics for updating legal structures,
//! allowing multiple operations to be grouped together and committed or rolled
//! back as a unit.
//!
//! A [`Transaction`] records operations; [`Transaction::commit_to`] applies
//! them to a [`StatuteStore`] (a [`crate::StatuteRegistry`], a `HashMap` or
//! `BTreeMap` of statutes by id, or your own store) **atomically**: every
//! applied step is recorded in an undo log, and when a step fails the steps
//! before it are undone in reverse order, so the store is left exactly as it
//! was (order included, for the registry). A committed transaction can be
//! undone later with [`Transaction::rollback_from`].
//! [`BatchProcessor::execute_on`] commits several transactions and, when it
//! stops on an error, undoes the ones it already committed.
//!
//! Operations check what they change: adding an id that exists, updating a
//! statute that is not the expected old version, removing or modifying an
//! id that does not exist all fail (and roll the transaction back).
//!
//! [`Transaction::commit`] and [`BatchProcessor::execute`] of 0.1.6 had no
//! store and applied nothing while reporting success; they are deprecated
//! and now return an error.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType, StatuteRegistry};
//! use legalis_core::transactions::{Transaction, TransactionBuilder};
//!
//! let mut registry = StatuteRegistry::new();
//! let mut txn = TransactionBuilder::new()
//!     .with_description("Update tax laws")
//!     .build();
//!
//! // Add operations to the transaction
//! let statute1 = Statute::new("tax-1", "Tax Law 1", Effect::new(EffectType::Grant, "Credit"));
//! let statute2 = Statute::new("tax-2", "Tax Law 2", Effect::new(EffectType::Obligation, "File"));
//!
//! txn.add_statute(statute1);
//! txn.add_statute(statute2);
//!
//! // Commit the transaction to the registry
//! let result = txn.commit_to(&mut registry);
//! assert!(result.is_ok());
//! assert_eq!(registry.len(), 2);
//!
//! // A transaction whose second step fails leaves the registry unchanged.
//! let mut bad = Transaction::new();
//! bad.remove_statute("tax-1");
//! bad.remove_statute("no-such-statute");
//! assert!(bad.commit_to(&mut registry).is_err());
//! assert_eq!(registry.len(), 2);
//! ```

use crate::clock::{Clock, SystemClock};
use crate::{Effect, Statute, ValidationError};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::Arc;

mod store;
#[cfg(test)]
mod tests_store;

pub use store::{RemovedStatute, StatuteStore, StoreError};
use store::{Undo, apply_operation, undo_all};

/// Why [`Transaction::commit_to`], [`Transaction::rollback_from`] or
/// [`BatchProcessor::execute_on`] failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CommitError {
    /// The transaction was committed before.
    #[error("transaction already committed")]
    AlreadyCommitted,
    /// The transaction is not committed, so there is nothing to undo.
    #[error("transaction is not committed")]
    NotCommitted,
    /// A statute of the transaction is invalid; nothing was applied.
    #[error("validation failed with {} error(s)", errors.len())]
    Validation {
        /// The validation errors.
        errors: Vec<ValidationError>,
    },
    /// Operation `index` failed; the operations before it were undone and
    /// the store is unchanged.
    #[error(
        "operation {index} ({description}) failed and the transaction was rolled back: {error}"
    )]
    OperationFailed {
        /// Index of the failed operation.
        index: usize,
        /// [`Operation::description`] of it.
        description: String,
        /// The store's error.
        error: StoreError,
    },
    /// Undoing failed: the store may be partly changed. `cause` says why
    /// the undo was needed.
    #[error(
        "rollback failed, the store may be inconsistent: {error} (rolling back because: {cause})"
    )]
    RollbackFailed {
        /// Why the undo was needed.
        cause: String,
        /// The store's error while undoing.
        error: StoreError,
    },
}

/// Represents a single operation in a transaction.
#[derive(Debug, Clone)]
pub enum Operation {
    /// Add a new statute
    AddStatute(Statute),
    /// Update an existing statute
    UpdateStatute { old: Box<Statute>, new: Statute },
    /// Remove a statute
    RemoveStatute(String),
    /// Modify statute effect
    ModifyEffect {
        statute_id: String,
        new_effect: Effect,
    },
}

impl Operation {
    /// Get a description of this operation.
    pub fn description(&self) -> String {
        match self {
            Operation::AddStatute(s) => format!("Add statute: {}", s.id),
            Operation::UpdateStatute { old, new } => {
                format!("Update statute: {} -> {}", old.id, new.id)
            }
            Operation::RemoveStatute(id) => format!("Remove statute: {}", id),
            Operation::ModifyEffect { statute_id, .. } => {
                format!("Modify effect of statute: {}", statute_id)
            }
        }
    }

    /// Get the statute ID affected by this operation.
    pub fn affected_statute_id(&self) -> String {
        match self {
            Operation::AddStatute(s) => s.id.clone(),
            Operation::UpdateStatute { new, .. } => new.id.clone(),
            Operation::RemoveStatute(id) => id.clone(),
            Operation::ModifyEffect { statute_id, .. } => statute_id.clone(),
        }
    }
}

/// Result of a transaction commit.
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionResult {
    /// Transaction committed successfully
    Success {
        operations_count: usize,
        timestamp: DateTime<Utc>,
    },
    /// Transaction failed validation
    ValidationFailed { errors: Vec<ValidationError> },
    /// Transaction was rolled back
    RolledBack { reason: String },
}

/// A transaction for batch updates.
///
/// Groups multiple operations together and ensures they all succeed or all fail.
#[derive(Debug, Clone)]
pub struct Transaction {
    /// Unique transaction ID
    pub id: String,
    /// Human-readable description
    pub description: Option<String>,
    /// Operations in this transaction
    operations: Vec<Operation>,
    /// Transaction metadata
    metadata: HashMap<String, String>,
    /// Timestamp when transaction was created
    created_at: DateTime<Utc>,
    /// Whether transaction is committed
    committed: bool,
    /// Undo log of the commit made by `commit_to`, for `rollback_from`.
    undo_log: Vec<Undo>,
    /// Source of `created_at` and commit timestamps.
    clock: Arc<dyn Clock>,
}

impl Transaction {
    /// Create a new transaction (timestamps from the system clock).
    pub fn new() -> Self {
        Self::new_with_clock(Arc::new(SystemClock))
    }

    /// Create a new transaction whose creation and commit times come from
    /// `clock`.
    pub fn new_with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            description: None,
            operations: Vec::new(),
            metadata: HashMap::new(),
            created_at: clock.now(),
            committed: false,
            undo_log: Vec::new(),
            clock,
        }
    }

    /// When the transaction was created.
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Add a statute to the transaction.
    pub fn add_statute(&mut self, statute: Statute) {
        self.operations.push(Operation::AddStatute(statute));
    }

    /// Update a statute in the transaction.
    pub fn update_statute(&mut self, old: Statute, new: Statute) {
        self.operations.push(Operation::UpdateStatute {
            old: Box::new(old),
            new,
        });
    }

    /// Remove a statute from the transaction.
    pub fn remove_statute(&mut self, statute_id: impl ToString) {
        self.operations
            .push(Operation::RemoveStatute(statute_id.to_string()));
    }

    /// Modify the effect of a statute.
    pub fn modify_effect(&mut self, statute_id: impl ToString, new_effect: Effect) {
        self.operations.push(Operation::ModifyEffect {
            statute_id: statute_id.to_string(),
            new_effect,
        });
    }

    /// Get all operations in this transaction.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// Get the number of operations.
    pub fn operation_count(&self) -> usize {
        self.operations.len()
    }

    /// Check if the transaction has been committed.
    pub fn is_committed(&self) -> bool {
        self.committed
    }

    /// Set metadata for this transaction.
    pub fn set_metadata(&mut self, key: impl ToString, value: impl ToString) {
        self.metadata.insert(key.to_string(), value.to_string());
    }

    /// Get metadata value.
    pub fn get_metadata(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).map(|s| s.as_str())
    }

    /// Validate all operations in the transaction.
    pub fn validate(&self) -> Result<(), Vec<ValidationError>> {
        let mut errors = Vec::new();

        for operation in &self.operations {
            match operation {
                Operation::AddStatute(statute) | Operation::UpdateStatute { new: statute, .. } => {
                    let validation_errors = statute.validate();
                    errors.extend(validation_errors);
                }
                _ => {}
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Applies the transaction to `store` atomically (see the
    /// [module documentation](self)).
    ///
    /// Returns [`TransactionResult::Success`] with the commit time of the
    /// transaction's clock once every operation is applied.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, StatuteRegistry};
    /// use legalis_core::transactions::{CommitError, Transaction};
    ///
    /// let mut registry = StatuteRegistry::new();
    /// registry.add(Statute::new("a", "A", Effect::grant("A")));
    ///
    /// let mut txn = Transaction::new();
    /// txn.add_statute(Statute::new("b", "B", Effect::grant("B")));
    /// txn.add_statute(Statute::new("a", "A again", Effect::grant("A"))); // id taken
    ///
    /// let err = txn.commit_to(&mut registry).unwrap_err();
    /// assert!(matches!(err, CommitError::OperationFailed { index: 1, .. }));
    /// assert_eq!(registry.len(), 1); // "b" was undone
    /// assert!(!txn.is_committed());
    /// ```
    ///
    /// # Errors
    ///
    /// [`CommitError::AlreadyCommitted`]; [`CommitError::Validation`]
    /// (nothing applied); [`CommitError::OperationFailed`] (rolled back,
    /// store unchanged); [`CommitError::RollbackFailed`] when the store
    /// refused to undo a step.
    pub fn commit_to<S: StatuteStore + ?Sized>(
        &mut self,
        store: &mut S,
    ) -> Result<TransactionResult, CommitError> {
        if self.committed {
            return Err(CommitError::AlreadyCommitted);
        }
        self.validate()
            .map_err(|errors| CommitError::Validation { errors })?;
        let mut log = Vec::new();
        for (index, operation) in self.operations.iter().enumerate() {
            if let Err(error) = apply_operation(store, operation, &mut log) {
                let failure = CommitError::OperationFailed {
                    index,
                    description: operation.description(),
                    error,
                };
                return Err(match undo_all(store, log) {
                    Ok(()) => failure,
                    Err(undo_error) => CommitError::RollbackFailed {
                        cause: failure.to_string(),
                        error: undo_error,
                    },
                });
            }
        }
        self.undo_log = log;
        self.committed = true;
        Ok(TransactionResult::Success {
            operations_count: self.operations.len(),
            timestamp: self.clock.now(),
        })
    }

    /// Undoes a transaction committed with [`Transaction::commit_to`] in the
    /// same `store`, in reverse order. The store must not have been changed
    /// in between in a way that conflicts with the undo.
    ///
    /// # Errors
    ///
    /// [`CommitError::NotCommitted`]; [`CommitError::RollbackFailed`] when
    /// the store refused a step (the transaction stays committed).
    pub fn rollback_from<S: StatuteStore + ?Sized>(
        &mut self,
        store: &mut S,
    ) -> Result<TransactionResult, CommitError> {
        if !self.committed {
            return Err(CommitError::NotCommitted);
        }
        let log = std::mem::take(&mut self.undo_log);
        match undo_all(store, log.clone()) {
            Ok(()) => {
                self.committed = false;
                Ok(TransactionResult::RolledBack {
                    reason: "undone in the store".to_string(),
                })
            }
            Err(error) => {
                self.undo_log = log;
                Err(CommitError::RollbackFailed {
                    cause: "rollback_from".to_string(),
                    error,
                })
            }
        }
    }

    /// 0.1.6 entry point without a store.
    ///
    /// It used to validate and report success while applying nothing. It
    /// now validates (returning [`TransactionResult::ValidationFailed`] for
    /// invalid statutes) and otherwise returns
    /// [`TransactionResult::RolledBack`] saying that nothing was applied;
    /// the transaction is not marked committed.
    ///
    /// # Errors
    ///
    /// Always: there is no store to commit to.
    #[deprecated(
        since = "0.1.7",
        note = "applies nothing; use Transaction::commit_to(&mut store)"
    )]
    pub fn commit(&mut self) -> Result<TransactionResult, TransactionResult> {
        if self.committed {
            return Err(TransactionResult::RolledBack {
                reason: "Transaction already committed".to_string(),
            });
        }
        match self.validate() {
            Ok(()) => Err(TransactionResult::RolledBack {
                reason: "nothing applied: commit() has no store; use Transaction::commit_to"
                    .to_string(),
            }),
            Err(errors) => Err(TransactionResult::ValidationFailed { errors }),
        }
    }

    /// Discards the recorded operations of a transaction that is not
    /// committed.
    ///
    /// A committed transaction is left as it is (operations, committed
    /// flag and undo log): this method has no store to undo it in, and the
    /// returned reason says so. Use [`Transaction::rollback_from`] for that.
    pub fn rollback(&mut self) -> TransactionResult {
        if self.committed {
            return TransactionResult::RolledBack {
                reason: "not rolled back: the transaction is committed; use rollback_from(store)"
                    .to_string(),
            };
        }
        self.operations.clear();
        TransactionResult::RolledBack {
            reason: "Manually rolled back".to_string(),
        }
    }

    /// Get a summary of the transaction.
    pub fn summary(&self) -> String {
        let mut summary = format!("Transaction {}", self.id);
        if let Some(ref desc) = self.description {
            summary.push_str(&format!(": {}", desc));
        }
        summary.push_str(&format!("\nOperations: {}", self.operations.len()));
        summary.push_str(&format!(
            "\nCreated: {}",
            self.created_at.format("%Y-%m-%d %H:%M:%S")
        ));
        summary.push_str(&format!("\nCommitted: {}", self.committed));
        summary
    }
}

impl Default for Transaction {
    fn default() -> Self {
        Self::new()
    }
}

/// Builder for creating transactions.
///
/// # Examples
///
/// ```
/// use legalis_core::transactions::TransactionBuilder;
///
/// let txn = TransactionBuilder::new()
///     .with_description("Update regulations")
///     .with_metadata("author", "Legal Team")
///     .build();
///
/// assert_eq!(txn.description, Some("Update regulations".to_string()));
/// ```
pub struct TransactionBuilder {
    description: Option<String>,
    metadata: HashMap<String, String>,
    clock: Option<Arc<dyn Clock>>,
}

impl TransactionBuilder {
    /// Create a new transaction builder.
    pub fn new() -> Self {
        Self {
            description: None,
            metadata: HashMap::new(),
            clock: None,
        }
    }

    /// Takes the transaction's timestamps from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Set the transaction description.
    pub fn with_description(mut self, description: impl ToString) -> Self {
        self.description = Some(description.to_string());
        self
    }

    /// Add metadata to the transaction.
    pub fn with_metadata(mut self, key: impl ToString, value: impl ToString) -> Self {
        self.metadata.insert(key.to_string(), value.to_string());
        self
    }

    /// Build the transaction.
    pub fn build(self) -> Transaction {
        let mut txn = match self.clock {
            Some(clock) => Transaction::new_with_clock(clock),
            None => Transaction::new(),
        };
        txn.description = self.description;
        txn.metadata = self.metadata;
        txn
    }
}

impl Default for TransactionBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Batch processor for executing multiple transactions.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, StatuteRegistry};
/// use legalis_core::transactions::{BatchProcessor, Transaction, TransactionResult};
///
/// let mut registry = StatuteRegistry::new();
/// let mut batch = BatchProcessor::new();
///
/// let mut txn1 = Transaction::new();
/// txn1.add_statute(Statute::new("s1", "Statute 1", Effect::grant("Grant")));
///
/// let mut txn2 = Transaction::new();
/// txn2.add_statute(Statute::new("s2", "Statute 2", Effect::grant("Grant")));
///
/// batch.add_transaction(txn1);
/// batch.add_transaction(txn2);
///
/// let results = batch.execute_on(&mut registry)?;
/// assert_eq!(results.len(), 2);
/// assert!(results.iter().all(|r| matches!(r, TransactionResult::Success { .. })));
/// assert_eq!(registry.len(), 2);
/// # Ok::<(), legalis_core::transactions::CommitError>(())
/// ```
pub struct BatchProcessor {
    transactions: Vec<Transaction>,
    stop_on_error: bool,
}

impl BatchProcessor {
    /// Create a new batch processor.
    pub fn new() -> Self {
        Self {
            transactions: Vec::new(),
            stop_on_error: true,
        }
    }

    /// Add a transaction to the batch.
    pub fn add_transaction(&mut self, transaction: Transaction) {
        self.transactions.push(transaction);
    }

    /// Set whether to stop on first error.
    pub fn stop_on_error(mut self, stop: bool) -> Self {
        self.stop_on_error = stop;
        self
    }

    /// Commits the transactions to `store` in order, each atomically.
    ///
    /// Returns one result per transaction that was attempted:
    /// [`TransactionResult::Success`], [`TransactionResult::ValidationFailed`],
    /// or [`TransactionResult::RolledBack`] for a transaction whose
    /// operation failed (its own steps undone). With `stop_on_error` (the
    /// default) the batch is all-or-nothing: at the first failure the
    /// transactions committed before it are undone in reverse order and
    /// reported as `RolledBack`, and the remaining ones are not attempted.
    /// A transaction committed before counts as a failure
    /// ([`CommitError::AlreadyCommitted`], reported as `RolledBack`).
    ///
    /// # Errors
    ///
    /// [`CommitError::RollbackFailed`] when an undo failed: the store may
    /// then be partly changed.
    pub fn execute_on<S: StatuteStore + ?Sized>(
        &mut self,
        store: &mut S,
    ) -> Result<Vec<TransactionResult>, CommitError> {
        let mut results = Vec::new();
        let mut committed_here: Vec<usize> = Vec::new();
        for index in 0..self.transactions.len() {
            let outcome = self.transactions[index].commit_to(store);
            let failed = match outcome {
                Ok(result) => {
                    committed_here.push(index);
                    results.push(result);
                    false
                }
                Err(CommitError::Validation { errors }) => {
                    results.push(TransactionResult::ValidationFailed { errors });
                    true
                }
                Err(err @ CommitError::RollbackFailed { .. }) => return Err(err),
                Err(err) => {
                    results.push(TransactionResult::RolledBack {
                        reason: err.to_string(),
                    });
                    true
                }
            };
            if failed && self.stop_on_error {
                for &done in committed_here.iter().rev() {
                    self.transactions[done].rollback_from(store)?;
                    results[done] = TransactionResult::RolledBack {
                        reason: format!("undone because transaction {index} of the batch failed"),
                    };
                }
                break;
            }
        }
        Ok(results)
    }

    /// 0.1.6 entry point without a store: calls the deprecated
    /// [`Transaction::commit`], which applies nothing and reports an error
    /// for every transaction.
    #[deprecated(
        since = "0.1.7",
        note = "applies nothing; use BatchProcessor::execute_on(&mut store)"
    )]
    pub fn execute(&mut self) -> Vec<TransactionResult> {
        let mut results = Vec::new();

        for txn in &mut self.transactions {
            #[allow(deprecated)]
            match txn.commit() {
                Ok(result) => results.push(result),
                Err(error) => {
                    results.push(error);
                    if self.stop_on_error {
                        break;
                    }
                }
            }
        }

        results
    }

    /// Get the number of transactions in the batch.
    pub fn transaction_count(&self) -> usize {
        self.transactions.len()
    }

    /// Get all transactions in the batch.
    pub fn transactions(&self) -> &[Transaction] {
        &self.transactions
    }
}

impl Default for BatchProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_transaction_basic() {
        let txn = Transaction::new();
        assert!(!txn.is_committed());
        assert_eq!(txn.operation_count(), 0);
    }

    #[test]
    fn test_transaction_add_statute() {
        let mut txn = Transaction::new();
        let statute = Statute::new("test", "Test", Effect::grant("Test"));
        txn.add_statute(statute);

        assert_eq!(txn.operation_count(), 1);
    }

    #[test]
    fn test_transaction_commit() {
        let mut txn = Transaction::new();
        let statute = Statute::new("test", "Test", Effect::grant("Test"));
        txn.add_statute(statute);

        let mut registry = crate::StatuteRegistry::new();
        let result = txn.commit_to(&mut registry);
        assert!(matches!(
            result,
            Ok(TransactionResult::Success {
                operations_count: 1,
                ..
            })
        ));
        assert!(txn.is_committed());
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn test_transaction_rollback() {
        let mut txn = Transaction::new();
        let statute = Statute::new("test", "Test", Effect::grant("Test"));
        txn.add_statute(statute);

        let _result = txn.rollback();
        assert_eq!(txn.operation_count(), 0);
        assert!(!txn.is_committed());
    }

    #[test]
    fn test_transaction_validation() {
        let mut txn = Transaction::new();
        // Invalid statute (empty ID)
        let statute = Statute::new("", "Test", Effect::grant("Test"));
        txn.add_statute(statute);

        let mut registry = crate::StatuteRegistry::new();
        let result = txn.commit_to(&mut registry);
        assert!(matches!(result, Err(CommitError::Validation { .. })));
        assert!(registry.is_empty());
    }

    #[test]
    fn test_transaction_builder() {
        let txn = TransactionBuilder::new()
            .with_description("Test transaction")
            .with_metadata("author", "Test")
            .build();

        assert_eq!(txn.description, Some("Test transaction".to_string()));
        assert_eq!(txn.get_metadata("author"), Some("Test"));
    }

    #[test]
    fn test_batch_processor() {
        let mut batch = BatchProcessor::new();

        let mut txn1 = Transaction::new();
        txn1.add_statute(Statute::new("s1", "Statute 1", Effect::grant("Grant")));

        let mut txn2 = Transaction::new();
        txn2.add_statute(Statute::new("s2", "Statute 2", Effect::grant("Grant")));

        batch.add_transaction(txn1);
        batch.add_transaction(txn2);

        assert_eq!(batch.transaction_count(), 2);

        let mut registry = crate::StatuteRegistry::new();
        let results = batch.execute_on(&mut registry).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(registry.len(), 2);
    }
}
