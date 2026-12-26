//! The side that hands out the tasks.

use super::wire::{Answer, Computed, Request};
use super::worker::Rejections;
use super::{DiffTask, Failure, NodeConfig, Outcome, TaskResult, compute_here};
use crate::DiffError;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::distributed::RejectedMessage;
use legalis_core::transport::tcp::{PeerAddress, TcpTransport};
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use legalis_crypto::sign::PublicKey;
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// A node that failed this often in one batch, without a success in between,
/// gets no more tasks of it.
const MAX_STRIKES: u32 = 2;

/// How long a node that turned a task away is left alone.
const PAUSE: Duration = Duration::from_millis(50);

/// How a connected coordinator deals with failing nodes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DispatchOptions {
    /// How long to wait for the answer to one task (default 60 seconds).
    pub task_timeout: Duration,
    /// How many times a task is handed out before it counts as failed (default
    /// 3, at least 1), to another node each time where there is one. A diff has
    /// no side effects, so it does no harm if two nodes compute it.
    pub attempts: u32,
    /// Whether to compute in this process what the nodes did not (default no).
    /// Such results say [`LOCAL_NODE`](super::LOCAL_NODE).
    pub local_fallback: bool,
}

impl Default for DispatchOptions {
    fn default() -> Self {
        Self {
            task_timeout: Duration::from_secs(60),
            attempts: 3,
            local_fallback: false,
        }
    }
}

/// Makes the nodes known to a transport made with
/// [`TcpTransport::bind_tls`] and
/// [`PeerAuthentication::signed`](legalis_core::transport::PeerAuthentication::signed):
/// each under its id, at its address, with the key it signs with.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when an id is no peer name, an address is not
/// `host:port`, or the transport is of another kind;
/// [`ServiceError::Unavailable`] when a host name cannot be resolved.
pub fn register_nodes(
    transport: &TcpTransport,
    nodes: &[(NodeConfig, PublicKey)],
) -> ServiceResult<()> {
    for (node, key) in nodes {
        let address = &node.address;
        let (host, _port) = address
            .rsplit_once(':')
            .ok_or_else(|| ServiceError::invalid(format!("{address:?} is not host:port")))?;
        let socket = address
            .to_socket_addrs()
            .map_err(|err| ServiceError::Unavailable(format!("the address {address:?}: {err}")))?
            .next()
            .ok_or_else(|| ServiceError::Unavailable(format!("{address:?} has no address")))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        transport
            .add_signed_peer(
                peer(&node.node_id)?,
                PeerAddress::tls(socket, host),
                key.clone(),
            )
            .map_err(|err| ServiceError::invalid(err.to_string()))?;
    }
    Ok(())
}

fn peer(node_id: &str) -> ServiceResult<PeerId> {
    PeerId::new(node_id).map_err(|err| ServiceError::invalid(err.to_string()))
}

#[derive(Clone)]
struct Node {
    peer: PeerId,
    places: usize,
    capacity: usize,
}

/// The way to the nodes.
pub(super) struct Dispatcher {
    transport: Arc<dyn Transport>,
    nodes: Vec<Node>,
    options: DispatchOptions,
    rejections: Rejections,
}

/// What is known of a node during a batch.
#[derive(Clone, Default)]
struct Load {
    running: usize,
    given: usize,
    strikes: u32,
    paused_until: Option<Instant>,
}

/// A task that is with a node.
struct Running {
    task: usize,
    node: usize,
    since: Instant,
    deadline: Instant,
}

/// A batch on its way.
struct Batch<'a> {
    dispatcher: &'a Dispatcher,
    tasks: &'a [DiffTask],
    waiting: VecDeque<usize>,
    running: HashMap<String, Running>,
    loads: Vec<Load>,
    /// For each task, the nodes that failed at it, one entry for each time.
    failed_at: Vec<Vec<usize>>,
    outcomes: Vec<Option<Outcome>>,
    /// Why a node failed last.
    last_failure: String,
    last_progress: Instant,
}

