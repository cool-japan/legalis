//! Distributed Verification Module
//!
//! This module provides distributed and parallel verification capabilities for
//! large-scale statute verification across multiple worker nodes with load balancing,
//! fault tolerance, and result aggregation.
//!
//! # Examples
//!
//! ```
//! use legalis_verifier::distributed_verification::*;
//! use legalis_core::Statute;
//!
//! let statutes = vec![/* your statutes */];
//! let config = DistributedConfig::default();
//! let mut coordinator = DistributedCoordinator::new(config);
//!
//! let result = coordinator.verify_distributed(&statutes);
//! println!("Verified {} statutes across {} workers",
//!          result.total_statutes, result.worker_count);
//! ```

use crate::{Statute, VerificationError, VerificationResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::sim_rng::SimRng;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests_real;
mod worker;

use worker::{Job, run_lanes};
pub use worker::{LocalWorker, VerificationWorker, WorkerFailure};

/// The key under which [`DistributedVerificationResult::results`] holds the
/// result of the checks that look at the statutes together (circular
/// references, contradictions, duplicate ids). It is present only when those
/// checks found something, is not a statute id and is not counted in the
/// success and failure totals.
pub const CROSS_STATUTE_KEY: &str = "#cross-statute";

/// Configuration for distributed verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistributedConfig {
    /// Number of worker nodes
    pub worker_count: usize,
    /// Load balancing strategy
    pub load_balancing_strategy: LoadBalancingStrategy,
    /// Enable fault tolerance with redundancy
    pub enable_fault_tolerance: bool,
    /// Redundancy factor (how many workers verify each statute)
    pub redundancy_factor: usize,
    /// Timeout per worker task (milliseconds)
    pub worker_timeout_ms: u64,
    /// Enable result caching
    pub enable_caching: bool,
    /// Maximum retries for failed tasks
    pub max_retries: usize,
}

impl Default for DistributedConfig {
    fn default() -> Self {
        Self {
            worker_count: 4,
            load_balancing_strategy: LoadBalancingStrategy::RoundRobin,
            enable_fault_tolerance: true,
            redundancy_factor: 2,
            worker_timeout_ms: 5000,
            enable_caching: true,
            max_retries: 3,
        }
    }
}

/// Load balancing strategies
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadBalancingStrategy {
    /// Round-robin assignment
    RoundRobin,
    /// Least-loaded worker first
    LeastLoaded,
    /// Random assignment
    Random,
    /// Weighted by statute complexity
    ComplexityWeighted,
}

impl std::fmt::Display for LoadBalancingStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadBalancingStrategy::RoundRobin => write!(f, "Round Robin"),
            LoadBalancingStrategy::LeastLoaded => write!(f, "Least Loaded"),
            LoadBalancingStrategy::Random => write!(f, "Random"),
            LoadBalancingStrategy::ComplexityWeighted => write!(f, "Complexity Weighted"),
        }
    }
}

/// Worker node representation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerNode {
    /// Worker ID
    pub id: String,
    /// Worker status
    pub status: WorkerStatus,
    /// Number of assigned tasks
    pub assigned_tasks: usize,
    /// Number of completed tasks
    pub completed_tasks: usize,
    /// Number of failed tasks
    pub failed_tasks: usize,
    /// Total verification time (milliseconds)
    pub total_verification_time_ms: u64,
    /// Worker capabilities (for future extension)
    #[allow(dead_code)]
    pub capabilities: Vec<String>,
}

impl WorkerNode {
    /// Create a new worker node
    pub fn new(id: String) -> Self {
        Self {
            id,
            status: WorkerStatus::Idle,
            assigned_tasks: 0,
            completed_tasks: 0,
            failed_tasks: 0,
            total_verification_time_ms: 0,
            capabilities: vec!["basic_verification".to_string()],
        }
    }

    /// Get worker load (0.0 = idle, 1.0 = fully loaded)
    pub fn get_load(&self) -> f64 {
        if self.assigned_tasks == 0 {
            0.0
        } else {
            (self.assigned_tasks - self.completed_tasks) as f64 / self.assigned_tasks as f64
        }
    }

