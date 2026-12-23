//! Workflow helpers for common legal processes.
//!
//! This module provides pre-built workflows and helpers for common legal
//! operations, making it easier to implement standard legal processes.
//!
//! # Common Workflows
//!
//! - **Eligibility Checking**: Determine if an entity qualifies for a benefit
//! - **Compliance Verification**: Check if actions comply with regulations
//! - **Decision Trees**: Navigate complex legal decision pathways
//! - **Application Processing**: Handle multi-step application workflows
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//! use legalis_core::workflows::{EligibilityChecker, WorkflowContext};
//!
//! let statute = Statute::new(
//!     "benefit-1",
//!     "Low Income Benefit",
//!     Effect::new(EffectType::Grant, "Monthly benefit of $500")
//! )
//! .with_precondition(Condition::Age {
//!     operator: ComparisonOp::GreaterOrEqual,
//!     value: 18
//! })
//! .with_precondition(Condition::Income {
//!     operator: ComparisonOp::LessThan,
//!     value: 30000
//! });
//!
//! let mut context = WorkflowContext::new();
//! context.set_age(25);
//! context.set_income(25000);
//!
//! let checker = EligibilityChecker::new(vec![statute]);
//! let results = checker.check_eligibility(&context);
//!
//! assert_eq!(results.len(), 1);
//! assert!(results[0].is_eligible);
//! ```

use crate::{BasicEntity, Condition, Effect, EffectType, EvaluationContext, LegalEntity, Statute};
use chrono::NaiveDate;
use std::collections::HashMap;

/// Context for workflow execution.
///
/// Stores all the information needed to evaluate legal conditions
/// and make determinations during a workflow.
#[derive(Debug, Clone)]
pub struct WorkflowContext {
    entity: BasicEntity,
    metadata: HashMap<String, String>,
}

impl WorkflowContext {
    /// Create a new workflow context.
    pub fn new() -> Self {
        Self {
            entity: BasicEntity::new(),
            metadata: HashMap::new(),
        }
    }

    /// Create a context from an entity.
    pub fn from_entity(entity: BasicEntity) -> Self {
        Self {
            entity,
            metadata: HashMap::new(),
        }
    }

    /// Set age attribute.
    pub fn set_age(&mut self, age: u32) {
        self.entity.set_attribute("age", age.to_string());
    }

    /// Set income attribute.
    pub fn set_income(&mut self, income: u64) {
        self.entity.set_attribute("income", income.to_string());
    }

    /// Set a custom attribute.
    pub fn set_attribute(&mut self, key: &str, value: impl ToString) {
        self.entity.set_attribute(key, value.to_string());
    }

    /// Get an attribute value.
    pub fn get_attribute(&self, key: &str) -> Option<String> {
        self.entity.get_attribute(key).map(|s| s.to_string())
    }

    /// Set metadata (workflow-specific data).
    pub fn set_metadata(&mut self, key: impl ToString, value: impl ToString) {
        self.metadata.insert(key.to_string(), value.to_string());
    }

    /// Get metadata value.
    pub fn get_metadata(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).map(|s| s.as_str())
    }

    /// Get the underlying entity.
    pub fn entity(&self) -> &BasicEntity {
        &self.entity
    }

    /// Get mutable reference to the underlying entity.
    pub fn entity_mut(&mut self) -> &mut BasicEntity {
        &mut self.entity
    }

    /// All attributes of the entity as an evaluation context, for
    /// [`Condition::evaluate_simple`].
    pub(crate) fn attribute_context(&self) -> crate::AttributeBasedContext {
        crate::AttributeBasedContext::new(self.entity.attributes.clone())
    }
}

