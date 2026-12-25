//! Self-correcting statutes: proposals, and edits that are checked before
//! they are applied.
//!
//! # Proposals
//!
//! [`StatuteCorrector::identify_corrections`] reports two kinds of finding:
//!
//! * wording heuristics over the title (contradictory or vague words,
//!   references to repealed statutes). These carry no edit: they need a
//!   human to choose the words, and [`StatuteCorrector::apply_correction`]
//!   refuses them;
//! * structural findings decided exactly by the deciders of
//!   [`crate::checks::logic`]: a precondition entailed by the other
//!   preconditions, and an exception that can never fire together with the
//!   preconditions. These carry a [`CorrectionEdit`].
//!
//! # Applying
//!
//! `apply_correction` applies the edit of a proposal to the statute only
//! after checking that it does not change when the statute applies: the
//! conditions under which the statute applies before and after must entail
//! each other (decided exactly). An edit that cannot be verified is refused
//! and the statute is left unchanged. The impact it reports is measured on
//! the statute: see [`CorrectionImpact`].

use super::SelfHealingConfig;
use super::common::{applicability, condition_nodes, entails_opt};
use crate::checks::logic::{Decision, jointly_satisfiable};
use crate::error::VerifierError;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::{Condition, Statute};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A mechanical edit of a statute, the payload of
/// [`CorrectionProposal::correction_code`] (as JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CorrectionEdit {
    /// Remove the precondition at `index`, which must still equal
    /// `expected`.
    RemovePrecondition {
        /// Position of the precondition.
        index: usize,
        /// The condition found there when the proposal was made.
        expected: Condition,
    },
    /// Remove the exception with this id.
    RemoveException {
        /// The exception's id.
        id: String,
    },
    /// Replace the first occurrence of `from` in the title by `to`.
    ReplaceTitleText {
        /// The text to replace.
        from: String,
        /// Its replacement.
        to: String,
    },
}

impl CorrectionEdit {
    /// The edit as the string stored in `correction_code`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the edit cannot be serialised.
    pub fn encode(&self) -> Result<String, VerifierError> {
        serde_json::to_string(self).map_err(|e| VerifierError::invalid_input(e.to_string()))
    }

    /// The edit stored in `correction_code`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the text is not an edit.
    pub fn decode(code: &str) -> Result<Self, VerifierError> {
        serde_json::from_str(code)
            .map_err(|e| VerifierError::invalid_input(format!("not a correction edit: {e}")))
    }
}

/// Self-correcting statute corrector
pub struct StatuteCorrector {
    config: SelfHealingConfig,
    pub(super) correction_history: HashMap<String, Vec<CorrectionRecord>>,
    cost_per_rule: f64,
}

impl StatuteCorrector {
    /// Create a new statute corrector
    pub fn new(config: SelfHealingConfig) -> Self {
        Self {
            config,
            correction_history: HashMap::new(),
            cost_per_rule: 0.0,
        }
    }

    /// The cost of changing one rule (a precondition or an exception), used
    /// for [`CorrectionImpact::estimated_cost`]. Without it the estimated
    /// cost is `0.0`: there is no built-in guess.
    #[must_use]
    pub fn with_cost_per_rule(mut self, cost: f64) -> Self {
        self.cost_per_rule = cost;
        self
    }

    /// Identify and fix inconsistencies in statutes
    pub fn identify_corrections(&self, statutes: &[Statute]) -> Vec<CorrectionProposal> {
        let mut proposals = Vec::new();

        if !self.config.enable_auto_correction {
            return proposals;
        }

        for statute in statutes {
            // Check for common issues
            if let Some(proposal) = self.check_logical_inconsistency(statute) {
                proposals.push(proposal);
            }

            if let Some(proposal) = self.check_ambiguous_language(statute) {
                proposals.push(proposal);
            }

            if let Some(proposal) = self.check_outdated_references(statute) {
                proposals.push(proposal);
            }

            if let Some(proposal) = Self::check_redundant_precondition(statute) {
                proposals.push(proposal);
            }

            if let Some(proposal) = Self::check_inert_exception(statute) {
                proposals.push(proposal);
            }
        }

        proposals
    }

    /// Check for logical inconsistency (words of the title)
    pub(super) fn check_logical_inconsistency(
        &self,
        statute: &Statute,
    ) -> Option<CorrectionProposal> {
        if statute.title.contains("must") && statute.title.contains("optional") {
            Some(CorrectionProposal::new(
                statute.id.clone(),
                CorrectionType::LogicalInconsistency,
                "Remove contradictory language".to_string(),
                0.8,
            ))
        } else {
            None
        }
    }

    /// Check for ambiguous language
    pub(super) fn check_ambiguous_language(&self, statute: &Statute) -> Option<CorrectionProposal> {
        // Check for vague terms
        let ambiguous_terms = ["may", "could", "should consider"];
        for term in &ambiguous_terms {
            if statute.title.contains(term) {
                return Some(CorrectionProposal::new(
                    statute.id.clone(),
                    CorrectionType::AmbiguousLanguage,
                    format!("Replace '{}' with precise language", term),
                    0.7,
                ));
            }
        }
        None
    }

