//! Classical formulas over the facts of a case.
//!
//! A formula is two-valued: under a complete assignment of the facts it is
//! true or false. Formulas live in a [`FormulaPool`], a flat table in
//! which every node refers only to earlier nodes; equal formulas are stored
//! once, so a [`FormulaId`] is also an identity. Nothing here recurses: a
//! pool of any shape is processed by loops over the table.
//!
//! ```
//! use legalis_core::formal::{Cmp, FactId, Formula, FormulaPool, Int};
//!
//! let mut pool = FormulaPool::new();
//! # let age = FactId::default();
//! // age > 17 and age >= 18 are the same statement about integers.
//! let a = pool.linear(&[(age, Int::new(1))], Cmp::Gt, Int::new(17)).unwrap();
//! let b = pool.linear(&[(age, Int::new(1))], Cmp::Ge, Int::new(18)).unwrap();
//! assert_eq!(a, b);
//! let both = pool.and(&[a, b]).unwrap();
//! assert_eq!(both, a);
//! let never = { let n = pool.not(a).unwrap(); pool.and(&[a, n]).unwrap() };
//! assert_eq!(pool.node(never), Some(&Formula::False));
//! ```

use std::collections::{BTreeMap, HashMap};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::error::{FormalError, malformed};
use super::fact::FactId;
use super::number::Int;

/// The most nodes a [`FormulaPool`] holds.
pub const MAX_FORMULA_NODES: usize = 1 << 20;

/// The index of a formula in its [`FormulaPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct FormulaId(pub(crate) u32);

impl FormulaId {
    /// The position in [`FormulaPool::nodes`].
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A comparison as written by a caller of [`FormulaPool::linear`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Cmp {
    /// `=`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
}

/// The relation of a stored linear atom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Rel {
    /// The sum is at most the bound.
    Le,
    /// The sum equals the bound.
    Eq,
}

/// One node of a [`FormulaPool`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Formula {
    /// Always true.
    True,
    /// Always false.
    False,
    /// A proposition fact.
    Prop(FactId),
    /// `sum(coefficient * fact) rel bound` over integer-valued facts, with
    /// exact integer coefficients. Stored in one canonical shape: facts
    /// ascending, no zero coefficient, coefficients without a common
    /// divisor, the first coefficient positive.
    Linear {
        /// The terms `(fact, coefficient)`.
        terms: Vec<(FactId, Int)>,
        /// The relation.
        rel: Rel,
        /// The right-hand side.
        bound: Int,
    },
    /// A symbol fact has this code (never 0 in a formula built by lowering).
    IsSymbol {
        /// The symbol fact.
        fact: FactId,
        /// The code in its table.
        code: u32,
    },
    /// Negation.
    Not(FormulaId),
    /// Conjunction of at least two formulas, ascending, without duplicates.
    And(Vec<FormulaId>),
    /// Disjunction of at least two formulas, ascending, without duplicates.
    Or(Vec<FormulaId>),
}

/// A table of formulas in which equal formulas share one entry.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "Vec<Formula>", into = "Vec<Formula>"))]
pub struct FormulaPool {
    nodes: Vec<Formula>,
    index: HashMap<Formula, FormulaId>,
}

impl From<Vec<Formula>> for FormulaPool {
    fn from(nodes: Vec<Formula>) -> Self {
        let index = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), FormulaId(i as u32)))
            .collect();
        Self { nodes, index }
    }
}

impl From<FormulaPool> for Vec<Formula> {
    fn from(pool: FormulaPool) -> Self {
        pool.nodes
    }
}

impl PartialEq for FormulaPool {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes
    }
}
impl Eq for FormulaPool {}

