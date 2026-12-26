//! Domain-Specific Language (DSL) for custom diff rules.
//!
//! This module provides a declarative way to define custom diff analysis rules
//! without writing full Rust code. Rules can be defined in a simple text format
//! and compiled into analyzers.
//!
//! # Example
//!
//! ```
//! use legalis_diff::dsl::{RuleBuilder, Condition, Action};
//!
//! let rule = RuleBuilder::new("check-age-changes")
//!     .description("Detect age-related changes")
//!     .when(Condition::FieldChanged("age".to_string()))
//!     .then(Action::Flag {
//!         severity: "high".to_string(),
//!         message: "Age requirement changed".to_string()
//!     })
//!     .build();
//! ```

use crate::plugins::{AnalysisResult, Finding, FindingSeverity, PluginError};
use crate::{Change, ChangeType, Severity, StatuteDiff};
use legalis_core::{AttributeBasedContext, EvaluationContext};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A compiled diff analysis rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    /// Rule identifier
    pub id: String,
    /// Rule description
    pub description: String,
    /// Conditions that trigger the rule
    pub conditions: Vec<Condition>,
    /// Actions to take when conditions are met
    pub actions: Vec<Action>,
    /// Whether all conditions must match (true) or any (false)
    pub match_all: bool,
}

/// Conditions that can trigger a rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Condition {
    /// Field was changed
    FieldChanged(String),
    /// Change type matches
    ChangeType(ChangeType),
    /// Change count exceeds threshold
    ChangeCountGreaterThan(usize),
    /// Impact severity matches
    ImpactSeverity(String),
    /// Custom predicate (field, operator, value)
    CustomPredicate {
        field: String,
        operator: Operator,
        value: String,
    },
    /// Combined conditions (AND)
    And(Vec<Condition>),
    /// Combined conditions (OR)
    Or(Vec<Condition>),
    /// Negated condition
    Not(Box<Condition>),
}

/// Comparison operators for custom predicates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Operator {
    Equals,
    NotEquals,
    GreaterThan,
    LessThan,
    Contains,
    /// The value is a regular expression (syntax of the `regex` crate,
    /// unanchored) that the field has to match.
    Matches,
}

/// Actions to take when rule conditions are met.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Action {
    /// Flag the diff with a finding
    Flag { severity: String, message: String },
    /// Add metadata to the analysis
    AddMetadata { key: String, value: String },
    /// Compute a custom metric
    ComputeMetric { name: String, formula: String },
    /// Execute a callback (stored as a name reference)
    Callback(String),
}

/// Builder for creating rules.
pub struct RuleBuilder {
    id: String,
    description: String,
    conditions: Vec<Condition>,
    actions: Vec<Action>,
    match_all: bool,
}

impl RuleBuilder {
    /// Creates a new rule builder.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            description: String::new(),
            conditions: Vec::new(),
            actions: Vec::new(),
            match_all: true,
        }
    }

    /// Sets the rule description.
    #[must_use]
    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    /// Adds a condition to the rule.
    #[must_use]
    pub fn when(mut self, condition: Condition) -> Self {
        self.conditions.push(condition);
        self
    }

    /// Adds an action to the rule.
    #[must_use]
    pub fn then(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    /// Sets whether all conditions must match (default: true).
    #[must_use]
    pub fn match_all(mut self, match_all: bool) -> Self {
        self.match_all = match_all;
        self
    }

    /// Builds the rule.
    #[must_use]
    pub fn build(self) -> Rule {
        Rule {
            id: self.id,
            description: self.description,
            conditions: self.conditions,
            actions: self.actions,
            match_all: self.match_all,
        }
    }
}

/// Callback function type for rule actions.
type CallbackFn = Box<dyn Fn(&StatuteDiff) -> AnalysisResult + Send + Sync>;

/// A rule engine for evaluating rules against diffs.
pub struct RuleEngine {
    rules: Vec<Rule>,
    callbacks: HashMap<String, CallbackFn>,
    /// The compiled expressions of the `Matches` predicates of `rules`.
    patterns: HashMap<String, Regex>,
}