    /// Get success rate (0.0-1.0)
    pub fn get_success_rate(&self) -> f64 {
        if self.completed_tasks + self.failed_tasks == 0 {
            1.0
        } else {
            self.completed_tasks as f64 / (self.completed_tasks + self.failed_tasks) as f64
        }
    }
}

/// Worker status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkerStatus {
    /// Worker is idle and ready
    Idle,
    /// Worker is currently processing
    Busy,
    /// Worker is offline/unavailable
    Offline,
    /// Worker has failed
    Failed,
}

impl std::fmt::Display for WorkerStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkerStatus::Idle => write!(f, "Idle"),
            WorkerStatus::Busy => write!(f, "Busy"),
            WorkerStatus::Offline => write!(f, "Offline"),
            WorkerStatus::Failed => write!(f, "Failed"),
        }
    }
}

/// Verification task assignment
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationTask {
    /// Task ID
    pub task_id: String,
    /// Statute ID to verify
    pub statute_id: String,
    /// Assigned worker ID
    pub worker_id: String,
    /// Task status
    pub status: TaskStatus,
    /// Number of retry attempts
    pub retry_count: usize,
    /// Task creation timestamp
    pub created_at: String,
    /// Task completion timestamp
    pub completed_at: Option<String>,
    /// Verification result (if completed)
    pub result: Option<VerificationResult>,
}

/// Task status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    /// Task is pending assignment
    Pending,
    /// Task is assigned to a worker
    Assigned,
    /// Task is being processed
    InProgress,
    /// Task completed successfully
    Completed,
    /// Task failed
    Failed,
    /// Task was retried
    Retried,
}

impl std::fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TaskStatus::Pending => write!(f, "Pending"),
            TaskStatus::Assigned => write!(f, "Assigned"),
            TaskStatus::InProgress => write!(f, "In Progress"),
            TaskStatus::Completed => write!(f, "Completed"),
            TaskStatus::Failed => write!(f, "Failed"),
            TaskStatus::Retried => write!(f, "Retried"),
        }
    }
}

/// Distributed verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistributedVerificationResult {
    /// Total statutes verified
    pub total_statutes: usize,
    /// Successfully verified count
    pub successful_verifications: usize,
    /// Failed verification count
    pub failed_verifications: usize,
    /// Number of workers used
    pub worker_count: usize,
    /// Total verification time (milliseconds)
    pub total_time_ms: u64,
    /// Average time per statute (milliseconds)
    pub avg_time_per_statute_ms: f64,
    /// Worker utilization statistics
    pub worker_utilization: HashMap<String, f64>,
    /// Aggregated verification results
    pub results: HashMap<String, VerificationResult>,
    /// Tasks that were retried
    pub retried_tasks: Vec<String>,
    /// Load balancing strategy used
    pub strategy_used: LoadBalancingStrategy,
}

/// Whether a failed attempt is worth another try: transient failures
/// (lost connections, timeouts, crashed workers) are; a worker that says it
/// cannot do the job is not.
fn should_retry(failure: &WorkerFailure) -> bool {
    failure.is_retryable()
}

impl DistributedVerificationResult {
    /// The result of the checks over the whole set (see
    /// [`CROSS_STATUTE_KEY`]).
    #[must_use]
    pub fn cross_statute_result(&self) -> Option<&VerificationResult> {
        self.results.get(CROSS_STATUTE_KEY)
    }

    /// Whether every statute passed and the checks over the whole set found
    /// nothing.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.failed_verifications == 0
            && self
                .cross_statute_result()
                .is_none_or(|r| r.errors.is_empty())
    }
}

