//! Transaction support for batched registry operations.
//!
//! A [`Transaction`] batches registry operations that are committed as a
//! unit: [`Transaction::commit`] applies all of them or none (see
//! [`Transaction::try_commit`] for how).

use super::*;

/// A transaction operation.
#[derive(Debug, Clone)]
pub enum Operation {
    /// Register a new statute
    Register(Box<StatuteEntry>),
    /// Update an existing statute
    Update {
        statute_id: String,
        statute: Box<Statute>,
    },
    /// Set the status of a statute
    SetStatus {
        statute_id: String,
        status: StatuteStatus,
    },
    /// Add a tag to a statute
    AddTag { statute_id: String, tag: String },
    /// Remove a tag from a statute
    RemoveTag { statute_id: String, tag: String },
    /// Add metadata to a statute
    AddMetadata {
        statute_id: String,
        key: String,
        value: String,
    },
}

/// A transaction for batching operations.
pub struct Transaction {
    operations: Vec<Operation>,
}

impl Transaction {
    /// Creates a new transaction.
    pub fn new() -> Self {
        Self {
            operations: Vec::new(),
        }
    }

    /// Adds a register operation.
    pub fn register(mut self, entry: StatuteEntry) -> Self {
        self.operations.push(Operation::Register(Box::new(entry)));
        self
    }

    /// Adds an update operation.
    pub fn update(mut self, statute_id: impl Into<String>, statute: Statute) -> Self {
        self.operations.push(Operation::Update {
            statute_id: statute_id.into(),
            statute: Box::new(statute),
        });
        self
    }

    /// Adds a set status operation.
    pub fn set_status(mut self, statute_id: impl Into<String>, status: StatuteStatus) -> Self {
        self.operations.push(Operation::SetStatus {
            statute_id: statute_id.into(),
            status,
        });
        self
    }

    /// Adds an add tag operation.
    pub fn add_tag(mut self, statute_id: impl Into<String>, tag: impl Into<String>) -> Self {
        self.operations.push(Operation::AddTag {
            statute_id: statute_id.into(),
            tag: tag.into(),
        });
        self
    }

    /// Adds a remove tag operation.
    pub fn remove_tag(mut self, statute_id: impl Into<String>, tag: impl Into<String>) -> Self {
        self.operations.push(Operation::RemoveTag {
            statute_id: statute_id.into(),
            tag: tag.into(),
        });
        self
    }

    /// Adds metadata.
    pub fn add_metadata(
        mut self,
        statute_id: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.operations.push(Operation::AddMetadata {
            statute_id: statute_id.into(),
            key: key.into(),
            value: value.into(),
        });
        self
    }

    /// The number of operations in the transaction.
    pub fn len(&self) -> usize {
        self.operations.len()
    }

    /// Whether the transaction holds no operation.
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    /// The operations, in the order they will be applied.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// Commits the transaction: every operation is applied, or none is.
    ///
    /// # Errors
    ///
    /// When an operation fails, nothing is applied and the error is
    /// [`RegistryError::InvalidOperation`] with the text of the
    /// [`TransactionError`] (`transaction rolled back: operation i of n
    /// ...`); [`Transaction::try_commit`] returns the typed error. 0.1.6
    /// applied the operations before the failing one, skipped the failing
    /// one, applied the rest and returned `Ok`.
    pub fn commit(self, registry: &mut StatuteRegistry) -> RegistryResult<TransactionResult> {
        self.try_commit(registry)
            .map_err(|err| RegistryError::InvalidOperation(err.to_string()))
    }

    /// Commits the transaction atomically.
    ///
    /// The operations are first applied, in order, to a detached copy of
    /// the registry ([`StatuteRegistry::detached_copy`]), which has no
    /// webhook subscriptions. If one fails, the real registry is not
    /// touched: no statute, index, event or webhook call comes from the
    /// transaction. If all succeed they are applied to the real registry,
    /// whose webhook subscribers then see each operation's event. Should an
    /// operation fail there although it succeeded on the copy, the registry
    /// is put back to its state before the commit.
    ///
    /// The copy and the checkpoint cost time and memory in proportion to the
    /// size of the registry.
    ///
    /// # Errors
    ///
    /// [`TransactionError`] naming the first operation that failed and its
    /// [`RegistryError`].
    pub fn try_commit(
        self,
        registry: &mut StatuteRegistry,
    ) -> Result<TransactionResult, TransactionError> {
        let total = self.operations.len();
        let mut trial = registry.detached_copy();
        for (index, op) in self.operations.iter().enumerate() {
            if let Err(source) = apply(&mut trial, op.clone()) {
                return Err(TransactionError::new(index, total, op, source));
            }
        }
        drop(trial);
        let checkpoint = registry.checkpoint();
        let mut results = Vec::with_capacity(total);
        for (index, op) in self.operations.into_iter().enumerate() {
            let described = describe(&op);
            match apply(registry, op) {
                Ok(result) => results.push(Ok(result)),
                Err(source) => {
                    registry.restore_checkpoint(checkpoint);
                    return Err(TransactionError {
                        index,
                        total,
                        operation: described,
                        source,
                    });
                }
            }
        }
        Ok(TransactionResult {
            results,
            successful: total,
            failed: 0,
        })
    }
}

