//! What the engine is asked to do, and with what.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use legalis_core::AttributeBasedContext;
use legalis_core::formal::CaseContext;
use legalis_core::formal::lean::ProfileLimits;
use legalis_core::formal::proof::DEFAULT_EXISTENTIAL_BINDERS;

use super::obligation::ObligationKind;

/// The engines a run may use. The cargo features decide which engines
/// exist ([`Engines::available`]); the options may switch an existing
/// engine off, never one on that is not built (asking for one is
/// [`crate::engine::EngineError::MissingFeature`]).
///
/// ```
/// use legalis_formal::engine::Engines;
///
/// let without_kernel = Engines::available().with_kernel(false);
/// assert!(!without_kernel.kernel());
/// assert_eq!(Engines::none().solver(), false);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Engines {
    solver: bool,
    kernel: bool,
}

impl Default for Engines {
    fn default() -> Self {
        Self::available()
    }
}

impl Engines {
    /// Every engine this build has: the solver with feature `smt`, the
    /// kernel with feature `lean`.
    #[must_use]
    pub fn available() -> Self {
        Self {
            solver: cfg!(feature = "smt"),
            kernel: cfg!(feature = "lean"),
        }
    }

    /// No engine.
    #[must_use]
    pub fn none() -> Self {
        Self {
            solver: false,
            kernel: false,
        }
    }

    /// The same, with the solver on or off.
    #[must_use]
    pub fn with_solver(mut self, on: bool) -> Self {
        self.solver = on;
        self
    }

    /// The same, with the kernel on or off.
    #[must_use]
    pub fn with_kernel(mut self, on: bool) -> Self {
        self.kernel = on;
        self
    }

    /// Whether the solver (OxiZ) is used.
    #[must_use]
    pub fn solver(&self) -> bool {
        self.solver
    }

    /// Whether the kernel (OxiLean) is used.
    #[must_use]
    pub fn kernel(&self) -> bool {
        self.kernel
    }
}

/// The budgets of the engines. They are recorded in every certificate.
/// The solver's conflict and decision limits are its deterministic budget;
/// its time limit and the kernel's time limit are backstops, and reaching
/// one gives "unknown", never a pass. Only the budgets, never a measured
/// time, enter a result.
///
/// ```
/// use legalis_formal::engine::EngineLimits;
/// use std::time::Duration;
///
/// let tight = EngineLimits::new().with_solver_timeout(Duration::from_secs(1));
/// assert_eq!(tight.solver_timeout(), Duration::from_secs(1));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EngineLimits {
    solver_timeout: Duration,
    solver_conflicts: u64,
    solver_decisions: u64,
    core_solves: usize,
    kernel_timeout: Duration,
    kernel_deadline: Duration,
    kernel_fuel: u64,
    profile: ProfileLimits,
    existential_binders: usize,
}

impl Default for EngineLimits {
    fn default() -> Self {
        Self {
            solver_timeout: Duration::from_secs(5),
            solver_conflicts: 200_000,
            solver_decisions: 2_000_000,
            core_solves: 512,
            kernel_timeout: Duration::from_secs(60),
            kernel_deadline: Duration::from_secs(30),
            kernel_fuel: 200_000_000,
            profile: ProfileLimits::default(),
            existential_binders: DEFAULT_EXISTENTIAL_BINDERS,
        }
    }
}

impl EngineLimits {
    /// The defaults: the solver's 5 s, 200 000 conflicts, 2 000 000
    /// decisions, 512 solves for a core; the kernel's 60 s (30 s of kernel
    /// deadline) and 200 000 000 units of fuel; the default limits of the
    /// Lean Core profile.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The solver's time limit per call.
    #[must_use]
    pub fn solver_timeout(&self) -> Duration {
        self.solver_timeout
    }

    /// The solver's conflict limit per call.
    #[must_use]
    pub fn solver_conflicts(&self) -> u64 {
        self.solver_conflicts
    }

    /// The solver's decision limit per call.
    #[must_use]
    pub fn solver_decisions(&self) -> u64 {
        self.solver_decisions
    }

    /// The solver calls a core may take to minimise.
    #[must_use]
    pub fn core_solves(&self) -> usize {
        self.core_solves
    }

    /// How long the caller waits for a kernel check.
    #[must_use]
    pub fn kernel_timeout(&self) -> Duration {
        self.kernel_timeout
    }

    /// The deadline armed inside the kernel.
    #[must_use]
    pub fn kernel_deadline(&self) -> Duration {
        self.kernel_deadline
    }

    /// The kernel's fuel.
    #[must_use]
    pub fn kernel_fuel(&self) -> u64 {
        self.kernel_fuel
    }