/// Distributed verification coordinator
///
/// Statutes are split into jobs, one per statute (and per replica when
/// fault tolerance asks for redundancy), assigned to workers by the
/// configured strategy and run on one thread per worker. After the per-statute
/// jobs, the checks that need the whole set (circular references,
/// contradictions) run once over all statutes, so no cross-statute finding is
/// lost by splitting the work.
///
/// * **Retries.** A transient failure ([`WorkerFailure::Transient`], a
///   timeout, a panicked worker) is retried up to
///   [`DistributedConfig::max_retries`] times.
/// * **Timeout.** [`DistributedConfig::worker_timeout_ms`] bounds one attempt;
///   0 disables the bound. A worker that does not answer in time is
///   abandoned: its thread finishes in the background and the answer is
///   dropped.
/// * **Redundancy.** With fault tolerance enabled, each statute is verified
///   on `min(redundancy_factor, worker_count)` different workers. One
///   surviving replica is enough; replicas that answer differently make the
///   statute fail with an `undecided` error rather than pick one.
/// * **Caching.** With caching enabled, a result is remembered by the
///   statute's canonical digest and reused by later calls of this
///   coordinator.
/// * **Strategies.** `RoundRobin`: statute `i` to worker `i mod n`.
///   `LeastLoaded`: to the worker with the fewest jobs so far.
///   `Random`: a seeded draw ([`with_seed`](DistributedCoordinator::with_seed),
///   default seed 0, so runs are reproducible). `ComplexityWeighted`:
///   longest-processing-time-first on the number of condition nodes of a
///   statute (heaviest statute first, to the worker with the least weight).
///
/// At least one worker exists even if `worker_count` is 0.
pub struct DistributedCoordinator {
    config: DistributedConfig,
    workers: Vec<WorkerNode>,
    backend: Arc<dyn VerificationWorker>,
    clock: Arc<dyn Clock>,
    seed: u64,
    cache: HashMap<String, VerificationResult>,
    cache_hits: usize,
}

impl DistributedCoordinator {
    /// Create a new distributed coordinator running [`LocalWorker`]s.
    pub fn new(config: DistributedConfig) -> Self {
        let workers = (0..config.worker_count.max(1))
            .map(|i| WorkerNode::new(format!("worker-{}", i)))
            .collect();

        Self {
            config,
            workers,
            backend: Arc::new(LocalWorker),
            clock: Arc::new(SystemClock),
            seed: 0,
            cache: HashMap::new(),
            cache_hits: 0,
        }
    }

    /// Use another worker implementation (a remote node, a fault-injecting
    /// test worker).
    #[must_use]
    pub fn with_worker(mut self, backend: Arc<dyn VerificationWorker>) -> Self {
        self.backend = backend;
        self
    }

    /// Take task timestamps from this clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Seed the `Random` strategy.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// How many statutes were answered from the cache so far.
    #[must_use]
    pub fn cache_hits(&self) -> usize {
        self.cache_hits
    }

    /// Forget the cached results.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Verify statutes in a distributed manner, returning the tasks as well.
    ///
    /// A statute id that occurs more than once is verified each time: the
    /// first result is keyed by the id, later ones by `id#2`, `id#3`, and the
    /// duplication is reported in the [`CROSS_STATUTE_KEY`] result. That key is
    /// reserved: a statute whose id is `#cross-statute` is keyed
    /// `#cross-statute#1`.
    pub fn verify_distributed(&mut self, statutes: &[Statute]) -> DistributedVerificationResult {
        self.verify_distributed_with_tasks(statutes).0
    }

