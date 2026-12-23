//! Scenario Simulation with Digital Twins
//!
//! "What-if" analysis of legal outcomes: a [`Scenario`] changes a copy of a
//! digital twin's state (attributes, relationships, the time) and the
//! scenario's statutes are evaluated against the changed state.
//!
//! A statute's effect is in the result only when the statute applies to
//! the simulated state, as decided by [`crate::applicability::assess`]
//! (temporal validity, every precondition, exceptions) through a
//! [`crate::applicability::StateContext`]: attributes follow the
//! conventions of [`crate::AttributeBasedContext`], relationships come from
//! the state's relationship map and the current time from the state's
//! timestamp ([`SimulationParameter::Timestamp`]). A statute the simulated
//! facts cannot decide fails [`ScenarioSimulator::simulate`];
//! [`ScenarioSimulator::simulate_detailed`] reports it next to the
//! statutes that applied and those that did not.
//!
//! Effects are reported, not written into the state: an [`Effect`] carries
//! no machine-readable change of attributes.
//!
//! [`SimulationComparison`] reports every difference between consecutive
//! results: attributes added, removed or changed, relationships added or
//! removed, and effects that apply in one result but not the other.

use crate::clock::{Clock, SystemClock};
use crate::digital_twin::{EntityState, LegalDigitalTwin};
use crate::{Effect, Statute};
use std::collections::HashMap;
use std::sync::Arc;

mod diff;
mod outcome;

pub use outcome::{ScenarioOutcome, StatuteOutcome};

/// Scenario for simulation
///
/// # Example
///
/// ```
/// use legalis_core::scenario_simulation::{Scenario, SimulationParameter};
/// use legalis_core::digital_twin::LegalDigitalTwin;
///
/// let mut scenario = Scenario::new("tax-increase");
/// scenario.add_parameter(SimulationParameter::Attribute {
///     key: "income".to_string(),
///     value: "100000".to_string(),
/// });
///
/// assert_eq!(scenario.parameter_count(), 1);
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Scenario {
    /// Scenario ID
    pub id: String,
    /// Scenario description
    pub description: String,
    /// Parameters to modify
    parameters: Vec<SimulationParameter>,
    /// Statutes to apply
    statutes: Vec<Statute>,
    /// Metadata
    metadata: HashMap<String, String>,
}

impl Scenario {
    /// Create a new scenario
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            description: String::new(),
            parameters: Vec::new(),
            statutes: Vec::new(),
            metadata: HashMap::new(),
        }
    }

    /// Set description
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Add a simulation parameter
    pub fn add_parameter(&mut self, param: SimulationParameter) {
        self.parameters.push(param);
    }

    /// Add a statute to apply
    pub fn add_statute(&mut self, statute: Statute) {
        self.statutes.push(statute);
    }

    /// Get parameters
    pub fn parameters(&self) -> &[SimulationParameter] {
        &self.parameters
    }

    /// Get statutes
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }

    /// Get parameter count
    pub fn parameter_count(&self) -> usize {
        self.parameters.len()
    }

    /// Set metadata
    pub fn set_metadata(&mut self, key: String, value: String) {
        self.metadata.insert(key, value);
    }

    /// Get metadata
    pub fn get_metadata(&self, key: &str) -> Option<&String> {
        self.metadata.get(key)
    }
}

/// Simulation parameter that modifies digital twin state
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SimulationParameter {
    /// Modify an attribute
    Attribute { key: String, value: String },
    /// Modify a relationship
    Relationship {
        relationship_type: String,
        target_id: String,
    },
    /// Modify timestamp
    Timestamp(u64),
}

/// Result of a scenario simulation
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SimulationResult {
    /// Scenario ID
    pub scenario_id: String,
    /// Entity ID that was simulated
    pub entity_id: String,
    /// Applied effects
    pub effects: Vec<Effect>,
    /// Final state after simulation
    pub final_state: EntityState,
    /// Success flag
    pub success: bool,
    /// Error message if failed
    pub error: Option<String>,
    /// Timestamp of simulation
    pub timestamp: u64,
}

impl SimulationResult {
    /// Create a successful result, stamped with the system clock.
    pub fn success(
        scenario_id: String,
        entity_id: String,
        effects: Vec<Effect>,
        final_state: EntityState,
    ) -> Self {
        Self::success_at(
            scenario_id,
            entity_id,
            effects,
            final_state,
            current_timestamp(),
        )
    }

