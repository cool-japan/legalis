//! The one translation of conditions into logic, shared by every exporter.
//!
//! # Semantics
//!
//! [`Condition::evaluate`] has three outcomes: `Ok(true)`, `Ok(false)` and
//! an error (a missing fact, a `Custom` condition). Every condition `c` is
//! translated into two formulas, `T(c)` ("evaluates to `Ok(true)`") and
//! `F(c)` ("evaluates to `Ok(false)`"); where neither holds the engine
//! reports an error. Connectives follow the engine's left-to-right
//! short-circuit evaluation:
//!
//! - `T(a AND b) = T(a) & T(b)`, `F(a AND b) = F(a) | (T(a) & F(b))`
//! - `T(a OR b) = T(a) | (F(a) & T(b))`, `F(a OR b) = F(a) & F(b)`
//! - `T(NOT a) = F(a)`, `F(NOT a) = T(a)`
//!
//! A statute *applies* (as [`crate::applicability::assess`] decides) when it
//! is in force on the current day, `T` holds for every precondition and `F`
//! for every exception.
//!
//! # The facts
//!
//! The model follows the [`crate::EvaluationContext`] trait: every method
//! of the trait is an independent fact. Numeric facts (age, income,
//! residency months, durations, percentages, the current day, formula
//! values) are always present in the model: a context that lacks one only
//! makes the engine report an error, and adding the fact never turns an
//! `Ok(true)` into anything else, so satisfiability of "applies" is the
//! same. Text attributes may be absent (`HasAttribute` observes that) and a
//! numeric reading of an attribute (`Threshold`, `Fuzzy`) is defined only
//! when the attribute parses as a finite number.
//!
//! The current day is counted in days from 0001-01-01 (day 1, proleptic
//! Gregorian calendar, as `chrono::Datelike::num_days_from_ce`).
//!
//! `f64` constants are taken as the shortest decimal that converts back to
//! the same `f64` (what the literal in the statute stood for) and `f64`
//! arithmetic as exact real arithmetic; at a boundary the engine's rounding
//! can differ from the exact result. The tolerance of
//! [`crate::numeric::approx_eq`] is encoded exactly for constants of
//! magnitude below 5e14; a real comparison with a larger constant is
//! opaque, because the engine compares integers exactly but other values
//! with a relative tolerance there, and integrality is not linear
//! arithmetic.
//!
//! # What a target cannot say
//!
//! A condition that a target language cannot express (real arithmetic in
//! Lean, Coq, Alloy and TLA+; the exponential of `Temporal` everywhere) or
//! that the engine itself never decides (`Custom`) becomes an *opaque*
//! fact: two declared, uninterpreted predicates `decided(key)` and
//! `holds(key)`, keyed by the condition's full `Debug` text so that
//! different conditions never share them, with `T = decided & holds` and
//! `F = decided & !holds`. The exporters' `try_` methods refuse opaque
//! facts where their target promises exactness.

use crate::money::Decimal;
use crate::{ComparisonOp, Condition, DurationUnit, Statute};
use chrono::{Datelike, NaiveDate};
use std::collections::{BTreeMap, BTreeSet};

/// The engine's nesting limit (`Condition::evaluate` fails deeper).
const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// More weighted conditions than this in a `Composite` make it opaque (the
/// exact translation enumerates every subset).
pub(crate) const MAX_COMPOSITE: usize = 12;

/// The most formula nodes the translation of one condition may have.
///
/// `T` and `F` of a connective copy both formulas of their operands, so
/// alternating nests (`NOT (a AND NOT (b AND ...))`) grow exponentially
/// with depth; a condition past the budget becomes opaque instead.
pub(crate) const MAX_NODES: usize = 50_000;

const TOO_LARGE: &str =
    "a translation larger than the formula-size budget (deeply alternating nesting)";

/// The number of nodes of `f`, counting at most to `cap + 1`.
pub(crate) fn size(f: &F, cap: usize) -> usize {
    fn go(f: &F, cap: usize, n: &mut usize) {
        if *n > cap {
            return;
        }
        *n += 1;
        match f {
            F::And(v) | F::Or(v) => v.iter().for_each(|x| go(x, cap, n)),
            F::Not(x) => go(x, cap, n),
            _ => {}
        }
    }
    let mut n = 0;
    go(f, cap, &mut n);
    n
}

/// Why an export was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormalExportError {
    /// The target cannot express a condition exactly.
    #[error("cannot export condition {condition}: {reason}")]
    Unsupported {
        /// The condition, as displayed.
        condition: String,
        /// Why.
        reason: String,
    },
    /// Two statute ids map to the same identifier in the target language.
    #[error("statute ids {first:?} and {second:?} both become the identifier {identifier}")]
    DuplicateIdentifier {
        /// The first id.
        first: String,
        /// The second id.
        second: String,
        /// The identifier both map to.
        identifier: String,
    },
    /// Text the target language cannot write in a literal.
    #[error("cannot write {0:?} as a literal of the target language")]
    Unrepresentable(String),
}

/// A numeric fact (an integer in every target).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum IntFact {
    Age,
    Income,
    Residency,
    Duration(DurationUnit),
    Percent(String),
    /// Days from 0001-01-01 (day 1).
    Today,
}

impl IntFact {
    /// The values the fact can take: `get_age` returns a `u32`, ...
    pub(crate) fn range(&self) -> (i128, i128) {
        match self {
            Self::Income => (0, i128::from(u64::MAX)),
            Self::Today => (
                i128::from(NaiveDate::MIN.num_days_from_ce()),
                i128::from(NaiveDate::MAX.num_days_from_ce()),
            ),
            _ => (0, i128::from(u32::MAX)),
        }
    }

