//! From a statement about statutes to the Lean proposition that says it.
//!
//! This file is the trusted part of the generator: it decides *what is
//! claimed*. Everything else in [`crate::formal::proof`] only writes proof
//! terms, and a wrong term is a rejected proof. A [`Claim`] is built from
//! the specification and the emitted module alone; the case enters in one
//! place only, [`Claim::instance_statement`], where its values are written
//! as the arguments of the definitions - a substitution, which cannot make
//! a proposition weaker.
//!
//! ```
//! use legalis_core::formal::lean::{emit, LeanOptions};
//! use legalis_core::formal::proof::Prover;
//! use legalis_core::formal::{lower, Statement, StatuteRef};
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(std::slice::from_ref(&statute)).unwrap();
//! let module = emit(lowered.spec(), &LeanOptions::new()).unwrap();
//! let prover = Prover::new(lowered.spec(), &module).unwrap();
//!
//! let claim = prover
//!     .claim(&Statement::CanApply { statute: StatuteRef::of(&statute).unwrap() })
//!     .unwrap();
//! // "There are fact values within the ranges of the facts that satisfy
//! // the domain formulas and make the statute apply."
//! assert_eq!(
//!     claim.closed_statement(),
//!     "∃ x0_age_known : Prop, ∃ x1_age : Nat, ((Nat.blt 4294967295 x1_age = false) ∧ \
//!      (Legalis.Spec.s_vote.domain x0_age_known x1_age) ∧ \
//!      (Legalis.Spec.s_vote.applies x0_age_known x1_age))"
//! );
//! ```

use std::collections::BTreeSet;

use super::error::ProofError;
use crate::formal::lean::{LeanBinder, LeanDefinition, LeanModule, LeanSort};
use crate::formal::{Assignment, FactId, FormalSpec, Origin, Statement, StatuteRef};

/// The most nodes of one [`Proposition`].
pub const MAX_PROPOSITION_NODES: usize = 1024;

/// Which reading of a statute a [`Proposition`] speaks about. Each has two
/// definitions in the emitted module: `..._holds` (the evaluator answers
/// true) and `..._fails` (it answers false).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Part {
    /// "The statute is in force" (`in_force_holds` / `in_force_fails`).
    InForce,
    /// The precondition at this position (`pre<i>_holds` / `pre<i>_fails`).
    Precondition(usize),
    /// The exception at this position (`exc<i>_holds` / `exc<i>_fails`).
    Exception(usize),
    /// The statute as a whole (`applies` / `fails`).
    Applicability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PropNode {
    Reading {
        statute: usize,
        part: Part,
        holds: bool,
    },
    Not(usize),
    All(Vec<usize>),
    Any(Vec<usize>),
    Implies(usize, usize),
    Iff(usize, usize),
}

/// A proposition about the readings of statutes on one case, built from
/// the definitions of the emitted module with `¬`, `∧`, `∨`, `→` and `↔`.
/// Statutes are named by their position in the specification.
///
/// ```
/// use legalis_core::formal::proof::{Part, Proposition};
///
/// // "Statute 0 applies although its first exception is not excluded."
/// let p = Proposition::all(vec![
///     Proposition::holds(0, Part::Applicability),
///     Proposition::fails(0, Part::Exception(0)).negated().unwrap(),
/// ])
/// .unwrap();
/// assert_eq!(p.len(), 4);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposition {
    nodes: Vec<PropNode>,
}

fn too_large(found: usize) -> ProofError {
    ProofError::LimitExceeded {
        theorem: "a proposition".to_string(),
        what: "its nodes".to_string(),
        found: found as u64,
        limit: MAX_PROPOSITION_NODES as u64,
    }
}

impl Proposition {
    fn leaf(statute: usize, part: Part, holds: bool) -> Self {
        Self {
            nodes: vec![PropNode::Reading {
                statute,
                part,
                holds,
            }],
        }
    }

    /// "The evaluator answers true for this part of the statute at
    /// position `statute`."
    #[must_use]
    pub fn holds(statute: usize, part: Part) -> Self {
        Self::leaf(statute, part, true)
    }