    /// As [`verify_distributed`](Self::verify_distributed), with the task
    /// records (status, worker, retries, timestamps).
    pub fn verify_distributed_with_tasks(
        &mut self,
        statutes: &[Statute],
    ) -> (DistributedVerificationResult, Vec<VerificationTask>) {
        let start_time = Instant::now();
        let keys = result_keys(statutes);
        let mut tasks = self.create_tasks(statutes);

        // Cached statutes skip the workers.
        let mut results: HashMap<String, VerificationResult> = HashMap::new();
        let mut cache_keys: Vec<Option<String>> = vec![None; statutes.len()];
        let mut pending: Vec<usize> = Vec::new();
        for (i, statute) in statutes.iter().enumerate() {
            if self.config.enable_caching {
                cache_keys[i] = legalis_core::digest::statute_digest(statute)
                    .ok()
                    .map(|d| d.to_hex());
                if let Some(hit) = cache_keys[i].as_ref().and_then(|k| self.cache.get(k)) {
                    self.cache_hits += 1;
                    tasks[i].status = TaskStatus::Completed;
                    tasks[i].worker_id = "cache".to_string();
                    tasks[i].completed_at = Some(self.clock.now().to_rfc3339());
                    tasks[i].result = Some(hit.clone());
                    results.insert(keys[i].clone(), hit.clone());
                    continue;
                }
            }
            pending.push(i);
        }

        let primaries = self.assign_tasks(&mut tasks, statutes, &pending);
        let replicas = if self.config.enable_fault_tolerance {
            self.config.redundancy_factor.clamp(1, self.workers.len())
        } else {
            1
        };
        let mut lanes: Vec<Vec<Job>> = vec![Vec::new(); self.workers.len()];
        for (&task, &primary) in pending.iter().zip(&primaries) {
            for replica in 0..replicas {
                let lane = (primary + replica) % self.workers.len();
                lanes[lane].push(Job { task, lane });
                self.workers[lane].assigned_tasks += 1;
                self.workers[lane].status = WorkerStatus::Busy;
            }
        }

        let shared: Vec<Arc<Statute>> = statutes.iter().cloned().map(Arc::new).collect();
        let worker_ids: Vec<String> = self.workers.iter().map(|w| w.id.clone()).collect();
        let timeout = (self.config.worker_timeout_ms > 0)
            .then(|| Duration::from_millis(self.config.worker_timeout_ms));
        let outcomes = run_lanes(
            &self.backend,
            &worker_ids,
            &lanes,
            &shared,
            self.config.max_retries,
            timeout,
        );

        // Worker statistics.
        for outcome in &outcomes {
            let worker = &mut self.workers[outcome.job.lane];
            worker.total_verification_time_ms += outcome.elapsed_ms;
            if outcome.result.is_ok() {
                worker.completed_tasks += 1;
            } else {
                worker.failed_tasks += 1;
            }
        }
        for worker in &mut self.workers {
            worker.status = if worker.assigned_tasks > 0 && worker.completed_tasks == 0 {
                WorkerStatus::Failed
            } else {
                WorkerStatus::Idle
            };
        }

        // Aggregate the replicas of each task.
        for &task_idx in &pending {
            let mine: Vec<&worker::JobOutcome> =
                outcomes.iter().filter(|o| o.job.task == task_idx).collect();
            let task = &mut tasks[task_idx];
            task.retry_count = mine.iter().map(|o| o.retries).sum();
            task.status = TaskStatus::InProgress;
            let answers: Vec<&VerificationResult> =
                mine.iter().filter_map(|o| o.result.as_ref().ok()).collect();
            let (status, result) = aggregate(&task.statute_id, &mine, &answers);
            task.status = status;
            task.completed_at = Some(self.clock.now().to_rfc3339());
            if status == TaskStatus::Completed
                && let Some(key) = cache_keys[task_idx].as_ref()
                && answers.len() == mine.len()
            {
                self.cache.insert(key.clone(), result.clone());
            }
            task.result = Some(result.clone());
            results.insert(keys[task_idx].clone(), result);
        }

        // Statistics over the statutes.
        let successful = results.values().filter(|r| r.errors.is_empty()).count();
        let failed = results.len() - successful;

        // The checks that look at the statutes together.
        let mut cross = crate::checks::pipeline::circular_references(statutes);
        cross.merge(crate::checks::pipeline::contradictions(statutes));
        let mut cross = cross.into_result();
        for (id, count) in duplicate_ids(statutes) {
            cross.merge(VerificationResult::fail(vec![
                VerificationError::LogicalContradiction {
                    message: format!(
                        "statute id {id:?} occurs {count} times; the results are keyed {id:?}, \"{id}#2\", ..."
                    ),
                },
            ]));
        }
        // A clean set keeps the shape of 0.1.6: one entry per statute.
        if !cross.errors.is_empty() || !cross.warnings.is_empty() || !cross.suggestions.is_empty() {
            results.insert(CROSS_STATUTE_KEY.to_string(), cross);
        }

        let total_time_ms = u64::try_from(start_time.elapsed().as_millis()).unwrap_or(u64::MAX);
        let worker_utilization = self
            .workers
            .iter()
            .map(|w| (w.id.clone(), w.get_load()))
            .collect();
        let retried_tasks = tasks
            .iter()
            .filter(|t| t.retry_count > 0)
            .map(|t| t.task_id.clone())
            .collect();

        let result = DistributedVerificationResult {
            total_statutes: statutes.len(),
            successful_verifications: successful,
            failed_verifications: failed,
            worker_count: self.workers.len(),
            total_time_ms,
            avg_time_per_statute_ms: if statutes.is_empty() {
                0.0
            } else {
                total_time_ms as f64 / statutes.len() as f64
            },
            worker_utilization,
            results,
            retried_tasks,
            strategy_used: self.config.load_balancing_strategy,
        };
        (result, tasks)
    }