    /// A description for comments.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Age => "age".into(),
            Self::Income => "income".into(),
            Self::Residency => "residency in months".into(),
            Self::Duration(u) => format!("duration in {u:?}"),
            Self::Percent(c) => format!("percentage for {c:?}"),
            Self::Today => "current day (days from 0001-01-01, day 1)".into(),
        }
    }
}

/// A Boolean fact.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum BoolFact {
    /// The attribute is present.
    Has(String),
    /// `check_geographic(type, id)`; the type as `Debug` prints it.
    Region(String, String),
    /// `check_relationship(type, target)`.
    Related(String, Option<String>),
    /// The attribute is present and parses as a finite `f64`.
    IsNum(String),
    /// Opaque condition: the engine decides it.
    Decided(String),
    /// Opaque condition: it holds (meaningful when decided).
    Holds(String),
}

/// A real-valued fact (SMT-LIB only).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum RealFact {
    /// The numeric reading of an attribute.
    Num(String),
    /// `evaluate_formula(formula)`.
    Formula(String),
    /// A weighted sum of numeric attribute readings (a `Threshold` total),
    /// declared as its own constant so that every comparison constrains a
    /// single quantity.
    Sum(Vec<(Decimal, String)>),
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cmp {
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
}

impl From<&ComparisonOp> for Cmp {
    fn from(op: &ComparisonOp) -> Self {
        match op {
            ComparisonOp::Equal => Self::Eq,
            ComparisonOp::NotEqual => Self::Ne,
            ComparisonOp::LessThan => Self::Lt,
            ComparisonOp::LessOrEqual => Self::Le,
            ComparisonOp::GreaterThan => Self::Gt,
            ComparisonOp::GreaterOrEqual => Self::Ge,
        }
    }
}

/// `sum(coefficient * fact) + constant`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Linear {
    pub(crate) terms: Vec<(Decimal, RealFact)>,
    pub(crate) constant: Decimal,
}

impl Linear {
    fn fact(fact: RealFact) -> Self {
        Self {
            terms: vec![(Decimal::ONE, fact)],
            constant: Decimal::ZERO,
        }
    }

    fn plus_const(&self, c: Decimal) -> Option<Self> {
        Some(Self {
            terms: self.terms.clone(),
            constant: self.constant.checked_add(c).ok()?,
        })
    }

    fn scaled(&self, k: Decimal) -> Option<Self> {
        Some(Self {
            terms: self
                .terms
                .iter()
                .map(|(c, f)| Some((c.checked_mul(k).ok()?, f.clone())))
                .collect::<Option<_>>()?,
            constant: self.constant.checked_mul(k).ok()?,
        })
    }

    /// The same constraint `self cmp 0` with integer coefficients: every
    /// number multiplied by the power of ten that clears the decimals, then
    /// divided by their greatest common divisor (a positive factor, so the
    /// comparison is unchanged). Solvers read short integers more reliably
    /// than long decimals.
    fn integral(&self) -> Option<Self> {
        let scale = self
            .terms
            .iter()
            .map(|(c, _)| c.normalized().scale())
            .chain(std::iter::once(self.constant.normalized().scale()))
            .max()
            .unwrap_or(0);
        let units = |d: Decimal| d.rescale(scale).ok().map(|r| r.units());
        let coefficients: Vec<i128> = self
            .terms
            .iter()
            .map(|(c, _)| units(*c))
            .collect::<Option<_>>()?;
        let constant = units(self.constant)?;
        let divisor = coefficients
            .iter()
            .chain(std::iter::once(&constant))
            .fold(0u128, |g, v| gcd(g, v.unsigned_abs()));
        let divisor = i128::try_from(divisor.max(1)).ok()?;
        let whole = |u: i128| Decimal::new(u / divisor, 0).ok();
        Some(Self {
            terms: coefficients
                .iter()
                .zip(&self.terms)
                .map(|(u, (_, f))| Some((whole(*u)?, f.clone())))
                .collect::<Option<_>>()?,
            constant: whole(constant)?,
        })
    }
}

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// `k / c` as a decimal, for `c > 0` whose only prime factors are 2 and 5
/// (so that the quotient terminates).
fn terminating_quotient(k: i128, c: i128) -> Option<Decimal> {
    if c <= 0 {
        return None;
    }
    let (mut rest, mut twos, mut fives) = (c, 0u32, 0u32);
    while rest % 2 == 0 {
        rest /= 2;
        twos += 1;
    }
    while rest % 5 == 0 {
        rest /= 5;
        fives += 1;
    }
    if rest != 1 {
        return None;
    }
    let scale = twos.max(fives);
    let factor = 10i128.checked_pow(scale)? / c;
    Decimal::new(k.checked_mul(factor)?, scale).ok()
}

fn flipped(cmp: Cmp) -> Cmp {
    match cmp {
        Cmp::Lt => Cmp::Gt,
        Cmp::Le => Cmp::Ge,
        Cmp::Gt => Cmp::Lt,
        Cmp::Ge => Cmp::Le,
        other => other,
    }
}

/// `lhs cmp 0`, with integer coefficients; a single term with a
/// coefficient that divides a power of ten becomes a plain bound
/// `x cmp k` (solvers handle bounds best).
fn real(lhs: &Linear, cmp: Cmp) -> Option<F> {
    let mut lhs = lhs.integral()?;
    let mut cmp = cmp;
    if let [(c, fact)] = lhs.terms.as_slice() {
        let (mut c, mut k) = (c.units(), lhs.constant.units());
        if c < 0 {
            c = c.checked_neg()?;
            k = k.checked_neg()?;
            cmp = flipped(cmp);
        }
        match terminating_quotient(k, c) {
            Some(q) => {
                lhs = Linear {
                    terms: vec![(Decimal::ONE, fact.clone())],
                    constant: q,
                };
            }
            None => {
                lhs = Linear {
                    terms: vec![(Decimal::new(c, 0).ok()?, fact.clone())],
                    constant: Decimal::new(k, 0).ok()?,
                };
            }
        }
    }
    // Printers move the constant to the other side.
    lhs.constant.checked_neg().ok()?;
    Some(F::Real { lhs, cmp })
}

