//! Whether a model can implement a statute: the facts the statute reads must
//! be model inputs, and protected attributes must not be.
//!
//! The attribute names a statute reads are taken from its preconditions and
//! exceptions: `Age` reads `age`, `Income` reads `income`, `HasAttribute`
//! and `AttributeEquals` read their key, `SetMembership`, `Pattern` and
//! `Fuzzy` their attribute, `Threshold` each of its attributes. Other
//! condition kinds (dates, regions, relationships, durations, percentages,
//! formulas, temporal values, custom propositions) name no single input;
//! they are listed in [`StatuteModelCheck::unmatched_conditions`] and are not
//! counted as missing. Names are compared after lower-casing and removing
//! everything but ASCII letters and digits (`Credit-Score` = `credit_score`).

use super::NeuralNetworkModel;
use crate::checks::walk::for_each_node;
use legalis_core::{Condition, Statute};
use std::collections::BTreeSet;

/// The outcome of [`check_model_against_statute`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StatuteModelCheck {
    /// Attributes the statute reads that are not model inputs.
    pub missing_inputs: Vec<String>,
    /// Model inputs that are protected attributes.
    pub protected_inputs: Vec<String>,
    /// Kinds of conditions of the statute that name no input (not checked).
    pub unmatched_conditions: Vec<String>,
}

impl StatuteModelCheck {
    /// Whether no input is missing and no protected attribute is an input.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.missing_inputs.is_empty() && self.protected_inputs.is_empty()
    }
}

fn normalise(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// The attribute names `statute` reads and the kinds of its conditions that
/// name none (see the module documentation).
#[must_use]
pub fn statute_attributes(statute: &Statute) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut keys = BTreeSet::new();
    let mut unmatched = BTreeSet::new();
    let roots = statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition));
    for_each_node(roots, |node| match node {
        Condition::Age { .. } => {
            keys.insert("age".to_string());
        }
        Condition::Income { .. } => {
            keys.insert("income".to_string());
        }
        Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => {
            keys.insert(key.clone());
        }
        Condition::SetMembership { attribute, .. }
        | Condition::Pattern { attribute, .. }
        | Condition::Fuzzy { attribute, .. } => {
            keys.insert(attribute.clone());
        }
        Condition::Threshold { attributes, .. } => {
            for (name, _) in attributes {
                keys.insert(name.clone());
            }
        }
        Condition::And(..)
        | Condition::Or(..)
        | Condition::Not(..)
        | Condition::Composite { .. }
        | Condition::Probabilistic { .. } => {}
        Condition::DateRange { .. } => {
            unmatched.insert("DateRange".to_string());
        }
        Condition::Geographic { .. } => {
            unmatched.insert("Geographic".to_string());
        }
        Condition::EntityRelationship { .. } => {
            unmatched.insert("EntityRelationship".to_string());
        }
        Condition::ResidencyDuration { .. } => {
            unmatched.insert("ResidencyDuration".to_string());
        }
        Condition::Duration { .. } => {
            unmatched.insert("Duration".to_string());
        }
        Condition::Percentage { .. } => {
            unmatched.insert("Percentage".to_string());
        }
        Condition::Calculation { .. } => {
            unmatched.insert("Calculation".to_string());
        }
        Condition::Temporal { .. } => {
            unmatched.insert("Temporal".to_string());
        }
        Condition::Custom { .. } => {
            unmatched.insert("Custom".to_string());
        }
    });
    (keys, unmatched)
}

/// Compares the inputs of `model` with the attributes `statute` reads and
/// with the `protected` attribute names (see the module documentation).
#[must_use]
pub fn check_model_against_statute(
    statute: &Statute,
    model: &NeuralNetworkModel,
    protected: &[String],
) -> StatuteModelCheck {
    let inputs: BTreeSet<String> = model.input_features.iter().map(|f| normalise(f)).collect();
    let (keys, unmatched) = statute_attributes(statute);
    let missing_inputs = keys
        .into_iter()
        .filter(|k| !inputs.contains(&normalise(k)))
        .collect();
    let protected: BTreeSet<String> = protected.iter().map(|p| normalise(p)).collect();
    let protected_inputs = model
        .input_features
        .iter()
        .filter(|f| protected.contains(&normalise(f)))
        .cloned()
        .collect();
    StatuteModelCheck {
        missing_inputs,
        protected_inputs,
        unmatched_conditions: unmatched.into_iter().collect(),
    }
}