    /// Create verification tasks from statutes
    fn create_tasks(&self, statutes: &[Statute]) -> Vec<VerificationTask> {
        let created = self.clock.now().to_rfc3339();
        statutes
            .iter()
            .enumerate()
            .map(|(i, statute)| VerificationTask {
                task_id: format!("task-{}", i),
                statute_id: statute.id.clone(),
                worker_id: String::new(),
                status: TaskStatus::Pending,
                retry_count: 0,
                created_at: created.clone(),
                completed_at: None,
                result: None,
            })
            .collect()
    }

    /// Choose the primary worker of each pending task by the configured
    /// strategy. Returns one worker index per entry of `pending`.
    fn assign_tasks(
        &self,
        tasks: &mut [VerificationTask],
        statutes: &[Statute],
        pending: &[usize],
    ) -> Vec<usize> {
        let n = self.workers.len();
        let mut chosen = vec![0usize; pending.len()];
        match self.config.load_balancing_strategy {
            LoadBalancingStrategy::RoundRobin => {
                for (k, slot) in chosen.iter_mut().enumerate() {
                    *slot = k % n;
                }
            }
            LoadBalancingStrategy::LeastLoaded => {
                let mut jobs = vec![0usize; n];
                for slot in &mut chosen {
                    let idx = least(&jobs);
                    *slot = idx;
                    jobs[idx] += 1;
                }
            }
            LoadBalancingStrategy::Random => {
                let mut rng = SimRng::seed_from_u64(self.seed);
                for slot in &mut chosen {
                    *slot = rng.gen_index(n).unwrap_or(0);
                }
            }
            LoadBalancingStrategy::ComplexityWeighted => {
                // Longest processing time first: the heaviest statute goes
                // to the worker with the least weight so far. A statute
                // weighs one plus its condition nodes.
                let weight = |k: usize| 1 + node_count(&statutes[pending[k]]);
                let mut order: Vec<usize> = (0..pending.len()).collect();
                order.sort_by(|&a, &b| weight(b).cmp(&weight(a)).then(a.cmp(&b)));
                let mut load = vec![0usize; n];
                for k in order {
                    let idx = least(&load);
                    chosen[k] = idx;
                    load[idx] += weight(k);
                }
            }
        }
        for (&task, &worker) in pending.iter().zip(&chosen) {
            tasks[task].worker_id = self.workers[worker].id.clone();
            tasks[task].status = TaskStatus::Assigned;
        }
        chosen
    }

    /// Get worker statistics
    pub fn get_worker_stats(&self) -> Vec<WorkerStats> {
        self.workers
            .iter()
            .map(|w| WorkerStats {
                worker_id: w.id.clone(),
                status: w.status,
                assigned_tasks: w.assigned_tasks,
                completed_tasks: w.completed_tasks,
                failed_tasks: w.failed_tasks,
                success_rate: w.get_success_rate(),
                average_time_ms: if w.completed_tasks > 0 {
                    w.total_verification_time_ms as f64 / w.completed_tasks as f64
                } else {
                    0.0
                },
                current_load: w.get_load(),
            })
            .collect()
    }

    /// Reset all workers (clear statistics)
    pub fn reset_workers(&mut self) {
        for worker in &mut self.workers {
            worker.status = WorkerStatus::Idle;
            worker.assigned_tasks = 0;
            worker.completed_tasks = 0;
            worker.failed_tasks = 0;
            worker.total_verification_time_ms = 0;
        }
    }
}

/// The index of the smallest value (the first of equals).
fn least(values: &[usize]) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if *v < values[best] {
            best = i;
        }
    }
    best
}

fn node_count(statute: &Statute) -> usize {
    let mut count = 0usize;
    crate::checks::walk::for_each_node(crate::checks::walk::statute_roots(statute), |_| {
        count += 1;
    });
    count
}

