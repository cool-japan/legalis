//! A forest of Merkle trees for large audit trails.
//!
//! Records are partitioned (by count, time, statute, subject or record id);
//! every partition has its own [`MerkleTree`], and one top root commits to all
//! of them: the RFC 6962 Merkle tree hash over the leaves
//!
//! `0x00 || domain || 0x00 || partition id length (u64 BE) || partition id || partition root`
//!
//! in ascending partition-id order, with the domain
//! [`crate::contexts::MERKLE_FOREST_PARTITION_DOMAIN`]. A [`ForestProof`]
//! carries the path inside the partition and the path to the top root, so a
//! verifier needs only the top root it trusts
//! ([`ForestProof::verify_against`]).

use super::{MerkleProof, MerkleTree};
use crate::contexts::MERKLE_FOREST_PARTITION_DOMAIN;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::hash::Digest;
use legalis_crypto::merkle::{InclusionProof, MerkleTree as TopTree, leaf_hash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Strategy for partitioning records across trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartitionStrategy {
    /// By time period of [`ForestConfig::temporal_partition_hours`].
    Temporal,
    /// By record count: each tree holds at most
    /// [`ForestConfig::max_records_per_tree`] records.
    Count,
    /// By statute id.
    Statute,
    /// By subject id.
    Subject,
    /// By record id into [`ForestConfig::hash_partitions`] partitions.
    HashBased,
}

/// Configuration of a [`MerkleForest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForestConfig {
    /// How records are partitioned.
    pub partition_strategy: PartitionStrategy,
    /// Capacity of a partition of the [`PartitionStrategy::Count`] strategy.
    pub max_records_per_tree: usize,
    /// Length of a [`PartitionStrategy::Temporal`] period in hours.
    pub temporal_partition_hours: u64,
    /// Number of partitions of [`PartitionStrategy::HashBased`].
    pub hash_partitions: usize,
}

impl Default for ForestConfig {
    fn default() -> Self {
        Self {
            partition_strategy: PartitionStrategy::Count,
            max_records_per_tree: 10_000,
            temporal_partition_hours: 24,
            hash_partitions: 16,
        }
    }
}

/// A partition identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PartitionId(pub String);

impl PartitionId {
    /// An arbitrary identifier.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

/// Information about a partition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionInfo {
    /// The partition.
    pub id: PartitionId,
    /// Records in it.
    pub record_count: usize,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub last_updated: DateTime<Utc>,
    /// Root of its tree (`sha256:<hex>`).
    pub root_hash: Option<String>,
}

struct Partition {
    records: Vec<AuditRecord>,
    tree: MerkleTree,
    info: PartitionInfo,
}

/// A forest of Merkle trees.
pub struct MerkleForest {
    config: ForestConfig,
    partitions: BTreeMap<PartitionId, Partition>,
    record_to_partition: HashMap<Uuid, PartitionId>,
    /// Number of count partitions ever opened.
    count_partitions: usize,
}

/// Proof that a record is in the forest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForestProof {
    /// The record's partition.
    pub partition_id: PartitionId,
    /// The path inside the partition; its `root_hash` is the partition root.
    pub merkle_proof: MerkleProof,
    /// Index of the partition among all partitions.
    pub partition_index: u64,
    /// Number of partitions.
    pub partition_count: u64,
    /// Path from the partition's leaf to the top root (`sha256:<hex>`).
    pub partition_path: Vec<String>,
}

fn partition_leaf(id: &PartitionId, root: &str) -> Digest<32> {
    let mut data = Vec::new();
    data.extend_from_slice(MERKLE_FOREST_PARTITION_DOMAIN.as_bytes());
    data.push(0);
    data.extend_from_slice(&(id.0.len() as u64).to_be_bytes());
    data.extend_from_slice(id.0.as_bytes());
    data.extend_from_slice(root.as_bytes());
    leaf_hash(&data)
}

