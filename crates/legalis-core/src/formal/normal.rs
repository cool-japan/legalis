//! Normal forms and identities of formulas and specifications.
//!
//! * [`FormulaPool::nnf`] - negation normal form: negations stand only on
//!   atoms.
//! * [`FormulaPool::substitute`] - a formula with some facts replaced by
//!   their values, simplified.
//! * [`FormulaPool::facts_of`] - the facts a formula depends on (the slice
//!   an engine needs).
//! * [`FormulaPool::size`] and [`FormulaPool::tree_size`] - size measures.
//! * [`FormalSpec::digests`] - structural hashes, stable across runs,
//!   machines and the order in which statutes were lowered.
//! * [`FormalSpec::relevant_facts`] - the facts the statutes depend on.
//! * [`FormalSpec::assumptions_of`] - the assumptions a statement about
//!   some statutes depends on.
//! * [`FormalSpec::normalized`] - the normal form of a specification:
//!   reduced to what the statutes depend on, facts by name, nodes by
//!   height and digest.
//!
//! ```
//! use legalis_core::formal::lower;
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let s = |id: &str, age: u32| {
//!     Statute::new(id, "t", Effect::new(EffectType::Grant, "g"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
//!         .with_precondition(Condition::has_attribute("citizen"))
//! };
//! let ab = lower(&[s("a", 18), s("b", 21)]).unwrap().into_spec();
//! let ba = lower(&[s("b", 21), s("a", 18)]).unwrap().into_spec();
//! // The same statute has the same structural hash in both.
//! let (da, db) = (ab.digests().unwrap(), ba.digests().unwrap());
//! assert_eq!(
//!     da.reading(ab.statutes()[0].applicability()),
//!     db.reading(ba.statutes()[1].applicability()),
//! );
//! assert_eq!(ab.normalized().unwrap().schema(), ba.normalized().unwrap().schema());
//! ```

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as Json, json};

use super::error::{FormalError, hashing, malformed};
use super::eval::Value;
use super::fact::{Fact, FactId, FactSchema, Origin};
use super::formula::{Cmp, Formula, FormulaId, FormulaPool, Rel};
use super::number::Int;
use super::reading::{Reading, ReadingId};
use super::spec::{Assumption, Builder, DomainFormula, ExceptionSpec, FormalSpec, StatuteSpec};

/// The attribute a fact is about, for the facts read from
/// `get_attribute`.
pub(crate) fn attribute_key(origin: &Origin) -> Option<&str> {
    match origin {
        Origin::AttributePresent { key }
        | Origin::AttributeSymbol { key }
        | Origin::AttributeMatches { key, .. }
        | Origin::NumberKnown { key }
        | Origin::NumberCell { key }
        | Origin::NumberInteger { key } => Some(key),
        _ => None,
    }
}

/// The domain tag of formula digests.
pub const FORMULA_DOMAIN: &str = "legalis/core/formal/formula/v1";
/// The domain tag of reading digests.
pub const READING_DOMAIN: &str = "legalis/core/formal/reading/v1";
/// The domain tag of the digests of what one statute means.
pub const STATUTE_DOMAIN: &str = "legalis/core/formal/statute/v1";
/// The domain tag of specification digests.
pub const SPEC_DOMAIN: &str = "legalis/core/formal/spec/v1";

fn out_of_range() -> FormalError {
    malformed("a formula refers forward or out of range")
}

impl FormulaPool {
    /// The nodes `id` is built from, itself included, as a mask over the
    /// pool.
    fn reachable(&self, roots: &[FormulaId]) -> Result<Vec<bool>, FormalError> {
        let mut mark = vec![false; self.len()];
        for r in roots {
            *mark.get_mut(r.index()).ok_or_else(out_of_range)? = true;
        }
        for i in (0..self.len()).rev() {
            if !mark[i] {
                continue;
            }
            let children: &[FormulaId] = match &self.nodes()[i] {
                Formula::Not(a) => std::slice::from_ref(a),
                Formula::And(v) | Formula::Or(v) => v,
                _ => &[],
            };
            for c in children {
                if c.index() >= i {
                    return Err(out_of_range());
                }
                mark[c.index()] = true;
            }
        }
        Ok(mark)
    }

