//! # AnyJurisdiction - Trait Implementations
//!
//! This module contains trait implementations for `AnyJurisdiction`.
//!
//! ## Implemented Traits
//!
//! - `Jurisdiction`
//! - `EvaluationContext`
//! - `Default`
//! - `LegalEntity`
//! - `Jurisdiction`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `Default`
//! - `Display`
//! - `Error`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `EvaluationContext`
//! - `Default`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Error`
//! - `Display`
//! - `Jurisdiction`
//! - `Display`
//! - `Default`
//! - `Default`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `Display`
//! - `Error`
//! - `Display`
//! - `Display`
//! - `EvaluationContext`
//! - `Default`
//! - `Display`
//! - `Display`
//! - `Jurisdiction`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `IntoIterator`
//! - `FromIterator`
//! - `Display`
//! - `Display`
//! - `Display`
//! - `Default`
//! - `LegalEntity`
//! - `Default`
//! - `Jurisdiction`
//! - `Jurisdiction`
//! - `Display`
//! - `Error`
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use crate::builder_states::*;
pub use crate::typed_attributes::{AttributeError, AttributeValue, TypedAttributes};
use chrono::NaiveDate;
use std::fmt;
use uuid::Uuid;

use super::functions::{EvaluationContext, Jurisdiction, LegalEntity};
use super::types::{
    AnyJurisdiction, California, ConditionCache, ConditionalEffect, ConflictResolution,
    Contradiction, CrossJurisdictionAnalyzer, EU, Effect, EntailmentResult, ErrorSeverity,
    LegalExplanation, NewYork, SourceLocation, StatuteException, StatuteGraph, TypedEntity,
    TypedStatuteBuilder, UK, ValidationError,
};
use super::types_3::{
    AttributeBasedContext, BasicEntity, ConditionBuilder, ConditionError, ConflictReason,
    ContradictionType, DefaultValueContext, DiagnosticContext, DiagnosticReporter, DurationUnit,
    EffectBuilder, EffectType, EvaluationAuditTrail, EvaluationError, EvaluationExplanation,
    EvaluationRecord, JurisdictionStatuteRegistry, PartialBool, RegionType, StatuteRegistry,
    StepResult, TemporalEffect, US,
};
use super::types_4::{
    ComparisonOp, DiagnosticValidationError, EffectDependencyGraph, RecurrencePattern,
    RelationshipType, StatuteChange, TemporalValidity,
};
use super::types_5::{ComposedEffect, Condition, StatuteDiff};
use super::types_6::{CompositionStrategy, FallbackContext, LegalResult, Statute, StatuteBuilder};

impl Jurisdiction for AnyJurisdiction {
    fn code() -> &'static str {
        ""
    }
}

/// Implement EvaluationContext for AttributeBasedContext for compatibility.
impl EvaluationContext for AttributeBasedContext {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attributes.get(key).cloned()
    }
    fn get_age(&self) -> Option<u32> {
        self.attributes.get("age").and_then(|v| v.parse().ok())
    }
    fn get_income(&self) -> Option<u64> {
        self.attributes.get("income").and_then(|v| v.parse().ok())
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        self.attributes
            .get("current_date")
            .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
    }
    /// Region membership by region type.
    ///
    /// Schema: the attribute `region.<type>` (`region.country`,
    /// `region.state`, `region.city`, `region.district`,
    /// `region.postal_code`, `region.custom`) holds a comma-separated list of
    /// region ids; the check is true when `region_id` is one of them. A
    /// `State` id never matches a `Country` entry. The untyped attribute
    /// `region` of 0.1.6 (one id or a comma-separated list) is read only
    /// when the context carries none of the six `region.<type>` attributes,
    /// and then answers for every type. An absent list reads as `false`
    /// here and as unknown in
    /// [`EvaluationContext::try_check_geographic`].
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.try_check_geographic(region_type, region_id)
            .unwrap_or(false)
    }
    /// Relationship by relationship type.
    ///
    /// Schema: the attribute `relationship.<type>` (`relationship.spouse`,
    /// `relationship.parent_child`, `relationship.employment`,
    /// `relationship.guardian`, `relationship.business_owner`,
    /// `relationship.contractual`) holds a comma-separated list of target
    /// ids. With `Some(target)` the check is true when the target is listed;
    /// with `None` it is true when the list is not empty. The untyped
    /// attribute `relationship` of 0.1.6 is read only when the context
    /// carries none of the six `relationship.<type>` attributes, and then
    /// answers for every type. An absent list reads as `false` here and as
    /// unknown in [`EvaluationContext::try_check_relationship`].
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.try_check_relationship(relationship_type, target_id)
            .unwrap_or(false)
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        let get = |k: &str| self.attributes.get(k).cloned();
        region_lookup(&get, region_type, region_id).ok()
    }
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        let get = |k: &str| self.attributes.get(k).cloned();
        relationship_lookup(&get, relationship_type, target_id).ok()
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.attributes
            .get("residency_months")
            .and_then(|v| v.parse().ok())
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        let key = format!("duration_{:?}", unit).to_lowercase();
        self.attributes.get(&key).and_then(|v| v.parse().ok())
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        let key = format!("percentage_{}", context);
        self.attributes.get(&key).and_then(|v| v.parse().ok())
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.attributes
            .get("current_timestamp")
            .and_then(|v| v.parse().ok())
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.try_evaluate_formula(formula).ok()
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        // The same evaluator `Condition::evaluate_simple` uses, so both
        // entry points agree on `Calculation` conditions.
        let get = |k: &str| self.attributes.get(k).cloned();
        attribute_formula(&get, formula)
    }
}

