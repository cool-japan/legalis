//! How a priority question is asked: which notion of specificity, and the
//! budgets of the stratified loop.

/// Which notion of "more specific" lex specialis uses.
///
/// ```
/// use legalis_formal::smt::priority::{PriorityOptions, SpecificityMode};
///
/// let options = PriorityOptions::default().with_specificity(SpecificityMode::Derived);
/// assert_eq!(options.specificity(), SpecificityMode::Derived);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SpecificityMode {
    /// The standing data of the statutes: the number of conditions in the
    /// preconditions ([`legalis_core::formal::Standing::specificity`]),
    /// the more prevailing. This is the number
    /// [`legalis_core::StatuteConflictAnalyzer`] compares too.
    #[default]
    Standing,
    /// The derived notion: statute A is more specific than statute B when
    /// every case in which A applies is one in which B applies, and some
    /// case in which B applies is one in which A does not. The first half
    /// is a "no case" answer of the solver (solver-reported, with its
    /// core), the second a replayed case. A pair that is not comparable
    /// this way is not decided by lex specialis and falls through to lex
    /// posterior.
    Derived,
}

/// The options of a priority question.
///
/// ```
/// use legalis_formal::smt::priority::PriorityOptions;
///
/// let options = PriorityOptions::default().with_max_enumerated(0).with_max_solves(64);
/// assert_eq!(options.max_enumerated(), 0);
/// assert_eq!(options.max_solves(), 64);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PriorityOptions {
    specificity: SpecificityMode,
    max_enumerated: usize,
    max_solves: usize,
}

/// The largest component that is ever cross-checked by enumeration: 2^20
/// sets of rules.
pub const MAX_ENUMERATED: usize = 20;

impl Default for PriorityOptions {
    /// Specificity from the standing data, enumeration of components of
    /// up to 12 rules, a budget of 4 096 solver calls.
    fn default() -> Self {
        Self {
            specificity: SpecificityMode::Standing,
            max_enumerated: 12,
            max_solves: 4096,
        }
    }
}

impl PriorityOptions {
    /// The notion of specificity.
    #[must_use]
    pub fn specificity(&self) -> SpecificityMode {
        self.specificity
    }

    /// The largest group of conflicting rules whose solver answers are
    /// cross-checked by enumerating every set of rules (never more than
    /// [`MAX_ENUMERATED`]).
    #[must_use]
    pub fn max_enumerated(&self) -> usize {
        self.max_enumerated
    }

    /// The budget of solver calls. Every call of the stratified loop takes
    /// one and is refused when none is left; a question of the checker
    /// (the search for a witness of a class, each derived specificity
    /// question) is started only while some budget is left and is charged
    /// afterwards with the calls it made, which the engine's
    /// [`crate::smt::SmtLimits`] bound (core minimisation included). When
    /// the budget runs out the answer is unknown.
    #[must_use]
    pub fn max_solves(&self) -> usize {
        self.max_solves
    }

    /// Uses this notion of specificity.
    #[must_use]
    pub fn with_specificity(mut self, specificity: SpecificityMode) -> Self {
        self.specificity = specificity;
        self
    }

    /// Cross-checks groups of up to `rules` conflicting rules by
    /// enumeration (capped at [`MAX_ENUMERATED`]); 0 switches the cross
    /// check off.
    #[must_use]
    pub fn with_max_enumerated(mut self, rules: usize) -> Self {
        self.max_enumerated = rules.min(MAX_ENUMERATED);
        self
    }

    /// Allows at most `solves` solver calls.
    #[must_use]
    pub fn with_max_solves(mut self, solves: usize) -> Self {
        self.max_solves = solves;
        self
    }
}