    /// The facts under one formula, visiting only its own nodes.
    fn facts_under(&self, root: FormulaId) -> Result<BTreeSet<FactId>, FormalError> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![root];
        let mut facts = BTreeSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id.index()) {
                continue;
            }
            match self.node(id).ok_or_else(out_of_range)? {
                Formula::Prop(f) | Formula::IsSymbol { fact: f, .. } => {
                    facts.insert(*f);
                }
                Formula::Linear { terms, .. } => facts.extend(terms.iter().map(|(f, _)| *f)),
                Formula::Not(a) => todo.push(*a),
                Formula::And(v) | Formula::Or(v) => todo.extend(v.iter().copied()),
                Formula::True | Formula::False => {}
            }
        }
        Ok(facts)
    }

    /// The facts the formulas `roots` depend on.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range.
    pub fn facts_of(&self, roots: &[FormulaId]) -> Result<BTreeSet<FactId>, FormalError> {
        let mark = self.reachable(roots)?;
        let mut facts = BTreeSet::new();
        for (node, _) in self.nodes().iter().zip(&mark).filter(|(_, m)| **m) {
            match node {
                Formula::Prop(f) | Formula::IsSymbol { fact: f, .. } => {
                    facts.insert(*f);
                }
                Formula::Linear { terms, .. } => facts.extend(terms.iter().map(|(f, _)| *f)),
                _ => {}
            }
        }
        Ok(facts)
    }

    /// The number of distinct nodes `id` is built from (shared parts count
    /// once).
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range.
    pub fn size(&self, id: FormulaId) -> Result<usize, FormalError> {
        Ok(self.reachable(&[id])?.iter().filter(|m| **m).count())
    }

    /// The number of nodes of `id` written out as a tree (shared parts
    /// count each time), saturating at `u64::MAX`.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range.
    pub fn tree_size(&self, id: FormulaId) -> Result<u64, FormalError> {
        let mut sizes: Vec<u64> = Vec::with_capacity(id.index() + 1);
        for node in self.nodes().iter().take(id.index() + 1) {
            let of = |c: &FormulaId| sizes.get(c.index()).copied().ok_or_else(out_of_range);
            let size = match node {
                Formula::Not(a) => of(a)?.saturating_add(1),
                Formula::And(v) | Formula::Or(v) => {
                    let mut total = 1u64;
                    for c in v {
                        total = total.saturating_add(of(c)?);
                    }
                    total
                }
                _ => 1,
            };
            sizes.push(size);
        }
        sizes.last().copied().ok_or_else(out_of_range)
    }

    /// The negation normal form of `id`: an equivalent formula in which a
    /// negation stands only directly on a proposition, a linear atom or a
    /// symbol test.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range,
    /// [`FormalError::LimitExceeded`] when the pool is full.
    pub fn nnf(&mut self, id: FormulaId) -> Result<FormulaId, FormalError> {
        let mark = self.reachable(&[id])?;
        // For every node: its normal form and that of its negation.
        let mut forms: Vec<Option<(FormulaId, FormulaId)>> = vec![None; mark.len()];
        for i in 0..mark.len() {
            if !mark[i] {
                continue;
            }
            let here = FormulaId(i as u32);
            let node = self.nodes()[i].clone();
            let of = |c: &FormulaId| {
                forms
                    .get(c.index())
                    .copied()
                    .flatten()
                    .ok_or_else(out_of_range)
            };
            let form = match node {
                Formula::Not(a) => {
                    let (p, n) = of(&a)?;
                    (n, p)
                }
                Formula::And(v) | Formula::Or(v) => {
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    let pos: Vec<FormulaId> = parts.iter().map(|p| p.0).collect();
                    let neg: Vec<FormulaId> = parts.iter().map(|p| p.1).collect();
                    if matches!(self.nodes()[i], Formula::And(_)) {
                        (self.and(&pos)?, self.or(&neg)?)
                    } else {
                        (self.or(&pos)?, self.and(&neg)?)
                    }
                }
                _ => (here, self.not(here)?),
            };
            forms[i] = Some(form);
        }
        forms
            .get(id.index())
            .copied()
            .flatten()
            .map(|f| f.0)
            .ok_or_else(out_of_range)
    }

    /// `id` with the facts of `values` replaced by their values and the
    /// result simplified: a formula over the remaining facts that agrees
    /// with `id` on every case extending `values`.
    ///
    /// # Errors
    ///
    /// [`FormalError::BadAssignment`] when a value has the wrong sort,
    /// otherwise as for [`FormulaPool::nnf`].
    pub fn substitute(
        &mut self,
        id: FormulaId,
        values: &BTreeMap<FactId, Value>,
    ) -> Result<FormulaId, FormalError> {
        let mark = self.reachable(&[id])?;
        let wrong = |f: &FactId| FormalError::BadAssignment {
            detail: format!("the value given for fact {} has the wrong sort", f.index()),
        };
        let mut image: Vec<Option<FormulaId>> = vec![None; mark.len()];
        for i in 0..mark.len() {
            if !mark[i] {
                continue;
            }
            let here = FormulaId(i as u32);
            let node = self.nodes()[i].clone();
            let of = |c: &FormulaId| {
                image
                    .get(c.index())
                    .copied()
                    .flatten()
                    .ok_or_else(out_of_range)
            };
            let new = match node {
                Formula::True | Formula::False => here,
                Formula::Prop(f) => match values.get(&f) {
                    None => here,
                    Some(Value::Bool(b)) => self.constant(*b)?,
                    Some(_) => return Err(wrong(&f)),
                },
                Formula::IsSymbol { fact, code } => match values.get(&fact) {
                    None => here,
                    Some(Value::Int(n)) => self.constant(n.get() == i128::from(code))?,
                    Some(_) => return Err(wrong(&fact)),
                },
                Formula::Linear { terms, rel, bound } => {
                    let mut rest = Vec::with_capacity(terms.len());
                    let mut bound = bound.get();
                    for (f, c) in &terms {
                        match values.get(f) {
                            None => rest.push((*f, *c)),
                            Some(Value::Int(n)) => {
                                bound = c
                                    .get()
                                    .checked_mul(n.get())
                                    .and_then(|p| bound.checked_sub(p))
                                    .ok_or_else(|| FormalError::LimitExceeded {
                                        what: "an integer during substitution".to_string(),
                                        limit: u64::MAX,
                                    })?;
                            }
                            Some(_) => return Err(wrong(f)),
                        }
                    }
                    let cmp = match rel {
                        Rel::Le => Cmp::Le,
                        Rel::Eq => Cmp::Eq,
                    };
                    self.linear(&rest, cmp, Int::new(bound))?
                }
                Formula::Not(a) => {
                    let a = of(&a)?;
                    self.not(a)?
                }
                Formula::And(v) => {
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    self.and(&parts)?
                }
                Formula::Or(v) => {
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    self.or(&parts)?
                }
            };
            image[i] = Some(new);
        }
        image
            .get(id.index())
            .copied()
            .flatten()
            .ok_or_else(out_of_range)
    }
}

