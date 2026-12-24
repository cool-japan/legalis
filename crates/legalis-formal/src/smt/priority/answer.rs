//! What a priority question answers. Statutes are named by their position
//! in the list the resolver was built from.

use std::fmt;

use legalis_core::applicability::Applicability;

use crate::smt::{SmtAnswer, UnknownReason, Witness};

use super::options::SpecificityMode;

/// The principle that decides between two statutes with opposite effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Principle {
    /// Lex superior: the statute of the higher source prevails
    /// ([`legalis_core::formal::Standing::rank`]).
    Superior,
    /// Lex specialis: the more specific statute prevails (by the standing
    /// data or by the derived notion, see
    /// [`crate::smt::priority::SpecificityMode`]).
    Specialis,
    /// Lex posterior: the statute that takes effect later prevails
    /// ([`legalis_core::formal::Standing::effective_day`]).
    Posterior,
}

impl fmt::Display for Principle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Superior => "lex superior",
            Self::Specialis => "lex specialis",
            Self::Posterior => "lex posterior",
        })
    }
}

/// How two statutes compare under the three principles.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Precedence {
    /// One prevails, by the first principle that tells them apart.
    Prevails {
        /// The statute that prevails.
        winner: usize,
        /// The statute that yields.
        loser: usize,
        /// The principle.
        principle: Principle,
    },
    /// No principle tells them apart: the same rank, no decisive
    /// specificity, and effective days that are equal or not both known.
    Tied {
        /// Why, in words.
        reason: String,
    },
}

/// Whether one statute is more specific than another in the derived
/// sense.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpecificityRelation {
    /// Every case in which `narrower` applies is one in which `wider`
    /// applies (solver-reported), and some case in which `wider` applies
    /// is one in which `narrower` does not (replayed).
    MoreSpecific {
        /// The more specific statute.
        narrower: usize,
        /// The more general statute.
        wider: usize,
    },
    /// Each applies exactly where the other does (both directions
    /// solver-reported).
    Equivalent,
    /// Each applies in a case where the other does not (both replayed).
    Incomparable,
    /// A question was not decided; nothing follows from it.
    Undecided {
        /// Why.
        reason: String,
    },
}

/// The derived specificity of two statutes, with the two answers it rests
/// on.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DerivedSpecificity {
    first: usize,
    second: usize,
    first_within_second: SmtAnswer,
    second_within_first: SmtAnswer,
    relation: SpecificityRelation,
}

impl DerivedSpecificity {
    pub(crate) fn new(
        first: usize,
        second: usize,
        first_within_second: SmtAnswer,
        second_within_first: SmtAnswer,
        relation: SpecificityRelation,
    ) -> Self {
        Self {
            first,
            second,
            first_within_second,
            second_within_first,
            relation,
        }
    }

    /// The first statute.
    #[must_use]
    pub fn first(&self) -> usize {
        self.first
    }

    /// The second statute.
    #[must_use]
    pub fn second(&self) -> usize {
        self.second
    }

    /// The answer to "is there a case in which the first applies and the
    /// second does not?" (a case refutes "the first lies within the
    /// second"; "no case" is the solver's word for it).
    #[must_use]
    pub fn first_within_second(&self) -> &SmtAnswer {
        &self.first_within_second
    }

    /// The same question the other way round.
    #[must_use]
    pub fn second_within_first(&self) -> &SmtAnswer {
        &self.second_within_first
    }

    /// The relation.
    #[must_use]
    pub fn relation(&self) -> &SpecificityRelation {
        &self.relation
    }

    /// Whether the relation rests on a "no case" of the solver (more
    /// specific, or equivalent). Only "incomparable" rests on replayed
    /// cases alone.
    #[must_use]
    pub fn rests_on_solver(&self) -> bool {
        matches!(
            self.relation,
            SpecificityRelation::MoreSpecific { .. } | SpecificityRelation::Equivalent
        )
    }
}

/// Two statutes with opposite effects that both apply, and how they
/// compare.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Comparison {
    first: usize,
    second: usize,
    precedence: Precedence,
    specificity: Option<DerivedSpecificity>,
}