impl ForestProof {
    /// Verifies that `record` (its own hash is recomputed) is in the forest
    /// whose top root is `trusted_top_root` (`sha256:<hex>`, from a source you
    /// trust).
    pub fn verify_against(&self, record: &AuditRecord, trusted_top_root: &str) -> bool {
        if !self.merkle_proof.verify_record(record) {
            return false;
        }
        let Some(top) = super::parse_hash(trusted_top_root) else {
            return false;
        };
        let Some(path) = self
            .partition_path
            .iter()
            .map(|h| super::parse_hash(h))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        let leaf = partition_leaf(&self.partition_id, &self.merkle_proof.root_hash);
        InclusionProof::new(self.partition_index, self.partition_count, path)
            .verify(&leaf, &top)
            .is_ok()
    }
}

/// Result of checking every partition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForestVerificationResult {
    /// Partitions in the forest.
    pub total_partitions: usize,
    /// Partitions whose records and tree are intact.
    pub verified_partitions: usize,
    /// Partitions that are not.
    pub failed_partitions: Vec<PartitionId>,
    /// Records in the forest.
    pub total_records: usize,
}

impl ForestVerificationResult {
    /// Whether every partition is intact.
    pub fn is_valid(&self) -> bool {
        self.failed_partitions.is_empty()
    }

    /// Fraction of intact partitions; 1 for an empty forest.
    pub fn success_rate(&self) -> f64 {
        if self.total_partitions == 0 {
            1.0
        } else {
            self.verified_partitions as f64 / self.total_partitions as f64
        }
    }
}

/// Sizes of the partitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForestStats {
    /// Partitions.
    pub total_partitions: usize,
    /// Records.
    pub total_records: usize,
    /// Mean records per partition.
    pub avg_partition_size: f64,
    /// Largest partition.
    pub max_partition_size: usize,
    /// Smallest partition.
    pub min_partition_size: usize,
    /// The strategy.
    pub partition_strategy: PartitionStrategy,
}

impl MerkleForest {
    /// Creates an empty forest.
    pub fn new(config: ForestConfig) -> Self {
        Self {
            config,
            partitions: BTreeMap::new(),
            record_to_partition: HashMap::new(),
            count_partitions: 0,
        }
    }

    fn check_config(&self) -> AuditResult<()> {
        let c = &self.config;
        let ok = match c.partition_strategy {
            PartitionStrategy::Count => c.max_records_per_tree > 0,
            PartitionStrategy::Temporal => (1..=1_000_000).contains(&c.temporal_partition_hours),
            PartitionStrategy::HashBased => c.hash_partitions > 0,
            PartitionStrategy::Statute | PartitionStrategy::Subject => true,
        };
        if ok {
            Ok(())
        } else {
            Err(AuditError::InvalidRecord(format!(
                "invalid configuration for the {:?} partition strategy",
                c.partition_strategy
            )))
        }
    }

    fn partition_of(&mut self, record: &AuditRecord) -> PartitionId {
        match self.config.partition_strategy {
            PartitionStrategy::Temporal => {
                // The period length was range-checked by `check_config`.
                let seconds =
                    i64::try_from(self.config.temporal_partition_hours * 3600).unwrap_or(i64::MAX);
                PartitionId(format!(
                    "temporal-{}",
                    record.timestamp.timestamp().div_euclid(seconds)
                ))
            }
            PartitionStrategy::Count => {
                let current = PartitionId(format!("count-{:012}", self.count_partitions));
                let room = self
                    .partitions
                    .get(&current)
                    .is_some_and(|p| p.records.len() < self.config.max_records_per_tree);
                if room {
                    current
                } else {
                    self.count_partitions += 1;
                    PartitionId(format!("count-{:012}", self.count_partitions))
                }
            }
            PartitionStrategy::Statute => PartitionId(format!("statute-{}", record.statute_id)),
            PartitionStrategy::Subject => PartitionId(format!("subject-{}", record.subject_id)),
            PartitionStrategy::HashBased => {
                let partition = record.id.as_u128() % self.config.hash_partitions as u128;
                PartitionId(format!("hash-{partition:012}"))
            }
        }
    }

