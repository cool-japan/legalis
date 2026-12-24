//! The worker thread: one per check, with a large stack, owned data in and
//! out, a caller-side timeout, and a slot reserved on a
//! [`WorkerGauge`] before the thread is started (see [`crate::gauge`]).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use super::accept::{Budget, check_here};
use super::report::{CheckError, CheckReport, Expected, Undecided};
use crate::gauge::Busy;
pub use crate::gauge::WorkerGauge;

/// What a worker needs, all owned.
pub(crate) struct Job {
    pub(crate) source: String,
    pub(crate) expected: Expected,
    pub(crate) budget: Budget,
    pub(crate) stack_bytes: usize,
    pub(crate) timeout: Duration,
    pub(crate) max_abandoned: usize,
    pub(crate) max_workers: usize,
    pub(crate) gauge: Arc<WorkerGauge>,
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the worker panicked".to_string())
}

/// Runs `job` on a worker thread and waits for it at most `job.timeout`
/// (the one timed wait of the check). The slot of the worker is reserved
/// on the gauge first: while [`super::CheckOptions::with_max_abandoned`]
/// workers are abandoned no worker starts, and while
/// [`super::CheckOptions::with_max_workers`] workers are live the check
/// waits for a slot at most `job.timeout`.
pub(crate) fn run(job: Job) -> Result<CheckReport, CheckError> {
    let (ticket, watch) = match job
        .gauge
        .reserve(job.max_workers, job.max_abandoned, job.timeout)
    {
        Ok(slot) => slot,
        Err(Busy::Abandoned { abandoned, limit }) => {
            return Ok(CheckReport::undecided(
                &job.expected,
                &Undecided::TooManyAbandonedWorkers { abandoned, limit },
            ));
        }
        Err(Busy::Workers { live, limit }) => {
            return Ok(CheckReport::undecided(
                &job.expected,
                &Undecided::TooManyWorkers { live, limit },
            ));
        }
    };
    let (tx, rx) = mpsc::channel();
    let expected = job.expected.clone();
    let timeout: Duration = job.timeout;
    let Job {
        source,
        expected: worker_expected,
        budget,
        stack_bytes,
        ..
    } = job;
    let spawned = std::thread::Builder::new()
        .name("legalis-formal-lean".to_string())
        .stack_size(stack_bytes)
        .spawn(move || {
            // Gives the slot back however the worker ends.
            let _ticket = ticket;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check_here(&source, &worker_expected, budget)
            }));
            let answer = match result {
                Ok(answer) => answer,
                Err(payload) => Ok(CheckReport::undecided(
                    &worker_expected,
                    &Undecided::WorkerLost(panic_text(payload.as_ref())),
                )),
            };
            // The caller may have given up; then nobody listens.
            let _ = tx.send(answer);
        });
    // A thread that could not be started dropped its ticket: the slot is
    // free again.
    if let Err(e) = spawned {
        return Err(CheckError::Spawn(e.to_string()));
    }
    match rx.recv_timeout(timeout) {
        Ok(answer) => answer,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if !watch.abandon() {
                // It finished between the timeout and the mark.
                return rx.try_recv().unwrap_or_else(|_| {
                    Ok(CheckReport::undecided(
                        &expected,
                        &Undecided::WorkerLost("no answer".to_string()),
                    ))
                });
            }
            Ok(CheckReport::undecided(&expected, &Undecided::Timeout))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(CheckReport::undecided(
            &expected,
            &Undecided::WorkerLost("the worker ended without an answer".to_string()),
        )),
    }
}
