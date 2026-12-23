//! Statute-by-statute evaluation of a scenario.

use super::{
    Scenario, ScenarioSimulator, SimulationError, SimulationParameter, SimulationResult,
    clock_seconds,
};
use crate::Effect;
use crate::applicability::{Applicability, NotApplicableReason, StateContext, assess};

/// What happened to one statute of a scenario.
#[derive(Debug, Clone, PartialEq)]
pub enum StatuteOutcome {
    /// The statute applies; its effect is in the result.
    Applied {
        /// The statute id.
        statute_id: String,
        /// Its effect.
        effect: Effect,
    },
    /// The statute does not apply.
    NotApplicable {
        /// The statute id.
        statute_id: String,
        /// Why not.
        reason: NotApplicableReason,
    },
    /// The simulated facts do not decide the statute.
    Undetermined {
        /// The statute id.
        statute_id: String,
        /// What could not be decided.
        reasons: Vec<String>,
    },
}

/// The full outcome of [`ScenarioSimulator::simulate_detailed`].
#[derive(Debug, Clone)]
pub struct ScenarioOutcome {
    /// The result: the simulated state and the effects of the statutes
    /// that applied.
    pub result: SimulationResult,
    /// One entry per statute of the scenario, in order.
    pub statutes: Vec<StatuteOutcome>,
}

impl ScenarioOutcome {
    /// The statutes the facts could not decide, with what was missing.
    pub fn undetermined(&self) -> Vec<(&str, &[String])> {
        self.statutes
            .iter()
            .filter_map(|o| match o {
                StatuteOutcome::Undetermined {
                    statute_id,
                    reasons,
                } => Some((statute_id.as_str(), reasons.as_slice())),
                _ => None,
            })
            .collect()
    }

    /// The ids of the statutes that applied.
    pub fn applied_ids(&self) -> Vec<&str> {
        self.statutes
            .iter()
            .filter_map(|o| match o {
                StatuteOutcome::Applied { statute_id, .. } => Some(statute_id.as_str()),
                _ => None,
            })
            .collect()
    }
}

impl ScenarioSimulator {
    pub(super) fn evaluate_scenario(
        &self,
        entity_id: &str,
        scenario: &Scenario,
    ) -> Result<ScenarioOutcome, SimulationError> {
        let twin = self
            .twins
            .get(entity_id)
            .ok_or_else(|| SimulationError::TwinNotFound(entity_id.to_string()))?;
        let mut state = twin.get_current_state().clone();
        for param in scenario.parameters() {
            match param {
                SimulationParameter::Attribute { key, value } => {
                    state.set_attribute(key.clone(), value.clone());
                }
                SimulationParameter::Relationship {
                    relationship_type,
                    target_id,
                } => {
                    state.add_relationship(relationship_type.clone(), target_id.clone());
                }
                SimulationParameter::Timestamp(ts) => state.timestamp = *ts,
            }
        }

        let mut statutes = Vec::with_capacity(scenario.statutes().len());
        let mut effects = Vec::new();
        {
            let context = StateContext::new(&state);
            for statute in scenario.statutes() {
                statutes.push(match assess(statute, &context) {
                    Applicability::Applies => {
                        effects.push(statute.effect.clone());
                        StatuteOutcome::Applied {
                            statute_id: statute.id.clone(),
                            effect: statute.effect.clone(),
                        }
                    }
                    Applicability::DoesNotApply(reason) => StatuteOutcome::NotApplicable {
                        statute_id: statute.id.clone(),
                        reason,
                    },
                    Applicability::Undetermined(reasons) => StatuteOutcome::Undetermined {
                        statute_id: statute.id.clone(),
                        reasons,
                    },
                });
            }
        }
        let result = SimulationResult::success_at(
            scenario.id.clone(),
            entity_id.to_string(),
            effects,
            state,
            clock_seconds(self.clock.as_ref()),
        );
        Ok(ScenarioOutcome { result, statutes })
    }
}