impl Comparison {
    pub(crate) fn new(
        first: usize,
        second: usize,
        precedence: Precedence,
        specificity: Option<DerivedSpecificity>,
    ) -> Self {
        Self {
            first,
            second,
            precedence,
            specificity,
        }
    }

    /// The first statute (the lower position).
    #[must_use]
    pub fn first(&self) -> usize {
        self.first
    }

    /// The second statute.
    #[must_use]
    pub fn second(&self) -> usize {
        self.second
    }

    /// How they compare.
    #[must_use]
    pub fn precedence(&self) -> &Precedence {
        &self.precedence
    }

    /// The derived specificity, when it was asked (the derived mode, two
    /// statutes of the same rank).
    #[must_use]
    pub fn specificity(&self) -> Option<&DerivedSpecificity> {
        self.specificity.as_ref()
    }

    /// The statute that prevails and the principle, if one does.
    #[must_use]
    pub fn winner(&self) -> Option<(usize, Principle)> {
        match self.precedence {
            Precedence::Prevails {
                winner, principle, ..
            } => Some((winner, principle)),
            Precedence::Tied { .. } => None,
        }
    }

    /// Whether the comparison rests on the solver's word: lex specialis in
    /// the derived mode decided it, or a derived "equivalent" let it fall
    /// through to lex posterior.
    #[must_use]
    pub fn rests_on_solver(&self) -> bool {
        self.specificity
            .as_ref()
            .is_some_and(DerivedSpecificity::rests_on_solver)
    }
}

/// What the claims of optimality rest on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Optimality {
    /// The solver's answers were confirmed by enumerating every set of
    /// rules of the group in this crate, independently of the solver.
    Enumerated,
    /// The best counts and the forced choices rest on the solver's "no
    /// better set" and "no best set with the other choice". Every set it
    /// returned was checked; its "no" was not.
    SolverReported,
}

/// A statute that yields, to whom and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Yield {
    to: usize,
    principle: Principle,
    settled: bool,
}

impl Yield {
    pub(crate) fn new(to: usize, principle: Principle, settled: bool) -> Self {
        Self {
            to,
            principle,
            settled,
        }
    }

    /// Whether the statute it yields to is kept by every best resolution.
    /// `false` when that statute is itself unresolved (tied with another
    /// statute of its stratum): then the statute yields to whichever of
    /// them a best resolution keeps.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.settled
    }

    /// The statute it yields to.
    #[must_use]
    pub fn to(&self) -> usize {
        self.to
    }

    /// The principle.
    #[must_use]
    pub fn principle(&self) -> Principle {
        self.principle
    }
}

/// What becomes of a statute that applies and conflicts with another that
/// applies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fate {
    /// Kept by every best resolution, by the principles: no opponent it
    /// stands against is set aside by count.
    Prevails,
    /// Kept by every best resolution, but only because opponents that no
    /// principle puts below it (tied with it, or of higher priority) are
    /// [`Fate::SetAsideByCount`]: its prevailing rests on the minimality of
    /// the resolution, not on one of the three principles.
    PrevailsByCount {
        /// The opponents set aside by count that it would otherwise not
        /// prevail over.
        set_aside: Vec<usize>,
    },
    /// Set aside by every best resolution, because statutes of higher
    /// priority oppose it that not every best resolution sets aside; each
    /// [`Yield`] says whether the statute it yields to is itself settled.
    Yields(Vec<Yield>),
    /// Set aside by every best resolution, although no statute of higher
    /// priority that stays opposes it: it is tied with `tied_with`, and
    /// setting it aside lets fewer statutes be set aside. This is the
    /// minimality of the resolution, not one of the three principles.
    SetAsideByCount {
        /// The statutes it is tied with.
        tied_with: Vec<usize>,
    },
    /// Kept by one best resolution and set aside by another: the
    /// principles do not decide it. Never decided arbitrarily.
    Unresolved {
        /// The opposing statutes it is tied with.
        tied_with: Vec<usize>,
        /// Opposing statutes of higher priority that are themselves
        /// unresolved.
        undecided_above: Vec<usize>,
    },
    /// The priorities of its group cannot be put in strata (they go round
    /// in a circle, or a tie joins two statutes one of which prevails
    /// over the other); nothing is claimed.
    Unordered {
        /// Why.
        reason: String,
    },
}