/// Every [`RegionType`], for the typed-key probe of [`region_lookup`].
const REGION_TYPES: [RegionType; 6] = [
    RegionType::Country,
    RegionType::State,
    RegionType::City,
    RegionType::District,
    RegionType::PostalCode,
    RegionType::Custom,
];

/// Every [`RelationshipType`], for the typed-key probe of
/// [`relationship_lookup`].
const RELATIONSHIP_TYPES: [RelationshipType; 6] = [
    RelationshipType::ParentChild,
    RelationshipType::Spouse,
    RelationshipType::Employment,
    RelationshipType::Guardian,
    RelationshipType::BusinessOwner,
    RelationshipType::Contractual,
];

/// The attribute key suffix of a region type: `country`, `postal_code`, ...
pub(crate) fn region_key(region_type: RegionType) -> String {
    // Exhaustive, so that a new variant is a compile error until
    // `REGION_TYPES` lists it too.
    match region_type {
        RegionType::Country
        | RegionType::State
        | RegionType::City
        | RegionType::District
        | RegionType::PostalCode
        | RegionType::Custom => crate::applicability::snake_case(&format!("{region_type:?}")),
    }
}

/// The attribute key suffix of a relationship type: `spouse`,
/// `parent_child`, ...
pub(crate) fn relationship_key(relationship_type: RelationshipType) -> String {
    match relationship_type {
        RelationshipType::ParentChild
        | RelationshipType::Spouse
        | RelationshipType::Employment
        | RelationshipType::Guardian
        | RelationshipType::BusinessOwner
        | RelationshipType::Contractual => {
            crate::applicability::snake_case(&format!("{relationship_type:?}"))
        }
    }
}

/// Region membership under the `region.<type>` schema of
/// [`AttributeBasedContext::check_geographic`], over any attribute lookup,
/// shared by every attribute-backed context and by
/// `Condition::evaluate_simple`.
///
/// # Errors
///
/// The key of the list that was consulted, when it is absent.
pub(crate) fn region_lookup(
    get: &dyn Fn(&str) -> Option<String>,
    region_type: RegionType,
    region_id: &str,
) -> Result<bool, String> {
    let typed: Vec<String> = REGION_TYPES.iter().map(|t| region_key(*t)).collect();
    typed_list_lookup(
        get,
        "region",
        &typed,
        &region_key(region_type),
        Some(region_id),
    )
}

/// Relationship check under the `relationship.<type>` schema of
/// [`AttributeBasedContext::check_relationship`], over any attribute
/// lookup (see [`region_lookup`]).
///
/// # Errors
///
/// The key of the list that was consulted, when it is absent.
pub(crate) fn relationship_lookup(
    get: &dyn Fn(&str) -> Option<String>,
    relationship_type: RelationshipType,
    target_id: Option<&str>,
) -> Result<bool, String> {
    let typed: Vec<String> = RELATIONSHIP_TYPES
        .iter()
        .map(|t| relationship_key(*t))
        .collect();
    typed_list_lookup(
        get,
        "relationship",
        &typed,
        &relationship_key(relationship_type),
        target_id,
    )
}