impl Default for FormulaPool {
    fn default() -> Self {
        Self::new()
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn overflow() -> FormalError {
    FormalError::LimitExceeded {
        what: "an integer of a linear atom".to_string(),
        limit: u64::MAX,
    }
}

impl FormulaPool {
    /// A pool holding only the two constants.
    #[must_use]
    pub fn new() -> Self {
        Self::from(vec![Formula::False, Formula::True])
    }

    /// The nodes; every node refers only to nodes before it.
    #[must_use]
    pub fn nodes(&self) -> &[Formula] {
        &self.nodes
    }

    /// The node with this id.
    #[must_use]
    pub fn node(&self, id: FormulaId) -> Option<&Formula> {
        self.nodes.get(id.index())
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the pool is empty (a pool made by [`FormulaPool::new`] never
    /// is).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn intern(&mut self, node: Formula) -> Result<FormulaId, FormalError> {
        if let Some(id) = self.index.get(&node) {
            return Ok(*id);
        }
        if self.nodes.len() >= MAX_FORMULA_NODES {
            return Err(FormalError::LimitExceeded {
                what: "formula nodes of one specification".to_string(),
                limit: MAX_FORMULA_NODES as u64,
            });
        }
        let id = FormulaId(self.nodes.len() as u32);
        self.index.insert(node.clone(), id);
        self.nodes.push(node);
        Ok(id)
    }

    /// The constant `value`.
    ///
    /// # Errors
    ///
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn constant(&mut self, value: bool) -> Result<FormulaId, FormalError> {
        self.intern(if value { Formula::True } else { Formula::False })
    }

    /// The proposition `fact`.
    ///
    /// # Errors
    ///
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn prop(&mut self, fact: FactId) -> Result<FormulaId, FormalError> {
        self.intern(Formula::Prop(fact))
    }

    /// "`fact` has symbol code `code`".
    ///
    /// # Errors
    ///
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn is_symbol(&mut self, fact: FactId, code: u32) -> Result<FormulaId, FormalError> {
        self.intern(Formula::IsSymbol { fact, code })
    }

    /// `sum(coefficient * fact) cmp rhs` over the integers, in the
    /// canonical shape of [`Formula::Linear`]: equal facts are merged, zero
    /// coefficients dropped, the common divisor removed (an equation whose
    /// right-hand side it does not divide is false), strict comparisons
    /// turned into `<=` by the integer step, and `>=`, `>`, `!=` written as
    /// the negation of `<=` or `=`.
    ///
    /// # Errors
    ///
    /// [`FormalError::LimitExceeded`] when an integer leaves the range of
    /// [`Int`] or the pool is full.
    pub fn linear(
        &mut self,
        terms: &[(FactId, Int)],
        cmp: Cmp,
        rhs: Int,
    ) -> Result<FormulaId, FormalError> {
        let mut merged: BTreeMap<FactId, i128> = BTreeMap::new();
        for (fact, c) in terms {
            let slot = merged.entry(*fact).or_insert(0);
            *slot = slot.checked_add(c.get()).ok_or_else(overflow)?;
        }
        merged.retain(|_, c| *c != 0);
        let rhs = rhs.get();
        if merged.is_empty() {
            return self.constant(match cmp {
                Cmp::Eq => 0 == rhs,
                Cmp::Ne => 0 != rhs,
                Cmp::Lt => 0 < rhs,
                Cmp::Le => 0 <= rhs,
                Cmp::Gt => 0 > rhs,
                Cmp::Ge => 0 >= rhs,
            });
        }
        let terms: Vec<(FactId, i128)> = merged.into_iter().collect();
        match cmp {
            Cmp::Eq => self.equation(terms, rhs),
            Cmp::Ne => {
                let eq = self.equation(terms, rhs)?;
                self.not(eq)
            }
            Cmp::Le => self.at_most(terms, rhs),
            Cmp::Lt => self.at_most(terms, rhs.checked_sub(1).ok_or_else(overflow)?),
            Cmp::Gt => {
                let le = self.at_most(terms, rhs)?;
                self.not(le)
            }
            Cmp::Ge => {
                let le = self.at_most(terms, rhs.checked_sub(1).ok_or_else(overflow)?)?;
                self.not(le)
            }
        }
    }

    fn divisor(terms: &[(FactId, i128)]) -> i128 {
        let g = terms
            .iter()
            .fold(0u128, |g, (_, c)| gcd(g, c.unsigned_abs()));
        i128::try_from(g).unwrap_or(1).max(1)
    }

    fn negated(terms: &[(FactId, i128)]) -> Result<Vec<(FactId, i128)>, FormalError> {
        terms
            .iter()
            .map(|(f, c)| Ok((*f, c.checked_neg().ok_or_else(overflow)?)))
            .collect()
    }

    fn store(
        &mut self,
        terms: Vec<(FactId, i128)>,
        rel: Rel,
        bound: i128,
    ) -> Result<FormulaId, FormalError> {
        self.intern(Formula::Linear {
            terms: terms.into_iter().map(|(f, c)| (f, Int::new(c))).collect(),
            rel,
            bound: Int::new(bound),
        })
    }

    fn equation(
        &mut self,
        mut terms: Vec<(FactId, i128)>,
        mut rhs: i128,
    ) -> Result<FormulaId, FormalError> {
        let g = Self::divisor(&terms);
        if rhs % g != 0 {
            return self.constant(false);
        }
        for t in &mut terms {
            t.1 /= g;
        }
        rhs /= g;
        if terms.first().is_some_and(|t| t.1 < 0) {
            terms = Self::negated(&terms)?;
            rhs = rhs.checked_neg().ok_or_else(overflow)?;
        }
        self.store(terms, Rel::Eq, rhs)
    }

    fn at_most(
        &mut self,
        mut terms: Vec<(FactId, i128)>,
        rhs: i128,
    ) -> Result<FormulaId, FormalError> {
        let g = Self::divisor(&terms);
        for t in &mut terms {
            t.1 /= g;
        }
        let rhs = rhs.div_euclid(g);
        if terms.first().is_some_and(|t| t.1 < 0) {
            // sum <= rhs  <=>  -sum >= -rhs  <=>  not (-sum <= -rhs - 1)
            let flipped = Self::negated(&terms)?;
            let bound = rhs
                .checked_neg()
                .and_then(|b| b.checked_sub(1))
                .ok_or_else(overflow)?;
            let le = self.store(flipped, Rel::Le, bound)?;
            return self.not(le);
        }
        self.store(terms, Rel::Le, rhs)
    }

    /// The negation of `a` (a double negation is removed).
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when `a` is not in the pool,
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn not(&mut self, a: FormulaId) -> Result<FormulaId, FormalError> {
        match self.node(a) {
            None => Err(malformed("negation of a formula outside the pool")),
            Some(Formula::True) => self.constant(false),
            Some(Formula::False) => self.constant(true),
            Some(Formula::Not(inner)) => Ok(*inner),
            Some(_) => self.intern(Formula::Not(a)),
        }
    }

    fn junction(&mut self, items: &[FormulaId], and: bool) -> Result<FormulaId, FormalError> {
        let mut flat: Vec<FormulaId> = Vec::with_capacity(items.len());
        for id in items {
            match (self.node(*id), and) {
                (None, _) => return Err(malformed("operand outside the pool")),
                (Some(Formula::True), true) | (Some(Formula::False), false) => {}
                (Some(Formula::False), true) => return self.constant(false),
                (Some(Formula::True), false) => return self.constant(true),
                (Some(Formula::And(inner)), true) | (Some(Formula::Or(inner)), false) => {
                    flat.extend(inner.iter().copied());
                }
                (Some(_), _) => flat.push(*id),
            }
        }
        flat.sort_unstable();
        flat.dedup();
        for id in &flat {
            if let Some(Formula::Not(inner)) = self.node(*id)
                && flat.binary_search(inner).is_ok()
            {
                return self.constant(!and);
            }
        }
        match flat.len() {
            0 => self.constant(and),
            1 => Ok(flat[0]),
            _ => self.intern(if and {
                Formula::And(flat)
            } else {
                Formula::Or(flat)
            }),
        }
    }

    /// The conjunction of `items`: nested conjunctions are flattened,
    /// duplicates and `true` dropped; with `false` or a formula next to its
    /// own negation the result is `false`.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when an operand is not in the pool,
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn and(&mut self, items: &[FormulaId]) -> Result<FormulaId, FormalError> {
        self.junction(items, true)
    }

    /// The disjunction of `items` (the dual of [`FormulaPool::and`]).
    ///
    /// # Errors
    ///
    /// As for [`FormulaPool::and`].
    pub fn or(&mut self, items: &[FormulaId]) -> Result<FormulaId, FormalError> {
        self.junction(items, false)
    }

    /// `a` implies `b`, stored as `not a or b`.
    ///
    /// # Errors
    ///
    /// As for [`FormulaPool::and`].
    pub fn implies(&mut self, a: FormulaId, b: FormulaId) -> Result<FormulaId, FormalError> {
        let na = self.not(a)?;
        self.or(&[na, b])
    }

    /// `a` if and only if `b`, stored as two implications.
    ///
    /// # Errors
    ///
    /// As for [`FormulaPool::and`].
    pub fn iff(&mut self, a: FormulaId, b: FormulaId) -> Result<FormulaId, FormalError> {
        let ab = self.implies(a, b)?;
        let ba = self.implies(b, a)?;
        self.and(&[ab, ba])
    }

    /// `lower <= fact <= upper` for an integer-valued fact; a side that is
    /// `None` is open.
    ///
    /// # Errors
    ///
    /// As for [`FormulaPool::linear`].
    pub fn between(
        &mut self,
        fact: FactId,
        lower: Option<Int>,
        upper: Option<Int>,
    ) -> Result<FormulaId, FormalError> {
        let one = [(fact, Int::new(1))];
        let mut parts = Vec::with_capacity(2);
        if let Some(lo) = lower {
            parts.push(self.linear(&one, Cmp::Ge, lo)?);
        }
        if let Some(hi) = upper {
            parts.push(self.linear(&one, Cmp::Le, hi)?);
        }
        self.and(&parts)
    }

    /// Checks that every node refers only to earlier nodes and to facts
    /// below `facts`.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] naming the first offending node.
    pub fn validate(&self, facts: usize) -> Result<(), FormalError> {
        for (i, node) in self.nodes.iter().enumerate() {
            let earlier = |id: &FormulaId| id.index() < i;
            let known = |f: &FactId| f.index() < facts;
            let ok = match node {
                Formula::True | Formula::False => true,
                Formula::Prop(f) | Formula::IsSymbol { fact: f, .. } => known(f),
                Formula::Linear { terms, .. } => terms.iter().all(|(f, _)| known(f)),
                Formula::Not(a) => earlier(a),
                Formula::And(items) | Formula::Or(items) => items.iter().all(earlier),
            };
            if !ok {
                return Err(malformed(format!("formula node {i} refers out of range")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn x() -> FactId {
        FactId(0)
    }
    fn y() -> FactId {
        FactId(1)
    }

    #[test]
    fn linear_atoms_have_one_shape() {
        let mut p = FormulaPool::new();
        let one = |c: i128| [(x(), Int::new(c))];
        // 2x >= 5  <=>  x >= 3  <=>  not (x <= 2)
        let a = p.linear(&one(2), Cmp::Ge, Int::new(5)).expect("fits");
        let b = p.linear(&one(1), Cmp::Gt, Int::new(2)).expect("fits");
        assert_eq!(a, b);
        // -x <= -3 is the same again.
        let c = p.linear(&one(-1), Cmp::Le, Int::new(-3)).expect("fits");
        assert_eq!(a, c);
        // 2x = 5 has no integer solution; 2x != 5 always holds.
        let d = p.linear(&one(2), Cmp::Eq, Int::new(5)).expect("fits");
        assert_eq!(p.node(d), Some(&Formula::False));
        let e = p.linear(&one(2), Cmp::Ne, Int::new(5)).expect("fits");
        assert_eq!(p.node(e), Some(&Formula::True));
        // x - x < 1 is a constant.
        let f = p
            .linear(
                &[(x(), Int::new(1)), (x(), Int::new(-1))],
                Cmp::Lt,
                Int::new(1),
            )
            .expect("fits");
        assert_eq!(p.node(f), Some(&Formula::True));
        // 4x + 6y <= 9  <=>  2x + 3y <= 4
        let g = p
            .linear(
                &[(y(), Int::new(6)), (x(), Int::new(4))],
                Cmp::Le,
                Int::new(9),
            )
            .expect("fits");
        assert_eq!(
            p.node(g),
            Some(&Formula::Linear {
                terms: vec![(x(), Int::new(2)), (y(), Int::new(3))],
                rel: Rel::Le,
                bound: Int::new(4)
            })
        );
    }

    #[test]
    fn overflow_is_an_error_not_a_wrong_atom() {
        let mut p = FormulaPool::new();
        let r = p.linear(
            &[(x(), Int::new(i128::MAX)), (x(), Int::new(1))],
            Cmp::Le,
            Int::ZERO,
        );
        assert!(matches!(r, Err(FormalError::LimitExceeded { .. })));
    }

    #[test]
    fn junctions_flatten_and_fold() {
        let mut p = FormulaPool::new();
        let a = p.prop(x()).expect("fits");
        let b = p.prop(y()).expect("fits");
        let t = p.constant(true).expect("fits");
        let ab = p.and(&[a, b]).expect("fits");
        let again = p.and(&[b, t, ab, a]).expect("fits");
        assert_eq!(ab, again);
        let na = p.not(a).expect("fits");
        let taut = p.or(&[b, na, a]).expect("fits");
        assert_eq!(p.node(taut), Some(&Formula::True));
        assert_eq!(p.and(&[]).expect("fits"), t);
        assert!(p.validate(2).is_ok());
        assert!(p.validate(1).is_err());
    }
}
