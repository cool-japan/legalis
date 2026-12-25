//! Conflict detection and resolution suggestions.
//!
//! # What a conflict is
//!
//! Two statutes conflict when their effects conflict
//! ([`legalis_core::contradiction::effects_conflict`]: Grant against Revoke,
//! Obligation against Prohibition, for the same effect description) and some
//! context makes both apply
//! ([`legalis_core::contradiction::joint_applicability`], decided exactly).
//! A pair whose overlap the procedure cannot decide is reported in
//! [`ConflictAnalysis::undecided_pairs`], never as a conflict.
//!
//! The extent of the overlap is classified by exact entailment between the
//! conditions under which the statutes apply: [`ConflictOverlap::Identical`],
//! one statute's domain within the other's, or a partial overlap.
//!
//! # What a suggestion is
//!
//! Every suggestion that carries edits was checked before it is offered: the
//! edits are applied to copies of the statutes and the pair must no longer be
//! able to apply together (decided exactly). The strategies:
//!
//! * `Prioritize` (lex posterior): the statute with the earlier effective
//!   date gets an exception for the domain of the later one;
//! * `CreateException` (lex specialis): the general statute gets an exception
//!   for the domain of the specific one (needs a strict nesting of domains);
//! * `Repeal`: the older statute (effective date, then version) is repealed;
//! * `Harmonize`: both statutes get an exception for the other's domain and a
//!   new statute for the overlap is called for (its effect is for the
//!   legislator to choose);
//! * `DeferToAuthority`: no edit; offered for statutes of different
//!   jurisdictions and when no edit above could be checked.
//!
//! # Confidence
//!
//! The confidence of a suggestion is the posterior mean of a Beta
//! distribution over "this strategy resolved this kind of conflict": the
//! prior pseudo-counts are `(4, 1)` for the checked single-edit strategies,
//! `(2, 1)` for `Harmonize` (it leaves the overlap unregulated until a
//! human acts) and `(1, 1)` for `DeferToAuthority`; each outcome recorded
//! with [`ConflictResolutionSuggester::try_learn_from_outcome_at`] adds one
//! success or failure for its strategy and overlap kind. Suggestions below
//! [`SelfHealingConfig::min_confidence_threshold`] are dropped, so a strategy
//! with a bad record disappears from the default output and `DeferToAuthority`
//! (prior mean 0.5) is not shown until outcomes support it.

use super::SelfHealingConfig;
use super::common::{
    applicability, carve_out, condition_nodes, dependents_percent, entails_opt, with_exception,
};
use super::resolution::{
    ChangeType, ProposedChange, ResolutionStrategy, ResolutionSuggestion, TradeOffAnalysis,
};
use crate::checks::logic::{Decision, can_apply, can_apply_together};
use crate::error::VerifierError;
use legalis_core::EffectType;
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::contradiction::effects_conflict;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// How far the domains of two conflicting statutes overlap, from exact
/// entailment between the conditions under which each applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ConflictOverlap {
    /// Each statute applies exactly where the other does.
    Identical,
    /// The first statute's domain lies strictly within the second's.
    FirstWithinSecond,
    /// The second statute's domain lies strictly within the first's.
    SecondWithinFirst,
    /// Each applies somewhere the other does not.
    Partial,
    /// Entailment could not be decided.
    Undecided,
}

impl ConflictOverlap {
    /// The name used in suggestion ids.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::FirstWithinSecond => "first_within_second",
            Self::SecondWithinFirst => "second_within_first",
            Self::Partial => "partial",
            Self::Undecided => "undecided",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [
            Self::Identical,
            Self::FirstWithinSecond,
            Self::SecondWithinFirst,
            Self::Partial,
            Self::Undecided,
        ]
        .into_iter()
        .find(|o| o.as_str() == name)
    }

    /// An ordinal severity: 100 when the domains coincide, 75 when the
    /// whole domain of the narrower statute is in conflict, 50 for a partial
    /// overlap, 40 when the extent is unknown.
    #[must_use]
    pub fn severity(&self) -> u8 {
        match self {
            Self::Identical => 100,
            Self::FirstWithinSecond | Self::SecondWithinFirst => 75,
            Self::Partial => 50,
            Self::Undecided => 40,
        }
    }
}

