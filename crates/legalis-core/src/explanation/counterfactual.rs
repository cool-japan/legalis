//! Counterfactual and contrastive explanations computed from an evaluation.
//!
//! Everything here evaluates the conditions against facts
//! ([`EvaluationTrace`]) and reports what the evaluation found; nothing is
//! asserted without it.

use super::trace::{EvaluationTrace, Verdict};
use super::{ContrastiveExplainer, CounterfactualExplainer, Explanation, NaturalLanguageExplainer};
use crate::applicability::{Applicability, NotApplicableReason, assess};
use crate::{AttributeBasedContext, ComparisonOp, Condition, EvaluationContext, Statute};
use std::collections::HashMap;

/// Why a contrastive explanation could not be produced.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ExplanationError {
    /// The statute that was claimed to apply does not, or the one claimed not
    /// to apply does: the premise of the question is false in this context.
    #[error("premise false: statute {statute_id:?} {found}, but the question assumes it {assumed}")]
    PremiseFalse {
        /// The statute.
        statute_id: String,
        /// What the evaluation found ("applies" / "does not apply").
        found: &'static str,
        /// What the question assumed.
        assumed: &'static str,
    },
    /// The facts do not decide whether the statute applies.
    #[error("statute {statute_id:?} is undetermined in this context: {reasons}")]
    Undetermined {
        /// The statute.
        statute_id: String,
        /// Why (joined).
        reasons: String,
    },
}

fn op_symbol(op: &ComparisonOp) -> &'static str {
    match op {
        ComparisonOp::Equal => "=",
        ComparisonOp::NotEqual => "!=",
        ComparisonOp::GreaterThan => ">",
        ComparisonOp::LessThan => "<",
        ComparisonOp::GreaterOrEqual => ">=",
        ComparisonOp::LessOrEqual => "<=",
    }
}

/// The nearest value satisfying `op threshold` as `i128`, or `None` when no
/// non-negative value does (`< 0`) or for `!=` (any other value does).
fn nearest_satisfying(op: &ComparisonOp, threshold: i128) -> Option<i128> {
    match op {
        ComparisonOp::GreaterOrEqual | ComparisonOp::LessOrEqual | ComparisonOp::Equal => {
            Some(threshold)
        }
        ComparisonOp::GreaterThan => Some(threshold + 1),
        ComparisonOp::LessThan => (threshold > 0).then_some(threshold - 1),
        ComparisonOp::NotEqual => None,
    }
}

fn numeric_change(
    label: &str,
    op: &ComparisonOp,
    threshold: i128,
    current: Option<i128>,
) -> String {
    let requirement = format!("{label} {} {threshold}", op_symbol(op));
    let Some(current) = current else {
        return format!("{requirement} is not met (the {label} is not known)");
    };
    match nearest_satisfying(op, threshold) {
        Some(target) if target > current => format!(
            "{requirement} is not met: the {label} is {current}; it must increase by at least {} (to {target})",
            target - current
        ),
        Some(target) if target < current => format!(
            "{requirement} is not met: the {label} is {current}; it must decrease by at least {} (to {target})",
            current - target
        ),
        Some(_) => format!("{requirement} is not met: the {label} is {current}"),
        None if matches!(op, ComparisonOp::NotEqual) => format!(
            "{requirement} is not met: the {label} is {current}; it must be any other value"
        ),
        None => format!("{requirement} cannot be met by any non-negative {label}"),
    }
}

/// What would have to change for a violated leaf to hold.
fn leaf_change<C: EvaluationContext>(condition: &Condition, context: &C) -> String {
    match condition {
        Condition::Age { operator, value } => numeric_change(
            "age",
            operator,
            i128::from(*value),
            context.get_age().map(i128::from),
        ),
        Condition::Income { operator, value } => numeric_change(
            "income",
            operator,
            i128::from(*value),
            context.get_income().map(i128::from),
        ),
        Condition::HasAttribute { key } => {
            format!("the attribute '{key}' is missing; it must be present")
        }
        Condition::AttributeEquals { key, value } => match context.get_attribute(key) {
            Some(current) => format!("'{key}' is '{current}'; it must be '{value}'"),
            None => format!("'{key}' is missing; it must be '{value}'"),
        },
        other => format!("the condition '{other}' is not satisfied"),
    }
}

