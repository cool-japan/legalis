//! The one translation of a statute's conditions, shared by every target.
//!
//! [`lower`] turns the applicability of a statute into a list of checks over
//! typed inputs ([`Rule`]); [`dialect`] and [`circom`] write the checks in the
//! language of a target. The checks hold exactly when
//! [`legalis_core::applicability::assess`] answers `Applies`:
//!
//! * the statute is in force (its period of validity),
//! * every precondition evaluates to true, and
//! * every exception evaluates to **false** (one that cannot be evaluated
//!   does not let the statute apply).
//!
//! What cannot be translated is a [`ChainError::UnsupportedCondition`] that
//! names the variant and the target. No condition is ever dropped, and none
//! becomes the constant `true` unless it is a tautology.
//!
//! ## Three values
//!
//! A condition is true, false, or has no value (a fact it reads is absent).
//! Negation is pushed to the leaves: [`Lowering::holds`] produces the
//! test "`c` evaluates to `wanted`", so `NOT (status in {a, b})` becomes
//! "the entity has a status, and it is neither a nor b", never "true because
//! there is no status".
//!
//! ## Inputs
//!
//! | condition | input |
//! |-----------|-------|
//! | `Age`, `Income` | `age`, `income` |
//! | `ResidencyDuration`, `Duration` | `residency_months`, `duration_<unit>` |
//! | `Percentage` | `pct_<context>` |
//! | `HasAttribute` | `has_<key>` (yes/no) |
//! | `AttributeEquals`, `SetMembership`, `Pattern` | `has_<key>` and `attr_<key>` (text) |
//! | `Threshold`, `Calculation`, `Fuzzy` | `num_<key>`, a whole number |
//! | `Geographic` | `in_<type>_<region>` (yes/no) |
//! | `EntityRelationship` | `rel_<type>`, `rel_<type>_<target>` (yes/no) |
//! | `DateRange`, `Temporal`, period of validity | the time of the chain, or `current_time` (Unix seconds, UTC) where the target has no clock |
//!
//! The contract checks the rule, not the facts: who may state the facts, and
//! on what evidence, is for the caller of the contract to settle.

pub(crate) mod circom;
pub(crate) mod dialect;
mod intervals;
mod number;
#[cfg(test)]
pub(crate) mod tests;

use chrono::NaiveDate;
use legalis_core::{ComparisonOp, Condition, DurationUnit, RegionType, RelationshipType, Statute};

use super::functions::ChainResult;
use super::ident::{comment, short_digest};
use super::types_19::ChainError;
use intervals::Ranges;
use number::{Linear, Ratio, common_scale};

/// What kind of value an input has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputKind {
    /// An unsigned number (64 bits are enough for every constant).
    Number,
    /// A yes/no fact.
    Fact,
    /// The text of an attribute.
    Text,
    /// The current time in Unix seconds. Read from the chain where the
    /// target has a clock.
    Time,
}

/// One input of the generated check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Input {
    /// The parameter name, valid in every target.
    pub(crate) name: String,
    pub(crate) kind: InputKind,
    /// What the caller has to supply (one line, safe in a comment).
    pub(crate) meaning: String,
}

/// `constant + Σ coefficient * inputs[i]`, all non-negative.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Sum {
    pub(crate) terms: Vec<(u64, usize)>,
    pub(crate) constant: u64,
}

impl Sum {
    fn input(index: usize) -> Self {
        Self {
            terms: vec![(1, index)],
            constant: 0,
        }
    }

    fn constant(constant: u64) -> Self {
        Self {
            terms: Vec::new(),
            constant,
        }
    }

    /// The input, when this is exactly one input.
    pub(crate) fn as_input(&self) -> Option<usize> {
        match (self.terms.as_slice(), self.constant) {
            ([(1, index)], 0) => Some(*index),
            _ => None,
        }
    }

    pub(crate) fn as_constant(&self) -> Option<u64> {
        self.terms.is_empty().then_some(self.constant)
    }
}

/// A test over the inputs, in negation normal form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expr {
    Const(bool),
    /// The yes/no input has this value.
    Fact {
        input: usize,
        wanted: bool,
    },
    /// The text input is one of `values` (`member`), or none of them.
    Text {
        input: usize,
        values: Vec<String>,
        member: bool,
    },
    /// The text input contains `needle`, or does not.
    Contains {
        input: usize,
        needle: String,
        wanted: bool,
    },
    Compare {
        left: Sum,
        operator: ComparisonOp,
        right: Sum,
    },
    /// The weights of the tests that hold add up to at least `threshold`
    /// (`reached`), or to less.
    Score {
        terms: Vec<(u64, Expr)>,
        threshold: u64,
        reached: bool,
    },
    All(Vec<Expr>),
    Any(Vec<Expr>),
}

