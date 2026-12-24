//! What the SMT back end answers, and why it sometimes cannot.

use std::fmt;

use legalis_core::formal::smtlib::SliceReport;
use legalis_core::formal::{Assignment, CaseContext, Certificate, FormalError};

use super::requirement::Requirement;

/// Why no answer was reached. None of these is ever a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnknownReason {
    /// The solver answered `unknown`: a conflict or decision limit was
    /// reached, its own time limit expired, or the problem is outside what
    /// it decides.
    Solver,
    /// The solver did not return within the time limit plus grace; the
    /// watchdog stopped waiting (the worker runs on until the solver
    /// returns).
    Watchdog {
        /// How long the watchdog waited, in milliseconds.
        waited_ms: u64,
    },
    /// Too many abandoned workers are still running; no new call was
    /// started.
    TooManyAbandoned {
        /// The workers still running.
        running: usize,
    },
    /// Every worker slot of the engine's gauge was taken by running
    /// workers, and none was given back within the time limit; no call
    /// started.
    TooManyWorkers {
        /// The live workers.
        live: usize,
        /// The limit ([`crate::smt::SmtLimits::max_workers`]).
        limit: usize,
    },
    /// The solver or the encoder panicked.
    Panic {
        /// The panic message.
        message: String,
    },
    /// The worker thread could not be started.
    Spawn {
        /// The error of the operating system.
        detail: String,
    },
    /// The solver said `sat` and gave no model.
    NoModel,
    /// A value of the model is not a constant of the declared sort, or is
    /// beyond `i128`.
    ModelUnreadable {
        /// Which constant.
        detail: String,
    },
    /// The model violates a bound or axiom of the problem, a member it was
    /// asked to satisfy, or a domain formula of the specification: it is
    /// not believed.
    ModelRejected {
        /// What it violates.
        detail: String,
    },
    /// No case was found that has the facts of the model (after excluding
    /// models and asking again up to the retry budget).
    Unrealizable {
        /// What could not be realized.
        detail: String,
    },
    /// The ordinary evaluator, run on the case built from the model, does
    /// not confirm it.
    ReplayFailed {
        /// What the evaluator answered.
        detail: String,
    },
    /// The slice is larger than the node budget; the solver was not
    /// called.
    TooLarge {
        /// The nodes of the slice.
        nodes: usize,
        /// The budget.
        limit: usize,
    },
    /// The slice is taller than the height budget; the solver was not
    /// called.
    TooTall {
        /// The height of the slice.
        height: usize,
        /// The budget.
        limit: usize,
    },
    /// The problem could not be built.
    Encoding {
        /// The error.
        detail: String,
    },
    /// A script could not be run.
    Script {
        /// The error of the script interface.
        detail: String,
    },
}

impl fmt::Display for UnknownReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Solver => f.write_str("the solver answered unknown"),
            Self::Watchdog { waited_ms } => {
                write!(f, "the solver did not return within {waited_ms} ms")
            }
            Self::TooManyAbandoned { running } => write!(
                f,
                "{running} abandoned solver workers are still running; no call started"
            ),
            Self::TooManyWorkers { live, limit } => write!(
                f,
                "{live} solver workers are live (limit {limit}); no call started"
            ),
            Self::Panic { message } => write!(f, "the solver panicked: {message}"),
            Self::Spawn { detail } => write!(f, "no worker thread: {detail}"),
            Self::NoModel => f.write_str("the solver said sat without a model"),
            Self::ModelUnreadable { detail } => write!(f, "unreadable model: {detail}"),
            Self::ModelRejected { detail } => write!(f, "model rejected: {detail}"),
            Self::Unrealizable { detail } => write!(f, "no case realizes the model: {detail}"),
            Self::ReplayFailed { detail } => write!(f, "the evaluator does not confirm: {detail}"),
            Self::TooLarge { nodes, limit } => {
                write!(f, "slice of {nodes} nodes exceeds the budget of {limit}")
            }
            Self::TooTall { height, limit } => {
                write!(f, "slice of height {height} exceeds the budget of {limit}")
            }
            Self::Encoding { detail } => write!(f, "encoding failed: {detail}"),
            Self::Script { detail } => write!(f, "the script failed: {detail}"),
        }
    }
}

