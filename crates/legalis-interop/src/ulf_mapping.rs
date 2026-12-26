//! The structural mapping between core statutes and ULF provisions.
//!
//! Every [`CoreCondition`] variant has a ULF form. `AND`, `OR`, `NOT`, the
//! weighted composite and the probabilistic condition are compounds with
//! sub-conditions; every other variant is named in the parameter `variant`
//! and carries its fields as parameters. A field that is not a string is
//! written as JSON text and listed in the parameter `json`. Reading fails for
//! a missing or invalid parameter; nothing is filled in.

use crate::universal_format::{
    Condition, ConditionType, EffectType as UlfEffectType, LogicalOperator,
};
use crate::{InteropError, InteropResult};
use legalis_core::{Condition as CoreCondition, EffectType, MAX_CONDITION_DEPTH};
use serde_json::{Map, Value};
use std::collections::HashMap;

const VARIANT: &str = "variant";
const JSON: &str = "json";
/// The parameter of a `Tree`: a deep `AND` / `OR` / `NOT` tree in postfix
/// order, so that the JSON of a document does not nest with the tree.
const POSTFIX: &str = "postfix";
/// Deepest tree that is written as nested sub-conditions. A JSON reader
/// refuses 128 levels, and every level of the tree takes two.
const NESTED_DEPTH: usize = 40;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    And,
    Or,
    Not,
    Composite { weights: Vec<f64>, threshold: f64 },
    Probabilistic { probability: f64, threshold: f64 },
    Leaf(Condition),
}

/// Whether the tree of compound conditions is deeper than [`NESTED_DEPTH`].
fn is_deep(condition: &CoreCondition) -> bool {
    let mut open = vec![(condition, 1)];
    while let Some((condition, depth)) = open.pop() {
        if depth > NESTED_DEPTH {
            return true;
        }
        match condition {
            CoreCondition::And(a, b) | CoreCondition::Or(a, b) => {
                open.extend([(&**a, depth + 1), (&**b, depth + 1)]);
            }
            CoreCondition::Not(a) => open.push((a, depth + 1)),
            CoreCondition::Probabilistic { condition, .. } => open.push((condition, depth + 1)),
            CoreCondition::Composite { conditions, .. } => {
                open.extend(conditions.iter().map(|(_, c)| (&**c, depth + 1)));
            }
            _ => {}
        }
    }
    false
}

/// Writes a tree (within the nesting limit) in postfix order.
fn postfix(condition: &CoreCondition, steps: &mut Vec<Step>) {
    let step = match condition {
        CoreCondition::And(a, b) => {
            postfix(a, steps);
            postfix(b, steps);
            Step::And
        }
        CoreCondition::Or(a, b) => {
            postfix(a, steps);
            postfix(b, steps);
            Step::Or
        }
        CoreCondition::Not(a) => {
            postfix(a, steps);
            Step::Not
        }
        CoreCondition::Composite {
            conditions,
            threshold,
        } => {
            for (_, c) in conditions {
                postfix(c, steps);
            }
            Step::Composite {
                weights: conditions.iter().map(|(w, _)| *w).collect(),
                threshold: *threshold,
            }
        }
        CoreCondition::Probabilistic {
            condition,
            probability,
            threshold,
        } => {
            postfix(condition, steps);
            Step::Probabilistic {
                probability: *probability,
                threshold: *threshold,
            }
        }
        leaf => Step::Leaf(map_within_limit(leaf)),
    };
    steps.push(step);
}