    /// "The evaluator answers false for this part of the statute at
    /// position `statute`" (which is more than "it does not answer true":
    /// the evaluator may also report an error).
    #[must_use]
    pub fn fails(statute: usize, part: Part) -> Self {
        Self::leaf(statute, part, false)
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Never true: a proposition has at least one node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn root(&self) -> usize {
        self.nodes.len().saturating_sub(1)
    }

    /// Appends the nodes of `other`; returns where its root now is.
    fn absorb(&mut self, other: Self) -> Result<usize, ProofError> {
        let offset = self.nodes.len();
        let total = offset + other.nodes.len();
        // One more node always follows.
        if total >= MAX_PROPOSITION_NODES {
            return Err(too_large(total + 1));
        }
        let shift = |i: usize| i + offset;
        for node in other.nodes {
            self.nodes.push(match node {
                PropNode::Reading { .. } => node,
                PropNode::Not(a) => PropNode::Not(shift(a)),
                PropNode::All(v) => PropNode::All(v.into_iter().map(shift).collect()),
                PropNode::Any(v) => PropNode::Any(v.into_iter().map(shift).collect()),
                PropNode::Implies(a, b) => PropNode::Implies(shift(a), shift(b)),
                PropNode::Iff(a, b) => PropNode::Iff(shift(a), shift(b)),
            });
        }
        Ok(self.root())
    }

    fn junction(items: Vec<Self>, all: bool) -> Result<Self, ProofError> {
        let mut items = items.into_iter();
        let Some(mut out) = items.next() else {
            return Err(ProofError::CannotCertify {
                construct: "an empty conjunction or disjunction".to_string(),
                detail: "a proposition needs at least one part".to_string(),
            });
        };
        let mut roots = vec![out.root()];
        for item in items {
            roots.push(out.absorb(item)?);
        }
        if roots.len() > 1 {
            out.nodes.push(if all {
                PropNode::All(roots)
            } else {
                PropNode::Any(roots)
            });
        }
        Ok(out)
    }

    /// The negation.
    ///
    /// # Errors
    ///
    /// [`ProofError::LimitExceeded`] past [`MAX_PROPOSITION_NODES`].
    pub fn negated(mut self) -> Result<Self, ProofError> {
        if self.nodes.len() >= MAX_PROPOSITION_NODES {
            return Err(too_large(self.nodes.len() + 1));
        }
        let root = self.root();
        self.nodes.push(PropNode::Not(root));
        Ok(self)
    }

    /// The conjunction of `items` (one item is that item).
    ///
    /// # Errors
    ///
    /// [`ProofError::CannotCertify`] for no item,
    /// [`ProofError::LimitExceeded`] past [`MAX_PROPOSITION_NODES`].
    pub fn all(items: Vec<Self>) -> Result<Self, ProofError> {
        Self::junction(items, true)
    }

    /// The disjunction of `items` (one item is that item).
    ///
    /// # Errors
    ///
    /// As for [`Proposition::all`].
    pub fn any(items: Vec<Self>) -> Result<Self, ProofError> {
        Self::junction(items, false)
    }

    /// "If `self` then `then`".
    ///
    /// # Errors
    ///
    /// [`ProofError::LimitExceeded`] past [`MAX_PROPOSITION_NODES`].
    pub fn implies(mut self, then: Self) -> Result<Self, ProofError> {
        let a = self.root();
        let b = self.absorb(then)?;
        self.nodes.push(PropNode::Implies(a, b));
        Ok(self)
    }

    /// "`self` exactly when `other`".
    ///
    /// # Errors
    ///
    /// [`ProofError::LimitExceeded`] past [`MAX_PROPOSITION_NODES`].
    pub fn iff(mut self, other: Self) -> Result<Self, ProofError> {
        let a = self.root();
        let b = self.absorb(other)?;
        self.nodes.push(PropNode::Iff(a, b));
        Ok(self)
    }
}

/// One node of a claim, with every definition resolved to its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClaimNode {
    /// `(Nat.blt upper x = false)`: the binder is at most the greatest
    /// value of its fact.
    Range {
        fact: FactId,
        upper: u64,
    },
    /// A definition applied to its binders.
    Apply {
        definition: String,
        binders: Vec<FactId>,
    },
    Not(usize),
    All(Vec<usize>),
    Any(Vec<usize>),
    Implies(usize, usize),
    Iff(usize, usize),
}