/// Why a question could not be asked at all.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SmtError {
    /// The formal reading failed.
    Formal(FormalError),
    /// There is no statute at this position.
    NoStatute {
        /// The position asked for.
        index: usize,
    },
    /// The statute has no precondition at this position.
    NoPrecondition {
        /// The statute.
        statute: usize,
        /// The position asked for.
        index: usize,
    },
    /// The statute has no exception with this id.
    NoException {
        /// The statute.
        statute: usize,
        /// The id asked for.
        id: String,
    },
}

impl fmt::Display for SmtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Formal(e) => write!(f, "formal reading: {e}"),
            Self::NoStatute { index } => write!(f, "no statute at position {index}"),
            Self::NoPrecondition { statute, index } => {
                write!(f, "statute {statute} has no precondition {index}")
            }
            Self::NoException { statute, id } => {
                write!(f, "statute {statute} has no exception {id:?}")
            }
        }
    }
}

impl std::error::Error for SmtError {}

impl From<FormalError> for SmtError {
    fn from(e: FormalError) -> Self {
        Self::Formal(e)
    }
}

/// A case found by the solver and confirmed: its model satisfied the
/// problem, the specification's own evaluator and every domain formula,
/// a real case was built from it, and the ordinary evaluator, run on that
/// case, showed every requirement.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Witness {
    case: CaseContext,
    assignment: Assignment,
    defaulted: usize,
}

impl Witness {
    pub(crate) fn new(case: CaseContext, assignment: Assignment, defaulted: usize) -> Self {
        Self {
            case,
            assignment,
            defaulted,
        }
    }

    /// The case, as an evaluation context.
    #[must_use]
    pub fn case(&self) -> &CaseContext {
        &self.case
    }

    /// The values of all facts of the specification.
    #[must_use]
    pub fn assignment(&self) -> &Assignment {
        &self.assignment
    }

    /// How many declared constants the solver left open; they were given
    /// their value in the empty case.
    #[must_use]
    pub fn defaulted(&self) -> usize {
        self.defaulted
    }
}

/// Whether the members of a core were shown to be needed.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Minimality {
    /// Without this member the rest has a solution: the replayed case.
    Shown(Witness),
    /// The check without this member did not end in a confirmed case; the
    /// member was kept. Minimality is unproven.
    Unproven(UnknownReason),
    /// The budget of solver calls ran out before this member was checked.
    /// Minimality is unproven.
    NotExamined,
}

/// One member of a core.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CoreMember {
    requirement: Requirement,
    name: String,
    minimality: Minimality,
}

impl CoreMember {
    pub(crate) fn new(requirement: Requirement, name: String, minimality: Minimality) -> Self {
        Self {
            requirement,
            name,
            minimality,
        }
    }

    /// The requirement.
    #[must_use]
    pub fn requirement(&self) -> &Requirement {
        &self.requirement
    }

    /// The requirement in words.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether it was shown to be needed.
    #[must_use]
    pub fn minimality(&self) -> &Minimality {
        &self.minimality
    }
}

/// The re-check of a minimised core.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recheck {
    /// The members alone were reported unsat again.
    Unsat,
    /// The re-check was not unsat; the core is the set of requirements
    /// of the original call, which the solver did report unsat, and no
    /// member counts as shown.
    NotConfirmed(UnknownReason),
}

/// Requirements the solver reported jointly unsatisfiable, minimised by
/// deletion.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct UnsatCore {
    members: Vec<CoreMember>,
    recheck: Recheck,
    solves: usize,
}

impl UnsatCore {
    pub(crate) fn new(members: Vec<CoreMember>, recheck: Recheck, solves: usize) -> Self {
        Self {
            members,
            recheck,
            solves,
        }
    }

    /// The members.
    #[must_use]
    pub fn members(&self) -> &[CoreMember] {
        &self.members
    }

    /// The re-check of the final set.
    #[must_use]
    pub fn recheck(&self) -> &Recheck {
        &self.recheck
    }

    /// The solver calls the minimisation made.
    #[must_use]
    pub fn solves(&self) -> usize {
        self.solves
    }

    /// Whether every member was shown to be needed by a replayed case and
    /// the final set was reported unsat again. Even then the core rests on
    /// the solver's word that the set has no solution.
    #[must_use]
    pub fn is_minimal(&self) -> bool {
        self.recheck == Recheck::Unsat
            && self
                .members
                .iter()
                .all(|m| matches!(m.minimality, Minimality::Shown(_)))
    }
}