/// The `<base>.<type>` list lookup: the list is `<base>.<type>` when the
/// attributes carry any of the `<base>.<t>` keys for `t` in `all_types`,
/// and the untyped `<base>` otherwise. A list is comma-separated; with
/// `wanted` the answer is whether it lists `wanted`, without it whether it
/// is not empty.
///
/// # Errors
///
/// The key of the list that was consulted, when it is absent.
fn typed_list_lookup(
    get: &dyn Fn(&str) -> Option<String>,
    base: &str,
    all_types: &[String],
    type_key: &str,
    wanted: Option<&str>,
) -> Result<bool, String> {
    let any_typed = all_types
        .iter()
        .any(|t| get(&format!("{base}.{t}")).is_some());
    let key = if any_typed {
        format!("{base}.{type_key}")
    } else {
        base.to_string()
    };
    let Some(list) = get(&key) else {
        return Err(key);
    };
    let mut items = list.split(',').map(str::trim).filter(|i| !i.is_empty());
    Ok(match wanted {
        Some(target) => items.any(|i| i == target),
        None => items.next().is_some(),
    })
}

/// A formula over numeric attributes (each variable is the attribute of
/// that name parsed as `f64`), with the evaluator's reason on failure.
///
/// # Errors
///
/// The reason the formula has no value.
pub(crate) fn attribute_formula(
    get: &dyn Fn(&str) -> Option<String>,
    formula: &str,
) -> Result<f64, String> {
    let resolve = |name: &str| -> Option<f64> { get(name).and_then(|s| s.parse::<f64>().ok()) };
    crate::oracle::formula_eval::eval(formula, &resolve)
}

impl Default for BasicEntity {
    fn default() -> Self {
        Self::new()
    }
}

impl LegalEntity for BasicEntity {
    fn id(&self) -> Uuid {
        self.id
    }
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attributes.get(key).cloned()
    }
    fn set_attribute(&mut self, key: &str, value: String) {
        self.attributes.insert(key.to_string(), value);
    }
}

impl Jurisdiction for California {
    fn code() -> &'static str {
        "US-CA"
    }
}

impl fmt::Display for ComparisonOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Equal => write!(f, "=="),
            Self::NotEqual => write!(f, "!="),
            Self::GreaterThan => write!(f, ">"),
            Self::GreaterOrEqual => write!(f, ">="),
            Self::LessThan => write!(f, "<"),
            Self::LessOrEqual => write!(f, "<="),
        }
    }
}

impl fmt::Display for ComposedEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComposedEffect[")?;
        for (i, effect) in self.effects.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", effect)?;
        }
        write!(f, "]")
    }
}

impl fmt::Display for CompositionStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FirstWins => write!(f, "FirstWins"),
            Self::LastWins => write!(f, "LastWins"),
            Self::MostSpecific => write!(f, "MostSpecific"),
            Self::AllApply => write!(f, "AllApply"),
        }
    }
}

/// One piece of the `Display` text of a condition still to be written.
enum DisplayPiece<'a> {
    Node(&'a Condition),
    Text(&'static str),
    Number(f64),
}

impl fmt::Display for Condition {
    /// Writes the condition with an explicit work stack, so a tree of any
    /// depth is written in full: `(a AND b)`, `(a OR b)`, `NOT a`,
    /// `composite[w*a, ...] >= t`, `prob(a, p=..) >= t` and the leaf forms.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut todo = vec![DisplayPiece::Node(self)];
        while let Some(piece) = todo.pop() {
            match piece {
                DisplayPiece::Text(s) => f.write_str(s)?,
                DisplayPiece::Number(x) => write!(f, "{}", x)?,
                DisplayPiece::Node(node) => match node {
                    Self::And(left, right) | Self::Or(left, right) => {
                        f.write_str("(")?;
                        let op = if matches!(node, Self::And(..)) {
                            " AND "
                        } else {
                            " OR "
                        };
                        todo.extend([
                            DisplayPiece::Text(")"),
                            DisplayPiece::Node(right),
                            DisplayPiece::Text(op),
                            DisplayPiece::Node(left),
                        ]);
                    }
                    Self::Not(inner) => {
                        f.write_str("NOT ")?;
                        todo.push(DisplayPiece::Node(inner));
                    }
                    Self::Composite {
                        conditions,
                        threshold,
                    } => {
                        f.write_str("composite[")?;
                        todo.extend([
                            DisplayPiece::Number(*threshold),
                            DisplayPiece::Text("] >= "),
                        ]);
                        for (i, (weight, cond)) in conditions.iter().enumerate().rev() {
                            todo.extend([
                                DisplayPiece::Node(cond),
                                DisplayPiece::Text("*"),
                                DisplayPiece::Number(*weight),
                            ]);
                            if i > 0 {
                                todo.push(DisplayPiece::Text(", "));
                            }
                        }
                    }
                    Self::Probabilistic {
                        condition,
                        probability,
                        threshold,
                    } => {
                        f.write_str("prob(")?;
                        todo.extend([
                            DisplayPiece::Number(*threshold),
                            DisplayPiece::Text(") >= "),
                            DisplayPiece::Number(*probability),
                            DisplayPiece::Text(", p="),
                            DisplayPiece::Node(condition),
                        ]);
                    }
                    leaf => display_leaf(leaf, f)?,
                },
            }
        }
        Ok(())
    }
}