/// A formula over the facts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum F {
    True,
    False,
    Bool(BoolFact),
    /// `fact cmp value`.
    Int {
        fact: IntFact,
        cmp: Cmp,
        value: i128,
    },
    /// The attribute is present and equals the text.
    StrEq {
        key: String,
        value: String,
    },
    /// The attribute (present) contains the text.
    Contains {
        key: String,
        pattern: String,
    },
    /// `linear cmp 0` (never `Ne`).
    Real {
        lhs: Linear,
        cmp: Cmp,
    },
    And(Vec<F>),
    Or(Vec<F>),
    Not(Box<F>),
}

pub(crate) fn and(items: Vec<F>) -> F {
    let mut out = Vec::new();
    for item in items {
        match item {
            F::True => {}
            F::False => return F::False,
            F::And(inner) => out.extend(inner),
            other => out.push(other),
        }
    }
    match out.len() {
        0 => F::True,
        1 => out.pop().unwrap_or(F::True),
        _ => F::And(out),
    }
}

pub(crate) fn or(items: Vec<F>) -> F {
    let mut out = Vec::new();
    for item in items {
        match item {
            F::False => {}
            F::True => return F::True,
            F::Or(inner) => out.extend(inner),
            other => out.push(other),
        }
    }
    match out.len() {
        0 => F::False,
        1 => out.pop().unwrap_or(F::False),
        _ => F::Or(out),
    }
}

pub(crate) fn not(item: F) -> F {
    match item {
        F::True => F::False,
        F::False => F::True,
        F::Not(inner) => *inner,
        other => F::Not(Box::new(other)),
    }
}

fn konst(b: bool) -> F {
    if b { F::True } else { F::False }
}

/// `T(c)` and `F(c)`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tf {
    pub(crate) t: F,
    pub(crate) f: F,
}

impl Tf {
    fn atom(defined: F, holds: F) -> Self {
        Self {
            t: and(vec![defined.clone(), holds.clone()]),
            f: and(vec![defined, not(holds)]),
        }
    }

    fn total(holds: F) -> Self {
        Self::atom(F::True, holds)
    }

    /// Always an error in the engine.
    fn never() -> Self {
        Self {
            t: F::False,
            f: F::False,
        }
    }
}

/// How a text attribute is used.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct KeyUse {
    /// Texts it is compared with.
    pub(crate) constants: BTreeSet<String>,
    /// Texts it must contain or not contain.
    pub(crate) patterns: BTreeSet<String>,
    /// Whether it is read as a number.
    pub(crate) numeric: bool,
}

/// Every fact a set of formulas uses.
#[derive(Debug, Clone, Default)]
pub(crate) struct Signature {
    pub(crate) ints: BTreeSet<IntFact>,
    pub(crate) bools: BTreeSet<BoolFact>,
    pub(crate) keys: BTreeMap<String, KeyUse>,
    pub(crate) reals: BTreeSet<RealFact>,
    /// Opaque conditions: key -> description.
    pub(crate) opaque: BTreeMap<String, String>,
}

/// What the target language can express.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caps {
    /// Linear real arithmetic.
    pub(crate) reals: bool,
    /// Integer constants the target can write.
    pub(crate) int_range: (i128, i128),
}

/// Which opaque facts make a strict export fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Strictness {
    /// Never (the 0.1.6 string API).
    Lenient,
    /// Conditions the engine itself never decides (`Custom`).
    RejectUndecidable,
    /// Every opaque fact.
    RejectOpaque,
}

/// Why a condition is opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gap {
    /// The target cannot express it.
    Target,
    /// The engine never decides it.
    Engine,
}

/// The translator: conditions in, formulas out, facts collected.
pub(crate) struct Lowering {
    caps: Caps,
    strictness: Strictness,
    pub(crate) sig: Signature,
}

type R<T> = Result<T, FormalExportError>;

/// `date` as days from 0001-01-01 (day 1).
pub(crate) fn day_number(date: NaiveDate) -> i128 {
    i128::from(date.num_days_from_ce())
}

fn decimal(v: f64) -> Option<Decimal> {
    Decimal::from_f64_shortest(v).ok()
}

fn rel_tolerance() -> Decimal {
    // crate::numeric::F64_REL_TOLERANCE = 1e-15
    Decimal::new(1, 15).unwrap_or(Decimal::ZERO)
}

/// Below this magnitude the tolerance band is narrower than 1, so the
/// engine's exact comparison of integers needs no separate encoding.
fn integer_rule_bound() -> Decimal {
    Decimal::new(500_000_000_000_000, 0).unwrap_or(Decimal::ZERO)
}

/// Why a real comparison is opaque in every target.
const LARGE_CONSTANT: &str = "a constant of magnitude 5e14 or more, where the engine compares integers exactly and other values with a relative tolerance";

fn abs_tolerance() -> Decimal {
    // crate::numeric::F64_ABS_TOLERANCE = 1e-12
    Decimal::new(1, 12).unwrap_or(Decimal::ZERO)
}

impl Lowering {
    pub(crate) fn new(caps: Caps, strictness: Strictness) -> Self {
        Self {
            caps,
            strictness,
            sig: Signature::default(),
        }
    }

