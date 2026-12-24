//! What a run returns: one result per obligation, each with its
//! certificate, and a summary of every statute.

use legalis_core::formal::{CaseContext, Statement, Trust, Verdict};
use serde::{Deserialize, Serialize};

use super::certificate::{CoreRecord, EngineCertificate, WitnessSource};
use super::obligation::Obligation;

/// What happened when a case was sent to the kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum KernelAttempt {
    /// The kernel accepted the proof of the claim. When `modulo` lists
    /// abstractions or assumptions, the claim holds only modulo them and
    /// the label of the result stays that of the replayed case.
    Checked {
        /// The checker.
        checker: String,
        /// Its version.
        version: String,
        /// The abstractions and assumptions the proof holds modulo.
        modulo: Vec<String>,
    },
    /// The kernel refused the proof (never expected for a replayed case;
    /// it means an engine or the emitter disagrees with the evaluator).
    NotProved {
        /// Why.
        reason: String,
    },
    /// The kernel did not answer (time, fuel, a lost worker).
    Undecided {
        /// Why.
        reason: String,
    },
    /// No proof was attempted.
    NotAttempted {
        /// Why (no case, kernel off, the claim cannot be written in the
        /// profile, ...).
        reason: String,
    },
}

/// The result of one obligation.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ObligationResult {
    obligation: Obligation,
    certificate: EngineCertificate,
    kernel: KernelAttempt,
    abstractions: Vec<String>,
    notes: Vec<String>,
}

impl ObligationResult {
    pub(crate) fn new(
        obligation: Obligation,
        certificate: EngineCertificate,
        kernel: KernelAttempt,
        abstractions: Vec<String>,
        notes: Vec<String>,
    ) -> Self {
        Self {
            obligation,
            certificate,
            kernel,
            abstractions,
            notes,
        }
    }

    /// The obligation.
    #[must_use]
    pub fn obligation(&self) -> &Obligation {
        &self.obligation
    }

    /// The statement of `legalis_core::formal` it settles.
    #[must_use]
    pub fn statement(&self) -> &Statement {
        self.certificate.core().statement()
    }

    /// The verdict on the statement.
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        self.certificate.core().verdict()
    }

    /// The trust label, as `legalis_core::formal::Certificate::trust`
    /// computes it.
    #[must_use]
    pub fn trust(&self) -> Trust {
        self.certificate.core().trust()
    }

    /// Whether the result counts: only through
    /// `legalis_core::formal::Certificate::is_established`, so only a
    /// kernel-checked proof or a case replayed through the evaluator.
    #[must_use]
    pub fn is_established(&self) -> bool {
        self.certificate.core().is_established()
    }

    /// The certificate.
    #[must_use]
    pub fn certificate(&self) -> &EngineCertificate {
        &self.certificate
    }

    /// The case that shows the result, if any.
    #[must_use]
    pub fn witness(&self) -> Option<&CaseContext> {
        self.certificate.witness()
    }

    /// Where the case came from.
    #[must_use]
    pub fn source(&self) -> Option<WitnessSource> {
        self.certificate.source()
    }

    /// What the kernel did.
    #[must_use]
    pub fn kernel(&self) -> &KernelAttempt {
        &self.kernel
    }

    /// The core of a "no case" result.
    #[must_use]
    pub fn core(&self) -> &[CoreRecord] {
        self.certificate.core_members()
    }

    /// The abstractions and assumptions the verdict depends on. Empty for
    /// a result that rests on a replayed case (the evaluator ran the real
    /// conditions) unless its kernel proof is modulo them, which
    /// [`KernelAttempt::Checked`] lists separately.
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// Remarks on the way the result was reached (engines missing, cases
    /// that did not show it, directions of an amendment).
    #[must_use]
    pub fn notes(&self) -> &[String] {
        &self.notes
    }
}

/// An abstraction in the reading of a statute: a condition the formal
/// reading does not look into.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AbstractionNote {
    id: String,
    construct: String,
    reason: String,
}

impl AbstractionNote {
    pub(crate) fn new(id: String, construct: String, reason: String) -> Self {
        Self {
            id,
            construct,
            reason,
        }
    }

    /// Its id (the digest of the condition).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The construct abstracted.
    #[must_use]
    pub fn construct(&self) -> &str {
        &self.construct
    }

    /// Why.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// A statute of the run.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StatuteSummary {
    index: usize,
    id: String,
    title: String,
    preconditions: Vec<String>,
    exceptions: Vec<(String, String)>,
    abstractions: Vec<AbstractionNote>,
    assumptions: Vec<String>,
}

impl StatuteSummary {
    pub(crate) fn new(
        index: usize,
        statute: &legalis_core::Statute,
        abstractions: Vec<AbstractionNote>,
        assumptions: Vec<String>,
    ) -> Self {
        Self {
            index,
            id: statute.id.clone(),
            title: statute.title.clone(),
            preconditions: statute
                .preconditions
                .iter()
                .map(ToString::to_string)
                .collect(),
            exceptions: statute
                .exceptions
                .iter()
                .map(|e| (e.id.clone(), e.description.clone()))
                .collect(),
            abstractions,
            assumptions,
        }
    }

    /// Its preconditions, as the statute writes them.
    #[must_use]
    pub fn preconditions(&self) -> &[String] {
        &self.preconditions
    }

    /// Its exceptions, as (id, description).
    #[must_use]
    pub fn exceptions(&self) -> &[(String, String)] {
        &self.exceptions
    }

    /// Its position.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    /// Its id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Its title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The abstractions in its reading.
    #[must_use]
    pub fn abstractions(&self) -> &[AbstractionNote] {
        &self.abstractions
    }

    /// The assumptions its reading makes about the cases covered.
    #[must_use]
    pub fn assumptions(&self) -> &[String] {
        &self.assumptions
    }
}

/// The report of a run.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Report {
    statutes: Vec<StatuteSummary>,
    results: Vec<ObligationResult>,
    solver: bool,
    kernel: bool,
}

impl Report {
    pub(crate) fn new(
        statutes: Vec<StatuteSummary>,
        results: Vec<ObligationResult>,
        solver: bool,
        kernel: bool,
    ) -> Self {
        Self {
            statutes,
            results,
            solver,
            kernel,
        }
    }

    /// The statutes.
    #[must_use]
    pub fn statutes(&self) -> &[StatuteSummary] {
        &self.statutes
    }

    /// Every result, in the order of the obligations.
    #[must_use]
    pub fn results(&self) -> &[ObligationResult] {
        &self.results
    }

    /// The results whose obligation names statute `index`.
    pub fn for_statute(&self, index: usize) -> impl Iterator<Item = &ObligationResult> {
        self.results
            .iter()
            .filter(move |r| r.obligation.statutes().contains(&index))
    }

    /// The results that count as established.
    pub fn established(&self) -> impl Iterator<Item = &ObligationResult> {
        self.results.iter().filter(|r| r.is_established())
    }

    /// The results that do not.
    pub fn not_established(&self) -> impl Iterator<Item = &ObligationResult> {
        self.results.iter().filter(|r| !r.is_established())
    }

    /// Whether the solver was in use.
    #[must_use]
    pub fn used_solver(&self) -> bool {
        self.solver
    }

    /// Whether the kernel was in use.
    #[must_use]
    pub fn used_kernel(&self) -> bool {
        self.kernel
    }

    /// The report in plain sentences, for a reader who is a lawyer, not a
    /// logician (see [`crate::engine`] for an example).
    #[must_use]
    pub fn render(&self) -> String {
        super::words::render(self)
    }
}