impl Expr {
    pub(crate) fn all(parts: Vec<Expr>) -> Expr {
        let mut flat = Vec::new();
        for part in parts {
            match part {
                Expr::Const(true) => {}
                Expr::Const(false) => return Expr::Const(false),
                Expr::All(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        flat.dedup();
        match flat.len() {
            0 => Expr::Const(true),
            1 => flat.swap_remove(0),
            _ => Expr::All(flat),
        }
    }

    pub(crate) fn any(parts: Vec<Expr>) -> Expr {
        let mut flat = Vec::new();
        for part in parts {
            match part {
                Expr::Const(false) => {}
                Expr::Const(true) => return Expr::Const(true),
                Expr::Any(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        flat.dedup();
        match flat.len() {
            0 => Expr::Const(false),
            1 => flat.swap_remove(0),
            _ => Expr::Any(flat),
        }
    }

    /// A fixed sentence for the error a contract raises when this test
    /// fails. It never contains text of the statute.
    pub(crate) fn refusal(&self, inputs: &[Input]) -> &'static str {
        let name = |index: usize| inputs.get(index).map_or("", |i| i.name.as_str());
        match self {
            Expr::Const(_) => "Condition can never be met",
            Expr::Fact { .. } => "Required fact not established",
            Expr::Text { .. } | Expr::Contains { .. } => "Attribute requirement not met",
            Expr::Score { .. } => "Score requirement not met",
            Expr::All(_) => "AND condition not met",
            Expr::Any(_) => "OR condition not met",
            Expr::Compare { left, .. } => match left.as_input().map(name) {
                Some("age") => "Age requirement not met",
                Some("income") => "Income requirement not met",
                Some("current_time") => "Not in the required period",
                _ => "Numeric requirement not met",
            },
        }
    }

    fn nodes(&self) -> usize {
        match self {
            Expr::Score { terms, .. } => 1 + terms.iter().map(|(_, e)| e.nodes()).sum::<usize>(),
            Expr::All(parts) | Expr::Any(parts) => 1 + parts.iter().map(Expr::nodes).sum::<usize>(),
            Expr::Text { values, .. } => 1 + values.len(),
            _ => 1,
        }
    }
}

/// The checks of a statute (or of one condition): all of them must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    pub(crate) inputs: Vec<Input>,
    pub(crate) checks: Vec<Expr>,
}

impl Rule {
    /// The checks as one test.
    pub(crate) fn expr(&self) -> Expr {
        Expr::all(self.checks.clone())
    }

    /// Whether some check reads the current time.
    pub(crate) fn uses_time(&self) -> bool {
        self.inputs.iter().any(|i| i.kind == InputKind::Time)
    }

    /// Declares `age` and `income` in front, for targets whose interface
    /// always had both.
    pub(crate) fn with_age_and_income(mut self) -> Self {
        for (position, name) in ["age", "income"].into_iter().enumerate() {
            if let Some(at) = self.inputs.iter().position(|i| i.name == name) {
                self.move_input(at, position);
            } else {
                let at = self.inputs.len();
                self.inputs.push(number_input(name));
                self.move_input(at, position);
            }
        }
        self
    }

    /// Orders the inputs by name, as the Solidity interface always did.
    pub(crate) fn sorted(mut self) -> Self {
        for position in 0..self.inputs.len() {
            let smallest = (position..self.inputs.len())
                .min_by(|a, b| self.inputs[*a].name.cmp(&self.inputs[*b].name))
                .unwrap_or(position);
            self.move_input(smallest, position);
        }
        self
    }

    fn move_input(&mut self, from: usize, to: usize) {
        let input = self.inputs.remove(from);
        self.inputs.insert(to, input);
        let map = |i: &mut usize| {
            if *i == from {
                *i = to;
            } else if from > to && (to..from).contains(i) {
                *i += 1;
            } else if from < to && (from + 1..=to).contains(i) {
                *i -= 1;
            }
        };
        self.checks.iter_mut().for_each(|c| reindex(c, &map));
    }
}

fn reindex(expr: &mut Expr, map: &impl Fn(&mut usize)) {
    match expr {
        Expr::Const(_) => {}
        Expr::Fact { input, .. } | Expr::Text { input, .. } | Expr::Contains { input, .. } => {
            map(input);
        }
        Expr::Compare { left, right, .. } => {
            for (_, input) in left.terms.iter_mut().chain(&mut right.terms) {
                map(input);
            }
        }
        Expr::Score { terms, .. } => terms.iter_mut().for_each(|(_, e)| reindex(e, map)),
        Expr::All(parts) | Expr::Any(parts) => parts.iter_mut().for_each(|e| reindex(e, map)),
    }
}

fn number_input(name: &str) -> Input {
    Input {
        name: name.to_string(),
        kind: InputKind::Number,
        meaning: match name {
            "age" => "age in completed years".to_string(),
            "income" => "income in whole units of currency".to_string(),
            "residency_months" => "completed months of residence".to_string(),
            other => other.replace('_', " in completed "),
        },
    }
}

/// The most inputs of a generated check. Solidity and the EVM cannot pass
/// more words than the stack reaches; a statute beyond this is split.
pub(crate) const MAX_INPUTS: usize = 12;

/// The most nodes of the generated test (strict evaluation order can repeat
/// an operand).
const MAX_NODES: usize = 4096;

/// The most weighted conditions of a `Composite`: all combinations are
/// compared with the evaluator.
const MAX_WEIGHTED: usize = 12;

/// Lowers the applicability of `statute` for a contract in `target` (its
/// name, for messages).
///
/// # Errors
///
/// [`ChainError::DiscretionaryStatute`]; [`ChainError::UnsupportedCondition`]
/// for what has no translation; [`ChainError::GenerationError`] when two
/// attributes would share an input name.
pub(crate) fn lower(statute: &Statute, target: &str) -> ChainResult<Rule> {
    if statute.discretion_logic.is_some() {
        return Err(ChainError::DiscretionaryStatute(statute.id.clone()));
    }
    let exceptions = || statute.exceptions.iter().map(|e| &e.condition);
    let mut lowering = Lowering::new(target);
    for condition in statute.preconditions.iter().chain(exceptions()) {
        lowering.admit(condition, &statute.id)?;
    }
    let validity = &statute.temporal_validity;
    let mut checks = vec![lowering.dates(validity.effective_date, validity.expiry_date, true)?];
    for condition in &statute.preconditions {
        checks.push(lowering.holds(condition, true)?);
    }
    for condition in exceptions() {
        checks.push(lowering.holds(condition, false)?);
    }
    lowering.finish(checks)
}

/// Lowers one condition on its own.
///
/// # Errors
///
/// As [`lower`].
pub(crate) fn lower_condition(condition: &Condition, target: &str) -> ChainResult<Rule> {
    let mut lowering = Lowering::new(target);
    lowering.admit(condition, "")?;
    let check = lowering.holds(condition, true)?;
    lowering.finish(vec![check])
}

/// The inputs of the conditions, leaving out the conditions that cannot be
/// lowered (for the interfaces of 0.1.6 that cannot report an error; every
/// generator refuses such a condition itself).
pub(crate) fn inputs_of(conditions: &[Condition]) -> Vec<Input> {
    let mut lowering = Lowering::new("Solidity");
    for condition in conditions {
        if lowering.admit(condition, "").is_ok() {
            // An error leaves the inputs found so far in place.
            let _ = lowering.holds(condition, true);
        }
    }
    lowering.inputs
}

struct Lowering<'t> {
    target: &'t str,
    inputs: Vec<Input>,
    /// The source text behind each input name, to detect collisions.
    origins: Vec<String>,
    /// Attribute keys whose presence matters.
    optional: Vec<String>,
}

impl<'t> Lowering<'t> {
    fn new(target: &'t str) -> Self {
        Self {
            target,
            inputs: Vec::new(),
            origins: Vec::new(),
            optional: Vec::new(),
        }
    }

    fn refuse<T>(&self, variant: &str, reason: &str) -> ChainResult<T> {
        Err(ChainError::condition(variant, self.target, reason))
    }

    /// Checks the nesting limit (every later walk recurses) and notes the
    /// attributes whose presence is a fact of its own.
    fn admit(&mut self, condition: &Condition, statute_id: &str) -> ChainResult<()> {
        condition.check_nesting().map_err(|e| {
            ChainError::UnsupportedCondition(format!("statute '{}': {e}", comment(statute_id)))
        })?;
        self.note_optional(condition);
        Ok(())
    }

    fn note_optional(&mut self, condition: &Condition) {
        match condition {
            Condition::HasAttribute { key }
            | Condition::AttributeEquals { key, .. }
            | Condition::SetMembership { attribute: key, .. }
            | Condition::Pattern { attribute: key, .. }
                if !self.optional.contains(key) =>
            {
                self.optional.push(key.clone());
            }
            Condition::And(a, b) | Condition::Or(a, b) => {
                self.note_optional(a);
                self.note_optional(b);
            }
            Condition::Not(inner)
            | Condition::Probabilistic {
                condition: inner, ..
            } => {
                self.note_optional(inner);
            }
            Condition::Composite { conditions, .. } => {
                for (_, inner) in conditions {
                    self.note_optional(inner);
                }
            }
            _ => {}
        }
    }

    fn finish(self, checks: Vec<Expr>) -> ChainResult<Rule> {
        if self.inputs.len() > MAX_INPUTS {
            return Err(ChainError::GenerationError(format!(
                "the conditions read {} facts; a contract takes at most {MAX_INPUTS}",
                self.inputs.len()
            )));
        }
        let mut flat = Vec::new();
        for check in checks {
            match check {
                Expr::All(parts) => flat.extend(parts),
                Expr::Const(true) => {}
                other => flat.push(other),
            }
        }
        if flat.iter().map(Expr::nodes).sum::<usize>() > MAX_NODES {
            return Err(ChainError::GenerationError(format!(
                "the conditions expand to more than {MAX_NODES} tests"
            )));
        }
        Ok(Rule {
            inputs: self.inputs,
            checks: flat,
        })
    }

    /// The index of the input `prefix` + a name made from `text`.
    fn input(
        &mut self,
        prefix: &str,
        text: &str,
        kind: InputKind,
        meaning: String,
    ) -> ChainResult<usize> {
        let plain = !text.is_empty()
            && text.len() <= 48
            && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let name = if plain {
            format!("{prefix}{text}")
        } else {
            let kept: String = text
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .take(24)
                .collect();
            format!("{prefix}{kept}_{}", short_digest(text))
        };
        let origin = format!("{kind:?} {prefix}{text}");
        if let Some(index) = self.inputs.iter().position(|i| i.name == name) {
            if self.origins.get(index) == Some(&origin) {
                return Ok(index);
            }
            return Err(ChainError::GenerationError(format!(
                "two different facts both become the input {name}"
            )));
        }
        self.inputs.push(Input {
            name,
            kind,
            meaning: comment(&meaning),
        });
        self.origins.push(origin);
        Ok(self.inputs.len() - 1)
    }

    /// A number read from an attribute (`age` and `income` are the entity's
    /// own), with the presence test it needs.
    fn attribute_number(&mut self, key: &str) -> ChainResult<(usize, Expr)> {
        let index = if matches!(key, "age" | "income") {
            self.number(key)
        } else {
            self.input(
                "num_",
                key,
                InputKind::Number,
                format!("attribute \"{key}\" as a whole number"),
            )?
        };
        let present = if self.optional.iter().any(|k| k == key) {
            self.presence(key, true)?
        } else {
            Expr::Const(true)
        };
        Ok((index, present))
    }

    /// An input with a fixed name (no text of the statute is in it).
    fn fixed(&mut self, input: Input) -> usize {
        if let Some(index) = self.inputs.iter().position(|i| i.name == input.name) {
            return index;
        }
        self.origins.push(input.name.clone());
        self.inputs.push(input);
        self.inputs.len() - 1
    }

    fn number(&mut self, name: &str) -> usize {
        self.fixed(number_input(name))
    }

    fn time(&mut self) -> usize {
        self.fixed(Input {
            name: "current_time".to_string(),
            kind: InputKind::Time,
            meaning: "the current time in Unix seconds, UTC".to_string(),
        })
    }

    fn presence(&mut self, key: &str, wanted: bool) -> ChainResult<Expr> {
        let input = self.input(
            "has_",
            key,
            InputKind::Fact,
            format!("whether the entity has the attribute \"{key}\""),
        )?;
        Ok(Expr::Fact { input, wanted })
    }

    fn text(&mut self, key: &str) -> ChainResult<usize> {
        self.input(
            "attr_",
            key,
            InputKind::Text,
            format!("value of the attribute \"{key}\""),
        )
    }

    fn compare(&self, input: usize, operator: ComparisonOp, value: u64, wanted: bool) -> Expr {
        Expr::Compare {
            left: Sum::input(input),
            operator: if wanted { operator } else { negate(operator) },
            right: Sum::constant(value),
        }
    }

    /// The test "`condition` evaluates to `wanted`".
    fn holds(&mut self, condition: &Condition, wanted: bool) -> ChainResult<Expr> {
        let (holds, fails) = self.both(condition)?;
        Ok(if wanted { holds } else { fails })
    }

    /// The tests "`condition` evaluates to true" and "... to false".
    /// (Recursive; the nesting was checked by [`Lowering::admit`].)
    fn both(&mut self, condition: &Condition) -> ChainResult<(Expr, Expr)> {
        let (holds, fails) = match condition {
            Condition::Not(inner) => {
                let (holds, fails) = self.both(inner)?;
                (fails, holds)
            }
            // The right operand is read only when the left one has a value
            // and does not decide, as in the evaluator.
            Condition::And(a, b) => {
                let ((a_holds, a_fails), (b_holds, b_fails)) = (self.both(a)?, self.both(b)?);
                (
                    Expr::all(vec![a_holds.clone(), b_holds]),
                    first_or_then(a_fails, a_holds, b_fails),
                )
            }
            Condition::Or(a, b) => {
                let ((a_holds, a_fails), (b_holds, b_fails)) = (self.both(a)?, self.both(b)?);
                (
                    first_or_then(a_holds, a_fails.clone(), b_holds),
                    Expr::all(vec![a_fails, b_fails]),
                )
            }
            Condition::Composite {
                conditions,
                threshold,
            } => self.composite(conditions, *threshold)?,
            Condition::Probabilistic {
                condition: inner,
                probability,
                threshold,
            } => self.probabilistic(inner, *probability, *threshold)?,
            leaf => (self.leaf(leaf, true)?, self.leaf(leaf, false)?),
        };
        if holds.nodes().max(fails.nodes()) > MAX_NODES {
            return Err(ChainError::GenerationError(format!(
                "the conditions expand to more than {MAX_NODES} tests"
            )));
        }
        Ok((holds, fails))
    }

    fn leaf(&mut self, condition: &Condition, wanted: bool) -> ChainResult<Expr> {
        Ok(match condition {
            Condition::Age { operator, value } => {
                let input = self.number("age");
                self.compare(input, *operator, u64::from(*value), wanted)
            }
            Condition::Income { operator, value } => {
                let input = self.number("income");
                self.compare(input, *operator, *value, wanted)
            }
            Condition::ResidencyDuration { operator, months } => {
                let input = self.number("residency_months");
                self.compare(input, *operator, u64::from(*months), wanted)
            }
            Condition::Duration {
                operator,
                value,
                unit,
            } => {
                let input = self.number(match unit {
                    DurationUnit::Days => "duration_days",
                    DurationUnit::Weeks => "duration_weeks",
                    DurationUnit::Months => "duration_months",
                    DurationUnit::Years => "duration_years",
                });
                self.compare(input, *operator, u64::from(*value), wanted)
            }
            Condition::Percentage {
                operator,
                value,
                context,
            } => {
                let input = self.input(
                    "pct_",
                    context,
                    InputKind::Number,
                    format!("percentage of \"{context}\""),
                )?;
                self.compare(input, *operator, u64::from(*value), wanted)
            }
            Condition::HasAttribute { key } => self.presence(key, wanted)?,
            Condition::AttributeEquals { key, value } => {
                let input = self.text(key)?;
                let equal = Expr::Text {
                    input,
                    values: vec![value.clone()],
                    member: wanted,
                };
                // An absent attribute does not equal the value.
                let present = self.presence(key, wanted)?;
                if wanted {
                    Expr::all(vec![present, equal])
                } else {
                    Expr::any(vec![present, equal])
                }
            }
            Condition::SetMembership {
                attribute,
                values,
                negated,
            } => {
                let present = self.presence(attribute, true)?;
                let member = wanted != *negated;
                let mut distinct: Vec<String> = Vec::new();
                for value in values {
                    if !distinct.contains(value) {
                        distinct.push(value.clone());
                    }
                }
                let test = if distinct.is_empty() {
                    Expr::Const(!member)
                } else {
                    Expr::Text {
                        input: self.text(attribute)?,
                        values: distinct,
                        member,
                    }
                };
                Expr::all(vec![present, test])
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            } => {
                legalis_core::pattern::is_match(pattern, "").or_else(|reason| {
                    self.refuse(
                        "Pattern",
                        &format!("the pattern is invalid: {}", comment(&reason)),
                    )
                })?;
                if !legalis_core::pattern::is_literal(pattern) {
                    return self.refuse(
                        "Pattern",
                        "it is a regular expression; only a pattern without metacharacters \
                         (a substring test) can be translated",
                    );
                }
                let present = self.presence(attribute, true)?;
                let test = if pattern.is_empty() {
                    Expr::Const(wanted != *negated)
                } else {
                    Expr::Contains {
                        input: self.text(attribute)?,
                        needle: pattern.clone(),
                        wanted: wanted != *negated,
                    }
                };
                Expr::all(vec![present, test])
            }
            Condition::DateRange { start, end } => self.dates(*start, *end, wanted)?,
            Condition::Geographic {
                region_type,
                region_id,
            } => {
                let kind = match region_type {
                    RegionType::Country => "country",
                    RegionType::State => "state",
                    RegionType::City => "city",
                    RegionType::District => "district",
                    RegionType::PostalCode => "postal_code",
                    RegionType::Custom => "region",
                };
                let input = self.input(
                    &format!("in_{kind}_"),
                    region_id,
                    InputKind::Fact,
                    format!("whether the entity is in the {kind} \"{region_id}\""),
                )?;
                Expr::Fact { input, wanted }
            }
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => {
                let kind = match relationship_type {
                    RelationshipType::ParentChild => "parent_child",
                    RelationshipType::Spouse => "spouse",
                    RelationshipType::Employment => "employment",
                    RelationshipType::Guardian => "guardian",
                    RelationshipType::BusinessOwner => "business_owner",
                    RelationshipType::Contractual => "contractual",
                };
                let input = match target_entity_id {
                    Some(target) => self.input(
                        &format!("rel_{kind}_to_"),
                        target,
                        InputKind::Fact,
                        format!("whether the entity has the relationship {kind} to \"{target}\""),
                    )?,
                    None => self.fixed(Input {
                        name: format!("rel_{kind}"),
                        kind: InputKind::Fact,
                        meaning: format!("whether the entity has any relationship {kind}"),
                    }),
                };
                Expr::Fact { input, wanted }
            }
            Condition::Threshold {
                attributes,
                operator,
                value,
            } => {
                let sum = attributes.iter().try_fold(
                    Linear::number(Ratio::ZERO),
                    |sum, (name, multiplier)| {
                        let term = Linear::variable(name).scale(Ratio::from_f64(*multiplier)?)?;
                        sum.add(term)
                    },
                );
                self.linear("Threshold", sum, *operator, *value, wanted)?
            }
            Condition::Calculation {
                formula,
                operator,
                value,
            } => {
                let sum = number::parse_linear(formula);
                self.linear("Calculation", sum, *operator, *value, wanted)?
            }
            Condition::Fuzzy {
                attribute,
                membership_points,
                ..
            } => {
                let ranges = intervals::fuzzy(condition, membership_points)
                    .or_else(|reason| self.refuse("Fuzzy", &comment(&reason)))?;
                let (input, present) = self.attribute_number(attribute)?;
                Expr::all(vec![present, in_ranges(input, &ranges, wanted, u64::MAX)])
            }
            Condition::Temporal {
                base_value,
                reference_time,
                rate,
                operator,
                target_value,
            } => {
                let ranges = intervals::temporal(
                    *base_value,
                    *reference_time,
                    *rate,
                    *operator,
                    *target_value,
                )
                .or_else(|reason| self.refuse("Temporal", &reason))?;
                let input = self.time();
                in_ranges(input, &ranges, wanted, 253_402_300_799)
            }
            Condition::Custom { .. } => {
                return self.refuse(
                    "Custom",
                    "it is described in words only; state it with checkable conditions",
                );
            }
            Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..)
            | Condition::Composite { .. }
            | Condition::Probabilistic { .. } => self.holds(condition, wanted)?,
        })
    }

    fn probabilistic(
        &mut self,
        inner: &Condition,
        probability: f64,
        threshold: f64,
    ) -> ChainResult<(Expr, Expr)> {
        // The evaluator's answer when the inner condition is known.
        let given = |inner_holds: bool| {
            decide(&Condition::Probabilistic {
                condition: Box::new(known(inner_holds)),
                probability,
                threshold,
            })
        };
        let (Ok(if_true), Ok(if_false)) = (given(true), given(false)) else {
            return self.refuse(
                "Probabilistic",
                "its probability or threshold is not between 0 and 1",
            );
        };
        let (holds, fails) = self.both(inner)?;
        Ok(match (if_true, if_false) {
            (true, false) => (holds, fails),
            (false, true) => (fails, holds),
            (constant, _) => {
                let has_value = if holds.is_negation_of(&fails) {
                    Expr::Const(true)
                } else {
                    Expr::any(vec![holds, fails])
                };
                if constant {
                    (has_value, Expr::Const(false))
                } else {
                    (Expr::Const(false), has_value)
                }
            }
        })
    }

    /// Dates are whole days in UTC. A chain knows no time before 1970, so a
    /// start before that is always past and an end before it always over.
    fn dates(
        &mut self,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
        wanted: bool,
    ) -> ChainResult<Expr> {
        let seconds = |date: NaiveDate, days: i64| {
            date.signed_duration_since(NaiveDate::default())
                .num_days()
                .checked_add(days)
                .and_then(|d| d.checked_mul(86_400))
                .and_then(|s| u64::try_from(s).ok())
        };
        let mut parts = Vec::new();
        if let Some(start) = start {
            parts.push(match seconds(start, 0) {
                None | Some(0) => Expr::Const(wanted),
                Some(at) => {
                    let time = self.time();
                    self.compare(time, ComparisonOp::GreaterOrEqual, at, wanted)
                }
            });
        }
        if let Some(end) = end {
            parts.push(match seconds(end, 1) {
                None | Some(0) => Expr::Const(!wanted),
                Some(after) => {
                    let time = self.time();
                    self.compare(time, ComparisonOp::LessThan, after, wanted)
                }
            });
        }
        Ok(if wanted {
            Expr::all(parts)
        } else {
            Expr::any(parts)
        })
    }

    /// `sum operator value` with the numbers scaled to integers and negative
    /// terms moved to the other side.
    fn linear(
        &mut self,
        variant: &str,
        sum: Result<Linear, String>,
        operator: ComparisonOp,
        value: f64,
        wanted: bool,
    ) -> ChainResult<Expr> {
        let numbers = || -> Result<(Linear, i128), String> {
            let shifted = sum?.add(Linear::number(Ratio::from_f64(value)?.neg()))?;
            let scale = common_scale(
                shifted
                    .terms
                    .values()
                    .copied()
                    .chain(std::iter::once(shifted.constant)),
            )?;
            Ok((shifted, scale))
        };
        let (shifted, scale) =
            numbers().or_else(|reason| self.refuse(variant, &comment(&reason)))?;
        let mut required = Vec::new();
        let (mut left, mut right) = (Sum::default(), Sum::default());
        for (name, coefficient) in &shifted.terms {
            let (input, present) = self.attribute_number(name)?;
            required.push(present);
            if coefficient.is_zero() {
                continue;
            }
            let magnitude = coefficient
                .scaled_magnitude(scale)
                .or_else(|reason| self.refuse(variant, &reason))?;
            let side = if coefficient.is_negative() {
                &mut right
            } else {
                &mut left
            };
            side.terms.push((magnitude, input));
        }
        let constant = shifted
            .constant
            .scaled_magnitude(scale)
            .or_else(|reason| self.refuse(variant, &reason))?;
        if shifted.constant.is_negative() {
            right.constant = constant;
        } else {
            left.constant = constant;
        }
        let operator = if wanted { operator } else { negate(operator) };
        required.push(match (left.as_constant(), right.as_constant()) {
            (Some(a), Some(b)) => Expr::Const(operator.compare_u64(a, b)),
            // An input is written on the left.
            (Some(_), None) => Expr::Compare {
                left: right,
                operator: mirror(operator),
                right: left,
            },
            _ => Expr::Compare {
                left,
                operator,
                right,
            },
        });
        Ok(Expr::all(required))
    }

    fn composite(
        &mut self,
        conditions: &[(f64, Box<Condition>)],
        threshold: f64,
    ) -> ChainResult<(Expr, Expr)> {
        if conditions.len() > MAX_WEIGHTED {
            return self.refuse(
                "Composite",
                &format!("it has more than {MAX_WEIGHTED} weighted conditions"),
            );
        }
        let numbers = || -> Result<(Vec<u64>, Option<u64>), String> {
            let weights: Vec<Ratio> = conditions
                .iter()
                .map(|(w, _)| Ratio::from_f64(*w))
                .collect::<Result<_, _>>()?;
            let limit = Ratio::from_f64(threshold)?;
            let scale = common_scale(weights.iter().copied().chain(std::iter::once(limit)))?;
            let weights = weights
                .into_iter()
                .map(|w| w.scaled_magnitude(scale))
                .collect::<Result<_, _>>()?;
            let limit = if limit.is_negative() {
                None
            } else {
                Some(limit.scaled_magnitude(scale)?)
            };
            Ok((weights, limit))
        };
        // The evaluator settles which parameters are valid.
        let combination = |mask: usize| Condition::Composite {
            conditions: conditions
                .iter()
                .enumerate()
                .map(|(i, (w, _))| (*w, Box::new(known(mask >> i & 1 == 1))))
                .collect(),
            threshold,
        };
        if let Err(reason) = decide(&combination(0)) {
            return self.refuse("Composite", &comment(&reason));
        }
        let (weights, limit) =
            numbers().or_else(|reason| self.refuse("Composite", &comment(&reason)))?;
        let limit = limit.unwrap_or(0);
        // The integers must agree with the evaluator on every combination.
        for mask in 0..1_usize << conditions.len() {
            let score: u64 = weights
                .iter()
                .enumerate()
                .filter(|(i, _)| mask >> i & 1 == 1)
                .map(|(_, w)| *w)
                .sum();
            if decide(&combination(mask)) != Ok(score >= limit) {
                return self.refuse(
                    "Composite",
                    "its weights and threshold differ by less than the evaluator can tell",
                );
            }
        }
        let mut parts = Vec::new();
        let mut terms = Vec::new();
        for (weight, (_, condition)) in weights.into_iter().zip(conditions) {
            // Every condition must have a value.
            let (holds, fails) = self.both(condition)?;
            if !holds.is_negation_of(&fails) {
                parts.push(Expr::any(vec![holds.clone(), fails]));
            }
            terms.push((weight, holds));
        }
        let total: u64 = terms.iter().map(|(w, _)| *w).sum();
        let score = |reached: bool| {
            if limit == 0 || total < limit {
                Expr::Const(reached == (limit == 0))
            } else {
                Expr::Score {
                    terms: terms.clone(),
                    threshold: limit,
                    reached,
                }
            }
        };
        let with_values = |test: Expr| {
            let mut all = parts.clone();
            all.push(test);
            Expr::all(all)
        };
        Ok((with_values(score(true)), with_values(score(false))))
    }
}

/// `first`, or else (`first` has a value but fails: `otherwise`) `then`.
fn first_or_then(first: Expr, otherwise: Expr, then: Expr) -> Expr {
    let rest = if first.is_negation_of(&otherwise) {
        then
    } else {
        Expr::all(vec![otherwise, then])
    };
    Expr::any(vec![first, rest])
}

impl Expr {
    /// Whether `other` is the exact complement of `self`, so that one of
    /// them always holds.
    fn is_negation_of(&self, other: &Expr) -> bool {
        match (self, other) {
            (Expr::Const(a), Expr::Const(b)) => a != b,
            (
                Expr::Fact {
                    input: a,
                    wanted: x,
                },
                Expr::Fact {
                    input: b,
                    wanted: y,
                },
            ) => a == b && x != y,
            (
                Expr::Text {
                    input: a,
                    values: v,
                    member: x,
                },
                Expr::Text {
                    input: b,
                    values: w,
                    member: y,
                },
            ) => a == b && v == w && x != y,
            (
                Expr::Contains {
                    input: a,
                    needle: v,
                    wanted: x,
                },
                Expr::Contains {
                    input: b,
                    needle: w,
                    wanted: y,
                },
            ) => a == b && v == w && x != y,
            (
                Expr::Compare {
                    left: a,
                    operator: x,
                    right: v,
                },
                Expr::Compare {
                    left: b,
                    operator: y,
                    right: w,
                },
            ) => a == b && v == w && negate(*x) == *y,
            (
                Expr::Score {
                    terms: a,
                    threshold: v,
                    reached: x,
                },
                Expr::Score {
                    terms: b,
                    threshold: w,
                    reached: y,
                },
            ) => a == b && v == w && x != y,
            (Expr::All(a), Expr::Any(b)) | (Expr::Any(a), Expr::All(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.is_negation_of(y))
            }
            _ => false,
        }
    }
}

/// A condition whose value is known without facts. (`NOT` of a missing
/// attribute is true: the evaluator reads `HasAttribute` as absent.)
fn known(value: bool) -> Condition {
    let absent = Condition::HasAttribute { key: String::new() };
    if value {
        Condition::Not(Box::new(absent))
    } else {
        absent
    }
}

/// The evaluator's answer for a condition that reads no facts.
fn decide(condition: &Condition) -> Result<bool, String> {
    condition
        .evaluate(&legalis_core::AttributeBasedContext::new(
            std::collections::HashMap::new(),
        ))
        .map_err(|e| e.to_string())
}

fn in_ranges(input: usize, ranges: &Ranges, wanted: bool, last: u64) -> Expr {
    let bound = |operator, value| Expr::Compare {
        left: Sum::input(input),
        operator,
        right: Sum::constant(value),
    };
    let ranges = if wanted { &ranges.holds } else { &ranges.fails };
    Expr::any(
        ranges
            .iter()
            .map(|(lo, hi)| {
                let mut parts = Vec::new();
                if lo == hi {
                    return bound(ComparisonOp::Equal, *lo);
                }
                if *lo > 0 {
                    parts.push(bound(ComparisonOp::GreaterOrEqual, *lo));
                }
                if *hi < last {
                    parts.push(bound(ComparisonOp::LessOrEqual, *hi));
                }
                Expr::all(parts)
            })
            .collect(),
    )
}

pub(crate) fn negate(operator: ComparisonOp) -> ComparisonOp {
    match operator {
        ComparisonOp::Equal => ComparisonOp::NotEqual,
        ComparisonOp::NotEqual => ComparisonOp::Equal,
        ComparisonOp::GreaterThan => ComparisonOp::LessOrEqual,
        ComparisonOp::GreaterOrEqual => ComparisonOp::LessThan,
        ComparisonOp::LessThan => ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessOrEqual => ComparisonOp::GreaterThan,
    }
}

/// The operator with its sides exchanged.
fn mirror(operator: ComparisonOp) -> ComparisonOp {
    match operator {
        ComparisonOp::Equal => ComparisonOp::Equal,
        ComparisonOp::NotEqual => ComparisonOp::NotEqual,
        ComparisonOp::GreaterThan => ComparisonOp::LessThan,
        ComparisonOp::GreaterOrEqual => ComparisonOp::LessOrEqual,
        ComparisonOp::LessThan => ComparisonOp::GreaterThan,
        ComparisonOp::LessOrEqual => ComparisonOp::GreaterOrEqual,
    }
}