impl Dispatcher {
    pub(super) fn new(
        nodes: &[NodeConfig],
        transport: Arc<dyn Transport>,
        options: DispatchOptions,
    ) -> ServiceResult<Self> {
        if !transport.authenticates_peers() {
            return Err(ServiceError::invalid(
                "the transport does not authenticate its peers, so no answer could be trusted",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut usable = Vec::new();
        for node in nodes {
            let peer = peer(&node.node_id)?;
            if !seen.insert(peer.clone()) {
                return Err(ServiceError::invalid(format!(
                    "there are two nodes {:?}",
                    node.node_id
                )));
            }
            if node.max_concurrent_tasks > 0 && node.capacity > 0 {
                usable.push(Node {
                    peer,
                    places: node.max_concurrent_tasks,
                    capacity: node.capacity,
                });
            }
        }
        if usable.is_empty() {
            return Err(ServiceError::not_configured("a node that takes tasks"));
        }
        Ok(Self {
            transport,
            nodes: usable,
            options,
            rejections: Rejections::default(),
        })
    }

    pub(super) fn take_rejections(&self) -> Vec<RejectedMessage> {
        self.rejections.take()
    }

    /// Has the tasks computed. The outcomes are in the order of the tasks.
    pub(super) fn run(&self, tasks: &[DiffTask], only_nodes: bool) -> Vec<Outcome> {
        let outcomes = Batch {
            dispatcher: self,
            tasks,
            waiting: (0..tasks.len()).collect(),
            running: HashMap::new(),
            loads: vec![Load::default(); self.nodes.len()],
            failed_at: vec![Vec::new(); tasks.len()],
            outcomes: tasks.iter().map(|_| None).collect(),
            last_failure: "no node answered".to_string(),
            last_progress: Instant::now(),
        }
        .run();
        if only_nodes || !self.options.local_fallback {
            return outcomes;
        }
        tasks
            .par_iter()
            .zip(outcomes)
            .map(|(task, outcome)| match outcome {
                Err(_) => compute_here(task),
                computed => computed,
            })
            .collect()
    }
}

impl Batch<'_> {
    fn run(mut self) -> Vec<Outcome> {
        loop {
            self.hand_out();
            if self.waiting.is_empty() && self.running.is_empty() {
                break;
            }
            let now = Instant::now();
            let stuck = self.running.is_empty()
                && now.duration_since(self.last_progress) > self.dispatcher.options.task_timeout;
            if self.usable().next().is_none() || stuck {
                break;
            }
            let next = self
                .running
                .values()
                .map(|running| running.deadline)
                .chain(self.loads.iter().filter_map(|load| load.paused_until))
                .min()
                .map_or(PAUSE, |next| next.saturating_duration_since(now));
            // Zero would make some transports wait for ever.
            let next = next.max(Duration::from_millis(1));
            match self.dispatcher.transport.recv_timeout(next) {
                Ok(envelope) => self.received(&envelope),
                Err(TransportError::Timeout) => {}
                Err(err) => {
                    self.last_failure = err.to_string();
                    break;
                }
            }
            self.look_at_the_clock();
        }
        let failure = self.last_failure;
        self.outcomes
            .into_iter()
            .map(|outcome| {
                outcome.unwrap_or_else(|| {
                    let what = format!("no node computed the diff; last failure: {failure}");
                    Err(Failure {
                        error: ServiceError::Unavailable(what).into(),
                        again: true,
                    })
                })
            })
            .collect()
    }

    fn usable(&self) -> impl Iterator<Item = usize> {
        (0..self.loads.len()).filter(|&node| self.loads[node].strikes < MAX_STRIKES)
    }

    /// The node that gets this task next: not one that failed at it as long as
    /// there are others, and the one with the fewest tasks for its capacity.
    fn node_for(&self, task: usize) -> Option<usize> {
        let failed = |node: &usize| self.failed_at[task].contains(node);
        let all_failed = self.usable().all(|node| failed(&node));
        self.usable()
            .filter(|node| all_failed || !failed(node))
            .filter(|&node| {
                let load = &self.loads[node];
                load.running < self.dispatcher.nodes[node].places && load.paused_until.is_none()
            })
            .min_by(|&a, &b| {
                let weight = |node: usize, other: usize| {
                    let tasks = self.loads[node].running as u128 + 1;
                    tasks * self.dispatcher.nodes[other].capacity as u128
                };
                let given = |node: usize| self.loads[node].given;
                weight(a, b)
                    .cmp(&weight(b, a))
                    .then(given(a).cmp(&given(b)))
            })
    }

    fn hand_out(&mut self) {
        let mut later = VecDeque::new();
        while let Some(task) = self.waiting.pop_front() {
            match self.node_for(task) {
                Some(node) => self.send(task, node),
                None => later.push_back(task),
            }
            if self.is_full() {
                break;
            }
        }
        later.append(&mut self.waiting);
        self.waiting = later;
    }

    /// Whether no node has a free place.
    fn is_full(&self) -> bool {
        self.usable().all(|node| {
            let load = &self.loads[node];
            load.running >= self.dispatcher.nodes[node].places || load.paused_until.is_some()
        })
    }

    fn send(&mut self, task: usize, node: usize) {
        let DiffTask {
            old_statute: old,
            new_statute: new,
            ..
        } = &self.tasks[task];
        if old.id != new.id {
            let error = DiffError::IdMismatch(old.id.clone(), new.id.clone());
            return self.refuse(task, error);
        }
        let request = Uuid::new_v4().to_string();
        let payload = match Request::encode(&request, old, new) {
            Ok(payload) => payload,
            Err(reason) => return self.refuse(task, DiffError::SerializationError(reason)),
        };
        let to = &self.dispatcher.nodes[node].peer;
        match self.dispatcher.transport.send(to, &payload) {
            // Where it is not known whether the task arrived, it is handed out
            // again as well: computing it twice does no harm.
            Ok(()) => {
                let load = &mut self.loads[node];
                load.running += 1;
                load.given += 1;
                let since = Instant::now();
                let running = Running {
                    task,
                    node,
                    since,
                    deadline: since + self.dispatcher.options.task_timeout,
                };
                self.running.insert(request, running);
            }
            Err(err @ TransportError::PayloadTooLarge { .. }) => {
                let reason = format!("the pair does not fit into a message: {err}");
                self.refuse(task, DiffError::SerializationError(reason));
            }
            Err(TransportError::InboxFull { .. }) => self.busy(task, node),
            Err(err) => self.failed(task, node, err.to_string()),
        }
    }

    fn refuse(&mut self, task: usize, error: DiffError) {
        self.outcomes[task] = Some(Err(Failure {
            error,
            again: false,
        }));
    }

    fn busy(&mut self, task: usize, node: usize) {
        self.loads[node].paused_until = Some(Instant::now() + PAUSE);
        self.waiting.push_front(task);
    }

    /// Counts a failure of a node at a task, and has the task handed out again
    /// if it may be.
    fn failed(&mut self, task: usize, node: usize, reason: String) {
        self.last_failure = format!("{}: {reason}", self.dispatcher.nodes[node].peer);
        self.loads[node].strikes += 1;
        self.failed_at[task].push(node);
        if self.failed_at[task].len() < self.dispatcher.options.attempts.max(1) as usize {
            self.waiting.push_front(task);
        }
    }

    fn received(&mut self, envelope: &Envelope) {
        let reject = |reason: String| {
            let from = envelope.claimed_sender();
            self.dispatcher.rejections.record(from, reason);
        };
        let Some(sender) = envelope.authenticated_sender() else {
            return reject("an unauthenticated sender".to_string());
        };
        let answer = match Answer::decode(envelope.payload()) {
            Ok(answer) => answer,
            Err(reason) => return reject(format!("not an answer: {reason}")),
        };
        // Only the node that was asked can answer.
        let asked = self
            .running
            .get(&answer.request)
            .filter(|running| self.dispatcher.nodes[running.node].peer == *sender);
        let Some(&Running {
            task, node, since, ..
        }) = asked
        else {
            return reject("an answer to nothing that this node was asked".to_string());
        };
        let asked = &self.tasks[task];
        if let Computed::Diff { diff, .. } = &answer.outcome
            && diff.statute_id != asked.old_statute.id
        {
            return reject("the diff of another statute".to_string());
        }
        self.running.remove(&answer.request);
        self.loads[node].running -= 1;
        match answer.outcome {
            Computed::Diff { diff, milliseconds } => {
                self.last_progress = Instant::now();
                self.loads[node].strikes = 0;
                // The node cannot have computed for longer than it was asked.
                let waited = since.elapsed().as_millis().saturating_add(1);
                let milliseconds = milliseconds.min(u64::try_from(waited).unwrap_or(u64::MAX));
                self.outcomes[task] = Some(Ok(TaskResult {
                    task_id: asked.task_id.clone(),
                    node_id: sender.as_str().to_string(),
                    diff: *diff,
                    computation_time_ms: milliseconds,
                }));
            }
            Computed::Busy => self.busy(task, node),
            Computed::Refused { reason } => {
                let reason = format!("{sender} refused the task: {reason}");
                self.refuse(task, DiffError::InvalidComparison(reason));
            }
        }
    }

    fn look_at_the_clock(&mut self) {
        let now = Instant::now();
        for load in &mut self.loads {
            load.paused_until = load.paused_until.filter(|until| *until > now);
        }
        let late: Vec<_> = self
            .running
            .extract_if(|_, running| running.deadline <= now)
            .collect();
        for (_, Running { task, node, .. }) in late {
            self.loads[node].running -= 1;
            self.failed(task, node, "no answer in time".to_string());
        }
    }
}

#[cfg(test)]
mod tests;