/// The `Display` text of a condition without operands.
fn display_leaf(c: &Condition, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    {
        match c {
            Condition::Age { operator, value } => write!(f, "age {} {}", operator, value),
            Condition::Income { operator, value } => {
                write!(f, "income {} {}", operator, value)
            }
            Condition::HasAttribute { key } => write!(f, "has_attribute({})", key),
            Condition::AttributeEquals { key, value } => write!(f, "{} == \"{}\"", key, value),
            Condition::DateRange { start, end } => match (start, end) {
                (Some(s), Some(e)) => write!(f, "date in [{}, {}]", s, e),
                (Some(s), None) => write!(f, "date >= {}", s),
                (None, Some(e)) => write!(f, "date <= {}", e),
                (None, None) => write!(f, "date (any)"),
            },
            Condition::Geographic {
                region_type,
                region_id,
            } => {
                write!(f, "in {:?}({})", region_type, region_id)
            }
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => match target_entity_id {
                Some(id) => write!(f, "{:?} with {}", relationship_type, id),
                None => write!(f, "has {:?}", relationship_type),
            },
            Condition::ResidencyDuration { operator, months } => {
                write!(f, "residency {} {} months", operator, months)
            }
            Condition::Duration {
                operator,
                value,
                unit,
            } => {
                write!(f, "duration {} {} {}", operator, value, unit)
            }
            Condition::Percentage {
                operator,
                value,
                context,
            } => {
                write!(f, "{} {} {}%", context, operator, value)
            }
            Condition::SetMembership {
                attribute,
                values,
                negated,
            } => {
                let op = if *negated { "NOT IN" } else { "IN" };
                write!(f, "{} {} {{{}}}", attribute, op, values.join(", "))
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            } => {
                let op = if *negated { "!~" } else { "=~" };
                write!(f, "{} {} /{}/", attribute, op, pattern)
            }
            Condition::Calculation {
                formula,
                operator,
                value,
            } => {
                write!(f, "({}) {} {}", formula, operator, value)
            }
            Condition::Threshold {
                attributes,
                operator,
                value,
            } => {
                write!(f, "sum[")?;
                for (i, (attr, mult)) in attributes.iter().enumerate() {
                    if i > 0 {
                        write!(f, " + ")?;
                    }
                    if (*mult - 1.0).abs() < f64::EPSILON {
                        write!(f, "{}", attr)?;
                    } else {
                        write!(f, "{}*{}", mult, attr)?;
                    }
                }
                write!(f, "] {} {}", operator, value)
            }
            Condition::Fuzzy {
                attribute,
                membership_points,
                min_membership,
            } => {
                write!(
                    f,
                    "fuzzy({}, membership={:?}) >= {}",
                    attribute, membership_points, min_membership
                )
            }
            Condition::Temporal {
                base_value,
                reference_time,
                rate,
                operator,
                target_value,
            } => {
                write!(
                    f,
                    "temporal(base={}, t0={}, rate={}) {} {}",
                    base_value, reference_time, rate, operator, target_value
                )
            }
            Condition::Custom { description } => write!(f, "custom({})", description),
            // Written piece by piece by `Display for Condition` itself; never
            // passed here.
            Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..)
            | Condition::Composite { .. }
            | Condition::Probabilistic { .. } => Err(fmt::Error),
        }
    }
}

impl Default for ConditionBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for ConditionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for ConditionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingAttribute { key } => write!(f, "Missing attribute: {}", key),
            Self::TypeMismatch { expected, actual } => {
                write!(f, "Type mismatch: expected {}, got {}", expected, actual)
            }
            Self::InvalidFormula { formula, error } => {
                write!(f, "Invalid formula '{}': {}", formula, error)
            }
            Self::PatternError { pattern, error } => {
                write!(f, "Pattern error '{}': {}", pattern, error)
            }
            Self::MaxDepthExceeded { max_depth } => {
                write!(f, "Maximum evaluation depth ({}) exceeded", max_depth)
            }
            Self::Custom { message } => write!(f, "{}", message),
        }
    }
}

impl std::error::Error for ConditionError {}

impl fmt::Display for ConditionalEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} WHEN {}", self.effect, self.condition)
    }
}

impl fmt::Display for ConflictReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TemporalPrecedence => write!(f, "lex posterior (later law prevails)"),
            Self::Specificity => write!(f, "lex specialis (more specific law prevails)"),
            Self::Hierarchy => write!(f, "lex superior (higher authority prevails)"),
            Self::ExplicitAmendment => write!(f, "explicit amendment/repeal"),
        }
    }
}