/// Applies one operation.
fn apply(registry: &mut StatuteRegistry, op: Operation) -> RegistryResult<OperationResult> {
    match op {
        Operation::Register(entry) => registry.register(*entry).map(OperationResult::Registered),
        Operation::Update {
            statute_id,
            statute,
        } => registry
            .update(&statute_id, *statute)
            .map(OperationResult::Updated),
        Operation::SetStatus { statute_id, status } => registry
            .set_status(&statute_id, status)
            .map(|_| OperationResult::StatusSet),
        Operation::AddTag { statute_id, tag } => registry
            .add_tag(&statute_id, tag)
            .map(|_| OperationResult::TagAdded),
        Operation::RemoveTag { statute_id, tag } => registry
            .remove_tag(&statute_id, &tag)
            .map(|_| OperationResult::TagRemoved),
        Operation::AddMetadata {
            statute_id,
            key,
            value,
        } => registry
            .add_metadata(&statute_id, key, value)
            .map(|_| OperationResult::MetadataAdded),
    }
}

/// A short description of an operation for error messages.
fn describe(op: &Operation) -> String {
    match op {
        Operation::Register(entry) => format!("register '{}'", entry.statute.id),
        Operation::Update { statute_id, .. } => format!("update '{statute_id}'"),
        Operation::SetStatus { statute_id, status } => {
            format!("set status of '{statute_id}' to {status:?}")
        }
        Operation::AddTag { statute_id, tag } => format!("add tag '{tag}' to '{statute_id}'"),
        Operation::RemoveTag { statute_id, tag } => {
            format!("remove tag '{tag}' from '{statute_id}'")
        }
        Operation::AddMetadata {
            statute_id, key, ..
        } => format!("add metadata '{key}' to '{statute_id}'"),
    }
}

/// Why [`Transaction::try_commit`] applied nothing.
#[derive(Debug, Error)]
#[non_exhaustive]
#[error(
    "transaction rolled back: operation {} of {total} ({operation}) failed: {source}",
    index + 1
)]
pub struct TransactionError {
    /// Zero-based position of the failing operation.
    pub index: usize,
    /// The number of operations in the transaction.
    pub total: usize,
    /// What the failing operation was.
    pub operation: String,
    /// Why it failed.
    #[source]
    pub source: RegistryError,
}

impl TransactionError {
    fn new(index: usize, total: usize, op: &Operation, source: RegistryError) -> Self {
        Self {
            index,
            total,
            operation: describe(op),
            source,
        }
    }
}

impl Default for Transaction {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of a transaction operation.
#[derive(Debug, Clone)]
pub enum OperationResult {
    /// Statute was registered
    Registered(Uuid),
    /// Statute was updated
    Updated(u32),
    /// Status was set
    StatusSet,
    /// Tag was added
    TagAdded,
    /// Tag was removed
    TagRemoved,
    /// Metadata was added
    MetadataAdded,
}

/// Error during a transaction operation.
#[derive(Debug, Error)]
pub enum OperationError {
    #[error("Registry error: {0}")]
    Registry(#[from] RegistryError),
}

/// Result of committing a transaction.
///
/// A committed transaction applied every operation, so `failed` is always
/// 0 and every entry of `results` is `Ok`; a failing operation makes the
/// commit return an error instead.
#[derive(Debug)]
pub struct TransactionResult {
    /// Results for each operation
    pub results: Vec<Result<OperationResult, OperationError>>,
    /// Number of successful operations
    pub successful: usize,
    /// Number of failed operations
    pub failed: usize,
}

impl TransactionResult {
    /// Returns true if all operations succeeded.
    pub fn is_success(&self) -> bool {
        self.failed == 0
    }

    /// Returns true if any operations failed.
    pub fn has_failures(&self) -> bool {
        self.failed > 0
    }
}
