//! Counts worker threads: the bound on the threads of the kernel checks
//! and of the solver calls.
//!
//! A check or a solver call runs on a worker thread with a large stack.
//! A worker cannot be killed: when its caller stops waiting, the worker is
//! *abandoned* and runs on until it ends by itself. A [`WorkerGauge`]
//! counts the *live* workers (running or abandoned) and the abandoned ones,
//! and a worker is started only after a slot was reserved on the gauge,
//! under one lock, before the thread exists. So, however many callers
//! start work at the same moment:
//!
//! * at most `max_workers` live workers exist at any time (a caller that
//!   finds every slot taken by running workers waits for one, at most its
//!   own time limit, and then answers "unknown"), so at most `max_workers`
//!   are ever abandoned;
//! * while `max_abandoned` workers are abandoned, no new worker starts
//!   (the caller answers "unknown" at once). Workers that were already
//!   running can still be abandoned after that, up to `max_workers`.
//!
//! The gauge is released by the worker itself when it ends, also when it
//! unwinds, and by a thread that could not be started.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Debug, Default)]
struct Counts {
    live: usize,
    abandoned: usize,
}

/// Counts the live and the abandoned workers of checks or solver calls.
///
/// Kernel checks share [`WorkerGauge::global`] unless they are given
/// another gauge (`lean::CheckOptions::with_gauge`); solver calls share a
/// process-wide gauge of their own unless an engine is given another one
/// (`smt::SmtEngine::with_gauge`).
///
/// ```
/// # #[cfg(feature = "lean")]
/// # use legalis_formal::lean::WorkerGauge;
/// # #[cfg(all(feature = "smt", not(feature = "lean")))]
/// # use legalis_formal::smt::WorkerGauge;
/// let gauge = WorkerGauge::new();
/// assert_eq!(gauge.abandoned(), 0);
/// assert_eq!(gauge.live(), 0);
/// ```
#[derive(Debug, Default)]
pub struct WorkerGauge {
    counts: Mutex<Counts>,
    freed: Condvar,
}

/// Why no slot was reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Busy {
    /// `abandoned` workers are abandoned, the limit is `limit`.
    Abandoned { abandoned: usize, limit: usize },
    /// `live` workers are live, the limit is `limit`; none ended in time.
    Workers { live: usize, limit: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Abandoned,
    Done,
}

/// The worker's side of a slot: gives it back when dropped.
pub(crate) struct Ticket {
    gauge: Arc<WorkerGauge>,
    state: Arc<Mutex<State>>,
}

/// The caller's side of a slot: marks the worker abandoned.
pub(crate) struct Watch {
    gauge: Arc<WorkerGauge>,
    state: Arc<Mutex<State>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means a thread panicked while holding it; the
    // counts are still consistent (every change is one statement).
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WorkerGauge {
    /// A gauge of its own, at zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The gauge every kernel check uses unless told otherwise.
    #[must_use]
    pub fn global() -> Arc<Self> {
        static GLOBAL: std::sync::OnceLock<Arc<WorkerGauge>> = std::sync::OnceLock::new();
        Arc::clone(GLOBAL.get_or_init(|| Arc::new(WorkerGauge::new())))
    }

    /// How many abandoned workers are still running.
    #[must_use]
    pub fn abandoned(&self) -> usize {
        lock(&self.counts).abandoned
    }

    /// How many workers are live: running for a caller that waits, or
    /// abandoned.
    #[must_use]
    pub fn live(&self) -> usize {
        lock(&self.counts).live
    }

    /// Reserves a slot for one worker, before the worker is started.
    /// Waits at most `wait` while every slot is taken by running workers.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        max_workers: usize,
        max_abandoned: usize,
        wait: Duration,
    ) -> Result<(Ticket, Watch), Busy> {
        let counts = lock(&self.counts);
        let (mut counts, _) = self
            .freed
            .wait_timeout_while(counts, wait, |c| {
                c.abandoned < max_abandoned && c.live >= max_workers
            })
            .unwrap_or_else(PoisonError::into_inner);
        if counts.abandoned >= max_abandoned {
            return Err(Busy::Abandoned {
                abandoned: counts.abandoned,
                limit: max_abandoned,
            });
        }
        if counts.live >= max_workers {
            return Err(Busy::Workers {
                live: counts.live,
                limit: max_workers,
            });
        }
        counts.live += 1;
        drop(counts);
        let state = Arc::new(Mutex::new(State::Running));
        Ok((
            Ticket {
                gauge: Arc::clone(self),
                state: Arc::clone(&state),
            },
            Watch {
                gauge: Arc::clone(self),
                state,
            },
        ))
    }
}

