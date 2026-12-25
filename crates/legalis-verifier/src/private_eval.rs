//! The one translation of a statute's applicability into a Boolean program
//! over numeric comparisons, shared by the private evaluators
//! ([`crate::multiparty`] on secret shares, [`crate::homomorphic`] on
//! Paillier ciphertexts).
//!
//! The program follows legalis-core's `applicability::assess`: the statute
//! applies when it is in force on the given date, every precondition holds
//! and no exception holds. Its leaves are comparisons of the subject's age
//! (`Condition::Age`) or income (`Condition::Income`) with a constant;
//! `And`, `Or` and `Not` combine them. Every other condition kind needs
//! facts that a private evaluator cannot compare (strings, dates, regions,
//! formulas, weights) and is refused with [`VerifierError::Unsupported`],
//! never guessed.

use chrono::NaiveDate;
use legalis_core::{ComparisonOp, Condition, MAX_CONDITION_DEPTH, Statute};

use crate::error::VerifierError;

/// The most comparisons one program may contain.
pub(crate) const MAX_LEAVES: usize = 1024;

/// The numeric fact a comparison reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Attribute {
    /// The subject's age in years (`Condition::Age`).
    Age,
    /// The subject's income (`Condition::Income`).
    Income,
}

impl Attribute {
    /// The fact's name (the attribute key legalis-core's contexts read).
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Age => "age",
            Self::Income => "income",
        }
    }

    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Age => 1,
            Self::Income => 2,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Age),
            2 => Some(Self::Income),
            _ => None,
        }
    }
}

/// `fact op value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Comparison {
    pub(crate) attribute: Attribute,
    pub(crate) op: ComparisonOp,
    pub(crate) value: u64,
}

pub(crate) fn op_code(op: ComparisonOp) -> u8 {
    match op {
        ComparisonOp::Equal => 1,
        ComparisonOp::NotEqual => 2,
        ComparisonOp::LessThan => 3,
        ComparisonOp::LessOrEqual => 4,
        ComparisonOp::GreaterThan => 5,
        ComparisonOp::GreaterOrEqual => 6,
    }
}

pub(crate) fn op_from_code(code: u8) -> Option<ComparisonOp> {
    Some(match code {
        1 => ComparisonOp::Equal,
        2 => ComparisonOp::NotEqual,
        3 => ComparisonOp::LessThan,
        4 => ComparisonOp::LessOrEqual,
        5 => ComparisonOp::GreaterThan,
        6 => ComparisonOp::GreaterOrEqual,
        _ => return None,
    })
}

/// One step of a postfix program over a stack of truth values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Push the value of comparison `i`.
    Leaf(usize),
    /// Push a constant.
    Const(bool),
    /// Pop two, push their conjunction.
    And,
    /// Pop two, push their disjunction.
    Or,
    /// Pop one, push its negation.
    Not,
}

/// A compiled applicability program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Program {
    pub(crate) leaves: Vec<Comparison>,
    pub(crate) steps: Vec<Step>,
}

/// The name of a condition kind, for error messages.
fn kind_name(condition: &Condition) -> &'static str {
    match condition {
        Condition::Age { .. } => "Age",
        Condition::Income { .. } => "Income",
        Condition::HasAttribute { .. } => "HasAttribute",
        Condition::AttributeEquals { .. } => "AttributeEquals",
        Condition::DateRange { .. } => "DateRange",
        Condition::Geographic { .. } => "Geographic",
        Condition::EntityRelationship { .. } => "EntityRelationship",
        Condition::ResidencyDuration { .. } => "ResidencyDuration",
        Condition::Duration { .. } => "Duration",
        Condition::Percentage { .. } => "Percentage",
        Condition::SetMembership { .. } => "SetMembership",
        Condition::Pattern { .. } => "Pattern",
        Condition::Calculation { .. } => "Calculation",
        Condition::Composite { .. } => "Composite",
        Condition::Threshold { .. } => "Threshold",
        Condition::Fuzzy { .. } => "Fuzzy",
        Condition::Probabilistic { .. } => "Probabilistic",
        Condition::Temporal { .. } => "Temporal",
        Condition::And(..) => "And",
        Condition::Or(..) => "Or",
        Condition::Not(..) => "Not",
        Condition::Custom { .. } => "Custom",
    }
}

impl Program {
    fn push_leaf(&mut self, comparison: Comparison) -> Result<(), VerifierError> {
        if self.leaves.len() >= MAX_LEAVES {
            return Err(VerifierError::invalid_input(format!(
                "more than {MAX_LEAVES} comparisons"
            )));
        }
        self.steps.push(Step::Leaf(self.leaves.len()));
        self.leaves.push(comparison);
        Ok(())
    }