    /// The limits of the Lean Core profile (emitter, prover and screen).
    #[must_use]
    pub fn profile(&self) -> ProfileLimits {
        self.profile
    }

    /// The most facts a claim may have for an existential theorem.
    #[must_use]
    pub fn existential_binders(&self) -> usize {
        self.existential_binders
    }

    /// Another solver time limit.
    #[must_use]
    pub fn with_solver_timeout(mut self, timeout: Duration) -> Self {
        self.solver_timeout = timeout;
        self
    }

    /// Another conflict limit.
    #[must_use]
    pub fn with_solver_conflicts(mut self, conflicts: u64) -> Self {
        self.solver_conflicts = conflicts;
        self
    }

    /// Another decision limit.
    #[must_use]
    pub fn with_solver_decisions(mut self, decisions: u64) -> Self {
        self.solver_decisions = decisions;
        self
    }

    /// Another budget of solves for a core.
    #[must_use]
    pub fn with_core_solves(mut self, solves: usize) -> Self {
        self.core_solves = solves;
        self
    }

    /// Another kernel time limit.
    #[must_use]
    pub fn with_kernel_timeout(mut self, timeout: Duration) -> Self {
        self.kernel_timeout = timeout;
        self
    }

    /// Another kernel deadline.
    #[must_use]
    pub fn with_kernel_deadline(mut self, deadline: Duration) -> Self {
        self.kernel_deadline = deadline;
        self
    }

    /// Other kernel fuel.
    #[must_use]
    pub fn with_kernel_fuel(mut self, fuel: u64) -> Self {
        self.kernel_fuel = fuel;
        self
    }

    /// Other profile limits.
    #[must_use]
    pub fn with_profile(mut self, profile: ProfileLimits) -> Self {
        self.profile = profile;
        self
    }

    /// Another bound on the facts of an existential theorem.
    #[must_use]
    pub fn with_existential_binders(mut self, binders: usize) -> Self {
        self.existential_binders = binders;
        self
    }
}

/// A case the caller offers as a witness. It is not believed: it is read
/// into the facts of the specification, turned back into a case, and
/// counts only for what the evaluator shows on it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SuppliedCase {
    /// Attributes, read as [`AttributeBasedContext`] reads them (`age`,
    /// `income` and `current_date` by the accessors of those names,
    /// `region.<type>` and `relationship.<type>` as comma lists).
    Attributes(BTreeMap<String, String>),
    /// A case built by `legalis_core::formal::to_context` or read from a
    /// certificate.
    Case(CaseContext),
}

impl SuppliedCase {
    /// The case with these attributes.
    #[must_use]
    pub fn attributes<K: Into<String>, V: Into<String>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self::Attributes(
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    pub(crate) fn read<T>(&self, f: impl FnOnce(&dyn legalis_core::EvaluationContext) -> T) -> T {
        match self {
            Self::Attributes(map) => {
                let map: HashMap<String, String> =
                    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                f(&AttributeBasedContext::new(map))
            }
            Self::Case(case) => f(case),
        }
    }
}

/// The options of [`crate::engine::prove`].
///
/// The obligations are, for every statute and every kind in
/// [`ProveOptions::kinds`] ([`ObligationKind::DEFAULT`] unless changed),
/// plus a conflict question for every pair of statutes with opposite
/// effects (kind [`ObligationKind::Conflict`]), plus the amendments and
/// equivalences named by position. Nothing in a result depends on the
/// clock or on randomness; the order of the results is the order of the
/// statutes and of the kinds.
///
/// ```
/// use legalis_formal::engine::{ObligationKind, ProveOptions};
///
/// let options = ProveOptions::new()
///     .with_kinds(&[ObligationKind::CanApply, ObligationKind::Dead])
///     .with_case_attributes([("age", "70")])
///     .with_amendment(0, 1);
/// assert_eq!(options.kinds(), &[ObligationKind::CanApply, ObligationKind::Dead]);
/// assert_eq!(options.cases().len(), 1);
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ProveOptions {
    engines: Engines,
    kinds: Vec<ObligationKind>,
    amendments: Vec<(usize, usize)>,
    equivalences: Vec<(usize, usize)>,
    cases: Vec<SuppliedCase>,
    certify_cases: bool,
    limits: EngineLimits,
}

impl Default for ProveOptions {
    fn default() -> Self {
        Self {
            engines: Engines::available(),
            kinds: ObligationKind::DEFAULT.to_vec(),
            amendments: Vec::new(),
            equivalences: Vec::new(),
            cases: Vec::new(),
            certify_cases: true,
            limits: EngineLimits::default(),
        }
    }
}

impl ProveOptions {
    /// The defaults: every engine built, the kinds of
    /// [`ObligationKind::DEFAULT`], no supplied case, cases sent to the
    /// kernel, the default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The engines.
    #[must_use]
    pub fn engines(&self) -> Engines {
        self.engines
    }