impl fmt::Display for ConflictResolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FirstPrevails(reason) => {
                write!(f, "First statute prevails: {}", reason)
            }
            Self::SecondPrevails(reason) => {
                write!(f, "Second statute prevails: {}", reason)
            }
            Self::NoConflict => write!(f, "No conflict - statutes are compatible"),
            Self::Unresolvable(msg) => write!(f, "Unresolvable conflict: {}", msg),
        }
    }
}

impl fmt::Display for Contradiction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} <-> {}: {}",
            self.severity, self.statute_a_id, self.statute_b_id, self.description
        )
    }
}

impl fmt::Display for ContradictionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConflictingEffects => write!(f, "Conflicting Effects"),
            Self::IdenticalConditionsConflictingEffects => {
                write!(f, "Identical Conditions, Conflicting Effects")
            }
            Self::CircularDependency => write!(f, "Circular Dependency"),
            Self::LogicalInconsistency => write!(f, "Logical Inconsistency"),
        }
    }
}

impl Default for CrossJurisdictionAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a, C: EvaluationContext> EvaluationContext for DefaultValueContext<'a, C> {
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.inner
            .get_attribute(key)
            .or_else(|| self.defaults.get(key).cloned())
    }
    fn get_age(&self) -> Option<u32> {
        self.inner
            .get_age()
            .or_else(|| self.defaults.get("age").and_then(|s| s.parse::<u32>().ok()))
    }
    fn get_income(&self) -> Option<u64> {
        self.inner.get_income().or_else(|| {
            self.defaults
                .get("income")
                .and_then(|s| s.parse::<u64>().ok())
        })
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        self.inner.get_current_date()
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.inner.get_current_timestamp()
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.inner.check_geographic(region_type, region_id)
    }
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.inner.check_relationship(relationship_type, target_id)
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.inner.get_residency_months()
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.inner.get_duration(unit)
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.inner.get_percentage(context)
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.inner.evaluate_formula(formula)
    }
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        self.inner.try_check_geographic(region_type, region_id)
    }
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        self.inner
            .try_check_relationship(relationship_type, target_id)
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        self.inner.try_evaluate_formula(formula)
    }
}

impl Default for DiagnosticContext {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for DiagnosticContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(location) = &self.location {
            writeln!(f, "at {}", location)?;
            if let Some(snippet) = &location.snippet {
                writeln!(f, "  {}", snippet)?;
            }
        }
        if let Some(statute_id) = &self.statute_id {
            writeln!(f, "in statute: {}", statute_id)?;
        }
        if let Some(condition) = &self.condition {
            writeln!(f, "condition: {}", condition)?;
        }
        if !self.stack.is_empty() {
            writeln!(f, "\nStack trace:")?;
            for (i, frame) in self.stack.iter().enumerate() {
                writeln!(f, "  {}: {}", i, frame)?;
            }
        }
        if !self.notes.is_empty() {
            writeln!(f, "\nNotes:")?;
            for note in &self.notes {
                writeln!(f, "  - {}", note)?;
            }
        }
        if !self.suggestions.is_empty() {
            writeln!(f, "\nSuggestions:")?;
            for suggestion in &self.suggestions {
                writeln!(f, "  - {}", suggestion)?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for DiagnosticReporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.report())
    }
}

impl fmt::Display for DiagnosticValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Error [{}]: {}", self.error_code(), self.error)?;
        write!(f, "{}", self.context)?;
        Ok(())
    }
}

impl std::error::Error for DiagnosticValidationError {}

impl fmt::Display for DurationUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Days => write!(f, "days"),
            Self::Weeks => write!(f, "weeks"),
            Self::Months => write!(f, "months"),
            Self::Years => write!(f, "years"),
        }
    }
}

impl Jurisdiction for EU {
    fn code() -> &'static str {
        "EU"
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.effect_type, self.description)
    }
}

impl Default for EffectBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for EffectDependencyGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for EffectType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grant => write!(f, "GRANT"),
            Self::Revoke => write!(f, "REVOKE"),
            Self::Obligation => write!(f, "OBLIGATION"),
            Self::Prohibition => write!(f, "PROHIBITION"),
            Self::MonetaryTransfer => write!(f, "MONETARY_TRANSFER"),
            Self::StatusChange => write!(f, "STATUS_CHANGE"),
            Self::Custom => write!(f, "CUSTOM"),
        }
    }
}

impl fmt::Display for EntailmentResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} (satisfied: {})",
            self.statute_id, self.effect, self.conditions_satisfied
        )
    }
}

