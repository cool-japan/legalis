//! Federal preemption of lower-level statutes.
//!
//! A federal statute **preempts** a state or local statute in two ways
//! (U.S. Const. art. VI, cl. 2; *Arizona v. United States*, 567 U.S. 387
//! (2012)):
//!
//! * **expressly**: the federal statute declares that it displaces lower
//!   law ([`HierarchyManager::set_express_preemption`]); every lower-level
//!   statute below it in the hierarchy is then preempted;
//! * by **conflict**: some context exists in which both statutes apply and
//!   their effects conflict (a right given and taken away, a duty to do
//!   and not to do the same thing), so that the lower statute cannot be
//!   obeyed together with the federal one. This is decided exactly by
//!   [`crate::contradiction::joint_applicability`].
//!
//! Only statutes **below** the federal statute in the hierarchy (the
//! parent links given to [`HierarchyManager::add_statute`] lead to it) and
//! of a lower rank can be preempted. Field preemption (Congress has
//! occupied the field) is not inferred; declare it as express preemption.

use super::{HierarchyManager, JurisdictionLevel};
use crate::contradiction::{effects_conflict, joint_applicability};

/// How a statute is preempted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreemptionKind {
    /// The federal statute declares preemption.
    Express,
    /// Both statutes apply in the context described and conflict there.
    Conflict {
        /// A context in which both statutes apply.
        witness: String,
    },
}

/// A lower-level statute preempted by a federal statute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preemption {
    /// The preempting federal statute.
    pub federal_id: String,
    /// The preempted statute.
    pub preempted_id: String,
    /// Why.
    pub kind: PreemptionKind,
}

/// A statute pair whose conflict could not be decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndecidedPreemption {
    /// The lower-level statute.
    pub statute_id: String,
    /// Why the procedure did not decide.
    pub reason: String,
}

/// The preemption of one federal statute.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreemptionReport {
    /// Statutes shown to be preempted.
    pub preempted: Vec<Preemption>,
    /// Lower-level statutes below the federal statute that could not be
    /// judged; they are neither reported as preempted nor assumed
    /// compatible.
    pub undecided: Vec<UndecidedPreemption>,
}

/// An error in a preemption query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreemptionError {
    /// No statute with this id is known.
    #[error("unknown statute: {0}")]
    UnknownStatute(String),
    /// The statute is not at the federal level.
    #[error("statute {0} is not a federal statute")]
    NotFederal(String),
    /// Nothing was shown to be preempted and at least one statute could
    /// not be judged.
    #[error("preemption of statute {statute_id} is not decided: {reason}")]
    Undecided {
        /// The lower-level statute that could not be judged.
        statute_id: String,
        /// Why.
        reason: String,
    },
}

impl HierarchyManager {
    /// Declares that a federal statute expressly preempts all lower law
    /// below it. Unknown ids are recorded too: they take effect when the
    /// statute is added.
    pub fn set_express_preemption(&mut self, federal_statute_id: impl Into<String>) {
        self.express_preemption.insert(federal_statute_id.into());
    }

    /// Whether the statute's path to the top of the hierarchy (parent
    /// links) passes through `ancestor`.
    fn is_below(&self, statute_id: &str, ancestor: &str) -> bool {
        // The path of a statute id: itself, then its parents.
        self.get_hierarchy_path(statute_id)
            .iter()
            .skip(1)
            .any(|p| p == ancestor)
    }

    /// The statutes preempted by a federal statute and those that could not
    /// be judged (see the [module documentation](self)). Results are in
    /// order of statute id.
    ///
    /// # Errors
    ///
    /// [`PreemptionError::UnknownStatute`] and
    /// [`PreemptionError::NotFederal`].
    pub fn preemption_report(
        &self,
        federal_statute_id: &str,
    ) -> Result<PreemptionReport, PreemptionError> {
        let (federal, level) = self
            .statutes
            .get(federal_statute_id)
            .ok_or_else(|| PreemptionError::UnknownStatute(federal_statute_id.to_string()))?;
        if *level != JurisdictionLevel::Federal {
            return Err(PreemptionError::NotFederal(federal_statute_id.to_string()));
        }
        let federal_rank = self.precedence.rank(JurisdictionLevel::Federal);
        let express = self.express_preemption.contains(federal_statute_id);

        let mut candidates: Vec<&String> = self.statutes.keys().collect();
        candidates.sort();
        let mut report = PreemptionReport::default();
        for id in candidates {
            let Some((lower, lower_level)) = self.statutes.get(id) else {
                continue;
            };
            if id == federal_statute_id
                || self.precedence.rank(*lower_level) >= federal_rank
                || !self.is_below(id, federal_statute_id)
            {
                continue;
            }
            if express {
                report.preempted.push(Preemption {
                    federal_id: federal_statute_id.to_string(),
                    preempted_id: id.clone(),
                    kind: PreemptionKind::Express,
                });
                continue;
            }
            if !effects_conflict(&federal.effect, &lower.effect) {
                continue;
            }
            match joint_applicability(federal, lower) {
                Ok(Some(witness)) => report.preempted.push(Preemption {
                    federal_id: federal_statute_id.to_string(),
                    preempted_id: id.clone(),
                    kind: PreemptionKind::Conflict {
                        witness: super::witness_text(witness),
                    },
                }),
                Ok(None) => {}
                Err(reason) => report.undecided.push(UndecidedPreemption {
                    statute_id: id.clone(),
                    reason,
                }),
            }
        }
        Ok(report)
    }

    /// Whether a federal statute preempts at least one lower-level statute
    /// below it.
    ///
    /// # Errors
    ///
    /// The errors of [`HierarchyManager::preemption_report`], and
    /// [`PreemptionError::Undecided`] when nothing was shown to be
    /// preempted but some statute could not be judged.
    pub fn try_has_federal_preemption(
        &self,
        federal_statute_id: &str,
    ) -> Result<bool, PreemptionError> {
        let report = self.preemption_report(federal_statute_id)?;
        if !report.preempted.is_empty() {
            return Ok(true);
        }
        match report.undecided.into_iter().next() {
            Some(undecided) => Err(PreemptionError::Undecided {
                statute_id: undecided.statute_id,
                reason: undecided.reason,
            }),
            None => Ok(false),
        }
    }
}
