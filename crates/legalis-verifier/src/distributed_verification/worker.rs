//! Workers and the execution of verification jobs on them.
//!
//! A *worker* is anything that can verify one statute: [`LocalWorker`] runs
//! the crate's own checks in-process; a test (or an integration that talks to
//! a remote node) supplies its own [`VerificationWorker`]. The coordinator
//! runs one thread per worker lane; every attempt of a job runs on its own
//! thread so that a worker that does not answer within the configured timeout
//! can be abandoned (its thread finishes in the background and its answer is
//! dropped).

use crate::{Statute, StatuteVerifier, VerificationResult};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Why a worker did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkerFailure {
    /// The worker failed in a way that may not repeat (a lost connection, a
    /// timeout, a crash); the job is retried.
    Transient {
        /// What happened.
        reason: String,
    },
    /// The worker cannot do this job; retrying will not help.
    Fatal {
        /// What happened.
        reason: String,
    },
}

impl WorkerFailure {
    /// A transient failure.
    #[must_use]
    pub fn transient(reason: impl Into<String>) -> Self {
        Self::Transient {
            reason: reason.into(),
        }
    }

    /// A failure that retrying cannot fix.
    #[must_use]
    pub fn fatal(reason: impl Into<String>) -> Self {
        Self::Fatal {
            reason: reason.into(),
        }
    }

    /// The reason.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::Transient { reason } | Self::Fatal { reason } => reason,
        }
    }

    /// Whether the job should be tried again (transient failures only).
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Transient { .. })
    }
}

/// Something that verifies one statute at a time.
pub trait VerificationWorker: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Verify one statute. `attempt` counts from 0 for the first try of this
    /// job on this worker.
    ///
    /// # Errors
    ///
    /// A [`WorkerFailure`] when the worker produced no result.
    fn verify(
        &self,
        worker_id: &str,
        statute: &Statute,
        attempt: usize,
    ) -> Result<VerificationResult, WorkerFailure>;
}

/// The in-process worker: the per-statute checks of [`StatuteVerifier`].
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalWorker;

impl VerificationWorker for LocalWorker {
    fn verify(
        &self,
        _worker_id: &str,
        statute: &Statute,
        _attempt: usize,
    ) -> Result<VerificationResult, WorkerFailure> {
        Ok(StatuteVerifier::default().verify(std::slice::from_ref(statute)))
    }
}

/// One unit of work: verify statute `task` on lane `lane`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Job {
    pub(super) task: usize,
    pub(super) lane: usize,
}

/// What happened to one job.
#[derive(Debug)]
pub(super) struct JobOutcome {
    pub(super) job: Job,
    pub(super) result: Result<VerificationResult, WorkerFailure>,
    pub(super) retries: usize,
    pub(super) elapsed_ms: u64,
}

fn attempt_once(
    worker: &Arc<dyn VerificationWorker>,
    worker_id: &str,
    statute: &Arc<Statute>,
    attempt: usize,
    timeout: Option<Duration>,
) -> Result<VerificationResult, WorkerFailure> {
    let (tx, rx) = mpsc::channel();
    let worker = Arc::clone(worker);
    let statute = Arc::clone(statute);
    let id = worker_id.to_string();
    let spawned = std::thread::Builder::new().spawn(move || {
        // The receiver may have given up; the answer is then dropped.
        let _ = tx.send(worker.verify(&id, &statute, attempt));
    });
    if let Err(error) = spawned {
        return Err(WorkerFailure::transient(format!(
            "could not start a worker thread: {error}"
        )));
    }
    let received = match timeout {
        Some(limit) => rx.recv_timeout(limit),
        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    match received {
        Ok(answer) => answer,
        Err(RecvTimeoutError::Timeout) => Err(WorkerFailure::transient(format!(
            "no answer within {} ms",
            timeout.map_or(0, |d| d.as_millis())
        ))),
        Err(RecvTimeoutError::Disconnected) => {
            Err(WorkerFailure::transient("the worker panicked".to_string()))
        }
    }
}

fn run_job(
    worker: &Arc<dyn VerificationWorker>,
    worker_id: &str,
    statute: &Arc<Statute>,
    max_retries: usize,
    timeout: Option<Duration>,
) -> (Result<VerificationResult, WorkerFailure>, usize, u64) {
    let start = Instant::now();
    let mut retries = 0usize;
    let result = loop {
        match attempt_once(worker, worker_id, statute, retries, timeout) {
            Err(failure) if super::should_retry(&failure) && retries < max_retries => {
                retries += 1;
            }
            other => break other,
        }
    };
    let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    (result, retries, elapsed)
}

/// Run every lane on its own thread; the jobs of one lane run one after the
/// other.
pub(super) fn run_lanes(
    worker: &Arc<dyn VerificationWorker>,
    worker_ids: &[String],
    lanes: &[Vec<Job>],
    statutes: &[Arc<Statute>],
    max_retries: usize,
    timeout: Option<Duration>,
) -> Vec<JobOutcome> {
    let mut outcomes = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = lanes
            .iter()
            .enumerate()
            .map(|(lane, jobs)| {
                let id = worker_ids.get(lane).cloned().unwrap_or_default();
                scope.spawn(move || {
                    jobs.iter()
                        .map(|job| {
                            let (result, retries, elapsed_ms) = match statutes.get(job.task) {
                                Some(statute) => {
                                    run_job(worker, &id, statute, max_retries, timeout)
                                }
                                None => (Err(WorkerFailure::fatal("no such statute")), 0, 0),
                            };
                            JobOutcome {
                                job: *job,
                                result,
                                retries,
                                elapsed_ms,
                            }
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for (handle, jobs) in handles.into_iter().zip(lanes) {
            match handle.join() {
                Ok(done) => outcomes.extend(done),
                Err(_) => outcomes.extend(jobs.iter().map(|job| JobOutcome {
                    job: *job,
                    result: Err(WorkerFailure::fatal("the worker lane panicked")),
                    retries: 0,
                    elapsed_ms: 0,
                })),
            }
        }
    });
    outcomes
}