fn from_postfix(text: &str) -> InteropResult<CoreCondition> {
    let steps: Vec<Step> =
        serde_json::from_str(text).map_err(|e| invalid(format!("the tree is invalid: {e}")))?;
    let mut stack: Vec<(CoreCondition, usize)> = Vec::new();
    for step in steps {
        let pop = |stack: &mut Vec<(CoreCondition, usize)>| {
            stack
                .pop()
                .ok_or_else(|| invalid("the tree lacks an operand"))
        };
        let (condition, depth) = match step {
            Step::Leaf(leaf) => (unmap_at(&leaf, 0)?, 1),
            Step::Not => {
                let (a, depth) = pop(&mut stack)?;
                (CoreCondition::Not(Box::new(a)), depth + 1)
            }
            Step::Composite { weights, threshold } => {
                let from = stack
                    .len()
                    .checked_sub(weights.len())
                    .ok_or_else(|| invalid("the tree lacks an operand"))?;
                let operands = stack.split_off(from);
                let depth = operands.iter().map(|(_, d)| *d).max().unwrap_or(0);
                let conditions = weights
                    .into_iter()
                    .zip(operands.into_iter().map(|(c, _)| Box::new(c)))
                    .collect();
                let condition = CoreCondition::Composite {
                    conditions,
                    threshold,
                };
                (condition, depth + 1)
            }
            Step::Probabilistic {
                probability,
                threshold,
            } => {
                let (a, depth) = pop(&mut stack)?;
                let condition = CoreCondition::Probabilistic {
                    condition: Box::new(a),
                    probability,
                    threshold,
                };
                (condition, depth + 1)
            }
            step => {
                let (b, right) = pop(&mut stack)?;
                let (a, left) = pop(&mut stack)?;
                let (a, b) = (Box::new(a), Box::new(b));
                let condition = if matches!(step, Step::And) {
                    CoreCondition::And(a, b)
                } else {
                    CoreCondition::Or(a, b)
                };
                (condition, left.max(right) + 1)
            }
        };
        // Checked while it is built: the tree must never grow past the limit.
        if depth > MAX_CONDITION_DEPTH {
            return Err(invalid("nested too deeply"));
        }
        stack.push((condition, depth));
    }
    match (stack.pop(), stack.is_empty()) {
        (Some((condition, _)), true) => Ok(condition),
        _ => Err(invalid("the tree does not have one root")),
    }
}

fn invalid(message: impl std::fmt::Display) -> InteropError {
    InteropError::ConversionError(format!("ULF condition: {message}"))
}

fn compound(operator: LogicalOperator, description: String, sub: Vec<Condition>) -> Condition {
    Condition {
        condition_type: ConditionType::Compound,
        description,
        operator: Some(operator),
        sub_conditions: sub,
        parameters: HashMap::new(),
    }
}

/// The fields of one variant as ULF parameters.
fn fields_of(condition: &CoreCondition) -> Option<HashMap<String, String>> {
    let Ok(Value::Object(tagged)) = serde_json::to_value(condition) else {
        return None;
    };
    let (variant, Value::Object(fields)) = tagged.into_iter().next()? else {
        return None;
    };
    let mut parameters = HashMap::new();
    let mut json = Vec::new();
    for (name, value) in fields {
        match value {
            Value::String(text) => parameters.insert(name, text),
            other => {
                json.push(name.clone());
                parameters.insert(name, other.to_string())
            }
        };
    }
    json.sort_unstable();
    parameters.insert(VARIANT.to_string(), variant);
    parameters.insert(JSON.to_string(), json.join(","));
    Some(parameters)
}

fn type_of(condition: &CoreCondition) -> ConditionType {
    match condition {
        CoreCondition::Age { .. } => ConditionType::Age,
        CoreCondition::DateRange { .. }
        | CoreCondition::Duration { .. }
        | CoreCondition::ResidencyDuration { .. }
        | CoreCondition::Temporal { .. } => ConditionType::Temporal,
        CoreCondition::Geographic { .. } => ConditionType::Jurisdiction,
        CoreCondition::EntityRelationship { .. } => ConditionType::Role,
        CoreCondition::AttributeEquals { .. } | CoreCondition::HasAttribute { .. } => {
            ConditionType::Status
        }
        _ => ConditionType::Custom,
    }
}

/// The ULF form of `condition`. A tree deeper than the nesting limit becomes
/// a condition that cannot be read back.
pub(crate) fn map_condition(condition: &CoreCondition) -> Condition {
    if condition.check_nesting().is_err() {
        return Condition {
            condition_type: ConditionType::Custom,
            description: format!("a condition nested more than {MAX_CONDITION_DEPTH} levels deep"),
            operator: None,
            sub_conditions: Vec::new(),
            parameters: HashMap::from([(VARIANT.to_string(), "TooDeep".to_string())]),
        };
    }
    map_within_limit(condition)
}