/// The outcome of a question.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Finding {
    /// A case with every requirement exists: found by the solver,
    /// replayed through the evaluator.
    Case(Witness),
    /// The solver reported that no case has every requirement. This is
    /// the solver's word, not a proof.
    NoCase(UnsatCore),
    /// Not decided.
    Unknown(UnknownReason),
    /// The question does not apply to these statutes.
    Unsupported(String),
}

/// The answer to one question: the finding, the certificate where
/// `legalis_core::formal` has a statement for the question, and what the
/// answer depends on.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SmtAnswer {
    finding: Finding,
    certificate: Option<Certificate>,
    requirements: Vec<Requirement>,
    slices: Vec<SliceReport>,
    abstractions: Vec<String>,
    assumptions: Vec<String>,
    solves: usize,
}

impl SmtAnswer {
    pub(crate) fn new(
        finding: Finding,
        certificate: Option<Certificate>,
        requirements: Vec<Requirement>,
        slices: Vec<SliceReport>,
        abstractions: Vec<String>,
        assumptions: Vec<String>,
        solves: usize,
    ) -> Self {
        Self {
            finding,
            certificate,
            requirements,
            slices,
            abstractions,
            assumptions,
            solves,
        }
    }

    /// The finding.
    #[must_use]
    pub fn finding(&self) -> &Finding {
        &self.finding
    }

    /// The certificate, for questions that have a
    /// [`legalis_core::formal::Statement`]; `None` for an overlap of
    /// statutes whose effects are not opposite and for joint
    /// satisfiability, which have none.
    #[must_use]
    pub fn certificate(&self) -> Option<&Certificate> {
        self.certificate.as_ref()
    }

    /// Whether the answer counts as established: only through
    /// [`Certificate::is_established`], so only a replayed case can make
    /// it so here. A solver's "no case" never does.
    #[must_use]
    pub fn is_established(&self) -> bool {
        self.certificate
            .as_ref()
            .is_some_and(Certificate::is_established)
    }

    /// The replayed case, if one was found.
    #[must_use]
    pub fn witness(&self) -> Option<&Witness> {
        match &self.finding {
            Finding::Case(w) => Some(w),
            _ => None,
        }
    }

    /// The core, if the solver reported that no case exists.
    #[must_use]
    pub fn core(&self) -> Option<&UnsatCore> {
        match &self.finding {
            Finding::NoCase(c) => Some(c),
            _ => None,
        }
    }

    /// Why nothing was decided, if so.
    #[must_use]
    pub fn unknown(&self) -> Option<&UnknownReason> {
        match &self.finding {
            Finding::Unknown(r) => Some(r),
            _ => None,
        }
    }

    /// The requirements the question asks a case to meet together.
    #[must_use]
    pub fn requirements(&self) -> &[Requirement] {
        &self.requirements
    }

    /// The slices the solver was given (one for each group of
    /// requirements that share no fact with the others).
    #[must_use]
    pub fn slices(&self) -> &[SliceReport] {
        &self.slices
    }

    /// The abstractions the slices depend on. A "no case" answer holds
    /// only modulo them; a replayed case does not depend on them, because
    /// the evaluator ran the real conditions.
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// The assumptions the slices depend on; a "no case" answer covers
    /// only the cases inside them.
    #[must_use]
    pub fn assumptions(&self) -> &[String] {
        &self.assumptions
    }

    /// The solver calls made for the answer.
    #[must_use]
    pub fn solves(&self) -> usize {
        self.solves
    }
}

/// The answers about an amendment.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AmendmentAnswer {
    differs: SmtAnswer,
    widened: SmtAnswer,
    narrowed: SmtAnswer,
}

impl AmendmentAnswer {
    pub(crate) fn new(differs: SmtAnswer, widened: SmtAnswer, narrowed: SmtAnswer) -> Self {
        Self {
            differs,
            widened,
            narrowed,
        }
    }

    /// Some case gets a different answer (applies, does not apply,
    /// undetermined) from the two versions.
    #[must_use]
    pub fn differs(&self) -> &SmtAnswer {
        &self.differs
    }

    /// Some case is covered by the new version and not by the old one.
    #[must_use]
    pub fn widened(&self) -> &SmtAnswer {
        &self.widened
    }

    /// Some case is covered by the old version and not by the new one.
    #[must_use]
    pub fn narrowed(&self) -> &SmtAnswer {
        &self.narrowed
    }
}