/// What is claimed: a Lean proposition derived from the specification, and
/// what it depends on.
///
/// A claim *about some case* is the conjunction of three things over the
/// facts of the statutes involved: every number is within the range of
/// its fact (the emitted definitions do not state the upper bounds), the
/// domain formulas of each statute hold, and the proposition itself. It
/// has two statements: [`Claim::closed_statement`] (`∃ facts, ...`), which
/// does not depend on any case, and [`Claim::instance_statement`], the
/// same proposition with the values of one case as arguments.
///
/// A claim *about every case* ([`Claim::is_universal`]) is
/// `∀ facts, proposition`, without ranges or domain formulas: it says more
/// than is needed, never less.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    statement: Option<Statement>,
    universal: bool,
    namespace: String,
    statutes: Vec<String>,
    binders: Vec<LeanBinder>,
    nodes: Vec<ClaimNode>,
    conjuncts: Vec<usize>,
    closed: String,
    abstractions: Vec<String>,
    assumptions: Vec<String>,
}

fn unbound(detail: String) -> ProofError {
    ProofError::Unbound { detail }
}

/// The position of the statute `reference` names: same id, same digest.
fn find(spec: &FormalSpec, reference: &StatuteRef) -> Result<usize, ProofError> {
    spec.statutes()
        .iter()
        .position(|s| s.id() == reference.id() && s.digest() == reference.digest())
        .ok_or_else(|| {
            unbound(format!(
                "no statute {} with digest {} in the specification",
                reference.id(),
                reference.digest()
            ))
        })
}

/// What a statement says, as a proposition, and whether it is about every
/// case.
///
/// Each "in some case" statement is the condition under which
/// [`crate::formal::Certificate::check_witness`] accepts a case for it.
pub(super) fn of_statement(
    spec: &FormalSpec,
    statement: &Statement,
) -> Result<(bool, Proposition), ProofError> {
    use Part::{Applicability, Exception, InForce, Precondition};
    let holds = Proposition::holds;
    let fails = Proposition::fails;
    let same_answer = |a: usize, b: usize| {
        Proposition::all(vec![
            holds(a, Applicability).iff(holds(b, Applicability))?,
            fails(a, Applicability).iff(fails(b, Applicability))?,
        ])
    };
    Ok(match statement {
        Statement::CanApply { statute } => (false, holds(find(spec, statute)?, Applicability)),
        Statement::CanFailToApply { statute } => {
            (false, fails(find(spec, statute)?, Applicability))
        }
        Statement::ElementNecessary {
            statute,
            precondition,
        } => {
            let s = find(spec, statute)?;
            let it = spec.statutes().get(s);
            let element = *precondition as usize;
            let count = it.map_or(0, |x| x.preconditions().len());
            if element >= count {
                return Err(unbound(format!(
                    "statute {} has {count} preconditions, not one at position {element}",
                    statute.id()
                )));
            }
            let mut parts = vec![holds(s, InForce), fails(s, Precondition(element))];
            parts.extend(
                (0..count)
                    .filter(|j| *j != element)
                    .map(|j| holds(s, Precondition(j))),
            );
            parts.extend(
                (0..it.map_or(0, |x| x.exceptions().len())).map(|k| fails(s, Exception(k))),
            );
            parts.push(fails(s, Applicability));
            (false, Proposition::all(parts)?)
        }
        Statement::ExceptionDefeats { statute, exception } => {
            let s = find(spec, statute)?;
            let it = spec.statutes().get(s);
            let named: Vec<Proposition> = it
                .map(|x| x.exceptions())
                .unwrap_or_default()
                .iter()
                .enumerate()
                .filter(|(_, e)| e.id() == exception)
                .map(|(k, _)| holds(s, Exception(k)))
                .collect();
            if named.is_empty() {
                return Err(unbound(format!(
                    "statute {} has no exception {exception}",
                    statute.id()
                )));
            }
            let mut parts = vec![holds(s, InForce)];
            parts.extend(
                (0..it.map_or(0, |x| x.preconditions().len())).map(|j| holds(s, Precondition(j))),
            );
            parts.push(Proposition::any(named)?);
            parts.push(fails(s, Applicability));
            (false, Proposition::all(parts)?)
        }
        Statement::OppositeEffectsOverlap { first, second } => {
            let (a, b) = (find(spec, first)?, find(spec, second)?);
            let opposite = match (spec.statutes().get(a), spec.statutes().get(b)) {
                (Some(x), Some(y)) => x.effect().opposes(y.effect()),
                _ => false,
            };
            if !opposite {
                return Err(ProofError::EffectsNotOpposite {
                    first: first.id().to_string(),
                    second: second.id().to_string(),
                });
            }
            (
                false,
                Proposition::all(vec![holds(a, Applicability), holds(b, Applicability)])?,
            )
        }
        Statement::AmendmentDiffers { before, after } => {
            let (a, b) = (find(spec, before)?, find(spec, after)?);
            (false, same_answer(a, b)?.negated()?)
        }
        Statement::Equivalent { first, second } => {
            let (a, b) = (find(spec, first)?, find(spec, second)?);
            (true, same_answer(a, b)?)
        }
        Statement::Dead { statute } => {
            (true, holds(find(spec, statute)?, Applicability).negated()?)
        }
    })
}