fn map_within_limit(condition: &CoreCondition) -> Condition {
    let description = condition.to_string();
    let map = map_within_limit;
    if is_deep(condition) {
        let mut steps = Vec::new();
        postfix(condition, &mut steps);
        return Condition {
            condition_type: ConditionType::Compound,
            description,
            operator: None,
            sub_conditions: Vec::new(),
            parameters: HashMap::from([
                (VARIANT.to_string(), "Tree".to_string()),
                (
                    POSTFIX.to_string(),
                    serde_json::to_string(&steps).unwrap_or_default(),
                ),
            ]),
        };
    }
    match condition {
        CoreCondition::And(a, b) => {
            compound(LogicalOperator::And, description, vec![map(a), map(b)])
        }
        CoreCondition::Or(a, b) => compound(LogicalOperator::Or, description, vec![map(a), map(b)]),
        CoreCondition::Not(a) => compound(LogicalOperator::Not, description, vec![map(a)]),
        CoreCondition::Composite {
            conditions,
            threshold,
        } => {
            let weights: Vec<f64> = conditions.iter().map(|(w, _)| *w).collect();
            Condition {
                condition_type: ConditionType::Compound,
                description,
                operator: None,
                sub_conditions: conditions.iter().map(|(_, c)| map(c)).collect(),
                parameters: HashMap::from([
                    (VARIANT.to_string(), "Composite".to_string()),
                    ("weights".to_string(), Value::from(weights).to_string()),
                    ("threshold".to_string(), Value::from(*threshold).to_string()),
                ]),
            }
        }
        CoreCondition::Probabilistic {
            condition,
            probability,
            threshold,
        } => Condition {
            condition_type: ConditionType::Compound,
            description,
            operator: None,
            sub_conditions: vec![map(condition)],
            parameters: HashMap::from([
                (VARIANT.to_string(), "Probabilistic".to_string()),
                (
                    "probability".to_string(),
                    Value::from(*probability).to_string(),
                ),
                ("threshold".to_string(), Value::from(*threshold).to_string()),
            ]),
        },
        CoreCondition::Custom { description } => Condition {
            condition_type: ConditionType::Custom,
            description: description.clone(),
            operator: None,
            sub_conditions: Vec::new(),
            parameters: HashMap::new(),
        },
        leaf => Condition {
            condition_type: type_of(leaf),
            description,
            operator: None,
            sub_conditions: Vec::new(),
            parameters: fields_of(leaf).unwrap_or_default(),
        },
    }
}

fn parameter<'a>(condition: &'a Condition, name: &str) -> InteropResult<&'a str> {
    condition
        .parameters
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("the parameter '{name}' is missing")))
}

fn json_parameter<T: serde::de::DeserializeOwned>(
    condition: &Condition,
    name: &str,
) -> InteropResult<T> {
    serde_json::from_str(parameter(condition, name)?)
        .map_err(|e| invalid(format!("the parameter '{name}' is invalid: {e}")))
}

/// The core condition that `condition` states.
///
/// # Errors
///
/// [`InteropError::ConversionError`] for a missing or invalid parameter or
/// operand and for nesting beyond [`MAX_CONDITION_DEPTH`].
pub(crate) fn unmap_condition(condition: &Condition) -> InteropResult<CoreCondition> {
    let core = unmap_at(condition, 0)?;
    core.check_nesting().map_err(invalid)?;
    Ok(core)
}