impl std::fmt::Display for ConflictOverlap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A conflict between two statutes (see the [module documentation](crate::self_healing)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DetectedConflict {
    /// The ids of the two statutes, in input order.
    pub statute_ids: Vec<String>,
    /// `grant_vs_revoke` or `obligation_vs_prohibition`.
    pub effect_pair: String,
    /// The extent of the overlap.
    pub overlap: ConflictOverlap,
    /// Ordinal severity, see [`ConflictOverlap::severity`].
    pub severity: u8,
    /// A context in which both statutes apply.
    pub witness: String,
}

/// A pair with conflicting effects whose overlap could not be decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UndecidedConflict {
    /// The first statute's id.
    pub statute_a_id: String,
    /// The second statute's id.
    pub statute_b_id: String,
    /// Why the overlap was not decided.
    pub reason: String,
}

/// The result of [`ConflictResolutionSuggester::analyze`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ConflictAnalysis {
    /// Conflicts, decided exactly.
    pub conflicts: Vec<DetectedConflict>,
    /// Pairs with conflicting effects whose overlap was not decided: neither
    /// conflicts nor known to be consistent.
    pub undecided_pairs: Vec<UndecidedConflict>,
    /// Suggestions for the conflicts, best first, filtered and truncated as
    /// configured.
    pub suggestions: Vec<ResolutionSuggestion>,
}

/// What an edit costs in hours; the suggester has no built-in guess.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ResolutionCostModel {
    /// Hours per edit of an existing statute.
    pub hours_per_edit: f64,
    /// Hours per new statute.
    pub hours_per_new_statute: f64,
}

impl ResolutionCostModel {
    /// A cost model.
    #[must_use]
    pub fn new(hours_per_edit: f64, hours_per_new_statute: f64) -> Self {
        Self {
            hours_per_edit,
            hours_per_new_statute,
        }
    }
}

/// One outcome recorded by `try_learn_from_outcome_at`.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(super) struct ResolutionPattern {
    pub(super) suggestion_id: String,
    pub(super) strategy: ResolutionStrategy,
    pub(super) overlap: ConflictOverlap,
    pub(super) success: bool,
    pub(super) feedback: String,
    pub(super) timestamp: chrono::DateTime<chrono::Utc>,
}

/// Conflict resolution suggester.
pub struct ConflictResolutionSuggester {
    config: SelfHealingConfig,
    pub(super) historical_patterns: HashMap<String, Vec<ResolutionPattern>>,
    cost_model: Option<ResolutionCostModel>,
}

/// Prior pseudo-counts `(successes, failures)` of a strategy.
fn prior(strategy: ResolutionStrategy) -> (f64, f64) {
    match strategy {
        ResolutionStrategy::Prioritize
        | ResolutionStrategy::CreateException
        | ResolutionStrategy::Repeal => (4.0, 1.0),
        ResolutionStrategy::Harmonize => (2.0, 1.0),
        ResolutionStrategy::Clarify | ResolutionStrategy::DeferToAuthority => (1.0, 1.0),
    }
}

fn parse_strategy(name: &str) -> Option<ResolutionStrategy> {
    [
        ResolutionStrategy::Harmonize,
        ResolutionStrategy::Repeal,
        ResolutionStrategy::Clarify,
        ResolutionStrategy::Prioritize,
        ResolutionStrategy::CreateException,
        ResolutionStrategy::DeferToAuthority,
    ]
    .into_iter()
    .find(|s| s.to_string() == name)
}

/// `(strategy, overlap)` of a suggestion id of the form
/// `<strategy>:<overlap>:<ids>`.
fn parse_suggestion_id(id: &str) -> Option<(ResolutionStrategy, ConflictOverlap)> {
    let mut parts = id.splitn(3, ':');
    let strategy = parse_strategy(parts.next()?)?;
    let overlap = ConflictOverlap::parse(parts.next()?)?;
    parts.next()?;
    Some((strategy, overlap))
}