    fn opaque(&mut self, condition: &Condition, gap: Gap, reason: &str) -> R<Tf> {
        let reject = match self.strictness {
            Strictness::Lenient => false,
            Strictness::RejectUndecidable => gap == Gap::Engine,
            Strictness::RejectOpaque => true,
        };
        if reject {
            return Err(FormalExportError::Unsupported {
                condition: condition.to_string(),
                reason: reason.to_string(),
            });
        }
        let key = format!("{condition:?}");
        let description = format!("{condition} ({reason})");
        Ok(self.opaque_atom(key, description))
    }

    /// [`Self::opaque`] of a compound `condition` lowered `depth` levels
    /// below the root of the evaluation. When the condition reaches below
    /// the evaluator's limit, its key and description leave out what is
    /// below the limit (the evaluator stops there with an error whatever it
    /// is): the text of each opaque fact then stays within the limit, and
    /// a deep tree is not written out once per level above it.
    fn opaque_at(&mut self, condition: &Condition, depth: usize, gap: Gap, reason: &str) -> R<Tf> {
        let within = MAX_DEPTH.saturating_sub(depth);
        if !condition.exceeds_nesting(within) {
            return self.opaque(condition, gap, reason);
        }
        let reject = match self.strictness {
            Strictness::Lenient => false,
            Strictness::RejectUndecidable => gap == Gap::Engine,
            Strictness::RejectOpaque => true,
        };
        let key = crate::nesting::debug::truncated_debug(condition, within);
        if reject {
            return Err(FormalExportError::Unsupported {
                condition: key,
                reason: reason.to_string(),
            });
        }
        let description = format!(
            "{key} ({reason}; nested beyond the limit of {MAX_DEPTH} levels, \
             where the evaluator stops with an error)"
        );
        Ok(self.opaque_atom(key, description))
    }

    /// The opaque fact named `key`, recorded with its description.
    fn opaque_atom(&mut self, key: String, description: String) -> Tf {
        self.sig.opaque.insert(key.clone(), description);
        let decided = BoolFact::Decided(key.clone());
        let holds = BoolFact::Holds(key);
        self.sig.bools.insert(decided.clone());
        self.sig.bools.insert(holds.clone());
        Tf::atom(F::Bool(decided), F::Bool(holds))
    }

    fn int(&mut self, condition: &Condition, fact: IntFact, cmp: Cmp, value: i128) -> R<Tf> {
        let (lo, hi) = self.caps.int_range;
        if value < lo || value > hi {
            return self.opaque(
                condition,
                Gap::Target,
                "a constant outside the integers the target can write",
            );
        }
        self.sig.ints.insert(fact.clone());
        Ok(Tf::total(F::Int { fact, cmp, value }))
    }

    fn day(&mut self, condition: &Condition, date: NaiveDate, cmp: Cmp) -> R<F> {
        let n = day_number(date);
        if n < 1 {
            let tf = self.opaque(condition, Gap::Target, "a date before 0001-01-01")?;
            return Ok(tf.t);
        }
        let (lo, hi) = self.caps.int_range;
        if n < lo || n > hi {
            let tf = self.opaque(
                condition,
                Gap::Target,
                "a date outside the integers the target can write",
            )?;
            return Ok(tf.t);
        }
        self.sig.ints.insert(IntFact::Today);
        Ok(F::Int {
            fact: IntFact::Today,
            cmp,
            value: n,
        })
    }

    fn has(&mut self, key: &str) -> F {
        self.sig.keys.entry(key.to_string()).or_default();
        let fact = BoolFact::Has(key.to_string());
        self.sig.bools.insert(fact.clone());
        F::Bool(fact)
    }

    fn str_eq(&mut self, key: &str, value: &str) -> F {
        self.sig
            .keys
            .entry(key.to_string())
            .or_default()
            .constants
            .insert(value.to_string());
        F::StrEq {
            key: key.to_string(),
            value: value.to_string(),
        }
    }

    fn numeric(&mut self, key: &str) -> (F, RealFact) {
        self.has(key);
        if let Some(k) = self.sig.keys.get_mut(key) {
            k.numeric = true;
        }
        let is_num = BoolFact::IsNum(key.to_string());
        self.sig.bools.insert(is_num.clone());
        let fact = RealFact::Num(key.to_string());
        self.sig.reals.insert(fact.clone());
        (F::Bool(is_num), fact)
    }

    /// Translates the applicability of `statute` (see the module
    /// documentation).
    pub(crate) fn applies(&mut self, statute: &Statute) -> R<F> {
        let mut parts = Vec::new();
        let validity = &statute.temporal_validity;
        let validity_condition = Condition::DateRange {
            start: validity.effective_date,
            end: validity.expiry_date,
        };
        if let Some(d) = validity.effective_date {
            parts.push(self.day(&validity_condition, d, Cmp::Ge)?);
        }
        if let Some(d) = validity.expiry_date {
            parts.push(self.day(&validity_condition, d, Cmp::Le)?);
        }
        for condition in &statute.preconditions {
            parts.push(self.lower(condition)?.t);
        }
        for exception in &statute.exceptions {
            parts.push(self.lower(&exception.condition)?.f);
        }
        Ok(and(parts))
    }

    /// `T(c)` and `F(c)`.
    pub(crate) fn lower(&mut self, condition: &Condition) -> R<Tf> {
        self.lower_at(condition, 0)
    }