fn unmap_at(condition: &Condition, depth: usize) -> InteropResult<CoreCondition> {
    if depth > MAX_CONDITION_DEPTH {
        return Err(invalid("nested too deeply"));
    }
    let operands = || -> InteropResult<Vec<CoreCondition>> {
        condition
            .sub_conditions
            .iter()
            .map(|c| unmap_at(c, depth + 1))
            .collect()
    };
    if let Some(operator) = &condition.operator {
        let operands = operands()?;
        return match operator {
            LogicalOperator::Not => match <[CoreCondition; 1]>::try_from(operands) {
                Ok([one]) => Ok(CoreCondition::Not(Box::new(one))),
                Err(_) => Err(invalid("NOT takes one operand")),
            },
            LogicalOperator::And => join(operands, CoreCondition::And),
            LogicalOperator::Or => join(operands, CoreCondition::Or),
            LogicalOperator::Xor => match <[CoreCondition; 2]>::try_from(operands) {
                // Both operands are written twice; nested XOR would double
                // with every level.
                Ok([a, b])
                    if crate::loss::leaves(&a).len() + crate::loss::leaves(&b).len() > 500 =>
                {
                    Err(invalid("XOR over too many conditions"))
                }
                Ok([a, b]) => Ok(CoreCondition::And(
                    Box::new(CoreCondition::Or(Box::new(a.clone()), Box::new(b.clone()))),
                    Box::new(CoreCondition::Not(Box::new(CoreCondition::And(
                        Box::new(a),
                        Box::new(b),
                    )))),
                )),
                Err(_) => Err(invalid("XOR takes two operands")),
            },
        };
    }
    match condition.parameters.get(VARIANT).map(String::as_str) {
        None => match condition.condition_type {
            // Written by 0.1.6: a description, or an age with two parameters.
            ConditionType::Custom => Ok(CoreCondition::custom(condition.description.clone())),
            ConditionType::Age => tagged("Age", condition, &["value"], &["operator", "value"]),
            _ => Err(invalid(format!(
                "a condition of type {:?} has no parameter '{VARIANT}'",
                condition.condition_type
            ))),
        },
        Some("Composite") => {
            let weights: Vec<f64> = json_parameter(condition, "weights")?;
            let operands = operands()?;
            if weights.len() != operands.len() {
                return Err(invalid("one weight for each operand is required"));
            }
            let conditions = weights
                .into_iter()
                .zip(operands.into_iter().map(Box::new))
                .collect();
            Ok(CoreCondition::Composite {
                conditions,
                threshold: json_parameter(condition, "threshold")?,
            })
        }
        Some("Probabilistic") => match <[CoreCondition; 1]>::try_from(operands()?) {
            Ok([one]) => Ok(CoreCondition::Probabilistic {
                condition: Box::new(one),
                probability: json_parameter(condition, "probability")?,
                threshold: json_parameter(condition, "threshold")?,
            }),
            Err(_) => Err(invalid("a probabilistic condition takes one operand")),
        },
        Some("Tree") => from_postfix(parameter(condition, POSTFIX)?),
        Some("TooDeep") => Err(invalid("the condition was nested too deeply to be written")),
        Some(variant) => {
            let json: Vec<&str> = parameter(condition, JSON)?
                .split(',')
                .filter(|s| !s.is_empty())
                .collect();
            let names: Vec<&str> = condition
                .parameters
                .keys()
                .map(String::as_str)
                .filter(|k| ![VARIANT, JSON].contains(k))
                .collect();
            tagged(variant, condition, &json, &names)
        }
    }
}

fn join(
    operands: Vec<CoreCondition>,
    make: impl Fn(Box<CoreCondition>, Box<CoreCondition>) -> CoreCondition,
) -> InteropResult<CoreCondition> {
    let mut operands = operands.into_iter().rev();
    match (operands.next(), operands.len()) {
        (Some(last), 1..) => {
            Ok(operands.fold(last, |right, left| make(Box::new(left), Box::new(right))))
        }
        _ => Err(invalid("AND and OR take two operands or more")),
    }
}