/// The structural hashes of a specification ([`FormalSpec::digests`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digests {
    formulas: Vec<String>,
    readings: Vec<String>,
    statutes: Vec<String>,
    spec: String,
}

impl Digests {
    /// The hash of a formula. It covers the shape of the formula, the
    /// names of its facts (not their positions), the cuts of cell facts,
    /// every coefficient and bound, and the texts of symbols (not their
    /// codes). Equal hashes mean the same formula up to the order of
    /// conjuncts, disjuncts and facts.
    ///
    /// The cuts of a cell fact come from every floating-point test the
    /// specification makes on that quantity. The hash of a formula over a
    /// cell fact is therefore comparable between two specifications only
    /// when both make the same tests on it; lower the statutes to be
    /// compared together.
    #[must_use]
    pub fn formula(&self, id: FormulaId) -> Option<&str> {
        self.formulas.get(id.index()).map(String::as_str)
    }

    /// The hash of a reading: its shape, the hashes of its formulas, the
    /// order of the operands of `And` and `Or` (which matters) but not of
    /// `All` and `Any`, the reason of each atom, and the weights and
    /// threshold of a weighted combination.
    #[must_use]
    pub fn reading(&self, id: ReadingId) -> Option<&str> {
        self.readings.get(id.index()).map(String::as_str)
    }

    /// The hash of what the statute at position `index` means: the hashes
    /// of its applicability, of each precondition and of each exception,
    /// and everything those depend on - the facts (name, symbols, cuts),
    /// the domain formulas, the abstractions and the assumptions. It does
    /// not cover the statute's id, title, effect, standing or source
    /// text: two statutes with equal hashes here apply in exactly the
    /// same cases, element by element, whatever they are called.
    #[must_use]
    pub fn statute(&self, index: usize) -> Option<&str> {
        self.statutes.get(index).map(String::as_str)
    }

    /// The hash of the whole specification, which is the hash of its
    /// normal form ([`FormalSpec::normalized`]): the format version, every
    /// fact the statutes depend on (name, symbols, cuts), the domain
    /// formulas, assumptions and abstractions about those facts, and for
    /// each statute its id, its source digest, the
    /// hash of its applicability, its exceptions, effect, standing and
    /// remaining fields. The order of the statutes is covered; the order
    /// of facts and nodes is not.
    #[must_use]
    pub fn spec(&self) -> &str {
        &self.spec
    }
}

fn hash(domain: &str, model: &Json) -> Result<String, FormalError> {
    Ok(legalis_crypto::canonical::canonical_digest(domain, model)
        .map_err(|e| hashing(&e))?
        .to_hex())
}

fn fact_model(fact: &Fact) -> Json {
    let cuts: Vec<String> = fact
        .cuts()
        .iter()
        .map(|c| c.get().to_bits().to_string())
        .collect();
    json!([fact.name(), cuts])
}

/// What some statutes of a specification depend on.
struct Slice {
    /// The readings the statutes are built from.
    readings: BTreeSet<ReadingId>,
    /// The facts those readings mention, and the facts tied to them by
    /// domain formulas.
    facts: BTreeSet<FactId>,
    /// The domain formulas about those facts, by position.
    domain: BTreeSet<usize>,
}

struct DomainIndex {
    about: Vec<BTreeSet<FactId>>,
    by_fact: BTreeMap<FactId, Vec<usize>>,
}

impl FormalSpec {
    fn fact(&self, id: FactId) -> Result<&Fact, FormalError> {
        self.schema
            .get(id)
            .ok_or_else(|| malformed("a formula refers to a fact out of range"))
    }

    /// For each domain formula its facts, and for each fact the domain
    /// formulas about it.
    fn domain_index(&self) -> Result<DomainIndex, FormalError> {
        let about = self
            .domain
            .iter()
            .map(|d| self.formulas.facts_under(d.formula))
            .collect::<Result<Vec<_>, _>>()?;
        let mut by_fact: BTreeMap<FactId, Vec<usize>> = BTreeMap::new();
        for (i, set) in about.iter().enumerate() {
            for f in set {
                by_fact.entry(*f).or_default().push(i);
            }
        }
        Ok(DomainIndex { about, by_fact })
    }