impl RuleEngine {
    /// Creates a new rule engine.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rules: Vec::new(),
            callbacks: HashMap::new(),
            patterns: HashMap::new(),
        }
    }

    /// Adds a rule to the engine. A rule that cannot be evaluated (an invalid
    /// pattern, an unknown field) is kept: [`Self::evaluate`] reports it as a
    /// finding, [`Self::try_evaluate`] as an error. [`Self::try_add_rule`]
    /// refuses it at once.
    pub fn add_rule(&mut self, rule: Rule) {
        for condition in &rule.conditions {
            compile_patterns(condition, &mut self.patterns);
        }
        self.rules.push(rule);
    }

    /// [`Self::add_rule`] after checking the patterns and field names of the
    /// rule.
    ///
    /// # Errors
    ///
    /// [`PluginError::InitializationFailed`] for an invalid regular
    /// expression, an unknown field or severity name, or a comparison of a
    /// number with something else.
    pub fn try_add_rule(&mut self, rule: Rule) -> Result<(), PluginError> {
        for condition in &rule.conditions {
            check_condition(condition).map_err(|reason| {
                PluginError::InitializationFailed(format!("rule {}: {reason}", rule.id))
            })?;
        }
        for action in &rule.actions {
            if let Action::Flag { severity, .. } = action {
                finding_severity(severity).map_err(|reason| {
                    PluginError::InitializationFailed(format!("rule {}: {reason}", rule.id))
                })?;
            }
        }
        self.add_rule(rule);
        Ok(())
    }

    /// Registers a callback function.
    pub fn register_callback<F>(&mut self, name: String, callback: F)
    where
        F: Fn(&StatuteDiff) -> AnalysisResult + Send + Sync + 'static,
    {
        self.callbacks.insert(name, Box::new(callback));
    }

    /// Evaluates all rules against a diff. A rule that cannot be evaluated
    /// gives a result with one critical finding that says why, so that it is
    /// not mistaken for a rule that did not apply.
    pub fn evaluate(&self, diff: &StatuteDiff) -> Vec<AnalysisResult> {
        self.rules
            .iter()
            .filter_map(|rule| {
                self.evaluate_rule(diff, rule).unwrap_or_else(|reason| {
                    Some(AnalysisResult {
                        plugin_name: format!("dsl-rule:{}", rule.id),
                        findings: vec![Finding {
                            severity: FindingSeverity::Critical,
                            category: rule.id.clone(),
                            message: format!("rule could not be evaluated: {reason}"),
                            location: None,
                            suggestion: None,
                        }],
                        confidence: 1.0,
                        metadata: HashMap::new(),
                    })
                })
            })
            .collect()
    }

    /// [`Self::evaluate`] that fails at the first rule that cannot be
    /// evaluated.
    ///
    /// # Errors
    ///
    /// [`PluginError::ExecutionFailed`] for an invalid pattern or formula, an
    /// unknown field or variable, or a callback that is not registered.
    pub fn try_evaluate(&self, diff: &StatuteDiff) -> Result<Vec<AnalysisResult>, PluginError> {
        self.rules
            .iter()
            .filter_map(|rule| {
                self.evaluate_rule(diff, rule)
                    .map_err(|reason| {
                        PluginError::ExecutionFailed(format!("rule {}: {reason}", rule.id))
                    })
                    .transpose()
            })
            .collect()
    }

    fn evaluate_rule(
        &self,
        diff: &StatuteDiff,
        rule: &Rule,
    ) -> Result<Option<AnalysisResult>, String> {
        if !self.matches_conditions(diff, &rule.conditions, rule.match_all)? {
            return Ok(None);
        }
        self.execute_actions(diff, rule)
    }

    /// Checks if conditions match the diff. Every condition is evaluated, so
    /// that an invalid one is noticed whatever the others say.
    fn matches_conditions(
        &self,
        diff: &StatuteDiff,
        conditions: &[Condition],
        match_all: bool,
    ) -> Result<bool, String> {
        if conditions.is_empty() {
            return Ok(true);
        }
        let verdicts = conditions
            .iter()
            .map(|condition| self.evaluate_condition(diff, condition))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(if match_all {
            verdicts.iter().all(|&v| v)
        } else {
            verdicts.iter().any(|&v| v)
        })
    }

    /// Evaluates a single condition.
    fn evaluate_condition(
        &self,
        diff: &StatuteDiff,
        condition: &Condition,
    ) -> Result<bool, String> {
        Ok(match condition {
            Condition::FieldChanged(field) => {
                diff.changes.iter().any(|change| concerns(change, field))
            }
            Condition::ChangeType(change_type) => diff
                .changes
                .iter()
                .any(|change| change.change_type == *change_type),
            Condition::ChangeCountGreaterThan(threshold) => diff.changes.len() > *threshold,
            Condition::ImpactSeverity(severity) => diff.impact.severity == severity_of(severity)?,
            Condition::CustomPredicate {
                field,
                operator,
                value,
            } => self.evaluate_predicate(diff, field, operator, value)?,
            Condition::And(conditions) => self.matches_conditions(diff, conditions, true)?,
            Condition::Or(conditions) => self.matches_conditions(diff, conditions, false)?,
            Condition::Not(condition) => !self.evaluate_condition(diff, condition)?,
        })
    }

    /// Evaluates a custom predicate. A version that the diff does not state
    /// (the two versions are equal) satisfies no predicate.
    fn evaluate_predicate(
        &self,
        diff: &StatuteDiff,
        field: &str,
        operator: &Operator,
        value: &str,
    ) -> Result<bool, String> {
        let versions = diff.version_info.as_ref();
        let field_value = match field {
            "change_count" => Some(diff.changes.len().to_string()),
            "statute_id" => Some(diff.statute_id.clone()),
            "old_version" => versions.and_then(|v| v.old_version.map(|n| n.to_string())),
            "new_version" => versions.and_then(|v| v.new_version.map(|n| n.to_string())),
            _ => return Err(format!("unknown field {field}")),
        };
        let pattern = match operator {
            Operator::Matches => Some(
                self.patterns
                    .get(value)
                    .ok_or_else(|| format!("invalid pattern {value}"))?,
            ),
            _ => None,
        };
        let Some(field_value) = field_value else {
            return Ok(false);
        };
        let number = |text: &str| {
            text.trim()
                .parse::<f64>()
                .map_err(|_| format!("not a number: {text}"))
        };
        Ok(match operator {
            Operator::Equals => field_value == value,
            Operator::NotEquals => field_value != value,
            Operator::GreaterThan => number(&field_value)? > number(value)?,
            Operator::LessThan => number(&field_value)? < number(value)?,
            Operator::Contains => field_value.contains(value),
            Operator::Matches => pattern.is_some_and(|regex| regex.is_match(&field_value)),
        })
    }

    /// Executes the actions of a rule in their order. The findings and metadata
    /// of a callback are added to those of the other actions, and the lowest
    /// confidence counts; the result of a rule that is only a callback is that
    /// of the callback.
    fn execute_actions(
        &self,
        diff: &StatuteDiff,
        rule: &Rule,
    ) -> Result<Option<AnalysisResult>, String> {
        let mut findings = Vec::new();
        let mut metadata = HashMap::new();
        let mut confidence = 1.0_f64;
        let mut called = false;

        for action in &rule.actions {
            match action {
                Action::Flag { severity, message } => {
                    findings.push(Finding {
                        severity: finding_severity(severity)?,
                        category: rule.id.clone(),
                        message: message.clone(),
                        location: None,
                        suggestion: None,
                    });
                }
                Action::AddMetadata { key, value } => {
                    metadata.insert(key.clone(), value.clone());
                }
                Action::ComputeMetric { name, formula } => {
                    metadata.insert(name.clone(), evaluate_formula(diff, formula)?);
                }
                Action::Callback(name) => {
                    let callback = self
                        .callbacks
                        .get(name)
                        .ok_or_else(|| format!("no callback named {name}"))?;
                    let result = callback(diff);
                    if rule.actions.len() == 1 {
                        return Ok(Some(result));
                    }
                    called = true;
                    findings.extend(result.findings);
                    metadata.extend(result.metadata);
                    confidence = confidence.min(result.confidence);
                }
            }
        }

        Ok(
            (called || !findings.is_empty() || !metadata.is_empty()).then(|| AnalysisResult {
                plugin_name: format!("dsl-rule:{}", rule.id),
                findings,
                confidence,
                metadata,
            }),
        )
    }
}