    /// Adds records. Every record must be intact (its hash must match its
    /// content) and new to the forest; otherwise nothing is added.
    ///
    /// # Errors
    ///
    /// [`AuditError`] for a damaged or repeated record or an invalid
    /// configuration.
    pub fn add_records(&mut self, records: Vec<AuditRecord>) -> AuditResult<()> {
        self.check_config()?;
        let mut ids = HashSet::new();
        for record in &records {
            record.try_verify()?;
            if !ids.insert(record.id) || self.record_to_partition.contains_key(&record.id) {
                return Err(AuditError::InvalidRecord(format!(
                    "record {} is already in the forest",
                    record.id
                )));
            }
        }
        let now = Utc::now();
        let mut touched = HashSet::new();
        for record in records {
            let id = self.partition_of(&record);
            self.record_to_partition.insert(record.id, id.clone());
            let partition = self
                .partitions
                .entry(id.clone())
                .or_insert_with(|| Partition {
                    records: Vec::new(),
                    tree: MerkleTree::from_records(&[]),
                    info: PartitionInfo {
                        id: id.clone(),
                        record_count: 0,
                        created_at: now,
                        last_updated: now,
                        root_hash: None,
                    },
                });
            partition.records.push(record);
            touched.insert(id);
        }
        for id in touched {
            if let Some(partition) = self.partitions.get_mut(&id) {
                partition.tree = MerkleTree::from_records(&partition.records);
                partition.info.record_count = partition.records.len();
                partition.info.last_updated = now;
                partition.info.root_hash = partition.tree.root_hash();
            }
        }
        Ok(())
    }

    fn top_tree(&self) -> TopTree {
        TopTree::from_leaf_hashes(
            self.partitions
                .iter()
                .map(|(id, p)| partition_leaf(id, p.info.root_hash.as_deref().unwrap_or_default())),
        )
    }

    /// The top root (`sha256:<hex>`); `None` for an empty forest.
    pub fn root_hash(&self) -> Option<String> {
        (!self.partitions.is_empty())
            .then(|| super::record_set::root_text(self.top_tree().root().as_bytes()))
    }

    /// A proof for a record.
    ///
    /// # Errors
    ///
    /// [`AuditError::RecordNotFound`] when the forest does not hold it.
    pub fn generate_proof(&self, record_id: &Uuid) -> AuditResult<ForestProof> {
        let not_found = || AuditError::RecordNotFound(*record_id);
        let partition_id = self
            .record_to_partition
            .get(record_id)
            .ok_or_else(not_found)?;
        let partition = self.partitions.get(partition_id).ok_or_else(not_found)?;
        let merkle_proof = partition
            .tree
            .generate_proof(*record_id)
            .ok_or_else(not_found)?;
        let index = self
            .partitions
            .keys()
            .position(|id| id == partition_id)
            .ok_or_else(not_found)? as u64;
        let count = self.partitions.len() as u64;
        let top = self.top_tree().inclusion_proof(index, count)?;
        Ok(ForestProof {
            partition_id: partition_id.clone(),
            merkle_proof,
            partition_index: index,
            partition_count: count,
            partition_path: top.path().iter().map(super::hash_text).collect(),
        })
    }

    /// Verifies a proof against this forest's current top root.
    pub fn verify_proof(&self, record: &AuditRecord, proof: &ForestProof) -> bool {
        self.root_hash()
            .is_some_and(|root| proof.verify_against(record, &root))
    }

    /// The partitions, in the order of the top tree.
    pub fn get_partitions(&self) -> Vec<PartitionId> {
        self.partitions.keys().cloned().collect()
    }

    /// Information about one partition.
    pub fn get_partition_info(&self, partition_id: &PartitionId) -> Option<&PartitionInfo> {
        self.partitions.get(partition_id).map(|p| &p.info)
    }

    /// Number of partitions.
    pub fn partition_count(&self) -> usize {
        self.partitions.len()
    }

    /// Number of records.
    pub fn total_record_count(&self) -> usize {
        self.record_to_partition.len()
    }

