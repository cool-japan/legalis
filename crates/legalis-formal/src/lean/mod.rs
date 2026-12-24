//! In-process kernel check of Lean Core profile text with OxiLean.
//!
//! [`check`] takes Lean source (the definitions written by
//! `legalis_core::formal::lean::emit`, followed by theorems about them) and
//! answers, for every declaration Legalis expected ([`Expected`]), whether
//! the OxiLean kernel checked it under the acceptance rule below.
//!
//! # The trust model, in plain words
//!
//! * **The kernel is the judge.** A theorem is *proved* only when the
//!   OxiLean kernel type-checked its proof term. Nothing else counts: not
//!   the elaborator's own opinion, not a tactic that "ran to the end", not
//!   an empty list of unverified dependencies.
//! * **"Checked" alone is not enough, so there is a rule around it.** The
//!   published elaborator reports a theorem that uses a `sorry`-admitted
//!   theorem as checked, and an `axiom` or `opaque` command as checked too.
//!   So a declaration is proved only if *all* of these hold:
//!   1. the source passes the profile screen
//!      (`legalis_core::formal::lean::screen`): no `sorry`, `axiom`,
//!      `opaque`, tactic block, notation, option, import, `@`, `#`, no
//!      character outside the whitelist, bounded size, nesting, operators,
//!      words and applications; and every expected statement passes the
//!      statement screen (`screen_statement`: one proposition, no comment,
//!      no command keyword, no `:=`), so no statement can change another
//!      in the reference text the checker elaborates;
//!   2. the file has no parse diagnostic at all (a parse error silently
//!      drops a declaration);
//!   3. every command is a `def` or a `theorem`;
//!   4. no declaration has a name of the prelude or a name under
//!      `Legalis.Core`, and every prelude constant and Core lemma is
//!      unchanged afterwards;
//!   5. the declared names are exactly the expected names;
//!   6. its status is `Checked` (any other status, an unknown one
//!      included, is a refusal);
//!   7. it is in the environment, with the expected kind;
//!   8. the transitive closure of the constants it uses, filtered to real
//!      axioms, lies inside [`trusted_axioms`]: the axioms of the pristine
//!      prelude that are built-in operations of the profile (`Nat.beq`,
//!      `Nat.ble`, `Nat.blt`) - never `sorryAx`, and none of the prelude's
//!      other axioms (`Classical.choice`, `propext`, `Nat.add`, ...);
//!   9. a definition is the very kernel term of the expected definition,
//!      and a theorem states exactly the expected proposition (both
//!      compared as kernel terms with an elaboration of Legalis's own
//!      text);
//!   10. and every other expected declaration passes too.
//! * **The two lemmas Legalis adds are checked by the kernel.**
//!   `Legalis.Core.ne_true_of_eq_false` and
//!   `Legalis.Core.ne_false_of_eq_true` are built as kernel terms and
//!   admitted through the kernel's checking entry point; they use no axiom.
//!   Their names are reserved.
//! * **No answer is not a "no" and never a "yes".** A timeout, an
//!   exhausted kernel budget or a lost worker gives
//!   [`Verdict::Unknown`].
//! * **What a user must still trust:** the OxiLean kernel, the emitter of
//!   `legalis-core` (that its definitions mean what the statutes mean) and
//!   whoever wrote the expected statements (a proof proves the statement it
//!   was asked for, not more).
//!
//! # How it runs
//!
//! OxiLean's environments and terms are not `Send`, its deadline and fuel
//! are thread-local, and a stack overflow ends the process. Each check
//! therefore runs on a dedicated thread with a large stack (256 MiB by
//! default), the kernel deadline and fuel armed inside it, and only owned
//! data crossing back. The caller waits at most [`CheckOptions::timeout`];
//! a worker that does not answer in time is left running (it cannot be
//! stopped) and counted on a [`WorkerGauge`]. The worker's slot is
//! reserved on the gauge before the thread is started, so at most
//! [`DEFAULT_MAX_WORKERS`] (see [`CheckOptions::with_max_workers`]) workers
//! live at once however many callers check at the same moment, abandoned
//! ones included; none starts while [`DEFAULT_MAX_ABANDONED`] are
//! abandoned (workers already running can still be abandoned after
//! that). The screen runs on the
//! caller's thread first, so text outside the profile never reaches an
//! engine.
//!
//! ```
//! use legalis_core::formal::{lower, lean::{emit, LeanOptions}};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//! use legalis_formal::lean::{check, CheckOptions, Expected};
//!
//! let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
//! let module = emit(lower(&[statute]).unwrap().spec(), &LeanOptions::new()).unwrap();
//! // `applies` is `age.known ∧ (Nat.blt 64 age = true)`: a person of 70 with
//! // a known age shows that the statute can apply.
//! let statement = "Legalis.Spec.s_aid.applies True 70";
//! let source = module.with_theorems(&format!(
//!     "theorem can_apply : {statement} := ⟨True.intro, Eq.refl true⟩"
//! ));
//! let expected = Expected::from_module(&module).with_theorem("can_apply", statement);
//! let report = check(&source, &expected, &CheckOptions::new()).unwrap();
//! assert!(report.is_proved("Legalis.Spec.can_apply"));
//! assert!(report.all_proved());
//! ```