/// Whether a change concerns the named field: its description or target
/// mentions it, or one of its values is a condition of that kind (`age`,
/// `income`, ...). Capitals are not distinguished.
fn concerns(change: &Change, field: &str) -> bool {
    let field = field.to_lowercase();
    let mentions = |text: &str| text.to_lowercase().contains(&field);
    let is_kind = |value: &Option<String>| {
        value.as_deref().is_some_and(|text| {
            let name = text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or_default();
            name.eq_ignore_ascii_case(&field)
        })
    };
    mentions(&change.description)
        || mentions(&change.target.to_string())
        || is_kind(&change.old_value)
        || is_kind(&change.new_value)
}

fn severity_of(name: &str) -> Result<Severity, String> {
    [
        Severity::None,
        Severity::Minor,
        Severity::Moderate,
        Severity::Major,
        Severity::Breaking,
    ]
    .into_iter()
    .find(|severity| format!("{severity:?}").eq_ignore_ascii_case(name))
    .ok_or_else(|| format!("unknown severity {name}"))
}

fn finding_severity(name: &str) -> Result<FindingSeverity, String> {
    [
        FindingSeverity::Critical,
        FindingSeverity::High,
        FindingSeverity::Medium,
        FindingSeverity::Low,
        FindingSeverity::Info,
    ]
    .into_iter()
    .find(|severity| format!("{severity:?}").eq_ignore_ascii_case(name))
    .ok_or_else(|| format!("unknown severity {name}: critical, high, medium, low or info"))
}

fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|error| format!("invalid pattern {pattern}: {error}"))
}

/// Compiles the patterns under a condition; an invalid one is left out and
/// reported when the rule is evaluated.
fn compile_patterns(condition: &Condition, patterns: &mut HashMap<String, Regex>) {
    match condition {
        Condition::CustomPredicate {
            operator: Operator::Matches,
            value,
            ..
        } => {
            if let Ok(regex) = compile(value) {
                patterns.insert(value.clone(), regex);
            }
        }
        Condition::And(conditions) | Condition::Or(conditions) => {
            for condition in conditions {
                compile_patterns(condition, patterns);
            }
        }
        Condition::Not(condition) => compile_patterns(condition, patterns),
        _ => {}
    }
}

/// What can be known about a condition without a diff.
fn check_condition(condition: &Condition) -> Result<(), String> {
    match condition {
        Condition::ImpactSeverity(name) => severity_of(name).map(|_| ()),
        Condition::CustomPredicate {
            field,
            operator,
            value,
        } => {
            if !["change_count", "statute_id", "old_version", "new_version"]
                .contains(&field.as_str())
            {
                return Err(format!("unknown field {field}"));
            }
            match operator {
                Operator::Matches => compile(value).map(|_| ()),
                Operator::GreaterThan | Operator::LessThan => value
                    .trim()
                    .parse::<f64>()
                    .map(|_| ())
                    .map_err(|_| format!("not a number: {value}")),
                _ => Ok(()),
            }
        }
        Condition::And(conditions) | Condition::Or(conditions) => {
            conditions.iter().try_for_each(check_condition)
        }
        Condition::Not(condition) => check_condition(condition),
        _ => Ok(()),
    }
}

/// The value of an arithmetic formula over the counts of a diff
/// (`change_count`, `added_count`, `removed_count`, `modified_count`,
/// `reordered_count`), with `+ - * /`, parentheses and comparisons, computed
/// by the formula evaluator of legalis-core.
fn evaluate_formula(diff: &StatuteDiff, formula: &str) -> Result<String, String> {
    let count = |wanted: ChangeType| {
        diff.changes
            .iter()
            .filter(|c| c.change_type == wanted)
            .count()
    };
    let variables = [
        ("change_count", diff.changes.len()),
        ("added_count", count(ChangeType::Added)),
        ("removed_count", count(ChangeType::Removed)),
        ("modified_count", count(ChangeType::Modified)),
        ("reordered_count", count(ChangeType::Reordered)),
    ]
    .into_iter()
    .map(|(name, n)| (name.to_string(), n.to_string()))
    .collect();
    AttributeBasedContext::new(variables)
        .try_evaluate_formula(formula)
        .map(|value| value.to_string())
        .map_err(|reason| format!("formula {formula}: {reason}"))
}