impl Default for WorkflowContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads facts under the attribute conventions of
/// [`crate::AttributeBasedContext`] (`region.<type>` / `region`,
/// `relationship.<type>` / `relationship`, `current_date`,
/// `residency_months`, `duration_<unit>`, `percentage_<context>`, formula
/// variables), including what is unknown: an absent region or relationship
/// list makes `try_check_geographic` / `try_check_relationship` answer
/// `None`.
impl EvaluationContext for WorkflowContext {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.entity.get_attribute(key).map(|s| s.to_string())
    }

    fn get_age(&self) -> Option<u32> {
        self.get_attribute("age")?.parse().ok()
    }

    fn get_income(&self) -> Option<u64> {
        self.get_attribute("income")?.parse().ok()
    }

    fn get_current_date(&self) -> Option<NaiveDate> {
        self.attribute_context().get_current_date()
    }

    fn get_current_timestamp(&self) -> Option<i64> {
        self.attribute_context().get_current_timestamp()
    }

    fn check_geographic(&self, region_type: crate::RegionType, region_id: &str) -> bool {
        self.attribute_context()
            .check_geographic(region_type, region_id)
    }

    fn check_relationship(
        &self,
        relationship_type: crate::RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.attribute_context()
            .check_relationship(relationship_type, target_id)
    }

    fn get_residency_months(&self) -> Option<u32> {
        self.attribute_context().get_residency_months()
    }

    fn get_duration(&self, unit: crate::DurationUnit) -> Option<u32> {
        self.attribute_context().get_duration(unit)
    }

    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.attribute_context().get_percentage(context)
    }

    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.attribute_context().evaluate_formula(formula)
    }

    fn try_check_geographic(
        &self,
        region_type: crate::RegionType,
        region_id: &str,
    ) -> Option<bool> {
        self.attribute_context()
            .try_check_geographic(region_type, region_id)
    }

    fn try_check_relationship(
        &self,
        relationship_type: crate::RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        self.attribute_context()
            .try_check_relationship(relationship_type, target_id)
    }

    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        self.attribute_context().try_evaluate_formula(formula)
    }
}

/// Result of an eligibility check.
#[derive(Debug, Clone, PartialEq)]
pub struct EligibilityResult {
    /// The statute that was checked.
    pub statute_id: String,
    /// Whether the entity is eligible.
    pub is_eligible: bool,
    /// The effect that would apply if eligible.
    pub effect: Option<Effect>,
    /// Reason for ineligibility (if not eligible).
    pub reason: Option<String>,
    /// Missing attributes that prevented determination.
    pub missing_attributes: Vec<String>,
}

/// Eligibility checker for benefits and programs.
///
/// Checks whether an entity meets the requirements for one or more
/// legal benefits or programs.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_core::workflows::{EligibilityChecker, WorkflowContext};
///
/// let statute = Statute::new(
///     "senior-benefit",
///     "Senior Citizen Benefit",
///     Effect::new(EffectType::Grant, "Free transit pass")
/// )
/// .with_precondition(Condition::Age {
///     operator: ComparisonOp::GreaterOrEqual,
///     value: 65
/// });
///
/// let mut context = WorkflowContext::new();
/// context.set_age(70);
///
/// let checker = EligibilityChecker::new(vec![statute]);
/// let results = checker.check_eligibility(&context);
///
/// assert_eq!(results[0].is_eligible, true);
/// ```
pub struct EligibilityChecker {
    statutes: Vec<Statute>,
}

impl EligibilityChecker {
    /// Create a new eligibility checker with the given statutes.
    pub fn new(statutes: Vec<Statute>) -> Self {
        Self { statutes }
    }

    /// Check eligibility for all statutes.
    pub fn check_eligibility(&self, context: &WorkflowContext) -> Vec<EligibilityResult> {
        self.statutes
            .iter()
            .map(|statute| self.check_statute(statute, context))
            .collect()
    }

    /// Check eligibility for a single statute.
    ///
    /// Every attribute of the context is available, and the statute is
    /// judged as a whole with [`Condition::evaluate_simple`]: its period of
    /// validity (on the `current_date` attribute), every precondition and
    /// every exception. A precondition that is false or an exception that
    /// holds makes the entity not eligible. Otherwise, anything that cannot
    /// be decided makes it not (yet) eligible, and `missing_attributes`
    /// lists every attribute the undecided conditions refer to that the
    /// context lacks (sorted).
    pub fn check_statute(&self, statute: &Statute, context: &WorkflowContext) -> EligibilityResult {
        use crate::forward_chaining::{SimpleVerdict, assess_simple};
        let (is_eligible, reason, missing) =
            match assess_simple(statute, &context.attribute_context()) {
                SimpleVerdict::Applies => (true, None, Vec::new()),
                SimpleVerdict::DoesNotApply(why) => (false, Some(why), Vec::new()),
                SimpleVerdict::Undetermined { reasons, missing } => (
                    false,
                    Some(format!("Undetermined: {}", reasons.join("; "))),
                    missing.into_iter().collect(),
                ),
            };
        EligibilityResult {
            statute_id: statute.id.clone(),
            is_eligible,
            effect: if is_eligible {
                Some(statute.effect.clone())
            } else {
                None
            },
            reason,
            missing_attributes: missing,
        }
    }