fn apply(definition: &LeanDefinition) -> ClaimNode {
    ClaimNode::Apply {
        definition: definition.name().to_string(),
        binders: definition.binders().to_vec(),
    }
}

/// Builds the claim for `body` over the definitions of `module`.
pub(super) fn build(
    spec: &FormalSpec,
    module: &LeanModule,
    statement: Option<Statement>,
    universal: bool,
    body: &Proposition,
) -> Result<Claim, ProofError> {
    let mut nodes: Vec<ClaimNode> = Vec::with_capacity(body.nodes.len() + 8);
    let mut involved: BTreeSet<usize> = BTreeSet::new();
    for node in &body.nodes {
        nodes.push(match node {
            PropNode::Reading {
                statute,
                part,
                holds,
            } => {
                let s = module.statutes().get(*statute).ok_or_else(|| {
                    unbound(format!(
                        "the specification has no statute at position {statute}"
                    ))
                })?;
                let missing = |what: &str, i: usize| {
                    unbound(format!("statute {} has no {what} at position {i}", s.id()))
                };
                let pair = match part {
                    Part::InForce => s.in_force(),
                    Part::Precondition(i) => s
                        .preconditions()
                        .get(*i)
                        .ok_or_else(|| missing("precondition", *i))?,
                    Part::Exception(i) => s
                        .exceptions()
                        .get(*i)
                        .map(|e| e.pair())
                        .ok_or_else(|| missing("exception", *i))?,
                    Part::Applicability => s.applicability(),
                };
                involved.insert(*statute);
                apply(if *holds { pair.holds() } else { pair.fails() })
            }
            PropNode::Not(a) => ClaimNode::Not(*a),
            PropNode::All(v) => ClaimNode::All(v.clone()),
            PropNode::Any(v) => ClaimNode::Any(v.clone()),
            PropNode::Implies(a, b) => ClaimNode::Implies(*a, *b),
            PropNode::Iff(a, b) => ClaimNode::Iff(*a, *b),
        });
    }
    let root = nodes.len().saturating_sub(1);

    let mut facts: BTreeSet<FactId> = BTreeSet::new();
    let mut statutes = Vec::with_capacity(involved.len());
    for s in &involved {
        if let Some(statute) = module.statutes().get(*s) {
            facts.extend(statute.binders().iter().copied());
            statutes.push(statute.id().to_string());
        }
    }
    let mut binders = Vec::with_capacity(facts.len());
    let mut abstractions: BTreeSet<String> = BTreeSet::new();
    let mut assumptions: Vec<String> = Vec::new();
    for fact in &facts {
        let binder = module
            .binder(*fact)
            .ok_or_else(|| ProofError::ModuleMismatch {
                definition: module.namespace().to_string(),
                detail: format!("no binder for fact #{}", fact.index()),
            })?;
        if let Some(f) = spec.schema().get(*fact) {
            if let Origin::AbstractionDecided { id } | Origin::AbstractionHolds { id } = f.origin()
            {
                abstractions.insert(id.clone());
            }
            for a in spec.assumptions() {
                if a.fact() == f.name() && !assumptions.iter().any(|t| t == a.text()) {
                    assumptions.push(a.text().to_string());
                }
            }
        }
        binders.push(binder.clone());
    }

    let mut conjuncts = Vec::new();
    if universal {
        conjuncts.push(root);
    } else {
        for binder in &binders {
            if binder.sort() != LeanSort::Nat {
                continue;
            }
            let fact = spec.schema().get(binder.fact()).ok_or_else(|| {
                unbound(format!(
                    "the specification has no fact {}",
                    binder.fact_name()
                ))
            })?;
            // The binder is a natural number: it is never below its offset.
            // That is the lower bound of the fact only if the two agree.
            if fact.lower() != binder.offset() {
                return Err(ProofError::CannotCertify {
                    construct: "the range of a fact".to_string(),
                    detail: format!(
                        "the binder of {} does not start at the least value of the fact",
                        binder.fact_name()
                    ),
                });
            }
            let upper = fact
                .upper()
                .get()
                .checked_sub(binder.offset().get())
                .and_then(|u| u64::try_from(u).ok())
                .ok_or_else(|| ProofError::CannotCertify {
                    construct: "the range of a fact".to_string(),
                    detail: format!(
                        "the greatest value of {} is no numeral of the profile",
                        binder.fact_name()
                    ),
                })?;
            conjuncts.push(nodes.len());
            nodes.push(ClaimNode::Range {
                fact: binder.fact(),
                upper,
            });
        }
        for s in &involved {
            if let Some(statute) = module.statutes().get(*s) {
                conjuncts.push(nodes.len());
                nodes.push(apply(statute.domain()));
            }
        }
        match nodes.get(root) {
            Some(ClaimNode::All(parts)) => conjuncts.extend(parts.iter().copied()),
            _ => conjuncts.push(root),
        }
    }

    let mut claim = Claim {
        statement,
        universal,
        namespace: module.namespace().to_string(),
        statutes,
        binders,
        nodes,
        conjuncts,
        closed: String::new(),
        abstractions: abstractions.into_iter().collect(),
        assumptions,
    };
    claim.closed = claim.close()?;
    Ok(claim)
}