impl fmt::Display for ErrorSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Warning => write!(f, "WARNING"),
            Self::Error => write!(f, "ERROR"),
            Self::Critical => write!(f, "CRITICAL"),
        }
    }
}

impl Default for EvaluationAuditTrail {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for EvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingAttribute { key } => write!(f, "Missing attribute: {}", key),
            Self::MissingContext { description } => {
                write!(f, "Missing context: {}", description)
            }
            Self::InvalidFormula { formula, reason } => {
                write!(f, "Invalid formula '{}': {}", formula, reason)
            }
            Self::PatternError { pattern, reason } => {
                write!(f, "Pattern error '{}': {}", pattern, reason)
            }
            Self::MaxDepthExceeded { max_depth } => {
                write!(f, "Maximum evaluation depth {} exceeded", max_depth)
            }
            Self::Custom { message } => write!(f, "{}", message),
        }
    }
}

impl std::error::Error for EvaluationError {}

impl fmt::Display for EvaluationExplanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Evaluation of: {}", self.condition)?;
        writeln!(f, "Result: {}", self.conclusion)?;
        writeln!(f, "\nEvaluation trace:")?;
        for (i, step) in self.steps.iter().enumerate() {
            let indent = "  ".repeat(step.depth);
            writeln!(
                f,
                "{}{}. {} -> {} ({}μs)",
                indent,
                i + 1,
                step.condition,
                step.result,
                step.duration_micros
            )?;
            if !step.details.is_empty() {
                writeln!(f, "{}   Details: {}", indent, step.details)?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for EvaluationRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} = {} ({} μs)",
            self.timestamp.format("%Y-%m-%d %H:%M:%S"),
            self.condition,
            self.result,
            self.duration_micros
        )
    }
}

impl<'a, C1: EvaluationContext, C2: EvaluationContext> EvaluationContext
    for FallbackContext<'a, C1, C2>
{
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.primary
            .get_attribute(key)
            .or_else(|| self.fallback.get_attribute(key))
    }
    fn get_age(&self) -> Option<u32> {
        self.primary.get_age().or_else(|| self.fallback.get_age())
    }
    fn get_income(&self) -> Option<u64> {
        self.primary
            .get_income()
            .or_else(|| self.fallback.get_income())
    }
    fn get_current_date(&self) -> Option<NaiveDate> {
        self.primary
            .get_current_date()
            .or_else(|| self.fallback.get_current_date())
    }
    fn get_current_timestamp(&self) -> Option<i64> {
        self.primary
            .get_current_timestamp()
            .or_else(|| self.fallback.get_current_timestamp())
    }
    fn check_geographic(&self, region_type: RegionType, region_id: &str) -> bool {
        self.primary.check_geographic(region_type, region_id)
            || self.fallback.check_geographic(region_type, region_id)
    }
    fn check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.primary
            .check_relationship(relationship_type, target_id)
            || self
                .fallback
                .check_relationship(relationship_type, target_id)
    }
    fn get_residency_months(&self) -> Option<u32> {
        self.primary
            .get_residency_months()
            .or_else(|| self.fallback.get_residency_months())
    }
    fn get_duration(&self, unit: DurationUnit) -> Option<u32> {
        self.primary
            .get_duration(unit)
            .or_else(|| self.fallback.get_duration(unit))
    }
    fn get_percentage(&self, context: &str) -> Option<u32> {
        self.primary
            .get_percentage(context)
            .or_else(|| self.fallback.get_percentage(context))
    }
    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.primary
            .evaluate_formula(formula)
            .or_else(|| self.fallback.evaluate_formula(formula))
    }
    /// True when either context places the entity in the region (as
    /// `check_geographic`), false when both know it is not there, unknown
    /// otherwise.
    fn try_check_geographic(&self, region_type: RegionType, region_id: &str) -> Option<bool> {
        either_true(
            self.primary.try_check_geographic(region_type, region_id),
            self.fallback.try_check_geographic(region_type, region_id),
        )
    }
    /// True when either context has the relationship, false when both know
    /// it does not, unknown otherwise.
    fn try_check_relationship(
        &self,
        relationship_type: RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        either_true(
            self.primary
                .try_check_relationship(relationship_type, target_id),
            self.fallback
                .try_check_relationship(relationship_type, target_id),
        )
    }
    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        self.primary
            .try_evaluate_formula(formula)
            .or_else(|primary| {
                self.fallback
                    .try_evaluate_formula(formula)
                    .map_err(|fallback| format!("primary: {primary}; fallback: {fallback}"))
            })
    }
}