/// One group of statutes connected by conflicts, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentResolution {
    rules: Vec<usize>,
    strata: Vec<Vec<usize>>,
    best: Vec<usize>,
    kept: Vec<usize>,
    optimality: Option<Optimality>,
}

impl ComponentResolution {
    pub(crate) fn new(
        rules: Vec<usize>,
        strata: Vec<Vec<usize>>,
        best: Vec<usize>,
        kept: Vec<usize>,
        optimality: Option<Optimality>,
    ) -> Self {
        Self {
            rules,
            strata,
            best,
            kept,
            optimality,
        }
    }

    /// The statutes of the group.
    #[must_use]
    pub fn rules(&self) -> &[usize] {
        &self.rules
    }

    /// The strata, the highest priority first (empty for an unordered
    /// group).
    #[must_use]
    pub fn strata(&self) -> &[Vec<usize>] {
        &self.strata
    }

    /// The best number of kept statutes per stratum.
    #[must_use]
    pub fn best(&self) -> &[usize] {
        &self.best
    }

    /// The statutes one best resolution keeps (checked).
    #[must_use]
    pub fn kept(&self) -> &[usize] {
        &self.kept
    }

    /// What the optimality rests on; `None` for an unordered group, about
    /// which nothing is claimed.
    #[must_use]
    pub fn optimality(&self) -> Option<Optimality> {
        self.optimality
    }
}

/// The resolution of every conflict among the statutes that apply.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Resolution {
    comparisons: Vec<Comparison>,
    components: Vec<ComponentResolution>,
    fates: Vec<(usize, Fate)>,
}

impl Resolution {
    pub(crate) fn new(
        comparisons: Vec<Comparison>,
        components: Vec<ComponentResolution>,
        fates: Vec<(usize, Fate)>,
    ) -> Self {
        Self {
            comparisons,
            components,
            fates,
        }
    }

    /// Every pair of applying statutes with opposite effects.
    #[must_use]
    pub fn comparisons(&self) -> &[Comparison] {
        &self.comparisons
    }

    /// The groups of statutes connected by conflicts.
    #[must_use]
    pub fn components(&self) -> &[ComponentResolution] {
        &self.components
    }

    /// The fate of every statute in a conflict, by position.
    #[must_use]
    pub fn fates(&self) -> &[(usize, Fate)] {
        &self.fates
    }

    /// The fate of one statute; `None` if it is in no conflict.
    #[must_use]
    pub fn fate(&self, statute: usize) -> Option<&Fate> {
        self.fates
            .iter()
            .find(|(s, _)| *s == statute)
            .map(|(_, f)| f)
    }

    /// The statutes that yield in every best resolution, with to whom and
    /// why.
    #[must_use]
    pub fn yielding(&self) -> Vec<(usize, &[Yield])> {
        self.fates
            .iter()
            .filter_map(|(s, f)| match f {
                Fate::Yields(y) => Some((*s, y.as_slice())),
                _ => None,
            })
            .collect()
    }

    /// The statutes whose fate the principles leave open.
    #[must_use]
    pub fn unresolved(&self) -> Vec<usize> {
        self.fates
            .iter()
            .filter(|(_, f)| matches!(f, Fate::Unresolved { .. } | Fate::Unordered { .. }))
            .map(|(s, _)| *s)
            .collect()
    }

    /// The weakest optimality of the groups (`None` when no group needed
    /// optimising, or a group is unordered).
    #[must_use]
    pub fn optimality(&self) -> Option<Optimality> {
        let mut out = None;
        for c in &self.components {
            match c.optimality {
                None => return None,
                Some(Optimality::SolverReported) => out = Some(Optimality::SolverReported),
                Some(Optimality::Enumerated) => {
                    if out.is_none() {
                        out = Some(Optimality::Enumerated);
                    }
                }
            }
        }
        out
    }
}