    /// What the given statutes depend on. The work is proportional to the
    /// size of the answer, not of the specification.
    fn slice(&self, statutes: &[&StatuteSpec], index: &DomainIndex) -> Result<Slice, FormalError> {
        let mut readings = BTreeSet::new();
        let mut todo: Vec<ReadingId> = Vec::new();
        for s in statutes {
            todo.extend([s.in_force, s.base, s.applicability]);
            todo.extend(&s.preconditions);
            todo.extend(s.exceptions.iter().map(|e| e.reading));
        }
        let mut seen = BTreeSet::new();
        let mut facts = BTreeSet::new();
        let mut formulas: Vec<FormulaId> = Vec::new();
        while let Some(r) = todo.pop() {
            if !readings.insert(r) {
                continue;
            }
            match self.readings.get(r.index()).ok_or_else(out_of_range)? {
                Reading::Atom { defined, holds, .. } => formulas.extend([*defined, *holds]),
                Reading::Not(a) | Reading::Decided { operand: a, .. } => todo.push(*a),
                Reading::And(v) | Reading::Or(v) | Reading::All(v) | Reading::Any(v) => {
                    todo.extend(v);
                }
                Reading::Weighted { operands, .. } => todo.extend(operands),
            }
        }
        while let Some(id) = formulas.pop() {
            if !seen.insert(id.index()) {
                continue;
            }
            match self.formulas.node(id).ok_or_else(out_of_range)? {
                Formula::Prop(f) | Formula::IsSymbol { fact: f, .. } => {
                    facts.insert(*f);
                }
                Formula::Linear { terms, .. } => facts.extend(terms.iter().map(|(f, _)| *f)),
                Formula::Not(a) => formulas.push(*a),
                Formula::And(v) | Formula::Or(v) => formulas.extend(v.iter().copied()),
                Formula::True | Formula::False => {}
            }
        }
        // A domain formula about a fact in the slice brings its other
        // facts in, and they theirs. A formula about no fact at all is a
        // constant and always part of the meaning.
        let mut domain: BTreeSet<usize> = index
            .about
            .iter()
            .enumerate()
            .filter(|(_, set)| set.is_empty())
            .map(|(i, _)| i)
            .collect();
        let mut todo: Vec<FactId> = facts.iter().copied().collect();
        while let Some(f) = todo.pop() {
            for i in index.by_fact.get(&f).map_or(&[][..], Vec::as_slice) {
                if domain.insert(*i) {
                    for g in index.about.get(*i).into_iter().flatten() {
                        if facts.insert(*g) {
                            todo.push(*g);
                        }
                    }
                }
            }
        }
        Ok(Slice {
            readings,
            facts,
            domain,
        })
    }

    fn whole_slice(&self) -> Result<Slice, FormalError> {
        let all: Vec<&StatuteSpec> = self.statutes.iter().collect();
        self.slice(&all, &self.domain_index()?)
    }

    /// The facts the statutes depend on: those their readings mention and
    /// those tied to them, directly or through further facts, by domain
    /// formulas. A fact outside this set cannot change the answer for any
    /// statute; lowering can declare such a fact when the only condition
    /// that asked for it turned out to have one answer in every case.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range.
    pub fn relevant_facts(&self) -> Result<BTreeSet<FactId>, FormalError> {
        Ok(self.whole_slice()?.facts)
    }

