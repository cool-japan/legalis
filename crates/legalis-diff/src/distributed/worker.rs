//! The side that computes.

use super::milliseconds;
use super::wire::{Answer, Computed, Request, request_of};
use crate::diff;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_core::distributed::RejectedMessage;
use legalis_core::transport::{PeerId, Transport, TransportError};
use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a worker looks whether it was asked to stop.
const POLL: Duration = Duration::from_millis(20);

/// Refused messages that are remembered; older ones are forgotten.
const MAX_REJECTIONS: usize = 256;

/// The messages that were refused.
#[derive(Default)]
pub(super) struct Rejections(Mutex<VecDeque<RejectedMessage>>);

impl Rejections {
    pub(super) fn record(&self, from: &PeerId, reason: impl Into<String>) {
        let mut rejected = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if rejected.len() >= MAX_REJECTIONS {
            rejected.pop_front();
        }
        rejected.push_back(RejectedMessage {
            from: from.as_str().to_string(),
            reason: reason.into(),
        });
    }

    pub(super) fn take(&self) -> Vec<RejectedMessage> {
        let mut rejected = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        rejected.drain(..).collect()
    }
}

/// Computes diffs for coordinators on other machines, on threads of its own,
/// until it is stopped or dropped.
///
/// It serves only the coordinators it was given, by the names that the
/// transport authenticated. Whatever else arrives gets no answer and is
/// remembered ([`Self::take_rejections`]). When twice as many tasks wait as it
/// has threads, it turns further ones away, and the coordinator tries again.
pub struct DiffWorker {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    shared: Arc<Shared>,
}

struct Shared {
    transport: Arc<dyn Transport>,
    computed: AtomicU64,
    rejections: Rejections,
}

/// A request and who sent it.
type Job = (PeerId, Vec<u8>);

impl DiffWorker {
    /// Starts to serve these coordinators with this many threads, at least
    /// one. The transport must be used by this worker only.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the transport does not authenticate
    /// its peers, [`ServiceError::Internal`] when a thread cannot start.
    pub fn spawn(
        transport: Arc<dyn Transport>,
        coordinators: impl IntoIterator<Item = PeerId>,
        threads: usize,
    ) -> ServiceResult<Self> {
        if !transport.authenticates_peers() {
            return Err(ServiceError::invalid(
                "the transport does not authenticate its peers, so a worker could not tell its \
                 coordinators from anybody else",
            ));
        }
        let coordinators: BTreeSet<_> = coordinators.into_iter().collect();
        let threads = threads.max(1);
        let shared = Arc::new(Shared {
            transport,
            computed: AtomicU64::new(0),
            rejections: Rejections::default(),
        });
        let mut worker = Self {
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            shared: Arc::clone(&shared),
        };
        // Made after the worker, so that it is dropped before it when a thread
        // cannot start: the others wait for the end of this channel.
        let (sender, receiver) = sync_channel::<Job>(threads.saturating_mul(2));
        let receiver = Arc::new(Mutex::new(receiver));
        for _ in 0..threads {
            let (shared, receiver) = (Arc::clone(&shared), Arc::clone(&receiver));
            worker.start(move || shared.compute(&receiver))?;
        }
        let stop = Arc::clone(&worker.stop);
        worker.start(move || shared.receive(&coordinators, &sender, &stop))?;
        Ok(worker)
    }

    /// If this fails, the caller drops the worker, which ends the others.
    fn start(&mut self, run: impl FnOnce() + Send + 'static) -> ServiceResult<()> {
        let thread = std::thread::Builder::new()
            .name("legalis-diff-worker".to_string())
            .spawn(run)
            .map_err(|err| ServiceError::Internal(format!("a worker thread: {err}")))?;
        self.threads.push(thread);
        Ok(())
    }

    /// How many diffs it has computed.
    #[must_use]
    pub fn computed(&self) -> u64 {
        self.shared.computed.load(Ordering::Relaxed)
    }

    /// The messages it refused since the last call, the latest 256 at most.
    #[must_use]
    pub fn take_rejections(&self) -> Vec<RejectedMessage> {
        self.shared.rejections.take()
    }

    /// Finishes the tasks it has and ends.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for DiffWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            // A thread that panicked has ended as well.
            let _ = thread.join();
        }
    }
}

impl Shared {
    /// Takes requests from the transport. When this returns, the sender of the
    /// jobs is dropped, which ends the threads that compute.
    fn receive(&self, served: &BTreeSet<PeerId>, jobs: &SyncSender<Job>, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            let envelope = match self.transport.recv_timeout(POLL) {
                Ok(envelope) => envelope,
                Err(TransportError::Timeout) => continue,
                Err(_) => return,
            };
            let sender = match envelope.authenticated_sender() {
                Some(sender) if served.contains(sender) => sender.clone(),
                Some(sender) => {
                    self.rejections
                        .record(sender, "not a coordinator of this worker");
                    continue;
                }
                None => {
                    self.rejections
                        .record(envelope.claimed_sender(), "an unauthenticated sender");
                    continue;
                }
            };
            if let Err(TrySendError::Full((sender, request))) =
                jobs.try_send((sender, envelope.into_payload()))
            {
                match request_of(&request) {
                    Ok(request) => self.answer(&sender, request, Computed::Busy),
                    Err(reason) => self.rejections.record(&sender, reason),
                }
            }
        }
    }

    fn compute(&self, jobs: &Mutex<Receiver<Job>>) {
        loop {
            let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
            let Ok((sender, bytes)) = job else {
                return;
            };
            let request = match request_of(&bytes) {
                Ok(request) => request,
                Err(reason) => {
                    self.rejections.record(&sender, reason);
                    continue;
                }
            };
            let start = Instant::now();
            let computed = serde_json::from_slice::<Request<'_>>(&bytes)
                .map_err(|err| format!("the task cannot be read: {err}"))
                .and_then(|task| diff(&task.old, &task.new).map_err(|err| err.to_string()));
            let outcome = match computed {
                Ok(diff) => {
                    self.computed.fetch_add(1, Ordering::Relaxed);
                    Computed::Diff {
                        diff: Box::new(diff),
                        milliseconds: milliseconds(start),
                    }
                }
                Err(reason) => Computed::Refused { reason },
            };
            self.answer(&sender, request, outcome);
        }
    }

    /// Sends an answer. If it does not arrive, the coordinator sees that by the
    /// clock and has the task computed again.
    fn answer(&self, to: &PeerId, request: String, outcome: Computed) {
        let send = |outcome| {
            let payload = Answer::encode(request.clone(), outcome)
                .map_err(|reason| format!("the answer cannot be written: {reason}"))?;
            match self.transport.send(to, &payload) {
                Err(err @ TransportError::PayloadTooLarge { .. }) => {
                    Err(format!("the answer does not fit into a message: {err}"))
                }
                _ => Ok(()),
            }
        };
        if let Err(reason) = send(outcome) {
            let _ = send(Computed::Refused { reason });
        }
    }
}