    /// Get all statutes this checker evaluates.
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }

    /// Filter results to only eligible statutes.
    pub fn filter_eligible(&self, results: Vec<EligibilityResult>) -> Vec<EligibilityResult> {
        results.into_iter().filter(|r| r.is_eligible).collect()
    }
}

/// Compliance verification result.
#[derive(Debug, Clone, PartialEq)]
pub struct ComplianceResult {
    /// Whether the action is compliant.
    pub is_compliant: bool,
    /// Violated statutes (if not compliant).
    pub violations: Vec<String>,
    /// Warnings (non-critical issues).
    pub warnings: Vec<String>,
}

/// Effect parameter naming the action(s) a prohibition or obligation
/// governs (several separated by commas).
pub const ACTION_PARAMETER: &str = "action";
/// Effect parameter of an obligation naming the attribute that records its
/// fulfilment (`"true"` when fulfilled).
pub const FULFILLED_WHEN_PARAMETER: &str = "fulfilled_when";
/// Attribute holding the entity type, matched against
/// [`Statute::applies_to`].
pub const ENTITY_TYPE_ATTRIBUTE: &str = "entity_type";

/// Compliance verifier for regulatory requirements.
///
/// Checks whether a proposed action complies with applicable statutes.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_core::workflows::{ComplianceVerifier, WorkflowContext};
///
/// let prohibition = Statute::new(
///     "age-restriction",
///     "Alcohol Purchase Restriction",
///     Effect::new(EffectType::Prohibition, "Cannot purchase alcohol")
///         .with_parameter("action", "purchase_alcohol"),
/// )
/// .with_precondition(Condition::Age {
///     operator: ComparisonOp::LessThan,
///     value: 21
/// });
///
/// let mut context = WorkflowContext::new();
/// context.set_age(18);
///
/// let verifier = ComplianceVerifier::new(vec![prohibition]);
/// let result = verifier.verify_action("purchase_alcohol", &context);
/// assert!(!result.is_compliant);
/// assert!(!result.violations.is_empty());
///
/// // The prohibition is about another action.
/// assert!(verifier.verify_action("purchase_bread", &context).is_compliant);
/// ```
pub struct ComplianceVerifier {
    statutes: Vec<Statute>,
}

impl ComplianceVerifier {
    /// Create a new compliance verifier.
    pub fn new(statutes: Vec<Statute>) -> Self {
        Self { statutes }
    }