    /// The assumptions a statement about the statutes at `statutes` (their
    /// positions) depends on: every [`Assumption`] about an attribute that
    /// the readings of those statutes consult in any way.
    ///
    /// The readings are walked as they were built, before any formula of a
    /// question is simplified: a test on an integer attribute that has one
    /// answer for every integer folds to a constant in the formula
    /// "the statute applies", but its atom still names the attribute (every
    /// numeric test is guarded by "the attribute is a number"), so its
    /// assumption is found here. An answer "no case" about these statutes
    /// holds only inside these assumptions. The set can be larger than
    /// needed, never smaller.
    ///
    /// ```
    /// use legalis_core::formal::lower;
    /// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    ///
    /// let threshold = |terms: &[(&str, f64)], value: f64| Condition::Threshold {
    ///     attributes: terms.iter().map(|(k, m)| ((*k).to_string(), *m)).collect(),
    ///     operator: ComparisonOp::Equal,
    ///     value,
    /// };
    /// let one = Statute::new("one", "t", Effect::new(EffectType::Grant, "g"))
    ///     .with_precondition(threshold(&[("a", 1.0)], 10.5));
    /// let sum = Statute::new("sum", "t", Effect::new(EffectType::Grant, "h"))
    ///     .with_precondition(threshold(&[("a", 1.0), ("b", 1.0)], 3.0));
    /// let age = Statute::new("age", "t", Effect::new(EffectType::Grant, "i"))
    ///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    /// let spec = lower(&[one, sum, age]).unwrap().into_spec();
    /// // The sum makes `a` an integer; "a == 10.5" depends on that.
    /// assert_eq!(spec.assumptions_of(&[0]).unwrap().len(), 1);
    /// assert_eq!(spec.assumptions_of(&[1]).unwrap().len(), 2);
    /// assert!(spec.assumptions_of(&[2]).unwrap().is_empty());
    /// ```
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] for a position out of range or a node
    /// that refers out of range.
    pub fn assumptions_of(&self, statutes: &[usize]) -> Result<Vec<Assumption>, FormalError> {
        if self.assumptions.is_empty() {
            return Ok(Vec::new());
        }
        let chosen = statutes
            .iter()
            .map(|i| {
                self.statutes
                    .get(*i)
                    .ok_or_else(|| malformed(format!("no statute {i} in the specification")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let slice = self.slice(&chosen, &self.domain_index()?)?;
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for id in &slice.facts {
            if let Some(key) = attribute_key(self.fact(*id)?.origin()) {
                keys.insert(key);
            }
        }
        Ok(self
            .assumptions
            .iter()
            .filter(|a| {
                self.schema
                    .facts()
                    .iter()
                    .find(|f| f.name() == a.fact())
                    .and_then(|f| attribute_key(f.origin()))
                    // An assumption about no attribute is about everything.
                    .is_none_or(|key| keys.contains(key))
            })
            .cloned()
            .collect())
    }

    /// The names of the kept facts and the identities of the abstractions
    /// they belong to.
    fn kept_names(&self, slice: &Slice) -> Result<(BTreeSet<&str>, BTreeSet<&str>), FormalError> {
        let mut names = BTreeSet::new();
        let mut abstractions = BTreeSet::new();
        for id in &slice.facts {
            let fact = self.fact(*id)?;
            names.insert(fact.name());
            if let Origin::AbstractionDecided { id } | Origin::AbstractionHolds { id } =
                fact.origin()
            {
                abstractions.insert(id.as_str());
            }
        }
        Ok((names, abstractions))
    }

    /// The structural hashes of every formula and reading and of the
    /// specification (SHA-256 over RFC 8785 canonical JSON, by
    /// legalis-crypto). See [`Digests`] for what each covers.
    ///
    /// # Errors
    ///
    /// [`FormalError::Malformed`] when a node refers out of range,
    /// [`FormalError::Digest`] when hashing fails.
    pub fn digests(&self) -> Result<Digests, FormalError> {
        // For a node that is the negation of another formula, the hash of
        // that formula: a double negation then hashes as the formula.
        let mut formulas: Vec<(String, Option<String>)> = Vec::with_capacity(self.formulas.len());
        for node in self.formulas.nodes() {
            let of = |c: &FormulaId| formulas.get(c.index()).ok_or_else(out_of_range);
            let entry = match node {
                Formula::True => (hash(FORMULA_DOMAIN, &json!(["true"]))?, None),
                Formula::False => (hash(FORMULA_DOMAIN, &json!(["false"]))?, None),
                Formula::Prop(f) => (
                    hash(FORMULA_DOMAIN, &json!(["prop", fact_model(self.fact(*f)?)]))?,
                    None,
                ),
                Formula::IsSymbol { fact, code } => {
                    let f = self.fact(*fact)?;
                    let text = usize::try_from(*code)
                        .ok()
                        .and_then(|c| c.checked_sub(1))
                        .and_then(|i| f.symbols().get(i));
                    (
                        hash(FORMULA_DOMAIN, &json!(["symbol", f.name(), text]))?,
                        None,
                    )
                }
                Formula::Linear { terms, rel, bound } => {
                    // Written with the facts in name order and the first
                    // coefficient positive, whatever the order of the ids.
                    let mut named = Vec::with_capacity(terms.len());
                    for (f, c) in terms {
                        named.push((fact_model(self.fact(*f)?), c.get()));
                    }
                    named.sort_by_key(|a| a.0.to_string());
                    let flip = named.first().is_some_and(|t| t.1 < 0);
                    let (bound, negated) = match (rel, flip) {
                        (_, false) => (bound.get(), false),
                        (Rel::Eq, true) => (bound.get().saturating_neg(), false),
                        // sum <= k  <=>  not (-sum <= -k - 1)
                        (Rel::Le, true) => (bound.get().saturating_neg().saturating_sub(1), true),
                    };
                    let terms: Vec<Json> = named
                        .into_iter()
                        .map(|(f, c)| {
                            json!([f, (if flip { c.saturating_neg() } else { c }).to_string()])
                        })
                        .collect();
                    let tag = if *rel == Rel::Le { "le" } else { "eq" };
                    let inner = hash(FORMULA_DOMAIN, &json!([tag, terms, bound.to_string()]))?;
                    if negated {
                        (hash(FORMULA_DOMAIN, &json!(["not", inner]))?, Some(inner))
                    } else {
                        (inner, None)
                    }
                }
                Formula::Not(a) => match of(a)? {
                    (_, Some(inner)) => (inner.clone(), None),
                    (d, None) => (hash(FORMULA_DOMAIN, &json!(["not", d]))?, Some(d.clone())),
                },
                Formula::And(v) | Formula::Or(v) => {
                    let mut parts = v
                        .iter()
                        .map(|c| of(c).map(|d| d.0.clone()))
                        .collect::<Result<Vec<_>, _>>()?;
                    parts.sort();
                    let tag = if matches!(node, Formula::And(_)) {
                        "and"
                    } else {
                        "or"
                    };
                    (hash(FORMULA_DOMAIN, &json!([tag, parts]))?, None)
                }
            };
            formulas.push(entry);
        }
        let formulas: Vec<String> = formulas.into_iter().map(|f| f.0).collect();
        let formula = |id: &FormulaId| formulas.get(id.index()).ok_or_else(out_of_range);
        let mut readings: Vec<String> = Vec::with_capacity(self.readings.len());
        for node in &self.readings {
            let of = |ids: &[ReadingId], sorted: bool| -> Result<Vec<String>, FormalError> {
                let mut parts = ids
                    .iter()
                    .map(|r| readings.get(r.index()).cloned().ok_or_else(out_of_range))
                    .collect::<Result<Vec<_>, _>>()?;
                if sorted {
                    parts.sort();
                }
                Ok(parts)
            };
            let model = match node {
                Reading::Atom {
                    defined,
                    holds,
                    reason,
                } => json!([
                    "atom",
                    formula(defined)?,
                    formula(holds)?,
                    format!("{reason:?}")
                ]),
                Reading::Not(a) => json!(["not", of(&[*a], false)?]),
                Reading::And(v) => json!(["and", of(v, false)?]),
                Reading::Or(v) => json!(["or", of(v, false)?]),
                Reading::All(v) => json!(["all", of(v, true)?]),
                Reading::Any(v) => json!(["any", of(v, true)?]),
                Reading::Decided { operand, value } => {
                    json!(["decided", of(&[*operand], false)?, value])
                }
                Reading::Weighted {
                    operands,
                    weights,
                    threshold,
                    ..
                } => json!([
                    "weighted",
                    of(operands, false)?,
                    weights
                        .iter()
                        .map(|w| w.get().to_bits().to_string())
                        .collect::<Vec<_>>(),
                    threshold.get().to_bits().to_string()
                ]),
            };
            readings.push(hash(READING_DOMAIN, &model)?);
        }
        let reading = |id: ReadingId| readings.get(id.index()).ok_or_else(out_of_range);
        let index = self.domain_index()?;
        // What a slice consists of, in a canonical order.
        let model = |slice: &Slice| -> Result<[Json; 4], FormalError> {
            let (kept_names, kept_abstractions) = self.kept_names(slice)?;
            let mut facts: Vec<Json> = slice
                .facts
                .iter()
                .map(|f| self.fact(*f).map(|f| json!([fact_model(f), f.symbols()])))
                .collect::<Result<_, _>>()?;
            facts.sort_by_key(Json::to_string);
            let mut domain = slice
                .domain
                .iter()
                .map(|i| {
                    let d = self.domain.get(*i).ok_or_else(out_of_range)?;
                    formula(&d.formula).cloned()
                })
                .collect::<Result<Vec<_>, _>>()?;
            domain.sort();
            domain.dedup();
            let mut abstractions: Vec<Json> = self
                .abstractions
                .iter()
                .filter(|a| kept_abstractions.contains(a.id.as_str()))
                .map(|a| json!([a.id, format!("{:?}", a.kind)]))
                .collect();
            abstractions.sort_by_key(Json::to_string);
            abstractions.dedup();
            let mut assumptions: Vec<Json> = self
                .assumptions
                .iter()
                .filter(|a| kept_names.contains(a.fact.as_str()))
                .map(|a| json!([a.fact, a.text]))
                .collect();
            assumptions.sort_by_key(Json::to_string);
            assumptions.dedup();
            Ok([
                json!(facts),
                json!(domain),
                json!(abstractions),
                json!(assumptions),
            ])
        };
        let mut meanings = Vec::with_capacity(self.statutes.len());
        for s in &self.statutes {
            let [facts, domain, abstractions, assumptions] = model(&self.slice(&[s], &index)?)?;
            let exceptions = s
                .exceptions
                .iter()
                .map(|e| reading(e.reading).cloned())
                .collect::<Result<Vec<_>, _>>()?;
            let preconditions = s
                .preconditions
                .iter()
                .map(|r| reading(*r).cloned())
                .collect::<Result<Vec<_>, _>>()?;
            meanings.push(hash(
                STATUTE_DOMAIN,
                &json!([
                    reading(s.applicability)?,
                    preconditions,
                    exceptions,
                    facts,
                    domain,
                    abstractions,
                    assumptions
                ]),
            )?);
        }
        let all: Vec<&StatuteSpec> = self.statutes.iter().collect();
        let [facts, domain, abstractions, assumptions] = model(&self.slice(&all, &index)?)?;
        let mut statutes = Vec::with_capacity(self.statutes.len());
        for s in &self.statutes {
            let exceptions = s
                .exceptions
                .iter()
                .map(|e| Ok(json!([e.id, e.description, reading(e.reading)?])))
                .collect::<Result<Vec<Json>, FormalError>>()?;
            statutes.push(json!([
                s.id,
                s.digest,
                reading(s.applicability)?,
                exceptions,
                [
                    format!("{:?}", s.effect.effect_type),
                    json!(s.effect.description),
                    json!(s.effect.parameters)
                ],
                [
                    json!(s.standing.rank),
                    json!(s.standing.specificity.to_string()),
                    json!(s.standing.effective_day.map(|d| d.to_string())),
                    json!(s.standing.enacted_at)
                ],
                [
                    json!(s.meta.title),
                    json!(s.meta.version),
                    json!(s.meta.jurisdiction),
                    json!(s.meta.discretion_logic),
                    json!(s.meta.derives_from),
                    json!(s.meta.applies_to),
                    json!(s.meta.expiry_day.map(|d| d.to_string())),
                    json!(s.meta.amended_at)
                ]
            ]));
        }
        let spec = hash(
            SPEC_DOMAIN,
            &json!([
                self.version,
                facts,
                domain,
                statutes,
                abstractions,
                assumptions
            ]),
        )?;
        Ok(Digests {
            formulas,
            readings,
            statutes: meanings,
            spec,
        })
    }

    /// The same specification in its normal form: reduced to what the
    /// statutes depend on ([`FormalSpec::relevant_facts`], the domain
    /// formulas, abstractions and assumptions about those facts, the
    /// formulas and readings the statutes are built from), with facts
    /// sorted by name, formulas and readings numbered by height and
    /// structural hash, and domain formulas, abstractions and assumptions
    /// sorted. Every statute has the same answer in every case as before.
    /// Two specifications that differ only in the order in which their
    /// parts were built, or in parts no statute depends on, have equal
    /// facts, formulas and readings after this.
    ///
    /// # Errors
    ///
    /// As for [`FormalSpec::digests`], and [`FormalError::LimitExceeded`]
    /// when the rebuilt tables do not fit.
    pub fn normalized(&self) -> Result<FormalSpec, FormalError> {
        // Renumbering the facts can change how an atom over several facts
        // is written (its first coefficient is kept positive), and with it
        // the height of the nodes above it. The first pass settles the
        // facts and the writing of every node; the second numbers the
        // nodes as they are then written, which no further pass changes.
        self.normalize_once()?.normalize_once()
    }

    fn normalize_once(&self) -> Result<FormalSpec, FormalError> {
        let digests = self.digests()?;
        let slice = self.whole_slice()?;
        // The facts the statutes depend on, by name.
        let mut order: Vec<(&Fact, FactId)> = slice
            .facts
            .iter()
            .map(|id| self.fact(*id).map(|f| (f, *id)))
            .collect::<Result<_, _>>()?;
        order.sort_by(|a, b| a.0.name().cmp(b.0.name()));
        let mut schema = FactSchema::default();
        let mut fact_map: Vec<Option<FactId>> = vec![None; self.schema.len()];
        for (fact, old) in order {
            let id = schema.declare(fact.origin().clone());
            if let Some(f) = schema.fact_mut(id) {
                f.set_symbols(fact.symbols().to_vec());
                f.set_cells(fact.cuts().to_vec(), fact.tests().to_vec());
            }
            fact_map[old.index()] = Some(id);
        }
        let fact = |f: &FactId| {
            fact_map
                .get(f.index())
                .copied()
                .flatten()
                .ok_or_else(out_of_range)
        };
        // Formulas the readings and the domain are written with, lowest
        // first, equal heights by hash.
        let kept_domain: Vec<&DomainFormula> = slice
            .domain
            .iter()
            .filter_map(|i| self.domain.get(*i))
            .collect();
        let mut roots: Vec<FormulaId> = kept_domain.iter().map(|d| d.formula).collect();
        for r in &slice.readings {
            if let Some(Reading::Atom { defined, holds, .. }) = self.readings.get(r.index()) {
                roots.extend([*defined, *holds]);
            }
        }
        let mark = self.formulas.reachable(&roots)?;
        let nodes = self.formulas.nodes();
        let mut height = vec![0u32; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            let children: &[FormulaId] = match node {
                Formula::Not(a) => std::slice::from_ref(a),
                Formula::And(v) | Formula::Or(v) => v,
                _ => &[],
            };
            height[i] = children
                .iter()
                .map(|c| height.get(c.index()).copied().unwrap_or(0) + 1)
                .max()
                .unwrap_or(0);
        }
        let mut kept: Vec<usize> = (0..nodes.len()).filter(|i| mark[*i]).collect();
        kept.sort_by(|a, b| {
            (height[*a], &digests.formulas[*a]).cmp(&(height[*b], &digests.formulas[*b]))
        });
        let mut b = Builder::new(schema);
        let mut formula_map: Vec<Option<FormulaId>> = vec![None; nodes.len()];
        for old in kept {
            let of = |c: &FormulaId| {
                formula_map
                    .get(c.index())
                    .copied()
                    .flatten()
                    .ok_or_else(out_of_range)
            };
            let new = match &nodes[old] {
                Formula::True => b.pool.constant(true)?,
                Formula::False => b.pool.constant(false)?,
                Formula::Prop(f) => b.pool.prop(fact(f)?)?,
                Formula::IsSymbol { fact: f, code } => b.pool.is_symbol(fact(f)?, *code)?,
                Formula::Linear { terms, rel, bound } => {
                    let terms = terms
                        .iter()
                        .map(|(f, c)| Ok((fact(f)?, *c)))
                        .collect::<Result<Vec<_>, FormalError>>()?;
                    let cmp = if *rel == Rel::Le { Cmp::Le } else { Cmp::Eq };
                    b.pool.linear(&terms, cmp, *bound)?
                }
                Formula::Not(a) => {
                    let a = of(a)?;
                    b.pool.not(a)?
                }
                Formula::And(v) => {
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    b.pool.and(&parts)?
                }
                Formula::Or(v) => {
                    let parts = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                    b.pool.or(&parts)?
                }
            };
            formula_map[old] = Some(new);
        }
        let formula = |f: &FormulaId| {
            formula_map
                .get(f.index())
                .copied()
                .flatten()
                .ok_or_else(out_of_range)
        };
        // Readings: operands first (they have smaller hashes only by
        // chance, so height decides), equal heights by hash.
        let mut r_height = vec![0u32; self.readings.len()];
        for (i, node) in self.readings.iter().enumerate() {
            let children: &[ReadingId] = match node {
                Reading::Atom { .. } => &[],
                Reading::Not(a) | Reading::Decided { operand: a, .. } => std::slice::from_ref(a),
                Reading::And(v) | Reading::Or(v) | Reading::All(v) | Reading::Any(v) => v,
                Reading::Weighted { operands, .. } => operands,
            };
            r_height[i] = children
                .iter()
                .map(|c| r_height.get(c.index()).copied().unwrap_or(0) + 1)
                .max()
                .unwrap_or(0);
        }
        let mut r_order: Vec<usize> = slice.readings.iter().map(|r| r.index()).collect();
        r_order.sort_by(|a, b| {
            (r_height[*a], &digests.readings[*a]).cmp(&(r_height[*b], &digests.readings[*b]))
        });
        let mut reading_map: Vec<Option<ReadingId>> = vec![None; self.readings.len()];
        for old in r_order {
            let of = |r: &ReadingId| {
                reading_map
                    .get(r.index())
                    .copied()
                    .flatten()
                    .ok_or_else(out_of_range)
            };
            let many = |v: &[ReadingId], sorted: bool| -> Result<Vec<ReadingId>, FormalError> {
                let mut out = v.iter().map(of).collect::<Result<Vec<_>, _>>()?;
                if sorted {
                    out.sort();
                }
                Ok(out)
            };
            let node = match &self.readings[old] {
                Reading::Atom {
                    defined,
                    holds,
                    reason,
                } => Reading::Atom {
                    defined: formula(defined)?,
                    holds: formula(holds)?,
                    reason: *reason,
                },
                Reading::Not(a) => Reading::Not(of(a)?),
                Reading::And(v) => Reading::And(many(v, false)?),
                Reading::Or(v) => Reading::Or(many(v, false)?),
                Reading::All(v) => Reading::All(many(v, false)?),
                Reading::Any(v) => Reading::Any(many(v, false)?),
                Reading::Decided { operand, value } => Reading::Decided {
                    operand: of(operand)?,
                    value: *value,
                },
                Reading::Weighted {
                    operands,
                    weights,
                    threshold,
                    accepting,
                } => Reading::Weighted {
                    operands: many(operands, false)?,
                    weights: weights.clone(),
                    threshold: *threshold,
                    accepting: accepting.clone(),
                },
            };
            reading_map[old] = Some(b.add(node)?);
        }
        let reading = |r: ReadingId| {
            reading_map
                .get(r.index())
                .copied()
                .flatten()
                .ok_or_else(out_of_range)
        };
        let mut statutes = Vec::with_capacity(self.statutes.len());
        for s in &self.statutes {
            let applicability = reading(s.applicability)?;
            let pair = b.pair(applicability)?;
            statutes.push(StatuteSpec {
                in_force: reading(s.in_force)?,
                preconditions: s
                    .preconditions
                    .iter()
                    .map(|r| reading(*r))
                    .collect::<Result<_, _>>()?,
                base: reading(s.base)?,
                exceptions: s
                    .exceptions
                    .iter()
                    .map(|e| {
                        Ok(ExceptionSpec {
                            id: e.id.clone(),
                            description: e.description.clone(),
                            reading: reading(e.reading)?,
                        })
                    })
                    .collect::<Result<_, FormalError>>()?,
                applicability,
                applies: pair.holds,
                does_not_apply: pair.fails,
                ..s.clone()
            });
        }
        let mut domain: Vec<(String, DomainFormula)> = Vec::with_capacity(self.domain.len());
        for d in kept_domain {
            domain.push((
                digests
                    .formulas
                    .get(d.formula.index())
                    .cloned()
                    .unwrap_or_default(),
                DomainFormula {
                    formula: formula(&d.formula)?,
                    about: d.about.clone(),
                },
            ));
        }
        domain.sort_by(|a, b| (&a.0, &a.1.about).cmp(&(&b.0, &b.1.about)));
        domain.dedup_by(|a, b| a.0 == b.0);
        let (kept_names, kept_abstractions) = self.kept_names(&slice)?;
        let mut assumptions: Vec<_> = self
            .assumptions
            .iter()
            .filter(|a| kept_names.contains(a.fact.as_str()))
            .cloned()
            .collect();
        assumptions.sort_by(|a, b| (&a.fact, &a.text).cmp(&(&b.fact, &b.text)));
        assumptions.dedup();
        let mut abstractions: Vec<_> = self
            .abstractions
            .iter()
            .filter(|a| kept_abstractions.contains(a.id.as_str()))
            .cloned()
            .collect();
        abstractions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(FormalSpec {
            version: self.version,
            schema: b.schema,
            formulas: b.pool,
            readings: b.readings,
            pairs: b.pairs,
            statutes,
            domain: domain.into_iter().map(|d| d.1).collect(),
            abstractions,
            assumptions,
        })
    }
}
