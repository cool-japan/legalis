//! The engine: limits, the watchdog, and the guarded script runner.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use super::answer::UnknownReason;
use super::limits::SmtLimits;
use crate::gauge::{Busy, WorkerGauge};

/// The stack of a worker thread. Reserved address space; only the pages
/// used are committed. OxiZ walks terms recursively in places, and a stack
/// overflow would abort the process rather than unwind.
const WORKER_STACK: usize = 256 << 20;

/// The gauge every engine counts its workers on unless given another one:
/// one per process, so the bounds of [`SmtLimits::max_abandoned`] and
/// [`SmtLimits::max_workers`] hold across every engine and checker made
/// with [`SmtEngine::new`].
fn solver_gauge() -> Arc<WorkerGauge> {
    static GAUGE: OnceLock<Arc<WorkerGauge>> = OnceLock::new();
    Arc::clone(GAUGE.get_or_init(|| Arc::new(WorkerGauge::new())))
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
        .unwrap_or_else(|| "a panic without a message".to_string())
}

/// The SMT back end with its limits.
///
/// Every engine made with [`SmtEngine::new`] counts its workers on one
/// gauge of the process, so the caps of [`SmtLimits::max_abandoned`] and
/// [`SmtLimits::max_workers`] bound the solver threads of the whole
/// process, however many engines and checkers are made;
/// [`SmtEngine::with_gauge`] gives an engine a gauge of its own (for
/// tests, or to keep two kinds of work apart).
///
/// ```
/// use legalis_formal::smt::{ScriptVerdict, SmtEngine, SmtLimits, WorkerGauge};
/// use std::sync::Arc;
///
/// let engine = SmtEngine::new(SmtLimits::default()).with_gauge(Arc::new(WorkerGauge::new()));
/// let out = engine.run_script("(declare-const x Int)(assert (> x 2))(assert (< x 1))(check-sat)");
/// assert_eq!(out.verdict(), &ScriptVerdict::Unsat);
/// assert_eq!(engine.abandoned_workers(), 0);
/// ```
#[derive(Debug, Clone)]
pub struct SmtEngine {
    limits: SmtLimits,
    gauge: Arc<WorkerGauge>,
}

impl Default for SmtEngine {
    fn default() -> Self {
        Self::new(SmtLimits::default())
    }
}

impl SmtEngine {
    /// An engine with these limits, counting its workers on the gauge of
    /// the process.
    #[must_use]
    pub fn new(limits: SmtLimits) -> Self {
        Self {
            limits,
            gauge: solver_gauge(),
        }
    }

    /// The same engine counting its workers on `gauge`.
    #[must_use]
    pub fn with_gauge(mut self, gauge: Arc<WorkerGauge>) -> Self {
        self.gauge = gauge;
        self
    }

    /// The limits.
    #[must_use]
    pub fn limits(&self) -> &SmtLimits {
        &self.limits
    }

    /// The gauge the engine counts its workers on.
    #[must_use]
    pub fn gauge(&self) -> &Arc<WorkerGauge> {
        &self.gauge
    }

    /// The workers on the engine's gauge that the watchdog gave up on and
    /// that are still running.
    #[must_use]
    pub fn abandoned_workers(&self) -> usize {
        self.gauge.abandoned()
    }

    /// Runs `work` on a worker thread and waits at most the time limit
    /// plus grace. A panic in `work` is caught and reported. The worker's
    /// slot is reserved on the gauge before the thread is started.
    pub(crate) fn guarded<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, UnknownReason> {
        let wait = self.limits.timeout().saturating_add(self.limits.grace());
        let (ticket, watch) = self
            .gauge
            .reserve(
                self.limits.max_workers(),
                self.limits.max_abandoned(),
                self.limits.timeout(),
            )
            .map_err(|busy| match busy {
                Busy::Abandoned { abandoned, .. } => {
                    UnknownReason::TooManyAbandoned { running: abandoned }
                }
                Busy::Workers { live, limit } => UnknownReason::TooManyWorkers { live, limit },
            })?;
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("legalis-smt".to_string())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                // Gives the slot back however the worker ends.
                let _ticket = ticket;
                let out = catch_unwind(AssertUnwindSafe(work));
                // The caller may have stopped listening; that is fine.
                let _ = tx.send(out);
            });
        // A thread that could not be started dropped its ticket.
        if let Err(e) = spawned {
            return Err(UnknownReason::Spawn {
                detail: e.to_string(),
            });
        }
        match rx.recv_timeout(wait) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(payload)) => Err(UnknownReason::Panic {
                message: panic_message(payload.as_ref()),
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !watch.abandon() {
                    // It finished between the timeout and the mark.
                    if let Ok(out) = rx.try_recv() {
                        return out.map_err(|payload| UnknownReason::Panic {
                            message: panic_message(payload.as_ref()),
                        });
                    }
                }
                Err(UnknownReason::Watchdog {
                    waited_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(UnknownReason::Panic {
                message: "the worker ended without an answer".to_string(),
            }),
        }
    }

    /// Runs an SMT-LIB script with OxiZ's script interface, under the
    /// watchdog. The verdict is the first `sat`, `unsat` or `unknown` the
    /// script prints; it is the solver's word, and a script's `sat` is not
    /// replayed (use the questions of [`crate::smt::SmtChecker`] for that).
    #[must_use]
    pub fn run_script(&self, script: &str) -> ScriptOutcome {
        let text = script.to_string();
        let timeout_ms = u64::try_from(self.limits.timeout().as_millis()).unwrap_or(u64::MAX);
        let out = self.guarded(move || {
            let mut ctx = oxiz_solver::Context::new();
            ctx.set_timeout_ms(timeout_ms);
            ctx.execute_script(&text).map_err(|e| e.to_string())
        });
        match out {
            Ok(Ok(lines)) => {
                let verdict = lines
                    .iter()
                    .find_map(|l| match l.trim() {
                        "sat" => Some(ScriptVerdict::Sat),
                        "unsat" => Some(ScriptVerdict::Unsat),
                        "unknown" => Some(ScriptVerdict::Unknown(UnknownReason::Solver)),
                        _ => None,
                    })
                    .unwrap_or_else(|| {
                        ScriptVerdict::Unknown(UnknownReason::Script {
                            detail: "the script printed no verdict".to_string(),
                        })
                    });
                ScriptOutcome { verdict, lines }
            }
            Ok(Err(detail)) => ScriptOutcome {
                verdict: ScriptVerdict::Unknown(UnknownReason::Script { detail }),
                lines: Vec::new(),
            },
            Err(reason) => ScriptOutcome {
                verdict: ScriptVerdict::Unknown(reason),
                lines: Vec::new(),
            },
        }
    }
}

/// The verdict of a script: the solver's word.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptVerdict {
    /// The solver printed `sat` (not replayed).
    Sat,
    /// The solver printed `unsat`.
    Unsat,
    /// No verdict, and why.
    Unknown(UnknownReason),
}

/// What a script printed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScriptOutcome {
    verdict: ScriptVerdict,
    lines: Vec<String>,
}

impl ScriptOutcome {
    /// The verdict.
    #[must_use]
    pub fn verdict(&self) -> &ScriptVerdict {
        &self.verdict
    }

    /// Every line the script printed, in order.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }
}