    /// Checks every partition: every record's own hash, and the tree against
    /// the records.
    pub fn verify_all(&self) -> ForestVerificationResult {
        let failed: Vec<PartitionId> = self
            .partitions
            .iter()
            .filter(|(_, p)| {
                p.records.iter().any(|r| r.try_verify().is_err())
                    || MerkleTree::from_records(&p.records).root_hash() != p.info.root_hash
                    || !p.tree.verify()
            })
            .map(|(id, _)| id.clone())
            .collect();
        ForestVerificationResult {
            total_partitions: self.partitions.len(),
            verified_partitions: self.partitions.len() - failed.len(),
            failed_partitions: failed,
            total_records: self.total_record_count(),
        }
    }

    /// Sizes of the partitions.
    pub fn get_stats(&self) -> ForestStats {
        let sizes: Vec<usize> = self.partitions.values().map(|p| p.records.len()).collect();
        let total: usize = sizes.iter().sum();
        ForestStats {
            total_partitions: sizes.len(),
            total_records: total,
            avg_partition_size: if sizes.is_empty() {
                0.0
            } else {
                total as f64 / sizes.len() as f64
            },
            max_partition_size: sizes.iter().max().copied().unwrap_or(0),
            min_partition_size: sizes.iter().min().copied().unwrap_or(0),
            partition_strategy: self.config.partition_strategy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::tests::sample;

    fn forest(strategy: PartitionStrategy, max: usize) -> MerkleForest {
        MerkleForest::new(ForestConfig {
            partition_strategy: strategy,
            max_records_per_tree: max,
            ..Default::default()
        })
    }

    fn records(n: usize) -> Vec<AuditRecord> {
        (0..n).map(sample).collect()
    }

    #[test]
    fn count_partitions_fill_up_across_calls() {
        let mut f = forest(PartitionStrategy::Count, 4);
        let all = records(10);
        f.add_records(all[..3].to_vec()).expect("add");
        f.add_records(all[3..].to_vec()).expect("add");
        assert_eq!(f.partition_count(), 3);
        assert_eq!(f.get_stats().max_partition_size, 4);
        assert_eq!(f.total_record_count(), 10);
        assert!(f.verify_all().is_valid());
    }

    #[test]
    fn proofs_reach_the_top_root_and_reject_forgeries() {
        let mut f = forest(PartitionStrategy::Count, 3);
        let all = records(11);
        f.add_records(all.clone()).expect("add");
        let root = f.root_hash().expect("root");
        for record in &all {
            let proof = f.generate_proof(&record.id).expect("proof");
            assert!(proof.verify_against(record, &root));
            assert!(f.verify_proof(record, &proof));
        }
        let proof = f.generate_proof(&all[0].id).expect("proof");
        assert!(!proof.verify_against(&all[1], &root), "another record");
        let mut edited = all[0].clone();
        edited.statute_id = "edited".to_string();
        assert!(!proof.verify_against(&edited, &root), "edited record");
        let other = format!("sha256:{}", "0".repeat(64));
        assert!(!proof.verify_against(&all[0], &other), "other top root");
        let mut moved = proof.clone();
        moved.partition_id = PartitionId::new("count-x");
        assert!(
            !moved.verify_against(&all[0], &root),
            "other partition name"
        );
    }

    #[test]
    fn damaged_and_repeated_records_are_refused() {
        let mut f = forest(PartitionStrategy::Statute, 1);
        let all = records(3);
        f.add_records(all.clone()).expect("add");
        assert!(f.add_records(vec![all[0].clone()]).is_err());
        let mut damaged = sample(7);
        damaged.statute_id = "x".to_string();
        assert!(f.add_records(vec![damaged]).is_err());
        assert_eq!(f.total_record_count(), 3);
        assert!(
            forest(PartitionStrategy::Count, 0)
                .add_records(records(1))
                .is_err()
        );
    }

    #[test]
    fn hash_partitions_do_not_depend_on_the_order_of_addition() {
        let all = records(20);
        let mut one = forest(PartitionStrategy::HashBased, 1);
        one.add_records(all.clone()).expect("add");
        let mut two = forest(PartitionStrategy::HashBased, 1);
        for record in &all {
            two.add_records(vec![record.clone()]).expect("add");
        }
        assert_eq!(one.root_hash(), two.root_hash());
        assert!(one.partition_count() > 1);
    }
}
