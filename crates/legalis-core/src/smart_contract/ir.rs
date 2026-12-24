//! The decision logic of a statute as a Boolean expression over contract
//! inputs, shared by every target.

use super::CompilationError;
use crate::{ComparisonOp, Condition, Statute};
use chrono::NaiveDate;

/// The most flags a contract takes (they travel as one 64-bit mask in the
/// WebAssembly, ink! and Solana targets).
pub const MAX_CONTRACT_FLAGS: usize = 64;

/// Deepest condition nesting that is compiled.
const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// A yes/no fact about the entity that the caller of a contract supplies,
/// one per distinct attribute condition of the statute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractFlag {
    /// The entity has the attribute (`Condition::HasAttribute`).
    HasAttribute(String),
    /// The attribute has exactly this value (`Condition::AttributeEquals`).
    AttributeEquals {
        /// Attribute name.
        key: String,
        /// Expected value.
        value: String,
    },
}

impl ContractFlag {
    /// A one-line description, e.g. `has attribute "citizen"`.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::HasAttribute(key) => format!("has attribute {key:?}"),
            Self::AttributeEquals { key, value } => format!("attribute {key:?} equals {value:?}"),
        }
    }
}

/// The inputs of a compiled contract, in addition to `age` (u32 range) and
/// `income` (u64 range): the current day as days since 1970-01-01, and
/// `flags[i]` = [`ContractInputs::flags`]`[i]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContractInputs {
    /// Meaning of each flag, by index.
    pub flags: Vec<ContractFlag>,
    /// Whether the contract reads the current day (a `DateRange`
    /// condition or a period of validity). Callers always pass it; it is
    /// ignored when this is false.
    pub uses_current_day: bool,
}

/// Boolean expression over the inputs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Const(bool),
    Age(ComparisonOp, u32),
    Income(ComparisonOp, u64),
    Day(ComparisonOp, u32),
    Flag(usize),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
}

/// A statute lowered for contract targets.
#[derive(Debug, Clone)]
pub(crate) struct Lowered {
    pub(crate) expr: Expr,
    pub(crate) inputs: ContractInputs,
}

fn and(a: Expr, b: Expr) -> Expr {
    match (a, b) {
        (Expr::Const(true), e) | (e, Expr::Const(true)) => e,
        (a, b) => Expr::And(Box::new(a), Box::new(b)),
    }
}

fn or(a: Expr, b: Expr) -> Expr {
    match (a, b) {
        (Expr::Const(false), e) | (e, Expr::Const(false)) => e,
        (a, b) => Expr::Or(Box::new(a), Box::new(b)),
    }
}

/// Days since 1970-01-01 as a u32.
fn epoch_day(date: NaiveDate) -> Result<u32, CompilationError> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)
        .ok_or_else(|| CompilationError::InvalidStructure("epoch date".to_string()))?;
    u32::try_from((date - epoch).num_days()).map_err(|_| {
        CompilationError::UnsupportedCondition(format!(
            "date {date} is before 1970-01-01 (contracts count days since then)"
        ))
    })
}

struct Lowering {
    inputs: ContractInputs,
}

impl Lowering {
    fn flag(&mut self, flag: ContractFlag) -> Result<Expr, CompilationError> {
        if let Some(i) = self.inputs.flags.iter().position(|f| *f == flag) {
            return Ok(Expr::Flag(i));
        }
        if self.inputs.flags.len() == MAX_CONTRACT_FLAGS {
            return Err(CompilationError::PlatformLimitation(format!(
                "more than {MAX_CONTRACT_FLAGS} distinct attribute conditions"
            )));
        }
        self.inputs.flags.push(flag);
        Ok(Expr::Flag(self.inputs.flags.len() - 1))
    }

    fn date_range(
        &mut self,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) -> Result<Expr, CompilationError> {
        self.inputs.uses_current_day = true;
        let mut e = Expr::Const(true);
        if let Some(s) = start {
            e = and(e, Expr::Day(ComparisonOp::GreaterOrEqual, epoch_day(s)?));
        }
        if let Some(t) = end {
            e = and(e, Expr::Day(ComparisonOp::LessOrEqual, epoch_day(t)?));
        }
        Ok(e)
    }

    fn condition(&mut self, c: &Condition, depth: usize) -> Result<Expr, CompilationError> {
        if depth > MAX_DEPTH {
            return Err(CompilationError::InvalidStructure(format!(
                "condition nesting deeper than {MAX_DEPTH}"
            )));
        }
        Ok(match c {
            Condition::Age { operator, value } => Expr::Age(*operator, *value),
            Condition::Income { operator, value } => Expr::Income(*operator, *value),
            Condition::HasAttribute { key } => {
                self.flag(ContractFlag::HasAttribute(key.clone()))?
            }
            Condition::AttributeEquals { key, value } => {
                self.flag(ContractFlag::AttributeEquals {
                    key: key.clone(),
                    value: value.clone(),
                })?
            }
            Condition::DateRange { start, end } => self.date_range(*start, *end)?,
            Condition::And(a, b) => Expr::And(
                Box::new(self.condition(a, depth + 1)?),
                Box::new(self.condition(b, depth + 1)?),
            ),
            Condition::Or(a, b) => Expr::Or(
                Box::new(self.condition(a, depth + 1)?),
                Box::new(self.condition(b, depth + 1)?),
            ),
            Condition::Not(a) => Expr::Not(Box::new(self.condition(a, depth + 1)?)),
            other => {
                return Err(CompilationError::UnsupportedCondition(format!(
                    "{} conditions have no contract encoding (supported: Age, Income, \
                     HasAttribute, AttributeEquals, DateRange, And, Or, Not)",
                    super::condition_kind(other)
                )));
            }
        })
    }
}

/// Lowers the applicability of `statute` (the definition of
/// [`crate::applicability::assess`]): in the period of validity, every
/// precondition true, every exception false.
pub(crate) fn lower(statute: &Statute) -> Result<Lowered, CompilationError> {
    let mut l = Lowering {
        inputs: ContractInputs::default(),
    };
    let mut expr = Expr::Const(true);
    let v = &statute.temporal_validity;
    if v.effective_date.is_some() || v.expiry_date.is_some() {
        expr = and(expr, l.date_range(v.effective_date, v.expiry_date)?);
    }
    for p in &statute.preconditions {
        let e = l.condition(p, 0)?;
        expr = and(expr, e);
    }
    let mut any_exception = Expr::Const(false);
    for e in &statute.exceptions {
        let lowered = l.condition(&e.condition, 0)?;
        any_exception = or(any_exception, lowered);
    }
    if any_exception != Expr::Const(false) {
        expr = and(expr, Expr::Not(Box::new(any_exception)));
    }
    Ok(Lowered {
        expr,
        inputs: l.inputs,
    })
}
