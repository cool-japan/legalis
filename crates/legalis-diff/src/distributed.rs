//! Computing many diffs on several machines.
//!
//! A [`DiffWorker`] runs on each machine and answers the coordinators it was
//! told to serve. A [`DistributedCoordinator`] made with
//! [`DistributedCoordinator::connected`] sends its tasks to the workers, as
//! many at a time as each [`NodeConfig`] allows, and gives a task to another
//! node when one fails. [`TaskResult::node_id`] names the node whose answer it
//! is.
//!
//! A coordinator made with [`DistributedCoordinator::new`] has no connection:
//! it computes on the processors of this machine, whatever nodes it was given,
//! and its results say [`LOCAL_NODE`].
//!
//! # Transport
//!
//! Messages go over a [`Transport`] of legalis-core that authenticates its
//! peers. Between machines that is a
//! [`TcpTransport`](legalis_core::transport::tcp::TcpTransport) with TLS;
//! [`register_nodes`] tells it the addresses and keys of the nodes. A worker
//! answers over a connection of its own, so it has to know the address of the
//! coordinator, and be able to reach it.
//!
//! ```
//! use legalis_core::transport::PeerId;
//! use legalis_core::transport::hub::{HubLimits, InProcessHub};
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_diff::distributed::{
//!     DiffTask, DiffWorker, DispatchOptions, DistributedCoordinator, NodeConfig,
//! };
//! use std::sync::Arc;
//!
//! // Two endpoints in one process; between machines, two `TcpTransport`s.
//! let hub = InProcessHub::new(HubLimits::default());
//! let coordinator = PeerId::new("coordinator")?;
//! let worker = DiffWorker::spawn(
//!     Arc::new(hub.join(PeerId::new("node-1")?)?),
//!     [coordinator.clone()],
//!     2,
//! )?;
//!
//! let node = NodeConfig {
//!     node_id: "node-1".to_string(),
//!     address: "node-1.example:7443".to_string(),
//!     max_concurrent_tasks: 2,
//!     capacity: 1,
//! };
//! let coordinator = DistributedCoordinator::connected(
//!     vec![node],
//!     Arc::new(hub.join(coordinator)?),
//!     DispatchOptions::default(),
//! )?;
//! let effect = Effect::new(EffectType::Grant, "Benefit");
//! coordinator.submit_task(DiffTask {
//!     task_id: "task".to_string(),
//!     old_statute: Statute::new("law", "Old", effect.clone()),
//!     new_statute: Statute::new("law", "New", effect),
//!     priority: 0,
//! });
//! coordinator.process_all()?;
//! assert_eq!(coordinator.get_result("task").unwrap().node_id, "node-1");
//! assert_eq!(worker.computed(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffError, DiffResult, StatuteDiff, diff};
use legalis_core::Statute;
use legalis_core::distributed::RejectedMessage;
use legalis_core::transport::Transport;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

mod dispatch;
mod wire;
mod worker;

pub use dispatch::{DispatchOptions, register_nodes};
pub use worker::DiffWorker;

use dispatch::Dispatcher;

/// The [`TaskResult::node_id`] of what was computed in this process.
pub const LOCAL_NODE: &str = "local";

/// Distributed computation node configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeConfig {
    /// Node identifier: the name under which the transport knows the node
    pub node_id: String,
    /// Node address (host:port), used by [`register_nodes`]. The host is also
    /// the name in the certificate of the node.
    pub address: String,
    /// Maximum concurrent tasks; a node with 0 gets none
    pub max_concurrent_tasks: usize,
    /// Node capacity (arbitrary units): of two nodes with free places, the one
    /// with fewer tasks for its capacity gets the next. A node with 0 gets
    /// none.
    pub capacity: usize,
}

/// Distributed diff task
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffTask {
    /// Task identifier
    pub task_id: String,
    /// Old statute
    pub old_statute: Statute,
    /// New statute
    pub new_statute: Statute,
    /// Priority level (higher = more important)
    pub priority: u32,
}

/// Task result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    /// Task identifier
    pub task_id: String,
    /// Node that computed the result, or [`LOCAL_NODE`]
    pub node_id: String,
    /// Computed diff
    pub diff: StatuteDiff,
    /// Computation time in milliseconds
    pub computation_time_ms: u64,
}