    /// Appends the postfix form of `condition` (explicit stack, no
    /// recursion).
    fn push_condition(&mut self, condition: &Condition) -> Result<(), VerifierError> {
        if condition.exceeds_nesting(MAX_CONDITION_DEPTH) {
            return Err(VerifierError::invalid_input(format!(
                "condition nested deeper than {MAX_CONDITION_DEPTH} levels"
            )));
        }
        enum Work<'a> {
            Visit(&'a Condition),
            Emit(Step),
        }
        let mut work = vec![Work::Visit(condition)];
        while let Some(item) = work.pop() {
            match item {
                Work::Emit(step) => self.steps.push(step),
                Work::Visit(node) => match node {
                    Condition::Age { operator, value } => self.push_leaf(Comparison {
                        attribute: Attribute::Age,
                        op: *operator,
                        value: u64::from(*value),
                    })?,
                    Condition::Income { operator, value } => self.push_leaf(Comparison {
                        attribute: Attribute::Income,
                        op: *operator,
                        value: *value,
                    })?,
                    Condition::And(left, right) | Condition::Or(left, right) => {
                        let step = if matches!(node, Condition::And(..)) {
                            Step::And
                        } else {
                            Step::Or
                        };
                        work.push(Work::Emit(step));
                        work.push(Work::Visit(right));
                        work.push(Work::Visit(left));
                    }
                    Condition::Not(inner) => {
                        work.push(Work::Emit(Step::Not));
                        work.push(Work::Visit(inner));
                    }
                    other => {
                        return Err(VerifierError::unsupported(format!(
                            "a {} condition cannot be evaluated on private inputs \
                             (only Age and Income comparisons with And, Or and Not)",
                            kind_name(other)
                        )));
                    }
                },
            }
        }
        Ok(())
    }

    /// Runs the program with `leaf` giving the value of each comparison and
    /// `and` / `or` / `not` / `constant` combining values of type `T`.
    pub(crate) fn fold<T: Clone>(
        &self,
        mut leaf: impl FnMut(usize) -> Result<T, VerifierError>,
        mut constant: impl FnMut(bool) -> Result<T, VerifierError>,
        mut and: impl FnMut(T, T) -> Result<T, VerifierError>,
        mut or: impl FnMut(T, T) -> Result<T, VerifierError>,
        mut not: impl FnMut(T) -> Result<T, VerifierError>,
    ) -> Result<T, VerifierError> {
        let malformed = || VerifierError::invalid_input("malformed private-evaluation program");
        let mut stack: Vec<T> = Vec::new();
        for step in &self.steps {
            let value = match *step {
                Step::Leaf(i) => {
                    if i >= self.leaves.len() {
                        return Err(malformed());
                    }
                    leaf(i)?
                }
                Step::Const(b) => constant(b)?,
                Step::And | Step::Or => {
                    let right = stack.pop().ok_or_else(malformed)?;
                    let left = stack.pop().ok_or_else(malformed)?;
                    if *step == Step::And {
                        and(left, right)?
                    } else {
                        or(left, right)?
                    }
                }
                Step::Not => not(stack.pop().ok_or_else(malformed)?)?,
            };
            stack.push(value);
        }
        let result = stack.pop().ok_or_else(malformed)?;
        if stack.is_empty() {
            Ok(result)
        } else {
            Err(malformed())
        }
    }

    /// Evaluates the program on plain truth values of its comparisons.
    pub(crate) fn evaluate(&self, values: &[bool]) -> Result<bool, VerifierError> {
        self.fold(
            |i| {
                values
                    .get(i)
                    .copied()
                    .ok_or_else(|| VerifierError::invalid_input("missing comparison value"))
            },
            Ok,
            |a, b| Ok(a && b),
            |a, b| Ok(a || b),
            |a| Ok(!a),
        )
    }
}