    /// `T(c)` and `F(c)` of `root`, `start` levels below the root of the
    /// evaluation, with an explicit work stack: a node is lowered after its
    /// operands. A node deeper than the evaluator's limit is
    /// [`Tf::never`] (the evaluator's error when it reaches the node).
    fn lower_at(&mut self, root: &Condition, start: usize) -> R<Tf> {
        enum Step<'a> {
            Visit(&'a Condition, usize),
            Combine(&'a Condition, usize),
        }
        let mut todo = vec![Step::Visit(root, start)];
        let mut done: Vec<Tf> = Vec::new();
        while let Some(step) = todo.pop() {
            match step {
                Step::Visit(c, depth) => {
                    if depth > MAX_DEPTH {
                        done.push(Tf::never());
                        continue;
                    }
                    match self.decided_without_operands(c, depth)? {
                        Some(tf) => {
                            let tf = self.within_budget(c, depth, tf)?;
                            done.push(tf);
                        }
                        None => {
                            todo.push(Step::Combine(c, depth));
                            for child in crate::nesting::children(c).rev() {
                                todo.push(Step::Visit(child, depth + 1));
                            }
                        }
                    }
                }
                Step::Combine(c, depth) => {
                    let arity = crate::nesting::children(c).count();
                    let parts = done.split_off(done.len().saturating_sub(arity));
                    let tf = self.combine(c, depth, parts)?;
                    let tf = self.within_budget(c, depth, tf)?;
                    done.push(tf);
                }
            }
        }
        match done.pop() {
            Some(tf) => Ok(tf),
            // Every visit leaves one result; an empty stack cannot occur.
            None => self.opaque_at(root, start, Gap::Engine, "no lowering was produced"),
        }
    }

    /// `tf`, or an opaque fact when it is larger than the node budget.
    fn within_budget(&mut self, c: &Condition, depth: usize, tf: Tf) -> R<Tf> {
        if size(&tf.t, MAX_NODES).saturating_add(size(&tf.f, MAX_NODES)) > MAX_NODES {
            return self.opaque_at(c, depth, Gap::Target, TOO_LARGE);
        }
        Ok(tf)
    }

    /// The lowering of `c` when it does not depend on its operands: a
    /// leaf, or a `Composite` / `Probabilistic` whose parameters the engine
    /// refuses, or a `Composite` too large to enumerate. `None` when the
    /// operands are to be lowered first and then [`Self::combine`]d.
    fn decided_without_operands(&mut self, c: &Condition, depth: usize) -> R<Option<Tf>> {
        match c {
            Condition::And(..) | Condition::Or(..) | Condition::Not(..) => Ok(None),
            Condition::Probabilistic {
                probability,
                threshold,
                ..
            } => {
                // Parameters the engine refuses: an error whatever the
                // condition.
                if crate::simple_eval::validate_probabilistic(*probability, *threshold).is_err() {
                    Ok(Some(Tf::never()))
                } else {
                    Ok(None)
                }
            }
            Condition::Composite {
                conditions,
                threshold,
            } => {
                // Parameters the engine refuses: an error whatever the
                // weighted conditions.
                if crate::simple_eval::validate_composite(conditions, *threshold).is_err() {
                    return Ok(Some(Tf::never()));
                }
                if conditions.len() > MAX_COMPOSITE {
                    return self
                        .opaque_at(
                            c,
                            depth,
                            Gap::Target,
                            "more weighted conditions than the exact translation enumerates",
                        )
                        .map(Some);
                }
                Ok(None)
            }
            leaf => self.lower_leaf(leaf).map(Some),
        }
    }

    /// The lowering of a compound `c` from the lowerings of its operands,
    /// in order.
    fn combine(&mut self, c: &Condition, depth: usize, parts: Vec<Tf>) -> R<Tf> {
        let mut it = parts.into_iter();
        match c {
            Condition::And(..) | Condition::Or(..) => match (it.next(), it.next()) {
                (Some(a), Some(b)) => Ok(if matches!(c, Condition::And(..)) {
                    Tf {
                        t: and(vec![a.t.clone(), b.t]),
                        f: or(vec![a.f, and(vec![a.t, b.f])]),
                    }
                } else {
                    Tf {
                        t: or(vec![a.t, and(vec![a.f.clone(), b.t])]),
                        f: and(vec![a.f, b.f]),
                    }
                }),
                _ => self.opaque_at(c, depth, Gap::Engine, "an operand was not lowered"),
            },
            Condition::Not(_) => match it.next() {
                Some(a) => Ok(Tf { t: a.f, f: a.t }),
                None => self.opaque_at(c, depth, Gap::Engine, "an operand was not lowered"),
            },
            Condition::Probabilistic {
                probability,
                threshold,
                ..
            } => match it.next() {
                Some(inner) => {
                    let when_true =
                        crate::simple_eval::probabilistic_holds(true, *probability, *threshold);
                    let when_false =
                        crate::simple_eval::probabilistic_holds(false, *probability, *threshold);
                    Ok(Tf {
                        t: or(vec![
                            and(vec![inner.t.clone(), konst(when_true)]),
                            and(vec![inner.f.clone(), konst(when_false)]),
                        ]),
                        f: or(vec![
                            and(vec![inner.t, konst(!when_true)]),
                            and(vec![inner.f, konst(!when_false)]),
                        ]),
                    })
                }
                None => self.opaque_at(c, depth, Gap::Engine, "an operand was not lowered"),
            },
            Condition::Composite {
                conditions,
                threshold,
            } => {
                let parts: Vec<Tf> = it.collect();
                if parts.len() != conditions.len() {
                    return self.opaque_at(c, depth, Gap::Engine, "an operand was not lowered");
                }
                self.combine_composite(c, depth, conditions, *threshold, parts)
            }
            _ => self.opaque_at(
                c,
                depth,
                Gap::Engine,
                "a leaf among the compound conditions",
            ),
        }
    }

    /// The lowering of a `Composite` `c` from the lowerings of its weighted
    /// conditions: one case per subset of conditions that hold.
    fn combine_composite(
        &mut self,
        c: &Condition,
        depth: usize,
        conditions: &[(f64, Box<Condition>)],
        threshold: f64,
        parts: Vec<Tf>,
    ) -> R<Tf> {
        let n = parts.len();
        // Every subset copies one side of every part: refuse before
        // building what would be too large.
        let per_case: usize = parts
            .iter()
            .map(|p| size(&p.t, MAX_NODES).max(size(&p.f, MAX_NODES)))
            .fold(0, usize::saturating_add);
        if per_case.saturating_mul(1 << n) > MAX_NODES {
            return self.opaque_at(c, depth, Gap::Target, TOO_LARGE);
        }
        let (mut t, mut f) = (Vec::new(), Vec::new());
        for mask in 0u32..(1u32 << n) {
            // Sum in the engine's order, in f64, as it does.
            let mut score = 0.0;
            let mut case = Vec::with_capacity(n);
            for (i, part) in parts.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    score += conditions[i].0;
                    case.push(part.t.clone());
                } else {
                    case.push(part.f.clone());
                }
            }
            if crate::simple_eval::composite_holds(score, threshold) {
                t.push(and(case));
            } else {
                f.push(and(case));
            }
        }
        Ok(Tf { t: or(t), f: or(f) })
    }

    /// The lowering of a condition without operands.
    fn lower_leaf(&mut self, c: &Condition) -> R<Tf> {
        match c {
            Condition::Age { operator, value } => {
                self.int(c, IntFact::Age, operator.into(), i128::from(*value))
            }
            Condition::Income { operator, value } => {
                self.int(c, IntFact::Income, operator.into(), i128::from(*value))
            }
            Condition::ResidencyDuration { operator, months } => {
                self.int(c, IntFact::Residency, operator.into(), i128::from(*months))
            }
            Condition::Duration {
                operator,
                value,
                unit,
            } => self.int(
                c,
                IntFact::Duration(*unit),
                operator.into(),
                i128::from(*value),
            ),
            Condition::Percentage {
                operator,
                value,
                context,
            } => self.int(
                c,
                IntFact::Percent(context.clone()),
                operator.into(),
                i128::from(*value),
            ),
            Condition::HasAttribute { key } => Ok(Tf::total(self.has(key))),
            Condition::AttributeEquals { key, value } => {
                let has = self.has(key);
                let eq = self.str_eq(key, value);
                Ok(Tf::total(and(vec![has, eq])))
            }
            Condition::SetMembership {
                attribute,
                values,
                negated,
            } => {
                let has = self.has(attribute);
                let member = or(values.iter().map(|v| self.str_eq(attribute, v)).collect());
                let holds = if *negated { not(member) } else { member };
                Ok(Tf::atom(has, holds))
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            } => {
                // An unanchored literal regular expression matches exactly
                // where the text contains it; other expressions have no
                // exact counterpart here.
                if !crate::pattern::is_literal(pattern) {
                    return self.opaque(c, Gap::Target, "regular expression with metacharacters");
                }
                let has = self.has(attribute);
                if let Some(k) = self.sig.keys.get_mut(attribute) {
                    k.patterns.insert(pattern.clone());
                }
                let contains = F::Contains {
                    key: attribute.clone(),
                    pattern: pattern.clone(),
                };
                let holds = if *negated { not(contains) } else { contains };
                Ok(Tf::atom(has, holds))
            }
            Condition::DateRange { start, end } => {
                let mut parts = Vec::new();
                if let Some(s) = start {
                    parts.push(self.day(c, *s, Cmp::Ge)?);
                }
                if let Some(e) = end {
                    parts.push(self.day(c, *e, Cmp::Le)?);
                }
                if parts.is_empty() {
                    // `get_current_date` is still read; the day is a fact
                    // of the model, so the range holds.
                    self.sig.ints.insert(IntFact::Today);
                }
                Ok(Tf::total(and(parts)))
            }
            Condition::Geographic {
                region_type,
                region_id,
            } => {
                let fact = BoolFact::Region(format!("{region_type:?}"), region_id.clone());
                self.sig.bools.insert(fact.clone());
                Ok(Tf::total(F::Bool(fact)))
            }
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => {
                let fact =
                    BoolFact::Related(format!("{relationship_type:?}"), target_entity_id.clone());
                self.sig.bools.insert(fact.clone());
                Ok(Tf::total(F::Bool(fact)))
            }
            Condition::Calculation {
                formula,
                operator,
                value,
            } => {
                if !self.caps.reals {
                    return self.opaque(c, Gap::Target, "real arithmetic");
                }
                if let Some(b) = nonfinite_compare(operator.into(), *value) {
                    // A formula value is finite (the engine fails otherwise).
                    return Ok(Tf::total(konst(b)));
                }
                let Some(v) = decimal(*value) else {
                    return self.opaque(c, Gap::Target, "a constant that is not a finite decimal");
                };
                let fact = RealFact::Formula(formula.clone());
                self.sig.reals.insert(fact.clone());
                match approx_compare(&Linear::fact(fact), operator.into(), v) {
                    Some(holds) => Ok(Tf::total(holds)),
                    None => self.opaque(c, Gap::Target, LARGE_CONSTANT),
                }
            }
            Condition::Threshold {
                attributes,
                operator,
                value,
            } => {
                if !self.caps.reals {
                    return self.opaque(c, Gap::Target, "real arithmetic");
                }
                if attributes.iter().any(|(_, m)| !m.is_finite()) {
                    // The sum is never finite: the engine always fails.
                    return Ok(Tf::never());
                }
                if attributes.is_empty() {
                    // The total of nothing is 0.
                    return Ok(Tf::total(konst(operator.compare_f64(0.0, *value))));
                }
                let mut defined = Vec::new();
                let mut weights = Vec::new();
                for (key, multiplier) in attributes {
                    let Some(m) = decimal(*multiplier) else {
                        return self.opaque(
                            c,
                            Gap::Target,
                            "a multiplier that is not a finite decimal",
                        );
                    };
                    let (is_num, _) = self.numeric(key);
                    defined.push(is_num);
                    weights.push((m, key.clone()));
                }
                if let Some(b) = nonfinite_compare(operator.into(), *value) {
                    return Ok(Tf::atom(and(defined), konst(b)));
                }
                let total = match weights.as_slice() {
                    [(m, key)] if *m == Decimal::ONE => Linear::fact(RealFact::Num(key.clone())),
                    _ => {
                        let sum = RealFact::Sum(weights);
                        self.sig.reals.insert(sum.clone());
                        Linear::fact(sum)
                    }
                };
                let Some(v) = decimal(*value) else {
                    return self.opaque(c, Gap::Target, "a constant that is not a finite decimal");
                };
                match approx_compare(&total, operator.into(), v) {
                    Some(holds) => Ok(Tf::atom(and(defined), holds)),
                    None => self.opaque(c, Gap::Target, LARGE_CONSTANT),
                }
            }
            Condition::Fuzzy {
                attribute,
                membership_points,
                min_membership,
            } => {
                if crate::simple_eval::validate_fuzzy_points(membership_points).is_err() {
                    // The engine fails on every input.
                    return Ok(Tf::never());
                }
                if !self.caps.reals {
                    return self.opaque(c, Gap::Target, "real arithmetic");
                }
                let (is_num, fact) = self.numeric(attribute);
                match fuzzy_holds(membership_points, *min_membership, &fact) {
                    Some(holds) => Ok(Tf::atom(is_num, holds)),
                    None => self.opaque(c, Gap::Target, "constants too large for exact arithmetic"),
                }
            }
            Condition::Temporal {
                base_value,
                rate,
                operator,
                target_value,
                ..
            } => {
                if *rate == 0.0 {
                    // (1 + 0)^t = 1 for every finite t: the value is the
                    // base, whatever the time.
                    if !base_value.is_finite() {
                        return Ok(Tf::never());
                    }
                    Ok(Tf::total(konst(
                        operator.compare_f64(*base_value, *target_value),
                    )))
                } else {
                    self.opaque(
                        c,
                        Gap::Target,
                        "an exponential in the current time, which no exporter encodes",
                    )
                }
            }
            Condition::Custom { .. } => self.opaque(
                c,
                Gap::Engine,
                "a Custom condition, which Condition::evaluate never decides",
            ),
            Condition::Probabilistic { .. }
            | Condition::Composite { .. }
            | Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..) => self.opaque(
                c,
                Gap::Engine,
                "a compound condition outside the compound lowering",
            ),
        }
    }
}