    /// Check for outdated references
    pub(super) fn check_outdated_references(
        &self,
        statute: &Statute,
    ) -> Option<CorrectionProposal> {
        // Check for old statute references
        if statute.title.contains("repealed") || statute.title.contains("superseded") {
            Some(CorrectionProposal::new(
                statute.id.clone(),
                CorrectionType::OutdatedReference,
                "Update to current statute reference".to_string(),
                0.9,
            ))
        } else {
            None
        }
    }

    /// The first precondition entailed by all the others (decided exactly):
    /// removing it does not change when the statute applies. Confidence 1.0:
    /// the finding is a decision, and `apply_correction` checks it again.
    fn check_redundant_precondition(statute: &Statute) -> Option<CorrectionProposal> {
        for (index, precondition) in statute.preconditions.iter().enumerate() {
            let others = conjunction(
                statute
                    .preconditions
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != index)
                    .map(|(_, c)| c.clone()),
            );
            if entails_opt(others.as_ref(), Some(precondition)).is_yes() {
                let edit = CorrectionEdit::RemovePrecondition {
                    index,
                    expected: precondition.clone(),
                };
                let mut proposal = CorrectionProposal::new(
                    statute.id.clone(),
                    CorrectionType::LogicalInconsistency,
                    format!(
                        "Precondition {index} ({precondition}) is implied by the other preconditions"
                    ),
                    1.0,
                );
                proposal.correction_code = edit.encode().ok();
                return proposal.correction_code.is_some().then_some(proposal);
            }
        }
        None
    }

    /// The first exception that can never hold together with the
    /// preconditions (decided exactly): removing it does not change when the
    /// statute applies.
    fn check_inert_exception(statute: &Statute) -> Option<CorrectionProposal> {
        for exception in &statute.exceptions {
            let mut conditions: Vec<&Condition> = statute.preconditions.iter().collect();
            conditions.push(&exception.condition);
            if jointly_satisfiable(&conditions).is_no() {
                let edit = CorrectionEdit::RemoveException {
                    id: exception.id.clone(),
                };
                let mut proposal = CorrectionProposal::new(
                    statute.id.clone(),
                    CorrectionType::LogicalInconsistency,
                    format!(
                        "Exception '{}' can never hold when the preconditions do",
                        exception.id
                    ),
                    1.0,
                );
                proposal.correction_code = edit.encode().ok();
                return proposal.correction_code.is_some().then_some(proposal);
            }
        }
        None
    }

    /// Apply the correction of a proposal and record the statute as it was
    /// (see the [module documentation](crate::self_healing)), with the system clock.
    ///
    /// # Errors
    ///
    /// The reason, as text, when the proposal is for another statute, carries
    /// no machine-applicable edit, no longer matches the statute, or the edit
    /// could not be shown to leave the statute's applicability unchanged.
    pub fn apply_correction(
        &mut self,
        proposal: &CorrectionProposal,
        statute: &mut Statute,
    ) -> Result<CorrectionImpact, String> {
        self.try_apply_correction_at(proposal, statute, &SystemClock)
            .map_err(|e| e.to_string())
    }

    /// [`apply_correction`](Self::apply_correction) with an injected clock
    /// and a typed error.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for a proposal that does not match
    /// the statute or carries no edit, [`VerifierError::Unsupported`] when
    /// the edit could not be verified.
    pub fn try_apply_correction_at(
        &mut self,
        proposal: &CorrectionProposal,
        statute: &mut Statute,
        clock: &dyn Clock,
    ) -> Result<CorrectionImpact, VerifierError> {
        if proposal.statute_id != statute.id {
            return Err(VerifierError::invalid_input(format!(
                "the proposal is for statute {:?}, not {:?}",
                proposal.statute_id, statute.id
            )));
        }
        let code = proposal.correction_code.as_deref().ok_or_else(|| {
            VerifierError::invalid_input(
                "the proposal carries no machine-applicable edit; its correction needs a human",
            )
        })?;
        let edit = CorrectionEdit::decode(code)?;
        let original_state = statute.clone();
        let mut edited = statute.clone();
        let rules_changed = match &edit {
            CorrectionEdit::RemovePrecondition { index, expected } => {
                if edited.preconditions.get(*index) != Some(expected) {
                    return Err(VerifierError::invalid_input(format!(
                        "precondition {index} is no longer the condition the proposal was made for"
                    )));
                }
                edited.preconditions.remove(*index);
                1
            }
            CorrectionEdit::RemoveException { id } => {
                let before = edited.exceptions.len();
                edited.exceptions.retain(|e| &e.id != id);
                if edited.exceptions.len() == before {
                    return Err(VerifierError::invalid_input(format!(
                        "the statute has no exception {id:?}"
                    )));
                }
                1
            }
            CorrectionEdit::ReplaceTitleText { from, to } => {
                if from.is_empty() || !edited.title.contains(from.as_str()) {
                    return Err(VerifierError::invalid_input(format!(
                        "the title does not contain {from:?}"
                    )));
                }
                edited.title = edited.title.replacen(from.as_str(), to, 1);
                0
            }
        };
        ensure_same_applicability(statute, &edited)?;

        let nodes_before = condition_nodes(statute);
        let nodes_after = condition_nodes(&edited);
        let complexity_reduction = if nodes_before == 0 {
            0.0
        } else {
            (nodes_before as f64 - nodes_after as f64) * 100.0 / nodes_before as f64
        };
        let impact = CorrectionImpact {
            affected_entities: statute.applies_to.len(),
            affected_rules: rules_changed,
            complexity_reduction,
            estimated_cost: rules_changed as f64 * self.cost_per_rule,
            risk_level: 0,
        };
        *statute = edited;
        self.correction_history
            .entry(statute.id.clone())
            .or_default()
            .push(CorrectionRecord {
                proposal_id: proposal.id.clone(),
                statute_id: statute.id.clone(),
                original_state,
                timestamp: clock.now(),
                impact: impact.clone(),
            });
        Ok(impact)
    }

    /// Rollback correction: the statute as it was before the last correction
    /// applied to it. The record is consumed, so the next call returns the
    /// state before the correction before that.
    pub fn rollback(&mut self, statute_id: &str) -> Result<Statute, String> {
        if let Some(history) = self.correction_history.get_mut(statute_id)
            && let Some(record) = history.pop()
        {
            return Ok(record.original_state);
        }
        Err("No correction history found".to_string())
    }
}