/// What the printer still has to write.
enum Item {
    Node(usize),
    Text(&'static str),
}

impl Claim {
    /// The statement this claim was derived from; `None` for a claim made
    /// from a [`Proposition`].
    #[must_use]
    pub fn statement(&self) -> Option<&Statement> {
        self.statement.as_ref()
    }

    /// Whether the claim is about every case (`∀`) rather than about some
    /// case (`∃`).
    #[must_use]
    pub fn is_universal(&self) -> bool {
        self.universal
    }

    /// The namespace of the module the claim is written for.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The ids of the statutes the claim speaks about, in the order of the
    /// specification.
    #[must_use]
    pub fn statutes(&self) -> &[String] {
        &self.statutes
    }

    /// The binders the claim quantifies over: the facts of the statutes
    /// involved, in the order of the specification.
    #[must_use]
    pub fn binders(&self) -> &[LeanBinder] {
        &self.binders
    }

    /// The abstractions among the facts of the claim. A claim that has any
    /// holds only modulo them: its witness assigns the free propositions
    /// of the abstraction, which no case can impose on the evaluator.
    /// See [`Claim::modulo`] for abstractions and assumptions together.
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// The assumptions of the specification about the facts of the claim,
    /// in words. A claim that has any holds only under them, exactly as a
    /// claim over an abstraction holds only modulo it: the formal reading
    /// is exact only inside its assumptions (for example, the attributes
    /// of a sum of several attributes are read as integers), so a theorem
    /// the kernel accepts says nothing about a case outside them. The
    /// statute `a + b == 0.3` is "dead" on integers, and the evaluator
    /// applies it at `a = 0.1`, `b = 0.2`. See [`Claim::modulo`].
    #[must_use]
    pub fn assumptions(&self) -> &[String] {
        &self.assumptions
    }