impl Watch {
    /// Marks the worker abandoned: the caller stops waiting. `false` when
    /// the worker had already ended (its answer can still be read).
    pub(crate) fn abandon(&self) -> bool {
        let mut state = lock(&self.state);
        if *state == State::Done {
            return false;
        }
        *state = State::Abandoned;
        lock(&self.gauge.counts).abandoned += 1;
        true
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        let was = *state;
        *state = State::Done;
        let mut counts = lock(&self.gauge.counts);
        counts.live = counts.live.saturating_sub(1);
        if was == State::Abandoned {
            counts.abandoned = counts.abandoned.saturating_sub(1);
        }
        drop(counts);
        drop(state);
        self.gauge.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn concurrent_reservations_never_exceed_the_bounds() {
        let gauge = Arc::new(WorkerGauge::new());
        let barrier = Arc::new(Barrier::new(16));
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let gauge = Arc::clone(&gauge);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    let got = gauge.reserve(3, 2, Duration::ZERO);
                    let live = gauge.live();
                    // Hold the slot a little so the others see it taken.
                    std::thread::sleep(Duration::from_millis(20));
                    (got.is_ok(), live)
                })
            })
            .collect();
        let mut granted = 0;
        for h in handles {
            let (ok, live) = h.join().unwrap_or((false, usize::MAX));
            assert!(live <= 3, "{live} live workers with a limit of 3");
            granted += usize::from(ok);
        }
        assert!(granted >= 1, "{granted}");
        assert_eq!(gauge.live(), 0);
    }

    #[test]
    fn abandoned_workers_block_new_ones_until_they_end() {
        let gauge = Arc::new(WorkerGauge::new());
        let (ticket, watch) = gauge
            .reserve(8, 1, Duration::ZERO)
            .unwrap_or_else(|_| panic!());
        assert!(watch.abandon());
        assert_eq!(gauge.abandoned(), 1);
        assert_eq!(
            gauge.reserve(8, 1, Duration::ZERO).err(),
            Some(Busy::Abandoned {
                abandoned: 1,
                limit: 1
            })
        );
        drop(ticket);
        assert_eq!((gauge.live(), gauge.abandoned()), (0, 0));
        assert!(gauge.reserve(8, 1, Duration::ZERO).is_ok());
    }

    #[test]
    fn a_waiting_caller_gets_the_slot_a_worker_gives_back() {
        let gauge = Arc::new(WorkerGauge::new());
        let (ticket, _watch) = gauge
            .reserve(1, 1, Duration::ZERO)
            .unwrap_or_else(|_| panic!());
        assert!(matches!(
            gauge.reserve(1, 1, Duration::ZERO),
            Err(Busy::Workers { live: 1, limit: 1 })
        ));
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drop(ticket);
        });
        assert!(gauge.reserve(1, 1, Duration::from_secs(10)).is_ok());
        let _ = releaser.join();
    }

    #[test]
    fn a_finished_worker_cannot_be_abandoned() {
        let gauge = Arc::new(WorkerGauge::new());
        let (ticket, watch) = gauge
            .reserve(1, 1, Duration::ZERO)
            .unwrap_or_else(|_| panic!());
        drop(ticket);
        assert!(!watch.abandon());
        assert_eq!(gauge.abandoned(), 0);
    }
}