/// `And` of the conditions, `None` for none.
fn conjunction(conditions: impl Iterator<Item = Condition>) -> Option<Condition> {
    conditions.reduce(|a, b| Condition::And(Box::new(a), Box::new(b)))
}

/// Both statutes apply under mutually entailing conditions (decided
/// exactly), the title and periods aside.
fn ensure_same_applicability(before: &Statute, after: &Statute) -> Result<(), VerifierError> {
    let same_conditions = before.preconditions == after.preconditions
        && before.exceptions.len() == after.exceptions.len()
        && before
            .exceptions
            .iter()
            .zip(&after.exceptions)
            .all(|(x, y)| x.condition == y.condition);
    if same_conditions {
        return Ok(());
    }
    let (cb, ca) = (applicability(before), applicability(after));
    let forward = entails_opt(cb.as_ref(), ca.as_ref());
    let backward = entails_opt(ca.as_ref(), cb.as_ref());
    match (forward, backward) {
        (Decision::Yes { .. }, Decision::Yes { .. }) => Ok(()),
        (Decision::Undecided { reason }, _) | (_, Decision::Undecided { reason }) => {
            Err(VerifierError::unsupported(format!(
                "the edit could not be shown to leave the applicability unchanged: {reason}"
            )))
        }
        _ => Err(VerifierError::invalid_input(
            "the edit would change when the statute applies",
        )),
    }
}

/// Correction proposal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectionProposal {
    /// Proposal ID
    pub id: String,
    /// Statute ID to correct
    pub statute_id: String,
    /// Type of correction
    pub correction_type: CorrectionType,
    /// Description
    pub description: String,
    /// Confidence score (0.0-1.0)
    pub confidence: f64,
    /// The machine-applicable edit, a [`CorrectionEdit`] encoded as JSON;
    /// `None` for a finding that needs a human.
    pub correction_code: Option<String>,
}

impl CorrectionProposal {
    /// Create a new correction proposal
    pub fn new(
        statute_id: String,
        correction_type: CorrectionType,
        description: String,
        confidence: f64,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            statute_id,
            correction_type,
            description,
            confidence,
            correction_code: None,
        }
    }

    /// The proposal with a machine-applicable edit.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when the edit cannot be serialised.
    pub fn with_edit(mut self, edit: &CorrectionEdit) -> Result<Self, VerifierError> {
        self.correction_code = Some(edit.encode()?);
        Ok(self)
    }
}

/// Type of correction
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CorrectionType {
    /// Logical inconsistency
    LogicalInconsistency,
    /// Ambiguous language
    AmbiguousLanguage,
    /// Outdated reference
    OutdatedReference,
    /// Circular dependency
    CircularDependency,
    /// Missing prerequisite
    MissingPrerequisite,
}

/// The impact of an applied correction, measured on the corrected statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectionImpact {
    /// The number of entity types the statute applies to (`applies_to`);
    /// 0 for a statute that names none.
    pub affected_entities: usize,
    /// The number of preconditions and exceptions the edit removed or
    /// changed.
    pub affected_rules: usize,
    /// The reduction of the statute's condition nodes in percent (negative
    /// when the edit adds some; 0 for a statute without conditions).
    pub complexity_reduction: f64,
    /// `affected_rules` times the cost per rule configured with
    /// [`StatuteCorrector::with_cost_per_rule`]; `0.0` without it.
    pub estimated_cost: f64,
    /// 0 for every applied correction: an edit is applied only after it is
    /// shown not to change when the statute applies.
    pub risk_level: u8,
}

/// Correction record for history
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(super) struct CorrectionRecord {
    pub(super) proposal_id: String,
    pub(super) statute_id: String,
    pub(super) original_state: Statute,
    pub(super) timestamp: chrono::DateTime<chrono::Utc>,
    pub(super) impact: CorrectionImpact,
}