/// A task that was not computed.
struct Failure {
    error: DiffError,
    /// Whether it could be computed later: the nodes failed, not the task.
    again: bool,
}

type Outcome = Result<TaskResult, Failure>;

/// Computes diffs, on other machines if it is
/// [connected](DistributedCoordinator::connected).
pub struct DistributedCoordinator {
    /// The way to the nodes. One batch at a time uses it.
    remote: Option<Mutex<Dispatcher>>,
    task_queue: Arc<Mutex<Vec<DiffTask>>>,
    results: Arc<Mutex<HashMap<String, TaskResult>>>,
}

impl DistributedCoordinator {
    /// Creates a coordinator that computes in this process. The nodes are not
    /// contacted, as nothing says how; use [`Self::connected`] for that.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::distributed::{DistributedCoordinator, NodeConfig};
    ///
    /// let nodes = vec![
    ///     NodeConfig {
    ///         node_id: "node-1".to_string(),
    ///         address: "localhost:8001".to_string(),
    ///         max_concurrent_tasks: 4,
    ///         capacity: 100,
    ///     },
    ///     NodeConfig {
    ///         node_id: "node-2".to_string(),
    ///         address: "localhost:8002".to_string(),
    ///         max_concurrent_tasks: 4,
    ///         capacity: 100,
    ///     },
    /// ];
    ///
    /// let coordinator = DistributedCoordinator::new(nodes);
    /// ```
    pub fn new(_nodes: Vec<NodeConfig>) -> Self {
        Self {
            remote: None,
            task_queue: Arc::new(Mutex::new(Vec::new())),
            results: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates a coordinator that has its tasks computed by the
    /// [`DiffWorker`]s on these nodes. The transport must be used by this
    /// coordinator only.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a node that takes tasks,
    /// [`ServiceError::InvalidInput`] when a node id is no peer name or is
    /// there twice, or the transport does not authenticate its peers.
    pub fn connected(
        nodes: Vec<NodeConfig>,
        transport: Arc<dyn Transport>,
        options: DispatchOptions,
    ) -> ServiceResult<Self> {
        let dispatcher = Dispatcher::new(&nodes, transport, options)?;
        Ok(Self {
            remote: Some(Mutex::new(dispatcher)),
            ..Self::new(nodes)
        })
    }

    /// The messages that a connected coordinator refused since the last call,
    /// the latest 256 at most: from unauthenticated senders, unreadable, or
    /// answers to something the sender was not asked.
    #[must_use]
    pub fn take_rejections(&self) -> Vec<RejectedMessage> {
        self.remote.as_ref().map_or_else(Vec::new, |remote| {
            remote
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take_rejections()
        })
    }

    fn queue(&self) -> MutexGuard<'_, Vec<DiffTask>> {
        self.task_queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn results(&self) -> MutexGuard<'_, HashMap<String, TaskResult>> {
        self.results.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Submits a diff task to the distributed queue
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::distributed::{DistributedCoordinator, DiffTask};
    ///
    /// let coordinator = DistributedCoordinator::new(vec![]);
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let task = DiffTask {
    ///     task_id: "task-001".to_string(),
    ///     old_statute: old,
    ///     new_statute: new,
    ///     priority: 5,
    /// };
    ///
    /// coordinator.submit_task(task);
    /// ```
    pub fn submit_task(&self, task: DiffTask) {
        self.submit_batch(vec![task]);
    }

    /// Submits multiple diff tasks
    pub fn submit_batch(&self, tasks: Vec<DiffTask>) {
        let mut queue = self.queue();
        queue.extend(tasks);
        // Higher priority first, and equal ones in the order of submission.
        queue.sort_by_key(|b| std::cmp::Reverse(b.priority));
    }

    /// Computes all queued tasks: on the nodes if this coordinator is
    /// [connected](Self::connected), otherwise in this process.
    ///
    /// What was computed can be got with [`Self::get_result`] even when this
    /// returns an error.
    ///
    /// # Errors
    ///
    /// The error of the first task that cannot be computed, such as a pair of
    /// different statutes; such tasks leave the queue. Otherwise, if the nodes
    /// failed, an error that says so; the tasks they did not compute are in the
    /// queue again.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::distributed::{DistributedCoordinator, DiffTask, NodeConfig};
    ///
    /// let nodes = vec![
    ///     NodeConfig {
    ///         node_id: "node-1".to_string(),
    ///         address: "localhost:8001".to_string(),
    ///         max_concurrent_tasks: 4,
    ///         capacity: 100,
    ///     },
    /// ];
    ///
    /// let coordinator = DistributedCoordinator::new(nodes);
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let task = DiffTask {
    ///     task_id: "task-001".to_string(),
    ///     old_statute: old,
    ///     new_statute: new,
    ///     priority: 5,
    /// };
    ///
    /// coordinator.submit_task(task);
    /// coordinator.process_all().unwrap();
    /// ```
    pub fn process_all(&self) -> DiffResult<()> {
        self.process(false)
    }

    /// As [`Self::process_all`], but never computes in this process.
    ///
    /// # Errors
    ///
    /// Also an error for which [`DiffError::is_not_configured`] holds, when
    /// this coordinator is not connected.
    pub fn process_on_nodes(&self) -> DiffResult<()> {
        if self.remote.is_none() {
            let what = "a transport to the nodes (DistributedCoordinator::connected)";
            return Err(ServiceError::not_configured(what).into());
        }
        self.process(true)
    }

    fn process(&self, only_nodes: bool) -> DiffResult<()> {
        let tasks = std::mem::take(&mut *self.queue());
        let outcomes = self.compute(&tasks, only_nodes);
        let (mut unfinished, mut failed, mut unavailable) = (Vec::new(), None, None);
        for (task, outcome) in tasks.into_iter().zip(outcomes) {
            match outcome {
                Ok(result) => {
                    self.results().insert(result.task_id.clone(), result);
                }
                Err(Failure { error, again: true }) => {
                    unfinished.push(task);
                    unavailable.get_or_insert(error);
                }
                Err(Failure { error, .. }) => {
                    failed.get_or_insert(error);
                }
            }
        }
        // In front of what was submitted since.
        let mut queue = self.queue();
        unfinished.append(&mut queue);
        *queue = unfinished;
        queue.sort_by_key(|task| std::cmp::Reverse(task.priority));
        failed.or(unavailable).map_or(Ok(()), Err)
    }

    /// Computes pairs without the queue, and gives the diffs in the order of
    /// the pairs. [`Self::get_result`] and [`Self::get_statistics`] then speak
    /// of this batch only, with the ids `batch-task-0` and so on.
    pub(crate) fn process_batch(
        &self,
        pairs: &[(Statute, Statute)],
        priority: u32,
    ) -> DiffResult<Vec<StatuteDiff>> {
        let task = |(index, (old, new)): (usize, &(Statute, Statute))| DiffTask {
            task_id: format!("batch-task-{index}"),
            old_statute: old.clone(),
            new_statute: new.clone(),
            priority,
        };
        let tasks: Vec<_> = pairs.iter().enumerate().map(task).collect();
        let results = self
            .compute(&tasks, false)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|failure| failure.error)?;
        let diffs = results.iter().map(|result| result.diff.clone()).collect();
        let by_id = results.into_iter().map(|r| (r.task_id.clone(), r));
        *self.results() = by_id.collect();
        Ok(diffs)
    }

    /// The outcome of each task, in the order of the tasks.
    fn compute(&self, tasks: &[DiffTask], only_nodes: bool) -> Vec<Outcome> {
        match &self.remote {
            Some(remote) if !tasks.is_empty() => remote
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .run(tasks, only_nodes),
            _ => tasks.par_iter().map(compute_here).collect(),
        }
    }

    /// Gets the result of a specific task
    pub fn get_result(&self, task_id: &str) -> Option<TaskResult> {
        let results = self.results();
        results.get(task_id).cloned()
    }

    /// Gets all completed results
    pub fn get_all_results(&self) -> Vec<TaskResult> {
        let results = self.results();
        results.values().cloned().collect()
    }

    /// Gets the number of pending tasks
    pub fn pending_tasks(&self) -> usize {
        self.queue().len()
    }

    /// Gets the number of completed tasks
    pub fn completed_tasks(&self) -> usize {
        let results = self.results();
        results.len()
    }

    /// Clears all results
    pub fn clear_results(&self) {
        self.results().clear();
    }

    /// Gets statistics about the distributed computation
    pub fn get_statistics(&self) -> ComputationStats {
        let results = self.results();
        let queue = self.queue();

        // The times are what nodes and callers stated.
        let total_time: u128 = results
            .values()
            .map(|r| u128::from(r.computation_time_ms))
            .sum();
        let avg_time = if results.is_empty() {
            0.0
        } else {
            total_time as f64 / results.len() as f64
        };

        let mut node_counts: HashMap<String, usize> = HashMap::new();
        for result in results.values() {
            *node_counts.entry(result.node_id.clone()).or_insert(0) += 1;
        }

        ComputationStats {
            total_tasks: results.len() + queue.len(),
            completed_tasks: results.len(),
            pending_tasks: queue.len(),
            total_computation_time_ms: u64::try_from(total_time).unwrap_or(u64::MAX),
            average_computation_time_ms: avg_time,
            tasks_per_node: node_counts,
        }
    }
}

/// Statistics about distributed computation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputationStats {
    /// Total number of tasks (completed + pending)
    pub total_tasks: usize,
    /// Number of completed tasks
    pub completed_tasks: usize,
    /// Number of pending tasks
    pub pending_tasks: usize,
    /// Total computation time in milliseconds (`u64::MAX` when it is more)
    pub total_computation_time_ms: u64,
    /// Average computation time per task
    pub average_computation_time_ms: f64,
    /// Tasks processed per node
    pub tasks_per_node: HashMap<String, usize>,
}

/// Computes the diffs of many pairs on all processors of this machine. The
/// diff at each position is the one of the pair at that position.
///
/// The nodes are not contacted: they come without a transport. To have a batch
/// computed by them, see [`DistributedCoordinator::connected`].
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::distributed::{distributed_diff_batch, NodeConfig};
///
/// let nodes = vec![
///     NodeConfig {
///         node_id: "node-1".to_string(),
///         address: "localhost:8001".to_string(),
///         max_concurrent_tasks: 4,
///         capacity: 100,
///     },
/// ];
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
///
/// let pairs = vec![(old, new)];
/// let results = distributed_diff_batch(&pairs, &nodes).unwrap();
/// assert_eq!(results.len(), 1);
/// ```
pub fn distributed_diff_batch(
    statute_pairs: &[(Statute, Statute)],
    nodes: &[NodeConfig],
) -> DiffResult<Vec<StatuteDiff>> {
    DistributedCoordinator::new(nodes.to_vec()).process_batch(statute_pairs, 0)
}

/// Computes a task in this process.
fn compute_here(task: &DiffTask) -> Outcome {
    let start = std::time::Instant::now();
    match diff(&task.old_statute, &task.new_statute) {
        Ok(diff) => Ok(TaskResult {
            task_id: task.task_id.clone(),
            node_id: LOCAL_NODE.to_string(),
            diff,
            computation_time_ms: milliseconds(start),
        }),
        Err(error) => Err(Failure {
            error,
            again: false,
        }),
    }
}

fn milliseconds(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn create_test_statutes() -> (Statute, Statute) {
        let old = Statute::new(
            "test-law",
            "Old Title",
            Effect::new(EffectType::Grant, "Old benefit"),
        );
        let new = Statute::new(
            "test-law",
            "New Title",
            Effect::new(EffectType::Grant, "New benefit"),
        );
        (old, new)
    }

    #[test]
    fn statistics_of_times_that_do_not_fit_into_a_sum() {
        let coordinator = DistributedCoordinator::new(create_test_nodes());
        let (old, new) = create_test_statutes();
        for id in ["1", "2"] {
            let result = TaskResult {
                task_id: id.to_string(),
                node_id: "node-1".to_string(),
                diff: crate::diff(&old, &new).expect("same id"),
                computation_time_ms: u64::MAX,
            };
            coordinator.results().insert(id.to_string(), result);
        }
        let found = coordinator.get_statistics();
        assert_eq!(found.total_computation_time_ms, u64::MAX);
        assert_eq!(found.average_computation_time_ms, u64::MAX as f64);
    }

    fn create_test_nodes() -> Vec<NodeConfig> {
        vec![
            NodeConfig {
                node_id: "node-1".to_string(),
                address: "localhost:8001".to_string(),
                max_concurrent_tasks: 4,
                capacity: 100,
            },
            NodeConfig {
                node_id: "node-2".to_string(),
                address: "localhost:8002".to_string(),
                max_concurrent_tasks: 4,
                capacity: 100,
            },
        ]
    }

    #[test]
    fn test_coordinator_creation() {
        let nodes = create_test_nodes();
        let coordinator = DistributedCoordinator::new(nodes);
        assert_eq!(coordinator.pending_tasks(), 0);
        assert_eq!(coordinator.completed_tasks(), 0);
    }

    #[test]
    fn test_submit_task() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let task = DiffTask {
            task_id: "task-001".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 5,
        };

        coordinator.submit_task(task);
        assert_eq!(coordinator.pending_tasks(), 1);
    }

    #[test]
    fn test_submit_batch() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let tasks = vec![
            DiffTask {
                task_id: "task-001".to_string(),
                old_statute: old.clone(),
                new_statute: new.clone(),
                priority: 5,
            },
            DiffTask {
                task_id: "task-002".to_string(),
                old_statute: old,
                new_statute: new,
                priority: 3,
            },
        ];

        coordinator.submit_batch(tasks);
        assert_eq!(coordinator.pending_tasks(), 2);
    }