/// Why the question stopped without an answer. None of these is a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StallCause {
    /// A solver call was not decided.
    Solver(UnknownReason),
    /// The solver returned a set that breaks a constraint: not believed.
    ModelRejected {
        /// What it breaks.
        detail: String,
    },
    /// The solver contradicted itself or the enumeration: nothing it said
    /// about the group is believed.
    Disagreement {
        /// How.
        detail: String,
    },
    /// The solver calls allowed by
    /// [`crate::smt::priority::PriorityOptions::max_solves`] ran out
    /// (checked before each call of the loop and before each derived
    /// specificity question).
    Budget {
        /// The calls made.
        solves: usize,
    },
    /// A question the resolution needs is not supported.
    Unsupported {
        /// Why.
        detail: String,
    },
}

impl fmt::Display for StallCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Solver(r) => write!(f, "{r}"),
            Self::ModelRejected { detail } => write!(f, "model rejected: {detail}"),
            Self::Disagreement { detail } => write!(f, "disagreement: {detail}"),
            Self::Budget { solves } => write!(f, "the budget of {solves} solver calls ran out"),
            Self::Unsupported { detail } => write!(f, "unsupported: {detail}"),
        }
    }
}

/// Where the question stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Looking for a case of the class in which the competing statutes
    /// all apply.
    Class,
    /// Comparing the derived specificity of two statutes.
    Specificity {
        /// One statute.
        first: usize,
        /// The other.
        second: usize,
    },
    /// Optimising a stratum of a group.
    Stratum {
        /// The statutes of the group.
        rules: Vec<usize>,
        /// The position of the stratum, 0 the highest.
        stratum: usize,
        /// The best number of kept statutes of the stratum shown so far
        /// (by a checked set).
        lower: usize,
        /// The number of statutes of the stratum.
        upper: usize,
    },
    /// Asking whether the choice for a statute is forced.
    Probe {
        /// The statute.
        statute: usize,
    },
    /// Cross-checking a group by enumeration.
    CrossCheck {
        /// The statutes of the group.
        rules: Vec<usize>,
    },
}

/// A question that stopped, with what was established before it did.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Stalled {
    cause: StallCause,
    stage: Stage,
    comparisons: Vec<Comparison>,
    settled: Vec<ComponentResolution>,
    fates: Vec<(usize, Fate)>,
}

impl Stalled {
    pub(crate) fn new(
        cause: StallCause,
        stage: Stage,
        comparisons: Vec<Comparison>,
        settled: Vec<ComponentResolution>,
        fates: Vec<(usize, Fate)>,
    ) -> Self {
        Self {
            cause,
            stage,
            comparisons,
            settled,
            fates,
        }
    }

    /// Why.
    #[must_use]
    pub fn cause(&self) -> &StallCause {
        &self.cause
    }

    /// Where.
    #[must_use]
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    /// The comparisons made before it stopped.
    #[must_use]
    pub fn comparisons(&self) -> &[Comparison] {
        &self.comparisons
    }

    /// The groups resolved before it stopped.
    #[must_use]
    pub fn settled(&self) -> &[ComponentResolution] {
        &self.settled
    }

    /// The fates of the statutes of the settled groups.
    #[must_use]
    pub fn fates(&self) -> &[(usize, Fate)] {
        &self.fates
    }
}

/// A statute whose applicability the case does not decide, while it
/// opposes a statute that applies or is undetermined too.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Undecided {
    statute: usize,
    reasons: Vec<String>,
    opposes: Vec<usize>,
}

impl Undecided {
    pub(crate) fn new(statute: usize, reasons: Vec<String>, opposes: Vec<usize>) -> Self {
        Self {
            statute,
            reasons,
            opposes,
        }
    }

    /// The statute.
    #[must_use]
    pub fn statute(&self) -> usize {
        self.statute
    }

    /// What the evaluator could not decide.
    #[must_use]
    pub fn reasons(&self) -> &[String] {
        &self.reasons
    }

    /// The statutes it opposes that apply or are undetermined.
    #[must_use]
    pub fn opposes(&self) -> &[usize] {
        &self.opposes
    }
}