    /// Everything the claim holds only modulo: its abstractions, then its
    /// assumptions. A checked theorem of a claim for which this is not
    /// empty is a conditional result and never established (in
    /// `legalis_core::formal::Certificate` terms: build the certificate
    /// with these as abstractions and assumptions, and its label is
    /// "modulo abstractions").
    ///
    /// ```
    /// use legalis_core::formal::{lower, lean::{emit, LeanOptions}, proof::Prover, Statement, StatuteRef};
    /// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    ///
    /// let sum = Statute::new("sum", "Sum", Effect::new(EffectType::Grant, "g"))
    ///     .with_precondition(Condition::Threshold {
    ///         attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 1.0)],
    ///         operator: ComparisonOp::Equal,
    ///         value: 0.3,
    ///     });
    /// let lowered = lower(&[sum.clone()]).unwrap();
    /// let module = emit(lowered.spec(), &LeanOptions::new()).unwrap();
    /// let prover = Prover::new(lowered.spec(), &module).unwrap();
    /// let claim = prover.claim(&Statement::Dead { statute: StatuteRef::of(&sum).unwrap() }).unwrap();
    /// assert!(claim.abstractions().is_empty());
    /// assert!(claim.holds_only_modulo());
    /// assert_eq!(claim.modulo(), claim.assumptions());
    /// ```
    #[must_use]
    pub fn modulo(&self) -> Vec<String> {
        let mut out = self.abstractions.clone();
        out.extend(self.assumptions.iter().cloned());
        out
    }

    /// Whether the claim holds only modulo abstractions or assumptions
    /// ([`Claim::modulo`] is not empty).
    #[must_use]
    pub fn holds_only_modulo(&self) -> bool {
        !self.abstractions.is_empty() || !self.assumptions.is_empty()
    }

    /// The statement that does not depend on any case: `∃ facts, (ranges ∧
    /// domain formulas ∧ proposition)` for a claim about some case,
    /// `∀ facts, proposition` for a claim about every case (a negation
    /// `¬ p` is written `p → False` there, which is what `¬` unfolds to).
    #[must_use]
    pub fn closed_statement(&self) -> &str {
        &self.closed
    }

    /// The proposition of [`Claim::closed_statement`] with the values of
    /// `case` in place of the binders: what the instance theorem of a
    /// script must state, word for word.
    ///
    /// # Errors
    ///
    /// [`ProofError::WrongRoute`] for a claim about every case,
    /// [`ProofError::Lean`] when a value is missing or does not fit its
    /// binder.
    pub fn instance_statement(&self, case: &Assignment) -> Result<String, ProofError> {
        if self.universal {
            return Err(ProofError::WrongRoute {
                detail: "a claim about every case has no instance".to_string(),
            });
        }
        let terms = self.witness(case)?;
        self.frame(&|fact| {
            self.binders
                .iter()
                .position(|b| b.fact() == fact)
                .and_then(|i| terms.get(i))
                .map(String::as_str)
        })
    }

    /// The Lean terms of the values `case` gives the binders, in the order
    /// of [`Claim::binders`]: the witness of the existential statement.
    ///
    /// # Errors
    ///
    /// [`ProofError::Lean`] when a value is missing or does not fit.
    pub fn witness(&self, case: &Assignment) -> Result<Vec<String>, ProofError> {
        let mut out = Vec::with_capacity(self.binders.len());
        for binder in &self.binders {
            let value = case.get(binder.fact()).ok_or_else(|| {
                ProofError::Lean(crate::formal::lean::LeanError::Value {
                    fact: binder.fact_name().to_string(),
                    detail: "the case has no value".to_string(),
                })
            })?;
            out.push(binder.term(value)?);
        }
        Ok(out)
    }

