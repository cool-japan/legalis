//! The flat encoding: what a solver is given for one question.
//!
//! A [`FlatProblem`] is a small, self-contained table built from a
//! [`FormalSpec`]: the facts the question needs, each declared as a Boolean
//! or an integer constant with its bounds; the domain formulas that tie
//! those facts together, as unnamed axioms (with one rule of the evaluator
//! itself: a `Custom` condition is never decided); and the named *members* of the
//! question, whose conjunction is what the solver is asked to satisfy.
//! Nothing else: no reals, no division, no datatypes, no uninterpreted
//! functions, no strings. A symbol fact is an integer code with the
//! axiom `0 <= code <= number of listed texts`.
//!
//! The SMT-LIB printer ([`crate::formal::smtlib::script`]) and the OxiZ
//! back end of `legalis-formal` both read this table, so the text a user
//! takes to another solver and the problem the back end solves are the
//! same problem.
//!
//! ```
//! use legalis_core::formal::lower;
//! use legalis_core::formal::smtlib::FlatBuilder;
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(&[statute]).unwrap();
//! let spec = lowered.spec();
//! let mut builder = FlatBuilder::new(spec);
//! let applies = builder.formula(spec.statutes()[0].applies()).unwrap();
//! builder.member("the statute applies", applies).unwrap();
//! let problem = builder.finish().unwrap();
//! // age.known and age; the bound 0 <= age <= u32::MAX is on the declaration.
//! assert_eq!(problem.declarations().len(), 2);
//! assert_eq!(problem.members().len(), 1);
//! ```
//!
//! # Slicing
//!
//! [`FlatBuilder::finish`] declares only the facts the members mention,
//! closed under the domain formulas: a domain formula that mentions one of
//! them is added as an axiom, and its facts join the slice, until nothing
//! changes. A fact outside the slice is mentioned by no member and by no
//! domain formula that mentions a fact of the slice. [`baseline`] gives
//! every fact the value it has in the empty case; a model of the slice
//! written over the baseline ([`FlatProblem::apply`]) therefore satisfies
//! every domain formula of the specification. [`FlatProblem::split`] cuts a
//! problem further into components that share no fact.
//!
//! Leaving facts and axioms out makes a problem weaker, never stronger: if
//! the slice has no solution, neither has the whole.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::formal::normal::attribute_key;
use crate::formal::{
    Assignment, CaseContext, FactId, FormalError, FormalSpec, Formula, FormulaId, Int, Origin, Rel,
    Sort, Value, from_context,
};

/// The most nodes a [`FlatProblem`] holds.
pub const MAX_FLAT_NODES: usize = 1 << 20;

/// The largest magnitude of a bound that is asserted: `i64::MAX`. A
/// declared bound beyond it (the upper bound of income is `u64::MAX`, the
/// lower bound of a timestamp `i64::MIN`) is left out and recorded
/// ([`Declaration::omits_bounds`]): OxiZ 0.3.4 answers `unknown` to any
/// problem with an integer of magnitude `2^63` or more. Leaving a bound out
/// makes the problem weaker, so "unsat" stays sound; a model outside the
/// real bounds is refused when it is checked against the specification.
/// The true range stays available ([`Declaration::range`]): the OxiZ back
/// end of `legalis-formal` writes such a fact in two halves of 32 bits
/// within it, so that neither its bounds nor the constants of its atoms
/// reach `2^63`; the SMT-LIB text ([`crate::formal::smtlib::script`])
/// keeps the plain form for other solvers.
pub const MAX_BOUND_MAGNITUDE: i128 = i64::MAX as i128;

/// A declared constant of a [`FlatProblem`]: a position in
/// [`FlatProblem::declarations`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FlatVar(u32);