mod accept;
mod lemmas;
mod report;
mod worker;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use legalis_core::formal::lean::{ProfileLimits, screen, screen_statement};

pub use report::{
    CheckError, CheckReport, DeclarationKind, Diagnostic, Expected, ExpectedTheorem, FileProblem,
    Outcome, Refusal, Undecided, Verdict,
};
pub use worker::WorkerGauge;

/// The default caller-side timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// The default kernel deadline, armed for each elaboration.
pub const DEFAULT_KERNEL_DEADLINE: Duration = Duration::from_secs(30);
/// The default kernel fuel (about 15 000 units per small theorem).
pub const DEFAULT_FUEL: u64 = 200_000_000;
/// The default stack of the worker thread (reserved address space; only
/// the pages used are committed).
pub const DEFAULT_STACK_BYTES: usize = 256 * 1024 * 1024;

/// The smallest worker stack (128 MiB). The deepest term the ceilings of
/// the screen let through (an implication chain of 4000) needed more
/// than 8 MiB and less than 64 MiB in a debug build; a stack overflow ends
/// the whole process, so the floor keeps a factor of two above that.
pub const MIN_STACK_BYTES: usize = 128 * 1024 * 1024;
/// The default number of abandoned workers that may still be running
/// before a new check answers "unknown" at once.
pub const DEFAULT_MAX_ABANDONED: usize = 2;
/// The default number of live workers (running or abandoned) of checks
/// that share a gauge; a check that finds every slot taken waits for one
/// at most its timeout.
pub const DEFAULT_MAX_WORKERS: usize = 8;

/// Options of [`check`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckOptions {
    timeout: Duration,
    kernel_deadline: Duration,
    fuel: u64,
    stack_bytes: usize,
    limits: ProfileLimits,
    max_abandoned: usize,
    max_workers: usize,
    gauge: Arc<WorkerGauge>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            kernel_deadline: DEFAULT_KERNEL_DEADLINE,
            fuel: DEFAULT_FUEL,
            stack_bytes: DEFAULT_STACK_BYTES,
            limits: ProfileLimits::default(),
            max_abandoned: DEFAULT_MAX_ABANDONED,
            max_workers: DEFAULT_MAX_WORKERS,
            gauge: WorkerGauge::global(),
        }
    }
}

impl CheckOptions {
    /// The default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How long the caller waits for the worker.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The same options with another caller-side timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The same options with another kernel deadline (armed inside the
    /// worker for each elaboration; the elaborator itself can run past it,
    /// which the caller-side timeout bounds).
    #[must_use]
    pub fn with_kernel_deadline(mut self, deadline: Duration) -> Self {
        self.kernel_deadline = deadline;
        self
    }

    /// The same options with other kernel fuel.
    #[must_use]
    pub fn with_fuel(mut self, fuel: u64) -> Self {
        self.fuel = fuel;
        self
    }