/// Compiles the applicability of `statute` on `as_of` (see the
/// [module documentation](self)).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when the statute has a period of
/// validity and `as_of` is `None` (whether it is in force is then
/// undetermined), or a condition is nested beyond the limit;
/// [`VerifierError::Unsupported`] for a condition kind other than Age,
/// Income, And, Or and Not.
pub(crate) fn compile(
    statute: &Statute,
    as_of: Option<NaiveDate>,
) -> Result<Program, VerifierError> {
    let mut program = Program {
        leaves: Vec::new(),
        steps: Vec::new(),
    };
    let validity = &statute.temporal_validity;
    if validity.effective_date.is_some() || validity.expiry_date.is_some() {
        let date = as_of.ok_or_else(|| {
            VerifierError::invalid_input(format!(
                "statute {} has a period of validity and no evaluation date was given",
                statute.id
            ))
        })?;
        if !validity.is_active(date) {
            program.steps.push(Step::Const(false));
            return Ok(program);
        }
    }
    let mut parts = 0usize;
    for condition in &statute.preconditions {
        program.push_condition(condition)?;
        parts += 1;
        if parts > 1 {
            program.steps.push(Step::And);
        }
    }
    for exception in &statute.exceptions {
        program.push_condition(&exception.condition)?;
        program.steps.push(Step::Not);
        parts += 1;
        if parts > 1 {
            program.steps.push(Step::And);
        }
    }
    if parts == 0 {
        program.steps.push(Step::Const(true));
    }
    Ok(program)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use legalis_core::applicability::assess;
    use legalis_core::{AttributeBasedContext, Effect, EffectType, StatuteException};
    use std::collections::HashMap;

    /// Whether `fact op value` holds (the plain-text meaning of a comparison).
    fn holds(fact: u64, op: ComparisonOp, value: u64) -> bool {
        match op {
            ComparisonOp::Equal => fact == value,
            ComparisonOp::NotEqual => fact != value,
            ComparisonOp::LessThan => fact < value,
            ComparisonOp::LessOrEqual => fact <= value,
            ComparisonOp::GreaterThan => fact > value,
            ComparisonOp::GreaterOrEqual => fact >= value,
        }
    }

    /// The statutes the private evaluators are checked on: every operator
    /// on both facts, connectives, exceptions and a period of validity.
    pub(crate) fn corpus() -> Vec<Statute> {
        use ComparisonOp::*;
        let base = |id: &str| Statute::new(id, id, Effect::new(EffectType::Grant, "benefit"));
        let mut out = Vec::new();
        for op in [
            Equal,
            NotEqual,
            LessThan,
            LessOrEqual,
            GreaterThan,
            GreaterOrEqual,
        ] {
            out.push(base(&format!("age-{op:?}")).with_precondition(Condition::age(op, 18)));
            out.push(
                base(&format!("income-{op:?}")).with_precondition(Condition::income(op, 30_000)),
            );
        }
        out.push(
            base("both")
                .with_precondition(Condition::age(GreaterOrEqual, 65))
                .with_precondition(Condition::income(LessThan, 30_000)),
        );
        out.push(base("or-not").with_precondition(Condition::Or(
            Box::new(Condition::age(LessThan, 18)),
            Box::new(Condition::Not(Box::new(Condition::income(
                GreaterOrEqual,
                50_000,
            )))),
        )));
        let mut with_exception =
            base("exception").with_precondition(Condition::age(GreaterOrEqual, 18));
        with_exception.exceptions.push(StatuteException {
            id: "rich".to_string(),
            description: "high income".to_string(),
            condition: Condition::income(GreaterThan, 100_000),
        });
        out.push(with_exception);
        out.push(base("unconditional"));
        out
    }

    /// The facts the evaluators are checked on: each operator's boundary.
    pub(crate) fn fact_grid() -> Vec<(u32, u64)> {
        let mut out = Vec::new();
        for age in [0, 17, 18, 19, 64, 65, 66] {
            for income in [0, 29_999, 30_000, 30_001, 49_999, 50_000, 100_000, 100_001] {
                out.push((age, income));
            }
        }
        out
    }

    /// legalis-core's answer: the independent oracle.
    pub(crate) fn oracle(statute: &Statute, age: u32, income: u64) -> Option<bool> {
        let context = AttributeBasedContext::new(HashMap::from([
            ("age".to_string(), age.to_string()),
            ("income".to_string(), income.to_string()),
        ]));
        let answer = assess(statute, &context);
        if answer.is_undetermined() {
            None
        } else {
            Some(answer.applies())
        }
    }

    #[test]
    fn compiled_programs_agree_with_assess() -> Result<(), VerifierError> {
        for statute in corpus() {
            let program = compile(&statute, None)?;
            for (age, income) in fact_grid() {
                let values: Vec<bool> = program
                    .leaves
                    .iter()
                    .map(|c| {
                        let fact = match c.attribute {
                            Attribute::Age => u64::from(age),
                            Attribute::Income => income,
                        };
                        holds(fact, c.op, c.value)
                    })
                    .collect();
                assert_eq!(
                    Some(program.evaluate(&values)?),
                    oracle(&statute, age, income),
                    "{} at age {age}, income {income}",
                    statute.id
                );
            }
        }
        Ok(())
    }

    #[test]
    fn unsupported_kinds_and_undated_validity_are_refused() {
        let statute = Statute::new("s", "s", Effect::new(EffectType::Grant, "x"))
            .with_precondition(Condition::has_attribute("citizen"));
        assert!(compile(&statute, None).is_err_and(|e| e.is_unsupported()));
        let mut dated = Statute::new("d", "d", Effect::new(EffectType::Grant, "x"));
        dated.temporal_validity.effective_date = NaiveDate::from_ymd_opt(2030, 1, 1);
        assert!(compile(&dated, None).is_err());
        let before = NaiveDate::from_ymd_opt(2029, 1, 1);
        assert_eq!(
            compile(&dated, before).map(|p| p.steps),
            Ok(vec![Step::Const(false)])
        );
    }

    #[test]
    fn deep_conditions_are_refused_without_overflow() {
        let mut condition = Condition::age(ComparisonOp::GreaterOrEqual, 1);
        for _ in 0..(MAX_CONDITION_DEPTH + 5) {
            condition = Condition::Not(Box::new(condition));
        }
        let statute = Statute::new("deep", "d", Effect::new(EffectType::Grant, "x"))
            .with_precondition(condition);
        assert!(compile(&statute, None).is_err());
    }
}