    /// Create a successful result with an explicit timestamp (Unix
    /// seconds).
    pub fn success_at(
        scenario_id: String,
        entity_id: String,
        effects: Vec<Effect>,
        final_state: EntityState,
        timestamp: u64,
    ) -> Self {
        Self {
            scenario_id,
            entity_id,
            effects,
            final_state,
            success: true,
            error: None,
            timestamp,
        }
    }

    /// Create a failed result
    pub fn failure(scenario_id: String, entity_id: String, error: String) -> Self {
        Self {
            scenario_id,
            entity_id,
            effects: Vec::new(),
            final_state: EntityState::new(),
            success: false,
            error: Some(error),
            timestamp: current_timestamp(),
        }
    }

    /// Get effect count
    pub fn effect_count(&self) -> usize {
        self.effects.len()
    }
}

/// Scenario simulator for digital twins
///
/// # Example
///
/// ```
/// use legalis_core::scenario_simulation::{ScenarioSimulator, Scenario, SimulationParameter};
/// use legalis_core::digital_twin::LegalDigitalTwin;
///
/// let mut simulator = ScenarioSimulator::new();
///
/// let twin = LegalDigitalTwin::new("entity-001", "Individual");
/// simulator.add_twin(twin);
///
/// let mut scenario = Scenario::new("test-scenario");
/// scenario.add_parameter(SimulationParameter::Attribute {
///     key: "income".to_string(),
///     value: "50000".to_string(),
/// });
///
/// let result = simulator.simulate("entity-001", &scenario).unwrap();
/// assert!(result.success);
/// ```
pub struct ScenarioSimulator {
    twins: HashMap<String, LegalDigitalTwin>,
    results: Vec<SimulationResult>,
    clock: Arc<dyn Clock>,
}

