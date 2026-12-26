//! Validation utilities for interoperability operations.
//!
//! This module provides tools to validate statutes, check conversion quality,
//! and ensure semantic preservation during format conversions.

use crate::comparison;
use crate::{ConversionReport, InteropError, InteropResult};
use legalis_core::subsumption::check_subsumption;
use legalis_core::{Condition, EffectType, Statute};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Validation result for a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatuteValidation {
    /// Whether the statute is valid
    pub is_valid: bool,
    /// Validation errors
    pub errors: Vec<String>,
    /// Validation warnings
    pub warnings: Vec<String>,
    /// Validation suggestions
    pub suggestions: Vec<String>,
}

impl StatuteValidation {
    /// Creates a new validation result.
    pub fn new() -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    /// Adds an error and marks validation as failed.
    pub fn add_error(&mut self, error: impl Into<String>) {
        self.errors.push(error.into());
        self.is_valid = false;
    }

    /// Adds a warning.
    pub fn add_warning(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }

    /// Adds a suggestion.
    pub fn add_suggestion(&mut self, suggestion: impl Into<String>) {
        self.suggestions.push(suggestion.into());
    }

    /// Returns true if there are any issues (errors or warnings).
    pub fn has_issues(&self) -> bool {
        !self.errors.is_empty() || !self.warnings.is_empty()
    }
}

impl Default for StatuteValidation {
    fn default() -> Self {
        Self::new()
    }
}

/// Validator for statutes and conversions.
pub struct Validator {
    /// Maximum allowed condition depth
    max_condition_depth: usize,
    /// Maximum allowed number of preconditions
    max_preconditions: usize,
    /// Whether to enforce non-empty IDs
    require_id: bool,
    /// Whether to enforce non-empty titles
    require_title: bool,
}

impl Validator {
    /// Creates a new validator with default settings.
    pub fn new() -> Self {
        Self {
            max_condition_depth: 10,
            max_preconditions: 50,
            require_id: true,
            require_title: false,
        }
    }

    /// Sets the maximum condition depth.
    pub fn with_max_condition_depth(mut self, depth: usize) -> Self {
        self.max_condition_depth = depth;
        self
    }

    /// Sets the maximum number of preconditions.
    pub fn with_max_preconditions(mut self, count: usize) -> Self {
        self.max_preconditions = count;
        self
    }

    /// Sets whether to require non-empty IDs.
    pub fn with_require_id(mut self, require: bool) -> Self {
        self.require_id = require;
        self
    }

    /// Sets whether to require non-empty titles.
    pub fn with_require_title(mut self, require: bool) -> Self {
        self.require_title = require;
        self
    }

    /// Validates a statute.
    pub fn validate_statute(&self, statute: &Statute) -> StatuteValidation {
        let mut validation = StatuteValidation::new();

        // Check ID
        if self.require_id && statute.id.is_empty() {
            validation.add_error("Statute ID cannot be empty");
        }

        // Check title
        if self.require_title && statute.title.is_empty() {
            validation.add_warning("Statute title is empty");
        }

        // Check effect description
        if statute.effect.description.is_empty() {
            validation.add_warning("Effect description is empty");
        }

        // Check preconditions
        if statute.preconditions.len() > self.max_preconditions {
            validation.add_error(format!(
                "Too many preconditions: {} (max {})",
                statute.preconditions.len(),
                self.max_preconditions
            ));
        }

        for (i, precondition) in statute.preconditions.iter().enumerate() {
            self.validate_condition(precondition, &mut validation, i);
        }

        // Check for tautologies
        if statute.preconditions.is_empty() && statute.effect.effect_type == EffectType::Grant {
            validation
                .add_suggestion("Consider adding preconditions to make the grant more specific");
        }

        // Check jurisdiction
        if statute.jurisdiction.is_none() {
            validation.add_suggestion("Consider specifying a jurisdiction for clarity");
        }

        validation
    }