/// The outcome of a priority question.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Outcome {
    /// Every conflict resolved, as far as the principles go (see each
    /// [`Fate`]).
    Resolved(Resolution),
    /// The case does not decide whether some conflicting statute applies,
    /// so no resolution is claimed.
    Undetermined(Vec<Undecided>),
    /// The solver reported that the class has no case in which the
    /// competing statutes all apply: there is nothing to resolve. The
    /// solver's word, with its core.
    NoCase(Box<SmtAnswer>),
    /// Stopped; see [`Stalled`].
    Unknown(Stalled),
}

/// The answer to a priority question.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PriorityAnswer {
    outcome: Outcome,
    applicability: Vec<Applicability>,
    witness: Option<Witness>,
    class: Option<SmtAnswer>,
    mode: SpecificityMode,
    solves: usize,
}

impl PriorityAnswer {
    pub(crate) fn new(
        outcome: Outcome,
        applicability: Vec<Applicability>,
        witness: Option<Witness>,
        class: Option<SmtAnswer>,
        mode: SpecificityMode,
        solves: usize,
    ) -> Self {
        Self {
            outcome,
            applicability,
            witness,
            class,
            mode,
            solves,
        }
    }

    /// The outcome.
    #[must_use]
    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// The resolution, if every conflict was resolved.
    #[must_use]
    pub fn resolution(&self) -> Option<&Resolution> {
        match &self.outcome {
            Outcome::Resolved(r) => Some(r),
            _ => None,
        }
    }

    /// Where it stopped, if it did.
    #[must_use]
    pub fn stalled(&self) -> Option<&Stalled> {
        match &self.outcome {
            Outcome::Unknown(s) => Some(s),
            _ => None,
        }
    }

    /// What the ordinary evaluator answers for every statute on the case
    /// (the given case, or the witness of the class); empty when no case
    /// was found.
    #[must_use]
    pub fn applicability(&self) -> &[Applicability] {
        &self.applicability
    }

    /// For a class of cases: the case found, replayed through the
    /// evaluator, in which the competing statutes all apply.
    #[must_use]
    pub fn witness(&self) -> Option<&Witness> {
        self.witness.as_ref()
    }

    /// For a class of cases: the answer of the search for the witness.
    #[must_use]
    pub fn class(&self) -> Option<&SmtAnswer> {
        self.class.as_ref()
    }

    /// The notion of specificity used.
    #[must_use]
    pub fn mode(&self) -> SpecificityMode {
        self.mode
    }

    /// The solver calls made, the search for a witness and the derived
    /// specificity included.
    #[must_use]
    pub fn solves(&self) -> usize {
        self.solves
    }

    /// Whether the resolution rests on nothing the solver merely
    /// reported: every group cross-checked by enumeration (or needing no
    /// optimisation), no comparison resting on a derived implication, no
    /// group unordered, and, for a class, a replayed witness. An unknown,
    /// an undetermined case or a "no case" is never verified.
    ///
    /// A verified resolution may still leave tied statutes
    /// [`Fate::Unresolved`]: that no principle decides between them is
    /// then itself checked. [`PriorityAnswer::is_established`] asks for
    /// more.
    #[must_use]
    pub fn is_verified(&self) -> bool {
        let Outcome::Resolved(r) = &self.outcome else {
            return false;
        };
        let groups = r
            .components
            .iter()
            .all(|c| c.optimality == Some(Optimality::Enumerated));
        let comparisons = r.comparisons.iter().all(|c| !c.rests_on_solver());
        let ordered = r
            .fates
            .iter()
            .all(|(_, f)| !matches!(f, Fate::Unordered { .. }));
        let class = self.class.is_none() || self.witness.is_some();
        groups && comparisons && ordered && class
    }

    /// Whether the conflicts are resolved and the resolution rests on
    /// nothing the solver merely reported: [`PriorityAnswer::is_verified`],
    /// and besides every conflict resolved - no statute
    /// [`Fate::Unresolved`]. A tie that no principle decides is reported
    /// truthfully, and is not an established resolution.
    #[must_use]
    pub fn is_established(&self) -> bool {
        let resolved = match &self.outcome {
            Outcome::Resolved(r) => r
                .fates
                .iter()
                .all(|(_, f)| !matches!(f, Fate::Unresolved { .. })),
            _ => false,
        };
        resolved && self.is_verified()
    }
}