    /// Verify if an action is compliant.
    ///
    /// Only prohibitions and obligations are considered, and only those
    /// that govern `action`:
    ///
    /// 1. **Scope.** The effect parameter [`ACTION_PARAMETER`] lists the
    ///    actions a statute governs (comma-separated); a statute that lists
    ///    other actions is skipped. A statute that lists none cannot be
    ///    related to the action: if it applies (or may apply) it is
    ///    reported in `warnings` as undetermined and the result is not
    ///    compliant. A statute with [`Statute::applies_to`] entity types
    ///    governs only entities whose [`ENTITY_TYPE_ATTRIBUTE`] is one of
    ///    them (an unknown type is undetermined).
    /// 2. **Applicability.** The statute is judged with
    ///    [`Condition::evaluate_simple`] over the context's attributes plus
    ///    `action` set to the action: period of validity, preconditions,
    ///    exceptions. What cannot be decided is reported in `warnings` as
    ///    undetermined and the result is not compliant.
    /// 3. **Outcome.** An applicable prohibition is a violation. An
    ///    applicable obligation with the parameter
    ///    [`FULFILLED_WHEN_PARAMETER`] is a violation unless that attribute
    ///    is `"true"` (undetermined when the attribute is absent); without
    ///    the parameter its fulfilment cannot be checked, so it is reported
    ///    in `warnings` as undetermined and the result is not compliant.
    pub fn verify_action(&self, action: &str, context: &WorkflowContext) -> ComplianceResult {
        use crate::forward_chaining::{SimpleVerdict, assess_simple};
        let mut violations = Vec::new();
        let mut warnings = Vec::new();
        let mut undetermined = false;

        let mut attr_context = context.attribute_context();
        attr_context
            .attributes
            .insert(ACTION_PARAMETER.to_string(), action.to_string());
        let entity_type = attr_context.attributes.get(ENTITY_TYPE_ATTRIBUTE).cloned();

        for statute in &self.statutes {
            let effect_type = &statute.effect.effect_type;
            if !matches!(
                effect_type,
                EffectType::Prohibition | EffectType::Obligation
            ) {
                continue;
            }
            let scope = statute.effect.parameters.get(ACTION_PARAMETER);
            if let Some(list) = scope
                && !list.split(',').any(|a| a.trim() == action)
            {
                continue;
            }
            if !statute.applies_to.is_empty() {
                match &entity_type {
                    Some(t) if statute.applies_to_entity_type(t) => {}
                    Some(_) => continue,
                    None => {
                        undetermined = true;
                        warnings.push(format!(
                            "Undetermined: {}: {} (governs entity types {:?}; attribute '{}' is missing)",
                            statute.id, statute.title, statute.applies_to, ENTITY_TYPE_ATTRIBUTE
                        ));
                        continue;
                    }
                }
            }
            match assess_simple(statute, &attr_context) {
                SimpleVerdict::DoesNotApply(_) => continue,
                SimpleVerdict::Undetermined { reasons, .. } => {
                    undetermined = true;
                    warnings.push(format!(
                        "Undetermined: {}: {} ({})",
                        statute.id,
                        statute.title,
                        reasons.join("; ")
                    ));
                    continue;
                }
                SimpleVerdict::Applies => {}
            }
            if scope.is_none() {
                undetermined = true;
                warnings.push(format!(
                    "Undetermined: {}: {} applies but does not name the actions it governs (effect parameter '{}')",
                    statute.id, statute.title, ACTION_PARAMETER
                ));
                continue;
            }
            match effect_type {
                EffectType::Prohibition => {
                    violations.push(format!("{}: {}", statute.id, statute.title));
                }
                _ => match statute.effect.parameters.get(FULFILLED_WHEN_PARAMETER) {
                    Some(key) => match attr_context.attributes.get(key).map(String::as_str) {
                        Some("true") => {}
                        Some(_) => violations.push(format!(
                            "{}: {} (unmet obligation: '{}' is not true)",
                            statute.id, statute.title, key
                        )),
                        None => {
                            undetermined = true;
                            warnings.push(format!(
                                "Undetermined: {}: {} (fulfilment attribute '{}' is missing)",
                                statute.id, statute.title, key
                            ));
                        }
                    },
                    None => {
                        undetermined = true;
                        warnings.push(format!(
                            "Undetermined: {}: {}: obligation applies; fulfilment not checkable (no '{}' parameter)",
                            statute.id, statute.title, FULFILLED_WHEN_PARAMETER
                        ));
                    }
                },
            }
        }

        ComplianceResult {
            is_compliant: violations.is_empty() && !undetermined,
            violations,
            warnings,
        }
    }

    /// Get all statutes this verifier checks.
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }
}

/// Decision tree node for multi-step legal decisions.
#[derive(Debug, Clone)]
pub enum DecisionNode {
    /// A condition to evaluate.
    Condition {
        condition: Condition,
        on_true: Box<DecisionNode>,
        on_false: Box<DecisionNode>,
    },
    /// A final decision/outcome.
    Outcome {
        description: String,
        effect: Option<EffectType>,
    },
}

impl DecisionNode {
    /// Create a condition node.
    pub fn condition(condition: Condition, on_true: DecisionNode, on_false: DecisionNode) -> Self {
        Self::Condition {
            condition,
            on_true: Box::new(on_true),
            on_false: Box::new(on_false),
        }
    }