    /// The same options with another worker stack size (at least
    /// [`MIN_STACK_BYTES`]).
    #[must_use]
    pub fn with_stack_bytes(mut self, bytes: usize) -> Self {
        self.stack_bytes = bytes.max(MIN_STACK_BYTES);
        self
    }

    /// The same options with other screen limits.
    #[must_use]
    pub fn with_limits(mut self, limits: ProfileLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The same options with another bound on abandoned workers (0: every
    /// check answers "unknown" at once).
    #[must_use]
    pub fn with_max_abandoned(mut self, max: usize) -> Self {
        self.max_abandoned = max;
        self
    }

    /// The same options with another bound on live workers (running or
    /// abandoned) on the gauge (at least 1).
    #[must_use]
    pub fn with_max_workers(mut self, max: usize) -> Self {
        self.max_workers = max.max(1);
        self
    }

    /// The same options counting abandoned workers on `gauge`.
    #[must_use]
    pub fn with_gauge(mut self, gauge: Arc<WorkerGauge>) -> Self {
        self.gauge = gauge;
        self
    }

    fn budget(&self) -> accept::Budget {
        accept::Budget {
            deadline: self.kernel_deadline,
            fuel: self.fuel,
        }
    }
}

/// Checks `source` against `expected` under the acceptance rule of the
/// module documentation.
///
/// # Errors
///
/// [`CheckError::Refused`] when the source fails the profile screen (no
/// engine saw it), [`CheckError::Reference`] when the expected definitions
/// or statements do not check on their own, [`CheckError::Environment`] and
/// [`CheckError::Spawn`] when the check cannot run. A declaration that is
/// not proved is not an error: it is in the report with the reason.
pub fn check(
    source: &str,
    expected: &Expected,
    options: &CheckOptions,
) -> Result<CheckReport, CheckError> {
    screen(source, &options.limits).map_err(CheckError::Refused)?;
    for theorem in expected.theorems() {
        screen_statement(theorem.statement(), &options.limits).map_err(|violation| {
            CheckError::Statement {
                theorem: theorem.name().to_string(),
                violation,
            }
        })?;
    }
    screen(&accept::reference_text(expected), &options.limits)
        .map_err(|v| CheckError::Reference(v.to_string()))?;
    worker::run(worker::Job {
        source: source.to_string(),
        expected: expected.clone(),
        budget: options.budget(),
        stack_bytes: options.stack_bytes,
        timeout: options.timeout,
        max_abandoned: options.max_abandoned,
        max_workers: options.max_workers,
        gauge: Arc::clone(&options.gauge),
    })
}

/// The axioms a proved theorem may rest on, sorted: the axioms of the
/// OxiLean prelude that are built-in operations of the profile - the
/// Boolean comparisons of natural numbers `Nat.beq`, `Nat.ble` and
/// `Nat.blt`, whose values the kernel computes itself. A user of a proof
/// trusts these and the kernel's computation of them. The prelude's other
/// axioms (`Classical.choice`, `propext`, `Nat.add`, `String.*`, ...) and
/// `sorryAx` are never accepted.
///
/// ```
/// let axioms = legalis_formal::lean::trusted_axioms().unwrap();
/// assert!(axioms.iter().any(|a| a == "Nat.blt"));
/// assert!(!axioms.iter().any(|a| a == "sorryAx"));
/// ```
///
/// # Errors
///
/// [`CheckError::Environment`] when the prelude cannot be built.
pub fn trusted_axioms() -> Result<Vec<String>, CheckError> {
    Ok(accept::base()?.allowed.into_iter().collect())
}

/// [`check`] without the screen, on a worker: only for the tests of the
/// rules that apply after elaboration.
#[cfg(test)]
pub(crate) fn check_unscreened(
    source: &str,
    expected: &Expected,
    options: &CheckOptions,
) -> Result<CheckReport, CheckError> {
    worker::run(worker::Job {
        source: source.to_string(),
        expected: expected.clone(),
        budget: options.budget(),
        stack_bytes: options.stack_bytes,
        timeout: options.timeout,
        max_abandoned: options.max_abandoned,
        max_workers: options.max_workers,
        gauge: Arc::clone(&options.gauge),
    })
}