/// The three-valued disjunction of two possibly unknown answers: true
/// when either is true, false when both are false, unknown otherwise.
fn either_true(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

impl<J: Jurisdiction> Default for JurisdictionStatuteRegistry<J> {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for LegalExplanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Explanation for outcome: {}", self.outcome)?;
        writeln!(f, "Confidence: {:.0}%", self.confidence * 100.0)?;
        writeln!(f)?;
        if !self.applicable_statutes.is_empty() {
            writeln!(f, "Applicable statutes:")?;
            for statute_id in &self.applicable_statutes {
                writeln!(f, "  - {}", statute_id)?;
            }
            writeln!(f)?;
        }
        if !self.satisfied_conditions.is_empty() {
            writeln!(f, "Satisfied conditions:")?;
            for condition in &self.satisfied_conditions {
                writeln!(f, "  ✓ {}", condition)?;
            }
            writeln!(f)?;
        }
        if !self.unsatisfied_conditions.is_empty() {
            writeln!(f, "Unsatisfied conditions:")?;
            for condition in &self.unsatisfied_conditions {
                writeln!(f, "  ✗ {}", condition)?;
            }
            writeln!(f)?;
        }
        if !self.reasoning_chain.is_empty() {
            writeln!(f, "Reasoning chain:")?;
            for step in &self.reasoning_chain {
                write!(f, "  {}. {} ", step.step, step.description)?;
                writeln!(f, "[{}]", step.result)?;
            }
        }
        Ok(())
    }
}

impl<T: fmt::Display> fmt::Display for LegalResult<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deterministic(value) => write!(f, "Deterministic({})", value),
            Self::JudicialDiscretion {
                issue,
                narrative_hint,
                ..
            } => {
                write!(f, "JudicialDiscretion: {}", issue)?;
                if let Some(hint) = narrative_hint {
                    write!(f, " [hint: {}]", hint)?;
                }
                Ok(())
            }
            Self::Void { reason } => write!(f, "Void: {}", reason),
        }
    }
}

impl Jurisdiction for NewYork {
    fn code() -> &'static str {
        "US-NY"
    }
}

impl fmt::Display for PartialBool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::True { confidence, reason } => {
                if reason.is_empty() {
                    write!(f, "True (confidence: {:.2})", confidence)
                } else {
                    write!(
                        f,
                        "True (confidence: {:.2}, reason: {})",
                        confidence, reason
                    )
                }
            }
            Self::False { confidence, reason } => {
                if reason.is_empty() {
                    write!(f, "False (confidence: {:.2})", confidence)
                } else {
                    write!(
                        f,
                        "False (confidence: {:.2}, reason: {})",
                        confidence, reason
                    )
                }
            }
            Self::Unknown { confidence, reason } => {
                write!(
                    f,
                    "Unknown (confidence: {:.2}, reason: {})",
                    confidence, reason
                )
            }
        }
    }
}

impl fmt::Display for RecurrencePattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Daily => write!(f, "daily"),
            Self::Weekly { interval } => write!(f, "every {} week(s)", interval),
            Self::Monthly { interval } => write!(f, "every {} month(s)", interval),
            Self::Yearly { interval } => write!(f, "every {} year(s)", interval),
            Self::DaysOfWeek { days } => {
                write!(f, "on days: ")?;
                for (i, day) in days.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", day)?;
                }
                Ok(())
            }
            Self::Custom { description } => write!(f, "custom: {}", description),
        }
    }
}

impl Default for SourceLocation {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{}", file)?;
            if let Some(line) = self.line {
                write!(f, ":{}", line)?;
                if let Some(column) = self.column {
                    write!(f, ":{}", column)?;
                }
            }
        } else if let Some(line) = self.line {
            write!(f, "line {}", line)?;
            if let Some(column) = self.column {
                write!(f, ":{}", column)?;
            }
        } else {
            write!(f, "unknown location")?;
        }
        Ok(())
    }
}

impl fmt::Display for Statute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "STATUTE {}: \"{}\"", self.id, self.title)?;
        if let Some(ref jur) = self.jurisdiction {
            writeln!(f, "  JURISDICTION: {}", jur)?;
        }
        writeln!(f, "  VERSION: {}", self.version)?;
        writeln!(f, "  {}", self.temporal_validity)?;
        if !self.preconditions.is_empty() {
            writeln!(f, "  WHEN:")?;
            for cond in &self.preconditions {
                writeln!(f, "    {}", cond)?;
            }
        }
        writeln!(f, "  THEN: {}", self.effect)?;
        if let Some(ref disc) = self.discretion_logic {
            writeln!(f, "  DISCRETION: {}", disc)?;
        }
        Ok(())
    }
}