    /// The kinds of obligation asked for each statute (and pair).
    #[must_use]
    pub fn kinds(&self) -> &[ObligationKind] {
        &self.kinds
    }

    /// The amendments asked about, as (before, after) positions.
    #[must_use]
    pub fn amendments(&self) -> &[(usize, usize)] {
        &self.amendments
    }

    /// The equivalences asked about, as positions.
    #[must_use]
    pub fn equivalences(&self) -> &[(usize, usize)] {
        &self.equivalences
    }

    /// The supplied cases, tried in order before the solver.
    #[must_use]
    pub fn cases(&self) -> &[SuppliedCase] {
        &self.cases
    }

    /// Whether a case (supplied or found) is sent to the kernel.
    #[must_use]
    pub fn certify_cases(&self) -> bool {
        self.certify_cases
    }

    /// The budgets.
    #[must_use]
    pub fn limits(&self) -> &EngineLimits {
        &self.limits
    }

    /// Other engines.
    #[must_use]
    pub fn with_engines(mut self, engines: Engines) -> Self {
        self.engines = engines;
        self
    }

    /// Other kinds (duplicates are dropped, the first position counts).
    #[must_use]
    pub fn with_kinds(mut self, kinds: &[ObligationKind]) -> Self {
        let mut out: Vec<ObligationKind> = Vec::new();
        for k in kinds {
            if !out.contains(k) {
                out.push(*k);
            }
        }
        self.kinds = out;
        self
    }

    /// Also ask whether the amendment of statute `before` by statute
    /// `after` changes the outcome in some case.
    #[must_use]
    pub fn with_amendment(mut self, before: usize, after: usize) -> Self {
        self.amendments.push((before, after));
        self
    }

    /// Also ask whether the two statutes get the same answer in every
    /// case.
    #[must_use]
    pub fn with_equivalence(mut self, first: usize, second: usize) -> Self {
        self.equivalences.push((first, second));
        self
    }

    /// Also try this case.
    #[must_use]
    pub fn with_case(mut self, case: SuppliedCase) -> Self {
        self.cases.push(case);
        self
    }

    /// Also try the case with these attributes.
    #[must_use]
    pub fn with_case_attributes<K: Into<String>, V: Into<String>>(
        self,
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.with_case(SuppliedCase::attributes(pairs))
    }

    /// Whether cases are sent to the kernel (default yes). Off, a case is
    /// only replayed through the evaluator.
    #[must_use]
    pub fn with_certify_cases(mut self, on: bool) -> Self {
        self.certify_cases = on;
        self
    }

    /// Other budgets.
    #[must_use]
    pub fn with_limits(mut self, limits: EngineLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// The options of [`crate::engine::reverify`].
///
/// ```
/// use legalis_formal::engine::VerifyOptions;
///
/// assert!(!VerifyOptions::new().with_kernel(false).kernel());
/// assert!(!VerifyOptions::new().with_solver(false).solver());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifyOptions {
    kernel: bool,
    solver: bool,
    limits: EngineLimits,
}

// Not derived: the defaults depend on the features `lean` and `smt`.
#[allow(clippy::derivable_impls)]
impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            kernel: cfg!(feature = "lean"),
            solver: cfg!(feature = "smt"),
            limits: EngineLimits::default(),
        }
    }
}

impl VerifyOptions {
    /// The defaults: the kernel when the feature `lean` is built, the
    /// default limits (the verifier's own, not the certificate's).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the stored proof is checked again by the kernel. Off (or
    /// without the feature `lean`) a kernel-checked certificate re-verifies
    /// at most as a replayed case.
    #[must_use]
    pub fn kernel(&self) -> bool {
        self.kernel
    }

    /// Whether a solver's "no case" is asked again. Off (or without the
    /// feature `smt`) it is taken as reported, and
    /// [`crate::engine::Reverification::checks`] says so.
    #[must_use]
    pub fn solver(&self) -> bool {
        self.solver
    }

    /// The budgets.
    #[must_use]
    pub fn limits(&self) -> &EngineLimits {
        &self.limits
    }

    /// The solver on or off (on has no effect without the feature `smt`).
    #[must_use]
    pub fn with_solver(mut self, on: bool) -> Self {
        self.solver = on && cfg!(feature = "smt");
        self
    }

    /// The kernel on or off (on has no effect without the feature `lean`).
    #[must_use]
    pub fn with_kernel(mut self, on: bool) -> Self {
        self.kernel = on && cfg!(feature = "lean");
        self
    }

    /// Other budgets.
    #[must_use]
    pub fn with_limits(mut self, limits: EngineLimits) -> Self {
        self.limits = limits;
        self
    }
}