impl Default for RuleEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Parses a rule from a simple text format.
///
/// # Format
///
/// ```text
/// RULE rule_id
/// DESCRIPTION "Rule description"
/// WHEN FieldChanged("field_name")
/// THEN Flag(severity="high", message="Message")
/// ```
///
/// One `WHEN` or `THEN` per line; all conditions have to hold. Conditions:
/// `FieldChanged("name")`, `ChangeType("Added")` (`Removed`, `Modified`,
/// `Reordered`), `ChangeCountGreaterThan(n)`, `ImpactSeverity("Major")`,
/// `Predicate("field", Matches, "regex")` (operators `Equals`, `NotEquals`,
/// `GreaterThan`, `LessThan`, `Contains`, `Matches`) and `Not(condition)`.
/// Actions: `Flag(severity="..", message="..")`,
/// `AddMetadata(key="..", value="..")`,
/// `ComputeMetric(name="..", formula="..")` and `Callback("name")`. A quoted
/// text may contain commas, and `\"` for a quote.
///
/// # Errors
///
/// A message naming the line that cannot be read: nothing is skipped.
pub fn parse_rule(text: &str) -> Result<Rule, String> {
    let mut id = String::new();
    let mut description = String::new();
    let mut conditions = Vec::new();
    let mut actions = Vec::new();

    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (keyword, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let at = |reason: String| format!("line {}: {reason}", number + 1);
        match keyword {
            "RULE" => id = rest.to_string(),
            "DESCRIPTION" => description = rest.trim_matches('"').to_string(),
            "WHEN" => {
                let condition = parse_condition(rest, 0).map_err(at)?;
                check_condition(&condition).map_err(at)?;
                conditions.push(condition);
            }
            "THEN" => actions.push(parse_action(rest).map_err(at)?),
            other => return Err(at(format!("unknown keyword {other}"))),
        }
    }

    if id.is_empty() {
        return Err("Rule ID is required".to_string());
    }

    Ok(Rule {
        id,
        description,
        conditions,
        actions,
        match_all: true,
    })
}

/// Deepest nesting of `Not` that is read.
const MAX_NOT: usize = 64;

/// The name and the arguments of `Name(a, b)`; quotes are removed, commas
/// inside quotes do not separate.
fn call(text: &str) -> Result<(&str, &str), String> {
    text.strip_suffix(')')
        .and_then(|body| body.split_once('('))
        .ok_or_else(|| format!("not of the form Name(...): {text}"))
}

fn arguments(content: &str) -> Result<Vec<String>, String> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    let mut chars = content.chars();
    while let Some(c) = chars.next() {
        let last = parts.len() - 1;
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => match chars.next() {
                Some(escaped @ ('"' | '\\')) => parts[last].push(escaped),
                Some(other) => parts[last].extend(['\\', other]),
                None => return Err("unfinished escape".to_string()),
            },
            ',' if !quoted => parts.push(String::new()),
            c if c.is_whitespace() && !quoted => {}
            c => parts[last].push(c),
        }
    }
    if quoted {
        return Err("unterminated quote".to_string());
    }
    Ok(parts)
}