impl FlatVar {
    /// The constant at position `index` of [`FlatProblem::declarations`]
    /// (whether it exists is checked where it is used).
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The position in [`FlatProblem::declarations`].
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A node of a [`FlatProblem`]: a position in [`FlatProblem::terms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FlatNode(u32);

impl FlatNode {
    /// The position in [`FlatProblem::terms`].
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// The sort of a declared constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SmtSort {
    /// `Bool`: a proposition fact.
    Bool,
    /// `Int`: a number fact or the code of a symbol fact.
    Int,
}

/// One declared constant: a fact of the specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    fact: FactId,
    name: String,
    sort: SmtSort,
    lower: Option<Int>,
    upper: Option<Int>,
    omitted: bool,
    range: Option<(Int, Int)>,
}

impl Declaration {
    /// The fact of the specification.
    #[must_use]
    pub fn fact(&self) -> FactId {
        self.fact
    }

    /// The stable name of the fact ([`Origin::name`]); used in comments,
    /// never as a solver symbol.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The sort.
    #[must_use]
    pub fn sort(&self) -> SmtSort {
        self.sort
    }

    /// The least value of an integer constant, asserted as an axiom.
    #[must_use]
    pub fn lower(&self) -> Option<Int> {
        self.lower
    }

    /// The greatest value of an integer constant, asserted as an axiom.
    #[must_use]
    pub fn upper(&self) -> Option<Int> {
        self.upper
    }

    /// Whether a bound of the fact was left out because its magnitude
    /// exceeds [`MAX_BOUND_MAGNITUDE`].
    #[must_use]
    pub fn omits_bounds(&self) -> bool {
        self.omitted
    }

    /// The least and greatest value of an integer constant
    /// ([`crate::formal::Fact::lower`] and [`crate::formal::Fact::upper`]),
    /// also where [`Declaration::omits_bounds`] leaves a bound out of the
    /// axioms. A back end that writes such a constant in parts within
    /// these bounds needs no constant of large magnitude.
    #[must_use]
    pub fn range(&self) -> Option<(Int, Int)> {
        self.range
    }
}

/// The relation of a linear atom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FlatRel {
    /// The sum is at most the bound.
    Le,
    /// The sum equals the bound.
    Eq,
}

/// One node of the table. Every node refers only to nodes before it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FlatTerm {
    /// `true`.
    True,
    /// `false`.
    False,
    /// A Boolean constant.
    Var(FlatVar),
    /// An integer constant (a symbol fact) equals a code.
    Code {
        /// The constant.
        var: FlatVar,
        /// The code.
        code: u32,
    },
    /// `sum(coefficient * var) rel bound`: equal constants merged, no zero
    /// coefficient, no common divisor of the coefficients (the bound of an
    /// inequality is tightened accordingly; an equation the divisor does
    /// not divide is `false`). At least one term.
    Linear {
        /// The terms `(constant, coefficient)`, constants ascending.
        terms: Vec<(FlatVar, Int)>,
        /// The relation.
        rel: FlatRel,
        /// The right-hand side.
        bound: Int,
    },
    /// Negation.
    Not(FlatNode),
    /// Conjunction of at least two nodes.
    And(Vec<FlatNode>),
    /// Disjunction of at least two nodes.
    Or(Vec<FlatNode>),
}

/// An unnamed assertion: a domain formula of the specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Axiom {
    node: FlatNode,
    about: String,
}

impl Axiom {
    /// The node asserted.
    #[must_use]
    pub fn node(&self) -> FlatNode {
        self.node
    }

    /// What it says, in words ([`crate::formal::DomainFormula::about`]).
    #[must_use]
    pub fn about(&self) -> &str {
        &self.about
    }
}

/// A named assertion: one part of what the question asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    name: String,
    node: FlatNode,
    origin: usize,
}

impl Member {
    /// The name given to [`FlatBuilder::member`].
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The node asserted.
    #[must_use]
    pub fn node(&self) -> FlatNode {
        self.node
    }

    /// The position of the member in the problem it was split from
    /// ([`FlatProblem::split`]); its own position in an unsplit problem.
    #[must_use]
    pub fn origin(&self) -> usize {
        self.origin
    }
}

/// How much of the specification a problem keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SliceReport {
    facts_kept: usize,
    facts_total: usize,
    domain_kept: usize,
    domain_total: usize,
    nodes: usize,
    height: usize,
}

impl SliceReport {
    /// The facts declared.
    #[must_use]
    pub fn facts_kept(&self) -> usize {
        self.facts_kept
    }

    /// The facts of the specification.
    #[must_use]
    pub fn facts_total(&self) -> usize {
        self.facts_total
    }

    /// The domain formulas asserted as axioms.
    #[must_use]
    pub fn domain_kept(&self) -> usize {
        self.domain_kept
    }

    /// The domain formulas of the specification.
    #[must_use]
    pub fn domain_total(&self) -> usize {
        self.domain_total
    }

    /// The nodes of the problem.
    #[must_use]
    pub fn nodes(&self) -> usize {
        self.nodes
    }

    /// The height of the tallest node (a leaf has height 0).
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }
}

/// The value of every fact of `spec` in the empty case (a context that
/// knows nothing). It is a real case, so it satisfies every domain formula.
///
/// # Errors
///
/// As [`from_context`]; the empty case is inside every assumption, so in
/// practice none.
pub fn baseline(spec: &FormalSpec) -> Result<Assignment, FormalError> {
    from_context(spec, &CaseContext::default())
}

fn malformed(detail: impl Into<String>) -> FormalError {
    FormalError::Malformed {
        detail: detail.into(),
    }
}

fn full() -> FormalError {
    FormalError::LimitExceeded {
        what: "nodes of one flat problem".to_string(),
        limit: MAX_FLAT_NODES as u64,
    }
}

fn overflow() -> FormalError {
    FormalError::LimitExceeded {
        what: "an integer of a linear atom".to_string(),
        limit: u64::MAX,
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A table of flat terms with hash-consing and constant folding.
#[derive(Debug, Clone, Default)]
struct Table {
    terms: Vec<FlatTerm>,
    index: HashMap<FlatTerm, FlatNode>,
}

impl Table {
    fn intern(&mut self, term: FlatTerm) -> Result<FlatNode, FormalError> {
        if let Some(id) = self.index.get(&term) {
            return Ok(*id);
        }
        if self.terms.len() >= MAX_FLAT_NODES {
            return Err(full());
        }
        let id = FlatNode(u32::try_from(self.terms.len()).map_err(|_| full())?);
        self.index.insert(term.clone(), id);
        self.terms.push(term);
        Ok(id)
    }

    fn get(&self, node: FlatNode) -> Result<&FlatTerm, FormalError> {
        self.terms
            .get(node.index())
            .ok_or_else(|| malformed("a flat node out of range"))
    }

    fn constant(&mut self, value: bool) -> Result<FlatNode, FormalError> {
        self.intern(if value {
            FlatTerm::True
        } else {
            FlatTerm::False
        })
    }

    fn not(&mut self, a: FlatNode) -> Result<FlatNode, FormalError> {
        match self.get(a)? {
            FlatTerm::True => self.constant(false),
            FlatTerm::False => self.constant(true),
            FlatTerm::Not(inner) => Ok(*inner),
            _ => self.intern(FlatTerm::Not(a)),
        }
    }

    fn junction(&mut self, items: &[FlatNode], and: bool) -> Result<FlatNode, FormalError> {
        let mut flat: Vec<FlatNode> = Vec::with_capacity(items.len());
        for id in items {
            match (self.get(*id)?, and) {
                (FlatTerm::True, true) | (FlatTerm::False, false) => {}
                (FlatTerm::False, true) => return self.constant(false),
                (FlatTerm::True, false) => return self.constant(true),
                (FlatTerm::And(inner), true) | (FlatTerm::Or(inner), false) => {
                    flat.extend(inner.iter().copied());
                }
                _ => flat.push(*id),
            }
        }
        flat.sort_unstable();
        flat.dedup();
        for id in &flat {
            if let Ok(FlatTerm::Not(inner)) = self.get(*id)
                && flat.binary_search(inner).is_ok()
            {
                return self.constant(!and);
            }
        }
        match flat.len() {
            0 => self.constant(and),
            1 => Ok(flat[0]),
            _ => self.intern(if and {
                FlatTerm::And(flat)
            } else {
                FlatTerm::Or(flat)
            }),
        }
    }

    /// `sum rel bound`, merged and divided by the common divisor of the
    /// coefficients, with the bound of `<=` rounded down to an integer.
    fn linear(
        &mut self,
        terms: &[(FlatVar, i128)],
        rel: FlatRel,
        bound: i128,
    ) -> Result<FlatNode, FormalError> {
        let mut merged: BTreeMap<FlatVar, i128> = BTreeMap::new();
        for (v, c) in terms {
            let slot = merged.entry(*v).or_insert(0);
            *slot = slot.checked_add(*c).ok_or_else(overflow)?;
        }
        merged.retain(|_, c| *c != 0);
        if merged.is_empty() {
            return self.constant(match rel {
                FlatRel::Le => 0 <= bound,
                FlatRel::Eq => 0 == bound,
            });
        }
        let g = merged.values().fold(0u128, |g, c| gcd(g, c.unsigned_abs()));
        let g = i128::try_from(g).map_err(|_| overflow())?.max(1);
        let bound = match rel {
            FlatRel::Eq if bound % g != 0 => return self.constant(false),
            FlatRel::Eq => bound / g,
            FlatRel::Le => bound.div_euclid(g),
        };
        self.intern(FlatTerm::Linear {
            terms: merged
                .into_iter()
                .map(|(v, c)| (v, Int::new(c / g)))
                .collect(),
            rel,
            bound: Int::new(bound),
        })
    }
}

/// Builds a [`FlatProblem`] from formulas of one specification.
///
/// Formulas of the specification are imported with
/// [`FlatBuilder::formula`]; new nodes are combined with
/// [`FlatBuilder::not`], [`FlatBuilder::and`] and [`FlatBuilder::or`]; the
/// question is stated by [`FlatBuilder::member`]s. Nothing recurses: the
/// formulas of a specification refer only to earlier ones and are imported
/// in that order.
#[derive(Debug, Clone)]
pub struct FlatBuilder<'a> {
    spec: &'a FormalSpec,
    table: Table,
    imported: HashMap<FormulaId, FlatNode>,
    vars: Vec<FactId>,
    var_of: HashMap<FactId, FlatVar>,
    members: Vec<Member>,
}

impl<'a> FlatBuilder<'a> {
    /// An empty problem over the facts of `spec`.
    #[must_use]
    pub fn new(spec: &'a FormalSpec) -> Self {
        Self {
            spec,
            table: Table::default(),
            imported: HashMap::new(),
            vars: Vec::new(),
            var_of: HashMap::new(),
            members: Vec::new(),
        }
    }

    fn var(&mut self, fact: FactId, want: Sort) -> Result<FlatVar, FormalError> {
        let found = self
            .spec
            .schema()
            .get(fact)
            .ok_or_else(|| malformed(format!("fact {} is not in the schema", fact.index())))?;
        let fits = match want {
            Sort::Prop => found.sort() == Sort::Prop,
            Sort::Symbol => found.sort() == Sort::Symbol,
            _ => found.sort() != Sort::Prop,
        };
        if !fits {
            return Err(malformed(format!(
                "fact {} is used with the wrong sort",
                found.name()
            )));
        }
        if let Some(v) = self.var_of.get(&fact) {
            return Ok(*v);
        }
        let v = FlatVar(u32::try_from(self.vars.len()).map_err(|_| full())?);
        self.vars.push(fact);
        self.var_of.insert(fact, v);
        Ok(v)
    }

    /// The node for formula `id` of the specification, with everything it
    /// is built from.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when `id` or a node it refers to is not
    /// in the specification, or a fact is used with the wrong sort;
    /// [`FormalError::LimitExceeded`] when the problem is full or an
    /// integer leaves the range of [`Int`].
    pub fn formula(&mut self, id: FormulaId) -> Result<FlatNode, FormalError> {
        if let Some(node) = self.imported.get(&id) {
            return Ok(*node);
        }
        let pool = self.spec.formulas();
        // The nodes `id` is built from, collected without recursion; the
        // pool refers only backwards, so ascending order is a valid order
        // of import.
        let mut needed: BTreeSet<usize> = BTreeSet::new();
        let mut todo = vec![id];
        while let Some(next) = todo.pop() {
            if self.imported.contains_key(&next) || !needed.insert(next.index()) {
                continue;
            }
            let node = pool
                .node(next)
                .ok_or_else(|| malformed("a formula outside the specification"))?;
            let mut refer = |child: &FormulaId| -> Result<(), FormalError> {
                if child.index() >= next.index() {
                    return Err(malformed("a formula refers forward"));
                }
                todo.push(*child);
                Ok(())
            };
            match node {
                Formula::Not(a) => refer(a)?,
                Formula::And(items) | Formula::Or(items) => {
                    for item in items {
                        refer(item)?;
                    }
                }
                _ => {}
            }
        }
        for index in needed {
            let fid = FormulaId(u32::try_from(index).map_err(|_| full())?);
            let node = pool
                .node(fid)
                .ok_or_else(|| malformed("a formula outside the specification"))?
                .clone();
            let child = |b: &Self, c: &FormulaId| {
                b.imported
                    .get(c)
                    .copied()
                    .ok_or_else(|| malformed("a formula refers to one not imported"))
            };
            let flat = match &node {
                Formula::True => self.table.constant(true)?,
                Formula::False => self.table.constant(false)?,
                Formula::Prop(f) => {
                    let v = self.var(*f, Sort::Prop)?;
                    self.table.intern(FlatTerm::Var(v))?
                }
                Formula::IsSymbol { fact, code } => {
                    let v = self.var(*fact, Sort::Symbol)?;
                    self.table.intern(FlatTerm::Code {
                        var: v,
                        code: *code,
                    })?
                }
                Formula::Linear { terms, rel, bound } => {
                    let mut flat_terms = Vec::with_capacity(terms.len());
                    for (f, c) in terms {
                        flat_terms.push((self.var(*f, Sort::Int)?, c.get()));
                    }
                    let rel = match rel {
                        Rel::Le => FlatRel::Le,
                        Rel::Eq => FlatRel::Eq,
                    };
                    self.table.linear(&flat_terms, rel, bound.get())?
                }
                Formula::Not(a) => {
                    let a = child(self, a)?;
                    self.table.not(a)?
                }
                Formula::And(items) | Formula::Or(items) => {
                    let items = items
                        .iter()
                        .map(|c| child(self, c))
                        .collect::<Result<Vec<_>, _>>()?;
                    self.table
                        .junction(&items, matches!(node, Formula::And(_)))?
                }
            };
            self.imported.insert(fid, flat);
        }
        self.imported
            .get(&id)
            .copied()
            .ok_or_else(|| malformed("a formula was not imported"))
    }

    /// "`fact` has the value `value`": a Boolean constant or its negation,
    /// or an equation. Used to pin a question to a known case.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when the fact is not in the schema or
    /// the value is of the wrong sort; [`FormalError::LimitExceeded`] when
    /// the problem is full.
    pub fn equals(&mut self, fact: FactId, value: Value) -> Result<FlatNode, FormalError> {
        match value {
            Value::Bool(b) => {
                let v = self.var(fact, Sort::Prop)?;
                let p = self.table.intern(FlatTerm::Var(v))?;
                if b { Ok(p) } else { self.table.not(p) }
            }
            Value::Int(n) => {
                let v = self.var(fact, Sort::Int)?;
                self.table.linear(&[(v, 1)], FlatRel::Eq, n.get())
            }
        }
    }

    /// The constant `value`.
    ///
    /// # Errors
    ///
    /// [`FormalError::LimitExceeded`] when the problem is full.
    pub fn constant(&mut self, value: bool) -> Result<FlatNode, FormalError> {
        self.table.constant(value)
    }

    /// The node at `node`, when it is a node of this builder.
    #[must_use]
    pub fn term(&self, node: FlatNode) -> Option<&FlatTerm> {
        self.table.terms.get(node.index())
    }

    /// The negation of `a`.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when `a` is not a node of this builder.
    pub fn not(&mut self, a: FlatNode) -> Result<FlatNode, FormalError> {
        self.table.not(a)
    }

    /// The conjunction of `items` (flattened, folded, without duplicates).
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when an item is not a node of this
    /// builder.
    pub fn and(&mut self, items: &[FlatNode]) -> Result<FlatNode, FormalError> {
        self.table.junction(items, true)
    }

    /// The disjunction of `items`.
    ///
    /// # Errors
    ///
    /// As [`FlatBuilder::and`].
    pub fn or(&mut self, items: &[FlatNode]) -> Result<FlatNode, FormalError> {
        self.table.junction(items, false)
    }

    /// `a` if and only if `b`.
    ///
    /// # Errors
    ///
    /// As [`FlatBuilder::and`].
    pub fn iff(&mut self, a: FlatNode, b: FlatNode) -> Result<FlatNode, FormalError> {
        let na = self.not(a)?;
        let nb = self.not(b)?;
        let ab = self.or(&[na, b])?;
        let ba = self.or(&[nb, a])?;
        self.and(&[ab, ba])
    }

    /// Adds a named member; returns its position.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when `node` is not a node of this
    /// builder.
    pub fn member(
        &mut self,
        name: impl Into<String>,
        node: FlatNode,
    ) -> Result<usize, FormalError> {
        self.table.get(node)?;
        let origin = self.members.len();
        self.members.push(Member {
            name: name.into(),
            node,
            origin,
        });
        Ok(origin)
    }

    /// The problem: the members, the facts they mention closed under the
    /// domain formulas, and those domain formulas as axioms.
    ///
    /// # Errors
    ///
    /// As [`FlatBuilder::formula`] for the domain formulas.
    pub fn finish(mut self) -> Result<FlatProblem, FormalError> {
        let spec = self.spec;
        let pool = spec.formulas();
        let domain = spec.domain();
        let mut facts_of_domain = Vec::with_capacity(domain.len());
        for d in domain {
            facts_of_domain.push(pool.facts_of(&[d.formula()])?);
        }
        let mut kept = vec![false; domain.len()];
        let mut axioms = Vec::new();
        loop {
            let mut changed = false;
            for (i, facts) in facts_of_domain.iter().enumerate() {
                if kept[i] || !facts.iter().any(|f| self.var_of.contains_key(f)) {
                    continue;
                }
                kept[i] = true;
                changed = true;
                let node = self.formula(domain[i].formula())?;
                axioms.push(Axiom {
                    node,
                    about: domain[i].about().to_string(),
                });
            }
            if !changed {
                break;
            }
        }
        // What the evaluator itself guarantees: a `Custom` condition is
        // never decided (it is an error in every context), so the
        // "decided" fact of an abstraction of one is false in every case.
        let mut never_decided = Vec::new();
        for fact in &self.vars {
            if let Some(f) = spec.schema().get(*fact)
                && let Origin::AbstractionDecided { id } = f.origin()
                && spec.abstractions().iter().any(|a| {
                    a.id() == id && matches!(a.condition(), crate::Condition::Custom { .. })
                })
            {
                never_decided.push((*fact, f.name().to_string()));
            }
        }
        for (fact, name) in never_decided {
            let node = self.equals(fact, Value::Bool(false))?;
            axioms.push(Axiom {
                node,
                about: format!("{name}: the evaluator never decides a Custom condition"),
            });
        }
        let schema = spec.schema();
        let mut declarations = Vec::with_capacity(self.vars.len());
        for fact in &self.vars {
            let found = schema
                .get(*fact)
                .ok_or_else(|| malformed("a declared fact is not in the schema"))?;
            let fits = |n: Int| n.get().unsigned_abs() <= MAX_BOUND_MAGNITUDE.unsigned_abs();
            let (sort, lower, upper) = match found.sort() {
                Sort::Prop => (SmtSort::Bool, None, None),
                _ => (
                    SmtSort::Int,
                    Some(found.lower()).filter(|n| fits(*n)),
                    Some(found.upper()).filter(|n| fits(*n)),
                ),
            };
            let omitted = sort == SmtSort::Int && (lower.is_none() || upper.is_none());
            declarations.push(Declaration {
                fact: *fact,
                name: found.name().to_string(),
                sort,
                lower,
                upper,
                omitted,
                range: (sort == SmtSort::Int).then(|| (found.lower(), found.upper())),
            });
        }
        let mut abstractions = BTreeSet::new();
        for d in &declarations {
            if let Some(f) = schema.get(d.fact)
                && let Origin::AbstractionDecided { id } | Origin::AbstractionHolds { id } =
                    f.origin()
            {
                abstractions.insert(id.clone());
            }
        }
        // An assumption about an attribute is kept when any declared fact
        // is about that attribute (its text, its number, its integer):
        // a domain formula about the text alone can rest on it too.
        let assumptions = spec
            .assumptions()
            .iter()
            .filter_map(|a| {
                let key = schema
                    .facts()
                    .iter()
                    .find(|f| f.name() == a.fact())
                    .and_then(|f| attribute_key(f.origin()));
                let about: Vec<String> = declarations
                    .iter()
                    .filter(|d| {
                        d.name == a.fact()
                            || schema
                                .get(d.fact)
                                .is_some_and(|f| key.is_some() && attribute_key(f.origin()) == key)
                    })
                    .map(|d| d.name.clone())
                    .collect();
                (!about.is_empty()).then(|| (about, a.text().to_string()))
            })
            .collect();
        let mut problem = FlatProblem {
            declarations,
            terms: self.table.terms,
            axioms,
            members: self.members,
            abstractions: abstractions.into_iter().collect(),
            assumptions,
            report: SliceReport {
                facts_kept: self.vars.len(),
                facts_total: schema.len(),
                domain_kept: kept.iter().filter(|k| **k).count(),
                domain_total: domain.len(),
                nodes: 0,
                height: 0,
            },
        };
        problem.report.nodes = problem.terms.len();
        problem.report.height = problem.heights()?.into_iter().max().unwrap_or(0);
        Ok(problem)
    }
}

/// The problem a solver is given for one question; see the module
/// documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatProblem {
    declarations: Vec<Declaration>,
    terms: Vec<FlatTerm>,
    axioms: Vec<Axiom>,
    members: Vec<Member>,
    abstractions: Vec<String>,
    /// For each assumption about an attribute some declared fact is
    /// about: the names of those declared facts, and the text.
    assumptions: Vec<(Vec<String>, String)>,
    report: SliceReport,
}

impl FlatProblem {
    /// The declared constants.
    #[must_use]
    pub fn declarations(&self) -> &[Declaration] {
        &self.declarations
    }

    /// The nodes; every node refers only to nodes before it.
    #[must_use]
    pub fn terms(&self) -> &[FlatTerm] {
        &self.terms
    }

    /// The node at `node`.
    #[must_use]
    pub fn term(&self, node: FlatNode) -> Option<&FlatTerm> {
        self.terms.get(node.index())
    }

    /// The unnamed assertions (domain formulas).
    #[must_use]
    pub fn axioms(&self) -> &[Axiom] {
        &self.axioms
    }

    /// The named assertions.
    #[must_use]
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The identities of the abstractions whose facts the problem declares
    /// ([`crate::formal::Abstraction::id`]). A conclusion about all cases
    /// drawn from this problem holds only modulo them.
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// The assumptions ([`crate::formal::Assumption::text`]) about the
    /// attributes of the facts the problem declares. A conclusion about all
    /// cases holds only for the cases inside them. A question whose formula
    /// folded to a constant can declare no fact of an attribute it still
    /// depends on: [`FormalSpec::assumptions_of`] gives the assumptions of
    /// the statutes themselves, and a back end reports the union.
    #[must_use]
    pub fn assumptions(&self) -> Vec<String> {
        self.assumptions.iter().map(|(_, t)| t.clone()).collect()
    }

    /// How much of the specification the problem keeps.
    #[must_use]
    pub fn slice(&self) -> SliceReport {
        self.report
    }

    /// The height of every node, in the order of [`FlatProblem::terms`].
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers forward.
    pub fn heights(&self) -> Result<Vec<usize>, FormalError> {
        let mut heights: Vec<usize> = Vec::with_capacity(self.terms.len());
        for term in &self.terms {
            let of = |n: &FlatNode| {
                heights
                    .get(n.index())
                    .copied()
                    .ok_or_else(|| malformed("a flat node refers forward"))
            };
            let h = match term {
                FlatTerm::Not(a) => of(a)? + 1,
                FlatTerm::And(items) | FlatTerm::Or(items) => {
                    let mut h = 0;
                    for i in items {
                        h = h.max(of(i)?);
                    }
                    h + 1
                }
                _ => 0,
            };
            heights.push(h);
        }
        Ok(heights)
    }

    /// The value of every node when the declared constants have `values`
    /// (`values[i]` for declaration `i`).
    ///
    /// # Errors
    ///
    /// [`FormalError::BadAssignment`] when a value is missing or of the
    /// wrong sort; [`FormalError::Malformed`] when a node refers forward;
    /// [`FormalError::LimitExceeded`] when a sum leaves the range of
    /// [`Int`].
    pub fn evaluate(&self, values: &[Value]) -> Result<Vec<bool>, FormalError> {
        if values.len() != self.declarations.len() {
            return Err(FormalError::BadAssignment {
                detail: format!(
                    "{} values for {} declarations",
                    values.len(),
                    self.declarations.len()
                ),
            });
        }
        let bad = |v: FlatVar| FormalError::BadAssignment {
            detail: format!("declaration {} has a value of the wrong sort", v.index()),
        };
        let int = |v: FlatVar| match values.get(v.index()) {
            Some(Value::Int(n)) => Ok(n.get()),
            _ => Err(bad(v)),
        };
        let mut out: Vec<bool> = Vec::with_capacity(self.terms.len());
        for term in &self.terms {
            let earlier = |n: &FlatNode| {
                out.get(n.index())
                    .copied()
                    .ok_or_else(|| malformed("a flat node refers forward"))
            };
            let value = match term {
                FlatTerm::True => true,
                FlatTerm::False => false,
                FlatTerm::Var(v) => match values.get(v.index()) {
                    Some(Value::Bool(b)) => *b,
                    _ => return Err(bad(*v)),
                },
                FlatTerm::Code { var, code } => int(*var)? == i128::from(*code),
                FlatTerm::Linear { terms, rel, bound } => {
                    let mut sum = 0i128;
                    for (v, c) in terms {
                        sum = c
                            .get()
                            .checked_mul(int(*v)?)
                            .and_then(|p| sum.checked_add(p))
                            .ok_or_else(overflow)?;
                    }
                    match rel {
                        FlatRel::Le => sum <= bound.get(),
                        FlatRel::Eq => sum == bound.get(),
                    }
                }
                FlatTerm::Not(a) => !earlier(a)?,
                FlatTerm::And(items) => {
                    let mut all = true;
                    for i in items {
                        all &= earlier(i)?;
                    }
                    all
                }
                FlatTerm::Or(items) => {
                    let mut any = false;
                    for i in items {
                        any |= earlier(i)?;
                    }
                    any
                }
            };
            out.push(value);
        }
        Ok(out)
    }

    /// Whether `values` respect the bounds of every declaration and every
    /// axiom: the conditions under which a model of this problem is a
    /// model at all.
    ///
    /// # Errors
    ///
    /// As [`FlatProblem::evaluate`].
    pub fn admits(&self, values: &[Value]) -> Result<bool, FormalError> {
        let nodes = self.evaluate(values)?;
        let bounded = self
            .declarations
            .iter()
            .zip(values)
            .all(|(d, v)| match (d.sort, v) {
                (SmtSort::Bool, Value::Bool(_)) => true,
                (SmtSort::Int, Value::Int(n)) => {
                    d.lower.is_none_or(|lo| lo <= *n) && d.upper.is_none_or(|hi| *n <= hi)
                }
                _ => false,
            });
        Ok(bounded
            && self
                .axioms
                .iter()
                .all(|a| nodes.get(a.node.index()).copied() == Some(true)))
    }

    /// The values of the declared constants in `assignment`.
    ///
    /// # Errors
    ///
    /// [`FormalError::BadAssignment`] when the assignment has no value for
    /// a declared fact.
    pub fn values_of(&self, assignment: &Assignment) -> Result<Vec<Value>, FormalError> {
        self.declarations
            .iter()
            .map(|d| {
                assignment
                    .get(d.fact)
                    .ok_or_else(|| FormalError::BadAssignment {
                        detail: format!("no value for fact {}", d.name),
                    })
            })
            .collect()
    }

    /// Writes `values` (from a solver; `None` where it left a constant
    /// open) over `assignment`, which should start as [`baseline`]. An open
    /// constant keeps its baseline value. Returns how many were open.
    ///
    /// # Errors
    ///
    /// [`FormalError::BadAssignment`] when the lengths differ or a fact of
    /// a declaration is not in the assignment.
    pub fn apply(
        &self,
        assignment: &mut Assignment,
        values: &[Option<Value>],
    ) -> Result<usize, FormalError> {
        if values.len() != self.declarations.len() {
            return Err(FormalError::BadAssignment {
                detail: format!(
                    "{} values for {} declarations",
                    values.len(),
                    self.declarations.len()
                ),
            });
        }
        let mut open = 0;
        for (d, v) in self.declarations.iter().zip(values) {
            match v {
                Some(v) => {
                    if !assignment.set(d.fact, *v) {
                        return Err(FormalError::BadAssignment {
                            detail: format!("no fact {} in the assignment", d.name),
                        });
                    }
                }
                None => open += 1,
            }
        }
        Ok(open)
    }

    /// The same problem with one more axiom: not all of `values` at once
    /// (`(constant, value)` pairs). Used to ask a solver for a different
    /// model.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a constant is not declared or a
    /// value is of the wrong sort; [`FormalError::LimitExceeded`] when the
    /// problem is full.
    pub fn blocking(&self, values: &[(FlatVar, Value)]) -> Result<FlatProblem, FormalError> {
        let mut table = Table {
            terms: self.terms.clone(),
            index: self
                .terms
                .iter()
                .enumerate()
                .map(|(i, t)| (t.clone(), FlatNode(i as u32)))
                .collect(),
        };
        let mut differs = Vec::with_capacity(values.len());
        for (v, value) in values {
            let d = self
                .declarations
                .get(v.index())
                .ok_or_else(|| malformed("blocking a constant that is not declared"))?;
            let same = match (d.sort, value) {
                (SmtSort::Bool, Value::Bool(b)) => {
                    let p = table.intern(FlatTerm::Var(*v))?;
                    if *b { p } else { table.not(p)? }
                }
                (SmtSort::Int, Value::Int(n)) => table.linear(&[(*v, 1)], FlatRel::Eq, n.get())?,
                _ => return Err(malformed("blocking with a value of the wrong sort")),
            };
            differs.push(table.not(same)?);
        }
        let node = table.junction(&differs, false)?;
        let mut out = self.clone();
        out.terms = table.terms;
        out.axioms.push(Axiom {
            node,
            about: "not the model found before".to_string(),
        });
        out.report.nodes = out.terms.len();
        out.report.height = out.heights()?.into_iter().max().unwrap_or(0);
        Ok(out)
    }

    /// The nodes reachable from `roots`, as a mark per node.
    fn reachable(&self, roots: &[FlatNode]) -> Result<Vec<bool>, FormalError> {
        let mut mark = vec![false; self.terms.len()];
        let mut todo: Vec<FlatNode> = roots.to_vec();
        while let Some(n) = todo.pop() {
            let slot = mark
                .get_mut(n.index())
                .ok_or_else(|| malformed("a flat node out of range"))?;
            if *slot {
                continue;
            }
            *slot = true;
            match self.term(n) {
                Some(FlatTerm::Not(a)) => todo.push(*a),
                Some(FlatTerm::And(items) | FlatTerm::Or(items)) => todo.extend(items),
                _ => {}
            }
        }
        Ok(mark)
    }

    fn vars_of(&self, root: FlatNode) -> Result<BTreeSet<FlatVar>, FormalError> {
        let mark = self.reachable(&[root])?;
        let mut vars = BTreeSet::new();
        for (t, _) in self.terms.iter().zip(&mark).filter(|(_, m)| **m) {
            match t {
                FlatTerm::Var(v) | FlatTerm::Code { var: v, .. } => {
                    vars.insert(*v);
                }
                FlatTerm::Linear { terms, .. } => vars.extend(terms.iter().map(|(v, _)| *v)),
                _ => {}
            }
        }
        Ok(vars)
    }

    /// Cuts the problem into components that share no declared constant:
    /// two members are in one component when their nodes, or the axioms
    /// that tie their constants together, mention a common constant. The
    /// conjunction of all members has a solution exactly when every
    /// component has one, and a solution of the whole is the solutions of
    /// the components side by side. [`Member::origin`] of each member of
    /// a component is its position in `self`.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range.
    pub fn split(&self) -> Result<Vec<FlatProblem>, FormalError> {
        let n = self.declarations.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }
        let mut join = |vars: &BTreeSet<FlatVar>| {
            let mut it = vars.iter();
            if let Some(first) = it.next() {
                let root = find(&mut parent, first.index());
                for v in it {
                    let r = find(&mut parent, v.index());
                    parent[r] = root;
                }
            }
        };
        let mut member_vars = Vec::with_capacity(self.members.len());
        for m in &self.members {
            let vars = self.vars_of(m.node)?;
            join(&vars);
            member_vars.push(vars);
        }
        let mut axiom_vars = Vec::with_capacity(self.axioms.len());
        for a in &self.axioms {
            let vars = self.vars_of(a.node)?;
            join(&vars);
            axiom_vars.push(vars);
        }
        // Components, keyed by the root of their constants; members without
        // constants (constant formulas) form a component of their own.
        let mut groups: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
        for (i, vars) in member_vars.iter().enumerate() {
            let key = vars.iter().next().map(|v| find(&mut parent, v.index()));
            groups.entry(key).or_default().push(i);
        }
        let mut out = Vec::with_capacity(groups.len());
        for (key, members) in groups {
            let axioms: Vec<usize> = axiom_vars
                .iter()
                .enumerate()
                .filter(|(_, vars)| {
                    key.is_some()
                        && vars
                            .iter()
                            .next()
                            .is_some_and(|v| Some(find(&mut parent, v.index())) == key)
                })
                .map(|(i, _)| i)
                .collect();
            let vars: BTreeSet<usize> = match key {
                Some(root) => (0..n).filter(|v| find(&mut parent, *v) == root).collect(),
                None => BTreeSet::new(),
            };
            out.push(self.restrict(&members, &axioms, &vars)?);
        }
        Ok(out)
    }

    /// The sub-problem of the given members, axioms and constants,
    /// renumbered.
    fn restrict(
        &self,
        members: &[usize],
        axioms: &[usize],
        vars: &BTreeSet<usize>,
    ) -> Result<FlatProblem, FormalError> {
        let var_map: HashMap<usize, FlatVar> = vars
            .iter()
            .enumerate()
            .map(|(new, old)| (*old, FlatVar(new as u32)))
            .collect();
        let roots: Vec<FlatNode> = members
            .iter()
            .filter_map(|m| self.members.get(*m).map(|m| m.node))
            .chain(
                axioms
                    .iter()
                    .filter_map(|a| self.axioms.get(*a).map(|a| a.node)),
            )
            .collect();
        let mark = self.reachable(&roots)?;
        let mut node_map: HashMap<usize, FlatNode> = HashMap::new();
        let mut terms = Vec::new();
        let var = |v: &FlatVar| {
            var_map
                .get(&v.index())
                .copied()
                .ok_or_else(|| malformed("a constant outside its component"))
        };
        for (i, t) in self.terms.iter().enumerate() {
            if !mark[i] {
                continue;
            }
            let node = |n: &FlatNode| {
                node_map
                    .get(&n.index())
                    .copied()
                    .ok_or_else(|| malformed("a node outside its component"))
            };
            let renamed = match t {
                FlatTerm::True => FlatTerm::True,
                FlatTerm::False => FlatTerm::False,
                FlatTerm::Var(v) => FlatTerm::Var(var(v)?),
                FlatTerm::Code { var: v, code } => FlatTerm::Code {
                    var: var(v)?,
                    code: *code,
                },
                FlatTerm::Linear {
                    terms: ts,
                    rel,
                    bound,
                } => FlatTerm::Linear {
                    terms: ts
                        .iter()
                        .map(|(v, c)| Ok((var(v)?, *c)))
                        .collect::<Result<_, FormalError>>()?,
                    rel: *rel,
                    bound: *bound,
                },
                FlatTerm::Not(a) => FlatTerm::Not(node(a)?),
                FlatTerm::And(items) => {
                    FlatTerm::And(items.iter().map(node).collect::<Result<_, _>>()?)
                }
                FlatTerm::Or(items) => {
                    FlatTerm::Or(items.iter().map(node).collect::<Result<_, _>>()?)
                }
            };
            node_map.insert(i, FlatNode(terms.len() as u32));
            terms.push(renamed);
        }
        let node = |n: FlatNode| {
            node_map
                .get(&n.index())
                .copied()
                .ok_or_else(|| malformed("a node outside its component"))
        };
        let declarations: Vec<Declaration> = vars
            .iter()
            .filter_map(|v| self.declarations.get(*v).cloned())
            .collect();
        let assumptions = self
            .assumptions
            .iter()
            .filter(|(about, _)| declarations.iter().any(|d| about.contains(&d.name)))
            .cloned()
            .collect();
        let mut problem = FlatProblem {
            abstractions: self.abstractions_of(&declarations),
            assumptions,
            declarations,
            terms,
            axioms: axioms
                .iter()
                .filter_map(|a| self.axioms.get(*a))
                .map(|a| {
                    Ok(Axiom {
                        node: node(a.node)?,
                        about: a.about.clone(),
                    })
                })
                .collect::<Result<_, FormalError>>()?,
            members: members
                .iter()
                .filter_map(|m| self.members.get(*m).map(|x| (*m, x)))
                .map(|(i, m)| {
                    Ok(Member {
                        name: m.name.clone(),
                        node: node(m.node)?,
                        origin: i,
                    })
                })
                .collect::<Result<_, FormalError>>()?,
            report: SliceReport {
                facts_kept: vars.len(),
                facts_total: self.report.facts_total,
                domain_kept: axioms.len(),
                domain_total: self.report.domain_total,
                nodes: 0,
                height: 0,
            },
        };
        problem.report.nodes = problem.terms.len();
        problem.report.height = problem.heights()?.into_iter().max().unwrap_or(0);
        Ok(problem)
    }

    fn abstractions_of(&self, declarations: &[Declaration]) -> Vec<String> {
        self.abstractions
            .iter()
            .filter(|id| {
                let decided = Origin::AbstractionDecided { id: (*id).clone() }.name();
                let holds = Origin::AbstractionHolds { id: (*id).clone() }.name();
                declarations
                    .iter()
                    .any(|d| d.name == decided || d.name == holds)
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn linear_atoms_are_merged_and_tightened_over_the_integers() {
        let (x, y) = (FlatVar(0), FlatVar(1));
        let mut t = Table::default();
        // 4x + 6y <= 9  <=>  2x + 3y <= 4
        let a = t.linear(&[(y, 6), (x, 4)], FlatRel::Le, 9).expect("fits");
        assert_eq!(
            t.get(a).expect("in the table"),
            &FlatTerm::Linear {
                terms: vec![(x, Int::new(2)), (y, Int::new(3))],
                rel: FlatRel::Le,
                bound: Int::new(4)
            }
        );
        // 2x <= -1  <=>  x <= -1 (floor of -1/2)
        let b = t.linear(&[(x, 2)], FlatRel::Le, -1).expect("fits");
        assert_eq!(
            t.get(b).expect("in the table"),
            &FlatTerm::Linear {
                terms: vec![(x, Int::new(1))],
                rel: FlatRel::Le,
                bound: Int::new(-1)
            }
        );
        // 2x + 2y = 5 has no integer solution: the spike's hanging atom.
        let c = t.linear(&[(x, 2), (y, 2)], FlatRel::Eq, 5).expect("fits");
        assert_eq!(t.get(c).expect("in the table"), &FlatTerm::False);
        // x - x <= -1 is a constant.
        let d = t.linear(&[(x, 1), (x, -1)], FlatRel::Le, -1).expect("fits");
        assert_eq!(t.get(d).expect("in the table"), &FlatTerm::False);
        // Overflow is an error, never a wrong atom.
        assert!(matches!(
            t.linear(&[(x, i128::MAX), (x, 1)], FlatRel::Le, 0),
            Err(FormalError::LimitExceeded { .. })
        ));
    }

    #[test]
    fn junctions_fold_like_the_pool() {
        let mut t = Table::default();
        let a = t.intern(FlatTerm::Var(FlatVar(0))).expect("fits");
        let b = t.intern(FlatTerm::Var(FlatVar(1))).expect("fits");
        let na = t.not(a).expect("fits");
        assert_eq!(t.not(na).expect("fits"), a);
        let ab = t.junction(&[a, b], true).expect("fits");
        assert_eq!(t.junction(&[b, ab, a], true).expect("fits"), ab);
        let never = t.junction(&[a, na], true).expect("fits");
        assert_eq!(t.get(never).expect("in the table"), &FlatTerm::False);
        let always = t.junction(&[a, na], false).expect("fits");
        assert_eq!(t.get(always).expect("in the table"), &FlatTerm::True);
    }
}