/// A unique result key for every statute: the id, then `id#2`, `id#3`, ...
/// [`CROSS_STATUTE_KEY`] is reserved: statutes with that id are keyed
/// `#cross-statute#1`, `#cross-statute#2`, ...
fn result_keys(statutes: &[Statute]) -> Vec<String> {
    let mut used: HashSet<String> = statutes.iter().map(|s| s.id.clone()).collect();
    used.insert(CROSS_STATUTE_KEY.to_string());
    let mut seen: HashMap<&str, usize> = HashMap::new();
    statutes
        .iter()
        .map(|s| {
            let count = seen.entry(s.id.as_str()).or_insert(0);
            *count += 1;
            if *count == 1 && s.id != CROSS_STATUTE_KEY {
                return s.id.clone();
            }
            let mut n = *count;
            loop {
                let key = format!("{}#{n}", s.id);
                if used.insert(key.clone()) {
                    return key;
                }
                n += 1;
            }
        })
        .collect()
}

/// The statute ids that occur more than once, with their counts, sorted.
fn duplicate_ids(statutes: &[Statute]) -> Vec<(String, usize)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for s in statutes {
        *counts.entry(s.id.as_str()).or_insert(0) += 1;
    }
    let mut dup: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(id, c)| (id.to_string(), c))
        .collect();
    dup.sort();
    dup
}

/// Combine the replicas of one task into one result.
fn aggregate(
    statute_id: &str,
    outcomes: &[&worker::JobOutcome],
    answers: &[&VerificationResult],
) -> (TaskStatus, VerificationResult) {
    let Some(first) = answers.first() else {
        let reasons: Vec<String> = outcomes
            .iter()
            .filter_map(|o| o.result.as_ref().err().map(|f| f.reason().to_string()))
            .collect();
        return (
            TaskStatus::Failed,
            VerificationResult::fail(vec![VerificationError::Ambiguity {
                message: format!(
                    "{}distributed verification for {statute_id:?}: all {} worker(s) failed: {}",
                    crate::checks::outcome::NOT_CHECKED_PREFIX,
                    outcomes.len(),
                    reasons.join("; ")
                ),
            }]),
        );
    };
    let fingerprint = |r: &VerificationResult| serde_json::to_string(r).unwrap_or_default();
    let reference = fingerprint(first);
    if answers.iter().any(|a| fingerprint(a) != reference) {
        return (
            TaskStatus::Failed,
            VerificationResult::fail(vec![VerificationError::Ambiguity {
                message: format!(
                    "{}distributed verification for {statute_id:?}: {} workers answered differently",
                    crate::checks::outcome::UNDECIDED_PREFIX,
                    answers.len()
                ),
            }]),
        );
    }
    (TaskStatus::Completed, (*first).clone())
}

/// Worker statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerStats {
    /// Worker ID
    pub worker_id: String,
    /// Current status
    pub status: WorkerStatus,
    /// Number of assigned tasks
    pub assigned_tasks: usize,
    /// Number of completed tasks
    pub completed_tasks: usize,
    /// Number of failed tasks
    pub failed_tasks: usize,
    /// Success rate (0.0-1.0)
    pub success_rate: f64,
    /// Average verification time (milliseconds)
    pub average_time_ms: f64,
    /// Current load (0.0-1.0)
    pub current_load: f64,
}

/// Generate distributed verification report
pub fn distributed_verification_report(result: &DistributedVerificationResult) -> String {
    distributed_verification_report_at(result, &SystemClock)
}