/// Which of two statutes is older: by effective date when both have one and
/// they differ, otherwise by version; `None` without a basis.
fn older_first(a: &Statute, b: &Statute) -> Option<bool> {
    match (
        a.temporal_validity.effective_date,
        b.temporal_validity.effective_date,
    ) {
        (Some(x), Some(y)) if x != y => return Some(x < y),
        _ => {}
    }
    if a.version != b.version {
        return Some(a.version < b.version);
    }
    None
}

/// Whether both statutes have effective dates that differ (the basis of
/// lex posterior).
fn dated_order(a: &Statute, b: &Statute) -> Option<bool> {
    match (
        a.temporal_validity.effective_date,
        b.temporal_validity.effective_date,
    ) {
        (Some(x), Some(y)) if x != y => Some(x < y),
        _ => None,
    }
}

impl ConflictResolutionSuggester {
    /// Create a new conflict resolution suggester
    pub fn new(config: SelfHealingConfig) -> Self {
        Self {
            config,
            historical_patterns: HashMap::new(),
            cost_model: None,
        }
    }

    /// Give the suggester a cost model; without one the effort of every
    /// suggestion is `0.0`.
    #[must_use]
    pub fn with_cost_model(mut self, model: ResolutionCostModel) -> Self {
        self.cost_model = Some(model);
        self
    }

    /// Suggest resolutions for conflicting statutes (see
    /// [`analyze`](Self::analyze) for the conflicts behind them). Empty when
    /// [`SelfHealingConfig::enable_ml_suggestions`] is off.
    pub fn suggest_resolutions(&self, statutes: &[Statute]) -> Vec<ResolutionSuggestion> {
        self.analyze(statutes).suggestions
    }