impl ScenarioSimulator {
    /// Create a new scenario simulator; results are stamped with the system
    /// clock (see [`Self::with_clock`]).
    pub fn new() -> Self {
        Self {
            twins: HashMap::new(),
            results: Vec::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Stamps results with `clock` (builder style).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add a digital twin
    pub fn add_twin(&mut self, twin: LegalDigitalTwin) {
        self.twins.insert(twin.id.clone(), twin);
    }

    /// Simulates `scenario` for the twin `entity_id`: applies the
    /// scenario's parameters to a copy of the twin's state and returns the
    /// effects of the statutes that apply to it (see the
    /// [module documentation](self)). The result is also kept
    /// ([`Self::get_results`]).
    ///
    /// # Errors
    ///
    /// [`SimulationError::TwinNotFound`]; [`SimulationError::SimulationFailed`]
    /// when the simulated facts do not decide a statute (it names the
    /// statutes and what was missing; [`Self::simulate_detailed`] returns
    /// the full outcome instead).
    pub fn simulate(
        &mut self,
        entity_id: &str,
        scenario: &Scenario,
    ) -> Result<SimulationResult, SimulationError> {
        let outcome = self.evaluate_scenario(entity_id, scenario)?;
        let undetermined = outcome.undetermined();
        if !undetermined.is_empty() {
            let detail: Vec<String> = undetermined
                .iter()
                .map(|(id, reasons)| format!("{id}: {}", reasons.join("; ")))
                .collect();
            return Err(SimulationError::SimulationFailed(format!(
                "the simulated facts do not decide {}",
                detail.join(" | ")
            )));
        }
        self.results.push(outcome.result.clone());
        Ok(outcome.result)
    }

    /// Simulates `scenario` and reports, for every statute, whether it
    /// applied, did not apply (and why) or could not be decided. The result
    /// (with the effects of the statutes that applied) is kept
    /// ([`Self::get_results`]) even when some statute was undecided.
    ///
    /// # Errors
    ///
    /// [`SimulationError::TwinNotFound`].
    pub fn simulate_detailed(
        &mut self,
        entity_id: &str,
        scenario: &Scenario,
    ) -> Result<ScenarioOutcome, SimulationError> {
        let outcome = self.evaluate_scenario(entity_id, scenario)?;
        self.results.push(outcome.result.clone());
        Ok(outcome)
    }

    /// Run multiple scenarios in batch
    pub fn batch_simulate(
        &mut self,
        entity_id: &str,
        scenarios: &[Scenario],
    ) -> Vec<Result<SimulationResult, SimulationError>> {
        scenarios
            .iter()
            .map(|scenario| self.simulate(entity_id, scenario))
            .collect()
    }

    /// Get all simulation results
    pub fn get_results(&self) -> &[SimulationResult] {
        &self.results
    }

    /// Get results for a specific entity
    pub fn get_results_for_entity(&self, entity_id: &str) -> Vec<&SimulationResult> {
        self.results
            .iter()
            .filter(|r| r.entity_id == entity_id)
            .collect()
    }

    /// Clear all results
    pub fn clear_results(&mut self) {
        self.results.clear();
    }

    /// Get twin count
    pub fn twin_count(&self) -> usize {
        self.twins.len()
    }

    /// Get result count
    pub fn result_count(&self) -> usize {
        self.results.len()
    }
}

impl Default for ScenarioSimulator {
    fn default() -> Self {
        Self::new()
    }
}

/// Comparison of multiple simulation results
#[derive(Debug)]
pub struct SimulationComparison {
    /// Results being compared
    pub results: Vec<SimulationResult>,
    /// Differences between each result and the next, in order: for every
    /// consecutive pair, changed attributes by key, then relationship
    /// differences by type and target. Only the kinds [`StateDifference`]
    /// expresses; [`SimulationComparison::changes`] has every change.
    pub differences: Vec<StateDifference>,
}

impl SimulationComparison {
    /// Compares each result with the next one. `differences` holds the
    /// kinds of difference [`StateDifference`] can express (changed
    /// attributes, added and removed relationships); [`Self::changes`]
    /// also reports added and removed attributes and effects.
    pub fn compare(results: Vec<SimulationResult>) -> Self {
        let differences = results
            .windows(2)
            .flat_map(|w| Self::compare_pair(&w[0], &w[1]))
            .filter_map(StateChange::into_difference)
            .collect();
        Self {
            results,
            differences,
        }
    }

    /// Every change between consecutive results, in the order of
    /// [`Self::compare_pair`].
    pub fn changes(&self) -> Vec<StateChange> {
        self.results
            .windows(2)
            .flat_map(|w| Self::compare_pair(&w[0], &w[1]))
            .collect()
    }

    /// Every change from `before` to `after`: attributes added, removed
    /// or changed (by key), relationships added or removed (by type, then
    /// target), and effects that apply in only one of the two.
    pub fn compare_pair(before: &SimulationResult, after: &SimulationResult) -> Vec<StateChange> {
        diff::differences(before, after)
    }

    /// Get difference count
    pub fn difference_count(&self) -> usize {
        self.differences.len()
    }
}

/// Difference between two states
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StateDifference {
    /// Attribute value changed
    AttributeChanged {
        key: String,
        old_value: String,
        new_value: String,
    },
    /// Relationship added
    RelationshipAdded {
        relationship_type: String,
        target_id: String,
    },
    /// Relationship removed
    RelationshipRemoved {
        relationship_type: String,
        target_id: String,
    },
}

/// A change between two simulation results ([`SimulationComparison::changes`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum StateChange {
    /// Attribute value changed
    AttributeChanged {
        /// The attribute.
        key: String,
        /// Its earlier value.
        old_value: String,
        /// Its later value.
        new_value: String,
    },
    /// Attribute present only in the later state
    AttributeAdded {
        /// The attribute.
        key: String,
        /// Its value.
        value: String,
    },
    /// Attribute present only in the earlier state
    AttributeRemoved {
        /// The attribute.
        key: String,
        /// Its value.
        value: String,
    },
    /// Relationship added
    RelationshipAdded {
        /// The relationship type.
        relationship_type: String,
        /// The related entity.
        target_id: String,
    },
    /// Relationship removed
    RelationshipRemoved {
        /// The relationship type.
        relationship_type: String,
        /// The related entity.
        target_id: String,
    },
    /// Effect in the later result only
    EffectAdded {
        /// The effect.
        effect: Effect,
    },
    /// Effect in the earlier result only
    EffectRemoved {
        /// The effect.
        effect: Effect,
    },
}

impl StateChange {
    /// The same change as a [`StateDifference`], for the kinds it can
    /// express.
    #[must_use]
    pub fn into_difference(self) -> Option<StateDifference> {
        match self {
            Self::AttributeChanged {
                key,
                old_value,
                new_value,
            } => Some(StateDifference::AttributeChanged {
                key,
                old_value,
                new_value,
            }),
            Self::RelationshipAdded {
                relationship_type,
                target_id,
            } => Some(StateDifference::RelationshipAdded {
                relationship_type,
                target_id,
            }),
            Self::RelationshipRemoved {
                relationship_type,
                target_id,
            } => Some(StateDifference::RelationshipRemoved {
                relationship_type,
                target_id,
            }),
            Self::AttributeAdded { .. }
            | Self::AttributeRemoved { .. }
            | Self::EffectAdded { .. }
            | Self::EffectRemoved { .. } => None,
        }
    }
}

/// Helper function to get current timestamp
fn current_timestamp() -> u64 {
    clock_seconds(&SystemClock)
}

/// `clock`'s Unix seconds; 0 for an instant before 1970.
fn clock_seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

/// Simulation errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum SimulationError {
    #[error("Twin not found: {0}")]
    TwinNotFound(String),

    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    #[error("Simulation failed: {0}")]
    SimulationFailed(String),
}

