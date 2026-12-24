//! Auto-generated module
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use chrono::{DateTime, NaiveDate, Utc};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::types::{
    ConflictResolution, Contradiction, Effect, EntailmentResult, ErrorSeverity, ValidationError,
};
use super::types_3::{
    AttributeBasedContext, ConflictReason, ContradictionType, DiagnosticContext, EffectType,
};
use super::types_5::Condition;
use super::types_6::Statute;

/// Statute conflict analyzer.
///
/// Provides methods to detect and resolve conflicts between statutes
/// using established legal principles.
pub struct StatuteConflictAnalyzer;
impl StatuteConflictAnalyzer {
    /// Analyzes two statutes for conflicts and determines which should prevail.
    ///
    /// Uses the following hierarchy of resolution principles:
    /// 1. Explicit amendment relationships
    /// 2. Temporal precedence (newer laws)
    /// 3. Specificity (more specific laws)
    /// 4. Hierarchy (jurisdictional authority)
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, StatuteConflictAnalyzer, TemporalValidity};
    /// use chrono::NaiveDate;
    ///
    /// let old_law = Statute::new("old-1", "Old Law", Effect::new(EffectType::Grant, "Old grant"))
    ///     .with_temporal_validity(
    ///         TemporalValidity::new()
    ///             .with_effective_date(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap())
    ///     )
    ///     .with_version(1);
    ///
    /// let new_law = Statute::new("new-1", "New Law", Effect::new(EffectType::Grant, "New grant"))
    ///     .with_temporal_validity(
    ///         TemporalValidity::new()
    ///             .with_effective_date(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap())
    ///     )
    ///     .with_version(1);
    ///
    /// let resolution = StatuteConflictAnalyzer::resolve(&old_law, &new_law);
    /// // New law prevails by temporal precedence
    /// ```
    pub fn resolve(first: &Statute, second: &Statute) -> ConflictResolution {
        if !Self::has_conflict(first, second) {
            return ConflictResolution::NoConflict;
        }
        if let Some(resolution) = Self::check_temporal_precedence(first, second) {
            return resolution;
        }
        if let Some(resolution) = Self::check_specificity(first, second) {
            return resolution;
        }
        if let Some(resolution) = Self::check_hierarchy(first, second) {
            return resolution;
        }
        ConflictResolution::Unresolvable(
            "Statutes conflict but resolution requires human judgment".to_string(),
        )
    }
    /// Checks if two statutes have conflicting effects.
    fn has_conflict(first: &Statute, second: &Statute) -> bool {
        use EffectType::*;
        matches!(
            (&first.effect.effect_type, &second.effect.effect_type),
            (Grant, Prohibition)
                | (Grant, Revoke)
                | (Prohibition, Grant)
                | (Revoke, Grant)
                | (Obligation, Prohibition)
                | (Prohibition, Obligation)
        )
    }
    /// Applies lex posterior (later law prevails).
    fn check_temporal_precedence(first: &Statute, second: &Statute) -> Option<ConflictResolution> {
        let first_date = first.temporal_validity.effective_date?;
        let second_date = second.temporal_validity.effective_date?;
        if first_date > second_date {
            Some(ConflictResolution::FirstPrevails(
                ConflictReason::TemporalPrecedence,
            ))
        } else if second_date > first_date {
            Some(ConflictResolution::SecondPrevails(
                ConflictReason::TemporalPrecedence,
            ))
        } else {
            None
        }
    }
    /// Applies lex specialis (more specific law prevails).
    ///
    /// A statute is considered more specific if it has more preconditions.
    fn check_specificity(first: &Statute, second: &Statute) -> Option<ConflictResolution> {
        let first_specificity = Self::calculate_specificity(first);
        let second_specificity = Self::calculate_specificity(second);
        if first_specificity > second_specificity {
            Some(ConflictResolution::FirstPrevails(
                ConflictReason::Specificity,
            ))
        } else if second_specificity > first_specificity {
            Some(ConflictResolution::SecondPrevails(
                ConflictReason::Specificity,
            ))
        } else {
            None
        }
    }
    /// Calculates specificity score based on number and complexity of conditions.
    fn calculate_specificity(statute: &Statute) -> usize {
        statute
            .preconditions
            .iter()
            .map(|c| c.count_conditions())
            .sum()
    }
    /// Applies lex superior (higher authority prevails).
    ///
    /// Uses jurisdiction hierarchy: federal > state > local
    fn check_hierarchy(first: &Statute, second: &Statute) -> Option<ConflictResolution> {
        let first_level = Self::jurisdiction_level(&first.jurisdiction);
        let second_level = Self::jurisdiction_level(&second.jurisdiction);
        if first_level > second_level {
            Some(ConflictResolution::FirstPrevails(ConflictReason::Hierarchy))
        } else if second_level > first_level {
            Some(ConflictResolution::SecondPrevails(
                ConflictReason::Hierarchy,
            ))
        } else {
            None
        }
    }
    /// Determines jurisdiction hierarchy level.
    ///
    /// Higher number = higher authority
    pub fn jurisdiction_level(jurisdiction: &Option<String>) -> u32 {
        jurisdiction.as_ref().map_or(0, |j| {
            if j.to_lowercase().contains("federal") || j.to_lowercase().contains("national") {
                3
            } else if j.to_lowercase().contains("state") || j.to_lowercase().contains("provincial")
            {
                2
            } else if j.to_lowercase().contains("local") || j.to_lowercase().contains("municipal") {
                1
            } else {
                if j.len() <= 3 && j.chars().all(|c| c.is_ascii_uppercase()) {
                    3
                } else if j.contains('-') {
                    2
                } else {
                    0
                }
            }
        })
    }
    /// Checks if a statute is still in effect on a given date.
    pub fn is_in_effect(statute: &Statute, date: NaiveDate) -> bool {
        statute.temporal_validity.is_active(date)
    }
    /// Finds which statutes from a set apply to a given date and resolves conflicts.
    ///
    /// Returns statutes in order of precedence (highest priority first).
    pub fn resolve_conflicts_at_date(statutes: &[Statute], date: NaiveDate) -> Vec<&Statute> {
        let mut active: Vec<&Statute> = statutes
            .iter()
            .filter(|s| Self::is_in_effect(s, date))
            .collect();
        active.sort_by(|a, b| {
            let date_cmp = b
                .temporal_validity
                .effective_date
                .cmp(&a.temporal_validity.effective_date);
            if date_cmp != std::cmp::Ordering::Equal {
                return date_cmp;
            }
            let spec_cmp = Self::calculate_specificity(b).cmp(&Self::calculate_specificity(a));
            if spec_cmp != std::cmp::Ordering::Equal {
                return spec_cmp;
            }
            Self::jurisdiction_level(&b.jurisdiction)
                .cmp(&Self::jurisdiction_level(&a.jurisdiction))
        });
        active
    }
    /// Detects contradictions across a set of statutes.
    ///
    /// Two statutes contradict when their effects conflict (the same
    /// description with Grant and Revoke, or Obligation and Prohibition) and
    /// there is a context in which both apply (periods of validity,
    /// preconditions and exceptions), decided exactly by
    /// [`crate::contradiction::analyze_contradictions`]; the description
    /// names a witness context. A pair whose overlap the exact procedure
    /// does not decide is reported too, with [`ErrorSeverity::Warning`] and
    /// a description saying that it may contradict and why it was not
    /// decided; use [`Self::analyze_contradictions`] to tell the two apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, StatuteConflictAnalyzer, Condition, ComparisonOp};
    ///
    /// let grant = Statute::new("grant-1", "Grant Right", Effect::new(EffectType::Grant, "Voting"))
    ///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    ///
    /// let revoke = Statute::new("revoke-1", "Revoke Right", Effect::new(EffectType::Revoke, "Voting"))
    ///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    ///
    /// let statutes = vec![grant, revoke];
    /// let contradictions = StatuteConflictAnalyzer::detect_contradictions(&statutes);
    ///
    /// assert_eq!(contradictions.len(), 1);
    /// ```
    #[must_use]
    pub fn detect_contradictions(statutes: &[Statute]) -> Vec<Contradiction> {
        let report = crate::contradiction::analyze_contradictions(statutes);
        let mut contradictions = report.contradictions;
        contradictions.extend(report.undecided.into_iter().map(|u| Contradiction {
            description: format!(
                "Statutes '{}' and '{}' have conflicting effects and may contradict; their overlap was not decided: {}",
                u.statute_a_id, u.statute_b_id, u.reason
            ),
            statute_a_id: u.statute_a_id,
            statute_b_id: u.statute_b_id,
            contradiction_type: ContradictionType::ConflictingEffects,
            severity: ErrorSeverity::Warning,
        }));
        contradictions
    }
    /// The full result of the exact contradiction analysis: contradictions
    /// with witnesses, and pairs whose overlap was not decided (see
    /// [`crate::contradiction`]).
    #[must_use]
    pub fn analyze_contradictions(
        statutes: &[Statute],
    ) -> crate::contradiction::ContradictionReport {
        crate::contradiction::analyze_contradictions(statutes)
    }
}
/// Recurrence patterns for temporal effects.
///
/// The meaning of each pattern, and of `Custom` descriptions (five-field
/// cron expressions and RFC 5545 `RRULE`s), is defined in
/// [`crate::recurrence`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub enum RecurrencePattern {
    /// Recurs daily.
    Daily,
    /// Recurs weekly (every N weeks, N >= 1).
    Weekly { interval: u32 },
    /// Recurs monthly (every N months, N >= 1, on the same day; months
    /// without that day are skipped).
    Monthly { interval: u32 },
    /// Recurs yearly (every N years, N >= 1, on the same date).
    Yearly { interval: u32 },
    /// Recurs on specific days of week (0=Sunday, 6=Saturday).
    DaysOfWeek { days: Vec<u32> },
    /// A five-field cron expression (`"0 0 1 * *"`) or an RFC 5545
    /// recurrence rule (`"FREQ=YEARLY;INTERVAL=2"`); see
    /// [`crate::recurrence::CustomRule::parse`].
    Custom { description: String },
}
impl RecurrencePattern {
    /// Checks if the pattern matches a given date.
    ///
    /// `false` for an invalid pattern (interval 0, a `Custom` description
    /// that does not parse); [`Self::try_matches`] reports why. `Daily` and
    /// `DaysOfWeek` do not look at `start`; the other patterns never match
    /// before it.
    #[must_use]
    pub fn matches(&self, date: NaiveDate, start: NaiveDate) -> bool {
        self.try_matches(date, start).unwrap_or(false)
    }
    /// [`Self::matches`] with invalid patterns reported.
    ///
    /// # Errors
    ///
    /// [`crate::recurrence::RecurrenceError`].
    pub fn try_matches(
        &self,
        date: NaiveDate,
        start: NaiveDate,
    ) -> Result<bool, crate::recurrence::RecurrenceError> {
        crate::recurrence::matches(self, date, start)
    }
    /// Checks that the pattern is valid.
    ///
    /// # Errors
    ///
    /// [`crate::recurrence::RecurrenceError`] for interval 0 and `Custom`
    /// descriptions that do not parse.
    pub fn validate(&self) -> Result<(), crate::recurrence::RecurrenceError> {
        crate::recurrence::validate(self)
    }
    /// Finds the next occurrence after a given date (not before `start`,
    /// not after `end`).
    ///
    /// The search is exact (see [`crate::recurrence`]): `None` means there
    /// is no further occurrence up to `end`, or the pattern is invalid
    /// ([`Self::try_next_occurrence`] tells the two apart).
    #[must_use]
    pub fn next_occurrence(
        &self,
        after: NaiveDate,
        start: NaiveDate,
        end: Option<NaiveDate>,
    ) -> Option<NaiveDate> {
        self.try_next_occurrence(after, start, end).ok().flatten()
    }
    /// [`Self::next_occurrence`] with invalid patterns reported.
    ///
    /// # Errors
    ///
    /// [`crate::recurrence::RecurrenceError`].
    pub fn try_next_occurrence(
        &self,
        after: NaiveDate,
        start: NaiveDate,
        end: Option<NaiveDate>,
    ) -> Result<Option<NaiveDate>, crate::recurrence::RecurrenceError> {
        crate::recurrence::next_occurrence(self, after, start, end)
    }
}
/// Enhanced validation error with diagnostic context.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DiagnosticValidationError {
    /// The base validation error
    pub error: ValidationError,
    /// Diagnostic context
    pub context: DiagnosticContext,
}
impl DiagnosticValidationError {
    /// Creates a new diagnostic validation error.
    #[must_use]
    pub fn new(error: ValidationError) -> Self {
        Self {
            error,
            context: DiagnosticContext::new(),
        }
    }
    /// Adds diagnostic context.
    #[must_use]
    pub fn with_context(mut self, context: DiagnosticContext) -> Self {
        self.context = context;
        self
    }
    /// Gets the error code.
    #[must_use]
    pub fn error_code(&self) -> &str {
        self.error.error_code()
    }
    /// Gets the error severity.
    #[must_use]
    pub fn severity(&self) -> ErrorSeverity {
        self.error.severity()
    }
    /// Gets a suggestion for fixing the error.
    #[must_use]
    pub fn suggestion(&self) -> Option<&str> {
        self.error.suggestion()
    }
}
/// Effect dependency graph for tracking and detecting cycles.
///
/// Tracks dependencies between effects to ensure proper ordering
/// and detect circular dependencies.
///
/// # Example
/// ```
/// # use legalis_core::{Effect, EffectDependencyGraph};
/// let mut graph = EffectDependencyGraph::new();
/// let e1 = Effect::grant("base access");
/// let e2 = Effect::grant("extended access");
/// let e3 = Effect::obligation("reporting");
///
/// graph.add_effect("e1".to_string(), e1);
/// graph.add_effect("e2".to_string(), e2);
/// graph.add_effect("e3".to_string(), e3);
///
/// graph.add_dependency("e2", "e1"); // e2 depends on e1
/// graph.add_dependency("e3", "e2"); // e3 depends on e2
///
/// assert!(!graph.has_cycle());
/// assert_eq!(graph.topological_sort().unwrap(), vec!["e1", "e2", "e3"]);
/// ```
#[derive(Debug, Clone)]
pub struct EffectDependencyGraph {
    /// Effects indexed by ID.
    pub(super) effects: std::collections::HashMap<String, Effect>,
    /// Dependencies: effect_id -> list of effect_ids it depends on.
    pub(super) dependencies: std::collections::HashMap<String, Vec<String>>,
}
impl EffectDependencyGraph {
    /// Creates a new empty dependency graph.
    #[must_use]
    pub fn new() -> Self {
        Self {
            effects: std::collections::HashMap::new(),
            dependencies: std::collections::HashMap::new(),
        }
    }
    /// Adds an effect to the graph.
    pub fn add_effect(&mut self, id: String, effect: Effect) {
        self.effects.insert(id.clone(), effect);
        self.dependencies.entry(id).or_default();
    }
    /// Adds a dependency: `from` depends on `to`.
    ///
    /// Returns an error if it would create a cycle.
    pub fn add_dependency(&mut self, from: &str, to: &str) -> Result<(), String> {
        if !self.effects.contains_key(from) {
            return Err(format!("Effect '{}' not found", from));
        }
        if !self.effects.contains_key(to) {
            return Err(format!("Effect '{}' not found", to));
        }
        self.dependencies
            .entry(from.to_string())
            .or_default()
            .push(to.to_string());
        if self.has_cycle() {
            if let Some(deps) = self.dependencies.get_mut(from) {
                deps.retain(|d| d != to);
            }
            return Err(format!(
                "Adding dependency {} -> {} would create a cycle",
                from, to
            ));
        }
        Ok(())
    }
    /// Checks if the graph contains a cycle.
    #[must_use]
    pub fn has_cycle(&self) -> bool {
        let mut visited = std::collections::HashSet::new();
        let mut rec_stack = std::collections::HashSet::new();
        for node in self.effects.keys() {
            if self.has_cycle_util(node, &mut visited, &mut rec_stack) {
                return true;
            }
        }
        false
    }
    /// Helper function for cycle detection (DFS).
    fn has_cycle_util(
        &self,
        node: &str,
        visited: &mut std::collections::HashSet<String>,
        rec_stack: &mut std::collections::HashSet<String>,
    ) -> bool {
        if rec_stack.contains(node) {
            return true;
        }
        if visited.contains(node) {
            return false;
        }
        visited.insert(node.to_string());
        rec_stack.insert(node.to_string());
        if let Some(deps) = self.dependencies.get(node) {
            for dep in deps {
                if self.has_cycle_util(dep, visited, rec_stack) {
                    return true;
                }
            }
        }
        rec_stack.remove(node);
        false
    }
    /// Returns a topological sort of the effects (dependency order).
    ///
    /// Returns None if there's a cycle.
    #[must_use]
    pub fn topological_sort(&self) -> Option<Vec<String>> {
        if self.has_cycle() {
            return None;
        }
        let mut visited = std::collections::HashSet::new();
        let mut stack = Vec::new();
        for node in self.effects.keys() {
            if !visited.contains(node) {
                self.topological_sort_util(node, &mut visited, &mut stack);
            }
        }
        Some(stack)
    }
    /// Helper for topological sort (DFS).
    fn topological_sort_util(
        &self,
        node: &str,
        visited: &mut std::collections::HashSet<String>,
        stack: &mut Vec<String>,
    ) {
        visited.insert(node.to_string());
        if let Some(deps) = self.dependencies.get(node) {
            for dep in deps {
                if !visited.contains(dep) {
                    self.topological_sort_util(dep, visited, stack);
                }
            }
        }
        stack.push(node.to_string());
    }
    /// Gets an effect by ID.
    #[must_use]
    pub fn get_effect(&self, id: &str) -> Option<&Effect> {
        self.effects.get(id)
    }
    /// Returns the number of effects in the graph.
    #[must_use]
    pub fn len(&self) -> usize {
        self.effects.len()
    }
    /// Checks if the graph is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }
}
/// Comparison operators for conditions.
///
/// Used in conditions to compare numeric values (age, income, duration, etc.).
///
/// # Examples
///
/// ```
/// use legalis_core::ComparisonOp;
///
/// let op = ComparisonOp::GreaterOrEqual;
/// assert_eq!(format!("{}", op), ">=");
///
/// let eq = ComparisonOp::Equal;
/// assert_eq!(format!("{}", eq), "==");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub enum ComparisonOp {
    Equal,
    NotEqual,
    GreaterThan,
    GreaterOrEqual,
    LessThan,
    LessOrEqual,
}
impl ComparisonOp {
    /// Returns the inverse of this comparison operator.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::ComparisonOp;
    ///
    /// assert_eq!(ComparisonOp::GreaterThan.inverse(), ComparisonOp::LessOrEqual);
    /// assert_eq!(ComparisonOp::Equal.inverse(), ComparisonOp::NotEqual);
    /// ```
    #[must_use]
    pub const fn inverse(&self) -> Self {
        match self {
            Self::Equal => Self::NotEqual,
            Self::NotEqual => Self::Equal,
            Self::GreaterThan => Self::LessOrEqual,
            Self::GreaterOrEqual => Self::LessThan,
            Self::LessThan => Self::GreaterOrEqual,
            Self::LessOrEqual => Self::GreaterThan,
        }
    }
    /// Returns true if this is an equality check (Equal or NotEqual).
    #[must_use]
    pub const fn is_equality(&self) -> bool {
        matches!(self, Self::Equal | Self::NotEqual)
    }
    /// Returns true if this is an ordering comparison.
    #[must_use]
    pub const fn is_ordering(&self) -> bool {
        !self.is_equality()
    }
    /// Compares two u32 values using this operator.
    #[must_use]
    pub const fn compare_u32(&self, left: u32, right: u32) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::GreaterThan => left > right,
            Self::GreaterOrEqual => left >= right,
            Self::LessThan => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
    /// Compares two u64 values using this operator.
    #[must_use]
    pub const fn compare_u64(&self, left: u64, right: u64) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::GreaterThan => left > right,
            Self::GreaterOrEqual => left >= right,
            Self::LessThan => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
    /// Compares two i64 values using this operator.
    #[must_use]
    pub const fn compare_i64(&self, left: i64, right: i64) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::GreaterThan => left > right,
            Self::GreaterOrEqual => left >= right,
            Self::LessThan => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
    /// Compares two f64 values using this operator.
    ///
    /// Equality is tolerant: a relative tolerance with an absolute floor,
    /// defined once in [`crate::numeric`]. The orderings agree with it, so
    /// two values that compare equal also satisfy `>=` and `<=` and neither
    /// `>` nor `<`. NaN satisfies only `!=`.
    ///
    /// ```
    /// use legalis_core::ComparisonOp;
    /// // 300000.30000000005 vs 300000.3 (unequal under an absolute f64::EPSILON)
    /// assert!(ComparisonOp::Equal.compare_f64(100_000.1 + 200_000.2, 300_000.3));
    /// assert!(!ComparisonOp::GreaterThan.compare_f64(100_000.1 + 200_000.2, 300_000.3));
    /// assert!(!ComparisonOp::GreaterThan.compare_f64(0.1 + 0.2, 0.3));
    /// ```
    #[must_use]
    pub fn compare_f64(&self, left: f64, right: f64) -> bool {
        use crate::numeric::{approx_eq, approx_ge, approx_gt, approx_le, approx_lt};
        match self {
            Self::Equal => approx_eq(left, right),
            Self::NotEqual => !approx_eq(left, right),
            Self::GreaterThan => approx_gt(left, right),
            Self::GreaterOrEqual => approx_ge(left, right),
            Self::LessThan => approx_lt(left, right),
            Self::LessOrEqual => approx_le(left, right),
        }
    }
}
/// Subsumption analyzer for determining if one statute subsumes another.
///
/// In legal reasoning, statute A subsumes statute B if:
/// - A and B have the same legal effect
/// - B's conditions are more specific than (or equal to) A's conditions
/// - Whenever B applies, A also applies (but not necessarily vice versa)
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, Condition, ComparisonOp, SubsumptionAnalyzer};
///
/// // General statute: anyone over 18 can vote
/// let general = Statute::new("vote-general", "Voting Rights", Effect::grant("vote"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
///
/// // Specific statute: citizens over 18 can vote (more specific)
/// let specific = Statute::new("vote-citizen", "Citizen Voting", Effect::grant("vote"))
///     .with_precondition(
///         Condition::age(ComparisonOp::GreaterOrEqual, 18)
///             .and(Condition::has_attribute("citizenship"))
///     );
///
/// // General subsumes specific
/// assert!(SubsumptionAnalyzer::subsumes(&general, &specific));
/// assert!(!SubsumptionAnalyzer::subsumes(&specific, &general));
/// ```
pub struct SubsumptionAnalyzer;
impl SubsumptionAnalyzer {
    /// Checks if statute A subsumes statute B: equal effect type and
    /// description, and B's preconditions entail A's (wherever every
    /// precondition of B evaluates to true, every precondition of A does).
    ///
    /// `false` also when the entailment is not decided; see
    /// [`Self::try_subsumes`]. Unlike [`crate::Statute::subsumes`] this
    /// compares only effect type, description and preconditions (not effect
    /// parameters, jurisdiction, exceptions or periods of validity).
    #[must_use]
    pub fn subsumes(a: &Statute, b: &Statute) -> bool {
        Self::try_subsumes(a, b).unwrap_or(false)
    }
    /// [`Self::subsumes`] with undecided cases reported.
    ///
    /// The entailment between the preconditions is decided exactly by
    /// [`crate::quantum::entailment`]. When that procedure refuses (a
    /// `Pattern`, `Calculation`, `Threshold`, `Fuzzy` or `Temporal` atom, or
    /// a problem too large), a sound syntactic test is tried: every
    /// precondition of A must be equivalent to, or weaker on the same
    /// quantity than, a precondition of B or a conjunct of one (a part of
    /// an `Or` counts only when both sides imply it; nothing under `Not`
    /// counts).
    ///
    /// # Errors
    ///
    /// [`crate::subsumption::SubsumptionError::Undecidable`] when neither
    /// test establishes the answer.
    pub fn try_subsumes(
        a: &Statute,
        b: &Statute,
    ) -> Result<bool, crate::subsumption::SubsumptionError> {
        if !Self::effects_compatible(&a.effect, &b.effect) {
            return Ok(false);
        }
        let premise = crate::quantum::entailment::Conjunction {
            positive: b.preconditions.iter().collect(),
            negative: Vec::new(),
        };
        let hypothesis = crate::quantum::entailment::Conjunction {
            positive: a.preconditions.iter().collect(),
            negative: Vec::new(),
        };
        match crate::quantum::entailment::decide_conjunctions(&premise, &hypothesis) {
            Ok(check) => Ok(check.entailed),
            Err(e) => {
                if Self::conditions_subsume(&a.preconditions, &b.preconditions) {
                    Ok(true)
                } else {
                    Err(e.into())
                }
            }
        }
    }
    /// Checks if effects are compatible for subsumption.
    fn effects_compatible(a: &Effect, b: &Effect) -> bool {
        a.effect_type == b.effect_type && a.description == b.description
    }
    /// Sound syntactic test: every condition of A is implied by a condition
    /// of B. The test recurses over the conditions, so for a condition
    /// nested deeper than [`crate::MAX_CONDITION_DEPTH`] it establishes
    /// nothing (`false`: subsumption is not shown).
    fn conditions_subsume(a_conds: &[Condition], b_conds: &[Condition]) -> bool {
        if crate::nesting::any_too_deep(a_conds.iter().chain(b_conds)) {
            return false;
        }
        a_conds.iter().all(|a_cond| {
            b_conds
                .iter()
                .any(|b_cond| Self::implied_by(a_cond, b_cond))
        })
    }
    /// Whether `cond` evaluating to true guarantees that `target` does.
    fn implied_by(target: &Condition, cond: &Condition) -> bool {
        if Self::conditions_equivalent(target, cond)
            || Self::condition_subsumes_condition(target, cond)
        {
            return true;
        }
        match cond {
            Condition::And(left, right) => {
                Self::implied_by(target, left) || Self::implied_by(target, right)
            }
            Condition::Or(left, right) => {
                Self::implied_by(target, left) && Self::implied_by(target, right)
            }
            _ => false,
        }
    }
    /// Checks if condition A subsumes condition B (B is stricter than A).
    fn condition_subsumes_condition(a: &Condition, b: &Condition) -> bool {
        match (a, b) {
            (
                Condition::Age {
                    operator: op_a,
                    value: val_a,
                },
                Condition::Age {
                    operator: op_b,
                    value: val_b,
                },
            ) => match (op_a, op_b) {
                (ComparisonOp::GreaterOrEqual, ComparisonOp::GreaterOrEqual) => val_b >= val_a,
                (ComparisonOp::LessOrEqual, ComparisonOp::LessOrEqual) => val_b <= val_a,
                _ => false,
            },
            (
                Condition::Income {
                    operator: op_a,
                    value: val_a,
                },
                Condition::Income {
                    operator: op_b,
                    value: val_b,
                },
            ) => match (op_a, op_b) {
                (ComparisonOp::LessThan, ComparisonOp::LessThan) => val_b <= val_a,
                (ComparisonOp::GreaterThan, ComparisonOp::GreaterThan) => val_b >= val_a,
                _ => false,
            },
            (
                Condition::Percentage {
                    operator: op_a,
                    value: val_a,
                    context: ctx_a,
                },
                Condition::Percentage {
                    operator: op_b,
                    value: val_b,
                    context: ctx_b,
                },
            ) => {
                if ctx_a != ctx_b {
                    return false;
                }
                match (op_a, op_b) {
                    (ComparisonOp::GreaterOrEqual, ComparisonOp::GreaterOrEqual) => val_b >= val_a,
                    (ComparisonOp::LessOrEqual, ComparisonOp::LessOrEqual) => val_b <= val_a,
                    _ => false,
                }
            }
            (Condition::And(a_left, a_right), Condition::And(b_left, b_right)) => {
                Self::condition_subsumes_condition(a_left, b_left)
                    && Self::condition_subsumes_condition(a_right, b_right)
            }
            _ => false,
        }
    }
    /// Checks if two conditions are logically equivalent.
    fn conditions_equivalent(a: &Condition, b: &Condition) -> bool {
        match (a, b) {
            (
                Condition::Age {
                    operator: op_a,
                    value: val_a,
                },
                Condition::Age {
                    operator: op_b,
                    value: val_b,
                },
            ) => op_a == op_b && val_a == val_b,
            (
                Condition::Income {
                    operator: op_a,
                    value: val_a,
                },
                Condition::Income {
                    operator: op_b,
                    value: val_b,
                },
            ) => op_a == op_b && val_a == val_b,
            (Condition::HasAttribute { key: key_a }, Condition::HasAttribute { key: key_b }) => {
                key_a == key_b
            }
            (
                Condition::AttributeEquals {
                    key: key_a,
                    value: val_a,
                },
                Condition::AttributeEquals {
                    key: key_b,
                    value: val_b,
                },
            ) => key_a == key_b && val_a == val_b,
            (
                Condition::Geographic {
                    region_type: rt_a,
                    region_id: rid_a,
                },
                Condition::Geographic {
                    region_type: rt_b,
                    region_id: rid_b,
                },
            ) => rt_a == rt_b && rid_a == rid_b,
            // Structurally equal conditions are equivalent.
            _ => a == b,
        }
    }
    /// Finds all statutes that are subsumed by the given statute.
    ///
    /// Returns statutes that are more specific than the given statute.
    #[must_use]
    pub fn find_subsumed<'a>(statute: &Statute, candidates: &'a [Statute]) -> Vec<&'a Statute> {
        candidates
            .iter()
            .filter(|candidate| candidate.id != statute.id && Self::subsumes(statute, candidate))
            .collect()
    }
    /// Finds all statutes that subsume the given statute.
    ///
    /// Returns statutes that are more general than the given statute.
    #[must_use]
    pub fn find_subsuming<'a>(statute: &Statute, candidates: &'a [Statute]) -> Vec<&'a Statute> {
        candidates
            .iter()
            .filter(|candidate| candidate.id != statute.id && Self::subsumes(candidate, statute))
            .collect()
    }
}
/// Entity relationship types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub enum RelationshipType {
    /// Parent-child relationship
    ParentChild,
    /// Spousal relationship
    Spouse,
    /// Employment relationship
    Employment,
    /// Guardianship
    Guardian,
    /// Business ownership
    BusinessOwner,
    /// Contractual relationship
    Contractual,
}
/// Legal entailment engine that determines what conclusions follow from statutes and facts.
///
/// Given a set of statutes and an evaluation context, the entailment engine:
/// 1. Evaluates each statute's preconditions
/// 2. Applies statutes whose conditions are met
/// 3. Returns the resulting legal effects
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, Condition, ComparisonOp};
/// use legalis_core::{EntailmentEngine, AttributeBasedContext};
/// use std::collections::HashMap;
///
/// let voting_statute = Statute::new("vote", "Voting Rights", Effect::grant("vote"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
///
/// let tax_credit = Statute::new("tax", "Tax Credit", Effect::grant("tax_credit"))
///     .with_precondition(Condition::income(ComparisonOp::LessThan, 50000));
///
/// let mut attributes = HashMap::new();
/// attributes.insert("age".to_string(), "25".to_string());
/// attributes.insert("income".to_string(), "45000".to_string());
/// let context = AttributeBasedContext::new(attributes);
///
/// let statutes = vec![voting_statute, tax_credit];
/// let engine = EntailmentEngine::new(statutes);
/// let results = engine.entail(&context);
///
/// // Both statutes apply
/// assert_eq!(results.len(), 2);
/// assert!(results.iter().all(|r| r.conditions_satisfied));
/// ```
#[derive(Debug, Clone)]
pub struct EntailmentEngine {
    pub(super) statutes: Vec<Statute>,
}
impl EntailmentEngine {
    /// Creates a new entailment engine with the given statutes.
    #[must_use]
    pub fn new(statutes: Vec<Statute>) -> Self {
        Self { statutes }
    }
    /// Determines what legal effects follow from the statutes given the context.
    ///
    /// Returns all applicable effects where preconditions are satisfied.
    pub fn entail(&self, context: &AttributeBasedContext) -> Vec<EntailmentResult> {
        self.statutes
            .iter()
            .map(|statute| self.apply_statute(statute, context))
            .collect()
    }
    /// Determines what legal effects follow, filtering to only satisfied statutes.
    ///
    /// Returns only the effects where all preconditions are met.
    pub fn entail_satisfied(&self, context: &AttributeBasedContext) -> Vec<EntailmentResult> {
        self.entail(context)
            .into_iter()
            .filter(|result| result.conditions_satisfied)
            .collect()
    }
    /// Applies a single statute and returns the result.
    fn apply_statute(
        &self,
        statute: &Statute,
        context: &AttributeBasedContext,
    ) -> EntailmentResult {
        let mut errors = Vec::new();
        let mut all_satisfied = true;
        if statute.preconditions.is_empty() {
            return EntailmentResult {
                statute_id: statute.id.clone(),
                effect: statute.effect.clone(),
                conditions_satisfied: true,
                errors: Vec::new(),
            };
        }
        for condition in &statute.preconditions {
            match condition.evaluate_simple(context) {
                Ok(true) => {}
                Ok(false) => {
                    all_satisfied = false;
                }
                Err(e) => {
                    all_satisfied = false;
                    errors.push(format!("{}", e));
                }
            }
        }
        EntailmentResult {
            statute_id: statute.id.clone(),
            effect: statute.effect.clone(),
            conditions_satisfied: all_satisfied,
            errors,
        }
    }
    /// Adds a statute to the engine.
    pub fn add_statute(&mut self, statute: Statute) {
        self.statutes.push(statute);
    }
    /// Removes a statute by ID.
    pub fn remove_statute(&mut self, statute_id: &str) -> bool {
        let original_len = self.statutes.len();
        self.statutes.retain(|s| s.id != statute_id);
        self.statutes.len() < original_len
    }
    /// Returns a reference to all statutes in the engine.
    #[must_use]
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }
    /// Returns the number of statutes in the engine.
    #[must_use]
    pub fn statute_count(&self) -> usize {
        self.statutes.len()
    }
    /// Checks if a statute exists in the engine by ID.
    #[must_use]
    pub fn has_statute(&self, statute_id: &str) -> bool {
        self.statutes.iter().any(|s| s.id == statute_id)
    }
}
/// Temporal validity for statutes.
///
/// Defines when a statute is in force, including effective dates, expiry dates (sunset clauses),
/// and amendment history.
///
/// # Examples
///
/// ```
/// use legalis_core::TemporalValidity;
/// use chrono::NaiveDate;
///
/// let validity = TemporalValidity::new()
///     .with_effective_date(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap())
///     .with_expiry_date(NaiveDate::from_ymd_opt(2025, 12, 31).unwrap());
///
/// let today = NaiveDate::from_ymd_opt(2025, 6, 15).unwrap();
/// assert!(validity.is_active(today));
///
/// let before = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
/// assert!(!validity.is_active(before));
///
/// let after = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
/// assert!(!validity.is_active(after));
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct TemporalValidity {
    /// Effective date (when the statute comes into force)
    pub effective_date: Option<NaiveDate>,
    /// Expiry date (sunset clause)
    pub expiry_date: Option<NaiveDate>,
    /// Enactment timestamp
    pub enacted_at: Option<DateTime<Utc>>,
    /// Last amended timestamp
    pub amended_at: Option<DateTime<Utc>>,
}
impl TemporalValidity {
    /// Creates a new TemporalValidity with no dates set.
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets the effective date.
    pub fn with_effective_date(mut self, date: NaiveDate) -> Self {
        self.effective_date = Some(date);
        self
    }
    /// Sets the expiry date.
    pub fn with_expiry_date(mut self, date: NaiveDate) -> Self {
        self.expiry_date = Some(date);
        self
    }
    /// Sets the enacted timestamp.
    pub fn with_enacted_at(mut self, timestamp: DateTime<Utc>) -> Self {
        self.enacted_at = Some(timestamp);
        self
    }
    /// Sets the amended timestamp.
    pub fn with_amended_at(mut self, timestamp: DateTime<Utc>) -> Self {
        self.amended_at = Some(timestamp);
        self
    }
    /// Checks if the statute is currently active.
    pub fn is_active(&self, as_of: NaiveDate) -> bool {
        let after_effective = self.effective_date.is_none_or(|d| as_of >= d);
        let before_expiry = self.expiry_date.is_none_or(|d| as_of <= d);
        after_effective && before_expiry
    }
    /// Returns whether this has an effective date set.
    #[must_use]
    pub fn has_effective_date(&self) -> bool {
        self.effective_date.is_some()
    }
    /// Returns whether this has an expiry date set.
    #[must_use]
    pub fn has_expiry_date(&self) -> bool {
        self.expiry_date.is_some()
    }
    /// Returns whether this has been enacted (has an enacted_at timestamp).
    #[must_use]
    pub fn is_enacted(&self) -> bool {
        self.enacted_at.is_some()
    }
    /// Returns whether this has been amended.
    #[must_use]
    pub fn is_amended(&self) -> bool {
        self.amended_at.is_some()
    }
    /// Returns whether the statute has expired as of the given date.
    #[must_use]
    pub fn has_expired(&self, as_of: NaiveDate) -> bool {
        self.expiry_date.is_some_and(|exp| as_of > exp)
    }
    /// Returns whether the statute is not yet effective as of the given date.
    #[must_use]
    pub fn is_pending(&self, as_of: NaiveDate) -> bool {
        self.effective_date.is_some_and(|eff| as_of < eff)
    }
}
/// Types of changes that can occur in a statute.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub enum StatuteChange {
    /// The statute ID was changed
    IdChanged { old: String, new: String },
    /// The statute title was changed
    TitleChanged { old: String, new: String },
    /// The effect was changed
    EffectChanged { old: String, new: String },
    /// Preconditions were modified
    PreconditionsChanged { added: usize, removed: usize },
    /// Temporal validity was changed
    TemporalValidityChanged,
    /// Version number was changed
    VersionChanged { old: u32, new: u32 },
    /// Jurisdiction was changed
    JurisdictionChanged {
        old: Option<String>,
        new: Option<String>,
    },
}