    /// Create an outcome node.
    pub fn outcome(description: impl ToString, effect: Option<EffectType>) -> Self {
        Self::Outcome {
            description: description.to_string(),
            effect,
        }
    }

    /// Evaluate the decision tree.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Condition, ComparisonOp, EffectType};
    /// use legalis_core::workflows::{DecisionNode, WorkflowContext};
    ///
    /// let tree = DecisionNode::condition(
    ///     Condition::Age {
    ///         operator: ComparisonOp::GreaterOrEqual,
    ///         value: 18
    ///     },
    ///     DecisionNode::outcome("Adult", Some(EffectType::Grant)),
    ///     DecisionNode::outcome("Minor", None)
    /// );
    ///
    /// let mut context = WorkflowContext::new();
    /// context.set_age(20);
    ///
    /// let outcome = tree.evaluate(&context).unwrap();
    /// assert_eq!(outcome, "Adult");
    /// ```
    pub fn evaluate(&self, context: &WorkflowContext) -> Result<String, String> {
        match self {
            DecisionNode::Condition {
                condition,
                on_true,
                on_false,
            } => {
                // Convert to AttributeBasedContext
                let attr_context = context.attribute_context();

                let result = condition
                    .evaluate_simple(&attr_context)
                    .map_err(|e| e.to_string())?;
                if result {
                    on_true.evaluate(context)
                } else {
                    on_false.evaluate(context)
                }
            }
            DecisionNode::Outcome { description, .. } => Ok(description.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ComparisonOp;

    #[test]
    fn test_workflow_context_basic() {
        let mut context = WorkflowContext::new();
        context.set_age(25);
        context.set_income(50000);

        assert_eq!(context.get_age().unwrap(), 25);
        assert_eq!(context.get_income().unwrap(), 50000);
    }

    #[test]
    fn test_eligibility_checker_eligible() {
        let statute = Statute::new(
            "test-benefit",
            "Test Benefit",
            Effect::new(EffectType::Grant, "Benefit granted"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_precondition(Condition::income(ComparisonOp::LessThan, 30000));

        let mut context = WorkflowContext::new();
        context.set_age(25);
        context.set_income(25000);

        let checker = EligibilityChecker::new(vec![statute]);
        let results = checker.check_eligibility(&context);

        assert_eq!(results.len(), 1);
        assert!(results[0].is_eligible);
    }

    #[test]
    fn test_eligibility_checker_not_eligible() {
        let statute = Statute::new(
            "test-benefit",
            "Test Benefit",
            Effect::new(EffectType::Grant, "Benefit granted"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));

        let mut context = WorkflowContext::new();
        context.set_age(25);

        let checker = EligibilityChecker::new(vec![statute]);
        let results = checker.check_eligibility(&context);

        assert_eq!(results.len(), 1);
        assert!(!results[0].is_eligible);
    }

    #[test]
    fn test_compliance_verifier_compliant() {
        let statute = Statute::new(
            "test-prohibition",
            "Test Prohibition",
            Effect::new(EffectType::Prohibition, "Action prohibited")
                .with_parameter("action", "test_action"),
        )
        .with_precondition(Condition::age(ComparisonOp::LessThan, 18));

        let mut context = WorkflowContext::new();
        context.set_age(25); // Above threshold, so prohibition doesn't apply

        let verifier = ComplianceVerifier::new(vec![statute]);
        let result = verifier.verify_action("test_action", &context);

        assert!(result.is_compliant);
        assert!(result.violations.is_empty());
    }

    #[test]
    fn test_compliance_verifier_violation() {
        let statute = Statute::new(
            "test-prohibition",
            "Test Prohibition",
            Effect::new(EffectType::Prohibition, "Action prohibited")
                .with_parameter("action", "test_action"),
        )
        .with_precondition(Condition::age(ComparisonOp::LessThan, 21));

        let mut context = WorkflowContext::new();
        context.set_age(18); // Below threshold, prohibition applies

        let verifier = ComplianceVerifier::new(vec![statute]);
        let result = verifier.verify_action("test_action", &context);

        assert!(!result.is_compliant);
        assert_eq!(result.violations.len(), 1);
    }

    #[test]
    fn test_decision_tree() {
        let tree = DecisionNode::condition(
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            DecisionNode::outcome("Adult", Some(EffectType::Grant)),
            DecisionNode::outcome("Minor", None),
        );

        let mut context = WorkflowContext::new();
        context.set_age(20);

        let outcome = tree.evaluate(&context).unwrap();
        assert_eq!(outcome, "Adult");
    }

    fn prohibition(id: &str, action: Option<&str>) -> Statute {
        let mut effect = Effect::new(EffectType::Prohibition, id);
        if let Some(a) = action {
            effect = effect.with_parameter(ACTION_PARAMETER, a);
        }
        Statute::new(id, id, effect).with_precondition(Condition::age(ComparisonOp::LessThan, 21))
    }

    #[test]
    fn unrelated_prohibitions_are_not_flagged() {
        // 0.1.6 ignored the action and flagged every applicable prohibition.
        let verifier = ComplianceVerifier::new(vec![
            prohibition("no-alcohol", Some("purchase_alcohol")),
            prohibition("no-tobacco", Some("purchase_tobacco, rent_car")),
        ]);
        let mut ctx = WorkflowContext::new();
        ctx.set_age(18);
        let bread = verifier.verify_action("purchase_bread", &ctx);
        assert!(bread.is_compliant);
        assert!(bread.violations.is_empty() && bread.warnings.is_empty());
        let alcohol = verifier.verify_action("purchase_alcohol", &ctx);
        assert_eq!(
            alcohol.violations,
            vec!["no-alcohol: no-alcohol".to_string()]
        );
        let car = verifier.verify_action("rent_car", &ctx);
        assert_eq!(car.violations, vec!["no-tobacco: no-tobacco".to_string()]);
    }

    #[test]
    fn unscoped_statutes_exceptions_and_entity_types() {
        let mut ctx = WorkflowContext::new();
        ctx.set_age(18);
        // Applies, but names no action: undetermined, not a violation.
        let unscoped = ComplianceVerifier::new(vec![prohibition("general", None)])
            .verify_action("anything", &ctx);
        assert!(!unscoped.is_compliant);
        assert!(unscoped.violations.is_empty());
        assert_eq!(unscoped.warnings.len(), 1);
        // An exception that holds lifts the prohibition.
        let excepted =
            prohibition("no-alcohol", Some("buy")).with_exception(crate::StatuteException::new(
                "guardian",
                "with a guardian",
                Condition::has_attribute("guardian_present"),
            ));
        let v = ComplianceVerifier::new(vec![excepted]);
        assert!(!v.verify_action("buy", &ctx).is_compliant);
        ctx.set_attribute("guardian_present", "yes");
        assert!(v.verify_action("buy", &ctx).is_compliant);
        // Entity types: other types are not governed; unknown is undetermined.
        let corp_only = prohibition("corp", Some("buy")).with_applies_to("Corporation");
        let v = ComplianceVerifier::new(vec![corp_only]);
        let unknown = v.verify_action("buy", &ctx);
        assert!(!unknown.is_compliant && unknown.violations.is_empty());
        ctx.set_attribute(ENTITY_TYPE_ATTRIBUTE, "Individual");
        assert!(v.verify_action("buy", &ctx).is_compliant);
        ctx.set_attribute(ENTITY_TYPE_ATTRIBUTE, "Corporation");
        assert_eq!(v.verify_action("buy", &ctx).violations.len(), 1);
    }

    #[test]
    fn obligations_with_a_fulfilment_attribute_are_checked() {
        let duty = Statute::new(
            "report",
            "Report the sale",
            Effect::new(EffectType::Obligation, "report")
                .with_parameter(ACTION_PARAMETER, "sell")
                .with_parameter(FULFILLED_WHEN_PARAMETER, "reported"),
        );
        let v = ComplianceVerifier::new(vec![duty]);
        let mut ctx = WorkflowContext::new();
        let unknown = v.verify_action("sell", &ctx);
        assert!(!unknown.is_compliant && unknown.violations.is_empty());
        ctx.set_attribute("reported", "false");
        assert_eq!(v.verify_action("sell", &ctx).violations.len(), 1);
        ctx.set_attribute("reported", "true");
        assert!(v.verify_action("sell", &ctx).is_compliant);
        // The action is visible to conditions as the `action` attribute.
        let by_action =
            prohibition("x", Some("a,b")).with_precondition(Condition::AttributeEquals {
                key: ACTION_PARAMETER.into(),
                value: "b".into(),
            });
        let v = ComplianceVerifier::new(vec![by_action]);
        ctx.set_age(1);
        assert!(v.verify_action("a", &ctx).is_compliant);
        assert!(!v.verify_action("b", &ctx).is_compliant);
    }

    #[test]
    fn obligation_without_fulfilment_parameter_is_not_compliant() {
        // Review finding: an applicable obligation whose fulfilment cannot be
        // checked was reported as compliant with a "Required" warning.
        let duty = Statute::new(
            "annual",
            "Annual return",
            Effect::new(EffectType::Obligation, "file").with_parameter(ACTION_PARAMETER, "operate"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
        let v = ComplianceVerifier::new(vec![duty]);
        let mut ctx = WorkflowContext::new();
        ctx.set_age(30);
        let r = v.verify_action("operate", &ctx);
        assert!(!r.is_compliant, "{r:?}");
        assert!(r.violations.is_empty());
        assert_eq!(r.warnings.len(), 1);
        assert!(r.warnings[0].starts_with("Undetermined: annual"), "{r:?}");
        // Not applicable: nothing to check, compliant.
        ctx.set_age(10);
        assert!(v.verify_action("operate", &ctx).is_compliant);
    }

    #[test]
    fn eligibility_lists_every_missing_attribute_and_honours_exceptions() {
        let statute = Statute::new("s", "Benefit", Effect::grant("benefit"))
            .with_precondition(Condition::has_attribute("citizen"))
            .with_precondition(Condition::income(ComparisonOp::LessThan, 30_000))
            .with_precondition(
                Condition::duration(ComparisonOp::GreaterOrEqual, 2, crate::DurationUnit::Years)
                    .or(Condition::in_set("status", vec!["refugee".into()])),
            )
            .with_exception(crate::StatuteException::new(
                "convicted",
                "not after a conviction",
                Condition::AttributeEquals {
                    key: "convicted".into(),
                    value: "yes".into(),
                },
            ));
        let checker = EligibilityChecker::new(vec![statute]);
        let mut ctx = WorkflowContext::new();
        ctx.set_attribute("citizen", "yes");
        let r = checker.check_statute(&checker.statutes()[0], &ctx);
        assert!(!r.is_eligible);
        // 0.1.6 stopped at the first undecided precondition (one key at most).
        assert_eq!(r.missing_attributes, ["duration_years", "income", "status"]);
        ctx.set_income(10_000);
        // `Or` evaluates left to right: the duration (1 year, too short)
        // must be known before the status can decide.
        ctx.set_attribute("duration_years", 1);
        ctx.set_attribute("status", "refugee");
        let r = checker.check_statute(&checker.statutes()[0], &ctx);
        assert!(r.is_eligible, "{r:?}");
        // 0.1.6 ignored exceptions.
        ctx.set_attribute("convicted", "yes");
        let r = checker.check_statute(&checker.statutes()[0], &ctx);
        assert!(!r.is_eligible);
        assert!(r.missing_attributes.is_empty());
        // A definitely false precondition settles it even with gaps.
        let mut poor_data = WorkflowContext::new();
        poor_data.set_income(90_000);
        let r = checker.check_statute(&checker.statutes()[0], &poor_data);
        assert!(!r.is_eligible);
        assert!(r.missing_attributes.is_empty());
    }

    #[test]
    fn workflow_context_reads_attribute_conventions() {
        // 0.1.6 answered false / None for these whatever the attributes.
        let mut ctx = WorkflowContext::new();
        ctx.set_attribute("region", "Tokyo");
        ctx.set_attribute("current_date", "2026-12-23");
        assert!(ctx.check_geographic(crate::RegionType::City, "Tokyo"));
        assert_eq!(
            ctx.get_current_date(),
            NaiveDate::from_ymd_opt(2026, 12, 23)
        );
    }
}