/// `x cmp v` for a finite `x` and a constant `v` that is NaN or infinite
/// (`None` for a finite `v`).
fn nonfinite_compare(cmp: Cmp, v: f64) -> Option<bool> {
    if v.is_finite() {
        return None;
    }
    let (eq, below, above) = if v.is_nan() {
        (false, false, false)
    } else if v > 0.0 {
        (false, true, false) // x < +inf
    } else {
        (false, false, true) // x > -inf
    };
    Some(match cmp {
        Cmp::Eq => eq,
        Cmp::Ne => !eq,
        Cmp::Lt | Cmp::Le => below,
        Cmp::Gt | Cmp::Ge => above,
    })
}

/// `x cmp v` under the tolerance of [`crate::numeric`], for a finite `v`.
///
/// `approx_eq(x, v)` is `|x - v| <= max(ABS, REL * max(|x|, |v|))`. With
/// `c0 = max(ABS, REL * |v|)` and `v >= 0` this is exactly
/// `x >= v - c0 && (x <= v + c0 || (1 - REL) * x <= v)`: below `v` only
/// `c0` can reach (`REL * |x|` is smaller there), above `v + c0` only
/// `REL * x` can (`x - v <= REL * x`). For `v < 0` it is the mirror image,
/// `x <= v + c0 && (x >= v - c0 || (1 - REL) * x >= v)`. The orderings
/// follow `approx_gt` (`x > v` and not equal) and the rest:
///
/// | `v >= 0` | |
/// |---|---|
/// | `x > v`  | `x > v + c0 && (1 - REL) * x > v` |
/// | `x >= v` | `x >= v - c0` |
/// | `x < v`  | `x < v - c0` |
/// | `x <= v` | `x <= v + c0 \|\| (1 - REL) * x <= v` |
///
/// and mirrored for `v < 0`.
///
/// `None` (the caller makes the condition opaque) for `|v| >= 5e14`: from
/// about 1e15 the engine compares two integers exactly but other values
/// within the relative tolerance (see [`crate::numeric`]), and whether a
/// value is an integer is not linear arithmetic.
fn approx_compare(x: &Linear, cmp: Cmp, v: Decimal) -> Option<F> {
    if v.abs() >= integer_rule_bound() {
        return None;
    }
    let rel = rel_tolerance();
    let c0 = abs_tolerance().max(rel.checked_mul(v.abs()).ok()?);
    let neg_v = v.checked_neg().ok()?;
    let lo = x.plus_const(neg_v.checked_add(c0).ok()?)?; // x - (v - c0)
    let hi = x.plus_const(neg_v.checked_sub(c0).ok()?)?; // x - (v + c0)
    let shrunk = x
        .scaled(Decimal::ONE.checked_sub(rel).ok()?)?
        .plus_const(neg_v)?; // (1 - REL) x - v
    let (below_lo, ge_lo) = (real(&lo, Cmp::Lt)?, real(&lo, Cmp::Ge)?);
    let (le_hi, gt_hi) = (real(&hi, Cmp::Le)?, real(&hi, Cmp::Gt)?);
    let f = if v.is_negative() {
        let (shrunk_ge, shrunk_lt) = (real(&shrunk, Cmp::Ge)?, real(&shrunk, Cmp::Lt)?);
        let eq = and(vec![
            le_hi.clone(),
            or(vec![ge_lo.clone(), shrunk_ge.clone()]),
        ]);
        match cmp {
            Cmp::Eq => eq,
            Cmp::Ne => not(eq),
            Cmp::Lt => and(vec![below_lo, shrunk_lt]),
            Cmp::Le => le_hi,
            Cmp::Gt => gt_hi,
            Cmp::Ge => or(vec![ge_lo, shrunk_ge]),
        }
    } else {
        let (shrunk_le, shrunk_gt) = (real(&shrunk, Cmp::Le)?, real(&shrunk, Cmp::Gt)?);
        let eq = and(vec![
            ge_lo.clone(),
            or(vec![le_hi.clone(), shrunk_le.clone()]),
        ]);
        match cmp {
            Cmp::Eq => eq,
            Cmp::Ne => not(eq),
            Cmp::Gt => and(vec![gt_hi, shrunk_gt]),
            Cmp::Ge => ge_lo,
            Cmp::Lt => below_lo,
            Cmp::Le => or(vec![le_hi, shrunk_le]),
        }
    };
    Some(f)
}