/// Parses a condition from text.
fn parse_condition(text: &str, depth: usize) -> Result<Condition, String> {
    let (name, content) = call(text)?;
    if name == "Not" {
        if depth >= MAX_NOT {
            return Err("nested too deeply".to_string());
        }
        let inner = parse_condition(content.trim(), depth + 1)?;
        return Ok(Condition::Not(Box::new(inner)));
    }
    let mut parts = arguments(content)?;
    let wrong = || format!("wrong arguments: {text}");
    if name == "Predicate" {
        let [field, operator, value] = <[String; 3]>::try_from(parts).map_err(|_| wrong())?;
        let operator = match operator.as_str() {
            "Equals" => Operator::Equals,
            "NotEquals" => Operator::NotEquals,
            "GreaterThan" => Operator::GreaterThan,
            "LessThan" => Operator::LessThan,
            "Contains" => Operator::Contains,
            "Matches" => Operator::Matches,
            _ => return Err(wrong()),
        };
        return Ok(Condition::CustomPredicate {
            field,
            operator,
            value,
        });
    }
    if parts.len() != 1 {
        return Err(wrong());
    }
    let argument = parts.remove(0);
    Ok(match name {
        "FieldChanged" => Condition::FieldChanged(argument),
        "ImpactSeverity" => Condition::ImpactSeverity(argument),
        "ChangeType" => Condition::ChangeType(match argument.as_str() {
            "Added" => ChangeType::Added,
            "Removed" => ChangeType::Removed,
            "Modified" => ChangeType::Modified,
            "Reordered" => ChangeType::Reordered,
            _ => return Err(wrong()),
        }),
        "ChangeCountGreaterThan" => {
            Condition::ChangeCountGreaterThan(argument.parse().map_err(|_| wrong())?)
        }
        _ => return Err(format!("unknown condition {name}")),
    })
}

/// `key=value` arguments, exactly the two named.
fn pair(content: &str, first: &str, second: &str) -> Result<(String, String), String> {
    let wrong = || format!("expected {first}=.. and {second}=..");
    let mut found = [None, None];
    for part in arguments(content)? {
        let (key, value) = part.split_once('=').ok_or_else(wrong)?;
        let slot = match key {
            key if key == first => 0,
            key if key == second => 1,
            _ => return Err(wrong()),
        };
        if found[slot].replace(value.to_string()).is_some() {
            return Err(wrong());
        }
    }
    match found {
        [Some(a), Some(b)] => Ok((a, b)),
        _ => Err(wrong()),
    }
}