/// Collects the changes that would make `trace` (violated) hold.
fn collect_changes<C: EvaluationContext>(
    trace: &EvaluationTrace,
    context: &C,
    out: &mut Vec<String>,
) {
    match (&trace.condition, trace.children.as_slice()) {
        (Condition::And(..), children) => {
            for child in children.iter().filter(|c| c.verdict == Verdict::Violated) {
                collect_changes(child, context, out);
            }
        }
        (Condition::Or(..), children) => {
            let mut alternatives = Vec::new();
            for child in children {
                let mut changes = Vec::new();
                collect_changes(child, context, &mut changes);
                alternatives.push(changes.join(" and "));
            }
            out.push(format!(
                "at least one alternative must hold: {}",
                alternatives
                    .iter()
                    .enumerate()
                    .map(|(i, a)| format!("({}) {a}", i + 1))
                    .collect::<Vec<_>>()
                    .join("; or ")
            ));
        }
        (Condition::Not(inner), _) => {
            out.push(format!(
                "this must not hold: {}",
                NaturalLanguageExplainer::new().explain_condition(inner)
            ));
        }
        (leaf, _) => out.push(leaf_change(leaf, context)),
    }
}

fn undetermined_reasons(trace: &EvaluationTrace, out: &mut Vec<String>) {
    if trace.children.is_empty() {
        if let Verdict::Undetermined(why) = &trace.verdict {
            out.push(format!("'{}' cannot be decided: {why}", trace.condition));
        }
    } else {
        for child in &trace.children {
            undetermined_reasons(child, out);
        }
    }
}

impl CounterfactualExplainer {
    /// Explains the outcome of `condition` in `context`: whether it holds
    /// and, when it does not, the minimal changes to the facts that would
    /// make it hold.
    ///
    /// The condition is evaluated with strong Kleene logic
    /// ([`EvaluationTrace`]). For a violated condition the explanation lists,
    /// per failing conjunct, what must change (an age or income threshold
    /// with the size of the change, a missing or different attribute, the
    /// alternatives of a disjunction, the inner condition of a negation);
    /// at most `max_suggestions` entries are listed, the rest is counted.
    /// An undetermined condition lists what could not be decided.
    ///
    /// `confidence` is the fraction of the condition's leaves whose value
    /// was decided by the facts (1.0 when every leaf was). The
    /// `outcome` metadata is `satisfied`, `violated` or `undetermined`.
    pub fn explain_failure_in<C: EvaluationContext>(
        &self,
        condition: &Condition,
        context: &C,
    ) -> Explanation {
        let trace = EvaluationTrace::of(condition, context);
        let confidence = trace.decided_leaf_count() as f64 / trace.leaf_count().max(1) as f64;
        let (text, outcome, details) = match &trace.verdict {
            Verdict::Satisfied => (
                "The condition is satisfied; nothing needs to change.".to_string(),
                "satisfied",
                Vec::new(),
            ),
            Verdict::Violated => {
                let mut changes = Vec::new();
                collect_changes(&trace, context, &mut changes);
                let total = changes.len();
                let mut details: Vec<String> =
                    changes.into_iter().take(self.max_suggestions).collect();
                if total > details.len() {
                    details.push(format!("... and {} more", total - details.len()));
                }
                (
                    format!("The condition is not met: {condition}"),
                    "violated",
                    details,
                )
            }
            Verdict::Undetermined(_) => {
                let mut why = Vec::new();
                undetermined_reasons(&trace, &mut why);
                (
                    format!("The condition cannot be decided with the facts given: {condition}"),
                    "undetermined",
                    why,
                )
            }
        };
        let mut explanation = Explanation::new(text)
            .with_confidence(confidence)
            .with_metadata("outcome".to_string(), outcome.to_string());
        for detail in details {
            explanation = explanation.with_detail(detail);
        }
        explanation
    }

    /// [`Self::explain_failure_in`] for a context that consists of one
    /// attribute, `attribute_name` = `current_value`.
    pub fn explain_failure(
        &self,
        condition: &Condition,
        attribute_name: &str,
        current_value: &str,
    ) -> Explanation {
        let context = AttributeBasedContext::new(HashMap::from([(
            attribute_name.to_string(),
            current_value.to_string(),
        )]));
        self.explain_failure_in(condition, &context)
    }
}

fn applicability_failures(statute: &Statute, reason: &NotApplicableReason) -> Vec<String> {
    match reason {
        NotApplicableReason::NotInForce { date } => {
            vec![format!("it is not in force on {date}")]
        }
        NotApplicableReason::PreconditionFalse { index } => statute
            .preconditions
            .get(*index)
            .map(|c| vec![format!("precondition {index} is false: {c}")])
            .unwrap_or_default(),
        NotApplicableReason::ExceptionApplies { exception_id } => {
            vec![format!("exception '{exception_id}' applies")]
        }
    }
}