/// `membership(x) >= min` for the piecewise-linear membership function of
/// [`crate::simple_eval::fuzzy_membership`] (points already validated).
fn fuzzy_holds(points: &[(f64, f64)], min: f64, x: &RealFact) -> Option<F> {
    if min.is_nan() {
        return Some(F::False);
    }
    if min == f64::NEG_INFINITY {
        return Some(F::True);
    }
    if min == f64::INFINITY {
        return Some(F::False);
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (Some(first), Some(last)) = (sorted.first().copied(), sorted.last().copied()) else {
        return Some(konst(0.0 >= min));
    };
    let m = decimal(min)?;
    let xl = Linear::fact(x.clone());
    let at =
        |c: Decimal, cmp: Cmp| -> Option<F> { real(&xl.plus_const(c.checked_neg().ok()?)?, cmp) };
    let mut cases = vec![
        and(vec![at(decimal(first.0)?, Cmp::Le)?, konst(first.1 >= min)]),
        and(vec![at(decimal(last.0)?, Cmp::Ge)?, konst(last.1 >= min)]),
    ];
    for w in sorted.windows(2) {
        let (x0, y0) = (decimal(w[0].0)?, decimal(w[0].1)?);
        let (x1, y1) = (decimal(w[1].0)?, decimal(w[1].1)?);
        // m <= y0 + (y1 - y0)(x - x0)/(x1 - x0), with x1 > x0:
        // (y1 - y0) * x - (y1 - y0) * x0 - (m - y0)(x1 - x0) >= 0.
        let dy = y1.checked_sub(y0).ok()?;
        let dx = x1.checked_sub(x0).ok()?;
        let k = dy
            .checked_mul(x0)
            .ok()?
            .checked_add(m.checked_sub(y0).ok()?.checked_mul(dx).ok()?)
            .ok()?;
        let line = Linear {
            terms: vec![(dy, x.clone())],
            constant: k.checked_neg().ok()?,
        };
        cases.push(and(vec![
            at(x0, Cmp::Ge)?,
            at(x1, Cmp::Le)?,
            real(&line, Cmp::Ge)?,
        ]));
    }
    Some(or(cases))
}

/// The facts a formula mentions (for targets that declare per use).
pub(crate) fn walk<'a>(f: &'a F, visit: &mut dyn FnMut(&'a F)) {
    visit(f);
    match f {
        F::And(v) | F::Or(v) => v.iter().for_each(|x| walk(x, visit)),
        F::Not(x) => walk(x, visit),
        _ => {}
    }
}

/// Sanitised, unique identifiers for statute ids: ASCII letters, digits
/// and `_`, never starting with a digit.
///
/// # Errors
///
/// [`FormalExportError::DuplicateIdentifier`] when two ids become the same
/// identifier and `dedupe` is false; with `dedupe` the later ones get a
/// numeric suffix.
pub(crate) fn statute_identifiers(statutes: &[Statute], dedupe: bool) -> R<Vec<String>> {
    let mut used: BTreeMap<String, String> = BTreeMap::new();
    let mut out = Vec::with_capacity(statutes.len());
    for statute in statutes {
        let base = sanitize(&statute.id);
        let mut ident = base.clone();
        let mut n = 2;
        while let Some(first) = used.get(&ident) {
            if !dedupe {
                return Err(FormalExportError::DuplicateIdentifier {
                    first: first.clone(),
                    second: statute.id.clone(),
                    identifier: ident,
                });
            }
            ident = format!("{base}_{n}");
            n += 1;
        }
        used.insert(ident.clone(), statute.id.clone());
        out.push(ident);
    }
    Ok(out)
}

/// ASCII letters, digits and `_`; other characters become `_`; a leading
/// digit or an empty id gets the prefix `s_`.
pub(crate) fn sanitize(id: &str) -> String {
    let mut s: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert_str(0, "s_");
    }
    s
}