/// As [`distributed_verification_report`], with the generation time taken
/// from `clock`.
pub fn distributed_verification_report_at(
    result: &DistributedVerificationResult,
    clock: &dyn Clock,
) -> String {
    let mut report = String::new();
    report.push_str("# Distributed Verification Report\n\n");
    report.push_str(&format!("Generated: {}\n\n", clock.now().to_rfc3339()));
    report.push_str("---\n\n");

    // Summary section
    report.push_str("## Summary\n\n");
    report.push_str(&format!(
        "- **Total Statutes**: {}\n",
        result.total_statutes
    ));
    report.push_str(&format!(
        "- **Successful Verifications**: {}\n",
        result.successful_verifications
    ));
    report.push_str(&format!(
        "- **Failed Verifications**: {}\n",
        result.failed_verifications
    ));
    report.push_str(&format!("- **Worker Count**: {}\n", result.worker_count));
    report.push_str(&format!("- **Total Time**: {} ms\n", result.total_time_ms));
    report.push_str(&format!(
        "- **Average Time per Statute**: {:.2} ms\n",
        result.avg_time_per_statute_ms
    ));
    report.push_str(&format!(
        "- **Load Balancing Strategy**: {}\n",
        result.strategy_used
    ));
    report.push_str(&format!(
        "- **Success Rate**: {:.1}%\n\n",
        if result.total_statutes > 0 {
            (result.successful_verifications as f64 / result.total_statutes as f64) * 100.0
        } else {
            0.0
        }
    ));

    // Worker utilization section
    report.push_str("## Worker Utilization\n\n");
    let mut sorted_workers: Vec<_> = result.worker_utilization.iter().collect();
    sorted_workers.sort_by_key(|(id, _)| id.as_str());

    for (worker_id, utilization) in sorted_workers {
        report.push_str(&format!(
            "- **{}**: {:.1}% utilized\n",
            worker_id,
            utilization * 100.0
        ));
    }
    report.push('\n');

    // Retry statistics
    if !result.retried_tasks.is_empty() {
        report.push_str("## Retried Tasks\n\n");
        report.push_str(&format!(
            "Total tasks retried: {}\n\n",
            result.retried_tasks.len()
        ));
        for task_id in &result.retried_tasks {
            report.push_str(&format!("- {}\n", task_id));
        }
        report.push('\n');
    }

    // Verification results summary
    report.push_str("## Verification Results\n\n");
    let error_count: usize = result.results.values().map(|r| r.errors.len()).sum();
    let warning_count: usize = result.results.values().map(|r| r.warnings.len()).sum();

    report.push_str(&format!("- **Total Errors**: {}\n", error_count));
    report.push_str(&format!("- **Total Warnings**: {}\n\n", warning_count));

    report.push_str("---\n\n");
    report.push_str("*This report is generated by the Legalis Distributed Verification System*\n");

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, TemporalValidity};

    fn create_test_statute(id: &str) -> Statute {
        Statute {
            id: id.to_string(),
            title: format!("Test Statute {}", id),
            effect: Effect {
                effect_type: EffectType::Grant,
                description: "Test effect".to_string(),
                parameters: Default::default(),
            },
            preconditions: vec![],
            jurisdiction: Some("Test".to_string()),
            discretion_logic: None,
            temporal_validity: TemporalValidity::default(),
            version: 1,
            derives_from: vec![],
            applies_to: vec![],
            exceptions: vec![],
        }
    }

    #[test]
    fn test_distributed_config_default() {
        let config = DistributedConfig::default();
        assert_eq!(config.worker_count, 4);
        assert_eq!(
            config.load_balancing_strategy,
            LoadBalancingStrategy::RoundRobin
        );
        assert!(config.enable_fault_tolerance);
        assert_eq!(config.redundancy_factor, 2);
    }

    #[test]
    fn test_load_balancing_strategy_display() {
        assert_eq!(
            format!("{}", LoadBalancingStrategy::RoundRobin),
            "Round Robin"
        );
        assert_eq!(
            format!("{}", LoadBalancingStrategy::LeastLoaded),
            "Least Loaded"
        );
    }

    #[test]
    fn test_worker_node_creation() {
        let worker = WorkerNode::new("worker-1".to_string());
        assert_eq!(worker.id, "worker-1");
        assert_eq!(worker.status, WorkerStatus::Idle);
        assert_eq!(worker.assigned_tasks, 0);
        assert_eq!(worker.get_load(), 0.0);
        assert_eq!(worker.get_success_rate(), 1.0);
    }

    #[test]
    fn test_worker_load_calculation() {
        let mut worker = WorkerNode::new("worker-1".to_string());
        worker.assigned_tasks = 10;
        worker.completed_tasks = 5;

        assert_eq!(worker.get_load(), 0.5);
    }

    #[test]
    fn test_worker_success_rate() {
        let mut worker = WorkerNode::new("worker-1".to_string());
        worker.completed_tasks = 8;
        worker.failed_tasks = 2;

        assert_eq!(worker.get_success_rate(), 0.8);
    }

    #[test]
    fn test_worker_status_display() {
        assert_eq!(format!("{}", WorkerStatus::Idle), "Idle");
        assert_eq!(format!("{}", WorkerStatus::Busy), "Busy");
        assert_eq!(format!("{}", WorkerStatus::Offline), "Offline");
        assert_eq!(format!("{}", WorkerStatus::Failed), "Failed");
    }

    #[test]
    fn test_task_status_display() {
        assert_eq!(format!("{}", TaskStatus::Pending), "Pending");
        assert_eq!(format!("{}", TaskStatus::Assigned), "Assigned");
        assert_eq!(format!("{}", TaskStatus::Completed), "Completed");
    }

    #[test]
    fn test_distributed_coordinator_creation() {
        let config = DistributedConfig::default();
        let coordinator = DistributedCoordinator::new(config.clone());

        assert_eq!(coordinator.workers.len(), config.worker_count);
        assert_eq!(coordinator.workers[0].id, "worker-0");
    }

    #[test]
    fn test_distributed_verification_basic() {
        let config = DistributedConfig {
            worker_count: 2,
            ..Default::default()
        };
        let mut coordinator = DistributedCoordinator::new(config);

        let statutes = vec![create_test_statute("S1"), create_test_statute("S2")];

        let result = coordinator.verify_distributed(&statutes);

        assert_eq!(result.total_statutes, 2);
        assert_eq!(result.worker_count, 2);
        assert_eq!(result.results.len(), 2);
    }

    #[test]
    fn test_round_robin_load_balancing() {
        let config = DistributedConfig {
            worker_count: 3,
            load_balancing_strategy: LoadBalancingStrategy::RoundRobin,
            // Every replica is a job of its own.
            enable_fault_tolerance: false,
            ..Default::default()
        };
        let mut coordinator = DistributedCoordinator::new(config);

        let statutes = vec![
            create_test_statute("S1"),
            create_test_statute("S2"),
            create_test_statute("S3"),
            create_test_statute("S4"),
        ];

        coordinator.verify_distributed(&statutes);

        // Check that tasks were distributed round-robin
        let stats = coordinator.get_worker_stats();
        assert_eq!(stats[0].assigned_tasks, 2); // worker-0: S1, S4
        assert_eq!(stats[1].assigned_tasks, 1); // worker-1: S2
        assert_eq!(stats[2].assigned_tasks, 1); // worker-2: S3
    }

    #[test]
    fn test_worker_stats_collection() {
        let config = DistributedConfig::default();
        let mut coordinator = DistributedCoordinator::new(config);

        let statutes = vec![create_test_statute("S1")];
        coordinator.verify_distributed(&statutes);

        let stats = coordinator.get_worker_stats();
        assert_eq!(stats.len(), 4);
        assert!(stats.iter().any(|s| s.completed_tasks > 0));
    }

    #[test]
    fn test_distributed_verification_report() {
        let mut worker_utilization = HashMap::new();
        worker_utilization.insert("worker-0".to_string(), 0.75);
        worker_utilization.insert("worker-1".to_string(), 0.50);

        let result = DistributedVerificationResult {
            total_statutes: 10,
            successful_verifications: 8,
            failed_verifications: 2,
            worker_count: 2,
            total_time_ms: 1000,
            avg_time_per_statute_ms: 100.0,
            worker_utilization,
            results: HashMap::new(),
            retried_tasks: vec!["task-5".to_string()],
            strategy_used: LoadBalancingStrategy::RoundRobin,
        };

        let report = distributed_verification_report(&result);

        assert!(report.contains("# Distributed Verification Report"));
        assert!(report.contains("**Total Statutes**: 10"));
        assert!(report.contains("**Worker Count**: 2"));
        assert!(report.contains("Round Robin"));
        assert!(report.contains("task-5"));
    }

    #[test]
    fn test_reset_workers() {
        let config = DistributedConfig::default();
        let mut coordinator = DistributedCoordinator::new(config);

        let statutes = vec![create_test_statute("S1")];
        coordinator.verify_distributed(&statutes);

        coordinator.reset_workers();

        for worker in &coordinator.workers {
            assert_eq!(worker.assigned_tasks, 0);
            assert_eq!(worker.completed_tasks, 0);
            assert_eq!(worker.failed_tasks, 0);
            assert_eq!(worker.status, WorkerStatus::Idle);
        }
    }
}