/// Parses an action from text.
fn parse_action(text: &str) -> Result<Action, String> {
    let (name, content) = call(text)?;
    Ok(match name {
        "Flag" => {
            let (severity, message) = pair(content, "severity", "message")?;
            finding_severity(&severity)?;
            Action::Flag { severity, message }
        }
        "AddMetadata" => {
            let (key, value) = pair(content, "key", "value")?;
            Action::AddMetadata { key, value }
        }
        "ComputeMetric" => {
            let (name, formula) = pair(content, "name", "formula")?;
            Action::ComputeMetric { name, formula }
        }
        "Callback" => {
            let [name] = <[String; 1]>::try_from(arguments(content)?)
                .map_err(|_| "Callback takes one name".to_string())?;
            Action::Callback(name)
        }
        _ => return Err(format!("unknown action {name}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChangeTarget, ImpactAssessment};

    #[test]
    fn test_rule_builder() {
        let rule = RuleBuilder::new("test-rule")
            .description("Test rule")
            .when(Condition::FieldChanged("age".to_string()))
            .then(Action::Flag {
                severity: "high".to_string(),
                message: "Age changed".to_string(),
            })
            .build();

        assert_eq!(rule.id, "test-rule");
        assert_eq!(rule.description, "Test rule");
        assert_eq!(rule.conditions.len(), 1);
        assert_eq!(rule.actions.len(), 1);
    }

    #[test]
    fn test_rule_engine() {
        let mut engine = RuleEngine::new();

        let rule = RuleBuilder::new("age-change-detector")
            .description("Detect age changes")
            .when(Condition::FieldChanged("age".to_string()))
            .then(Action::Flag {
                severity: "high".to_string(),
                message: "Age requirement changed".to_string(),
            })
            .build();

        engine.add_rule(rule);

        let diff = StatuteDiff {
            statute_id: "test-123".to_string(),
            version_info: None,
            changes: vec![Change {
                change_type: ChangeType::Modified,
                target: ChangeTarget::Precondition { index: 0 },
                description: "Age requirement changed from 65 to 60".to_string(),
                old_value: Some("65".to_string()),
                new_value: Some("60".to_string()),
            }],
            impact: ImpactAssessment {
                severity: Severity::Moderate,
                affects_eligibility: true,
                affects_outcome: false,
                discretion_changed: false,
                notes: vec!["Test impact".to_string()],
            },
        };

        let results = engine.evaluate(&diff);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].findings.len(), 1);
        assert_eq!(results[0].findings[0].message, "Age requirement changed");
    }

    #[test]
    fn a_rule_that_cannot_be_evaluated_says_so() {
        let text = "RULE r\nWHEN Predicate(\"statute_id\", Matches, \"(\")\nTHEN Callback(\"x\")";
        assert!(
            parse_rule(text)
                .unwrap_err()
                .starts_with("line 2: invalid pattern")
        );
        let bad = RuleBuilder::new("r")
            .when(Condition::Not(Box::new(Condition::CustomPredicate {
                field: "colour".into(),
                operator: Operator::Equals,
                value: "red".into(),
            })))
            .then(Action::Callback("x".into()))
            .build();
        assert!(RuleEngine::new().try_add_rule(bad.clone()).is_err());
        let mut engine = RuleEngine::new();
        engine.add_rule(bad);
        let diff = StatuteDiff {
            statute_id: "law".into(),
            version_info: None,
            changes: Vec::new(),
            impact: ImpactAssessment::default(),
        };
        assert!(engine.try_evaluate(&diff).is_err());
        let results = engine.evaluate(&diff);
        assert_eq!(results[0].findings[0].severity, FindingSeverity::Critical);
        for formula in ["colour + 1", "1 / added_count", "1 +"] {
            assert!(evaluate_formula(&diff, formula).is_err(), "{formula}");
        }
        assert_eq!(evaluate_formula(&diff, "(1 + 2) / 2").unwrap(), "1.5");
    }

    #[test]
    fn every_form_of_the_text_is_read() {
        let rule = parse_rule(
            "RULE r\n\
             WHEN Not(Predicate(\"change_count\", GreaterThan, \"0\"))\n\
             WHEN ImpactSeverity(\"none\")\n\
             THEN Flag(severity=\"low\", message=\"a, \\\"b\\\"\")\n\
             THEN ComputeMetric(name=\"n\", formula=\"change_count*2\")\n",
        )
        .unwrap();
        let mut engine = RuleEngine::new();
        engine.try_add_rule(rule).unwrap();
        let diff = StatuteDiff {
            statute_id: "law".into(),
            version_info: None,
            changes: Vec::new(),
            impact: ImpactAssessment::default(),
        };
        let results = engine.try_evaluate(&diff).unwrap();
        assert_eq!(results[0].findings[0].message, "a, \"b\"");
        assert_eq!(results[0].metadata["n"], "0");
        for bad in [
            "THEN Flag(severity=\"low\")",
            "WHEN ChangeType(\"Moved\")",
            "ELSE x",
            "WHEN FieldChanged(\"a)",
        ] {
            assert!(parse_rule(&format!("RULE r\n{bad}")).is_err(), "{bad}");
        }
    }

    proptest::proptest! {
        #[test]
        fn a_changed_rule_text_is_read_or_refused(
            at in proptest::prelude::any::<proptest::sample::Index>(),
            put in proptest::sample::select(vec![
                "", "\"", "\\", "(", ")", ",", "=", "\n", "Not(", "é法",
            ]),
            cut in 0usize..5,
        ) {
            let text: Vec<char> = "RULE r\nDESCRIPTION \"d\"\n\
                 WHEN Not(Predicate(\"statute_id\", Matches, \"^a\"))\n\
                 THEN Flag(severity=\"low\", message=\"m\")\n\
                 THEN Callback(\"c\")"
                .chars()
                .collect();
            let at = at.index(text.len());
            let changed: String = text[..at]
                .iter()
                .copied()
                .chain(put.chars())
                .chain(text[(at + cut).min(text.len())..].iter().copied())
                .collect();
            let _ = parse_rule(&changed);
        }
    }

    #[test]
    fn test_parse_rule() {
        let rule_text = r#"
RULE age-change-detector
DESCRIPTION "Detect age changes"
WHEN FieldChanged("age")
THEN Flag(severity="high", message="Age changed")
"#;

        let rule = parse_rule(rule_text).unwrap();
        assert_eq!(rule.id, "age-change-detector");
        assert_eq!(rule.description, "Detect age changes");
        assert_eq!(rule.conditions.len(), 1);
        assert_eq!(rule.actions.len(), 1);
    }
}