#[cfg(test)]
mod real_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EffectType;

    #[test]
    fn test_scenario_creation() {
        let scenario = Scenario::new("test-scenario").with_description("A test scenario");

        assert_eq!(scenario.id, "test-scenario");
        assert_eq!(scenario.description, "A test scenario");
    }

    #[test]
    fn test_add_parameters() {
        let mut scenario = Scenario::new("test");

        scenario.add_parameter(SimulationParameter::Attribute {
            key: "age".to_string(),
            value: "25".to_string(),
        });

        assert_eq!(scenario.parameter_count(), 1);
    }

    #[test]
    fn test_simulator() {
        let mut simulator = ScenarioSimulator::new();

        let twin = LegalDigitalTwin::new("entity-001", "Individual");
        simulator.add_twin(twin);

        assert_eq!(simulator.twin_count(), 1);
    }

    #[test]
    fn test_simulation() {
        let mut simulator = ScenarioSimulator::new();

        let twin = LegalDigitalTwin::new("entity-001", "Individual");
        simulator.add_twin(twin);

        let mut scenario = Scenario::new("income-test");
        scenario.add_parameter(SimulationParameter::Attribute {
            key: "income".to_string(),
            value: "50000".to_string(),
        });

        let result = simulator.simulate("entity-001", &scenario).unwrap();

        assert!(result.success);
        assert_eq!(result.entity_id, "entity-001");
        assert_eq!(
            result.final_state.get_attribute("income"),
            Some(&"50000".to_string())
        );
    }

    #[test]
    fn test_batch_simulation() {
        let mut simulator = ScenarioSimulator::new();

        let twin = LegalDigitalTwin::new("entity-001", "Individual");
        simulator.add_twin(twin);

        let scenario1 = Scenario::new("scenario-1");
        let scenario2 = Scenario::new("scenario-2");

        let results = simulator.batch_simulate("entity-001", &[scenario1, scenario2]);

        assert_eq!(results.len(), 2);
        assert!(results[0].is_ok());
        assert!(results[1].is_ok());
    }

    #[test]
    fn test_simulation_with_statute() {
        let mut simulator = ScenarioSimulator::new();

        let twin = LegalDigitalTwin::new("entity-001", "Individual");
        simulator.add_twin(twin);

        let mut scenario = Scenario::new("tax-scenario");
        let statute = Statute::new(
            "tax-001",
            "Tax Statute",
            Effect::new(EffectType::Grant, "Tax benefit"),
        );
        scenario.add_statute(statute);

        let result = simulator.simulate("entity-001", &scenario).unwrap();

        assert!(result.success);
        assert_eq!(result.effect_count(), 1);
    }

    #[test]
    fn test_simulation_result_filtering() {
        let mut simulator = ScenarioSimulator::new();

        let twin1 = LegalDigitalTwin::new("entity-001", "Individual");
        let twin2 = LegalDigitalTwin::new("entity-002", "Individual");

        simulator.add_twin(twin1);
        simulator.add_twin(twin2);

        let scenario = Scenario::new("test");

        simulator.simulate("entity-001", &scenario).unwrap();
        simulator.simulate("entity-002", &scenario).unwrap();

        let results = simulator.get_results_for_entity("entity-001");
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_simulation_comparison() {
        let result1 = SimulationResult::success(
            "scenario-1".to_string(),
            "entity-001".to_string(),
            vec![],
            EntityState::new(),
        );

        let result2 = SimulationResult::success(
            "scenario-2".to_string(),
            "entity-001".to_string(),
            vec![],
            EntityState::new(),
        );

        let comparison = SimulationComparison::compare(vec![result1, result2]);

        assert_eq!(comparison.results.len(), 2);
    }

    #[test]
    fn test_twin_not_found() {
        let mut simulator = ScenarioSimulator::new();
        let scenario = Scenario::new("test");

        let result = simulator.simulate("nonexistent", &scenario);

        assert!(result.is_err());
    }
}