    /// Validates a condition.
    fn validate_condition(
        &self,
        condition: &Condition,
        validation: &mut StatuteValidation,
        index: usize,
    ) {
        let depth = condition.depth();
        if depth > self.max_condition_depth {
            validation.add_error(format!(
                "Condition {} is too deeply nested: {} levels (max {})",
                index, depth, self.max_condition_depth
            ));
        }

        // Check for potential issues
        if let Condition::Not(inner) = condition
            && matches!(**inner, Condition::Not(_))
        {
            validation.add_warning(format!(
                "Condition {} has double negation - consider simplifying",
                index
            ));
        }

        // Check for tautologies (A OR NOT A or NOT A OR A)
        if let Condition::Or(left, right) = condition {
            let is_tautology = match (left.as_ref(), right.as_ref()) {
                (Condition::Not(a), b) => **a == *b,
                (a, Condition::Not(b)) => *a == **b,
                _ => false,
            };
            if is_tautology {
                validation.add_warning(format!("Condition {} is a tautology: A OR NOT A", index));
            }
        }

        // Check for contradictions (A AND NOT A or NOT A AND A)
        if let Condition::And(left, right) = condition {
            let is_contradiction = match (left.as_ref(), right.as_ref()) {
                (Condition::Not(a), b) => **a == *b,
                (a, Condition::Not(b)) => *a == **b,
                _ => false,
            };
            if is_contradiction {
                validation.add_error(format!(
                    "Condition {} is a contradiction: A AND NOT A",
                    index
                ));
            }
        }
    }

    /// Validates a batch of statutes.
    pub fn validate_batch(&self, statutes: &[Statute]) -> Vec<(usize, StatuteValidation)> {
        statutes
            .iter()
            .enumerate()
            .map(|(i, statute)| (i, self.validate_statute(statute)))
            .collect()
    }

    /// Validates a conversion report's quality.
    pub fn validate_conversion_report(&self, report: &ConversionReport) -> InteropResult<()> {
        if !report.is_high_quality() && report.confidence < 0.5 {
            return Err(InteropError::ConversionError(format!(
                "Conversion quality too low: confidence = {:.2}",
                report.confidence
            )));
        }
        Ok(())
    }

    /// Whether `a` and `b` are established to be semantically equivalent:
    /// [`Self::check_equivalence`] answers [`Equivalence::Equivalent`].
    /// `false` also covers statutes for which this is not decided.
    pub fn are_equivalent(&self, a: &Statute, b: &Statute) -> bool {
        self.check_equivalence(a, b) == Equivalence::Equivalent
    }

    /// Compares what two statutes say: effect (type, description and
    /// parameters), jurisdiction, `applies_to`, discretion logic and when they apply
    /// (preconditions, exceptions and period of validity). Ids, titles and
    /// versions are not compared.
    ///
    /// Whether they apply in the same cases is decided by
    /// [`legalis_core::subsumption::check_subsumption`] in both directions,
    /// which knows for instance that `age >= 18` and `age > 17` are the same;
    /// `Custom` conditions are propositions, equal when their descriptions
    /// are. Where it cannot decide (`Pattern`, `Calculation`, `Threshold`,
    /// `Fuzzy`, `Temporal`, very large problems), only statutes that are the
    /// same after splitting conjunctions, ordering operands and removing
    /// double negations are equivalent, and all others are
    /// [`Equivalence::Undecided`].
    pub fn check_equivalence(&self, a: &Statute, b: &Statute) -> Equivalence {
        if a.effect != b.effect
            || a.jurisdiction != b.jurisdiction
            || a.discretion_logic != b.discretion_logic
            || a.applies_to.iter().collect::<BTreeSet<_>>()
                != b.applies_to.iter().collect::<BTreeSet<_>>()
        {
            return Equivalence::Different;
        }
        let deep = |s: &Statute| {
            let exceptions = s.exceptions.iter().map(|e| &e.condition);
            let mut all = s.preconditions.iter().chain(exceptions);
            all.any(|c| c.check_nesting().is_err())
        };
        if deep(a) || deep(b) {
            return Equivalence::Undecided;
        }
        let same_text = comparison::conjuncts(&a.preconditions)
            .keys()
            .eq(comparison::conjuncts(&b.preconditions).keys())
            && excepted(a) == excepted(b)
            && a.temporal_validity.effective_date == b.temporal_validity.effective_date
            && a.temporal_validity.expiry_date == b.temporal_validity.expiry_date;
        if same_text {
            return Equivalence::Equivalent;
        }
        match (check_subsumption(a, b), check_subsumption(b, a)) {
            (Ok(one), Ok(other)) if one.holds() && other.holds() => Equivalence::Equivalent,
            (Ok(one), _) if !one.holds() => Equivalence::Different,
            (_, Ok(other)) if !other.holds() => Equivalence::Different,
            _ => Equivalence::Undecided,
        }
    }
}

