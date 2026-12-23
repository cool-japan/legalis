//! Shard evaluators and the distributed entailment engine's evaluation.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use super::{CrossShardCoordinator, DistributedEntailmentEngine, DistributedError, ShardId};
use crate::{AttributeBasedContext, EntailmentEngine, EntailmentResult, Statute};

/// The part of an [`AttributeBasedContext`] a shard evaluates with: the
/// entity attributes and the evaluation depth limit (caches and audit
/// trails stay with the caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardQuery {
    /// Entity attributes.
    pub attributes: HashMap<String, String>,
    /// Maximum evaluation depth.
    pub max_depth: usize,
}

impl ShardQuery {
    /// The query for `context`.
    #[must_use]
    pub fn from_context(context: &AttributeBasedContext) -> Self {
        Self {
            attributes: context.attributes.clone(),
            max_depth: context.max_depth,
        }
    }

    /// A fresh evaluation context for this query.
    #[must_use]
    pub fn to_context(&self) -> AttributeBasedContext {
        AttributeBasedContext::with_max_depth(self.attributes.clone(), self.max_depth)
    }
}

/// One statute's result from a shard, with the statute's global insertion
/// sequence number.
#[derive(Debug, Clone, PartialEq)]
pub struct ShardResult {
    /// The sequence number the statute was stored under.
    pub sequence: u64,
    /// The result.
    pub result: EntailmentResult,
}

/// A shard that stores statutes and evaluates them.
pub trait EntailmentShard: Send + Sync {
    /// Stores `statute` under `sequence` (storing a sequence number again
    /// replaces the statute, so a repeated store is harmless).
    ///
    /// # Errors
    ///
    /// The shard's reason, as text.
    fn store(&self, sequence: u64, statute: Statute) -> Result<(), String>;

    /// Evaluates every stored statute for `query`
    /// ([`EntailmentEngine::entail`] semantics).
    ///
    /// # Errors
    ///
    /// The shard's reason, as text.
    fn entail(&self, query: &ShardQuery) -> Result<Vec<ShardResult>, String>;
}

/// A shard evaluated in this process.
#[derive(Debug, Default)]
pub struct LocalShard {
    statutes: RwLock<BTreeMap<u64, Statute>>,
}

impl LocalShard {
    /// An empty shard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of statutes stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.statutes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether no statute is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl EntailmentShard for LocalShard {
    fn store(&self, sequence: u64, statute: Statute) -> Result<(), String> {
        self.statutes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(sequence, statute);
        Ok(())
    }

    fn entail(&self, query: &ShardQuery) -> Result<Vec<ShardResult>, String> {
        let guard = self
            .statutes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sequences: Vec<u64> = guard.keys().copied().collect();
        let engine = EntailmentEngine::new(guard.values().cloned().collect());
        drop(guard);
        let results = engine.entail(&query.to_context());
        Ok(sequences
            .into_iter()
            .zip(results)
            .map(|(sequence, result)| ShardResult { sequence, result })
            .collect())
    }
}

/// The result of [`DistributedEntailmentEngine::entail`].
#[derive(Debug, Clone, PartialEq)]
pub struct DistributedEntailment {
    /// The results of the shards that answered, in insertion order.
    pub results: Vec<EntailmentResult>,
    /// Shards that failed or whose answer did not cover exactly the
    /// statutes placed on them, with the reason.
    pub failed: Vec<(ShardId, String)>,
    /// Shards that did not answer before the deadline.
    pub timed_out: Vec<ShardId>,
}