    #[test]
    fn test_process_all() {
        let nodes = create_test_nodes();
        let coordinator = DistributedCoordinator::new(nodes);
        let (old, new) = create_test_statutes();

        let task = DiffTask {
            task_id: "task-001".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 5,
        };

        coordinator.submit_task(task);
        coordinator.process_all().unwrap();

        assert_eq!(coordinator.pending_tasks(), 0);
        assert_eq!(coordinator.completed_tasks(), 1);
    }

    #[test]
    fn test_get_result() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let task = DiffTask {
            task_id: "task-001".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 5,
        };

        coordinator.submit_task(task);
        coordinator.process_all().unwrap();

        let result = coordinator.get_result("task-001");
        assert!(result.is_some());

        let task_result = result.unwrap();
        assert_eq!(task_result.task_id, "task-001");
    }

    #[test]
    fn test_get_all_results() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let tasks = vec![
            DiffTask {
                task_id: "task-001".to_string(),
                old_statute: old.clone(),
                new_statute: new.clone(),
                priority: 5,
            },
            DiffTask {
                task_id: "task-002".to_string(),
                old_statute: old,
                new_statute: new,
                priority: 3,
            },
        ];

        coordinator.submit_batch(tasks);
        coordinator.process_all().unwrap();

        let results = coordinator.get_all_results();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_statistics() {
        let nodes = create_test_nodes();
        let coordinator = DistributedCoordinator::new(nodes);
        let (old, new) = create_test_statutes();

        let task = DiffTask {
            task_id: "task-001".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 5,
        };

        coordinator.submit_task(task);
        coordinator.process_all().unwrap();

        let stats = coordinator.get_statistics();
        assert_eq!(stats.completed_tasks, 1);
        assert_eq!(stats.pending_tasks, 0);
        assert_eq!(stats.total_tasks, 1);
    }

    #[test]
    fn test_distributed_batch() {
        let nodes = create_test_nodes();
        let (old1, new1) = create_test_statutes();
        let (old2, new2) = create_test_statutes();

        let pairs = vec![(old1, new1), (old2, new2)];
        let results = distributed_diff_batch(&pairs, &nodes).unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_priority_ordering() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let low_priority = DiffTask {
            task_id: "low".to_string(),
            old_statute: old.clone(),
            new_statute: new.clone(),
            priority: 1,
        };

        let high_priority = DiffTask {
            task_id: "high".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 10,
        };

        coordinator.submit_task(low_priority);
        coordinator.submit_task(high_priority);

        // Queue should be sorted by priority
        let queue = coordinator.queue();
        assert_eq!(queue[0].task_id, "high");
        assert_eq!(queue[1].task_id, "low");
    }

    #[test]
    fn test_clear_results() {
        let coordinator = DistributedCoordinator::new(vec![]);
        let (old, new) = create_test_statutes();

        let task = DiffTask {
            task_id: "task-001".to_string(),
            old_statute: old,
            new_statute: new,
            priority: 5,
        };

        coordinator.submit_task(task);
        coordinator.process_all().unwrap();
        assert_eq!(coordinator.completed_tasks(), 1);

        coordinator.clear_results();
        assert_eq!(coordinator.completed_tasks(), 0);
    }
}