impl ContrastiveExplainer {
    /// Explains, from the facts in `context`, why `applies` applies and
    /// `does_not_apply` does not.
    ///
    /// Both statutes are assessed with [`crate::applicability::assess`].
    /// The explanation lists, for `does_not_apply`, the first reason it fails
    /// (condition, period of validity or exception) together with every
    /// further precondition that is false and what would have to change, and
    /// for `applies` the preconditions that hold. Confidence is 1.0: both
    /// verdicts were decided.
    ///
    /// # Errors
    ///
    /// [`ExplanationError::PremiseFalse`] when `applies` does not apply or
    /// `does_not_apply` does (for example, with the arguments swapped);
    /// [`ExplanationError::Undetermined`] when the facts leave either open.
    pub fn explain_application_difference_in<C: EvaluationContext>(
        &self,
        applies: &Statute,
        does_not_apply: &Statute,
        context: &C,
    ) -> Result<Explanation, ExplanationError> {
        let check = |statute: &Statute, assumed_applies: bool| match assess(statute, context) {
            Applicability::Applies if assumed_applies => Ok(None),
            Applicability::DoesNotApply(reason) if !assumed_applies => Ok(Some(reason)),
            Applicability::Applies => Err(ExplanationError::PremiseFalse {
                statute_id: statute.id.clone(),
                found: "applies",
                assumed: "does not apply",
            }),
            Applicability::DoesNotApply(_) => Err(ExplanationError::PremiseFalse {
                statute_id: statute.id.clone(),
                found: "does not apply",
                assumed: "applies",
            }),
            Applicability::Undetermined(reasons) => Err(ExplanationError::Undetermined {
                statute_id: statute.id.clone(),
                reasons: reasons.join("; "),
            }),
        };
        check(applies, true)?;
        let reason = check(does_not_apply, false)?;

        let mut explanation = Explanation::new(format!(
            "'{}' applies because it is in force, its conditions are satisfied and no exception applies, \
             while '{}' does not apply.",
            applies.title, does_not_apply.title
        ))
        .with_confidence(1.0)
        .with_metadata("applies".to_string(), applies.id.clone())
        .with_metadata("does_not_apply".to_string(), does_not_apply.id.clone());

        if let Some(reason) = reason {
            for failure in applicability_failures(does_not_apply, &reason) {
                explanation = explanation
                    .with_detail(format!("'{}' does not apply: {failure}", does_not_apply.id));
            }
        }
        // Every false precondition of the non-applying statute, with the
        // change that would satisfy it.
        let counterfactual = CounterfactualExplainer::new();
        for (index, condition) in does_not_apply.preconditions.iter().enumerate() {
            let outcome = counterfactual.explain_failure_in(condition, context);
            if outcome.metadata.get("outcome").map(String::as_str) == Some("violated") {
                for change in outcome.details {
                    explanation = explanation.with_detail(format!(
                        "'{}' precondition {index}: {change}",
                        does_not_apply.id
                    ));
                }
            }
        }
        for (index, condition) in applies.preconditions.iter().enumerate() {
            explanation = explanation.with_detail(format!(
                "'{}' precondition {index} holds: {condition}",
                applies.id
            ));
        }
        Ok(explanation)
    }

    /// Contrast of two statutes without facts.
    ///
    /// No facts are available here, so nothing can be said about which
    /// statute applies; the explanation lists the conditions each statute
    /// requires and has confidence 0.0 with `outcome` = `unevaluated`.
    #[deprecated(
        since = "0.1.7",
        note = "asserts nothing without facts; use `explain_application_difference_in`, which evaluates both statutes"
    )]
    pub fn explain_application_difference(
        &self,
        applies: &Statute,
        does_not_apply: &Statute,
    ) -> Explanation {
        let describe = |statute: &Statute| {
            if statute.preconditions.is_empty() {
                format!("'{}' has no preconditions", statute.id)
            } else {
                format!(
                    "'{}' requires: {}",
                    statute.id,
                    statute
                        .preconditions
                        .iter()
                        .map(|c| c.to_string())
                        .collect::<Vec<_>>()
                        .join("; ")
                )
            }
        };
        Explanation::new(format!(
            "No facts were supplied, so it is not established that '{}' applies or that '{}' does not.",
            applies.title, does_not_apply.title
        ))
        .with_detail(describe(applies))
        .with_detail(describe(does_not_apply))
        .with_confidence(0.0)
        .with_metadata("outcome".to_string(), "unevaluated".to_string())
    }
}