impl DistributedEntailment {
    /// Whether every shard answered for all of its statutes.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty() && self.timed_out.is_empty()
    }

    /// The results, if every shard answered.
    ///
    /// # Errors
    ///
    /// [`DistributedError::Shard`] naming the first shard that failed or
    /// timed out.
    pub fn into_complete(self) -> Result<Vec<EntailmentResult>, DistributedError> {
        if let Some((shard, reason)) = self.failed.into_iter().next() {
            return Err(DistributedError::Shard {
                shard: shard.as_u32(),
                reason,
            });
        }
        if let Some(shard) = self.timed_out.into_iter().next() {
            return Err(DistributedError::Shard {
                shard: shard.as_u32(),
                reason: "no answer before the deadline".to_string(),
            });
        }
        Ok(self.results)
    }
}

impl DistributedEntailmentEngine {
    /// Registers the evaluator of a shard (replacing an earlier one).
    pub fn add_entailment_shard(&mut self, shard_id: ShardId, shard: Arc<dyn EntailmentShard>) {
        self.evaluators.insert(shard_id, shard);
    }

    /// Uses `coordinator` (its timeout) for [`DistributedEntailmentEngine::entail`].
    #[must_use]
    pub fn with_coordinator(mut self, coordinator: CrossShardCoordinator) -> Self {
        self.coordinator = coordinator;
        self
    }

    /// Places `statute` on its shard and returns the shard.
    ///
    /// # Errors
    ///
    /// [`DistributedError::NoShards`] for a router with zero shards,
    /// [`DistributedError::MissingShard`] when no evaluator is registered
    /// for the shard, [`DistributedError::Shard`] when the shard refuses
    /// the statute. Nothing is placed on error.
    pub fn add_statute(&mut self, statute: Statute) -> Result<ShardId, DistributedError> {
        let shard_id = self.router.try_assign_shard(&statute.id)?;
        let shard = self
            .evaluators
            .get(&shard_id)
            .ok_or(DistributedError::MissingShard(shard_id.as_u32()))?;
        let sequence = self.next_sequence;
        shard
            .store(sequence, statute)
            .map_err(|reason| DistributedError::Shard {
                shard: shard_id.as_u32(),
                reason,
            })?;
        self.next_sequence += 1;
        self.placements
            .entry(shard_id.clone())
            .or_default()
            .push(sequence);
        Ok(shard_id)
    }

    /// The number of statutes placed with
    /// [`DistributedEntailmentEngine::add_statute`].
    #[must_use]
    pub fn statute_count(&self) -> u64 {
        self.next_sequence
    }

    /// Evaluates every shard that holds statutes in parallel, under the
    /// coordinator's deadline, and merges the results in insertion order.
    ///
    /// An answer must cover exactly the statutes placed on that shard;
    /// otherwise the shard is reported in `failed` (a shard that lost or
    /// invented statutes). When the result is complete, it equals
    /// [`EntailmentEngine::entail`] over the same statutes in the same
    /// order.
    pub fn entail(&self, context: &AttributeBasedContext) -> DistributedEntailment {
        let query = Arc::new(ShardQuery::from_context(context));
        let mut targets = Vec::new();
        for shard_id in self.placements.keys() {
            if let Some(shard) = self.evaluators.get(shard_id) {
                let shard = Arc::clone(shard);
                let query = Arc::clone(&query);
                targets.push((shard_id.clone(), move || shard.entail(&query)));
            }
        }
        let gathered = self.coordinator.scatter_gather(targets);
        let mut failed = gathered.failed;
        let mut merged: Vec<ShardResult> = Vec::new();
        for (shard_id, results) in gathered.responses {
            let expected = self
                .placements
                .get(&shard_id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut got: Vec<u64> = results.iter().map(|r| r.sequence).collect();
            got.sort_unstable();
            if got != expected {
                failed.push((
                    shard_id,
                    format!(
                        "the answer covers {} statutes that do not match the {} placed on the shard",
                        got.len(),
                        expected.len()
                    ),
                ));
                continue;
            }
            merged.extend(results);
        }
        merged.sort_by_key(|r| r.sequence);
        DistributedEntailment {
            results: merged.into_iter().map(|r| r.result).collect(),
            failed,
            timed_out: gathered.timed_out,
        }
    }
}