/// Builds the leaf `variant` from the parameters `names`; serde checks the
/// types, and every field of the result must have been given.
fn tagged(
    variant: &str,
    condition: &Condition,
    json: &[&str],
    names: &[&str],
) -> InteropResult<CoreCondition> {
    let mut fields = Map::new();
    for &name in names {
        let value = if json.contains(&name) {
            json_parameter(condition, name)?
        } else {
            Value::from(parameter(condition, name)?)
        };
        fields.insert(name.to_string(), value);
    }
    let tagged = Value::Object(Map::from_iter([(
        variant.to_string(),
        Value::Object(fields),
    )]));
    let core: CoreCondition =
        serde_json::from_value(tagged).map_err(|e| invalid(format!("{variant}: {e}")))?;
    if matches!(
        core,
        CoreCondition::And(..) | CoreCondition::Or(..) | CoreCondition::Not(..)
    ) {
        return Err(invalid("a compound needs an operator"));
    }
    if let Some(written) = fields_of(&core)
        && let Some(missing) = written
            .keys()
            .find(|k| ![VARIANT, JSON].contains(&k.as_str()) && !names.contains(&k.as_str()))
    {
        return Err(invalid(format!("the parameter '{missing}' is missing")));
    }
    Ok(core)
}

pub(crate) fn map_effect_type(effect_type: &EffectType) -> UlfEffectType {
    match effect_type {
        EffectType::Grant => UlfEffectType::Grant,
        EffectType::Revoke => UlfEffectType::Revoke,
        EffectType::Obligation => UlfEffectType::Obligation,
        EffectType::Prohibition => UlfEffectType::Prohibition,
        EffectType::MonetaryTransfer => UlfEffectType::Transfer,
        EffectType::StatusChange => UlfEffectType::StatusChange,
        EffectType::Custom => UlfEffectType::Custom("custom".to_string()),
    }
}

pub(crate) fn unmap_effect_type(effect_type: &UlfEffectType) -> InteropResult<EffectType> {
    Ok(match effect_type {
        UlfEffectType::Grant => EffectType::Grant,
        UlfEffectType::Revoke => EffectType::Revoke,
        UlfEffectType::Obligation => EffectType::Obligation,
        UlfEffectType::Prohibition => EffectType::Prohibition,
        UlfEffectType::Transfer => EffectType::MonetaryTransfer,
        UlfEffectType::StatusChange => EffectType::StatusChange,
        UlfEffectType::Custom(_) => EffectType::Custom,
        other @ (UlfEffectType::Creation | UlfEffectType::Termination) => {
            return Err(InteropError::ConversionError(format!(
                "ULF effect type {other:?} has no statute effect type"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::ComparisonOp;
    use proptest::prelude::*;

    fn condition() -> impl Strategy<Value = CoreCondition> {
        let leaf = prop_oneof![
            any::<u32>().prop_map(|v| CoreCondition::age(ComparisonOp::GreaterThan, v)),
            any::<u64>().prop_map(|v| CoreCondition::income(ComparisonOp::LessThan, v)),
            "\\PC{0,8}".prop_map(CoreCondition::custom),
            "\\PC{0,8}".prop_map(CoreCondition::has_attribute),
        ];
        leaf.prop_recursive(6, 64, 3, |inner| {
            prop_oneof![
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| CoreCondition::And(Box::new(a), Box::new(b))),
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| CoreCondition::Or(Box::new(a), Box::new(b))),
                inner.clone().prop_map(|a| CoreCondition::Not(Box::new(a))),
                prop::collection::vec((0u8..8, inner.clone()), 1..4).prop_map(|list| {
                    CoreCondition::Composite {
                        conditions: list
                            .into_iter()
                            .map(|(w, c)| (f64::from(w) / 8.0, Box::new(c)))
                            .collect(),
                        threshold: 0.5,
                    }
                }),
                inner.prop_map(|a| CoreCondition::Probabilistic {
                    condition: Box::new(a),
                    probability: 0.25,
                    threshold: 0.75,
                }),
            ]
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 500,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(5),
            ..ProptestConfig::default()
        })]

        #[test]
        fn every_tree_survives_json(core in condition()) {
            let written = serde_json::to_string(&map_condition(&core));
            let read = written.as_deref().ok().and_then(|t| serde_json::from_str(t).ok());
            let back = read.and_then(|c| unmap_condition(&c).ok());
            prop_assert_eq!(back, Some(core));
        }
    }
}