    /// Detect the conflicts among `statutes` and suggest resolutions (see
    /// the [module documentation](crate::self_healing)). With
    /// [`SelfHealingConfig::enable_ml_suggestions`] off, conflicts are still
    /// detected but no suggestion is made.
    pub fn analyze(&self, statutes: &[Statute]) -> ConflictAnalysis {
        let mut analysis = ConflictAnalysis::default();
        for (i, a) in statutes.iter().enumerate() {
            for (j, b) in statutes.iter().enumerate().skip(i + 1) {
                if !effects_conflict(&a.effect, &b.effect) {
                    continue;
                }
                match can_apply_together(a, b) {
                    Decision::Yes { evidence } => {
                        let overlap = Self::classify_overlap(a, b);
                        let conflict = DetectedConflict {
                            statute_ids: vec![a.id.clone(), b.id.clone()],
                            effect_pair: Self::effect_pair(a, b).to_string(),
                            overlap,
                            severity: overlap.severity(),
                            witness: evidence.unwrap_or_default(),
                        };
                        if self.config.enable_ml_suggestions {
                            analysis
                                .suggestions
                                .extend(self.suggestions_for(statutes, i, j, overlap));
                        }
                        analysis.conflicts.push(conflict);
                    }
                    Decision::No { .. } => {}
                    Decision::Undecided { reason } => {
                        analysis.undecided_pairs.push(UndecidedConflict {
                            statute_a_id: a.id.clone(),
                            statute_b_id: b.id.clone(),
                            reason,
                        })
                    }
                }
            }
        }
        analysis
            .suggestions
            .retain(|s| s.confidence >= self.config.min_confidence_threshold);
        analysis.suggestions.sort_by(|x, y| {
            y.confidence
                .partial_cmp(&x.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        analysis
            .suggestions
            .truncate(self.config.max_resolution_options);
        analysis
    }

    fn effect_pair(a: &Statute, b: &Statute) -> &'static str {
        if matches!(a.effect.effect_type, EffectType::Grant | EffectType::Revoke)
            && matches!(b.effect.effect_type, EffectType::Grant | EffectType::Revoke)
        {
            "grant_vs_revoke"
        } else {
            "obligation_vs_prohibition"
        }
    }

    /// The extent of the overlap, by exact entailment of the applicability
    /// conditions (periods of validity are not part of it).
    fn classify_overlap(a: &Statute, b: &Statute) -> ConflictOverlap {
        let (ca, cb) = (applicability(a), applicability(b));
        let a_in_b = entails_opt(ca.as_ref(), cb.as_ref());
        let b_in_a = entails_opt(cb.as_ref(), ca.as_ref());
        match (a_in_b, b_in_a) {
            (Decision::Yes { .. }, Decision::Yes { .. }) => ConflictOverlap::Identical,
            (Decision::Yes { .. }, Decision::No { .. }) => ConflictOverlap::FirstWithinSecond,
            (Decision::No { .. }, Decision::Yes { .. }) => ConflictOverlap::SecondWithinFirst,
            (Decision::No { .. }, Decision::No { .. }) => ConflictOverlap::Partial,
            _ => ConflictOverlap::Undecided,
        }
    }

    /// The posterior mean confidence of `strategy` for `overlap` (see the
    /// [module documentation](crate::self_healing)).
    #[must_use]
    pub fn confidence_for(&self, strategy: ResolutionStrategy, overlap: ConflictOverlap) -> f64 {
        let (mut successes, mut failures) = prior(strategy);
        for pattern in self.historical_patterns.values().flatten() {
            if pattern.strategy == strategy && pattern.overlap == overlap {
                if pattern.success {
                    successes += 1.0;
                } else {
                    failures += 1.0;
                }
            }
        }
        successes / (successes + failures)
    }

    /// How many outcomes have been recorded.
    #[must_use]
    pub fn outcomes_recorded(&self) -> usize {
        self.historical_patterns.values().map(Vec::len).sum()
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        statutes: &[Statute],
        strategy: ResolutionStrategy,
        overlap: ConflictOverlap,
        ids: [&str; 2],
        description: String,
        changes: Vec<ProposedChange>,
        new_statutes: usize,
        after: &[&Statute],
    ) -> ResolutionSuggestion {
        let mut suggestion = ResolutionSuggestion::new(
            strategy,
            self.confidence_for(strategy, overlap),
            description,
            vec![ids[0].to_string(), ids[1].to_string()],
        );
        suggestion.id = format!("{strategy}:{overlap}:{}+{}", ids[0], ids[1]);
        let touched: Vec<&str> = changes.iter().map(|c| c.statute_id.as_str()).collect();
        suggestion.risk_level = dependents_percent(statutes, &touched);
        if let Some(model) = self.cost_model {
            let edits = changes.len().saturating_sub(new_statutes);
            suggestion.estimated_effort = edits as f64 * model.hours_per_edit
                + new_statutes as f64 * model.hours_per_new_statute;
        }
        let before_nodes: usize = statutes
            .iter()
            .filter(|s| ids.contains(&s.id.as_str()))
            .map(condition_nodes)
            .sum();
        let after_nodes: usize = after.iter().map(|s| condition_nodes(s)).sum();
        let delta = if before_nodes == 0 {
            if after_nodes == 0 { 0 } else { 100 }
        } else {
            let pct = (after_nodes as f64 - before_nodes as f64) * 100.0 / before_nodes as f64;
            pct.round().clamp(-100.0, 100.0) as i32
        };
        let stakeholders: BTreeSet<String> = statutes
            .iter()
            .filter(|s| ids.contains(&s.id.as_str()))
            .flat_map(|s| s.applies_to.iter().cloned())
            .collect();
        let verified = !changes.is_empty() || strategy == ResolutionStrategy::Repeal;
        suggestion.trade_offs = TradeOffAnalysis {
            benefits: if verified {
                vec![format!(
                    "{} and {} can no longer apply together (checked exactly after the edits)",
                    ids[0], ids[1]
                )]
            } else {
                Vec::new()
            },
            drawbacks: Vec::new(),
            stakeholders: stakeholders.into_iter().collect(),
            complexity_delta: delta,
            compliance_burden_delta: 0,
        };
        suggestion.proposed_changes = changes;
        suggestion
    }

    /// The suggestions for the conflict of statutes `i` and `j`.
    fn suggestions_for(
        &self,
        statutes: &[Statute],
        i: usize,
        j: usize,
        overlap: ConflictOverlap,
    ) -> Vec<ResolutionSuggestion> {
        let (a, b) = (&statutes[i], &statutes[j]);
        let ids = [a.id.as_str(), b.id.as_str()];
        let mut out = Vec::new();

        // Prioritize: lex posterior, needs two different effective dates.
        let mut prioritized: Option<(usize, usize)> = None;
        if let Some(a_older) = dated_order(a, b) {
            let (older, newer) = if a_older { (a, b) } else { (b, a) };
            if let Some(exception) = carve_out(newer) {
                let patched = with_exception(older, exception.clone());
                if can_apply_together(&patched, newer).is_no() && can_apply(&patched).is_yes() {
                    prioritized = Some(if a_older { (i, j) } else { (j, i) });
                    out.push(self.build(
                        statutes,
                        ResolutionStrategy::Prioritize,
                        overlap,
                        ids,
                        format!(
                            "The later statute {} prevails (lex posterior): {} does not apply where {} is in force and applies",
                            newer.id, older.id, newer.id
                        ),
                        vec![ProposedChange::new(
                            older.id.clone(),
                            ChangeType::Addition,
                            String::new(),
                            format!("exception {}: {}", exception.id, exception.condition),
                            format!("{} is later than {}", newer.id, older.id),
                        )],
                        0,
                        &[&patched, newer],
                    ));
                }
            }
        }

        // CreateException: lex specialis, needs a strict nesting of domains.
        let nesting = match overlap {
            ConflictOverlap::FirstWithinSecond => Some((b, a, j, i)),
            ConflictOverlap::SecondWithinFirst => Some((a, b, i, j)),
            _ => None,
        };
        if let Some((general, specific, general_idx, specific_idx)) = nesting
            && prioritized != Some((general_idx, specific_idx))
            && let Some(exception) = carve_out(specific)
        {
            let patched = with_exception(general, exception.clone());
            if can_apply_together(&patched, specific).is_no() && can_apply(&patched).is_yes() {
                out.push(self.build(
                    statutes,
                    ResolutionStrategy::CreateException,
                    overlap,
                    ids,
                    format!(
                        "The specific statute {} prevails (lex specialis): {} does not apply where {} is in force and applies",
                        specific.id, general.id, specific.id
                    ),
                    vec![ProposedChange::new(
                        general.id.clone(),
                        ChangeType::Addition,
                        String::new(),
                        format!("exception {}: {}", exception.id, exception.condition),
                        format!("{} is the special rule of {}", specific.id, general.id),
                    )],
                    0,
                    &[&patched, specific],
                ));
            }
        }

        // Repeal: the older statute, when there is a basis to call it older.
        if let Some(a_older) = older_first(a, b) {
            let (older, newer) = if a_older { (a, b) } else { (b, a) };
            out.push(self.build(
                statutes,
                ResolutionStrategy::Repeal,
                overlap,
                ids,
                format!(
                    "Repeal the older statute {} (the later one is {})",
                    older.id, newer.id
                ),
                vec![ProposedChange::new(
                    older.id.clone(),
                    ChangeType::Removal,
                    older.title.clone(),
                    String::new(),
                    format!("{} is older than {}", older.id, newer.id),
                )],
                0,
                &[newer],
            ));
        }

        // Harmonize: both statutes give way in the overlap; a new rule is
        // called for there.
        if let (Some(exc_for_a), Some(exc_for_b)) = (carve_out(b), carve_out(a)) {
            let (pa, pb) = (
                with_exception(a, exc_for_a.clone()),
                with_exception(b, exc_for_b.clone()),
            );
            if can_apply_together(&pa, &pb).is_no()
                && can_apply(&pa).is_yes()
                && can_apply(&pb).is_yes()
            {
                out.push(self.build(
                    statutes,
                    ResolutionStrategy::Harmonize,
                    overlap,
                    ids,
                    format!(
                        "Take the overlap out of both {} and {} and regulate it by one new statute",
                        a.id, b.id
                    ),
                    vec![
                        ProposedChange::new(
                            a.id.clone(),
                            ChangeType::Addition,
                            String::new(),
                            format!("exception {}: {}", exc_for_a.id, exc_for_a.condition),
                            format!("the overlap with {} is regulated separately", b.id),
                        ),
                        ProposedChange::new(
                            b.id.clone(),
                            ChangeType::Addition,
                            String::new(),
                            format!("exception {}: {}", exc_for_b.id, exc_for_b.condition),
                            format!("the overlap with {} is regulated separately", a.id),
                        ),
                        ProposedChange::new(
                            format!("{}+{}", a.id, b.id),
                            ChangeType::Addition,
                            String::new(),
                            "a new statute for the contexts in which both applied; its effect is for the legislator to choose".to_string(),
                            "the overlap is left unregulated by the two edits above until it exists".to_string(),
                        ),
                    ],
                    1,
                    &[&pa, &pb],
                ));
            }
        }

        // Defer: statutes of different jurisdictions, or nothing above could
        // be checked.
        let different_jurisdictions = matches!(
            (&a.jurisdiction, &b.jurisdiction),
            (Some(x), Some(y)) if x != y
        );
        if different_jurisdictions || out.is_empty() {
            out.push(self.build(
                statutes,
                ResolutionStrategy::DeferToAuthority,
                overlap,
                ids,
                format!(
                    "No edit of {} or {} could be checked to resolve the conflict; refer it to the authority that rules on both",
                    a.id, b.id
                ),
                Vec::new(),
                0,
                &[a, b],
            ));
        }
        out
    }

    /// Record the outcome of a suggestion made by this suggester, so that
    /// later confidences reflect it (see the [module documentation](crate::self_healing)).
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when `suggestion_id` is not the id of
    /// a suggestion of this module (`<strategy>:<overlap>:<ids>`).
    pub fn try_learn_from_outcome_at(
        &mut self,
        suggestion_id: &str,
        success: bool,
        feedback: String,
        clock: &dyn Clock,
    ) -> Result<(), VerifierError> {
        let (strategy, overlap) = parse_suggestion_id(suggestion_id).ok_or_else(|| {
            VerifierError::invalid_input(format!(
                "{suggestion_id:?} is not the id of a resolution suggestion"
            ))
        })?;
        self.historical_patterns
            .entry(suggestion_id.to_string())
            .or_default()
            .push(ResolutionPattern {
                suggestion_id: suggestion_id.to_string(),
                strategy,
                overlap,
                success,
                feedback,
                timestamp: clock.now(),
            });
        Ok(())
    }

    /// [`try_learn_from_outcome_at`](Self::try_learn_from_outcome_at) with
    /// the system clock.
    ///
    /// # Errors
    ///
    /// As [`try_learn_from_outcome_at`](Self::try_learn_from_outcome_at).
    pub fn try_learn_from_outcome(
        &mut self,
        suggestion_id: &str,
        success: bool,
        feedback: String,
    ) -> Result<(), VerifierError> {
        self.try_learn_from_outcome_at(suggestion_id, success, feedback, &SystemClock)
    }

    /// Learn from a resolution outcome. An id that is not the id of a
    /// suggestion of this module records nothing and the call gives no sign
    /// of it.
    #[deprecated(
        since = "0.1.7",
        note = "silently ignores unknown suggestion ids; use try_learn_from_outcome"
    )]
    pub fn learn_from_outcome(&mut self, suggestion_id: &str, success: bool, feedback: String) {
        let _ = self.try_learn_from_outcome(suggestion_id, success, feedback);
    }
}