/// When the exceptions of `statute` hold, without their names.
fn excepted(statute: &Statute) -> BTreeSet<Vec<String>> {
    statute
        .exceptions
        .iter()
        .map(|e| {
            comparison::conjuncts(std::slice::from_ref(&e.condition))
                .into_keys()
                .collect()
        })
        .collect()
}

/// The answer of [`Validator::check_equivalence`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Equivalence {
    /// The statutes say the same.
    Equivalent,
    /// They say something different.
    Different,
    /// Not decided either way.
    Undecided,
}

impl Default for Validator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect};

    #[test]
    fn test_validate_valid_statute() {
        let validator = Validator::new();
        let statute = Statute::new(
            "test-statute",
            "Test Statute",
            Effect::new(EffectType::Grant, "Grant permission"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let validation = validator.validate_statute(&statute);
        assert!(validation.is_valid);
        assert!(validation.errors.is_empty());
    }

    #[test]
    fn test_validate_empty_id() {
        let validator = Validator::new().with_require_id(true);
        let statute = Statute::new("", "Test", Effect::new(EffectType::Grant, "Permission"));

        let validation = validator.validate_statute(&statute);
        assert!(!validation.is_valid);
        assert!(!validation.errors.is_empty());
    }

    #[test]
    fn test_validate_too_many_preconditions() {
        let validator = Validator::new().with_max_preconditions(2);
        let mut statute =
            Statute::new("test", "Test", Effect::new(EffectType::Grant, "Permission"));
        statute.preconditions.push(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });
        statute.preconditions.push(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        });
        statute.preconditions.push(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 25,
        });

        let validation = validator.validate_statute(&statute);
        assert!(!validation.is_valid);
    }

    #[test]
    fn test_validate_deep_nesting() {
        let validator = Validator::new().with_max_condition_depth(3);
        let deep_condition = Condition::And(
            Box::new(Condition::And(
                Box::new(Condition::And(
                    Box::new(Condition::Age {
                        operator: ComparisonOp::GreaterOrEqual,
                        value: 18,
                    }),
                    Box::new(Condition::Age {
                        operator: ComparisonOp::GreaterOrEqual,
                        value: 21,
                    }),
                )),
                Box::new(Condition::Age {
                    operator: ComparisonOp::GreaterOrEqual,
                    value: 25,
                }),
            )),
            Box::new(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 30,
            }),
        );

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Permission"))
            .with_precondition(deep_condition);

        let validation = validator.validate_statute(&statute);
        assert!(!validation.is_valid);
        assert!(
            validation
                .errors
                .iter()
                .any(|e| e.contains("too deeply nested"))
        );
    }

    #[test]
    fn test_validate_double_negation() {
        let validator = Validator::new();
        let double_not = Condition::Not(Box::new(Condition::Not(Box::new(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }))));

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Permission"))
            .with_precondition(double_not);

        let validation = validator.validate_statute(&statute);
        assert!(!validation.warnings.is_empty());
        assert!(
            validation
                .warnings
                .iter()
                .any(|w| w.contains("double negation"))
        );
    }

    #[test]
    fn test_validate_contradiction() {
        let validator = Validator::new();
        let age_cond = Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        };
        let contradiction = Condition::And(
            Box::new(age_cond.clone()),
            Box::new(Condition::Not(Box::new(age_cond))),
        );

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Permission"))
            .with_precondition(contradiction);

        let validation = validator.validate_statute(&statute);
        assert!(!validation.is_valid);
        assert!(
            validation
                .errors
                .iter()
                .any(|e| e.contains("contradiction"))
        );
    }

    #[test]
    fn test_validate_batch() {
        let validator = Validator::new();
        let statutes = vec![
            Statute::new(
                "test1",
                "Test 1",
                Effect::new(EffectType::Grant, "Permission"),
            ),
            Statute::new("", "Test 2", Effect::new(EffectType::Grant, "Permission")),
        ];

        let results = validator.validate_batch(&statutes);
        assert_eq!(results.len(), 2);
        assert!(results[0].1.is_valid);
        assert!(!results[1].1.is_valid);
    }

    #[test]
    fn test_are_equivalent() {
        let validator = Validator::new();
        let statute1 = Statute::new(
            "test1",
            "Test 1",
            Effect::new(EffectType::Grant, "Permission"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let statute2 = Statute::new(
            "test2",
            "Test 2",
            Effect::new(EffectType::Grant, "Permission"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        assert!(validator.are_equivalent(&statute1, &statute2));
    }

    #[test]
    fn test_are_not_equivalent() {
        let validator = Validator::new();
        let statute1 = Statute::new(
            "test1",
            "Test 1",
            Effect::new(EffectType::Grant, "Permission"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let statute2 = Statute::new(
            "test2",
            "Test 2",
            Effect::new(EffectType::Prohibition, "Permission"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        assert!(!validator.are_equivalent(&statute1, &statute2));
    }

    #[test]
    fn equivalence_has_three_answers() {
        let validator = Validator::new();
        let with = |condition| {
            Statute::new("s", "T", Effect::new(EffectType::Grant, "aid"))
                .with_precondition(condition)
        };
        let pattern = |p: &str| Condition::Pattern {
            attribute: "code".to_string(),
            pattern: p.to_string(),
            negated: false,
        };
        let age = |operator, value| Condition::age(operator, value);
        let check = |a, b| validator.check_equivalence(&with(a), &with(b));
        assert_eq!(check(pattern("a+"), pattern("a+")), Equivalence::Equivalent);
        assert_eq!(check(pattern("a+"), pattern("aa*")), Equivalence::Undecided);
        assert_eq!(
            check(
                age(ComparisonOp::GreaterThan, 17),
                age(ComparisonOp::GreaterThan, 18)
            ),
            Equivalence::Different
        );
        // An exception is part of what a statute says.
        let mut excepted = with(age(ComparisonOp::GreaterThan, 17));
        excepted
            .exceptions
            .push(legalis_core::StatuteException::new(
                "e",
                "students",
                Condition::has_attribute("student"),
            ));
        assert!(!validator.are_equivalent(&with(age(ComparisonOp::GreaterThan, 17)), &excepted));
    }

    #[test]
    fn whom_a_statute_applies_to_is_part_of_what_it_says() {
        let of = |who: &[&str]| {
            let mut statute = Statute::new("s", "T", Effect::new(EffectType::Grant, "aid"));
            statute.applies_to = who.iter().map(ToString::to_string).collect();
            statute
        };
        let validator = Validator::new();
        assert!(validator.are_equivalent(&of(&["a", "b"]), &of(&["b", "a"])));
        assert_eq!(
            validator.check_equivalence(&of(&["a"]), &of(&["b"])),
            Equivalence::Different
        );
    }

    #[test]
    fn test_validate_conversion_report() {
        let validator = Validator::new();

        let good_report = ConversionReport::new(crate::LegalFormat::Catala, crate::LegalFormat::L4);
        assert!(validator.validate_conversion_report(&good_report).is_ok());

        let mut poor_report =
            ConversionReport::new(crate::LegalFormat::Catala, crate::LegalFormat::L4);
        poor_report.confidence = 0.3;
        assert!(validator.validate_conversion_report(&poor_report).is_err());
    }
}