    pub(super) fn nodes(&self) -> &[ClaimNode] {
        &self.nodes
    }

    pub(super) fn conjuncts(&self) -> &[usize] {
        &self.conjuncts
    }

    fn name_of(&self, fact: FactId) -> Option<&str> {
        self.binders
            .iter()
            .find(|b| b.fact() == fact)
            .map(LeanBinder::name)
    }

    fn close(&self) -> Result<String, ProofError> {
        let names = |fact| self.name_of(fact);
        let mut out = String::new();
        if self.universal {
            if !self.binders.is_empty() {
                out.push('∀');
                for b in &self.binders {
                    out.push_str(&format!(" ({} : {})", b.name(), b.sort().lean()));
                }
                out.push_str(", ");
            }
            let root = self.conjuncts.first().copied().unwrap_or_default();
            match self.nodes.get(root) {
                Some(ClaimNode::Not(inner)) => {
                    self.write(*inner, &names, &mut out)?;
                    out.push_str(" → False");
                }
                _ => self.write(root, &names, &mut out)?,
            }
        } else {
            for b in &self.binders {
                out.push_str(&format!("∃ {} : {}, ", b.name(), b.sort().lean()));
            }
            out.push_str(&self.frame(&names)?);
        }
        Ok(out)
    }

    /// `(conjunct ∧ conjunct ∧ ...)`.
    fn frame<'a>(&'a self, term: &dyn Fn(FactId) -> Option<&'a str>) -> Result<String, ProofError> {
        let mut out = String::new();
        let many = self.conjuncts.len() > 1;
        if many {
            out.push('(');
        }
        for (i, c) in self.conjuncts.iter().enumerate() {
            if i > 0 {
                out.push_str(" ∧ ");
            }
            self.write(*c, term, &mut out)?;
        }
        if many {
            out.push(')');
        }
        Ok(out)
    }

    /// Writes the node `root`. Iterative: the stack holds what is still to
    /// be written, never more than the nodes of the claim and their
    /// separators.
    fn write<'a>(
        &'a self,
        root: usize,
        term: &dyn Fn(FactId) -> Option<&'a str>,
        out: &mut String,
    ) -> Result<(), ProofError> {
        let lost = || ProofError::ModuleMismatch {
            definition: self.namespace.clone(),
            detail: "a claim refers to a node or a binder it does not have".to_string(),
        };
        let mut stack = vec![Item::Node(root)];
        while let Some(item) = stack.pop() {
            let node = match item {
                Item::Text(text) => {
                    out.push_str(text);
                    continue;
                }
                Item::Node(i) => self.nodes.get(i).ok_or_else(lost)?,
            };
            let mut junction = |parts: &[usize], sign: &'static str| {
                out.push('(');
                stack.push(Item::Text(")"));
                for (i, p) in parts.iter().enumerate().rev() {
                    stack.push(Item::Node(*p));
                    if i > 0 {
                        stack.push(Item::Text(sign));
                    }
                }
            };
            match node {
                ClaimNode::Range { fact, upper } => {
                    out.push_str(&format!(
                        "(Nat.blt {upper} {} = false)",
                        term(*fact).ok_or_else(lost)?
                    ));
                }
                ClaimNode::Apply {
                    definition,
                    binders,
                } => {
                    if binders.is_empty() {
                        out.push_str(definition);
                    } else {
                        out.push('(');
                        out.push_str(definition);
                        for fact in binders {
                            out.push(' ');
                            out.push_str(term(*fact).ok_or_else(lost)?);
                        }
                        out.push(')');
                    }
                }
                ClaimNode::Not(a) => {
                    out.push_str("(¬ ");
                    stack.push(Item::Text(")"));
                    stack.push(Item::Node(*a));
                }
                ClaimNode::All(parts) => junction(parts, " ∧ "),
                ClaimNode::Any(parts) => junction(parts, " ∨ "),
                ClaimNode::Implies(a, b) => junction(&[*a, *b], " → "),
                ClaimNode::Iff(a, b) => junction(&[*a, *b], " ↔ "),
            }
        }
        Ok(())
    }
}