impl Default for StatuteBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for StatuteChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdChanged { old, new } => write!(f, "ID: '{}' → '{}'", old, new),
            Self::TitleChanged { old, new } => {
                write!(f, "Title: '{}' → '{}'", old, new)
            }
            Self::EffectChanged { old, new } => write!(f, "Effect: {} → {}", old, new),
            Self::PreconditionsChanged { added, removed } => {
                write!(f, "Preconditions: +{} -{}", added, removed)
            }
            Self::TemporalValidityChanged => write!(f, "Temporal validity changed"),
            Self::VersionChanged { old, new } => {
                write!(f, "Version: {} → {}", old, new)
            }
            Self::JurisdictionChanged { old, new } => {
                write!(
                    f,
                    "Jurisdiction: {} → {}",
                    old.as_deref().unwrap_or("None"),
                    new.as_deref().unwrap_or("None")
                )
            }
        }
    }
}

impl fmt::Display for StatuteDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return write!(f, "No changes for statute '{}'", self.statute_id);
        }
        writeln!(f, "Changes for statute '{}':", self.statute_id)?;
        for (i, change) in self.changes.iter().enumerate() {
            writeln!(f, "  {}. {}", i + 1, change)?;
        }
        Ok(())
    }
}

impl std::fmt::Display for StatuteException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Exception '{}': {} when {}",
            self.id, self.description, self.condition
        )
    }
}

impl Default for StatuteGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl IntoIterator for StatuteRegistry {
    type Item = Statute;
    type IntoIter = std::vec::IntoIter<Statute>;
    fn into_iter(self) -> Self::IntoIter {
        self.statutes.into_iter()
    }
}

impl FromIterator<Statute> for StatuteRegistry {
    fn from_iter<T: IntoIterator<Item = Statute>>(iter: T) -> Self {
        Self {
            statutes: iter.into_iter().collect(),
        }
    }
}

impl fmt::Display for StepResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Satisfied => write!(f, "✓ satisfied"),
            Self::NotSatisfied => write!(f, "✗ not satisfied"),
            Self::Applied => write!(f, "→ applied"),
            Self::NotApplicable => write!(f, "- not applicable"),
            Self::Uncertain => write!(f, "? uncertain"),
        }
    }
}

impl fmt::Display for TemporalEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (active from {}", self.effect, self.start_date)?;
        if let Some(end) = self.end_date {
            write!(f, " to {}", end)?;
        }
        if let Some(ref rec) = self.recurrence {
            write!(f, ", {}", rec)?;
        }
        write!(f, ")")
    }
}

impl fmt::Display for TemporalValidity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.effective_date, &self.expiry_date) {
            (Some(eff), Some(exp)) => write!(f, "valid {} to {}", eff, exp),
            (Some(eff), None) => write!(f, "effective from {}", eff),
            (None, Some(exp)) => write!(f, "expires {}", exp),
            (None, None) => write!(f, "no temporal constraints"),
        }
    }
}

impl Default for TypedEntity {
    fn default() -> Self {
        Self::new()
    }
}

impl LegalEntity for TypedEntity {
    fn id(&self) -> Uuid {
        self.id
    }
    fn get_attribute(&self, key: &str) -> Option<String> {
        self.attributes.get(key).map(|v| v.to_string_value())
    }
    fn set_attribute(&mut self, key: &str, value: String) {
        self.attributes
            .set(key, AttributeValue::parse_from_string(&value));
    }
}

impl Default for TypedStatuteBuilder<NoId, NoTitle, NoEffect> {
    fn default() -> Self {
        Self::new()
    }
}

impl Jurisdiction for UK {
    fn code() -> &'static str {
        "UK"
    }
}

impl Jurisdiction for US {
    fn code() -> &'static str {
        "US"
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyId => write!(f, "Statute ID cannot be empty"),
            Self::InvalidId(id) => {
                write!(
                    f,
                    "Invalid statute ID: '{}' (must start with letter, contain only alphanumeric/dash/underscore)",
                    id
                )
            }
            Self::EmptyTitle => write!(f, "Statute title cannot be empty"),
            Self::ExpiryBeforeEffective { effective, expiry } => {
                write!(
                    f,
                    "Expiry date ({}) cannot be before effective date ({})",
                    expiry, effective
                )
            }
            Self::InvalidCondition { index, message } => {
                write!(f, "Invalid condition at index {}: {}", index, message)
            }
            Self::EmptyEffectDescription => {
                write!(f, "Effect description cannot be empty")
            }
            Self::InvalidVersion => write!(f, "Version must be greater than 0"),
        }
    }
}

impl std::error::Error for ValidationError {}
