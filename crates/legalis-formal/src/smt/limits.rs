//! The budgets of the SMT back end.

use std::time::Duration;

/// The budgets of every solver call and of the work around it.
///
/// The primary budget is deterministic: conflicts and decisions of the
/// SAT core. The time limit is handed to the solver too, but OxiZ does not
/// honour any limit inside its arithmetic branch and bound, so every call
/// runs on a worker thread and a watchdog stops waiting after
/// `timeout + grace`. A worker the watchdog gave up on keeps running until
/// the solver returns by itself; while `max_abandoned` such workers exist,
/// a call answers "unknown" at once instead of starting another one. At
/// most `max_workers` workers (running or abandoned) live at once on the
/// engine's gauge; a call that finds every slot taken waits for one at
/// most its time limit. The slot is reserved before a worker starts, so
/// the bound on live workers holds however many callers ask at the same
/// moment, and with it the bound on abandoned ones: at most
/// `max_workers`. `max_abandoned` stops new starts; workers already
/// running when it is reached can still be abandoned after it.
///
/// ```
/// use legalis_formal::smt::SmtLimits;
/// use std::time::Duration;
///
/// let limits = SmtLimits::default()
///     .with_conflicts(1)
///     .with_timeout(Duration::from_millis(200));
/// assert_eq!(limits.conflicts(), 1);
/// assert_eq!(limits.timeout(), Duration::from_millis(200));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SmtLimits {
    timeout: Duration,
    grace: Duration,
    conflicts: u64,
    decisions: u64,
    max_abandoned: usize,
    max_workers: usize,
    max_nodes: usize,
    max_height: usize,
    max_core_solves: usize,
    max_retries: usize,
}

impl Default for SmtLimits {
    /// 5 s per call plus 500 ms of grace, 200 000 conflicts, 2 000 000
    /// decisions (the budgets the OxiZ spike ran with), at most 4
    /// abandoned and 8 live workers, at most 20 000 nodes and a height of 2 048 per
    /// slice, 512 solver calls for minimising one core and 4 attempts to
    /// find a model that a real case realizes.
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            grace: Duration::from_millis(500),
            conflicts: 200_000,
            decisions: 2_000_000,
            max_abandoned: 4,
            max_workers: 8,
            max_nodes: 20_000,
            max_height: 2_048,
            max_core_solves: 512,
            max_retries: 4,
        }
    }
}

impl SmtLimits {
    /// The time limit handed to the solver; the watchdog waits this long
    /// plus [`SmtLimits::grace`].
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// How much longer than the time limit the watchdog waits.
    #[must_use]
    pub fn grace(&self) -> Duration {
        self.grace
    }

    /// The conflict limit of the SAT core (0: none).
    #[must_use]
    pub fn conflicts(&self) -> u64 {
        self.conflicts
    }

    /// The decision limit of the SAT core (0: none).
    #[must_use]
    pub fn decisions(&self) -> u64 {
        self.decisions
    }

    /// The most workers that may still run after the watchdog gave up on
    /// them.
    #[must_use]
    pub fn max_abandoned(&self) -> usize {
        self.max_abandoned
    }

    /// The most workers, running or abandoned, that may live at once on the
    /// engine's gauge.
    #[must_use]
    pub fn max_workers(&self) -> usize {
        self.max_workers
    }

    /// The most nodes of one slice given to the solver; a larger slice is
    /// answered "unknown" without a call.
    #[must_use]
    pub fn max_nodes(&self) -> usize {
        self.max_nodes
    }

    /// The greatest height of a node of one slice given to the solver.
    #[must_use]
    pub fn max_height(&self) -> usize {
        self.max_height
    }

    /// The most solver calls spent on minimising one core.
    #[must_use]
    pub fn max_core_solves(&self) -> usize {
        self.max_core_solves
    }

    /// How often a model that no real case realizes is excluded and the
    /// solver asked again.
    #[must_use]
    pub fn max_retries(&self) -> usize {
        self.max_retries
    }

    /// Sets [`SmtLimits::timeout`].
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets [`SmtLimits::grace`].
    #[must_use]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Sets [`SmtLimits::conflicts`].
    #[must_use]
    pub fn with_conflicts(mut self, conflicts: u64) -> Self {
        self.conflicts = conflicts;
        self
    }

    /// Sets [`SmtLimits::decisions`].
    #[must_use]
    pub fn with_decisions(mut self, decisions: u64) -> Self {
        self.decisions = decisions;
        self
    }

    /// Sets [`SmtLimits::max_abandoned`].
    #[must_use]
    pub fn with_max_abandoned(mut self, workers: usize) -> Self {
        self.max_abandoned = workers;
        self
    }

    /// Sets [`SmtLimits::max_workers`] (at least 1).
    #[must_use]
    pub fn with_max_workers(mut self, workers: usize) -> Self {
        self.max_workers = workers.max(1);
        self
    }

    /// Sets [`SmtLimits::max_nodes`].
    #[must_use]
    pub fn with_max_nodes(mut self, nodes: usize) -> Self {
        self.max_nodes = nodes;
        self
    }

    /// Sets [`SmtLimits::max_height`].
    #[must_use]
    pub fn with_max_height(mut self, height: usize) -> Self {
        self.max_height = height;
        self
    }

    /// Sets [`SmtLimits::max_core_solves`].
    #[must_use]
    pub fn with_max_core_solves(mut self, solves: usize) -> Self {
        self.max_core_solves = solves;
        self
    }

    /// Sets [`SmtLimits::max_retries`].
    #[must_use]
    pub fn with_max_retries(mut self, retries: usize) -> Self {
        self.max_retries = retries;
        self
    }
}
